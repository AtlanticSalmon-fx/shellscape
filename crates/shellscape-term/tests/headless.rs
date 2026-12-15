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

#[cfg(unix)]
fn run_to_exit(script: &str) -> TermSession {
    let size = WindowSize::cells(40, 5);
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
    let session = TermSession::spawn(
        SessionId(2),
        Box::new(pty),
        SessionConfig {
            size,
            ..Default::default()
        },
        Arc::new(move |e: CoreEvent| {
            let _ = tx.lock().unwrap().send(e);
        }),
    )
    .expect("spawn session");
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        if let Ok(CoreEvent::Exited(..)) = rx.recv_timeout(Duration::from_millis(200)) {
            break;
        }
    }
    session
}

#[cfg(unix)]
#[test]
fn selection_by_char_word_and_line() {
    use shellscape_core::{CellSide, GridPoint, SelectionKind};
    let s = run_to_exit("printf 'hello world'");
    let p = |col| GridPoint { col, row: 0 };

    assert_eq!(s.selection_text(), None);

    s.start_selection(p(0), CellSide::Left, SelectionKind::Simple);
    s.update_selection(p(4), CellSide::Right);
    assert_eq!(s.selection_text().as_deref(), Some("hello"));
    assert!(s.snapshot().row(0)[2].flags.selected);
    assert!(!s.snapshot().row(0)[7].flags.selected);

    s.start_selection(p(7), CellSide::Left, SelectionKind::Word);
    assert_eq!(s.selection_text().as_deref(), Some("world"));

    s.start_selection(p(3), CellSide::Left, SelectionKind::Line);
    assert_eq!(s.selection_text().as_deref(), Some("hello world\n"));

    s.clear_selection();
    assert_eq!(s.selection_text(), None);
}

#[cfg(unix)]
#[test]
fn mouse_mode_follows_decset() {
    let s = run_to_exit("printf '\\033[?1002h\\033[?1006h'");
    let m = s.mouse_mode();
    assert!(m.drag && m.sgr && !m.motion);
}

#[cfg(unix)]
#[test]
fn unterminated_sync_update_is_flushed() {
    // Begin a synchronized update and never end it.
    let s = run_to_exit("printf '\\033[?2026hstuck'; sleep 1");
    std::thread::sleep(Duration::from_millis(300));
    assert!(s.snapshot().text().contains("stuck"));
}

#[cfg(unix)]
#[test]
fn block_output_and_command_text() {
    use shellscape_core::Session;
    let script = r#"printf '\033]133;A\007$ echo\r\n\033]133;C;cmdline_url=echo%%20hi\007hi\r\nthere\r\n\033]133;D;0\007\033]133;A\007$ \r\n\033]133;D;0\007\033]133;A\007$ '"#;
    let s = run_to_exit(script);
    let blocks = s.blocks();
    // The empty Enter (D without C) must not leave a block behind.
    assert_eq!(blocks.len(), 2, "{blocks:?}");
    assert_eq!(blocks[0].command.as_deref(), Some("echo hi"));
    assert_eq!(s.block_output(blocks[0].id).as_deref(), Some("hi\nthere"));

    s.select_block_output(blocks[0].id);
    assert_eq!(s.selection_text().as_deref(), Some("hi\nthere\n"));
    assert_eq!(s.snapshot().top_line, 0);
}

#[cfg(unix)]
#[test]
fn scroll_to_line_puts_line_at_top() {
    use shellscape_core::Session;
    // 5-row screen, 30 lines of output -> plenty of history.
    let s = run_to_exit("seq 1 30");
    let bottom = s.snapshot().top_line;
    assert!(bottom > 10);
    s.scroll_to_line(3); // up
    assert_eq!(s.snapshot().top_line, 3);
    s.scroll_to_line(10); // down, still in history
    assert_eq!(s.snapshot().top_line, 10);
    s.scroll_to_line(1_000); // past the end -> bottom
    assert_eq!(s.snapshot().top_line, bottom);
}
