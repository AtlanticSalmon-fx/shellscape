//! The resource monitor as a terminal pane.
//!
//! [`MonitorPane`] is a [`Transport`] whose "program" is a dashboard drawn
//! with ANSI text from [`Monitor`] snapshots. A frontend opens it like any
//! other pane (e.g. split next to an SSH shell) and the terminal renderer
//! does the drawing, so it needs no extra UI toolkit. `q` closes it.

use std::io::{Read, Write};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use shellscape_core::CellWidth;
use shellscape_core::{Transport, TransportError, TransportKind, WindowSize};
use unicode_width::UnicodeWidthChar;

use crate::client::{SshClient, SshError};
use crate::monitor::{Monitor, Snapshot};

/// How often the dashboard refreshes.
pub const REFRESH: Duration = Duration::from_secs(2);

enum Msg {
    Frame(Box<Result<Snapshot, SshError>>),
    Resize(WindowSize),
    Quit,
}

/// See the module docs.
pub struct MonitorPane {
    host: String,
    tx: mpsc::Sender<Msg>,
    reader: Option<PaneReader>,
    exit: Arc<Mutex<Option<i32>>>,
}

impl MonitorPane {
    /// Start sampling `client` and drawing at `size`.
    pub fn open(client: SshClient, size: WindowSize) -> Self {
        let host = client.host().alias.clone();
        let (tx, rx) = mpsc::channel::<Msg>();
        let (out_tx, out_rx) = mpsc::channel::<Vec<u8>>();
        let exit = Arc::new(Mutex::new(None));

        // Sampler -> drawing thread.
        let sampler = Monitor::spawn(client, REFRESH);
        let tx_frames = tx.clone();
        std::thread::spawn(move || {
            while let Ok(r) = sampler.rx.recv() {
                if tx_frames.send(Msg::Frame(Box::new(r))).is_err() {
                    break;
                }
            }
        });

        let exit_w = exit.clone();
        let title = host.clone();
        std::thread::spawn(move || {
            let mut size = size;
            let mut last: Option<Result<Snapshot, String>> = None;
            // Alternate screen, no cursor, window title.
            let _ = out_tx
                .send(format!("\x1b[?1049h\x1b[?25l\x1b]0;{title} 资源监控\x07").into_bytes());
            let draw = |last: &Option<Result<Snapshot, String>>, size: WindowSize| {
                let body = match last {
                    None => vec![format!(" 正在读取 {title} 的资源占用…")],
                    Some(Ok(s)) => render(s, size.cols as usize),
                    Some(Err(e)) => wrap(e, size.cols.saturating_sub(2).max(10) as usize)
                        .into_iter()
                        .map(|l| format!(" \x1b[31m{l}\x1b[0m"))
                        .collect(),
                };
                frame(&body, size)
            };
            let _ = out_tx.send(draw(&last, size).into_bytes());
            while let Ok(msg) = rx.recv() {
                match msg {
                    Msg::Frame(r) => last = Some((*r).map_err(|e| e.to_string())),
                    Msg::Resize(s) => size = s,
                    Msg::Quit => break,
                }
                if out_tx.send(draw(&last, size).into_bytes()).is_err() {
                    break;
                }
            }
            *exit_w.lock().unwrap() = Some(0);
            let _ = out_tx.send(b"\x1b[?25h\x1b[?1049l".to_vec());
            // Dropping out_tx ends the pane; dropping `sampler` stops it.
        });

        Self {
            host,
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

impl Transport for MonitorPane {
    fn kind(&self) -> TransportKind {
        TransportKind::Other(format!("monitor:{}", self.host))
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
        let _ = self.tx.send(Msg::Quit);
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

/// Keys typed into the pane: `q`, Esc or Ctrl+C close it.
struct KeyWriter {
    tx: mpsc::Sender<Msg>,
}

impl Write for KeyWriter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        if buf.iter().any(|b| matches!(b, b'q' | b'Q' | 0x1b | 0x03)) {
            let _ = self.tx.send(Msg::Quit);
        }
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

// ------------------------------------------------------------- drawing

/// Bytes as `1.5G`, `320M`, `12K`.
pub fn human_bytes(b: f64) -> String {
    const UNITS: [&str; 5] = ["B", "K", "M", "G", "T"];
    let mut v = b.max(0.0);
    let mut i = 0;
    while v >= 1024.0 && i < UNITS.len() - 1 {
        v /= 1024.0;
        i += 1;
    }
    if i == 0 || v >= 100.0 {
        format!("{v:.0}{}", UNITS[i])
    } else {
        format!("{v:.1}{}", UNITS[i])
    }
}

fn human_uptime(d: Duration) -> String {
    let s = d.as_secs();
    let (days, h, m) = (s / 86_400, s % 86_400 / 3600, s % 3600 / 60);
    if days > 0 {
        format!("{days}天{h}小时")
    } else if h > 0 {
        format!("{h}小时{m}分")
    } else {
        format!("{m}分")
    }
}

/// `[█████░░░░░]` of `width` cells for 0..=100, coloured by level.
pub fn bar(percent: f32, width: usize) -> String {
    let p = percent.clamp(0.0, 100.0);
    let filled = ((p / 100.0) * width as f32).round() as usize;
    let color = if p >= 90.0 {
        31 // red
    } else if p >= 70.0 {
        33 // yellow
    } else {
        32 // green
    };
    format!(
        "\x1b[{color}m{}\x1b[90m{}\x1b[0m",
        "█".repeat(filled),
        "░".repeat(width - filled)
    )
}

fn pct(part: u64, whole: u64) -> f32 {
    if whole == 0 {
        0.0
    } else {
        (part as f64 / whole as f64 * 100.0) as f32
    }
}

/// Display width ignoring ANSI escape sequences.
#[cfg(test)]
fn visible_width(s: &str) -> usize {
    let mut w = 0;
    let mut in_esc = false;
    for c in s.chars() {
        if in_esc {
            if c.is_ascii_alphabetic() {
                in_esc = false;
            }
        } else if c == '\x1b' {
            in_esc = true;
        } else {
            w += c.width().unwrap_or(0);
        }
    }
    w
}

/// Cut a line with colour codes to `width` display cells, keeping the
/// escapes (so colours still reset).
fn clip_ansi(s: &str, width: usize) -> String {
    let mut out = String::new();
    let mut w = 0;
    let mut in_esc = false;
    for c in s.chars() {
        if in_esc {
            out.push(c);
            if c.is_ascii_alphabetic() {
                in_esc = false;
            }
        } else if c == '\x1b' {
            in_esc = true;
            out.push(c);
        } else {
            let cw = c.width().unwrap_or(0);
            if w + cw > width {
                // Skip the rest of the text but keep later escapes.
                continue;
            }
            w += cw;
            out.push(c);
        }
    }
    out
}

/// Cut a plain string to `width` display cells.
fn fit(s: &str, width: usize) -> String {
    let mut out = String::new();
    let mut w = 0;
    for c in s.chars() {
        let cw = c.width().unwrap_or(0);
        if w + cw > width {
            break;
        }
        w += cw;
        out.push(c);
    }
    out
}

/// Break plain text into lines of at most `width` cells (by character, so
/// CJK text wraps too; prefers breaking after a space).
fn wrap(text: &str, width: usize) -> Vec<String> {
    let mut out = Vec::new();
    let mut line = String::new();
    let mut w = 0;
    for c in text.chars() {
        let cw = c.width().unwrap_or(0);
        if w + cw > width {
            match line.rfind(' ') {
                Some(i) if i > 0 => {
                    let rest = line.split_off(i + 1);
                    out.push(line.trim_end().to_string());
                    line = rest;
                }
                _ => out.push(std::mem::take(&mut line)),
            }
            w = line.width();
        }
        line.push(c);
        w += cw;
    }
    if !line.is_empty() {
        out.push(line);
    }
    out
}

/// Pad a plain string to `width` cells (cutting if longer).
fn pad(s: &str, width: usize) -> String {
    let f = fit(s, width);
    let w = f.width();
    format!("{f}{}", " ".repeat(width.saturating_sub(w)))
}

/// The dashboard lines for a snapshot, `cols` wide.
pub fn render(s: &Snapshot, cols: usize) -> Vec<String> {
    let cols = cols.max(20);
    // label (6) + bar + " 100.0%  17.7G / 252G" (~22)
    let bar_w = cols.saturating_sub(30).clamp(5, 40);
    let mut l = Vec::new();

    let head = format!(
        " {}  {} {}  运行 {}  负载 {:.2} {:.2} {:.2}",
        s.hostname,
        s.os,
        s.kernel,
        human_uptime(s.uptime),
        s.load[0],
        s.load[1],
        s.load[2]
    );
    l.push(format!("\x1b[7m{}\x1b[0m", pad(&head, cols)));
    l.push(String::new());

    match s.cpu_percent {
        Some(c) => l.push(format!(
            " CPU   {} {:>5.1}%  {}核",
            bar(c, bar_w),
            c,
            s.cores
        )),
        None => l.push(format!(" CPU   {}  …  {}核", " ".repeat(bar_w), s.cores)),
    }
    if !s.per_core_percent.is_empty() {
        // Compact per-core meters: "0▕██▏ 1▕█ ▏ ..." as many per line as fit.
        let cell = 9;
        let per_line = ((cols - 7) / cell).clamp(1, 8);
        for chunk in s.per_core_percent.chunks(per_line).enumerate() {
            let (row, cores) = chunk;
            let mut line = String::from("       ");
            for (i, p) in cores.iter().enumerate() {
                let n = row * per_line + i;
                line.push_str(&format!("{:>2} {} ", n, bar(*p, cell - 4)));
            }
            l.push(line);
        }
    }
    let mem_p = pct(s.mem_used, s.mem_total);
    l.push(format!(
        " 内存  {} {:>5.1}%  {} / {}",
        bar(mem_p, bar_w),
        mem_p,
        human_bytes(s.mem_used as f64),
        human_bytes(s.mem_total as f64)
    ));
    if s.swap_total > 0 {
        let sw = pct(s.swap_used, s.swap_total);
        l.push(format!(
            " 交换  {} {:>5.1}%  {} / {}",
            bar(sw, bar_w),
            sw,
            human_bytes(s.swap_used as f64),
            human_bytes(s.swap_total as f64)
        ));
    }
    l.push(String::new());

    // Busiest few interfaces and disks; idle extras are noise.
    let mut net: Vec<_> = s
        .net
        .iter()
        .filter(|n| n.rx_total + n.tx_total > 0)
        .collect();
    net.sort_by(|a, b| {
        (b.rx_bytes_per_sec + b.tx_bytes_per_sec)
            .total_cmp(&(a.rx_bytes_per_sec + a.tx_bytes_per_sec))
            .then((b.rx_total + b.tx_total).cmp(&(a.rx_total + a.tx_total)))
    });
    let mut disk_io: Vec<_> = s.disk_io.iter().collect();
    disk_io.sort_by(|a, b| {
        (b.read_bytes_per_sec + b.write_bytes_per_sec)
            .total_cmp(&(a.read_bytes_per_sec + a.write_bytes_per_sec))
    });
    let mut disks: Vec<_> = s.disks.iter().collect();
    disks.sort_by_key(|d| std::cmp::Reverse(d.total));
    for n in net.into_iter().take(3) {
        l.push(format!(
            " 网络  {:<10} ↓ {:>7}/s  ↑ {:>7}/s",
            fit(&n.interface, 10),
            human_bytes(n.rx_bytes_per_sec),
            human_bytes(n.tx_bytes_per_sec)
        ));
    }
    for d in disk_io.into_iter().take(3) {
        l.push(format!(
            " 磁盘  {:<10} 读 {:>7}/s  写 {:>7}/s",
            fit(&d.device, 10),
            human_bytes(d.read_bytes_per_sec),
            human_bytes(d.write_bytes_per_sec)
        ));
    }
    for d in disks.into_iter().take(4) {
        let p = pct(d.used, d.total);
        l.push(format!(
            " 空间  {} {} {:>5.1}%  {} / {}",
            pad(&d.mount, 8),
            bar(p, bar_w.saturating_sub(9).max(5)),
            p,
            human_bytes(d.used as f64),
            human_bytes(d.total as f64)
        ));
    }
    l.push(String::new());

    l.push(format!(
        "\x1b[1m {:>7}  {:>6}  {:>7}  名称（共 {} 个进程）\x1b[0m",
        "PID", "CPU%", "内存", s.process_count
    ));
    for p in &s.top {
        l.push(format!(
            " {:>7}  {:>6.1}  {:>7}  {}",
            p.pid,
            p.cpu_percent,
            human_bytes(p.rss_bytes as f64),
            p.name
        ));
    }
    l
}

/// A full screen: home, each line cleared and clipped, footer on the last
/// row.
fn frame(lines: &[String], size: WindowSize) -> String {
    let rows = size.rows.max(1) as usize;
    let cols = size.cols.max(1) as usize;
    let mut out = String::from("\x1b[H");
    let body = rows.saturating_sub(1);
    for i in 0..body {
        let line = lines.get(i).map(String::as_str).unwrap_or("");
        // Never wrap: a wrapped line would scroll the whole dashboard.
        out.push_str(&clip_ansi(line, cols));
        out.push_str("\x1b[0m\x1b[K\r\n");
    }
    let foot = fit(" q 关闭 · 每 2 秒刷新 · 服务器上不安装任何东西", cols);
    out.push_str(&format!("\x1b[90m{foot}\x1b[0m\x1b[K"));
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::monitor::{DiskUsage, NetRate, ProcessInfo};

    fn snap() -> Snapshot {
        Snapshot {
            hostname: "web-1".into(),
            os: "Linux".into(),
            kernel: "6.8.0".into(),
            uptime: Duration::from_secs(3 * 86_400 + 4 * 3600),
            cores: 2,
            cpu_percent: Some(34.0),
            per_core_percent: vec![50.0, 18.0],
            load: [0.52, 0.4, 0.31],
            mem_total: 8 << 30,
            mem_used: 3 << 30,
            mem_available: 5 << 30,
            swap_total: 0,
            swap_used: 0,
            net: vec![NetRate {
                interface: "eth0".into(),
                rx_bytes_per_sec: 1_258_291.0,
                tx_bytes_per_sec: 51_200.0,
                rx_total: 10_000_000,
                tx_total: 2_000_000,
            }],
            disk_io: vec![],
            disks: vec![DiskUsage {
                filesystem: "/dev/vda1".into(),
                mount: "/".into(),
                total: 100 << 30,
                used: 40 << 30,
                available: 60 << 30,
            }],
            process_count: 301,
            top: vec![ProcessInfo {
                pid: 1234,
                name: "postgres".into(),
                state: 'S',
                cpu_percent: 12.5,
                rss_bytes: 512 << 20,
            }],
        }
    }

    #[test]
    fn units_and_bars() {
        assert_eq!(human_bytes(512.0), "512B");
        assert_eq!(human_bytes(1536.0), "1.5K");
        assert_eq!(human_bytes(3.0 * 1024.0 * 1024.0 * 1024.0), "3.0G");
        assert_eq!(human_bytes(200.0 * 1024.0 * 1024.0), "200M");
        assert_eq!(visible_width(&bar(50.0, 10)), 10);
        assert!(bar(95.0, 10).starts_with("\x1b[31m"));
        assert_eq!(human_uptime(Duration::from_secs(90_000)), "1天1小时");
    }

    #[test]
    fn dashboard_shows_the_essentials_within_width() {
        let lines = render(&snap(), 80);
        let text = lines.join("\n");
        for want in [
            "web-1",
            "3天4小时",
            "34.0%",
            "3.0G / 8.0G",
            "eth0",
            "1.2M/s",
            "postgres",
            "共 301 个进程",
        ] {
            assert!(text.contains(want), "missing {want:?} in\n{text}");
        }
        for l in &lines {
            assert!(
                visible_width(l) <= 80,
                "too wide ({}): {l:?}",
                visible_width(l)
            );
        }
        // First sample: no CPU number yet, still renders.
        let mut s = snap();
        s.cpu_percent = None;
        s.per_core_percent.clear();
        assert!(render(&s, 40).iter().any(|l| l.contains('…')));
    }

    #[test]
    fn narrow_panes_never_wrap() {
        for cols in [30usize, 52, 80, 120] {
            let f = frame(&render(&snap(), cols), WindowSize::cells(cols as u16, 40));
            for line in f.split("\r\n") {
                assert!(visible_width(line) <= cols, "{cols}: {line:?}");
            }
        }
        assert_eq!(clip_ansi("\x1b[31mabcdef\x1b[0m", 3), "\x1b[31mabc\x1b[0m");
    }

    #[test]
    fn long_messages_wrap() {
        let text = "not supported: resource monitor needs Linux /proc (server is Darwin)";
        let lines = wrap(text, 20);
        assert!(lines.len() > 2);
        assert!(lines.iter().all(|l| l.width() <= 20), "{lines:?}");
        assert_eq!(lines.join(" "), text);
        let cjk = wrap("资源监控目前只支持 Linux 服务器（这台是 Darwin）", 12);
        assert!(cjk.iter().all(|l| l.width() <= 12), "{cjk:?}");
    }

    #[test]
    fn frame_fills_the_screen_and_ends_with_the_footer() {
        let f = frame(&["a".into(), "b".into()], WindowSize::cells(30, 5));
        assert!(f.starts_with("\x1b[H"));
        assert_eq!(f.matches("\r\n").count(), 4);
        assert!(f.contains("q 关闭"));
    }
}
