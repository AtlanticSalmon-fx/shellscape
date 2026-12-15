//! Running file transfers, so any UI can show their progress and cancel
//! them ("cancel all transfers" in the palette, `x` in the file browser).
//!
//! A transfer registers with [`begin`] and is listed until its
//! [`Transfer`] handle is dropped.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

struct Entry {
    label: String,
    cancel: Arc<AtomicBool>,
    done: Arc<AtomicU64>,
    total: Option<u64>,
    started: Instant,
}

fn registry() -> &'static Mutex<BTreeMap<u64, Entry>> {
    static R: OnceLock<Mutex<BTreeMap<u64, Entry>>> = OnceLock::new();
    R.get_or_init(Default::default)
}

/// A snapshot of one running transfer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TransferInfo {
    pub id: u64,
    pub label: String,
    pub done: u64,
    pub total: Option<u64>,
    pub elapsed: Duration,
}

/// Handle of a running transfer; unregisters on drop.
pub struct Transfer {
    id: u64,
    cancel: Arc<AtomicBool>,
    done: Arc<AtomicU64>,
    started: Instant,
}

/// Register a transfer described by `label` (e.g. "上传 a.txt → web").
pub fn begin(label: impl Into<String>) -> Transfer {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    let cancel = Arc::new(AtomicBool::new(false));
    let done = Arc::new(AtomicU64::new(0));
    let started = Instant::now();
    registry().lock().unwrap().insert(
        id,
        Entry {
            label: label.into(),
            cancel: cancel.clone(),
            done: done.clone(),
            total: None,
            started,
        },
    );
    Transfer {
        id,
        cancel,
        done,
        started,
    }
}

impl Transfer {
    pub fn id(&self) -> u64 {
        self.id
    }

    /// Record progress. Returns `false` once the transfer was cancelled,
    /// which is what [`crate::RemoteFs`] progress callbacks expect.
    pub fn update(&self, done: u64, total: Option<u64>) -> bool {
        self.done.store(done, Ordering::Relaxed);
        if let Some(e) = registry().lock().unwrap().get_mut(&self.id) {
            e.total = total;
        }
        !self.is_cancelled()
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }

    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }

    /// "42%（3.1 MB/s，还剩 5 秒）" style progress text.
    pub fn progress_text(&self, total: Option<u64>) -> String {
        progress_text(
            self.done.load(Ordering::Relaxed),
            total,
            self.started.elapsed(),
        )
    }
}

impl Drop for Transfer {
    fn drop(&mut self) {
        registry().lock().unwrap().remove(&self.id);
    }
}

/// Running transfers, oldest first.
pub fn active() -> Vec<TransferInfo> {
    registry()
        .lock()
        .unwrap()
        .iter()
        .map(|(id, e)| TransferInfo {
            id: *id,
            label: e.label.clone(),
            done: e.done.load(Ordering::Relaxed),
            total: e.total,
            elapsed: e.started.elapsed(),
        })
        .collect()
}

/// Cancel one transfer. Returns whether it was running.
pub fn cancel(id: u64) -> bool {
    registry()
        .lock()
        .unwrap()
        .get(&id)
        .map(|e| e.cancel.store(true, Ordering::Relaxed))
        .is_some()
}

/// Cancel every running transfer; returns how many there were.
pub fn cancel_all() -> usize {
    let r = registry().lock().unwrap();
    for e in r.values() {
        e.cancel.store(true, Ordering::Relaxed);
    }
    r.len()
}

/// Percentage, speed and time left, e.g. "42%（3.1 MB/s，还剩 5 秒）".
pub fn progress_text(done: u64, total: Option<u64>, elapsed: Duration) -> String {
    let secs = elapsed.as_secs_f64();
    let rate = if secs > 0.2 { done as f64 / secs } else { 0.0 };
    let speed = if rate > 0.0 {
        format!("{}/s", crate::monitor_view::human_bytes(rate))
    } else {
        String::new()
    };
    match total.filter(|t| *t > 0) {
        Some(t) => {
            let pct = (done.saturating_mul(100) / t).min(100);
            let left = (rate > 0.0).then(|| (t.saturating_sub(done)) as f64 / rate);
            let mut extra = speed;
            if let Some(l) = left.filter(|_| done < t) {
                extra.push_str(&format!("，还剩 {}", human_duration(l)));
            }
            if extra.is_empty() {
                format!("{pct}%")
            } else {
                format!("{pct}%（{extra}）")
            }
        }
        None => {
            let mut s = crate::monitor_view::human_bytes(done as f64);
            if !speed.is_empty() {
                s.push_str(&format!("（{speed}）"));
            }
            s
        }
    }
}

fn human_duration(secs: f64) -> String {
    let s = secs.ceil() as u64;
    match s {
        0..60 => format!("{s} 秒"),
        60..3600 => format!("{} 分 {} 秒", s / 60, s % 60),
        _ => format!("{} 小时 {} 分", s / 3600, s % 3600 / 60),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registry_lists_and_cancels() {
        let t = begin("上传 a.txt");
        assert!(t.update(10, Some(100)));
        let me = active().into_iter().find(|i| i.id == t.id()).unwrap();
        assert_eq!((me.done, me.total), (10, Some(100)));
        assert!(cancel(t.id()));
        assert!(t.is_cancelled());
        assert!(!t.update(20, Some(100)), "cancelled transfers stop");
        let id = t.id();
        drop(t);
        assert!(active().iter().all(|i| i.id != id));
        assert!(!cancel(id));
    }

    #[test]
    fn progress_text_shows_speed_and_time_left() {
        let s = progress_text(5 << 20, Some(10 << 20), Duration::from_secs(5));
        assert!(s.starts_with("50%（"), "{s}");
        assert!(s.contains("/s"), "{s}");
        assert!(s.contains("还剩 5 秒"), "{s}");
        assert_eq!(progress_text(0, Some(10), Duration::ZERO), "0%");
        assert_eq!(
            progress_text(10, Some(10), Duration::from_secs(1))
                .split('（')
                .next(),
            Some("100%")
        );
        assert!(progress_text(2048, None, Duration::from_secs(1)).contains("/s"));
        assert_eq!(human_duration(125.0), "2 分 5 秒");
    }
}
