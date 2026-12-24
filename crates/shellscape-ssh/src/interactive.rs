//! Connect inside the terminal, the way the `ssh` command does.
//!
//! [`connect_in_terminal`] returns a [`Transport`] immediately; the
//! connection happens in the background, and anything that needs the user
//! (an unknown host key, a password, a key passphrase) is asked right in the
//! terminal pane. A frontend therefore needs no dialogs to open SSH tabs,
//! and never blocks its UI thread on the network.
//!
//! [`Transport`]: shellscape_core::Transport

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

use shellscape_core::WindowSize;

use crate::client::{ConnectOptions, HostKeyPolicy, SshClient, SshError, WeakSshClient, runtime};
use crate::shell::{Cmd, Ended, Input, Output, SshShell, pipes, run_shell};

/// How many wrong passwords before giving up (OpenSSH's default).
const PASSWORD_TRIES: usize = 3;

/// Open connections, so another tab or split to the same place reuses the
/// connection (no second password prompt, instant start), like OpenSSH's
/// ControlMaster. Weak: a connection closes with its last session.
fn pool() -> &'static Mutex<HashMap<String, WeakSshClient>> {
    static POOL: OnceLock<Mutex<HashMap<String, WeakSshClient>>> = OnceLock::new();
    POOL.get_or_init(Default::default)
}

/// Same user, host, port and route = same connection.
fn pool_key(o: &ConnectOptions) -> String {
    let hop = |h: &crate::HostConfig| {
        format!(
            "{}@{}:{}",
            h.user.as_deref().unwrap_or(""),
            h.hostname,
            h.port
        )
    };
    let mut key = hop(&o.host);
    for j in &o.jumps {
        key.push_str(" via ");
        key.push_str(&hop(j));
    }
    key
}

/// The live connection terminal panes to this destination share, if one is
/// open (for side channels such as SFTP uploads from the UI).
pub fn shared_client(opts: &ConnectOptions) -> Option<SshClient> {
    pooled(&pool_key(opts))
}

fn pooled(key: &str) -> Option<SshClient> {
    let mut pool = pool().lock().unwrap();
    let c = pool
        .get(key)
        .and_then(WeakSshClient::upgrade)
        .filter(|c| !c.is_closed());
    if c.is_none() {
        pool.remove(key);
    }
    c
}

/// Waits between automatic reconnect attempts after a drop.
const RECONNECT_BACKOFF: [u64; 6] = [1, 2, 4, 8, 15, 30];

/// Start connecting and return the shell transport at once. See the module
/// docs. A live connection to the same destination is reused. If the
/// connection drops, the pane says so and reconnects by itself (Enter
/// retries at once, Ctrl+C closes).
pub fn connect_in_terminal(opts: ConnectOptions, size: WindowSize) -> SshShell {
    let (parts, output, input) = pipes();
    let exit = parts.exit.clone();
    let alias = opts.host.alias.clone();
    runtime().spawn(async move {
        let mut t = Term {
            output,
            input,
            size,
            line_dirty: false,
            retries: 0,
            closed: false,
        };
        let key = pool_key(&opts);
        let mut opts = opts;
        let mut reconnecting = false;
        loop {
            let connected = match pooled(&key) {
                Some(c) => Ok(c),
                None => t.connect(&mut opts).await.inspect(|c| {
                    pool().lock().unwrap().insert(key.clone(), c.downgrade());
                }),
            };
            let client = match connected {
                Ok(c) => c,
                Err(e) if reconnecting && e.transient => {
                    t.clear_status().await;
                    if t.wait_to_retry(&e.message).await {
                        continue;
                    }
                    *exit.lock().unwrap() = Some(255);
                    return;
                }
                Err(e) => {
                    *exit.lock().unwrap() = Some(255);
                    t.fail(&e.message).await;
                    t.wait_any_key().await;
                    return;
                }
            };
            t.clear_status().await;
            t.retries = 0;
            if reconnecting {
                t.say(&format!(
                    "\x1b[32m已重新连接到 {}\x1b[0m\x1b[2m（新的 shell 会话）\x1b[0m\n",
                    opts.host.alias
                ))
                .await;
            }
            let Term {
                output,
                input,
                size,
                ..
            } = &mut t;
            match run_shell(&client, size, output, input).await {
                Ok(Ended::Exited(code)) => {
                    *exit.lock().unwrap() = Some(code);
                    return;
                }
                Ok(Ended::Lost) => {
                    drop(client);
                    reconnecting = true;
                    t.say(&format!(
                        "\r\n\x1b[33m与 {} 的连接已断开。\x1b[0m\n",
                        opts.host.alias
                    ))
                    .await;
                    if !t.wait_to_retry("").await {
                        *exit.lock().unwrap() = Some(255);
                        return;
                    }
                }
                Err(e) => {
                    *exit.lock().unwrap() = Some(255);
                    t.fail(&e.to_string()).await;
                    t.wait_any_key().await;
                    return;
                }
            }
        }
    });
    parts.into_shell(alias, None)
}

