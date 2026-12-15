//! Connecting inside the terminal: prompts appear in the pane and answers
//! are typed into it, like the `ssh` command. Uses a real local sshd.

mod common;

use std::io::{Read, Write};
use std::process::Command;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use common::TestServer;
use shellscape_core::{Transport, WindowSize};
use shellscape_ssh::{HostKeyPolicy, connect_in_terminal};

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

/// Output until `needle` appears; `None` reads to EOF.
fn read_until(rx: &mpsc::Receiver<Option<Vec<u8>>>, needle: Option<&str>) -> (String, bool) {
    let deadline = Instant::now() + Duration::from_secs(30);
    let mut acc = String::new();
    while needle.is_none_or(|n| !acc.contains(n)) {
        let left = deadline.saturating_duration_since(Instant::now());
        match rx.recv_timeout(left) {
            Ok(Some(b)) => acc.push_str(&String::from_utf8_lossy(&b)),
            Ok(None) => return (acc, true),
            Err(_) => break,
        }
    }
    (acc, false)
}

#[test]
fn unknown_host_key_is_confirmed_in_the_terminal() {
    let Some(srv) = TestServer::start("ia-yes") else {
        return;
    };
    let kh = srv.dir.join("kh");
    let mut o = srv.options();
    o.host_key = HostKeyPolicy::Strict {
        known_hosts: kh.clone(),
    };
    let mut sh = connect_in_terminal(o, WindowSize::cells(80, 24));
    let r = pump(sh.take_reader().unwrap());
    let mut w = sh.take_writer().unwrap();

    let (out, _) = read_until(&r, Some("(yes/no)? "));
    assert!(out.contains("Connecting to test"), "{out:?}");
    assert!(out.contains("can't be established"), "{out:?}");
    assert!(out.contains("SHA256:"), "{out:?}");
    // Typed answer is echoed; backspace works.
    w.write_all(b"yex\x7fs\r").unwrap();
    let (out, _) = read_until(&r, Some("Permanently added"));
    assert!(out.starts_with("yex\x08 \x08s\r\n"), "{out:?}");

    w.write_all(b"echo connected-$((40+2))\n").unwrap();
    let (out, _) = read_until(&r, Some("connected-42"));
    assert!(out.contains("connected-42"), "{out:?}");
    assert!(
        std::fs::read_to_string(&kh)
            .unwrap()
            .contains("ssh-ed25519")
    );
    w.write_all(b"exit 7\n").unwrap();
    let (_, eof) = read_until(&r, None);
    assert!(eof);
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(sh.try_wait(), Some(7));
}

#[test]
fn refusing_the_host_key_ends_the_session() {
    let Some(srv) = TestServer::start("ia-no") else {
        return;
    };
    let mut o = srv.options();
    o.host_key = HostKeyPolicy::Strict {
        known_hosts: srv.dir.join("kh"),
    };
    let mut sh = connect_in_terminal(o, WindowSize::cells(80, 24));
    let r = pump(sh.take_reader().unwrap());
    let mut w = sh.take_writer().unwrap();
    read_until(&r, Some("(yes/no)? "));
    w.write_all(b"no\r").unwrap();
    let (out, eof) = read_until(&r, Some("press any key"));
    assert!(out.contains("Host key verification failed."), "{out:?}");
    assert!(!eof, "the message must stay until a key is pressed");
    assert_eq!(sh.try_wait(), Some(255));
    w.write_all(b"x").unwrap();
    let (_, eof) = read_until(&r, None);
    assert!(eof);
}

#[test]
fn encrypted_key_asks_for_its_passphrase() {
    let Some(srv) = TestServer::start("ia-pass") else {
        return;
    };
    let key = srv.dir.join("id_locked");
    assert!(
        Command::new("ssh-keygen")
            .args(["-q", "-t", "ed25519", "-N", "sekrit", "-f"])
            .arg(&key)
            .status()
            .unwrap()
            .success()
    );
    let pubkey = std::fs::read_to_string(key.with_extension("pub")).unwrap();
    std::fs::write(srv.dir.join("authorized_keys"), pubkey).unwrap();

    let mut o = srv.options();
    o.host.identity_files = vec![key];
    let mut sh = connect_in_terminal(o, WindowSize::cells(80, 24));
    let r = pump(sh.take_reader().unwrap());
    let mut w = sh.take_writer().unwrap();
    read_until(&r, Some("Enter passphrase for key: "));
    w.write_all(b"sekrit\r").unwrap();
    w.write_all(b"echo unlocked\n").unwrap();
    let (out, _) = read_until(&r, Some("unlocked\r\n"));
    assert!(
        !out.contains("sekrit"),
        "passphrase must not be echoed: {out:?}"
    );
    assert!(out.contains("unlocked"), "{out:?}");
}

