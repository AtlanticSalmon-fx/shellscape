//! Run a command in a PTY with no window and print the resulting screen.
//!
//!     cargo run -p shellscape-term --example headless -- "ls --color=always"

use std::sync::Arc;
use std::sync::mpsc;
use std::time::Duration;

use shellscape_core::{CoreEvent, Session, SessionId, WindowSize};
use shellscape_pty::{LocalPty, PtyOptions};
use shellscape_term::{SessionConfig, TermSession};

fn main() {
    let cmd = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "echo hello; uname -a".into());
    let (program, args) = if cfg!(windows) {
        ("cmd.exe".to_string(), vec!["/C".to_string(), cmd])
    } else {
        ("/bin/sh".to_string(), vec!["-c".to_string(), cmd])
    };
    let size = WindowSize::cells(100, 30);
    let pty = LocalPty::spawn(
        PtyOptions {
            program: Some(program),
            args,
            ..Default::default()
        },
        size,
    )
    .expect("spawn pty");
    let (tx, rx) = mpsc::channel();
    let tx = std::sync::Mutex::new(tx);
    let session = TermSession::spawn(
        SessionId(0),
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
    while let Ok(ev) = rx.recv_timeout(Duration::from_secs(5)) {
        if let CoreEvent::Exited(_, code) = ev {
            println!(
                "{}\n--- exited: {code:?}",
                session.snapshot().text().trim_end()
            );
            return;
        }
    }
    println!("{}\n--- (timeout)", session.snapshot().text().trim_end());
}
