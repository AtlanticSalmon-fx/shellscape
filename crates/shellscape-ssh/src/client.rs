//! An authenticated SSH connection.
//!
//! One [`SshClient`] is one TCP connection. Everything remote runs as a
//! separate channel on it: the interactive shell ([`SshClient::open_shell`]),
//! one-off commands ([`SshClient::exec`]) and, later, SFTP. Nothing has to be
//! installed on the server.
//!
//! The API is blocking so frontends can call it from plain threads; the
//! async russh work runs on a small shared tokio runtime.

use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use russh::client::AuthResult;
use russh::client::{self, Handle, KeyboardInteractiveAuthResponse};
use russh::keys::{self, HashAlg, PrivateKeyWithHashAlg, PublicKey, PublicKeyOrCertificate};
use russh::{ChannelMsg, Disconnect};
use russh::{MethodKind, MethodSet};
use tokio::runtime::Runtime;

use crate::config::{HostConfig, SshConfig};

/// Errors from connecting, authenticating or running remote work.
#[derive(Debug, thiserror::Error)]
pub enum SshError {
    #[error("cannot connect to {addr}: {source}")]
    Connect {
        addr: String,
        source: std::io::Error,
    },
    #[error("connection to {0} timed out")]
    Timeout(String),
    /// The server's key is not in known_hosts. The UI should show the
    /// fingerprint, ask, and reconnect after [`HostKeyPolicy::accept`].
    #[error("unknown host key for {host} ({fingerprint})")]
    HostKeyUnknown { host: String, fingerprint: String },
    /// The server's key differs from the one recorded: possible MITM.
    #[error("HOST KEY CHANGED for {host} (known_hosts line {line}); refusing to connect")]
    HostKeyChanged { host: String, line: usize },
    #[error("authentication failed for {user}@{host} (tried: {tried})")]
    AuthFailed {
        user: String,
        host: String,
        tried: String,
        /// The server accepts passwords (directly or keyboard-interactive),
        /// so asking the user for one may help.
        password_allowed: bool,
    },
    #[error("ssh: {0}")]
    Protocol(String),
    #[error("sftp: {0}")]
    Sftp(String),
    #[error("{path}: {source}")]
    LocalIo {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("cancelled")]
    Cancelled,
    #[error("{0}")]
    Unsupported(String),
}

impl From<russh::Error> for SshError {
    fn from(e: russh::Error) -> Self {
        SshError::Protocol(e.to_string())
    }
}

impl From<SshError> for shellscape_core::TransportError {
    fn from(e: SshError) -> Self {
        shellscape_core::TransportError::Other(e.to_string())
    }
}

/// What to do with the server's host key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HostKeyPolicy {
    /// Accept only keys already in `known_hosts`; unknown keys fail with
    /// [`SshError::HostKeyUnknown`].
    Strict { known_hosts: PathBuf },
    /// Like `Strict`, but record unknown keys (OpenSSH's
    /// `StrictHostKeyChecking accept-new`). Changed keys still fail.
    AcceptNew { known_hosts: PathBuf },
    /// Like `Strict`, but also accept and record exactly these unknown keys
    /// (host as in [`SshError::HostKeyUnknown`], fingerprint): the ones the
    /// user was shown and said yes to.
    Accept {
        known_hosts: PathBuf,
        keys: Vec<(String, String)>,
    },
}

impl HostKeyPolicy {
    /// The user accepted this key of an unknown host. Any other key, of this
    /// host or another one on the way there, still has to be asked about.
    pub fn accept(&mut self, host: String, fingerprint: String) {
        let accepted = (host, fingerprint);
        match self {
            HostKeyPolicy::Accept { keys, .. } => keys.push(accepted),
            HostKeyPolicy::Strict { known_hosts } => {
                *self = HostKeyPolicy::Accept {
                    known_hosts: std::mem::take(known_hosts),
                    keys: vec![accepted],
                }
            }
            HostKeyPolicy::AcceptNew { .. } => {}
        }
    }

    /// `Strict` against `~/.ssh/known_hosts`.
    pub fn strict_default() -> Self {
        HostKeyPolicy::Strict {
            known_hosts: default_ssh_dir().join("known_hosts"),
        }
    }

