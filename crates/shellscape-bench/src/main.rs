//! Headless performance benchmarks for the terminal engine.
//!
//! ```text
//! shellscape-bench [--quick] [--repeat N] [--json out.json]
//!                  [--check benches/thresholds.toml]
//!                  [--baseline base.json [--tolerance 0.35]]
//! ```
//!
//! Prints one line per metric; with `--repeat N` each metric is the best
//! of N rounds, which takes most of the noise of shared CI machines out. `--check` fails (exit 1) when a metric is
//! outside the absolute limits in the thresholds file; `--baseline` fails
//! when a metric is more than `tolerance` worse than a run of the base
//! branch on the same machine (the CI regression gate).

use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use shellscape_core::{
    CoreEvent, Session, SessionId, Transport, TransportError, TransportKind, WindowSize,
};
use shellscape_term::{SessionConfig, TermSession};

/// One measured number.
struct Metric {
    name: &'static str,
    unit: &'static str,
    higher_is_better: bool,
    value: f64,
}

/// Differences smaller than this are noise, whatever the percentage
/// (a 1 ms startup that becomes 1.5 ms is not a regression).
fn noise_floor(name: &str) -> f64 {
    match name {
        "startup_ms" => 10.0,
        "snapshot_us" => 100.0,
        "peak_rss_mb" => 30.0,
        _ => 0.0,
    }
}

const MB: usize = 1 << 20;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let flag = |name: &str| args.iter().any(|a| a == name);
    let value = |name: &str| {
        args.iter()
            .position(|a| a == name)
            .and_then(|i| args.get(i + 1).cloned())
    };
    if flag("--help") || flag("-h") {
        let usage: Vec<&str> = include_str!("main.rs")
            .lines()
            .skip(3)
            .take(3)
            .map(|l| l.trim_start_matches("//! "))
            .collect();
        println!("{}", usage.join("\n"));
        return;
    }
    let quick = flag("--quick");
    let size_mb = if quick { 16 } else { 100 };

    let rounds: usize = value("--repeat").map_or(1, |n| n.parse().expect("--repeat N"));
    let mut metrics: Vec<Metric> = Vec::new();
    for round in 0..rounds.max(1) {
        let mut got = vec![
            Some(startup()),
            Some(engine_throughput(size_mb)),
            Some(engine_short_lines(size_mb / 4)),
        ];
        got.push(pty_yes(size_mb));
        got.push(pty_cat(size_mb));
        got.push(Some(snapshot_cost()));
        got.push(peak_rss());
        for m in got.into_iter().flatten() {
            if rounds > 1 {
                eprintln!(
                    "round {}: {:<22} {:>10.1} {}",
                    round + 1,
                    m.name,
                    m.value,
                    m.unit
                );
            }
            match metrics.iter_mut().find(|x| x.name == m.name) {
                Some(best) => {
                    let better = if m.higher_is_better {
                        m.value > best.value
                    } else {
                        m.value < best.value
                    };
                    if better {
                        best.value = m.value;
                    }
                }
                None => metrics.push(m),
            }
        }
    }
    for m in &metrics {
        println!("{:<22} {:>10.1} {}", m.name, m.value, m.unit);
    }

    let results: BTreeMap<&str, f64> = metrics.iter().map(|m| (m.name, m.value)).collect();
    if let Some(path) = value("--json") {
        let text = serde_json::to_string_pretty(&results).expect("json");
        std::fs::write(&path, text + "\n").unwrap_or_else(|e| panic!("{path}: {e}"));
    }

    let mut failures = Vec::new();
    if let Some(path) = value("--check") {
        let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path}: {e}"));
        failures.extend(check_limits(&metrics, &text));
    }
    if let Some(path) = value("--baseline") {
        let tolerance: f64 = value("--tolerance").map_or(0.35, |t| t.parse().expect("tolerance"));
        let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path}: {e}"));
        let base: BTreeMap<String, f64> = serde_json::from_str(&text).expect("baseline json");
        failures.extend(check_baseline(&metrics, &base, tolerance));
    }
    if !failures.is_empty() {
        eprintln!("\nperformance regressions:");
        for f in &failures {
            eprintln!("  {f}");
        }
        std::process::exit(1);
    }
}

