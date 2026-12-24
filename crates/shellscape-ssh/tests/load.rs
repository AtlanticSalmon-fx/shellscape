//! Panes under load and at the end of their life: a remote flood must not
//! pile up in memory, and closing a pane must end what runs in it.

mod common;

use std::io::{Read, Write};
use std::sync::mpsc;
use std::time::Duration;

use common::TestServer;
use shellscape_core::{Transport, WindowSize};
use shellscape_ssh::{FileBrowserPane, MonitorPane, SshClient, connect_in_terminal};

const SIZE: WindowSize = WindowSize {
    cols: 80,
    rows: 24,
    cell_width: 0,
    cell_height: 0,
};

type Reader = Box<dyn Read + Send>;

/// Read until `needle` shows up; returns how many bytes that took. On a
/// thread, since a read that never returns is one way to fail.
fn read_past(mut r: Reader, needle: &'static str) -> (Reader, usize) {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut buf = vec![0u8; 64 * 1024];
        let mut tail: Vec<u8> = Vec::new();
        let mut total = 0;
        loop {
            let n = r.read(&mut buf).unwrap_or(0);
            total += n;
            tail.extend_from_slice(&buf[..n]);
            if n == 0 || tail.windows(needle.len()).any(|w| w == needle.as_bytes()) {
                let _ = tx.send((r, total, n > 0));
                return;
            }
            let keep = tail.len().saturating_sub(needle.len());
            tail.drain(..keep);
        }
    });
    let (r, total, found) = rx
        .recv_timeout(Duration::from_secs(40))
        .unwrap_or_else(|_| panic!("stuck waiting for {needle:?}"));
    assert!(found, "ended after {total} B without {needle:?}");
    (r, total)
}

#[test]
fn a_remote_flood_waits_for_the_terminal() {
    let Some(srv) = TestServer::start("flood") else {
        return;
    };
    let mut sh = connect_in_terminal(srv.options(), SIZE);
    let r = sh.take_reader().unwrap();
    let mut w = sh.take_writer().unwrap();
    w.write_all(b"echo ready-$((40+2))\n").unwrap();
    let (r, _) = read_past(r, "ready-42");
    w.write_all(b"yes 'a line of a remote flood'\n").unwrap();
    // The terminal is busy: nobody reads.
    std::thread::sleep(Duration::from_secs(3));
    // Ctrl+C still gets through, and there is little left to show.
    w.write_all(b"\x03").unwrap();
    std::thread::sleep(Duration::from_millis(500));
    w.write_all(b"echo stopped-$((40+2))\n").unwrap();
    let (_r, left) = read_past(r, "stopped-42");
    assert!(left < 24 << 20, "{} MB were buffered", left >> 20);
    sh.kill();
}

#[test]
fn a_large_paste_is_echoed_in_full() {
    let Some(srv) = TestServer::start("paste") else {
        return;
    };
    let mut sh = connect_in_terminal(srv.options(), SIZE);
    let r = sh.take_reader().unwrap();
    let mut w = sh.take_writer().unwrap();
    w.write_all(b"echo ready-$((40+2))\n").unwrap();
    let (r, _) = read_past(r, "ready-42");
    w.write_all(b"stty raw; echo raw-$((40+2)); cat\n").unwrap();
    let (r, _) = read_past(r, "raw-42");
    // More than all the buffers and windows on the way hold.
    w.write_all("0123456789abcdef".repeat(1 << 20).as_bytes())
        .unwrap();
    w.write_all(b"the-end").unwrap();
    let (_r, n) = read_past(r, "the-end");
    assert!(n >= 16 << 20, "{n} B");
    sh.kill();
}

/// Close a pane the way the terminal does, with the reader and writer still
/// held by its threads: the reader has to see the end.
fn ends_when_closed(mut pane: impl Transport, what: &str) {
    let mut r = pane.take_reader().unwrap();
    let _w = pane.take_writer().unwrap();
    let mut buf = [0u8; 4096];
    assert!(r.read(&mut buf).unwrap() > 0, "{what} draws something");
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        while r.read(&mut buf).is_ok_and(|n| n > 0) {}
        let _ = tx.send(());
    });
    std::thread::sleep(Duration::from_millis(500));
    pane.kill();
    assert!(
        rx.recv_timeout(Duration::from_secs(10)).is_ok(),
        "{what} still runs after its pane was closed"
    );
}

#[test]
fn closing_a_pane_ends_it() {
    let Some(srv) = TestServer::start("close") else {
        return;
    };
    let client = SshClient::connect(&srv.options()).expect("connect");
    ends_when_closed(client.open_shell(SIZE).unwrap(), "shell");
    ends_when_closed(connect_in_terminal(srv.options(), SIZE), "login pane");
    ends_when_closed(MonitorPane::open(client.clone(), SIZE), "monitor");
    let files = FileBrowserPane::open(client, None, std::env::temp_dir(), SIZE);
    ends_when_closed(files, "file browser");
    // Waiting for an answer (here: is the host key right?) ends as well.
    let mut unknown = srv.options();
    unknown.host_key = shellscape_ssh::HostKeyPolicy::Strict {
        known_hosts: srv.dir.join("none"),
    };
    ends_when_closed(connect_in_terminal(unknown, SIZE), "host key question");
}