    /// `AcceptNew` against `~/.ssh/known_hosts`.
    pub fn accept_new_default() -> Self {
        HostKeyPolicy::AcceptNew {
            known_hosts: default_ssh_dir().join("known_hosts"),
        }
    }
}

/// How to reach the SSH agent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AgentSource {
    /// `$SSH_AUTH_SOCK` on Unix, the OpenSSH agent pipe on Windows.
    Default,
    /// A specific Unix socket.
    Socket(PathBuf),
    /// Don't use an agent.
    Disabled,
}

/// Everything needed to open a connection.
#[derive(Debug, Clone)]
pub struct ConnectOptions {
    pub host: HostConfig,
    /// ProxyJump chain, outermost first. Empty = connect directly.
    pub jumps: Vec<HostConfig>,
    pub host_key: HostKeyPolicy,
    pub agent: AgentSource,
    /// Tried after keys, if the server allows passwords.
    pub password: Option<String>,
    /// For encrypted private key files.
    pub key_passphrase: Option<String>,
    pub connect_timeout: Duration,
    /// Send a keepalive when the link is idle this long; three missed
    /// replies count as a dropped connection.
    pub keepalive: Option<Duration>,
}

impl ConnectOptions {
    pub fn new(host: HostConfig) -> Self {
        Self {
            host,
            jumps: Vec::new(),
            host_key: HostKeyPolicy::strict_default(),
            agent: AgentSource::Default,
            password: None,
            key_passphrase: None,
            connect_timeout: Duration::from_secs(15),
            keepalive: Some(Duration::from_secs(15)),
        }
    }
}

impl ConnectOptions {
    /// Options for what the user would type after `ssh`, with its
    /// ProxyJump chain resolved from `config` (jump hosts' own ProxyJump
    /// lines are followed too).
    pub fn for_destination(config: &SshConfig, dest: &str) -> Self {
        let host = config.resolve_destination(dest);
        let mut jumps = Vec::new();
        collect_jumps(config, host.proxy_jump.as_deref(), &mut jumps, 0);
        let mut o = Self::new(host);
        o.jumps = jumps;
        o
    }
}

/// Resolve a ProxyJump value (`a,b,c`; each `[user@]host[:port]`) into
/// hosts, outermost first.
fn collect_jumps(config: &SshConfig, spec: Option<&str>, out: &mut Vec<HostConfig>, depth: usize) {
    let Some(spec) = spec else { return };
    if depth > 8 {
        return;
    }
    for hop in spec.split(',').map(str::trim).filter(|s| !s.is_empty()) {
        let h = config.resolve_destination(hop);
        // A jump host may itself sit behind another one.
        collect_jumps(config, h.proxy_jump.as_deref(), out, depth + 1);
        out.push(h);
    }
}

/// Most output kept from a command run with [`SshClient::exec`].
const MAX_EXEC_OUTPUT: usize = 64 << 20;

/// Result of a remote command run with [`SshClient::exec`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ExecOutput {
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    /// `None` if the server closed the channel without an exit status
    /// (e.g. the command was killed by a signal).
    pub status: Option<u32>,
}

impl ExecOutput {
    pub fn stdout_str(&self) -> String {
        String::from_utf8_lossy(&self.stdout).into_owned()
    }
}

/// The tokio runtime all SSH connections share. Two workers are plenty: the
/// work is I/O bound.
pub(crate) fn runtime() -> &'static Runtime {
    static RT: OnceLock<Runtime> = OnceLock::new();
    RT.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("shellscape-ssh")
            .enable_all()
            .build()
            .expect("failed to start the SSH runtime")
    })
}

pub(crate) fn default_ssh_dir() -> PathBuf {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .unwrap_or_default()
        .join(".ssh")
}

/// russh callback object: checks the host key against known_hosts.
pub(crate) struct ClientHandler {
    host: String,
    port: u16,
    policy: HostKeyPolicy,
    /// Set when the key check fails, so `connect` can report why.
    rejection: Arc<std::sync::Mutex<Option<SshError>>>,
}

impl client::Handler for ClientHandler {
    type Error = russh::Error;

