//! [`PreviewPane`]: the preview as a terminal pane (a "virtual program"
//! that draws with ANSI text), like the SSH file browser and monitor.

use std::io::{Read, Write};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use shellscape_core::{Transport, TransportError, TransportKind, WindowSize};

use crate::image;
use crate::source::{Meta, Source, load};
use crate::viewer::{Act, Viewer, parse_keys};

/// How often a followed file is checked for changes.
pub const FOLLOW_EVERY: Duration = Duration::from_secs(2);

enum Msg {
    Keys(Vec<u8>),
    Resize(WindowSize),
    Loaded(Result<crate::source::Loaded, String>),
    Tick,
}

enum Job {
    Load,
    /// Reload if the file changed since this.
    Check(Meta),
}

/// See the module docs. `q` or Esc closes it.
pub struct PreviewPane {
    name: String,
    tx: mpsc::Sender<Msg>,
    reader: Option<PaneReader>,
    exit: Arc<Mutex<Option<i32>>>,
}

impl PreviewPane {
    /// Preview `path` (as the user gave it: relative paths and `~` are
    /// resolved by `source`) at `size`.
    pub fn open(source: Box<dyn Source>, path: String, size: WindowSize) -> Self {
        let label = source.label();
        let name = format!("{label}{path}");
        let (tx, rx) = mpsc::channel::<Msg>();
        let (out_tx, out_rx) = mpsc::channel::<Vec<u8>>();
        let (job_tx, job_rx) = mpsc::channel::<Job>();
        let exit = Arc::new(Mutex::new(None));

        let back = tx.clone();
        let p = path.clone();
        std::thread::spawn(move || worker(source, p, job_rx, back));
        let _ = job_tx.send(Job::Load);

        // Follow-mode clock; ends when the pane does.
        let tick = tx.clone();
        std::thread::spawn(move || {
            while tick.send(Msg::Tick).is_ok() {
                std::thread::sleep(FOLLOW_EVERY);
            }
        });

        let exit_w = exit.clone();
        let file = path.rsplit(['/', '\\']).next().unwrap_or(&path).to_string();
        std::thread::spawn(move || {
            let mut size = size;
            let mut v = Viewer::new(&label, &path);
            let mut meta: Option<Meta> = None;
            let draw = |v: &mut Viewer, s: WindowSize| {
                v.render(s.cols, s.rows, (s.cell_width, s.cell_height))
                    .into_bytes()
            };
            let _ = out_tx.send(format!("\x1b[?1049h\x1b[?25l\x1b]0;预览 {file}\x07").into_bytes());
            let _ = out_tx.send(draw(&mut v, size));
            while let Ok(msg) = rx.recv() {
                match msg {
                    Msg::Keys(bytes) => {
                        let mut quit = false;
                        for k in parse_keys(&bytes) {
                            match v.key(k) {
                                Act::Quit => quit = true,
                                Act::Reload => {
                                    v.set_flash("正在刷新…");
                                    let _ = job_tx.send(Job::Load);
                                }
                                Act::Follow(_) | Act::None => {}
                            }
                        }
                        if quit {
                            break;
                        }
                    }
                    Msg::Resize(s) => size = s,
                    Msg::Loaded(Ok(f)) => {
                        meta = Some(f.meta);
                        v.loaded(f);
                    }
                    Msg::Loaded(Err(e)) => v.failed(e),
                    Msg::Tick => {
                        if v.following()
                            && let Some(m) = meta
                        {
                            let _ = job_tx.send(Job::Check(m));
                        }
                        continue;
                    }
                }
                if out_tx.send(draw(&mut v, size)).is_err() {
                    break;
                }
            }
            *exit_w.lock().unwrap() = Some(0);
            let mut bye = image::free(v.image_id()).into_bytes();
            bye.extend_from_slice(b"\x1b[?25h\x1b[?1049l");
            let _ = out_tx.send(bye);
        });

        Self {
            name,
            tx,
            reader: Some(PaneReader {
                rx: out_rx,
                pending: Vec::new(),
                pos: 0,
            }),
            exit,
        }
    }
}