/// Absolute limits: `[min]` for higher-is-better metrics, `[max]` for the
/// rest. Metrics not listed are not checked.
fn check_limits(metrics: &[Metric], toml_text: &str) -> Vec<String> {
    let t: toml::Table = toml_text.parse().expect("thresholds toml");
    let limit = |section: &str, name: &str| {
        t.get(section)
            .and_then(|s| s.get(name))
            .and_then(|v| v.as_float().or_else(|| v.as_integer().map(|i| i as f64)))
    };
    let mut out = Vec::new();
    for m in metrics {
        if let Some(min) = limit("min", m.name)
            && m.value < min
        {
            out.push(format!(
                "{} = {:.1} {} (minimum {min})",
                m.name, m.value, m.unit
            ));
        }
        if let Some(max) = limit("max", m.name)
            && m.value > max
        {
            out.push(format!(
                "{} = {:.1} {} (maximum {max})",
                m.name, m.value, m.unit
            ));
        }
    }
    out
}

/// Relative check against the base branch measured on the same machine.
fn check_baseline(metrics: &[Metric], base: &BTreeMap<String, f64>, tolerance: f64) -> Vec<String> {
    let mut out = Vec::new();
    for m in metrics {
        let Some(&b) = base.get(m.name) else { continue };
        if b <= 0.0 {
            continue;
        }
        let worse = if m.higher_is_better {
            (b - m.value) / b
        } else {
            (m.value - b) / b
        };
        if worse > tolerance && (m.value - b).abs() > noise_floor(m.name) {
            out.push(format!(
                "{} = {:.1} {} vs {:.1} on the base branch ({:.0}% worse, allowed {:.0}%)",
                m.name,
                m.value,
                m.unit,
                b,
                worse * 100.0,
                tolerance * 100.0
            ));
        }
    }
    out
}

// ------------------------------------------------------------ sessions

fn sink() -> (
    Arc<dyn shellscape_core::EventSink>,
    mpsc::Receiver<CoreEvent>,
) {
    let (tx, rx) = mpsc::channel();
    let tx = Mutex::new(tx);
    let sink = Arc::new(move |e: CoreEvent| {
        let _ = tx.lock().unwrap().send(e);
    });
    (sink, rx)
}

fn wait_exit(rx: &mpsc::Receiver<CoreEvent>, limit: Duration) -> bool {
    let deadline = Instant::now() + limit;
    while let Some(left) = deadline.checked_duration_since(Instant::now()) {
        if let Ok(CoreEvent::Exited(..)) = rx.recv_timeout(left) {
            return true;
        }
    }
    false
}

fn spawn(
    transport: Box<dyn Transport>,
    size: WindowSize,
) -> (TermSession, mpsc::Receiver<CoreEvent>) {
    let (sink, rx) = sink();
    let s = TermSession::spawn(
        SessionId(1),
        transport,
        SessionConfig {
            size,
            ..Default::default()
        },
        sink,
    )
    .expect("spawn session");
    (s, rx)
}

fn median(mut v: Vec<f64>) -> f64 {
    v.sort_by(f64::total_cmp);
    v[v.len() / 2]
}

/// `total` bytes of output made of `chunk` repeated, as if a program
/// printed them (without holding them all in memory).
struct Replay {
    chunk: Arc<Vec<u8>>,
    total: usize,
    done: Arc<Mutex<bool>>,
}

impl Replay {
    fn new(chunk: Vec<u8>, total: usize) -> Self {
        Self {
            chunk: Arc::new(chunk),
            total,
            done: Arc::default(),
        }
    }
}

struct ReplayReader {
    chunk: Arc<Vec<u8>>,
    left: usize,
    pos: usize,
    done: Arc<Mutex<bool>>,
}

impl Read for ReplayReader {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if self.pos == self.chunk.len() {
            self.pos = 0;
        }
        // Like a PTY: at most 4 KiB per read.
        let n = buf
            .len()
            .min(4096)
            .min(self.left)
            .min(self.chunk.len() - self.pos);
        buf[..n].copy_from_slice(&self.chunk[self.pos..self.pos + n]);
        self.pos += n;
        self.left -= n;
        if n == 0 {
            *self.done.lock().unwrap() = true;
        }
        Ok(n)
    }
}

impl Transport for Replay {
    fn kind(&self) -> TransportKind {
        TransportKind::Other("bench".into())
    }
    fn take_reader(&mut self) -> Result<Box<dyn Read + Send>, TransportError> {
        Ok(Box::new(ReplayReader {
            chunk: self.chunk.clone(),
            left: self.total,
            pos: 0,
            done: self.done.clone(),
        }))
    }
    fn take_writer(&mut self) -> Result<Box<dyn Write + Send>, TransportError> {
        Ok(Box::new(std::io::sink()))
    }
    fn resize(&mut self, _: WindowSize) -> Result<(), TransportError> {
        Ok(())
    }
    fn try_wait(&mut self) -> Option<i32> {
        self.done.lock().unwrap().then_some(0)
    }
}

