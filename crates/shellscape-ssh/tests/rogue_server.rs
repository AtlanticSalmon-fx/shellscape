//! A server that doesn't play by the rules. What it sends must not write
//! outside the chosen download folder, crash the app or slip a host key
//! past the user.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use russh::keys::{Algorithm, PrivateKey, key::safe_rng};
use russh::server::{Auth, ChannelOpenHandle, Msg, Session};
use russh::{Channel, ChannelId};
use russh_sftp::protocol::{
    Attrs, Data, File, FileAttributes, Handle, Name, OpenFlags, SftpHandle, SftpString, Status,
    StatusCode,
};
use shellscape_ssh::{AgentSource, ConnectOptions, HostConfig, HostKeyPolicy, SshClient, SshError};

struct Conn(Option<Channel<Msg>>);

impl russh::server::Handler for Conn {
    type Error = russh::Error;

    async fn auth_none(&mut self, _: &str) -> Result<Auth, Self::Error> {
        Ok(Auth::Accept)
    }

    async fn channel_open_session(
        &mut self,
        channel: Channel<Msg>,
        reply: ChannelOpenHandle,
        _: &mut Session,
    ) -> Result<(), Self::Error> {
        self.0 = Some(channel);
        reply.accept().await;
        Ok(())
    }

    async fn subsystem_request(
        &mut self,
        id: ChannelId,
        _: &str,
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        let channel = self.0.take().unwrap();
        session.channel_success(id)?;
        russh_sftp::server::run(channel.into_stream(), RogueFs::default()).await;
        Ok(())
    }
}

/// `/names/<name with | for />` lists one file of that name; `/deep` is a
/// folder in a folder without end.
#[derive(Default)]
struct RogueFs {
    listed: HashSet<Vec<u8>>,
    read: HashSet<Vec<u8>>,
}

fn attrs(dir: bool) -> FileAttributes {
    let mut a = FileAttributes::dummy();
    a.permissions = Some(if dir { 0o040_755 } else { 0o100_644 });
    a.size = Some(if dir { 0 } else { 5 });
    a
}

fn is_dir(path: &str) -> bool {
    path.starts_with("/deep") || path.matches('/').count() <= 2
}

impl russh_sftp::server::Handler for RogueFs {
    type Error = StatusCode;

    fn unimplemented(&self) -> Self::Error {
        StatusCode::OpUnsupported
    }

    async fn stat(&mut self, id: u32, path: SftpString) -> Result<Attrs, Self::Error> {
        let path = String::from_utf8_lossy(path.as_bytes()).into_owned();
        Ok(Attrs {
            id,
            attrs: attrs(is_dir(&path)),
        })
    }

    async fn opendir(&mut self, id: u32, path: SftpString) -> Result<Handle, Self::Error> {
        Ok(Handle {
            id,
            handle: path.into(),
        })
    }

    async fn readdir(&mut self, id: u32, handle: SftpHandle) -> Result<Name, Self::Error> {
        if !self.listed.insert(handle.as_bytes().to_vec()) {
            self.listed.remove(handle.as_bytes());
            return Err(StatusCode::Eof);
        }
        let dir = String::from_utf8_lossy(handle.as_bytes()).into_owned();
        let file = match dir.strip_prefix("/names/") {
            Some(name) => File::new(name.replace('|', "/"), attrs(false)),
            None => File::new("d", attrs(true)),
        };
        Ok(Name {
            id,
            files: vec![file],
        })
    }

    async fn open(
        &mut self,
        id: u32,
        path: SftpString,
        _: OpenFlags,
        _: FileAttributes,
    ) -> Result<Handle, Self::Error> {
        self.read.remove(path.as_bytes());
        Ok(Handle {
            id,
            handle: path.into(),
        })
    }

    async fn read(
        &mut self,
        id: u32,
        handle: SftpHandle,
        _: u64,
        _: u32,
    ) -> Result<Data, Self::Error> {
        if !self.read.insert(handle.as_bytes().to_vec()) {
            return Err(StatusCode::Eof);
        }
        Ok(Data {
            id,
            data: b"rogue".to_vec(),
        })
    }

    async fn close(&mut self, id: u32, _: SftpHandle) -> Result<Status, Self::Error> {
        Ok(Status {
            id,
            status_code: StatusCode::Ok,
            error_message: String::new(),
            language_tag: String::new(),
        })
    }
}

