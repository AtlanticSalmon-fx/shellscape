//! Notice when the config file changes, so settings apply without a
//! restart. Polls the file's size and modification time: no platform
//! file-watching APIs, and editors that save by renaming work too.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, SystemTime};

/// Stops polling when dropped.
pub struct Watcher {
    stop: Arc<AtomicBool>,
}

type Stamp = Option<(SystemTime, u64)>;

fn stamp(path: &Path) -> Stamp {
    let m = std::fs::metadata(path).ok()?;
    Some((m.modified().ok()?, m.len()))
}

impl Watcher {
    /// Call `changed` (from a background thread) whenever `path` is
    /// created, modified or removed.
    pub fn spawn(
        path: PathBuf,
        every: Duration,
        changed: impl Fn() + Send + 'static,
    ) -> std::io::Result<Self> {
        let stop = Arc::new(AtomicBool::new(false));
        let flag = stop.clone();
        thread::Builder::new()
            .name("config-watch".into())
            .spawn(move || {
                let mut last = stamp(&path);
                while !flag.load(Ordering::Relaxed) {
                    thread::sleep(every);
                    let now = stamp(&path);
                    if now != last {
                        last = now;
                        changed();
                    }
                }
            })?;
        Ok(Self { stop })
    }
}

impl Drop for Watcher {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    #[test]
    fn reports_changes() {
        let dir = std::env::temp_dir().join(format!("shellscape-watch-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("config.toml");
        let (tx, rx) = mpsc::channel();
        let tx = std::sync::Mutex::new(tx);
        let _w = Watcher::spawn(p.clone(), Duration::from_millis(20), move || {
            let _ = tx.lock().unwrap().send(());
        })
        .unwrap();
        thread::sleep(Duration::from_millis(60));
        std::fs::write(&p, "scrollback = 1").unwrap();
        rx.recv_timeout(Duration::from_secs(2)).expect("created");
        std::fs::write(&p, "scrollback = 12345").unwrap();
        rx.recv_timeout(Duration::from_secs(2)).expect("modified");
        std::fs::remove_file(&p).unwrap();
        rx.recv_timeout(Duration::from_secs(2)).expect("removed");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
