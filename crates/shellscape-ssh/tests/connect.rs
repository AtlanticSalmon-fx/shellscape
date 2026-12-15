//! End-to-end tests against a real local sshd (skipped if unavailable).

mod common;

use std::io::{Read, Write};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use common::TestServer;
use shellscape_core::{Transport, TransportKind, WindowSize};
use shellscape_ssh::{AgentSource, HostKeyPolicy, SshClient, SshError};

#[test]
fn key_file_auth_and_exec() {
    let Some(srv) = TestServer::start("exec") else {
        return;
    };
    let c = SshClient::connect(&srv.options()).expect("connect");
    let out = c.exec("echo hello; echo oops >&2; exit 3").unwrap();
    assert_eq!(out.stdout_str(), "hello\n");
    assert_eq!(out.stderr, b"oops\n");
    assert_eq!(out.status, Some(3));
    // Several channels on one connection.
    assert_eq!(c.exec("printf %s ok").unwrap().stdout, b"ok");
    c.disconnect();
}

#[test]
fn agent_auth() {
    let Some(srv) = TestServer::start("agent") else {
        return;
    };
    let sock = srv.dir.join("agent.sock");
    let mut agent = Command::new("ssh-agent")
        .args(["-D", "-a"])
        .arg(&sock)
        .stdout(Stdio::null())
        .spawn()
        .expect("ssh-agent");
    let deadline = Instant::now() + Duration::from_secs(5);
    while !sock.exists() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    let added = Command::new("ssh-add")
        .arg(&srv.client_key)
        .env("SSH_AUTH_SOCK", &sock)
        .stderr(Stdio::null())
        .status()
        .unwrap();
    assert!(added.success());

    let mut o = srv.options();
    o.agent = AgentSource::Socket(sock.clone());
    o.host.identity_files = vec![srv.dir.join("does-not-exist")];
    let c = SshClient::connect(&o).expect("agent auth");
    assert_eq!(
        c.exec("echo via-agent").unwrap().stdout_str(),
        "via-agent\n"
    );
    let _ = agent.kill();
    let _ = agent.wait();
}

#[test]
fn wrong_key_fails_with_auth_error() {
    let Some(srv) = TestServer::start("authfail") else {
        return;
    };
    let other = srv.dir.join("other");
    Command::new("ssh-keygen")
        .args(["-q", "-t", "ed25519", "-N", "", "-f"])
        .arg(&other)
        .status()
        .unwrap();
    let mut o = srv.options();
    o.host.identity_files = vec![other];
    match SshClient::connect(&o) {
        Err(SshError::AuthFailed { tried, .. }) => assert!(tried.contains("other")),
        r => panic!("expected AuthFailed, got {r:?}"),
    }
}

#[test]
fn host_key_policies() {
    let Some(srv) = TestServer::start("hostkey") else {
        return;
    };
    let kh = srv.dir.join("kh_empty");
    std::fs::write(&kh, "").unwrap();

    let mut o = srv.options();
    o.host_key = HostKeyPolicy::Strict {
        known_hosts: kh.clone(),
    };
    match SshClient::connect(&o) {
        Err(SshError::HostKeyUnknown { fingerprint, .. }) => {
            assert!(fingerprint.starts_with("SHA256:"))
        }
        r => panic!("expected HostKeyUnknown, got {r:?}"),
    }

    // accept-new records the key, after which strict passes.
    o.host_key = HostKeyPolicy::AcceptNew {
        known_hosts: kh.clone(),
    };
    SshClient::connect(&o).expect("accept-new");
    assert!(!std::fs::read_to_string(&kh).unwrap().is_empty());
    o.host_key = HostKeyPolicy::Strict {
        known_hosts: kh.clone(),
    };
    SshClient::connect(&o).expect("strict after learning");

    // A different recorded key for the same host is a hard failure, even
    // with accept-new.
    let fake = srv.dir.join("fake");
    Command::new("ssh-keygen")
        .args(["-q", "-t", "ed25519", "-N", "", "-f"])
        .arg(&fake)
        .status()
        .unwrap();
    let fake_pub = std::fs::read_to_string(fake.with_extension("pub")).unwrap();
    let mut parts = fake_pub.split_whitespace();
    let line = format!(
        "[127.0.0.1]:{} {} {}\n",
        srv.port,
        parts.next().unwrap(),
        parts.next().unwrap()
    );
    std::fs::write(&kh, line).unwrap();
    o.host_key = HostKeyPolicy::AcceptNew { known_hosts: kh };
    match SshClient::connect(&o) {
        Err(SshError::HostKeyChanged { line, .. }) => assert_eq!(line, 1),
        r => panic!("expected HostKeyChanged, got {r:?}"),
    }
}

