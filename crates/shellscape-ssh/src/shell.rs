//! The interactive remote shell as a [`Transport`].
//!
//! A pump task on the SSH runtime moves bytes between the channel and two
//! plain std queues, so the terminal engine reads and writes it exactly like
//! a local PTY.

use std::io::{Read, Write};
use std::sync::mpsc as std_mpsc;
use std::sync::{Arc, Mutex};

use russh::ChannelMsg;
use shellscape_core::{Transport, TransportError, TransportKind, WindowSize};
use tokio::sync::mpsc;

use crate::client::{SshClient, SshError, runtime};

pub(crate) enum Cmd {
    Data(Vec<u8>),
    Resize(WindowSize),
}

/// A remote login shell with a PTY.
pub struct SshShell {
    host: String,
    cmd_tx: mpsc::UnboundedSender<Cmd>,
    reader: Option<ChannelReader>,
    exit: ExitSlot,
    // Keeps the connection alive as long as the shell is.
    _client: Option<SshClient>,
}

pub(crate) type Output = std_mpsc::Sender<Vec<u8>>;
pub(crate) type Input = mpsc::UnboundedReceiver<Cmd>;
pub(crate) type ExitSlot = Arc<Mutex<Option<i32>>>;

/// Plumbing shared by [`SshShell`] variants: the std side the terminal
/// engine uses, and the async side the pump tasks use.
pub(crate) fn pipes() -> (SshShellParts, Output, Input) {
    let (cmd_tx, cmd_rx) = mpsc::unbounded_channel::<Cmd>();
    let (data_tx, data_rx) = std_mpsc::channel::<Vec<u8>>();
    let parts = SshShellParts {
        cmd_tx,
        reader: ChannelReader {
            rx: data_rx,
            pending: Vec::new(),
            pos: 0,
        },
        exit: Arc::new(Mutex::new(None)),
    };
    (parts, data_tx, cmd_rx)
}

pub(crate) struct SshShellParts {
    cmd_tx: mpsc::UnboundedSender<Cmd>,
    reader: ChannelReader,
    pub(crate) exit: ExitSlot,
}

impl SshShellParts {
    pub(crate) fn into_shell(self, host: String, client: Option<SshClient>) -> SshShell {
        SshShell {
            host,
            cmd_tx: self.cmd_tx,
            reader: Some(self.reader),
            exit: self.exit,
            _client: client,
        }
    }
}

/// Open a PTY shell on `client` and pump it between `output` and `input`
/// until it closes. Returns once the shell is running.
pub(crate) async fn attach_shell(
    client: &SshClient,
    size: WindowSize,
    output: Output,
    mut input: Input,
    exit: ExitSlot,
) -> Result<(), SshError> {
    let ch = client.handle.channel_open_session().await?;
    // Best effort: many servers only accept LANG/LC_* (AcceptEnv).
    let _ = ch.set_env(false, "COLORTERM", "truecolor").await;
    ch.request_pty(
        true,
        "xterm-256color",
        size.cols.into(),
        size.rows.into(),
        pixels(size.cols, size.cell_width),
        pixels(size.rows, size.cell_height),
        &[],
    )
    .await?;
    ch.request_shell(true).await?;

    let (mut read_half, write_half) = ch.split();

    // Writer: keystrokes and resizes, in order.
    tokio::spawn(async move {
        while let Some(cmd) = input.recv().await {
            let r = match cmd {
                Cmd::Data(bytes) => write_half.data_bytes(bytes).await,
                Cmd::Resize(s) => {
                    write_half
                        .window_change(
                            s.cols.into(),
                            s.rows.into(),
                            pixels(s.cols, s.cell_width),
                            pixels(s.rows, s.cell_height),
                        )
                        .await
                }
            };
            if r.is_err() {
                break;
            }
        }
        let _ = write_half.eof().await;
    });

    // Reader: output (stdout and stderr both go to the screen). It also
    // keeps the connection alive for as long as the shell runs.
    let keep_alive = client.clone();
    tokio::spawn(async move {
        let _keep_alive = keep_alive;
        while let Some(msg) = read_half.wait().await {
            match msg {
                ChannelMsg::Data { data } | ChannelMsg::ExtendedData { data, .. } => {
                    if output.send(data.to_vec()).is_err() {
                        break;
                    }
                }
                ChannelMsg::ExitStatus { exit_status } => {
                    *exit.lock().unwrap() = Some(exit_status as i32);
                }
                ChannelMsg::ExitSignal { .. } => {
                    exit.lock().unwrap().get_or_insert(-1);
                }
                ChannelMsg::Close => break,
                _ => {}
            }
        }
        // Dropping `output` makes the reader see EOF.
    });
    Ok(())
}

impl SshClient {
    /// Open a login shell with a PTY of `size`, `TERM=xterm-256color`.
    pub fn open_shell(&self, size: WindowSize) -> Result<SshShell, SshError> {
        let client = self.clone();
        runtime().block_on(async move {
            let (parts, output, input) = pipes();
            attach_shell(&client, size, output, input, parts.exit.clone()).await?;
            Ok(parts.into_shell(client.host().alias.clone(), Some(client)))
        })
    }
}

fn pixels(cells: u16, cell: u16) -> u32 {
    u32::from(cells) * u32::from(cell)
}

fn closed() -> TransportError {
    TransportError::Io(std::io::Error::new(
        std::io::ErrorKind::BrokenPipe,
        "ssh channel closed",
    ))
}

impl Transport for SshShell {
    fn kind(&self) -> TransportKind {
        TransportKind::Ssh {
            host: self.host.clone(),
        }
    }

    fn take_reader(&mut self) -> Result<Box<dyn Read + Send>, TransportError> {
        self.reader
            .take()
            .map(|r| Box::new(r) as Box<dyn Read + Send>)
            .ok_or_else(|| TransportError::Other("reader already taken".into()))
    }

    fn take_writer(&mut self) -> Result<Box<dyn Write + Send>, TransportError> {
        Ok(Box::new(ChannelWriter {
            tx: self.cmd_tx.clone(),
        }))
    }

    fn resize(&mut self, size: WindowSize) -> Result<(), TransportError> {
        self.cmd_tx.send(Cmd::Resize(size)).map_err(|_| closed())
    }

    fn try_wait(&mut self) -> Option<i32> {
        *self.exit.lock().unwrap()
    }
}

struct ChannelReader {
    rx: std_mpsc::Receiver<Vec<u8>>,
    pending: Vec<u8>,
    pos: usize,
}

impl Read for ChannelReader {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        while self.pos >= self.pending.len() {
            match self.rx.recv() {
                Ok(chunk) => {
                    self.pending = chunk;
                    self.pos = 0;
                }
                Err(_) => return Ok(0), // channel closed: EOF
            }
        }
        let n = buf.len().min(self.pending.len() - self.pos);
        buf[..n].copy_from_slice(&self.pending[self.pos..self.pos + n]);
        self.pos += n;
        Ok(n)
    }
}

struct ChannelWriter {
    tx: mpsc::UnboundedSender<Cmd>,
}

impl Write for ChannelWriter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.tx.send(Cmd::Data(buf.to_vec())).map_err(|_| {
            std::io::Error::new(std::io::ErrorKind::BrokenPipe, "ssh channel closed")
        })?;
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}
