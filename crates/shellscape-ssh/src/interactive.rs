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
use crate::shell::{Cmd, Input, Output, SshShell, attach_shell, pipes};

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
    let c = pool.get(key).and_then(WeakSshClient::upgrade);
    if c.is_none() {
        pool.remove(key);
    }
    c
}

/// Start connecting and return the shell transport at once. See the module
/// docs. A live connection to the same destination is reused.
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
        };
        let key = pool_key(&opts);
        let connected = match pooled(&key) {
            Some(c) => Ok(c),
            None => t.connect(opts).await.inspect(|c| {
                pool().lock().unwrap().insert(key, c.downgrade());
            }),
        };
        match connected {
            Ok(client) => {
                t.clear_status();
                let Term {
                    output,
                    input,
                    size,
                    ..
                } = t;
                if let Err(e) =
                    attach_shell(&client, size, output.clone(), input, exit.clone()).await
                {
                    *exit.lock().unwrap() = Some(255);
                    let mut t = Term::detached(output);
                    t.fail(&e.to_string());
                    // `input` was moved into the failed attach; the pane
                    // closes when the user closes it.
                }
            }
            Err(msg) => {
                *exit.lock().unwrap() = Some(255);
                t.fail(&msg);
                t.wait_any_key().await;
            }
        }
    });
    parts.into_shell(alias, None)
}

/// The terminal side while connecting: write text, read typed lines.
struct Term {
    output: Output,
    input: Input,
    size: WindowSize,
    /// Something is on the current line (the "Connecting…" status).
    line_dirty: bool,
}

impl Term {
    fn say(&mut self, text: &str) {
        if self.line_dirty {
            let _ = self.output.send(b"\r\n".to_vec());
            self.line_dirty = false;
        }
        let _ = self.output.send(text.replace('\n', "\r\n").into_bytes());
    }

    fn status(&mut self, text: &str) {
        let _ = self
            .output
            .send(format!("\x1b[2m{text}\x1b[0m").into_bytes());
        self.line_dirty = true;
    }

    /// Erase the "Connecting…" line if nothing else was printed after it.
    fn clear_status(&mut self) {
        if self.line_dirty {
            let _ = self.output.send(b"\r\x1b[2K".to_vec());
            self.line_dirty = false;
        }
    }

    fn fail(&mut self, msg: &str) {
        self.say(&format!(
            "\x1b[31m{msg}\x1b[0m\n\x1b[2m[press any key to close]\x1b[0m"
        ));
    }

    /// Read a line the user types. `echo: false` for secrets. `None` if the
    /// user pressed Ctrl+C/Ctrl+D or the pane was closed.
    async fn read_line(&mut self, echo: bool) -> Option<String> {
        let mut line: Vec<u8> = Vec::new();
        loop {
            match self.input.recv().await? {
                Cmd::Resize(s) => self.size = s,
                Cmd::Data(bytes) => {
                    for b in bytes {
                        match b {
                            b'\r' | b'\n' => {
                                let _ = self.output.send(b"\r\n".to_vec());
                                return Some(String::from_utf8_lossy(&line).into_owned());
                            }
                            0x03 => {
                                let _ = self.output.send(b"^C\r\n".to_vec());
                                return None;
                            }
                            0x04 if line.is_empty() => {
                                let _ = self.output.send(b"\r\n".to_vec());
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
                                    let _ = self.output.send(b"\x08 \x08".to_vec());
                                }
                            }
                            0x1b => {} // ignore escape sequences' lead byte
                            b if b < 0x20 => {}
                            b => {
                                line.push(b);
                                if echo {
                                    let _ = self.output.send(vec![b]);
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    async fn wait_any_key(&mut self) {
        while let Some(cmd) = self.input.recv().await {
            if let Cmd::Data(_) = cmd {
                return;
            }
        }
    }

    fn detached(output: Output) -> Self {
        let (_tx, input) = tokio::sync::mpsc::unbounded_channel();
        Term {
            output,
            input,
            size: WindowSize::cells(80, 24),
            line_dirty: false,
        }
    }

    /// Connect, asking the user whatever OpenSSH would ask.
    async fn connect(&mut self, mut opts: ConnectOptions) -> Result<SshClient, String> {
        let host = opts.host.clone();
        let user = host.user.clone().unwrap_or_else(crate::client::local_user);
        self.status(&format!("Connecting to {}…", host.alias));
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
                    ));
                    let answer = self.read_line(true).await.unwrap_or_default();
                    if !answer.trim().eq_ignore_ascii_case("yes") {
                        return Err("Host key verification failed.".into());
                    }
                    opts.host_key = match opts.host_key {
                        HostKeyPolicy::Strict { known_hosts }
                        | HostKeyPolicy::AcceptNew { known_hosts } => {
                            HostKeyPolicy::AcceptNew { known_hosts }
                        }
                    };
                    self.say(&format!(
                        "Warning: Permanently added '{h}' to the list of known hosts.\n"
                    ));
                }
                SshError::AuthFailed { ref tried, .. }
                    if tried.contains("unreadable")
                        && opts.key_passphrase.is_none()
                        && !asked_passphrase =>
                {
                    asked_passphrase = true;
                    self.say("Enter passphrase for key: ");
                    match self.read_line(false).await {
                        Some(p) if !p.is_empty() => opts.key_passphrase = Some(p),
                        Some(_) => {}
                        None => return Err(err.to_string()),
                    }
                }
                SshError::AuthFailed {
                    password_allowed: true,
                    ..
                } if passwords < PASSWORD_TRIES => {
                    if passwords > 0 {
                        self.say("Permission denied, please try again.\n");
                    }
                    passwords += 1;
                    self.say(&format!("{user}@{}'s password: ", host.hostname));
                    match self.read_line(false).await {
                        Some(p) => opts.password = Some(p),
                        None => return Err(err.to_string()),
                    }
                }
                e => return Err(e.to_string()),
            }
        }
    }
}
