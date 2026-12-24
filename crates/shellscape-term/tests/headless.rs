//! Proves the engine runs with no UI at all: real PTY, real shell,
//! assertions on the UI-neutral snapshot and command blocks.
//! Uses /bin/sh, so Unix only; tests/conpty.rs covers Windows.
#![cfg(unix)]

use std::sync::Arc;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use shellscape_core::{BlockState, CoreEvent, Session, SessionId, WindowSize};
use shellscape_pty::{LocalPty, PtyOptions};
use shellscape_term::{SessionConfig, TermSession};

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

fn run_to_exit(script: &str) -> TermSession {
    run_with_scrollback(script, SessionConfig::default().scrollback)
}

fn run_with_scrollback(script: &str, scrollback: usize) -> TermSession {
    let (session, rx) = spawn_sh(script, scrollback);
    wait_exit(&rx);
    session
}

#[cfg(unix)]
fn wait_exit(rx: &mpsc::Receiver<CoreEvent>) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        if let Ok(CoreEvent::Exited(..)) = rx.recv_timeout(Duration::from_millis(200)) {
            break;
        }
    }
}

#[cfg(unix)]
fn spawn_sh(script: &str, scrollback: usize) -> (TermSession, mpsc::Receiver<CoreEvent>) {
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
            scrollback,
            ..Default::default()
        },
        Arc::new(move |e: CoreEvent| {
            let _ = tx.lock().unwrap().send(e);
        }),
    )
    .expect("spawn session");
    (session, rx)
}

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

#[test]
fn mouse_mode_follows_decset() {
    let s = run_to_exit("printf '\\033[?1002h\\033[?1006h'");
    let m = s.mouse_mode();
    assert!(m.drag && m.sgr && !m.motion);
}

#[test]
fn unterminated_sync_update_is_flushed() {
    // Begin a synchronized update and never end it.
    let s = run_to_exit("printf '\\033[?2026hstuck'; sleep 1");
    std::thread::sleep(Duration::from_millis(300));
    assert!(s.snapshot().text().contains("stuck"));
}

#[test]
fn every_unterminated_sync_update_is_flushed() {
    // One left open, then a finished one and another left open.
    let (s, rx) = spawn_sh(
        "printf '\\033[?2026hfirst'; sleep 0.6; \
         printf '\\033[?2026h\\033[?2026l\\033[?2026hsecond'; sleep 3",
        100,
    );
    for text in ["first", "second"] {
        let deadline = Instant::now() + Duration::from_secs(2);
        while !s.snapshot().text().contains(text) {
            assert!(Instant::now() < deadline, "{text} is stuck");
            std::thread::sleep(Duration::from_millis(20));
        }
    }
    drop((s, rx));
}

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
    assert_eq!(s.snapshot().top_line(), 0);
}

#[test]
fn scroll_to_line_puts_line_at_top() {
    use shellscape_core::Session;
    // 5-row screen, 30 lines of output -> plenty of history.
    let s = run_to_exit("seq 1 30");
    let bottom = s.snapshot().top_line();
    assert!(bottom > 10);
    s.scroll_to_line(3); // up
    assert_eq!(s.snapshot().top_line(), 3);
    s.scroll_to_line(10); // down, still in history
    assert_eq!(s.snapshot().top_line(), 10);
    s.scroll_to_line(1_000); // past the end -> bottom
    assert_eq!(s.snapshot().top_line(), bottom);
}

#[test]
fn folded_output_takes_one_row() {
    use shellscape_core::{CellSide, GridPoint, RowSource, SelectionKind, Session};
    let script = r#"printf '\033]133;A\007$ seq\r\n\033]133;C\007'; seq 1 20; printf '\033]133;D;0\007\033]133;A\007$ '"#;
    let s = run_to_exit(script);
    let b = s.blocks()[0].clone();
    assert_eq!((b.output_line, b.end_line), (Some(1), Some(21)));

    // Unfolded, the 5-row view shows the tail of the output.
    let snap = s.snapshot();
    assert_eq!(snap.text(), "17\n18\n19\n20\n$");

    assert!(s.set_folded(b.id, true));
    assert!(!s.set_folded(b.id, true), "already folded");
    let snap = s.snapshot();
    assert_eq!(
        &snap.sources[..3],
        &[
            RowSource::Line(0),
            RowSource::Fold {
                start: 1,
                end: 21,
                lines: 20
            },
            RowSource::Line(21),
        ]
    );
    assert_eq!(snap.row_text(0), "$ seq");
    assert_eq!(snap.row_text(2), "$");
    assert_eq!((snap.cursor.row, snap.cursor.visible), (2, true));
    assert_eq!(snap.row_of_line(10), 1);

    // Selecting across the fold keeps the hidden text.
    s.start_selection(
        GridPoint { col: 0, row: 0 },
        CellSide::Left,
        SelectionKind::Line,
    );
    s.update_selection(GridPoint { col: 0, row: 2 }, CellSide::Right);
    let text = s.selection_text().unwrap();
    assert!(
        text.starts_with("$ seq\n1\n2\n") && text.contains("\n20\n$"),
        "{text:?}"
    );
    s.clear_selection();

    s.set_all_folded(false);
    assert_eq!(s.snapshot().text(), "17\n18\n19\n20\n$");
}

