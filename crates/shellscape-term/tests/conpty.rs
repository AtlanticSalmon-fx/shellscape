//! Windows counterpart of tests/headless.rs: real ConPTY, real cmd.exe,
//! assertions on the UI-neutral snapshot.
#![cfg(windows)]

use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use shellscape_core::{CoreEvent, Session, SessionId, WindowSize};
use shellscape_pty::{LocalPty, PtyOptions};
use shellscape_term::{SessionConfig, TermSession};

#[test]
fn conpty_runs_cmd_and_reports_exit() {
    let size = WindowSize::cells(60, 10);
    let pty = LocalPty::spawn(
        PtyOptions {
            program: Some("cmd.exe".into()),
            args: vec!["/C".into(), "echo hello-from-conpty".into()],
            ..Default::default()
        },
        size,
    )
    .expect("spawn pty");

    let (tx, rx) = mpsc::channel();
    let tx = Mutex::new(tx);
    let sink = Arc::new(move |e: CoreEvent| {
        let _ = tx.lock().unwrap().send(e);
    });
    let session = TermSession::spawn(
        SessionId(1),
        Box::new(pty),
        SessionConfig {
            size,
            ..Default::default()
        },
        sink,
    )
    .expect("spawn session");

    let deadline = Instant::now() + Duration::from_secs(20);
    let mut text = String::new();
    while Instant::now() < deadline {
        let exited = matches!(
            rx.recv_timeout(Duration::from_millis(200)),
            Ok(CoreEvent::Exited(..))
        );
        text = session.snapshot().text();
        if exited || text.contains("hello-from-conpty") {
            break;
        }
    }
    assert!(text.contains("hello-from-conpty"), "screen was:\n{text}");
}
