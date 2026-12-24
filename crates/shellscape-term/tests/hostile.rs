//! Output nobody should trust: random mixes of escape sequences, shell
//! marks and images, with the user scrolling, selecting, folding and
//! resizing meanwhile. Nothing may panic or hang.
//!
//! `HOSTILE_ROUNDS=5000 cargo test -p shellscape-term --test hostile` runs
//! it for longer; a failure names its seed.

use std::io::{Read, Write};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

use shellscape_core::{
    CellSide, CoreEvent, GridPoint, SearchQuery, SelectionKind, Session, SessionId, Transport,
    TransportError, TransportKind, WindowSize,
};
use shellscape_term::{SessionConfig, TermSession};

struct Feed(Option<Receiver<Vec<u8>>>, bool);

struct Bytes(Receiver<Vec<u8>>, Vec<u8>);

impl Read for Bytes {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if self.1.is_empty() {
            let Ok(b) = self.0.recv() else { return Ok(0) };
            self.1 = b;
        }
        let n = self.1.len().min(buf.len());
        buf[..n].copy_from_slice(&self.1[..n]);
        self.1.drain(..n);
        Ok(n)
    }
}

impl Transport for Feed {
    fn kind(&self) -> TransportKind {
        TransportKind::Other("test".into())
    }
    fn take_reader(&mut self) -> Result<Box<dyn Read + Send>, TransportError> {
        Ok(Box::new(Bytes(self.0.take().unwrap(), Vec::new())))
    }
    fn take_writer(&mut self) -> Result<Box<dyn Write + Send>, TransportError> {
        Ok(Box::new(std::io::sink()))
    }
    fn resize(&mut self, _: WindowSize) -> Result<(), TransportError> {
        Ok(())
    }
    fn redraws_on_resize(&self) -> bool {
        self.1
    }
    fn kill(&mut self) {}
}

/// xorshift: reproducible from its seed, no dependency.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
    fn pick<'a, T: ?Sized>(&mut self, of: &[&'a T]) -> &'a T {
        of[self.below(of.len() as u64) as usize]
    }
    /// Mostly small, sometimes absurd.
    fn number(&mut self) -> u64 {
        match self.below(10) {
            0 => 65_535,
            1 => 4_294_967_295,
            2 => u64::MAX,
            3 => 0,
            _ => self.below(40),
        }
    }
}

fn piece(r: &mut Rng, out: &mut Vec<u8>) {
    let (a, b, c) = (r.number(), r.number(), r.number());
    let s = match r.below(20) {
        0 => r.pick(&["\x1b]133;A\x07$ ", "\x1b]133;B\x07"]).to_string(),
        1 => "\x1b]133;A\x07$ \x1b]133;B\x07ls\x1b]133;C;cmdline_url=ls\x07\r\n".into(),
        2 => r.pick(&["\x1b]133;D;0\x07", "\x1b]133;C\x07"]).to_string(),
        3 => r
            .pick(&[
                "\x1b[?1049h",
                "\x1b[?1049l",
                "\x1b[?47h",
                "\x1b[?47l",
                "\x1bc",
                "\x1b[!p",
                "\x1b[?2026h",
                "\x1b[?2026l",
                "\x1b[?3h",
                "\x1b[?6h",
                "\x1b[?7l",
                "\x1b[?7h",
            ])
            .to_string(),
        4 => r
            .pick(&["\x1b[2J", "\x1b[3J", "\x1b[3J\x1b[2J", "\x1b[H", "\x1b[J"])
            .to_string(),
        5 => format!(
            "\x1b[{a};{b}{}",
            r.pick(&[
                "A", "B", "C", "D", "G", "H", "L", "M", "P", "S", "T", "X", "@", "d", "r", "b"
            ])
        ),
        6 => format!(
            "\x1b[{a};{b};{c}{}",
            r.pick(&["m", "t", "n", "c", "u", "q", " q"])
        ),
        7 => format!("\x1b_Ga=T,f=32,s=1,v=1,i={a},c={b},r={c};AAAAAA==\x1b\\"),
        8 => format!("\x1b_Ga=p,i={a},c={b},r={c},C=1\x1b\\\x1b_Ga=d,d=a\x1b\\"),
        9 => format!("\x1bP0;1q\"1;1;{};{}#1~-~\x1b\\", a % 50, b % 50),
        10 => format!("\x1b]8;;http://x/{a}\x07link\x1b]8;;\x07"),
        11 => "\n".repeat(r.below(120) as usize),
        12 => "中文宽字 👩‍👩‍👧 e\u{301}\u{200d}\u{fe0f}".repeat(1 + r.below(9) as usize),
        13 => "x".repeat(r.below(300) as usize),
        14 => r
            .pick(&["\x1b", "\x1b]", "\x1bP", "\x1b_G", "\x1b[", "\x18", "\x07"])
            .to_string(),
        15 => r
            .pick(&[
                "\x1bD", "\x1bM", "\x1bE", "\x1b7", "\x1b8", "\x1b#8", "\x1bH",
            ])
            .to_string(),
        16 => {
            let n = r.below(24);
            for _ in 0..n {
                out.push(r.next() as u8);
            }
            return;
        }
        _ => "output line\r\n".repeat(r.below(20) as usize),
    };
    out.extend_from_slice(s.as_bytes());
}

