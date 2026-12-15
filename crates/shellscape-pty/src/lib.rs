//! Local shell transport backed by `portable-pty` (Unix PTY / Windows ConPTY).

use std::io::{Read, Write};
use std::path::PathBuf;

use portable_pty::{Child, CommandBuilder, MasterPty, PtySize, native_pty_system};
use shellscape_core::{Transport, TransportError, TransportKind, WindowSize};

#[derive(Debug, Clone, Default)]
pub struct PtyOptions {
    /// Program to run; `None` = the user's default shell.
    pub program: Option<String>,
    pub args: Vec<String>,
    pub cwd: Option<PathBuf>,
    pub env: Vec<(String, String)>,
}

pub struct LocalPty {
    master: Box<dyn MasterPty + Send>,
    child: Box<dyn Child + Send + Sync>,
}

fn pty_size(s: WindowSize) -> PtySize {
    PtySize {
        cols: s.cols,
        rows: s.rows,
        pixel_width: s.cols.saturating_mul(s.cell_width),
        pixel_height: s.rows.saturating_mul(s.cell_height),
    }
}

fn err(e: impl std::fmt::Display) -> TransportError {
    TransportError::Other(e.to_string())
}

impl LocalPty {
    pub fn spawn(opts: PtyOptions, size: WindowSize) -> Result<Self, TransportError> {
        let pair = native_pty_system().openpty(pty_size(size)).map_err(err)?;
        let mut cmd = match &opts.program {
            Some(p) => {
                let mut c = CommandBuilder::new(p);
                c.args(&opts.args);
                c
            }
            None => CommandBuilder::new_default_prog(),
        };
        if let Some(cwd) = opts.cwd.clone().or_else(|| std::env::current_dir().ok()) {
            cmd.cwd(cwd);
        }
        cmd.env("TERM", "xterm-256color");
        cmd.env("COLORTERM", "truecolor");
        for (k, v) in &opts.env {
            cmd.env(k, v);
        }
        let child = pair.slave.spawn_command(cmd).map_err(err)?;
        // Drop our copy of the slave so EOF is delivered when the child exits.
        drop(pair.slave);
        Ok(Self {
            master: pair.master,
            child,
        })
    }
}

impl Transport for LocalPty {
    fn kind(&self) -> TransportKind {
        TransportKind::LocalPty
    }

    fn take_reader(&mut self) -> Result<Box<dyn Read + Send>, TransportError> {
        self.master.try_clone_reader().map_err(err)
    }

    fn take_writer(&mut self) -> Result<Box<dyn Write + Send>, TransportError> {
        self.master.take_writer().map_err(err)
    }

    fn resize(&mut self, size: WindowSize) -> Result<(), TransportError> {
        self.master.resize(pty_size(size)).map_err(err)
    }

    fn try_wait(&mut self) -> Option<i32> {
        self.child
            .try_wait()
            .ok()
            .flatten()
            .map(|s| s.exit_code() as i32)
    }
}

impl Drop for LocalPty {
    fn drop(&mut self) {
        let _ = self.child.kill();
    }
}