#[test]
fn scrolling_steps_over_folds() {
    use shellscape_core::{RowSource, Session};
    // Two blocks of 20 lines each; fold the first.
    let block = |n: u32| {
        format!(
            "printf '\\033]133;A\\007$ b{n}\\r\\n\\033]133;C\\007'; seq 1 20; printf '\\033]133;D;0\\007'; "
        )
    };
    let script = format!("{}{}printf '\\033]133;A\\007$ '", block(1), block(2));
    let s = run_to_exit(&script);
    let blocks = s.blocks();
    assert_eq!(blocks.len(), 3, "{blocks:?}");
    s.set_folded(blocks[0].id, true);

    // Jump to the second prompt, then one row up lands on the fold, and one
    // more on the first prompt: the 20 hidden lines cost a single step.
    s.scroll_to_line(blocks[1].prompt_line);
    assert_eq!(
        s.snapshot().sources[0],
        RowSource::Line(blocks[1].prompt_line)
    );
    s.scroll(1);
    assert_eq!(
        s.snapshot().sources[0],
        RowSource::Fold {
            start: 1,
            end: 21,
            lines: 20
        }
    );
    s.scroll(1);
    assert_eq!(s.snapshot().sources[0], RowSource::Line(0));
    s.scroll(-2);
    assert_eq!(
        s.snapshot().sources[0],
        RowSource::Line(blocks[1].prompt_line)
    );
}

/// One finished block: prompt line, 20 lines of output.
fn seq_block(n: u32) -> String {
    format!(
        "printf '\\033]133;A\\007$ b{n}\\r\\n\\033]133;C\\007'; seq 1 20; printf '\\033]133;D;0\\007'; "
    )
}

#[test]
fn clear_keeps_block_lines_consistent() {
    // `clear` as ncurses sends it (macOS: 3J first; elsewhere 2J first).
    for seq in ["\\033[3J\\033[H\\033[2J", "\\033[H\\033[2J\\033[3J"] {
        check_clear(seq);
    }
}

fn check_clear(seq: &str) {
    use shellscape_core::Session;
    let script = format!(
        "{}printf '{seq}'; {}printf '\\033]133;A\\007$ '",
        seq_block(1),
        seq_block(2)
    );
    let s = run_to_exit(&script);
    let blocks = s.blocks();
    assert_eq!(blocks.len(), 3, "{blocks:?}");
    let (old, new) = (&blocks[0], &blocks[1]);
    assert!(new.prompt_line >= old.end_line.unwrap(), "{blocks:?}");

    // The erased block is gone from the view; the new one lines up with
    // its own text.
    let snap = s.snapshot();
    assert_eq!(snap.row_of_line(old.end_line.unwrap() - 1), -1);
    s.scroll_to_line(new.prompt_line);
    let snap = s.snapshot();
    assert_eq!(snap.row_text(0), "$ b2");
    s.scroll_to_line(0);
    assert_eq!(
        s.snapshot().row_text(0),
        "$ b2",
        "nothing above the clear ({seq:?})"
    );
}

#[test]
fn trimmed_scrollback_keeps_block_lines_valid() {
    use shellscape_core::Session;
    // 30 lines of scrollback, ~66 lines of output: the first block is
    // trimmed away and the later ones must still point at their own text.
    let script = format!(
        "{}{}{}printf '\\033]133;A\\007$ '",
        seq_block(1),
        seq_block(2),
        seq_block(3)
    );
    let s = run_with_scrollback(&script, 30);
    let blocks = s.blocks();
    assert_eq!(blocks.len(), 4, "{blocks:?}");
    s.scroll_to_line(blocks[2].prompt_line);
    assert_eq!(s.snapshot().row_text(0), "$ b3");
    assert_eq!(s.block_output(blocks[2].id).unwrap().lines().count(), 20);
    s.scroll_to_line(blocks[0].prompt_line);
    assert_ne!(s.snapshot().row_text(0), "$ b1", "trimmed away");
}

