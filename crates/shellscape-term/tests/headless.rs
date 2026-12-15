//! Proves the engine runs with no UI at all: real PTY, real shell,
//! assertions on the UI-neutral snapshot and command blocks.

use std::sync::Arc;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use shellscape_core::{BlockState, CoreEvent, Session, SessionId, WindowSize};
use shellscape_pty::{LocalPty, PtyOptions};
use shellscape_term::{SessionConfig, TermSession};

#[cfg(unix)]
#[test]
fn shell_output_and_command_blocks() {
    let script = r#"printf '\033]133;A\007$ '; printf '\033]133;C\007'; echo hello-from-pty; printf '\033]133;D;3\007'"#;
    let size = WindowSize::cells(60, 10);
    let pty = LocalPty::spawn(
        PtyOptions {
            program: Some("/bin/sh".into()),
            args: vec!["-c".into(), script.into()],
            ..Default::default()
        },
        size,
    )
    .expect("spawn pty");

    let (tx, rx) = mpsc::channel();
    let tx = std::sync::Mutex::new(tx);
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

    let deadline = Instant::now() + Duration::from_secs(10);
    let mut finished = None;
    let mut exited = false;
    while Instant::now() < deadline && !exited {
        match rx.recv_timeout(Duration::from_millis(200)) {
            Ok(CoreEvent::BlockFinished(_, _, code)) => finished = Some(code),
            Ok(CoreEvent::Exited(..)) => exited = true,
            _ => {}
        }
    }

    let text = session.snapshot().text();
    assert!(text.contains("hello-from-pty"), "screen was:\n{text}");
    assert_eq!(finished, Some(Some(3)));
    let blocks = session.blocks();
    assert_eq!(blocks.len(), 1);
    assert_eq!(blocks[0].state, BlockState::Finished { exit_code: Some(3) });
    assert!(blocks[0].output_line.is_some());
    assert!(exited);
}
