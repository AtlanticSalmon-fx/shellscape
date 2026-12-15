//! SSH transport (planned, built on `russh`).
//!
//! An SSH channel with a PTY request is just another [`Transport`], so the
//! emulator, command blocks, plugins and UI work identically for remote
//! sessions. Richer remote features (file browser, system monitor) will use
//! extra SSH channels (SFTP, exec) next to the shell channel, not a separate
//! agent installed on the server.

pub mod config;

pub use config::{HostConfig, SshConfig};

use shellscape_core::{TransportError, WindowSize};

#[derive(Debug, Clone)]
pub struct SshTarget {
    pub host: String,
    pub port: u16,
    pub user: String,
}

#[derive(Debug, Clone)]
pub enum SshAuth {
    Agent,
    KeyFile(std::path::PathBuf),
    Password,
}

/// Placeholder: returns an error until the russh integration lands.
pub fn connect(
    _target: &SshTarget,
    _auth: SshAuth,
    _size: WindowSize,
) -> Result<Box<dyn shellscape_core::Transport>, TransportError> {
    Err(TransportError::Other(
        "SSH transport not implemented yet".into(),
    ))
}
