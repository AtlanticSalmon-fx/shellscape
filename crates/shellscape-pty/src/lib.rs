//! Local shell transport backed by `portable-pty` (Unix PTY / Windows ConPTY).

mod integration;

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
    /// Inject OSC 133 shell integration (zsh, fish) for command blocks.
    pub shell_integration: bool,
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

/// The process's working directory, unless it is `/` (what an app launched
/// from Finder/Dock gets), in which case the user's home directory.
fn default_cwd() -> Option<PathBuf> {
    let cwd = std::env::current_dir().ok();
    if cwd.as_deref().is_some_and(|p| p.parent().is_some()) {
        return cwd;
    }
    std::env::var_os("HOME").map(PathBuf::from).or(cwd)
}

/// Whether a locale is already chosen, by our environment or `extra`.
fn has_locale(extra: &[(String, String)]) -> bool {
    const VARS: [&str; 3] = ["LC_ALL", "LC_CTYPE", "LANG"];
    VARS.iter()
        .any(|v| std::env::var(v).is_ok_and(|s| !s.is_empty()))
        || extra
            .iter()
            .any(|(k, v)| VARS.contains(&k.as_str()) && !v.is_empty())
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
        if opts.shell_integration {
            let shell = opts
                .program
                .clone()
                .or_else(|| std::env::var("SHELL").ok())
                .unwrap_or_default();
            integration::apply(&mut cmd, &shell);
        }
        if let Some(cwd) = opts.cwd.clone().or_else(default_cwd) {
            // Shells trust $PWD when it names the same directory, so a
            // symlinked path (/tmp on macOS) is kept as the user typed it.
            cmd.env("PWD", &cwd);
            cmd.cwd(cwd);
        }
        cmd.env("TERM", "xterm-256color");
        // GUI apps often start without a locale (e.g. from Finder on macOS);
        // a shell in the C locale mangles multi-byte input such as Chinese.
        if cfg!(unix) && !has_locale(&opts.env) {
            cmd.env("LANG", "en_US.UTF-8");
        }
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

    fn kill(&mut self) {
        let _ = self.child.kill();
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