#[test]
fn no_password_prompt_when_the_server_refuses_passwords() {
    let Some(srv) = TestServer::start("ia-fail") else {
        return;
    };
    let mut o = srv.options();
    o.host.identity_files = vec![srv.dir.join("nope")];
    let mut sh = connect_in_terminal(o, WindowSize::cells(80, 24));
    let r = pump(sh.take_reader().unwrap());
    let (out, _) = read_until(&r, Some("press any key"));
    assert!(!out.contains("password"), "{out:?}");
    assert!(out.contains("authentication failed"), "{out:?}");
    assert_eq!(sh.try_wait(), Some(255));
}

#[test]
fn second_pane_reuses_the_connection() {
    let Some(srv) = TestServer::start("ia-pool") else {
        return;
    };
    let o = srv.options();
    let conn = |sh: &mut shellscape_ssh::SshShell| {
        let r = pump(sh.take_reader().unwrap());
        let mut w = sh.take_writer().unwrap();
        w.write_all(b"echo \"conn=$SSH_CONNECTION=\"\n").unwrap();
        let (out, _) = read_until(&r, Some("=\r\n"));
        // Shells may put title escapes before the output on the same line
        // (zsh/oh-my-zsh), so search inside lines; skip the echoed command.
        let line = out
            .split(['\r', '\n'])
            .filter_map(|l| l.rfind("conn=").map(|i| &l[i..]))
            .rfind(|l| !l.contains('$'))
            .unwrap_or_default()
            .to_string();
        (line, out, r, w)
    };
    let mut a = connect_in_terminal(o.clone(), WindowSize::cells(80, 24));
    let (ca, _, _ra, _wa) = conn(&mut a);
    let mut b = connect_in_terminal(o, WindowSize::cells(80, 24));
    let (cb, out_b, _rb, _wb) = conn(&mut b);
    assert!(ca.starts_with("conn=127.0.0.1 "), "{ca:?} {out_b:?}");
    // Same client port: the same TCP connection.
    assert_eq!(ca, cb);
    assert!(!out_b.contains("Connecting to"), "{out_b:?}");
}

#[test]
fn side_channels_share_the_pane_connection() {
    let Some(srv) = TestServer::start("ia-side") else {
        return;
    };
    let o = srv.options();
    let mut sh = connect_in_terminal(o.clone(), WindowSize::cells(80, 24));
    let r = pump(sh.take_reader().unwrap());
    let mut w = sh.take_writer().unwrap();
    w.write_all(b"echo ready\n").unwrap();
    read_until(&r, Some("ready\r\n"));
    let c = shellscape_ssh::shared_client(&o).expect("pane connection is shared");
    let fs = c.sftp().expect("sftp on the shared connection");
    assert!(!fs.home().unwrap().is_empty());
    w.write_all(b"echo still-alive\n").unwrap();
    assert!(
        read_until(&r, Some("still-alive\r\n"))
            .0
            .contains("still-alive")
    );
}

#[test]
fn dropped_connection_reconnects_in_the_same_pane() {
    let Some(srv) = TestServer::start("ia-drop") else {
        return;
    };
    let mut sh = connect_in_terminal(srv.options(), WindowSize::cells(80, 24));
    let r = pump(sh.take_reader().unwrap());
    let mut w = sh.take_writer().unwrap();

    w.write_all(b"echo first-$((1+1))\n").unwrap();
    let (out, _) = read_until(&r, Some("first-2"));
    assert!(out.contains("first-2"), "{out:?}");

    srv.drop_connections();
    let (out, eof) = read_until(&r, Some("重新连接"));
    assert!(!eof, "pane closed instead of reconnecting: {out:?}");
    assert!(out.contains("连接已断开"), "{out:?}");
    assert_eq!(sh.try_wait(), None);

    // Enter retries at once; the same pane gets a fresh shell.
    w.write_all(b"\r").unwrap();
    let (out, _) = read_until(&r, Some("已重新连接"));
    assert!(out.contains("已重新连接"), "{out:?}");
    w.write_all(b"echo second-$((2+2))\n").unwrap();
    let (out, _) = read_until(&r, Some("second-4"));
    assert!(out.contains("second-4"), "{out:?}");

    // A normal exit still closes the pane.
    w.write_all(b"exit 3\n").unwrap();
    let (_, eof) = read_until(&r, None);
    assert!(eof);
    assert_eq!(sh.try_wait(), Some(3));
}

#[test]
fn giving_up_after_a_drop_closes_the_pane() {
    let Some(srv) = TestServer::start("ia-drop-quit") else {
        return;
    };
    let mut sh = connect_in_terminal(srv.options(), WindowSize::cells(80, 24));
    let r = pump(sh.take_reader().unwrap());
    let mut w = sh.take_writer().unwrap();
    w.write_all(b"echo up-$((3+3))\n").unwrap();
    read_until(&r, Some("up-6"));
    srv.drop_connections();
    read_until(&r, Some("Ctrl+C"));
    w.write_all(b"\x03").unwrap();
    let (_, eof) = read_until(&r, None);
    assert!(eof);
    assert_eq!(sh.try_wait(), Some(255));
}
