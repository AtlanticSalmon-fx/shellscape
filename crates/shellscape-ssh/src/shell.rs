//! The interactive remote shell as a [`Transport`].
//!
//! A pump task on the SSH runtime moves bytes between the channel and two
//! queues, so the terminal engine reads and writes it exactly like
//! a local PTY.

use std::io::{Read, Write};
use std::sync::{Arc, Mutex};

use russh::ChannelMsg;
use shellscape_core::{Transport, TransportError, TransportKind, WindowSize};
use tokio::sync::mpsc;

use crate::client::{SshClient, SshError, runtime};

pub(crate) enum Cmd {
    Data(Vec<u8>),
    Resize(WindowSize),
    /// The pane was closed.
    Close,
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

/// Remote output on its way to the terminal. Bounded: when the terminal
/// can't keep up, the remote program waits instead of filling our memory.
pub(crate) type Output = mpsc::Sender<Vec<u8>>;
pub(crate) type Input = mpsc::UnboundedReceiver<Cmd>;
pub(crate) type ExitSlot = Arc<Mutex<Option<i32>>>;

/// Chunks (up to 32 KiB each) waiting for the terminal.
const OUTPUT_CHUNKS: usize = 32;

/// Plumbing shared by [`SshShell`] variants: the std side the terminal
/// engine uses, and the async side the pump tasks use.
pub(crate) fn pipes() -> (SshShellParts, Output, Input) {
    let (cmd_tx, cmd_rx) = mpsc::unbounded_channel::<Cmd>();
    let (data_tx, data_rx) = mpsc::channel::<Vec<u8>>(OUTPUT_CHUNKS);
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

/// How a shell session ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Ended {
    /// The remote shell exited (or the pane went away).
    Exited(i32),
    /// The connection dropped under it (network loss, server restart).
    Lost,
}

/// Open a login shell with a PTY of `size` on `client`.
async fn open_pty_shell(
    client: &SshClient,
    size: WindowSize,
) -> Result<russh::Channel<russh::client::Msg>, SshError> {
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
    Ok(ch)
}

/// Move bytes between `ch` and the pane until the shell ends. `input`
/// stays with the caller, so a dropped connection can be replaced under the
/// same pane. `size` tracks resizes.
async fn pump(
    client: &SshClient,
    ch: russh::Channel<russh::client::Msg>,
    size: &mut WindowSize,
    output: &Output,
    input: &mut Input,
) -> Ended {
    let (mut read_half, write_half) = ch.split();
    // Input and output don't wait for each other: a write may have to wait
    // for the server, which may be waiting for its output to be read (a
    // large paste that is echoed), and Ctrl+C has to get through while the
    // terminal is busy.
    let write = async {
        loop {
            let r = match input.recv().await {
                None | Some(Cmd::Close) => {
                    let _ = write_half.eof().await;
                    let _ = write_half.close().await;
                    return Wrote::Closed;
                }
                Some(Cmd::Data(bytes)) => write_half.data_bytes(bytes).await,
                Some(Cmd::Resize(s)) => {
                    *size = s;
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
                // Give the session a moment to notice a dead link.
                tokio::time::sleep(std::time::Duration::from_millis(200)).await;
                return Wrote::Failed;
            }
        }
    };
    let mut status: Option<i32> = None;
    let read = async {
        loop {
            match read_half.wait().await {
                Some(ChannelMsg::Data { data } | ChannelMsg::ExtendedData { data, .. }) => {
                    if output.send(data.to_vec()).await.is_err() {
                        status.get_or_insert(0);
                        return;
                    }
                }
                Some(ChannelMsg::ExitStatus { exit_status }) => status = Some(exit_status as i32),
                Some(ChannelMsg::ExitSignal { .. }) => {
                    status.get_or_insert(-1);
                }
                Some(ChannelMsg::Close) | None => {
                    if status.is_none() {
                        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
                    }
                    return;
                }
                Some(_) => {}
            }
        }
    };
    let closed = tokio::select! {
        w = write => matches!(w, Wrote::Closed),
        () = read => false,
    };
    match status {
        Some(code) => Ended::Exited(code),
        None if closed => Ended::Exited(0),
        None if client.is_closed() => Ended::Lost,
        None => Ended::Exited(0),
    }
}

/// Why writing to the remote shell stopped.
enum Wrote {
    /// The pane was closed.
    Closed,
    Failed,
}

/// Run a shell on `client` in the pane until it ends, keeping `input` for
/// the caller. Errors only if the shell could not be started.
pub(crate) async fn run_shell(
    client: &SshClient,
    size: &mut WindowSize,
    output: &Output,
    input: &mut Input,
) -> Result<Ended, SshError> {
    let ch = open_pty_shell(client, *size).await?;
    Ok(pump(client, ch, size, output, input).await)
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
    let ch = open_pty_shell(client, size).await?;
    // The task keeps the connection alive for as long as the shell runs.
    let client = client.clone();
    tokio::spawn(async move {
        let mut size = size;
        let code = match pump(&client, ch, &mut size, &output, &mut input).await {
            Ended::Exited(code) => code,
            Ended::Lost => 255,
        };
        exit.lock().unwrap().get_or_insert(code);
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

    fn kill(&mut self) {
        let _ = self.cmd_tx.send(Cmd::Close);
    }
}

struct ChannelReader {
    rx: mpsc::Receiver<Vec<u8>>,
    pending: Vec<u8>,
    pos: usize,
}

impl Read for ChannelReader {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        while self.pos >= self.pending.len() {
            match self.rx.blocking_recv() {
                Some(chunk) => {
                    self.pending = chunk;
                    self.pos = 0;
                }
                None => return Ok(0), // channel closed: EOF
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