fn act(r: &mut Rng, s: &TermSession, size: &mut (u16, u16)) {
    let at = |r: &mut Rng| GridPoint {
        row: r.below(60) as u16,
        col: r.below(200) as u16,
    };
    let blocks = s.blocks();
    match r.below(9) {
        0 => {
            *size = (1 + r.below(120) as u16, 1 + r.below(50) as u16);
            s.resize(WindowSize::cells(size.0, size.1)).unwrap();
        }
        1 => s.scroll(r.below(200) as i32 - 100),
        2 => {
            s.start_selection(at(r), CellSide::Left, SelectionKind::Word);
            s.update_selection(at(r), CellSide::Right);
        }
        3 => s.scroll_to_line(r.below(500) as i64),
        4 => s.set_all_folded(r.below(2) == 0),
        5 => s.clear_scrollback(),
        6 => {
            let _ = s.search(&SearchQuery::plain("o"), 100);
        }
        _ => {
            for b in &blocks {
                if r.below(3) == 0 {
                    s.block_output(b.id);
                    s.select_block_output(b.id);
                    s.set_folded(b.id, r.below(2) == 0);
                }
            }
        }
    }
    s.selection_text();
    s.prompt_input();
    let snap = s.snapshot();
    assert_eq!(snap.cells.len(), snap.cols as usize * snap.rows as usize);
}

fn open(redraws: bool, scrollback: usize) -> (Sender<Vec<u8>>, TermSession) {
    let (tx, rx) = channel();
    let config = SessionConfig {
        scrollback,
        ..Default::default()
    };
    let sink = Arc::new(|_: CoreEvent| {});
    let s = TermSession::spawn(
        SessionId(1),
        Box::new(Feed(Some(rx), redraws)),
        config,
        sink,
    );
    (tx, s.unwrap())
}

/// Send `bytes` and wait until they are processed.
fn feed(tx: &Sender<Vec<u8>>, s: &TermSession, mut bytes: Vec<u8>, n: u64) {
    // End whatever string the bytes left open, then report a directory.
    bytes.extend_from_slice(format!("\x18\x1b\\\x1b\\\x1b]7;file://h/{n}\x07").as_bytes());
    tx.send(bytes).unwrap();
    let deadline = Instant::now() + Duration::from_secs(20);
    while s.cwd() != Some(format!("/{n}")) {
        assert!(Instant::now() < deadline, "the terminal hangs");
        std::thread::sleep(Duration::from_micros(200));
    }
}

#[test]
fn random_output_never_panics() {
    let rounds: u64 = std::env::var("HOSTILE_ROUNDS")
        .ok()
        .and_then(|n| n.parse().ok())
        .unwrap_or(60);
    let first: u64 = std::env::var("HOSTILE_SEED")
        .ok()
        .and_then(|n| n.parse().ok())
        .unwrap_or(1);
    for seed in first..first + rounds {
        let run = std::panic::catch_unwind(|| {
            let mut r = Rng(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15));
            let (tx, s) = open(seed % 2 == 0, [0, 30, 1000][seed as usize % 3]);
            let mut size = (80, 24);
            for n in 0..40 {
                let mut bytes = Vec::new();
                for _ in 0..r.below(12) {
                    piece(&mut r, &mut bytes);
                }
                feed(&tx, &s, bytes, n);
                act(&mut r, &s, &mut size);
            }
        });
        assert!(run.is_ok(), "failed with HOSTILE_SEED={seed}");
    }
}