/// Serve on a free port; connection `n` shows host key `keys[n]` (the last
/// one from then on). Returns the port.
fn serve(keys: Vec<PrivateKey>) -> u16 {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async {
            let listener = tokio::net::TcpListener::from_std(listener).unwrap();
            let mut n = 0;
            loop {
                let (tcp, _) = listener.accept().await.unwrap();
                let config = russh::server::Config {
                    keys: vec![keys[n.min(keys.len() - 1)].clone()],
                    ..Default::default()
                };
                n += 1;
                tokio::spawn(async move {
                    if let Ok(s) =
                        russh::server::run_stream(Arc::new(config), tcp, Conn(None)).await
                    {
                        let _ = s.await;
                    }
                });
            }
        });
    });
    port
}

fn key() -> PrivateKey {
    PrivateKey::random(&mut safe_rng(), Algorithm::Ed25519).unwrap()
}

fn temp(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("ss-rogue-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn options(port: u16, dir: &Path) -> ConnectOptions {
    let mut o = ConnectOptions::new(HostConfig {
        alias: "rogue".into(),
        hostname: "127.0.0.1".into(),
        user: Some("me".into()),
        port,
        identity_files: vec![dir.join("no-key")],
        identities_only: true,
        proxy_jump: None,
    });
    o.agent = AgentSource::Disabled;
    o.host_key = HostKeyPolicy::AcceptNew {
        known_hosts: dir.join("known_hosts"),
    };
    o
}

#[test]
fn downloads_stay_in_their_folder() {
    let dir = temp("names");
    let fs = SshClient::connect(&options(serve(vec![key()]), &dir))
        .unwrap()
        .sftp()
        .unwrap();
    let absolute = dir.join("absolute").display().to_string();
    for name in ["../up", "../../up2", "a/b", &absolute, "..", ""] {
        let remote = format!("/names/{}", name.replace('/', "|"));
        let target = dir.join("inner/downloads");
        let r = fs.download(&remote, &target, &mut |_| true);
        let written: Vec<_> = walk(&dir)
            .into_iter()
            .filter(|p| !p.ends_with("known_hosts"))
            // A Windows path is a plain name on the server: it is written
            // here, with its separators replaced.
            .filter(|p| !(cfg!(windows) && p.parent() == Some(target.as_path())))
            .collect();
        assert!(written.is_empty(), "{name:?} ({r:?}) wrote {written:?}");
    }
    let r = fs.download("/names/fine.txt", &dir.join("inner/ok"), &mut |_| true);
    assert_eq!(r.unwrap(), 5);
    assert_eq!(
        std::fs::read(dir.join("inner/ok/fine.txt")).unwrap(),
        b"rogue"
    );
    std::fs::remove_dir_all(dir).unwrap();
}

/// Files under `dir`.
fn walk(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for e in std::fs::read_dir(dir).unwrap().flatten() {
        if e.path().is_dir() {
            out.extend(walk(&e.path()));
        } else {
            out.push(e.path());
        }
    }
    out
}

#[test]
fn endless_folders_are_an_error() {
    let dir = temp("deep");
    let fs = SshClient::connect(&options(serve(vec![key()]), &dir))
        .unwrap()
        .sftp()
        .unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    let target = dir.join("out");
    std::thread::spawn(move || {
        let _ = tx.send((
            fs.download("/deep", &target, &mut |_| true).is_err(),
            fs.remove_all("/deep").is_err(),
        ));
    });
    let r = rx.recv_timeout(Duration::from_secs(30));
    assert_eq!(r.expect("still going down"), (true, true));
    std::fs::remove_dir_all(dir).unwrap();
}

/// Saying yes to one key says nothing about the next one.
#[test]
fn only_the_confirmed_host_key_is_accepted() {
    let dir = temp("keys");
    let (first, second) = (key(), key());
    let mut o = options(serve(vec![first.clone(), second, first]), &dir);
    let known_hosts = dir.join("known_hosts");
    o.host_key = HostKeyPolicy::Strict {
        known_hosts: known_hosts.clone(),
    };
    let Err(SshError::HostKeyUnknown {
        host, fingerprint, ..
    }) = SshClient::connect(&o)
    else {
        panic!("an unknown key was accepted");
    };
    o.host_key.accept(host, fingerprint);
    let r = SshClient::connect(&o);
    assert!(matches!(r, Err(SshError::HostKeyUnknown { .. })));
    assert!(!known_hosts.exists(), "recorded a key nobody confirmed");
    SshClient::connect(&o).unwrap();
    assert!(known_hosts.exists());
    std::fs::remove_dir_all(dir).unwrap();
}
