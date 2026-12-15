//! Logs, crash reports and the "export diagnostics" bundle.
//!
//! - Every log line also goes to `shellscape.log` in [`log_dir`] (rotated
//!   at 5 MB, one old file kept).
//! - A panic on any thread writes `crash-<time>.txt` there: version,
//!   platform, the panic message and location, a backtrace and the last log
//!   lines. The next launch says so once.
//! - [`export`] gathers everything into one text file the user can attach
//!   to a bug report.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

const LOG_FILE: &str = "shellscape.log";
const MAX_LOG: u64 = 5 << 20;
const SEEN_MARK: &str = ".crash-seen";

/// Where logs and crash reports live: `~/Library/Logs/Shellscape` on macOS,
/// `%LOCALAPPDATA%\Shellscape\logs` on Windows, `~/.local/state/shellscape`
/// on Linux. `SHELLSCAPE_LOG_DIR` overrides it.
pub fn log_dir() -> Option<PathBuf> {
    if let Some(d) = std::env::var_os("SHELLSCAPE_LOG_DIR") {
        return Some(PathBuf::from(d));
    }
    if cfg!(target_os = "macos") {
        dirs::home_dir().map(|h| h.join("Library/Logs/Shellscape"))
    } else if cfg!(windows) {
        dirs::data_local_dir().map(|d| d.join("Shellscape").join("logs"))
    } else {
        dirs::state_dir()
            .or_else(dirs::data_local_dir)
            .map(|d| d.join("shellscape"))
    }
}

/// Log to stderr and to the log file; install the crash handler.
pub fn init() {
    let dir = log_dir();
    let file = dir.as_deref().and_then(|d| open_log(d).ok());
    let target = Tee {
        file: file.map(Mutex::new),
    };
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info"))
        .target(env_logger::Target::Pipe(Box::new(target)))
        .init();
    if let Some(d) = &dir {
        let _ = DIR.set(d.clone());
    }
    install_panic_hook();
    log::info!(
        "Shellscape {} on {} {}",
        env!("CARGO_PKG_VERSION"),
        std::env::consts::OS,
        std::env::consts::ARCH
    );
}

static DIR: OnceLock<PathBuf> = OnceLock::new();

fn open_log(dir: &Path) -> io::Result<File> {
    fs::create_dir_all(dir)?;
    let path = dir.join(LOG_FILE);
    if fs::metadata(&path).is_ok_and(|m| m.len() > MAX_LOG) {
        let _ = fs::rename(&path, dir.join(format!("{LOG_FILE}.1")));
    }
    OpenOptions::new().create(true).append(true).open(path)
}

/// stderr + log file.
struct Tee {
    file: Option<Mutex<File>>,
}

impl Write for Tee {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let _ = io::stderr().write_all(buf);
        if let Some(f) = &self.file {
            let _ = f.lock().unwrap().write_all(buf);
        }
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        if let Some(f) = &self.file {
            let _ = f.lock().unwrap().flush();
        }
        io::stderr().flush()
    }
}

fn install_panic_hook() {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let thread = std::thread::current();
        let report = crash_report(
            thread.name().unwrap_or("unnamed"),
            &panic_message(info),
            &info
                .location()
                .map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column()))
                .unwrap_or_default(),
            &std::backtrace::Backtrace::force_capture().to_string(),
        );
        if let Some(dir) = DIR.get() {
            let path = dir.join(format!("crash-{}.txt", file_stamp(SystemTime::now())));
            if fs::write(&path, &report).is_ok() {
                eprintln!("Shellscape crashed; report saved to {}", path.display());
            }
        }
        previous(info);
    }));
}

fn panic_message(info: &std::panic::PanicHookInfo<'_>) -> String {
    let p = info.payload();
    p.downcast_ref::<&str>()
        .map(|s| s.to_string())
        .or_else(|| p.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "(non-text panic payload)".into())
}

/// The text of a crash report.
pub fn crash_report(thread: &str, message: &str, location: &str, backtrace: &str) -> String {
    let mut s = String::new();
    s.push_str(&header("Shellscape crash report"));
    s.push_str(&format!(
        "thread:   {thread}\npanic:    {message}\nat:       {location}\n\n"
    ));
    s.push_str("backtrace:\n");
    s.push_str(backtrace);
    s.push_str("\n\nlast log lines:\n");
    if let Some(dir) = DIR.get() {
        s.push_str(&tail_lines(&dir.join(LOG_FILE), 200));
    }
    s
}

fn header(title: &str) -> String {
    format!(
        "{title}\n{}\nversion:  {}\nplatform: {} {} ({})\ntime:     {}\n\n",
        "=".repeat(title.len()),
        env!("CARGO_PKG_VERSION"),
        std::env::consts::OS,
        std::env::consts::ARCH,
        std::env::consts::FAMILY,
        human_stamp(SystemTime::now())
    )
}

/// Crash reports, newest first.
fn crash_reports(dir: &Path) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with("crash-") && n.ends_with(".txt"))
        })
        .collect();
    v.sort();
    v.reverse();
    v
}

