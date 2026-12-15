//! A throwaway OpenSSH server for integration tests.
//!
//! Each test starts its own `sshd` on a free localhost port with fresh host
//! and client keys in a temp dir. If `sshd` is not installed or cannot run
//! (e.g. no privileges for its privsep dir), `TestServer::start` returns
//! `None` and the test is skipped with a note on stderr.

#![allow(dead_code)]

use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use shellscape_ssh::{AgentSource, ConnectOptions, HostConfig, HostKeyPolicy};

pub struct TestServer {
    pub dir: PathBuf,
    pub port: u16,
    pub client_key: PathBuf,
    pub known_hosts: PathBuf,
    child: Child,
}

fn find_sshd() -> Option<PathBuf> {
    [
        "/usr/sbin/sshd",
        "/usr/local/sbin/sshd",
        "/opt/homebrew/sbin/sshd",
    ]
    .iter()
    .map(PathBuf::from)
    .find(|p| p.exists())
}

fn keygen(path: &Path) -> bool {
    Command::new("ssh-keygen")
        .args(["-q", "-t", "ed25519", "-N", "", "-f"])
        .arg(path)
        .stdout(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

impl TestServer {
    pub fn start(name: &str) -> Option<Self> {
        (0..5).find_map(|_| Self::try_start(name))
    }

    fn try_start(name: &str) -> Option<Self> {
        let Some(sshd) = find_sshd() else {
            eprintln!("skipping: sshd not installed");
            return None;
        };
        let dir =
            std::env::temp_dir().join(format!("shellscape-sshd-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // sshd insists on its privilege-separation dir when run as root.
        let _ = std::fs::create_dir_all("/run/sshd");

        let host_key = dir.join("host_ed25519");
        let client_key = dir.join("id_test");
        if !keygen(&host_key) || !keygen(&client_key) {
            eprintln!("skipping: ssh-keygen failed");
            return None;
        }
        std::fs::copy(dir.join("id_test.pub"), dir.join("authorized_keys")).unwrap();
        let port = free_port();
        let cfg = dir.join("sshd_config");
        std::fs::write(
            &cfg,
            format!(
                "Port {port}\nListenAddress 127.0.0.1\nHostKey {hk}\n\
                 AuthorizedKeysFile {ak}\nPidFile {pid}\nStrictModes no\n\
                 UsePAM no\nPasswordAuthentication no\nKbdInteractiveAuthentication no\n\
                 PermitRootLogin yes\nAllowAgentForwarding no\n\
                 Subsystem sftp internal-sftp\nLogLevel ERROR\n\
                 UseDNS no\nPrintMotd no\nPrintLastLog no\n",
                hk = host_key.display(),
                ak = dir.join("authorized_keys").display(),
                pid = dir.join("sshd.pid").display(),
            ),
        )
        .unwrap();
        let host_pub = std::fs::read_to_string(dir.join("host_ed25519.pub")).unwrap();
        let mut parts = host_pub.split_whitespace();
        let (alg, b64) = (parts.next().unwrap(), parts.next().unwrap());
        let known_hosts = dir.join("known_hosts");
        std::fs::write(&known_hosts, format!("[127.0.0.1]:{port} {alg} {b64}\n")).unwrap();

        let mut child = Command::new(sshd)
            .args(["-D", "-e", "-f"])
            .arg(&cfg)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .ok()?;
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if child.try_wait().ok().flatten().is_some() || Instant::now() > deadline {
                let _ = child.kill();
                eprintln!("skipping: sshd did not start");
                return None;
            }
            if std::net::TcpStream::connect(("127.0.0.1", port)).is_ok() {
                // Make sure it is *our* sshd that answered: a parallel test
                // may have raced us to the same port, in which case ours
                // exits after failing to bind.
                std::thread::sleep(Duration::from_millis(150));
                if child.try_wait().ok().flatten().is_none() {
                    break;
                }
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        Some(Self {
            dir,
            port,
            client_key,
            known_hosts,
            child,
        })
    }

    /// Drop every open connection while the listener keeps accepting new
    /// ones: kill all of the listener's descendants (macOS sshd has two
    /// levels of sshd-session per connection; the grandchild holds the
    /// socket).
    #[allow(dead_code)]
    pub fn drop_connections(&self) {
        let children = |pid: u32| -> Vec<u32> {
            Command::new("pgrep")
                .args(["-P", &pid.to_string()])
                .output()
                .map(|o| {
                    String::from_utf8_lossy(&o.stdout)
                        .split_whitespace()
                        .filter_map(|p| p.parse().ok())
                        .collect()
                })
                .unwrap_or_default()
        };
        let mut all = Vec::new();
        let mut todo = children(self.child.id());
        while let Some(pid) = todo.pop() {
            todo.extend(children(pid));
            all.push(pid);
        }
        for pid in all {
            let _ = Command::new("kill")
                .args(["-KILL", &pid.to_string()])
                .status();
        }
    }

    pub fn host(&self) -> HostConfig {
        HostConfig {
            alias: "test".into(),
            hostname: "127.0.0.1".into(),
            user: std::env::var("USER").ok().or_else(|| Some("root".into())),
            port: self.port,
            identity_files: vec![self.client_key.clone()],
            identities_only: false,
            proxy_jump: None,
        }
    }

    /// Key-file auth, strict host key check, no agent.
    pub fn options(&self) -> ConnectOptions {
        let mut o = ConnectOptions::new(self.host());
        o.host_key = HostKeyPolicy::Strict {
            known_hosts: self.known_hosts.clone(),
        };
        o.agent = AgentSource::Disabled;
        o
    }
}

impl Drop for TestServer {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}