/// A block whose output lines are 60 wide: two rows each at 40 columns.
#[cfg(unix)]
fn wide_block(n: u32) -> String {
    let wide = "x".repeat(57);
    format!(
        "printf '\\033]133;A\\007$ w{n}\\r\\n\\033]133;C\\007'; \
         for i in 1 2 3 4; do printf '%02d-{wide}\\n' $i; done; printf '\\033]133;D;0\\007'; "
    )
}

#[cfg(unix)]
fn assert_blocks_line_up(s: &TermSession, what: &str) {
    let blocks = s.blocks();
    for (i, b) in blocks.iter().filter(|b| b.end_line.is_some()).enumerate() {
        s.scroll_to_line(b.prompt_line);
        assert_eq!(
            s.snapshot().row_text(0),
            format!("$ w{}", i + 1),
            "{what}: {blocks:?}"
        );
        let out = s.block_output(b.id).unwrap();
        let lines: Vec<_> = out.lines().collect();
        assert_eq!(lines.len(), 4, "{what}: {out:?}");
        assert!(
            lines[0].starts_with("01-x") && lines[3].starts_with("04-x"),
            "{what}: {out:?}"
        );
    }
}

#[cfg(unix)]
#[test]
fn blocks_stay_on_their_lines_when_the_width_changes() {
    let script = format!(
        "{}{}{}printf '\\033]133;A\\007$ '",
        wide_block(1),
        wide_block(2),
        wide_block(3)
    );
    let s = run_to_exit(&script);
    assert_blocks_line_up(&s, "40 columns");
    for (cols, rows) in [(80, 5), (25, 8), (100, 3), (40, 5)] {
        s.resize(WindowSize::cells(cols, rows)).unwrap();
        assert_blocks_line_up(&s, &format!("{cols}x{rows}"));
    }
}

#[cfg(unix)]
#[test]
fn blocks_follow_a_reflow_that_happened_in_a_full_screen_program() {
    // Resized while `vim` (here: the alternate screen) was up; the main
    // screen reflowed underneath where it couldn't be read.
    let script = format!(
        "{}{}printf '\\033[?1049hFULL'; sleep 1; printf '\\033[?1049l'; printf '\\033]133;A\\007$ '",
        wide_block(1),
        wide_block(2)
    );
    let (s, rx) = spawn_sh(&script, SessionConfig::default().scrollback);
    std::thread::sleep(Duration::from_millis(500));
    assert!(s.snapshot().text().contains("FULL"));
    s.resize(WindowSize::cells(90, 5)).unwrap();
    wait_exit(&rx);
    assert_blocks_line_up(&s, "after the alternate screen");
}

#[cfg(unix)]
#[test]
fn search_finds_matches_in_scrollback() {
    use shellscape_core::{LinePoint, SearchError, SearchQuery, Session};
    // 5-row screen, so most of these lines are in the scrollback.
    let s = run_to_exit("printf 'alpha\\nbeta Alpha\\n'; seq 1 20; printf 'a.b axb\\n'");
    let m = s.search(&SearchQuery::plain("alpha"), 100).unwrap();
    assert_eq!(m.len(), 2, "smart case: lowercase matches both");
    assert_eq!(m[0].start, LinePoint { line: 0, col: 0 });
    assert_eq!(m[0].end, LinePoint { line: 0, col: 4 });
    assert_eq!(m[1].start, LinePoint { line: 1, col: 5 });

    let m = s.search(&SearchQuery::plain("Alpha"), 100).unwrap();
    assert_eq!(m.len(), 1, "an uppercase letter makes it case-sensitive");

    // Plain text treats `.` literally; regex mode doesn't.
    assert_eq!(s.search(&SearchQuery::plain("a.b"), 100).unwrap().len(), 1);
    assert_eq!(s.search(&SearchQuery::regex("a.b"), 100).unwrap().len(), 2);
    assert_eq!(
        s.search(&SearchQuery::regex(r"^1\d$"), 100).unwrap().len(),
        10
    );

    // The limit keeps the newest matches.
    let all = s.search(&SearchQuery::regex(r"\d+"), 100).unwrap();
    let few = s.search(&SearchQuery::regex(r"\d+"), 3).unwrap();
    assert_eq!(few, all[all.len() - 3..]);

    assert!(matches!(
        s.search(&SearchQuery::regex("(unclosed"), 100),
        Err(SearchError::InvalidPattern(_))
    ));
    assert!(s.search(&SearchQuery::plain(""), 100).unwrap().is_empty());
}