    async fn check_server_key(
        &mut self,
        server_key: &PublicKeyOrCertificate,
    ) -> Result<bool, Self::Error> {
        let key: PublicKey = match server_key {
            PublicKeyOrCertificate::PublicKey { key, .. } => key.clone(),
            // Host certificates: verify the embedded key like a plain one.
            PublicKeyOrCertificate::Certificate(cert) => {
                PublicKey::new(cert.public_key().clone(), "")
            }
        };
        let (path, accept_new) = match &self.policy {
            HostKeyPolicy::Strict { known_hosts } => (known_hosts, false),
            HostKeyPolicy::AcceptNew { known_hosts } => (known_hosts, true),
            HostKeyPolicy::Accept { known_hosts, keys } => {
                let fingerprint = key.fingerprint(HashAlg::Sha256).to_string();
                let accepted = keys
                    .iter()
                    .any(|(h, f)| *h == self.host && *f == fingerprint);
                (known_hosts, accepted)
            }
        };
        let verdict = match keys::check_known_hosts_path(&self.host, self.port, &key, path) {
            Ok(true) => Ok(()),
            Ok(false) if accept_new => {
                if let Err(e) =
                    keys::known_hosts::learn_known_hosts_path(&self.host, self.port, &key, path)
                {
                    log::warn!("could not record host key in {}: {e}", path.display());
                }
                Ok(())
            }
            Ok(false) => Err(SshError::HostKeyUnknown {
                host: self.host.clone(),
                fingerprint: key.fingerprint(HashAlg::Sha256).to_string(),
            }),
            Err(keys::Error::KeyChanged { line }) => Err(SshError::HostKeyChanged {
                host: self.host.clone(),
                line,
            }),
            // A missing known_hosts file is just "unknown".
            Err(_) if !path.exists() && accept_new => {
                if let Err(e) =
                    keys::known_hosts::learn_known_hosts_path(&self.host, self.port, &key, path)
                {
                    log::warn!("could not create {}: {e}", path.display());
                }
                Ok(())
            }
            Err(_) if !path.exists() => Err(SshError::HostKeyUnknown {
                host: self.host.clone(),
                fingerprint: key.fingerprint(HashAlg::Sha256).to_string(),
            }),
            Err(e) => Err(SshError::Protocol(format!("known_hosts: {e}"))),
        };
        match verdict {
            Ok(()) => Ok(true),
            Err(e) => {
                *self.rejection.lock().unwrap() = Some(e);
                Ok(false)
            }
        }
    }
}

/// An authenticated connection to one server. Cheap to clone; the
/// connection closes when the last clone is dropped.
#[derive(Clone)]
pub struct SshClient {
    pub(crate) handle: Arc<Handle<ClientHandler>>,
    host: HostConfig,
    user: String,
    /// Connections to ProxyJump hosts the session is tunnelled through.
    _jumps: Vec<Arc<Handle<ClientHandler>>>,
}

impl std::fmt::Debug for SshClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SshClient")
            .field("host", &self.host.alias)
            .field("user", &self.user)
            .finish()
    }
}

impl SshClient {
    /// Connect and authenticate (blocking).
    pub fn connect(opts: &ConnectOptions) -> Result<Self, SshError> {
        runtime().block_on(Self::connect_async(opts.clone()))
    }

    pub(crate) async fn connect_async(opts: ConnectOptions) -> Result<Self, SshError> {
        // Hop through the jump hosts first (ProxyJump), each one tunnelling
        // the next connection through a direct-tcpip channel.
        let mut jumps: Vec<Arc<Handle<ClientHandler>>> = Vec::new();
        for j in &opts.jumps {
            let (h, _) = open_hop(j, &opts, jumps.last().map(|h| &**h), false).await?;
            jumps.push(Arc::new(h));
        }
        let (handle, user) = open_hop(&opts.host, &opts, jumps.last().map(|h| &**h), true).await?;
        Ok(Self {
            handle: Arc::new(handle),
            host: opts.host,
            user,
            _jumps: jumps,
        })
    }

    pub fn host(&self) -> &HostConfig {
        &self.host
    }

    pub fn user(&self) -> &str {
        &self.user
    }

    /// Run `command` on the server (via the user's login shell, like
    /// `ssh host command`) and collect its output.
    pub fn exec(&self, command: &str) -> Result<ExecOutput, SshError> {
        runtime().block_on(self.exec_async(command))
    }