/// A crash report newer than the last one we told the user about. Marks
/// it as told.
pub fn unseen_crash() -> Option<PathBuf> {
    let dir = DIR.get()?;
    let newest = crash_reports(dir).into_iter().next()?;
    let mark = dir.join(SEEN_MARK);
    let seen = fs::read_to_string(&mark).unwrap_or_default();
    let name = newest.file_name()?.to_string_lossy().into_owned();
    if seen.trim() == name {
        return None;
    }
    let _ = fs::write(&mark, &name);
    Some(newest)
}

/// Write one diagnostics file into `dest` (the Downloads folder): system
/// info, the config file, recent crash reports and the log. Returns its
/// path.
pub fn export(dest: &Path, config: Option<&Path>) -> io::Result<PathBuf> {
    let mut s = header("Shellscape diagnostics");
    s.push_str(&format!(
        "log dir:  {}\nconfig:   {}\nshell:    {}\nTERM:     {}\nlang:     {}\n\n",
        DIR.get().map_or("-".into(), |d| d.display().to_string()),
        config.map_or("-".into(), |c| c.display().to_string()),
        std::env::var("SHELL").unwrap_or_else(|_| "-".into()),
        std::env::var("TERM").unwrap_or_else(|_| "-".into()),
        std::env::var("LANG").unwrap_or_else(|_| "-".into()),
    ));
    if let Some(c) = config {
        s.push_str("---- config.toml ----\n");
        s.push_str(&fs::read_to_string(c).unwrap_or_else(|e| format!("({e})\n")));
        s.push('\n');
    }
    if let Some(dir) = DIR.get() {
        for r in crash_reports(dir).into_iter().take(5) {
            s.push_str(&format!("---- {} ----\n", r.display()));
            s.push_str(&fs::read_to_string(&r).unwrap_or_default());
            s.push('\n');
        }
        s.push_str("---- log (most recent last) ----\n");
        let old = dir.join(format!("{LOG_FILE}.1"));
        if old.exists() {
            s.push_str(&tail_lines(&old, 1000));
        }
        s.push_str(&tail_lines(&dir.join(LOG_FILE), 3000));
    }
    fs::create_dir_all(dest)?;
    let path = dest.join(format!(
        "shellscape-diagnostics-{}.txt",
        file_stamp(SystemTime::now())
    ));
    fs::write(&path, s)?;
    Ok(path)
}

fn tail_lines(path: &Path, n: usize) -> String {
    let Ok(text) = fs::read(path) else {
        return String::new();
    };
    let text = String::from_utf8_lossy(&text);
    let lines: Vec<&str> = text.lines().collect();
    let mut out = lines[lines.len().saturating_sub(n)..].join("\n");
    out.push('\n');
    out
}

/// UTC date and time parts of `t`.
fn utc(t: SystemTime) -> (i64, u32, u32, u64, u64, u64) {
    let secs = t.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    // Howard Hinnant's civil_from_days.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let y = yoe + era * 400 + i64::from(m <= 2);
    (y, m, d, rem / 3600, rem % 3600 / 60, rem % 60)
}

fn file_stamp(t: SystemTime) -> String {
    let (y, mo, d, h, mi, s) = utc(t);
    format!("{y:04}{mo:02}{d:02}-{h:02}{mi:02}{s:02}")
}

fn human_stamp(t: SystemTime) -> String {
    let (y, mo, d, h, mi, s) = utc(t);
    format!("{y:04}-{mo:02}-{d:02} {h:02}:{mi:02}:{s:02} UTC")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn stamps_are_utc_calendar_dates() {
        let t = UNIX_EPOCH + Duration::from_secs(1_765_800_000); // 2025-12-15 12:00:00 UTC
        assert_eq!(human_stamp(t), "2025-12-15 12:00:00 UTC");
        assert_eq!(file_stamp(t), "20251215-120000");
        let leap = UNIX_EPOCH + Duration::from_secs(951_782_400); // 2000-02-29
        assert_eq!(human_stamp(leap), "2000-02-29 00:00:00 UTC");
    }

    #[test]
    fn report_and_export() {
        let dir = std::env::temp_dir().join(format!("ss-diag-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let _ = DIR.set(dir.clone());
        let dir = DIR.get().unwrap().clone();
        fs::write(dir.join(LOG_FILE), "line one\nline two\n").unwrap();
        let r = crash_report("main", "boom", "src/x.rs:1:2", "frame 0");
        assert!(r.contains("panic:    boom"));
        assert!(r.contains("line two"));
        fs::write(dir.join("crash-20261215-000001.txt"), &r).unwrap();

        assert!(unseen_crash().is_some());
        assert!(unseen_crash().is_none(), "told once");

        let cfg = dir.join("config.toml");
        fs::write(&cfg, "font_size = 14\n").unwrap();
        let out = export(&dir.join("out"), Some(&cfg)).unwrap();
        let text = fs::read_to_string(out).unwrap();
        assert!(text.starts_with("Shellscape diagnostics"));
        assert!(text.contains("font_size = 14"));
        assert!(text.contains("panic:    boom"));
        assert!(text.contains("line one"));
        let _ = fs::remove_dir_all(&dir);
    }
}