/// Realistic output: colored `ls -l`-style lines, log lines, wide chars.
fn sample_output(bytes: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes + 256);
    let mut i = 0u64;
    while out.len() < bytes {
        let line = match i % 4 {
            0 => format!(
                "drwxr-xr-x  5 user staff  160 Dec 15 12:{:02} \x1b[1;34mdirectory-{i}\x1b[0m\r\n",
                i % 60
            ),
            1 => format!(
                "-rw-r--r--  1 user staff {:>6} Dec 15 12:00 file-{i}.txt\r\n",
                i * 37 % 100_000
            ),
            2 => format!(
                "\x1b[32m2026-12-15T12:00:{:02}Z\x1b[0m INFO request id={i} path=/api/v1/items status=200 took={}ms\r\n",
                i % 60,
                i % 250
            ),
            _ => format!("构建 {i}：编译完成，警告 0 个 ✓ — wide 字符 and emoji 🚀\r\n"),
        };
        out.extend_from_slice(line.as_bytes());
        i += 1;
    }
    out
}

// ------------------------------------------------------------ metrics

/// Engine parse + grid update throughput, no PTY in the way.
fn engine_throughput(size_mb: usize) -> Metric {
    engine("engine_mb_s", sample_output(MB), size_mb)
}

/// The same with next to nothing on each line (`yes`, `seq`): thousands of
/// lines per read, so it is all about how the scrollback turns over.
fn engine_short_lines(size_mb: usize) -> Metric {
    engine("engine_short_mb_s", b"y\r\n".repeat(MB / 3), size_mb)
}

fn engine(name: &'static str, output: Vec<u8>, size_mb: usize) -> Metric {
    let len = size_mb * MB;
    let t = Instant::now();
    let (_s, rx) = spawn(
        Box::new(Replay::new(output, len)),
        WindowSize::cells(120, 40),
    );
    assert!(
        wait_exit(&rx, Duration::from_secs(600)),
        "engine bench timed out"
    );
    Metric {
        name,
        unit: "MB/s",
        higher_is_better: true,
        value: len as f64 / MB as f64 / t.elapsed().as_secs_f64(),
    }
}

#[cfg(unix)]
fn pty_run(script: &str, size: WindowSize) -> Duration {
    use shellscape_pty::{LocalPty, PtyOptions};
    let t = Instant::now();
    let pty = LocalPty::spawn(
        PtyOptions {
            program: Some("/bin/sh".into()),
            args: vec!["-c".into(), script.into()],
            ..Default::default()
        },
        size,
    )
    .expect("spawn pty");
    let (_s, rx) = spawn(Box::new(pty), size);
    assert!(
        wait_exit(&rx, Duration::from_secs(600)),
        "pty bench timed out: {script}"
    );
    t.elapsed()
}

/// Time to a usable session: spawn a PTY shell, run a command, see it exit.
fn startup() -> Metric {
    let mut runs = Vec::new();
    for _ in 0..10 {
        #[cfg(unix)]
        let d = pty_run("printf ready", WindowSize::cells(120, 40));
        #[cfg(not(unix))]
        let d = {
            let t = Instant::now();
            let (_s, rx) = spawn(
                Box::new(Replay::new(b"ready".to_vec(), 5)),
                WindowSize::cells(120, 40),
            );
            wait_exit(&rx, Duration::from_secs(10));
            t.elapsed()
        };
        runs.push(d.as_secs_f64() * 1000.0);
    }
    Metric {
        name: "startup_ms",
        unit: "ms",
        higher_is_better: false,
        value: median(runs),
    }
}

/// `yes` through a real PTY: the classic "huge output" case.
#[cfg(unix)]
fn pty_yes(size_mb: usize) -> Option<Metric> {
    let bytes = size_mb * MB;
    let d = pty_run(
        &format!(
            "yes 'shellscape throughput line: the quick brown fox jumps over the lazy dog' | head -c {bytes}"
        ),
        WindowSize::cells(120, 40),
    );
    Some(Metric {
        name: "pty_yes_mb_s",
        unit: "MB/s",
        higher_is_better: true,
        value: size_mb as f64 / d.as_secs_f64(),
    })
}

#[cfg(not(unix))]
fn pty_yes(_: usize) -> Option<Metric> {
    None
}