#[cfg(unix)]
#[test]
fn search_match_wraps_across_lines() {
    use shellscape_core::{LinePoint, SearchQuery, Session};
    // 40 columns: the needle straddles the wrap.
    let s = run_to_exit(&format!("printf '{}needle'", "x".repeat(37)));
    let m = s.search(&SearchQuery::plain("needle"), 10).unwrap();
    assert_eq!(m.len(), 1);
    assert_eq!(m[0].start, LinePoint { line: 0, col: 37 });
    assert_eq!(m[0].end, LinePoint { line: 1, col: 2 });
}

#[cfg(unix)]
#[test]
fn theme_colors_apply_live() {
    use shellscape_core::{Rgb, Session, Theme};
    // Red text on the default background.
    let s = run_to_exit("printf '\\033[31mred\\033[0m plain'");
    let before = s.snapshot();
    assert_eq!(before.row(0)[0].fg, Theme::default().ansi[1]);
    let mut t = Theme::default();
    t.ansi[1] = Rgb::new(1, 2, 3);
    t.foreground = Rgb::new(4, 5, 6);
    t.background = Rgb::new(7, 8, 9);
    s.set_theme(t);
    let after = s.snapshot();
    assert_eq!(after.row(0)[0].fg, Rgb::new(1, 2, 3));
    assert_eq!(after.row(0)[5].fg, Rgb::new(4, 5, 6));
    assert_eq!(after.default_bg, Rgb::new(7, 8, 9));
    assert_eq!(after.row(0)[30].bg, Rgb::new(7, 8, 9));
}

#[cfg(unix)]
#[test]
fn clear_scrollback_keeps_the_cursor_line() {
    use shellscape_core::{SearchQuery, Session};
    // 5-row screen: lots of history, and the last line is a "prompt".
    let s = run_to_exit("seq 1 30; printf '$ typed'");
    let before = s.snapshot();
    assert!(before.live_top > 0);
    let cursor_line = before.cursor_line;
    s.clear_scrollback();
    let snap = s.snapshot();
    assert_eq!(snap.row_text(0), "$ typed");
    assert_eq!(snap.row_text(1), "");
    assert_eq!((snap.cursor.row, snap.cursor.col), (0, 7));
    assert_eq!(snap.cursor_line, cursor_line, "absolute lines stay put");
    assert!(s.search(&SearchQuery::plain("12"), 10).unwrap().is_empty());
    s.scroll(10);
    assert_eq!(
        s.snapshot().row_text(0),
        "$ typed",
        "nothing left to scroll to"
    );
}

#[cfg(unix)]
#[test]
fn output_start_before_the_newline_counts_from_the_next_line() {
    use shellscape_core::Session;
    // PowerShell style: C is written while the cursor is still after the
    // typed command, then the newline, then output.
    let script = r#"printf '\033]133;A\007PS> dir\033]133;C\007\r\nout1\r\nout2\r\n\033]133;D;0\007\033]133;A\007PS> '"#;
    let s = run_to_exit(script);
    let b = &s.blocks()[0];
    assert_eq!(b.output_line, Some(1));
    assert_eq!(s.block_output(b.id).as_deref(), Some("out1\nout2"));
}

#[cfg(unix)]
#[test]
fn fold_summary_counts_logical_lines() {
    use shellscape_core::{RowSource, Session};
    // Two output lines; the first (100 chars) wraps over three 40-col rows.
    let script = r#"printf '\033]133;A\007$ x\r\n\033]133;C\007'; printf '%0100d\r\nshort\r\n' 0; printf '\033]133;D;0\007\033]133;A\007$ '"#;
    let s = run_to_exit(script);
    let b = s.blocks()[0].clone();
    assert_eq!((b.output_line, b.end_line), (Some(1), Some(5)));
    assert!(s.set_folded(b.id, true));
    assert!(s.snapshot().sources.contains(&RowSource::Fold {
        start: 1,
        end: 5,
        lines: 2
    }));
}