    pub(crate) async fn exec_async(&self, command: &str) -> Result<ExecOutput, SshError> {
        let mut ch = self.handle.channel_open_session().await?;
        ch.exec(true, command).await?;
        let mut out = ExecOutput::default();
        while let Some(msg) = ch.wait().await {
            match msg {
                ChannelMsg::Data { data } if out.stdout.len() + data.len() > MAX_EXEC_OUTPUT => {
                    return Err(SshError::Protocol("too much output".into()));
                }
                ChannelMsg::ExtendedData { data, .. }
                    if out.stderr.len() + data.len() > MAX_EXEC_OUTPUT =>
                {
                    return Err(SshError::Protocol("too much output".into()));
                }
                ChannelMsg::Data { data } => out.stdout.extend_from_slice(&data),
                ChannelMsg::ExtendedData { data, ext: 1 } => out.stderr.extend_from_slice(&data),
                ChannelMsg::ExitStatus { exit_status } => out.status = Some(exit_status),
                ChannelMsg::Failure => {
                    return Err(SshError::Protocol("server refused exec".into()));
                }
                ChannelMsg::Close => break,
                _ => {}
            }
        }
        Ok(out)
    }

    /// A reference that doesn't keep the connection open.
    pub fn downgrade(&self) -> WeakSshClient {
        WeakSshClient {
            handle: Arc::downgrade(&self.handle),
            jumps: self._jumps.iter().map(Arc::downgrade).collect(),
            host: self.host.clone(),
            user: self.user.clone(),
        }
    }

    /// Whether the connection has gone away (network drop, server exit).
    pub fn is_closed(&self) -> bool {
        self.handle.is_closed()
    }

    /// Close the connection politely. Dropping all clones also closes it.
    pub fn disconnect(&self) {
        let h = self.handle.clone();
        runtime().block_on(async move {
            let _ = h.disconnect(Disconnect::ByApplication, "", "en").await;
        });
    }
}

/// Connect to one host, directly or through `via`, and authenticate.
/// Only the final hop (`last`) may use the password from `opts`.
async fn open_hop(
    host: &HostConfig,
    opts: &ConnectOptions,
    via: Option<&Handle<ClientHandler>>,
    last: bool,
) -> Result<(Handle<ClientHandler>, String), SshError> {
    let user = host.user.clone().unwrap_or_else(local_user);
    let addr = format!("{}:{}", host.hostname, host.port);
    let config = Arc::new(client::Config {
        keepalive_interval: opts.keepalive,
        keepalive_max: 3,
        ..Default::default()
    });
    let rejection = Arc::new(std::sync::Mutex::new(None));
    let handler = ClientHandler {
        host: host.hostname.clone(),
        port: host.port,
        policy: opts.host_key.clone(),
        rejection: rejection.clone(),
    };

    let handshake = async {
        match via {
            Some(jump) => {
                let ch = jump
                    .channel_open_direct_tcpip(
                        host.hostname.clone(),
                        host.port.into(),
                        "127.0.0.1",
                        0,
                    )
                    .await
                    .map_err(|e| SshError::Connect {
                        addr: addr.clone(),
                        source: std::io::Error::other(e.to_string()),
                    })?;
                client::connect_stream(config, ch.into_stream(), handler)
                    .await
                    .map_err(|e| rejection.lock().unwrap().take().unwrap_or(e.into()))
            }
            None => {
                let tcp = tokio::net::TcpStream::connect((host.hostname.as_str(), host.port))
                    .await
                    .map_err(|source| SshError::Connect {
                        addr: addr.clone(),
                        source,
                    })?;
                tcp.set_nodelay(true).ok();
                client::connect_stream(config, tcp, handler)
                    .await
                    .map_err(|e| rejection.lock().unwrap().take().unwrap_or(e.into()))
            }
        }
    };
    let mut handle = tokio::time::timeout(opts.connect_timeout, handshake)
        .await
        .map_err(|_| SshError::Timeout(addr))??;

    let mut tried = Vec::new();
    let mut methods = None;
    // Each hop authenticates with its own keys; only the destination
    // gets the password the user typed.
    let auth_opts = &ConnectOptions {
        host: host.clone(),
        password: if last { opts.password.clone() } else { None },
        ..opts.clone()
    };
    if authenticate(&mut handle, &user, auth_opts, &mut tried, &mut methods).await? {
        return Ok((handle, user));
    }
    let password_allowed = last
        && methods.as_ref().is_none_or(|m: &MethodSet| {
            m.contains(&MethodKind::Password) || m.contains(&MethodKind::KeyboardInteractive)
        });
    Err(SshError::AuthFailed {
        user,
        host: host.alias.clone(),
        password_allowed,
        tried: if tried.is_empty() {
            "nothing".into()
        } else {
            tried.join(", ")
        },
    })
}

