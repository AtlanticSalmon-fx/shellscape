//! Inline images end to end: a real PTY prints kitty, iTerm2 and sixel
//! sequences; the snapshot carries the placements.
#![cfg(unix)]

use std::sync::Arc;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use base64::Engine;
use shellscape_core::{CoreEvent, Session, SessionId, WindowSize};
use shellscape_pty::{LocalPty, PtyOptions};
use shellscape_term::{SessionConfig, TermSession};

fn run(script: &str, rows: u16) -> TermSession {
    let size = WindowSize {
        cols: 40,
        rows,
        cell_width: 8,
        cell_height: 16,
    };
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
        SessionId(3),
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

fn b64(d: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(d)
}

#[test]
fn sixel_takes_cells_and_moves_the_cursor_below() {
    // 16x12 px = 2x1 cells at 8x16.
    let s = run(r"printf 'top\n\033Pq#1!16~-!16~\033\\after'", 10);
    let snap = s.snapshot();
    assert_eq!(snap.images.len(), 1, "{:?}", snap.images);
    let img = &snap.images[0];
    assert_eq!((img.row, img.col, img.cols, img.rows), (1, 0, 2, 1));
    assert_eq!((img.image.width, img.image.height), (16, 12));
    assert_eq!(
        snap.row_text(2),
        "after",
        "text continues below:\n{}",
        snap.text()
    );
}

#[test]
fn kitty_image_sized_in_cells_puts_the_cursor_to_its_right() {
    let px = b64(&[255u8, 0, 0, 255]);
    let s = run(
        &format!(r"printf 'ab\033_Ga=T,f=32,s=1,v=1,c=3,r=2,q=2;{px}\033\\X'"),
        10,
    );
    let snap = s.snapshot();
    assert_eq!(snap.images.len(), 1);
    let img = &snap.images[0];
    assert_eq!((img.row, img.col, img.cols, img.rows), (0, 2, 3, 2));
    assert_eq!(snap.row_text(1), "     X", "{}", snap.text());
}

#[test]
fn kitty_replies_and_deletes() {
    // Transmit with an id (reply OK goes back to the program, which echoes
    // it), show it twice, then delete it.
    let px = b64(&[0u8, 255, 0, 255]);
    let script = format!(
        r#"stty raw -echo; printf '\033_Ga=t,f=32,s=1,v=1,i=5;{px}\033\\'; r=$(dd bs=1 count=11 2>/dev/null | od -An -c | tr -d ' \n'); printf '\033_Ga=p,i=5,q=2\033\\\033_Ga=p,i=5,q=2\033\\\r\n%s\r\n' "$r"; sleep 0.3"#
    );
    let s = run(&script, 10);
    let snap = s.snapshot();
    assert!(snap.text().contains("Gi=5;OK"), "{}", snap.text());
    assert_eq!(snap.images.len(), 2);

    let script = format!(
        r"printf '\033_Ga=T,f=32,s=1,v=1,i=5,q=2;{px}\033\\\033_Ga=T,f=32,s=1,v=1,i=6,q=2;{px}\033\\'; printf '\033_Ga=d,d=i,i=5,q=2\033\\'"
    );
    let snap = run(&script, 10).snapshot();
    assert_eq!(snap.images.len(), 1, "only id 6 is left");
}

#[test]
fn iterm_image_scrolls_with_the_text() {
    // A 1x1 PNG shown 4 cells wide, 2 tall, then enough lines to scroll it
    // partly off the top of a 4-row screen.
    let png = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR4nGP4z8DwHwAFAAH/iZk9HQAAAABJRU5ErkJggg==";
    let s = run(
        &format!(r"printf 'x\033]1337;File=inline=1;width=4;height=2:{png}\007'; printf 'a\nb\n'"),
        4,
    );
    let snap = s.snapshot();
    assert_eq!(snap.images.len(), 1, "{}", snap.text());
    let img = &snap.images[0];
    assert_eq!((img.cols, img.rows, img.col), (4, 2, 1));
    // Lines: x+image(0..2), a(2), b(3), empty(4) -> view shows 1..4.
    assert_eq!(img.row, -1, "{}", snap.text());
    // Scrolling back brings it all into view.
    s.scroll(1);
    assert_eq!(s.snapshot().images[0].row, 0);
}

#[test]
fn clear_drops_images_with_the_scrollback() {
    let s = run(
        r"printf '\033Pq#1~\033\\'; printf '\033[3J\033[H\033[2J'",
        4,
    );
    assert!(s.snapshot().images.is_empty() || s.snapshot().images[0].row < 0);
}
