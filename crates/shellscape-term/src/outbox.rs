//! What goes to the program: keystrokes, pastes and the terminal's own
//! replies to queries.
//!
//! A program that doesn't read its input makes writes to it block. So a
//! thread of its own does the writing: neither the UI nor the thread that
//! reads the program's output ever waits for it.

use std::io::Write;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{Sender, channel};
use std::thread;

/// Replies are dropped while this much is waiting to be written: a program
/// that keeps asking without reading the answers must not fill the memory.
const MAX_WAITING: usize = 1024 * 1024;

/// Cheap to clone; the writer closes with the last clone.
#[derive(Clone)]
pub struct Outbox {
    tx: Sender<Vec<u8>>,
    waiting: Arc<AtomicUsize>,
    failed: Arc<AtomicBool>,
}

impl Outbox {
    pub fn new(name: String, mut writer: Box<dyn Write + Send>) -> std::io::Result<Self> {
        let (tx, rx) = channel::<Vec<u8>>();
        let waiting = Arc::new(AtomicUsize::new(0));
        let failed = Arc::new(AtomicBool::new(false));
        let outbox = Self {
            tx,
            waiting: waiting.clone(),
            failed: failed.clone(),
        };
        thread::Builder::new().name(name).spawn(move || {
            while let Ok(bytes) = rx.recv() {
                let result = writer.write_all(&bytes).and_then(|()| writer.flush());
                waiting.fetch_sub(bytes.len(), Ordering::SeqCst);
                if let Err(e) = result {
                    log::debug!("write to the program: {e}");
                    failed.store(true, Ordering::SeqCst);
                    break;
                }
            }
        })?;
        Ok(outbox)
    }

    /// Queue what the user typed or pasted. Fails once the program is gone.
    pub fn send(&self, bytes: &[u8]) -> std::io::Result<()> {
        let gone = || std::io::Error::from(std::io::ErrorKind::BrokenPipe);
        if self.failed.load(Ordering::SeqCst) {
            return Err(gone());
        }
        self.waiting.fetch_add(bytes.len(), Ordering::SeqCst);
        self.tx.send(bytes.to_vec()).map_err(|_| gone())
    }

    /// Queue an answer to a query from the program.
    pub fn reply(&self, bytes: &[u8]) {
        if self.waiting.load(Ordering::SeqCst) + bytes.len() <= MAX_WAITING {
            let _ = self.send(bytes);
        }
    }
}