#[test]
fn endless_strings_are_cut() {
    let (tx, s) = open(false, 100);
    let mut title = b"\x1b]2;".to_vec();
    title.resize(20 << 20, b'x');
    feed(&tx, &s, title, 1);
    assert!(s.title().len() < 1 << 20, "{} bytes", s.title().len());
    // Same when a control byte sits between ESC and `]`.
    let mut title = b"\x1b\n]2;".to_vec();
    title.resize(20 << 20, b'y');
    feed(&tx, &s, title, 2);
    assert!(s.title().len() < 1 << 20, "{} bytes", s.title().len());
    // What follows is read normally again.
    feed(&tx, &s, b"\x1b]2;ok\x07after".to_vec(), 3);
    assert_eq!(s.title(), "ok");
    assert!(s.snapshot().row_text(1).contains("after"));
}

#[test]
fn long_device_strings_dont_stall() {
    let (tx, s) = open(false, 100);
    let mut digits = b"\x1bP".to_vec();
    digits.resize(4 << 20, b'0');
    feed(&tx, &s, digits, 1);
}

#[test]
fn a_flood_of_marks_stays_small() {
    let (events, seen) = channel();
    let (tx, rx) = channel();
    let s = TermSession::spawn(
        SessionId(1),
        Box::new(Feed(Some(rx), false)),
        SessionConfig::default(),
        Arc::new(move |e: CoreEvent| {
            let _ = events.send(e);
        }),
    )
    .unwrap();
    let run = "\x1b]133;A\x07\x1b]133;C;cmdline=x\x07\x1b]133;D\x07\x1b]52;c;QQ==\x07\x07";
    feed(&tx, &s, run.repeat(50_000).into_bytes(), 1);
    assert!(s.blocks().len() <= 5000, "{}", s.blocks().len());
    let n = seen.try_iter().count();
    assert!(n < 5000, "{n} events for the app to handle");
}

/// A program that prints queries but never reads the replies.
#[test]
fn unread_replies_dont_freeze_the_window() {
    struct Stuck(Feed);
    struct Never;
    impl Write for Never {
        fn write(&mut self, _: &[u8]) -> std::io::Result<usize> {
            loop {
                std::thread::park();
            }
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    impl Transport for Stuck {
        fn kind(&self) -> TransportKind {
            TransportKind::Other("test".into())
        }
        fn take_reader(&mut self) -> Result<Box<dyn Read + Send>, TransportError> {
            self.0.take_reader()
        }
        fn take_writer(&mut self) -> Result<Box<dyn Write + Send>, TransportError> {
            Ok(Box::new(Never))
        }
        fn resize(&mut self, _: WindowSize) -> Result<(), TransportError> {
            Ok(())
        }
        fn kill(&mut self) {}
    }
    let (tx, rx) = channel();
    let (done, finished) = channel();
    std::thread::spawn(move || {
        let s = TermSession::spawn(
            SessionId(1),
            Box::new(Stuck(Feed(Some(rx), false))),
            SessionConfig::default(),
            Arc::new(|_: CoreEvent| {}),
        )
        .unwrap();
        feed(&tx, &s, "\x1b[c".repeat(100_000).into_bytes(), 1);
        s.write(&vec![b'x'; 1 << 20]).unwrap();
        s.snapshot();
        done.send(()).unwrap();
    });
    finished
        .recv_timeout(Duration::from_secs(20))
        .expect("snapshot blocked by a reply nobody reads");
}

/// A small sequence can ask for an image thousands of lines tall.
#[test]
fn tall_images_dont_stall() {
    let (tx, s) = open(false, 1000);
    let mut b = b"\x1b_Ga=t,f=32,s=1,v=1,i=1,q=2;AAAAAA==\x1b\\".to_vec();
    b.extend("\x1b_Ga=p,i=1,r=4096\x1b\\".repeat(20_000).as_bytes());
    feed(&tx, &s, b, 1);
}