/// A failed connect, and whether trying again later may help.
struct ConnectFailure {
    message: String,
    transient: bool,
}

impl From<String> for ConnectFailure {
    fn from(message: String) -> Self {
        Self {
            message,
            transient: false,
        }
    }
}

/// The terminal side while connecting: write text, read typed lines.
struct Term {
    output: Output,
    input: Input,
    size: WindowSize,
    /// Something is on the current line (the "Connecting…" status).
    line_dirty: bool,
    /// Reconnect attempts since the last good connection.
    retries: usize,
    /// The pane was closed: don't wait for keys.
    closed: bool,
}

impl Term {
    async fn say(&mut self, text: &str) {
        if self.line_dirty {
            let _ = self.output.send(b"\r\n".to_vec()).await;
            self.line_dirty = false;
        }
        let _ = self
            .output
            .send(text.replace('\n', "\r\n").into_bytes())
            .await;
    }

    async fn status(&mut self, text: &str) {
        let _ = self
            .output
            .send(format!("\x1b[2m{text}\x1b[0m").into_bytes())
            .await;
        self.line_dirty = true;
    }

    /// Erase the "Connecting…" line if nothing else was printed after it.
    async fn clear_status(&mut self) {
        if self.line_dirty {
            let _ = self.output.send(b"\r\x1b[2K".to_vec()).await;
            self.line_dirty = false;
        }
    }

    async fn fail(&mut self, msg: &str) {
        self.say(&format!(
            "\x1b[31m{msg}\x1b[0m\n\x1b[2m[press any key to close]\x1b[0m"
        ))
        .await;
    }

