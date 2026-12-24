//! Windows' ConPTY redraws the whole screen after every resize, from its
//! own copy. Replays such redraws (recorded on Windows) and checks that they
//! land on the lines they are copies of. tests/conpty.rs does the same with
//! the real thing.

use std::io::{Read, Write};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

use shellscape_core::{
    CoreEvent, Session, SessionId, Transport, TransportError, TransportKind, WindowSize,
};
use shellscape_term::{SessionConfig, TermSession};

struct Replay(Option<Receiver<Vec<u8>>>);

struct Bytes(Receiver<Vec<u8>>);

impl Read for Bytes {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let Ok(b) = self.0.recv() else { return Ok(0) };
        buf[..b.len()].copy_from_slice(&b);
        Ok(b.len())
    }
}

impl Transport for Replay {
    fn kind(&self) -> TransportKind {
        TransportKind::LocalPty
    }
    fn take_reader(&mut self) -> Result<Box<dyn Read + Send>, TransportError> {
        Ok(Box::new(Bytes(self.0.take().unwrap())))
    }
    fn take_writer(&mut self) -> Result<Box<dyn Write + Send>, TransportError> {
        Ok(Box::new(std::io::sink()))
    }
    fn resize(&mut self, _: WindowSize) -> Result<(), TransportError> {
        Ok(())
    }
    fn redraws_on_resize(&self) -> bool {
        true
    }
    fn kill(&mut self) {}
}

const LONG: &str = "Write-Output aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

fn feed(tx: &Sender<Vec<u8>>, s: &TermSession, text: &str, title: &mut u32) {
    // A directory report at the end tells when all of it was processed.
    *title += 1;
    let cwd = format!("/{title}");
    tx.send(format!("{text}\x1b]7;file://h{cwd}\x07").into_bytes())
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    while s.cwd().as_deref() != Some(&cwd) {
        assert!(Instant::now() < deadline, "not processed: {text:?}");
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn command(cmd: &str, output: &[String]) -> String {
    let mut s = format!("\x1b]133;A\x07PS> \x1b]133;B\x07{cmd}\x1b]133;C\x07\r\n");
    for line in output {
        s.push_str(&format!("{line}\r\n"));
    }
    s + "\x1b]133;D;0\x07"
}

/// What ConPTY sends after a resize: its rows from `lines` on, erasing the
/// rest, then the cursor back after the last prompt.
fn redraw(lines: &[String], cols: usize, rows: usize) -> String {
    let heights = |l: &String| l.len().max(1).div_ceil(cols);
    let used: usize = lines.iter().map(heights).sum();
    assert!(used <= rows);
    let mut s = format!("\x1b[?25l\x1b[H{}\x1b[K", lines.join("\x1b[K\r\n"));
    s.push_str(&"\r\n\x1b[K".repeat(rows - used));
    s + &format!("\x1b[{used};5H\x1b[?25h")
}

fn check(s: &TermSession, commands: &[(String, Vec<String>)], what: &str) {
    let blocks = s.blocks();
    assert_eq!(blocks.len(), commands.len() + 1, "{what}");
    for (b, (cmd, output)) in blocks.iter().zip(commands) {
        s.scroll_to_line(b.prompt_line);
        let snap = s.snapshot();
        let row = snap.row_of_line(b.prompt_line);
        let text = snap.row_text(row as u16);
        let expected = format!("PS> {cmd}");
        assert!(
            expected.starts_with(&text) && text.len() > 5,
            "{what}: {cmd:?} points at {text:?}: {blocks:?}"
        );
        let out = s.block_output(b.id).unwrap();
        assert_eq!(out.lines().collect::<Vec<_>>(), *output, "{what}: {cmd:?}");
    }
    s.scroll(-1_000_000);
    let snap = s.snapshot();
    let last = blocks.last().unwrap().prompt_line;
    assert_eq!(snap.cursor_line, last, "{what}: {blocks:?}");
    assert!(s.prompt_input().is_some(), "{what}: input start lost");
}

fn run(commands: &[(String, Vec<String>)], sizes: &[(u16, u16)]) {
    let (cols, rows) = (120, 16);
    let size = WindowSize::cells(cols, rows);
    let (tx, rx) = channel();
    let s = TermSession::spawn(
        SessionId(1),
        Box::new(Replay(Some(rx))),
        SessionConfig {
            size,
            ..Default::default()
        },
        Arc::new(|_: CoreEvent| {}),
    )
    .unwrap();
    let mut n = 0;
    for (cmd, output) in commands {
        feed(&tx, &s, &command(cmd, output), &mut n);
    }
    feed(&tx, &s, "\x1b]133;A\x07PS> \x1b]133;B\x07", &mut n);
    check(&s, commands, "before");

    // ConPTY's copy: only what is on its screen, never the scrollback.
    let mut lines: Vec<String> = commands
        .iter()
        .flat_map(|(c, o)| std::iter::once(format!("PS> {c}")).chain(o.clone()))
        .chain(["PS> ".into()])
        .collect();
    for (i, (c, r)) in std::iter::once(&(cols, rows)).chain(sizes).enumerate() {
        let (c, r) = (*c as usize, *r as usize);
        while lines
            .iter()
            .map(|l| l.len().max(1).div_ceil(c))
            .sum::<usize>()
            > r
        {
            lines.remove(0);
        }
        if i > 0 {
            s.resize(WindowSize::cells(c as u16, r as u16)).unwrap();
            check(&s, commands, &format!("resized to {c}x{r} ({i})"));
            feed(&tx, &s, &redraw(&lines, c, r), &mut n);
            check(&s, commands, &format!("redrawn at {c}x{r} ({i})"));
        }
    }
}

const SIZES: [(u16, u16); 7] = [
    (60, 16),
    (120, 16),
    (120, 12),
    (120, 16),
    (60, 12),
    (120, 20),
    (120, 16),
];

#[test]
fn a_short_session_stays_in_place() {
    let commands = [
        (LONG.to_string(), vec!["a".repeat(90)]),
        ("echo two".into(), vec!["two".into()]),
        ("echo three".into(), vec!["three".into()]),
    ];
    run(&commands, &SIZES);
}

#[test]
fn scrollback_is_neither_lost_nor_repeated() {
    let commands = [
        ("1..30".into(), (1..=30).map(|i| i.to_string()).collect()),
        (LONG.to_string(), vec!["b".repeat(50)]),
        ("echo two".into(), vec!["two".into()]),
        ("echo three".into(), vec!["three".into()]),
    ];
    run(&commands, &SIZES);
}
