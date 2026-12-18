//! SSH transport and remote features, built on `russh`.
//!
//! An SSH channel with a PTY request is just another [`Transport`], so the
//! emulator, command blocks, plugins and UI work identically for remote
//! sessions. Richer remote features (file browser, system monitor) use extra
//! channels (SFTP, exec) on the same connection, not an agent installed on
//! the server.
//!
//! ```no_run
//! use shellscape_ssh::{ConnectOptions, SshClient, SshConfig};
//! use shellscape_core::WindowSize;
//!
//! let cfg = SshConfig::load_user();
//! let opts = ConnectOptions::new(cfg.resolve("my-server"));
//! let client = SshClient::connect(&opts)?;
//! let shell = client.open_shell(WindowSize::cells(80, 24))?; // a Transport
//! # Ok::<(), shellscape_ssh::SshError>(())
//! ```
//!
//! [`Transport`]: shellscape_core::Transport

pub mod browser_view;
pub mod client;
pub mod config;
pub mod interactive;
pub mod monitor;
pub mod monitor_view;
pub mod probe;
pub mod sftp;
pub mod shell;
pub mod transfers;

pub use browser_view::FileBrowserPane;
pub use client::{
    AgentSource, ConnectOptions, ExecOutput, HostKeyPolicy, SshClient, SshError, WeakSshClient,
};
pub use config::{HostConfig, SshConfig};
pub use interactive::{connect_in_terminal, shared_client};
pub use monitor::{Monitor, MonitorHandle, Snapshot};
pub use monitor_view::MonitorPane;
pub use probe::{Reach, probe};
pub use sftp::{EntryKind, Progress, RemoteEntry, RemoteFs};
pub use shell::SshShell;