    /// Read a line the user types. `echo: false` for secrets. `None` if the
    /// user pressed Ctrl+C/Ctrl+D or the pane was closed.
    async fn read_line(&mut self, echo: bool) -> Option<String> {
        let mut line: Vec<u8> = Vec::new();
        loop {
            match self.input.recv().await? {
                Cmd::Close => {
                    self.closed = true;
                    return None;
                }
                Cmd::Resize(s) => self.size = s,
                Cmd::Data(bytes) => {
                    for b in bytes {
                        match b {
                            b'\r' | b'\n' => {
                                let _ = self.output.send(b"\r\n".to_vec()).await;
                                return Some(String::from_utf8_lossy(&line).into_owned());
                            }
                            0x03 => {
                                let _ = self.output.send(b"^C\r\n".to_vec()).await;
                                return None;
                            }
                            0x04 if line.is_empty() => {
                                let _ = self.output.send(b"\r\n".to_vec()).await;
                                return None;
                            }
                            0x7f | 0x08 => {
                                // Drop one whole UTF-8 character.
                                while let Some(c) = line.pop() {
                                    if c & 0xC0 != 0x80 {
                                        break;
                                    }
                                }
                                if echo {
                                    let _ = self.output.send(b"\x08 \x08".to_vec()).await;
                                }
                            }
                            0x1b => {} // ignore escape sequences' lead byte
                            b if b < 0x20 => {}
                            b => {
                                line.push(b);
                                if echo {
                                    let _ = self.output.send(vec![b]).await;
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    async fn wait_any_key(&mut self) {
        if self.closed {
            return;
        }
        while let Some(cmd) = self.input.recv().await {
            if let Cmd::Data(_) | Cmd::Close = cmd {
                return;
            }
        }
    }

    /// After a drop: count down to the next attempt. Enter retries now,
    /// Ctrl+C / Ctrl+D / q gives up. Returns whether to try again.
    async fn wait_to_retry(&mut self, why: &str) -> bool {
        let tries = self.retries;
        self.retries += 1;
        let secs = RECONNECT_BACKOFF[tries.min(RECONNECT_BACKOFF.len() - 1)];
        if !why.is_empty() {
            self.say(&format!("\x1b[2m{why}\x1b[0m\n")).await;
        }
        self.status(&format!(
            "{secs} 秒后重新连接…（Enter 立即重试，Ctrl+C 关闭）"
        ))
        .await;
        let sleep = tokio::time::sleep(std::time::Duration::from_secs(secs));
        tokio::pin!(sleep);
        loop {
            tokio::select! {
                _ = &mut sleep => break,
                cmd = self.input.recv() => match cmd {
                    None | Some(Cmd::Close) => return false,
                    Some(Cmd::Resize(s)) => self.size = s,
                    Some(Cmd::Data(bytes)) => {
                        if bytes.iter().any(|b| matches!(b, 0x03 | 0x04 | b'q')) {
                            self.clear_status().await;
                            return false;
                        }
                        if bytes.iter().any(|b| matches!(b, b'\r' | b'\n')) {
                            break;
                        }
                    }
                }
            }
        }
        self.clear_status().await;
        true
    }

    /// Connect, asking the user whatever OpenSSH would ask. Answers (an
    /// accepted host key, a password) stay in `opts` for reconnects.
    async fn connect(&mut self, opts: &mut ConnectOptions) -> Result<SshClient, ConnectFailure> {
        let host = opts.host.clone();
        let user = host.user.clone().unwrap_or_else(crate::client::local_user);
        self.status(&format!("Connecting to {}…", host.alias)).await;
        let mut passwords = 0;
        let mut asked_passphrase = false;
        loop {
            let err = match SshClient::connect_async(opts.clone()).await {
                Ok(c) => return Ok(c),
                Err(e) => e,
            };
            match err {
                SshError::HostKeyUnknown {
                    host: h,
                    fingerprint,
                } => {
                    self.say(&format!(
                        "The authenticity of host '{h}' can't be established.\n\
                         Key fingerprint is {fingerprint}.\n\
                         Are you sure you want to continue connecting (yes/no)? "
                    ))
                    .await;
                    let answer = self.read_line(true).await.unwrap_or_default();
                    if !answer.trim().eq_ignore_ascii_case("yes") {
                        return Err(String::from("Host key verification failed.").into());
                    }
                    opts.host_key = match opts.host_key.clone() {
                        HostKeyPolicy::Strict { known_hosts }
                        | HostKeyPolicy::AcceptNew { known_hosts } => {
                            HostKeyPolicy::AcceptNew { known_hosts }
                        }
                    };
                    self.say(&format!(
                        "Warning: Permanently added '{h}' to the list of known hosts.\n"
                    ))
                    .await;
                }
                SshError::AuthFailed { ref tried, .. }
                    if tried.contains("unreadable")
                        && opts.key_passphrase.is_none()
                        && !asked_passphrase =>
                {
                    asked_passphrase = true;
                    self.say("Enter passphrase for key: ").await;
                    match self.read_line(false).await {
                        Some(p) if !p.is_empty() => opts.key_passphrase = Some(p),
                        Some(_) => {}
                        None => return Err(err.to_string().into()),
                    }
                }
                SshError::AuthFailed {
                    password_allowed: true,
                    ..
                } if passwords < PASSWORD_TRIES => {
                    if passwords > 0 {
                        self.say("Permission denied, please try again.\n").await;
                    }
                    passwords += 1;
                    self.say(&format!("{user}@{}'s password: ", host.hostname))
                        .await;
                    match self.read_line(false).await {
                        Some(p) => opts.password = Some(p),
                        None => return Err(err.to_string().into()),
                    }
                }
                e => {
                    let transient = matches!(
                        e,
                        SshError::Connect { .. } | SshError::Timeout(_) | SshError::Protocol(_)
                    );
                    return Err(ConnectFailure {
                        message: e.to_string(),
                        transient,
                    });
                }
            }
        }
    }
}