/// `cat` of a large file with colors and wide characters through a PTY.
#[cfg(unix)]
fn pty_cat(size_mb: usize) -> Option<Metric> {
    let path = std::env::temp_dir().join(format!("shellscape-bench-{}.txt", std::process::id()));
    let chunk = sample_output(MB).replace_crlf();
    {
        let mut f = std::io::BufWriter::new(std::fs::File::create(&path).expect("bench file"));
        for _ in 0..size_mb {
            f.write_all(&chunk).expect("write bench file");
        }
    }
    let len = chunk.len() * size_mb;
    let d = pty_run(
        &format!("cat '{}'", path.display()),
        WindowSize::cells(120, 40),
    );
    let _ = std::fs::remove_file(&path);
    Some(Metric {
        name: "pty_cat_mb_s",
        unit: "MB/s",
        higher_is_better: true,
        value: len as f64 / MB as f64 / d.as_secs_f64(),
    })
}

#[cfg(not(unix))]
fn pty_cat(_: usize) -> Option<Metric> {
    None
}

#[cfg(any(unix, test))]
trait ReplaceCrlf {
    fn replace_crlf(self) -> Vec<u8>;
}

#[cfg(any(unix, test))]
impl ReplaceCrlf for Vec<u8> {
    /// Files have `\n`; the PTY adds the `\r`.
    fn replace_crlf(self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.len());
        let mut it = self.into_iter().peekable();
        while let Some(b) = it.next() {
            if b == b'\r' && it.peek() == Some(&b'\n') {
                continue;
            }
            out.push(b);
        }
        out
    }
}

/// Cost of taking a full-screen snapshot (done every frame by the UI).
fn snapshot_cost() -> Metric {
    let (s, rx) = spawn(
        Box::new(Replay::new(sample_output(MB), 2 * MB)),
        WindowSize::cells(200, 60),
    );
    wait_exit(&rx, Duration::from_secs(60));
    let mut runs = Vec::new();
    for _ in 0..200 {
        let t = Instant::now();
        let snap = s.snapshot();
        runs.push(t.elapsed().as_secs_f64() * 1e6);
        std::hint::black_box(snap);
    }
    Metric {
        name: "snapshot_us",
        unit: "µs",
        higher_is_better: false,
        value: median(runs),
    }
}

/// Peak resident memory of this process over all of the above.
#[cfg(unix)]
fn peak_rss() -> Option<Metric> {
    let mut u: libc::rusage = unsafe { std::mem::zeroed() };
    // SAFETY: `u` is a valid, writable rusage struct.
    if unsafe { libc::getrusage(libc::RUSAGE_SELF, &mut u) } != 0 {
        return None;
    }
    // Linux reports KiB, macOS bytes.
    let bytes = if cfg!(target_os = "macos") {
        u.ru_maxrss as f64
    } else {
        u.ru_maxrss as f64 * 1024.0
    };
    Some(Metric {
        name: "peak_rss_mb",
        unit: "MB",
        higher_is_better: false,
        value: bytes / MB as f64,
    })
}

#[cfg(not(unix))]
fn peak_rss() -> Option<Metric> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn m(name: &'static str, higher: bool, value: f64) -> Metric {
        Metric {
            name,
            unit: "",
            higher_is_better: higher,
            value,
        }
    }

    #[test]
    fn limits_and_baseline() {
        let ms = [m("engine_mb_s", true, 50.0), m("startup_ms", false, 80.0)];
        let tiny = [m("startup_ms", false, 1.7)];
        let tiny_base: BTreeMap<String, f64> = [("startup_ms".to_string(), 0.8)].into();
        assert!(
            check_baseline(&tiny, &tiny_base, 0.35).is_empty(),
            "below the noise floor"
        );
        let t = "[min]\nengine_mb_s = 60\n[max]\nstartup_ms = 100\n";
        let f = check_limits(&ms, t);
        assert_eq!(f.len(), 1, "{f:?}");
        assert!(f[0].starts_with("engine_mb_s"));

        let base: BTreeMap<String, f64> = [
            ("engine_mb_s".to_string(), 100.0),
            ("startup_ms".into(), 50.0),
        ]
        .into();
        let f = check_baseline(&ms, &base, 0.35);
        // 50% slower throughput and 60% slower startup: both flagged.
        assert_eq!(f.len(), 2, "{f:?}");
        assert!(check_baseline(&ms, &base, 0.7).is_empty());
    }

    #[test]
    fn sample_output_is_sized_and_crlf_stripped() {
        let s = sample_output(10_000);
        assert!(s.len() >= 10_000);
        let f = s.clone().replace_crlf();
        assert!(!f.windows(2).any(|w| w == b"\r\n"));
        assert_eq!(f.len() + f.iter().filter(|b| **b == b'\n').count(), s.len());
    }
}
