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

/// ConPTY redraws its screen after a resize; the command blocks must stay
/// on their commands (tests/redraw.rs covers more sizes with a replay).
#[test]
fn blocks_stay_on_their_commands_when_the_window_is_resized() {
    let size = WindowSize::cells(100, 16);
    let pty = LocalPty::spawn(
        PtyOptions {
            program: Some("powershell.exe".into()),
            shell_integration: true,
            ..Default::default()
        },
        size,
    )
    .expect("spawn pty");
    let s = TermSession::spawn(
        SessionId(1),
        Box::new(pty),
        SessionConfig {
            size,
            ..Default::default()
        },
        Arc::new(|_: CoreEvent| {}),
    )
    .expect("spawn session");
    let wait = |what: &str, done: &dyn Fn() -> bool| {
        let deadline = Instant::now() + Duration::from_secs(30);
        while !done() {
            assert!(
                Instant::now() < deadline,
                "{what}; blocks {:?}, screen:\n{}",
                s.blocks(),
                s.snapshot().text()
            );
            std::thread::sleep(Duration::from_millis(100));
        }
        std::thread::sleep(Duration::from_millis(500));
    };
    let long = format!("echo {}", "a".repeat(80));
    let commands = ["1..30", long.as_str(), "echo two", "echo three"];
    wait("no prompt", &|| s.prompt_input().is_some());
    for (i, c) in commands.iter().enumerate() {
        s.write(format!("{c}\r").as_bytes()).unwrap();
        wait(c, &|| {
            s.blocks().len() == i + 2 && s.prompt_input().is_some()
        });
    }
    for (cols, rows) in [
        (100, 16),
        (50, 16),
        (100, 16),
        (100, 12),
        (100, 16),
        (60, 14),
    ] {
        s.resize(WindowSize::cells(cols, rows)).unwrap();
        std::thread::sleep(Duration::from_millis(1000));
        let blocks = s.blocks();
        for (b, c) in blocks.iter().zip(commands) {
            s.scroll_to_line(b.prompt_line);
            let snap = s.snapshot();
            let row = snap.row_of_line(b.prompt_line) as u16;
            // The prompt may be long enough to wrap: join a few rows.
            let text: String = (row..rows.min(row + 4)).map(|r| snap.row_text(r)).collect();
            let head = &c[..c.len().min(20)];
            assert!(
                text.starts_with("PS ") && text.contains(&format!("> {head}")),
                "{cols}x{rows}: {c:?} points at {text:?}; {blocks:?}\n{}",
                snap.text()
            );
        }
        let numbers = s.block_output(blocks[0].id).unwrap();
        let expected: Vec<String> = (1..=30).map(|n| n.to_string()).collect();
        assert_eq!(
            numbers.lines().collect::<Vec<_>>(),
            expected,
            "{cols}x{rows}"
        );
    }
}
