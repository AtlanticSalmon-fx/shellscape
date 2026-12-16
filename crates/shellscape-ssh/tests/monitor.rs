//! Resource monitor against a real local sshd (skipped if unavailable).

mod common;

use std::time::Duration;

use common::TestServer;
use shellscape_ssh::{Monitor, SshClient, SshError};

#[test]
fn samples_the_server() {
    let Some(srv) = TestServer::start("monitor") else {
        return;
    };
    let client = SshClient::connect(&srv.options()).unwrap();
    let mut m = Monitor::new(client.clone());
    let first = m.sample();
    // The test server is this machine.
    if cfg!(target_os = "macos") {
        let s = first.unwrap();
        assert_eq!(s.os, "Darwin");
        assert!(s.cores >= 1 && s.mem_total > 0 && s.mem_used <= s.mem_total);
        assert!(s.cpu_percent.is_some_and(|c| (0.0..=100.0).contains(&c)));
        assert!(s.process_count > 0 && !s.top.is_empty());
        assert!(s.disks.iter().any(|d| d.mount == "/"));
        assert!(s.uptime.as_secs() > 0);
        assert!(!s.net.is_empty(), "{:?}", s.net);
        return;
    }
    if !cfg!(target_os = "linux") {
        assert!(matches!(first, Err(SshError::Unsupported(_))), "{first:?}");
        return;
    }
    let first = first.unwrap();
    assert_eq!(first.os, "Linux");
    assert!(!first.hostname.is_empty());
    assert!(first.cores >= 1);
    assert_eq!(first.cpu_percent, None);
    assert!(first.mem_total > 0 && first.mem_used <= first.mem_total);
    assert!(first.process_count > 0);
    assert!(!first.top.is_empty());
    assert!(first.disks.iter().any(|d| d.mount == "/"));

    std::thread::sleep(Duration::from_millis(300));
    let second = m.sample().unwrap();
    let cpu = second.cpu_percent.expect("rates on the second sample");
    assert!((0.0..=100.0).contains(&cpu));
    assert_eq!(second.per_core_percent.len(), second.cores);

    // Background sampler delivers and stops when dropped.
    let h = Monitor::spawn(client, Duration::from_millis(100));
    let a = h.rx.recv_timeout(Duration::from_secs(10)).unwrap().unwrap();
    let b = h.rx.recv_timeout(Duration::from_secs(10)).unwrap().unwrap();
    assert!(a.cpu_percent.is_none() && b.cpu_percent.is_some());
    drop(h);
}