/// Pump a blocking reader into a channel so tests can wait with timeouts.
fn pump(mut r: Box<dyn Read + Send>) -> mpsc::Receiver<Option<Vec<u8>>> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut buf = [0u8; 4096];
        loop {
            match r.read(&mut buf) {
                Ok(0) | Err(_) => {
                    let _ = tx.send(None);
                    return;
                }
                Ok(n) => {
                    if tx.send(Some(buf[..n].to_vec())).is_err() {
                        return;
                    }
                }
            }
        }
    });
    rx
}

/// Collect output until `needle` appears (or EOF / timeout).
fn read_until(rx: &mpsc::Receiver<Option<Vec<u8>>>, needle: Option<&str>) -> String {
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut acc = String::new();
    while needle.is_none_or(|n| !acc.contains(n)) {
        let left = deadline.saturating_duration_since(Instant::now());
        match rx.recv_timeout(left) {
            Ok(Some(b)) => acc.push_str(&String::from_utf8_lossy(&b)),
            Ok(None) | Err(_) => break,
        }
    }
    acc
}

#[test]
fn shell_is_a_transport() {
    let Some(srv) = TestServer::start("shell") else {
        return;
    };
    let c = SshClient::connect(&srv.options()).unwrap();
    let mut sh = c.open_shell(WindowSize::cells(80, 24)).unwrap();
    assert_eq!(
        sh.kind(),
        TransportKind::Ssh {
            host: "test".into()
        }
    );
    let r = pump(sh.take_reader().unwrap());
    let mut w = sh.take_writer().unwrap();

    w.write_all(b"stty size; echo sum=$((6*7))\n").unwrap();
    let out = read_until(&r, Some("sum=42"));
    assert!(out.contains("24 80"), "pty size not applied: {out:?}");

    sh.resize(WindowSize::cells(100, 30)).unwrap();
    w.write_all(b"stty size\n").unwrap();
    let out = read_until(&r, Some("30 100"));
    assert!(out.contains("30 100"), "resize not applied: {out:?}");

    w.write_all(b"exit 5\n").unwrap();
    let _ = read_until(&r, None); // to EOF
    let deadline = Instant::now() + Duration::from_secs(5);
    while sh.try_wait().is_none() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(sh.try_wait(), Some(5));
}

#[test]
fn proxy_jump_tunnels_through_another_host() {
    let Some(srv) = TestServer::start("jump") else {
        return;
    };
    let mut o = srv.options();
    // Jump through the server to itself: same keys, same known_hosts.
    let mut jump = srv.host();
    jump.alias = "bastion".into();
    o.jumps = vec![jump.clone(), jump];
    let c = SshClient::connect(&o).expect("connect via two jumps");
    let out = c.exec("echo $SSH_CONNECTION").unwrap().stdout_str();
    // The final hop arrives from the server itself, over the tunnel.
    assert!(out.starts_with("127.0.0.1 "), "{out:?}");
    let mut sh = c.open_shell(WindowSize::cells(80, 24)).unwrap();
    let r = pump(sh.take_reader().unwrap());
    sh.take_writer()
        .unwrap()
        .write_all(b"echo hop-ok\n")
        .unwrap();
    assert!(read_until(&r, Some("hop-ok\r\n")).contains("hop-ok"));
}