fn worker(
    source: Box<dyn Source>,
    path: String,
    jobs: mpsc::Receiver<Job>,
    back: mpsc::Sender<Msg>,
) {
    let mut resolved: Option<String> = None;
    while let Ok(job) = jobs.recv() {
        let p = match &resolved {
            Some(p) => p.clone(),
            None => match source.resolve(&path) {
                Ok(p) => {
                    resolved = Some(p.clone());
                    p
                }
                Err(e) => {
                    let _ = back.send(Msg::Loaded(Err(e)));
                    continue;
                }
            },
        };
        let msg = match job {
            Job::Load => Msg::Loaded(load(source.as_ref(), &p)),
            Job::Check(prev) => match source.meta(&p) {
                Ok(m) if m != prev => Msg::Loaded(load(source.as_ref(), &p)),
                _ => continue,
            },
        };
        if back.send(msg).is_err() {
            break;
        }
    }
}

impl Transport for PreviewPane {
    fn kind(&self) -> TransportKind {
        TransportKind::Other(format!("preview:{}", self.name))
    }

    fn take_reader(&mut self) -> Result<Box<dyn Read + Send>, TransportError> {
        self.reader
            .take()
            .map(|r| Box::new(r) as Box<dyn Read + Send>)
            .ok_or_else(|| TransportError::Other("reader already taken".into()))
    }

    fn take_writer(&mut self) -> Result<Box<dyn Write + Send>, TransportError> {
        Ok(Box::new(KeyWriter {
            tx: self.tx.clone(),
        }))
    }

    fn resize(&mut self, size: WindowSize) -> Result<(), TransportError> {
        let _ = self.tx.send(Msg::Resize(size));
        Ok(())
    }

    fn try_wait(&mut self) -> Option<i32> {
        *self.exit.lock().unwrap()
    }

    fn kill(&mut self) {
        let _ = self.tx.send(Msg::Keys(b"q".to_vec()));
    }
}

struct PaneReader {
    rx: mpsc::Receiver<Vec<u8>>,
    pending: Vec<u8>,
    pos: usize,
}

impl Read for PaneReader {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        while self.pos >= self.pending.len() {
            match self.rx.recv() {
                Ok(c) => {
                    self.pending = c;
                    self.pos = 0;
                }
                Err(_) => return Ok(0),
            }
        }
        let n = buf.len().min(self.pending.len() - self.pos);
        buf[..n].copy_from_slice(&self.pending[self.pos..self.pos + n]);
        self.pos += n;
        Ok(n)
    }
}

struct KeyWriter {
    tx: mpsc::Sender<Msg>,
}

impl Write for KeyWriter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let _ = self.tx.send(Msg::Keys(buf.to_vec()));
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::source::LocalSource;

    fn read_until(r: &mut dyn Read, needle: &str) -> String {
        let mut all = Vec::new();
        let mut buf = [0u8; 4096];
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while std::time::Instant::now() < deadline {
            let n = r.read(&mut buf).unwrap();
            if n == 0 {
                break;
            }
            all.extend_from_slice(&buf[..n]);
            if String::from_utf8_lossy(&all).contains(needle) {
                break;
            }
        }
        String::from_utf8_lossy(&all).into_owned()
    }

    #[test]
    fn opens_reads_follows_and_quits() {
        let dir = std::env::temp_dir().join(format!("ss-pane-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let log = dir.join("app.log");
        std::fs::write(&log, "10:00:00 INFO first\n").unwrap();
        let src = LocalSource {
            cwd: Some(dir.clone()),
        };
        let mut pane =
            PreviewPane::open(Box::new(src), "app.log".into(), WindowSize::cells(60, 10));
        let mut r = pane.take_reader().unwrap();
        let mut w = pane.take_writer().unwrap();
        let out = read_until(r.as_mut(), "first");
        assert!(out.contains("\x1b[?1049h"));
        assert!(out.contains("日志"));
        // Follow: a new line shows up without pressing anything.
        w.write_all(b"f").unwrap();
        std::thread::sleep(Duration::from_millis(100));
        std::fs::write(&log, "10:00:00 INFO first\n10:00:01 ERROR second\n").unwrap();
        let out = read_until(r.as_mut(), "second");
        assert!(out.contains("second"), "{out}");
        w.write_all(b"q").unwrap();
        let out = read_until(r.as_mut(), "\x1b[?1049l");
        assert!(out.ends_with("\x1b[?1049l"));
        std::thread::sleep(Duration::from_millis(50));
        assert_eq!(pane.try_wait(), Some(0));
    }
}