/// See [`SshClient::downgrade`].
#[derive(Clone)]
pub struct WeakSshClient {
    handle: std::sync::Weak<Handle<ClientHandler>>,
    jumps: Vec<std::sync::Weak<Handle<ClientHandler>>>,
    host: HostConfig,
    user: String,
}

impl WeakSshClient {
    /// The client, if some clone still holds it open and it is alive.
    pub fn upgrade(&self) -> Option<SshClient> {
        let handle = self.handle.upgrade()?;
        let jumps = self
            .jumps
            .iter()
            .map(std::sync::Weak::upgrade)
            .collect::<Option<Vec<_>>>()?;
        let c = SshClient {
            handle,
            host: self.host.clone(),
            user: self.user.clone(),
            _jumps: jumps,
        };
        (!c.is_closed()).then_some(c)
    }
}

pub(crate) fn local_user() -> String {
    std::env::var("USER")
        .or_else(|_| std::env::var("USERNAME"))
        .unwrap_or_else(|_| "root".into())
}

/// Default key files OpenSSH tries when the config names none.
fn default_identity_files() -> Vec<PathBuf> {
    let dir = default_ssh_dir();
    ["id_ed25519", "id_ecdsa", "id_rsa"]
        .iter()
        .map(|n| dir.join(n))
        .collect()
}

/// Public halves of the configured key files, for `IdentitiesOnly`.
fn configured_public_keys(files: &[PathBuf]) -> Vec<PublicKey> {
    files
        .iter()
        .filter_map(|f| {
            let mut pub_path = f.clone().into_os_string();
            pub_path.push(".pub");
            keys::load_public_key(Path::new(&pub_path))
                .ok()
                .or_else(|| {
                    keys::load_secret_key(f, None)
                        .ok()
                        .map(|k| k.public_key().clone())
                })
        })
        .collect()
}

/// Try agent keys, then key files, then password. Returns Ok(true) on success.
async fn authenticate(
    handle: &mut Handle<ClientHandler>,
    user: &str,
    opts: &ConnectOptions,
    tried: &mut Vec<String>,
    methods: &mut Option<MethodSet>,
) -> Result<bool, SshError> {
    // Like OpenSSH, ask with "none" first: it tells us which methods the
    // server accepts (and a few servers let us straight in).
    match handle.authenticate_none(user).await? {
        AuthResult::Success => return Ok(true),
        AuthResult::Failure {
            remaining_methods, ..
        } => *methods = Some(remaining_methods),
    }
    let allows = |m: &Option<MethodSet>, k: MethodKind| m.as_ref().is_none_or(|s| s.contains(&k));
    let rsa_hash = handle.best_supported_rsa_hash().await?.flatten();
    let files = if opts.host.identity_files.is_empty() {
        default_identity_files()
    } else {
        opts.host.identity_files.clone()
    };

    // 1. Agent.
    let agent = if allows(methods, MethodKind::PublicKey) {
        connect_agent(&opts.agent).await
    } else {
        None
    };
    if let Some(mut agent) = agent {
        let only: Option<Vec<PublicKey>> = opts
            .host
            .identities_only
            .then(|| configured_public_keys(&files));
        let ids = agent.request_identities().await.unwrap_or_default();
        for id in ids {
            let key = id.public_key().into_owned();
            if only
                .as_ref()
                .is_some_and(|o| !o.iter().any(|k| k.key_data() == key.key_data()))
            {
                continue;
            }
            tried.push(format!("agent:{}", key.algorithm()));
            let hash = if key.algorithm().is_rsa() {
                rsa_hash
            } else {
                None
            };
            match handle
                .authenticate_publickey_with(user, key, hash, &mut agent)
                .await
            {
                Ok(AuthResult::Success) => return Ok(true),
                Ok(AuthResult::Failure {
                    remaining_methods, ..
                }) => *methods = Some(remaining_methods),
                Err(e) => log::debug!("agent signing failed: {e}"),
            }
        }
    }

    // 2. Key files.
    for f in files.iter().filter(|f| f.exists()) {
        if !allows(methods, MethodKind::PublicKey) {
            break;
        }
        let key = match keys::load_secret_key(f, opts.key_passphrase.as_deref()) {
            Ok(k) => k,
            Err(e) => {
                tried.push(format!("{} (unreadable: {e})", f.display()));
                continue;
            }
        };
        tried.push(f.display().to_string());
        let hash = if key.algorithm().is_rsa() {
            rsa_hash
        } else {
            None
        };
        match handle
            .authenticate_publickey(user, PrivateKeyWithHashAlg::new(Arc::new(key), hash))
            .await?
        {
            AuthResult::Success => return Ok(true),
            AuthResult::Failure {
                remaining_methods, ..
            } => *methods = Some(remaining_methods),
        }
    }

    // 3. Password, directly or through keyboard-interactive (what PAM
    // setups often offer instead).
    let Some(pw) = &opts.password else {
        return Ok(false);
    };
    if allows(methods, MethodKind::Password) {
        tried.push("password".into());
        match handle.authenticate_password(user, pw).await? {
            AuthResult::Success => return Ok(true),
            AuthResult::Failure {
                remaining_methods, ..
            } => *methods = Some(remaining_methods),
        }
    } else if allows(methods, MethodKind::KeyboardInteractive) {
        tried.push("keyboard-interactive".into());
        let mut reply = handle
            .authenticate_keyboard_interactive_start(user, None)
            .await?;
        // A server may send a few rounds (e.g. an empty info request).
        for _ in 0..5 {
            match reply {
                KeyboardInteractiveAuthResponse::Success => return Ok(true),
                KeyboardInteractiveAuthResponse::Failure {
                    remaining_methods, ..
                } => {
                    *methods = Some(remaining_methods);
                    break;
                }
                KeyboardInteractiveAuthResponse::InfoRequest { prompts, .. } => {
                    let answers = prompts
                        .iter()
                        .map(|p| if p.echo { String::new() } else { pw.clone() })
                        .collect();
                    reply = handle
                        .authenticate_keyboard_interactive_respond(answers)
                        .await?;
                }
            }
        }
    }
    Ok(false)
}