#[cfg(unix)]
#[test]
fn prompt_input_is_what_follows_the_input_mark() {
    use shellscape_core::{PromptInput, Session};
    // Prompt, input mark, then the "typed" text as the shell would echo it.
    let s = run_to_exit(r"printf '\033]133;A\007~/p $ \033]133;B\007git st'");
    assert_eq!(
        s.prompt_input(),
        Some(PromptInput {
            text: "git st".into(),
            at_end: true
        })
    );
    // Cursor moved back into the text.
    let s = run_to_exit(r"printf '\033]133;A\007$ \033]133;B\007make test\b\b\b\b'");
    assert_eq!(
        s.prompt_input(),
        Some(PromptInput {
            text: "make test".into(),
            at_end: false
        })
    );
    // Long input wraps (40 columns).
    let long = "x".repeat(50);
    let s = run_to_exit(&format!(
        r"printf '\033]133;A\007$ \033]133;B\007echo {long}'"
    ));
    assert_eq!(s.prompt_input().unwrap().text, format!("echo {long}"));
    // Running a command: nothing to suggest for.
    let s = run_to_exit(r"printf '\033]133;A\007$ \033]133;B\007ls\r\n\033]133;C\007'");
    assert_eq!(s.prompt_input(), None);
    // No input mark from the shell: unknown.
    let s = run_to_exit(r"printf '\033]133;A\007$ ls'");
    assert_eq!(s.prompt_input(), None);
}

#[test]
fn combining_characters_stay_on_their_cell() {
    // "é" as e + U+0301, the way macOS writes file names.
    let s = run_to_exit("printf 'caf\\145\\314\\201 \\344\\270\\255|'");
    let snap = s.snapshot();
    assert_eq!(snap.row_text(0), "cafe\u{301} 中|");
    assert_eq!(snap.marks_of(&snap.row(0)[3]), "\u{301}");
    assert_eq!(snap.marks_of(&snap.row(0)[2]), "");
    assert_eq!(snap.row(0)[7].ch, '|', "takes no column of its own");
}

#[test]
fn a_wide_character_that_wraps_leaves_no_blank_in_the_text() {
    let x = "x".repeat(37);
    let s = run_to_exit(&format!(
        "printf '\\033]133;A\\007$ \\033]133;B\\007{x}中文'"
    ));
    let snap = s.snapshot();
    assert!(snap.row(0)[39].flags.leading_spacer);
    assert_eq!(snap.row_text(1), "中文");
    assert_eq!(s.prompt_input().unwrap().text, format!("{x}中文"));
}

#[test]
fn selecting_half_a_wide_character_selects_all_of_it() {
    use shellscape_core::{CellSide, GridPoint, SelectionKind};
    let s = run_to_exit("printf 'a中文b，好的。'");
    let p = |col| GridPoint { col, row: 0 };
    let selected = || -> Vec<u16> {
        let snap = s.snapshot();
        (0..12)
            .filter(|&c| snap.row(0)[c as usize].flags.selected)
            .collect()
    };
    // Ends on the left cell of 文; starts on the right cell of 中.
    s.start_selection(p(2), CellSide::Left, SelectionKind::Simple);
    s.update_selection(p(3), CellSide::Right);
    assert_eq!(s.selection_text().as_deref(), Some("中文"));
    assert_eq!(selected(), [1, 2, 3, 4], "what shows is what is copied");

    // Chinese punctuation ends a word.
    s.start_selection(p(8), CellSide::Left, SelectionKind::Word);
    assert_eq!(s.selection_text().as_deref(), Some("好的"));
}

#[test]
fn output_longer_than_the_scrollback_can_be_read() {
    // 5000 lines into a 100-line scrollback: most of the block is gone.
    let session = run_with_scrollback(
        r#"printf '\033]133;A\007$ '; printf '\033]133;C\007\n'; seq 1 5000; printf '\033]133;D;0\007'"#,
        100,
    );
    let b = session.blocks()[0].clone();
    assert!(b.output_line.unwrap() < session.oldest_line());

    let text = session.block_output(b.id).expect("the lines that are left");
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines.last(), Some(&"5000"));
    assert!((100..=105).contains(&lines.len()), "{} lines", lines.len());

    session.select_block_output(b.id);
    let selected = session.selection_text().expect("selected");
    assert_eq!(selected.trim_end(), text);

    // Folded, it is one row; unfolding shows the text again.
    assert!(session.set_folded(b.id, true));
    session.snapshot();
    assert!(session.set_folded(b.id, false));
    assert!(session.snapshot().text().contains("5000"));
}

#[test]
fn a_block_that_left_the_scrollback_has_no_output() {
    let session = run_with_scrollback(
        r#"printf '\033]133;A\007$ '; printf '\033]133;C\007\n'; echo old; printf '\033]133;D;0\007'; seq 1 5000"#,
        100,
    );
    let id = session.blocks()[0].id;
    assert_eq!(session.block_output(id).as_deref(), Some(""));
    session.select_block_output(id);
    assert_eq!(session.selection_text(), None);
}