#[cfg(unix)]
type Agent = keys::agent::client::AgentClient<tokio::net::UnixStream>;
#[cfg(windows)]
type Agent = keys::agent::client::AgentClient<tokio::net::windows::named_pipe::NamedPipeClient>;

#[cfg(unix)]
async fn connect_agent(src: &AgentSource) -> Option<Agent> {
    let path = match src {
        AgentSource::Disabled => return None,
        AgentSource::Socket(p) => p.clone(),
        AgentSource::Default => PathBuf::from(std::env::var_os("SSH_AUTH_SOCK")?),
    };
    keys::agent::client::AgentClient::connect_uds(path)
        .await
        .ok()
}

#[cfg(windows)]
async fn connect_agent(src: &AgentSource) -> Option<Agent> {
    let pipe = match src {
        AgentSource::Disabled => return None,
        AgentSource::Socket(p) => p.clone().into_os_string(),
        AgentSource::Default => r"\\.\pipe\openssh-ssh-agent".into(),
    };
    keys::agent::client::AgentClient::connect_named_pipe(pipe)
        .await
        .ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn proxy_jump_chains_are_resolved() {
        let cfg = SshConfig::parse(
            "Host target\n  HostName 10.0.0.9\n  ProxyJump bastion,ops@inner:2222\n\
             Host bastion\n  HostName b.example.com\n  User jump\n\
             Host inner\n  ProxyJump edge\n\
             Host direct\n  ProxyJump none\n",
            None,
        );
        let o = ConnectOptions::for_destination(&cfg, "target");
        let hops: Vec<(String, Option<String>, u16)> = o
            .jumps
            .iter()
            .map(|h| (h.hostname.clone(), h.user.clone(), h.port))
            .collect();
        assert_eq!(
            hops,
            vec![
                ("b.example.com".into(), Some("jump".into()), 22),
                ("edge".into(), None, 22),
                ("inner".into(), Some("ops".into()), 2222),
            ]
        );
        assert_eq!(o.host.hostname, "10.0.0.9");
        assert!(
            ConnectOptions::for_destination(&cfg, "direct")
                .jumps
                .is_empty()
        );
    }
}
