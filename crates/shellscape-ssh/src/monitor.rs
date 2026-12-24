//! Remote resource monitor: CPU, memory, load, network, disks and top
//! processes of an SSH host, with nothing installed on the server.
//!
//! Each sample is one `exec` of a small POSIX `sh` script that prints
//! sections of `/proc` (plus `df`), so it works on any Linux box with a
//! shell. On macOS servers it prints `sysctl`, `vm_stat`, `netstat`, `df`
//! and `ps` instead (CPU there comes from `ps`, so there is no per-core
//! breakdown or disk I/O). Rates (CPU %, bytes/s) come from the difference between two
//! samples. Parsing and the math are pure functions, tested without a
//! server.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use crate::client::{SshClient, SshError};

/// The script run on the server for every sample. Sections are introduced
/// by `@@name` lines. Everything is read-only and finishes in milliseconds.
pub const SAMPLE_SCRIPT: &str = r#"LC_ALL=C; export LC_ALL
echo @@os; uname -s
echo @@host; uname -n
echo @@kernel; uname -r
if [ "$(uname -s)" = Darwin ]; then
echo @@ncpu; sysctl -n hw.ncpu
echo @@memsize; sysctl -n hw.memsize
echo @@vmstat; vm_stat
echo @@swap; sysctl -n vm.swapusage
echo @@loadavg; sysctl -n vm.loadavg
echo @@boottime; sysctl -n kern.boottime
echo @@now; date +%s
echo @@netstat; netstat -ibn
echo @@df; df -P -k 2>/dev/null
echo @@ps; ps -A -o pid=,state=,%cpu=,rss=,comm=
exit 0
fi
[ "$(uname -s)" = Linux ] || exit 0
echo @@stat; cat /proc/stat
echo @@meminfo; cat /proc/meminfo
echo @@loadavg; cat /proc/loadavg
echo @@uptime; cat /proc/uptime
echo @@netdev; cat /proc/net/dev
echo @@diskstats; cat /proc/diskstats 2>/dev/null
echo @@blocks; ls /sys/block 2>/dev/null
echo @@df; df -P -k 2>/dev/null
echo @@pagesize; getconf PAGESIZE 2>/dev/null || echo 4096
echo @@procs; cat /proc/[0-9]*/stat 2>/dev/null
"#;

/// How many processes a snapshot keeps (highest CPU first).
pub const TOP_PROCESSES: usize = 15;

// ---------------------------------------------------------------- raw data

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CpuTimes {
    /// Sum of all accounted jiffies.
    pub total: u64,
    /// idle + iowait.
    pub idle: u64,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct MemInfo {
    pub total: u64,
    pub available: u64,
    pub swap_total: u64,
    pub swap_free: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiskUsage {
    pub filesystem: String,
    pub mount: String,
    pub total: u64,
    pub used: u64,
    pub available: u64,
}

#[derive(Debug, Clone, PartialEq)]
struct RawProc {
    pid: u32,
    name: String,
    state: char,
    /// utime + stime in jiffies.
    cpu: u64,
    rss_pages: u64,
    /// CPU % as reported directly (macOS `ps`), instead of jiffies.
    cpu_pct: Option<f32>,
}

/// One parsed sample, before rates are computed.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RawSample {
    pub os: String,
    pub hostname: String,
    pub kernel: String,
    /// Index 0 is the aggregate `cpu` line, then `cpu0`, `cpu1`, ...
    cpu: Vec<CpuTimes>,
    mem: MemInfo,
    load: [f64; 3],
    uptime: Duration,
    /// iface -> (rx bytes, tx bytes)
    net: Vec<(String, u64, u64)>,
    /// whole disks -> (sectors read, sectors written)
    disk_io: Vec<(String, u64, u64)>,
    disks: Vec<DiskUsage>,
    page_size: u64,
    procs: Vec<RawProc>,
    /// macOS: core count and whole-machine CPU % (from `ps`), since there
    /// are no cumulative CPU counters to diff.
    cores: usize,
    cpu_now: Option<f32>,
}

fn sections(text: &str) -> HashMap<&str, Vec<&str>> {
    let mut out: HashMap<&str, Vec<&str>> = HashMap::new();
    let mut cur = "";
    for line in text.lines() {
        if let Some(name) = line.strip_prefix("@@") {
            cur = name.trim();
            out.entry(cur).or_default();
        } else if !cur.is_empty() {
            out.entry(cur).or_default().push(line);
        }
    }
    out
}

fn nums(s: &str) -> Vec<u64> {
    s.split_whitespace()
        .filter_map(|t| t.parse().ok())
        .collect()
}

fn parse_cpu(lines: &[&str]) -> Vec<CpuTimes> {
    lines
        .iter()
        .filter(|l| l.starts_with("cpu"))
        .map(|l| {
            let v = nums(l.split_once(' ').map_or("", |x| x.1));
            // user nice system idle iowait irq softirq steal (guest is
            // already counted in user).
            let total = v.iter().take(8).sum();
            let idle = v.get(3).copied().unwrap_or(0) + v.get(4).copied().unwrap_or(0);
            CpuTimes { total, idle }
        })
        .collect()
}

fn parse_meminfo(lines: &[&str]) -> MemInfo {
    let mut kv: HashMap<&str, u64> = HashMap::new();
    for l in lines {
        if let Some((k, v)) = l.split_once(':')
            && let Some(n) = nums(v).first()
        {
            kv.insert(k.trim(), n * 1024); // values are kB
        }
    }
    let get = |k: &str| kv.get(k).copied().unwrap_or(0);
    let available = kv
        .get("MemAvailable")
        .copied()
        .unwrap_or_else(|| get("MemFree") + get("Buffers") + get("Cached"));
    MemInfo {
        total: get("MemTotal"),
        available,
        swap_total: get("SwapTotal"),
        swap_free: get("SwapFree"),
    }
}

fn parse_netdev(lines: &[&str]) -> Vec<(String, u64, u64)> {
    lines
        .iter()
        .filter_map(|l| {
            let (name, rest) = l.split_once(':')?;
            let v = nums(rest);
            Some((name.trim().to_string(), *v.first()?, *v.get(8)?))
        })
        .collect()
}

fn parse_diskstats(lines: &[&str], whole_disks: &[&str]) -> Vec<(String, u64, u64)> {
    lines
        .iter()
        .filter_map(|l| {
            let f: Vec<&str> = l.split_whitespace().collect();
            let name = *f.get(2)?;
            let wanted = if whole_disks.is_empty() {
                !name.starts_with("loop") && !name.starts_with("ram")
            } else {
                whole_disks.contains(&name) && !name.starts_with("loop") && !name.starts_with("ram")
            };
            if !wanted {
                return None;
            }
            Some((
                name.to_string(),
                f.get(5)?.parse().ok()?,
                f.get(9)?.parse().ok()?,
            ))
        })
        .collect()
}

fn parse_df(lines: &[&str]) -> Vec<DiskUsage> {
    lines
        .iter()
        .skip_while(|l| l.starts_with("Filesystem"))
        .filter_map(|l| {
            let f: Vec<&str> = l.split_whitespace().collect();
            if f.len() < 6 {
                return None;
            }
            let mount = f[5..].join(" ");
            // Real filesystems only (skip tmpfs, overlay noise, etc.), but
            // always keep `/`.
            if !f[0].starts_with('/') && mount != "/" {
                return None;
            }
            Some(DiskUsage {
                filesystem: f[0].to_string(),
                mount,
                total: f[1].parse::<u64>().ok()? * 1024,
                used: f[2].parse::<u64>().ok()? * 1024,
                available: f[3].parse::<u64>().ok()? * 1024,
            })
        })
        .collect()
}

fn parse_proc_stat(line: &str) -> Option<RawProc> {
    let open = line.find('(')?;
    let close = line.rfind(')')?;
    let pid = line[..open].trim().parse().ok()?;
    let name = line[open + 1..close].to_string();
    let rest: Vec<&str> = line[close + 1..].split_whitespace().collect();
    // rest[0] is field 3 (state); field n is rest[n - 3].
    let field = |n: usize| rest.get(n - 3).and_then(|s| s.parse::<u64>().ok());
    Some(RawProc {
        pid,
        name,
        state: rest.first()?.chars().next()?,
        cpu: field(14)? + field(15)?,
        rss_pages: field(24).unwrap_or(0),
        cpu_pct: None,
    })
}

/// `{ 1.88 2.02 2.11 }` (macOS `vm.loadavg`).
fn parse_braced_load(s: &str) -> [f64; 3] {
    let v: Vec<f64> = s
        .trim_matches(|c: char| c == '{' || c == '}' || c.is_whitespace())
        .split_whitespace()
        .filter_map(|t| t.parse().ok())
        .collect();
    [
        v.first().copied().unwrap_or(0.0),
        v.get(1).copied().unwrap_or(0.0),
        v.get(2).copied().unwrap_or(0.0),
    ]
}

/// `vm_stat`: page size from the header, then `Pages free: 123.` lines.
fn parse_vm_stat(lines: &[&str]) -> (u64, HashMap<String, u64>) {
    let mut page = 4096;
    let mut kv = HashMap::new();
    for l in lines {
        if let Some(i) = l.find("page size of ") {
            page = nums(&l[i + 13..]).first().copied().unwrap_or(4096);
        } else if let Some((k, v)) = l.split_once(':')
            && let Some(n) = nums(&v.replace('.', " ")).first()
        {
            kv.insert(k.trim().trim_matches('"').to_string(), *n);
        }
    }
    (page, kv)
}

/// `total = 2048.00M  used = 1048.25M  free = 999.75M  (encrypted)`.
fn parse_swapusage(s: &str) -> (u64, u64) {
    let mut total = 0.0;
    let mut free = 0.0;
    let toks: Vec<&str> = s.split_whitespace().collect();
    for w in toks.windows(3) {
        if w[1] != "=" {
            continue;
        }
        let v = w[2];
        let (num, unit) = v.split_at(v.find(|c: char| c.is_ascii_alphabetic()).unwrap_or(v.len()));
        let n: f64 = num.parse().unwrap_or(0.0);
        let mult = match unit {
            "K" => 1024.0,
            "M" => 1024.0 * 1024.0,
            "G" => 1024.0 * 1024.0 * 1024.0,
            _ => 1.0,
        };
        match w[0] {
            "total" => total = n * mult,
            "free" => free = n * mult,
            _ => {}
        }
    }
    (total as u64, free as u64)
}

/// `netstat -ibn`: the `<Link#n>` row of each interface carries its byte
/// counters (the address column may be empty, so count from the end:
/// … Ibytes Opkts Oerrs Obytes Coll).
fn parse_netstat_ibn(lines: &[&str]) -> Vec<(String, u64, u64)> {
    let mut out: Vec<(String, u64, u64)> = Vec::new();
    for l in lines {
        let f: Vec<&str> = l.split_whitespace().collect();
        if f.len() < 10 || !f.get(2).is_some_and(|n| n.starts_with("<Link#")) {
            continue;
        }
        let n = f.len();
        let (Ok(rx), Ok(tx)) = (f[n - 5].parse(), f[n - 2].parse()) else {
            continue;
        };
        let name = f[0].trim_end_matches('*').to_string();
        if !out.iter().any(|(x, ..)| *x == name) {
            out.push((name, rx, tx));
        }
    }
    out
}

/// `ps -A -o pid=,state=,%cpu=,rss=,comm=` (rss in KiB; comm may be a
/// path with spaces).
fn parse_ps(lines: &[&str]) -> Vec<RawProc> {
    lines
        .iter()
        .filter_map(|l| {
            let mut it = l.split_whitespace();
            let pid = it.next()?.parse().ok()?;
            let state = it.next()?.chars().next()?;
            let cpu: f32 = it.next()?.replace(',', ".").parse().ok()?;
            let rss_kb = it.next()?.parse().ok()?;
            let comm = it.collect::<Vec<_>>().join(" ");
            let name = comm.rsplit('/').next().unwrap_or(&comm).to_string();
            Some(RawProc {
                pid,
                name,
                state,
                cpu: 0,
                rss_pages: rss_kb,
                cpu_pct: Some(cpu),
            })
        })
        .collect()
}

fn parse_darwin(s: &HashMap<&str, Vec<&str>>, base: RawSample) -> RawSample {
    let one = |k: &str| {
        s.get(k)
            .and_then(|v| v.first())
            .map(|l| l.trim().to_string())
            .unwrap_or_default()
    };
    let lines = |k: &str| s.get(k).cloned().unwrap_or_default();
    let cores: usize = one("ncpu").parse().unwrap_or(1).max(1);
    let total: u64 = one("memsize").parse().unwrap_or(0);
    let (page, vm) = parse_vm_stat(&lines("vmstat"));
    let pages = |k: &str| vm.get(k).copied().unwrap_or(0) * page;
    // What Activity Monitor would call free + cached, roughly.
    let available = (pages("Pages free")
        + pages("Pages inactive")
        + pages("Pages speculative")
        + pages("Pages purgeable"))
    .min(total);
    let (swap_total, swap_free) = parse_swapusage(&one("swap"));
    let boot = one("boottime")
        .split("sec = ")
        .nth(1)
        .and_then(|r| nums(&r.replace(',', " ")).first().copied())
        .unwrap_or(0);
    let now: u64 = one("now").parse().unwrap_or(0);
    let procs = parse_ps(&lines("ps"));
    let busy: f32 = procs.iter().filter_map(|p| p.cpu_pct).sum();
    RawSample {
        mem: MemInfo {
            total,
            available,
            swap_total,
            swap_free,
        },
        load: parse_braced_load(&one("loadavg")),
        uptime: Duration::from_secs(now.saturating_sub(boot)),
        net: parse_netstat_ibn(&lines("netstat")),
        disks: parse_df(&lines("df"))
            .into_iter()
            .filter(|d| {
                // The sealed system volume's helpers are noise; keep the
                // root and the user data volume.
                !d.mount.starts_with("/System/Volumes/") || d.mount == "/System/Volumes/Data"
            })
            .collect(),
        page_size: 1024,
        procs,
        cores,
        cpu_now: Some((busy / cores as f32).clamp(0.0, 100.0)),
        ..base
    }
}

/// Parse the output of [`SAMPLE_SCRIPT`].
pub fn parse_sample(text: &str) -> RawSample {
    let s = sections(text);
    if s.get("os")
        .and_then(|v| v.first())
        .is_some_and(|o| o.trim() == "Darwin")
    {
        let base = RawSample {
            os: "Darwin".into(),
            hostname: s
                .get("host")
                .and_then(|v| v.first())
                .map(|l| l.trim().to_string())
                .unwrap_or_default(),
            kernel: s
                .get("kernel")
                .and_then(|v| v.first())
                .map(|l| l.trim().to_string())
                .unwrap_or_default(),
            ..RawSample::default()
        };
        return parse_darwin(&s, base);
    }
    let one = |k: &str| {
        s.get(k)
            .and_then(|v| v.first())
            .map(|l| l.trim().to_string())
            .unwrap_or_default()
    };
    let lines = |k: &str| s.get(k).cloned().unwrap_or_default();
    let load: Vec<f64> = one("loadavg")
        .split_whitespace()
        .take(3)
        .filter_map(|t| t.parse().ok())
        .collect();
    let uptime = one("uptime")
        .split_whitespace()
        .next()
        .and_then(|t| t.parse::<f64>().ok())
        .unwrap_or(0.0);
    let blocks = lines("blocks");
    RawSample {
        os: one("os"),
        hostname: one("host"),
        kernel: one("kernel"),
        cpu: parse_cpu(&lines("stat")),
        mem: parse_meminfo(&lines("meminfo")),
        load: [
            load.first().copied().unwrap_or(0.0),
            load.get(1).copied().unwrap_or(0.0),
            load.get(2).copied().unwrap_or(0.0),
        ],
        uptime: Duration::from_secs_f64(uptime.max(0.0)),
        net: parse_netdev(&lines("netdev")),
        disk_io: parse_diskstats(&lines("diskstats"), &blocks),
        disks: parse_df(&lines("df")),
        page_size: one("pagesize").parse().unwrap_or(4096),
        procs: lines("procs")
            .iter()
            .filter_map(|l| parse_proc_stat(l))
            .collect(),
        cores: 0,
        cpu_now: None,
    }
}

// --------------------------------------------------------------- snapshot

#[derive(Debug, Clone, PartialEq)]
pub struct NetRate {
    pub interface: String,
    pub rx_bytes_per_sec: f64,
    pub tx_bytes_per_sec: f64,
    pub rx_total: u64,
    pub tx_total: u64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct DiskIoRate {
    pub device: String,
    pub read_bytes_per_sec: f64,
    pub write_bytes_per_sec: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ProcessInfo {
    pub pid: u32,
    pub name: String,
    pub state: char,
    /// Like `top`: 100 = one full core. 0 on the first sample.
    pub cpu_percent: f32,
    pub rss_bytes: u64,
}

/// What a monitor panel shows. Rates are `None`/0 on the first sample
/// because they need two samples.
#[derive(Debug, Clone, PartialEq)]
pub struct Snapshot {
    pub hostname: String,
    pub os: String,
    pub kernel: String,
    pub uptime: Duration,
    pub cores: usize,
    /// Whole machine, 0..=100. `None` on the first sample.
    pub cpu_percent: Option<f32>,
    /// Per core, 0..=100. Empty on the first sample.
    pub per_core_percent: Vec<f32>,
    pub load: [f64; 3],
    pub mem_total: u64,
    pub mem_used: u64,
    pub mem_available: u64,
    pub swap_total: u64,
    pub swap_used: u64,
    /// Without the loopback interface.
    pub net: Vec<NetRate>,
    pub disk_io: Vec<DiskIoRate>,
    pub disks: Vec<DiskUsage>,
    pub process_count: usize,
    /// Highest CPU first (by memory on the first sample), at most
    /// [`TOP_PROCESSES`].
    pub top: Vec<ProcessInfo>,
}

fn busy_percent(prev: CpuTimes, cur: CpuTimes) -> f32 {
    let dt = cur.total.saturating_sub(prev.total);
    if dt == 0 {
        return 0.0;
    }
    let di = cur.idle.saturating_sub(prev.idle).min(dt);
    ((dt - di) as f64 / dt as f64 * 100.0) as f32
}

/// Turn a sample (and the previous one, `elapsed` earlier) into a snapshot.
pub fn compute(prev: Option<&RawSample>, cur: &RawSample, elapsed: Duration) -> Snapshot {
    let secs = elapsed.as_secs_f64().max(1e-3);
    let cores = if cur.cores > 0 {
        cur.cores
    } else {
        cur.cpu.len().saturating_sub(1).max(1)
    };

    let (cpu_percent, per_core_percent) = match prev {
        _ if cur.cpu_now.is_some() => (cur.cpu_now, Vec::new()),
        Some(p) if p.cpu.len() == cur.cpu.len() && !cur.cpu.is_empty() => (
            Some(busy_percent(p.cpu[0], cur.cpu[0])),
            p.cpu[1..]
                .iter()
                .zip(&cur.cpu[1..])
                .map(|(a, b)| busy_percent(*a, *b))
                .collect(),
        ),
        _ => (None, Vec::new()),
    };

    let rate = |a: u64, b: u64| b.saturating_sub(a) as f64 / secs;
    let net = cur
        .net
        .iter()
        .filter(|(n, ..)| n != "lo" && n != "lo0")
        .map(|(name, rx, tx)| {
            let old = prev.and_then(|p| p.net.iter().find(|(n, ..)| n == name));
            NetRate {
                interface: name.clone(),
                rx_bytes_per_sec: old.map_or(0.0, |o| rate(o.1, *rx)),
                tx_bytes_per_sec: old.map_or(0.0, |o| rate(o.2, *tx)),
                rx_total: *rx,
                tx_total: *tx,
            }
        })
        .collect();
    let disk_io = cur
        .disk_io
        .iter()
        .map(|(name, r, w)| {
            let old = prev.and_then(|p| p.disk_io.iter().find(|(n, ..)| n == name));
            DiskIoRate {
                device: name.clone(),
                // /proc/diskstats sectors are always 512 bytes.
                read_bytes_per_sec: old.map_or(0.0, |o| rate(o.1, *r) * 512.0),
                write_bytes_per_sec: old.map_or(0.0, |o| rate(o.2, *w) * 512.0),
            }
        })
        .collect();

    // Per-process CPU: share of all jiffies that passed, scaled so one busy
    // core is 100%.
    let total_dt = match (prev.and_then(|p| p.cpu.first()), cur.cpu.first()) {
        (Some(a), Some(b)) => b.total.saturating_sub(a.total),
        _ => 0,
    };
    let old_cpu: HashMap<(u32, &str), u64> = prev
        .map(|p| {
            p.procs
                .iter()
                .map(|q| ((q.pid, q.name.as_str()), q.cpu))
                .collect()
        })
        .unwrap_or_default();
    let mut top: Vec<ProcessInfo> = cur
        .procs
        .iter()
        .map(|q| {
            let cpu_percent = match old_cpu.get(&(q.pid, q.name.as_str())) {
                _ if q.cpu_pct.is_some() => q.cpu_pct.unwrap_or(0.0),
                Some(&before) if total_dt > 0 => {
                    (q.cpu.saturating_sub(before) as f64 / total_dt as f64 * 100.0 * cores as f64)
                        as f32
                }
                _ => 0.0,
            };
            ProcessInfo {
                pid: q.pid,
                name: q.name.clone(),
                state: q.state,
                cpu_percent,
                rss_bytes: q.rss_pages * cur.page_size,
            }
        })
        .collect();
    top.sort_by(|a, b| {
        b.cpu_percent
            .total_cmp(&a.cpu_percent)
            .then(b.rss_bytes.cmp(&a.rss_bytes))
            .then(a.pid.cmp(&b.pid))
    });
    top.truncate(TOP_PROCESSES);

    let m = cur.mem;
    Snapshot {
        hostname: cur.hostname.clone(),
        os: cur.os.clone(),
        kernel: cur.kernel.clone(),
        uptime: cur.uptime,
        cores,
        cpu_percent,
        per_core_percent,
        load: cur.load,
        mem_total: m.total,
        mem_used: m.total.saturating_sub(m.available),
        mem_available: m.available,
        swap_total: m.swap_total,
        swap_used: m.swap_total.saturating_sub(m.swap_free),
        net,
        disk_io,
        disks: cur.disks.clone(),
        process_count: cur.procs.len(),
        top,
    }
}

// ----------------------------------------------------------------- sampler

/// Samples one host. Call [`sample`](Self::sample) periodically, or use
/// [`spawn`](Self::spawn) for a background thread.
pub struct Monitor {
    client: SshClient,
    prev: Option<(RawSample, Instant)>,
}

impl Monitor {
    pub fn new(client: SshClient) -> Self {
        Self { client, prev: None }
    }

    /// Take a sample and compute a snapshot. Fails with
    /// [`SshError::Unsupported`] on servers that are neither Linux nor macOS.
    pub fn sample(&mut self) -> Result<Snapshot, SshError> {
        let out = self.client.exec(SAMPLE_SCRIPT)?;
        let now = Instant::now();
        // Process and disk names end up in the pane: no escape sequences.
        let text: String = out
            .stdout_str()
            .chars()
            .filter(|c| !c.is_control() || matches!(c, '\n' | '\t'))
            .collect();
        let raw = parse_sample(&text);
        if raw.os != "Linux" && raw.os != "Darwin" {
            return Err(SshError::Unsupported(format!(
                "资源监控目前只支持 Linux 和 macOS 服务器（这台是 {}）",
                if raw.os.is_empty() {
                    "未知系统"
                } else {
                    &raw.os
                }
            )));
        }
        let snap = match &self.prev {
            Some((p, at)) => compute(Some(p), &raw, now - *at),
            None => compute(None, &raw, Duration::ZERO),
        };
        self.prev = Some((raw, now));
        Ok(snap)
    }

    /// Sample every `interval` on a background thread. Results arrive on the
    /// returned handle; the thread stops when the handle is dropped or after
    /// an error (which is delivered first).
    pub fn spawn(client: SshClient, interval: Duration) -> MonitorHandle {
        let (tx, rx) = mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_t = stop.clone();
        std::thread::Builder::new()
            .name("shellscape-monitor".into())
            .spawn(move || {
                let mut m = Monitor::new(client);
                while !stop_t.load(Ordering::Relaxed) {
                    let r = m.sample();
                    let failed = r.is_err();
                    if tx.send(r).is_err() || failed {
                        return;
                    }
                    // Sleep in small steps so dropping the handle is quick.
                    let until = Instant::now() + interval;
                    while Instant::now() < until && !stop_t.load(Ordering::Relaxed) {
                        std::thread::sleep(Duration::from_millis(50).min(interval));
                    }
                }
            })
            .expect("spawn monitor thread");
        MonitorHandle { rx, stop }
    }
}

/// Receives snapshots from [`Monitor::spawn`]; stops the sampler on drop.
pub struct MonitorHandle {
    pub rx: mpsc::Receiver<Result<Snapshot, SshError>>,
    stop: Arc<AtomicBool>,
}

impl Drop for MonitorHandle {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DARWIN: &str = "@@os\nDarwin\n@@host\nmini.local\n@@kernel\n24.1.0\n@@ncpu\n8\n@@memsize\n17179869184\n@@vmstat\nMach Virtual Memory Statistics: (page size of 16384 bytes)\nPages free:                               20000.\nPages active:                            300000.\nPages inactive:                          280000.\nPages speculative:                         5000.\nPages wired down:                        150000.\nPages purgeable:                          10000.\n\"Translation faults\":                  123456.\n@@swap\ntotal = 2048.00M  used = 1024.00M  free = 1024.00M  (encrypted)\n@@loadavg\n{ 1.88 2.02 2.11 }\n@@boottime\n{ sec = 1765700000, usec = 452000 } Sun Dec 14 08:13:20 2025\n@@now\n1765786400\n@@netstat\nName       Mtu   Network       Address            Ipkts Ierrs     Ibytes    Opkts Oerrs     Obytes  Coll\nlo0        16384 <Link#1>                         5000     0    900000     5000     0    900000     0\nlo0        16384 127           127.0.0.1          5000     -    900000     5000     -    900000     -\nen0        1500  <Link#11>   aa:bb:cc:dd:ee:ff  200000     0  250000000   150000     0   20000000     0\nen0        1500  192.168.1     192.168.1.20     200000     -  250000000   150000     -   20000000     -\n@@df\nFilesystem     1024-blocks      Used Available Capacity  Mounted on\n/dev/disk3s1s1   482797652  10508260 200000000     5%    /\ndevfs                  205       205         0   100%    /dev\n/dev/disk3s6     482797652   2097172 200000000     2%    /System/Volumes/VM\n/dev/disk3s5     482797652 260000000 200000000    57%    /System/Volumes/Data\n/dev/disk5s1      1000000    500000    500000    50%    /Volumes/My Disk\n@@ps\n    1 Ss    0.5  12000 /sbin/launchd\n  400 S    150.0 800000 /Applications/Google Chrome.app/Contents/MacOS/Google Chrome\n  401 R     50.0  20000 cargo\n";

    #[test]
    fn parses_macos_servers() {
        let raw = parse_sample(DARWIN);
        assert_eq!(raw.os, "Darwin");
        let s = compute(None, &raw, Duration::ZERO);
        assert_eq!(s.hostname, "mini.local");
        assert_eq!(s.cores, 8);
        // (150 + 50 + 0.5) / 8 cores.
        assert!(
            (s.cpu_percent.unwrap() - 25.06).abs() < 0.1,
            "{:?}",
            s.cpu_percent
        );
        assert!(s.per_core_percent.is_empty());
        assert_eq!(s.mem_total, 16 << 30);
        assert_eq!(s.mem_available, (20000 + 280000 + 5000 + 10000) * 16384);
        assert_eq!(s.swap_total, 2048 << 20);
        assert_eq!(s.swap_used, 1024 << 20);
        assert_eq!(s.load, [1.88, 2.02, 2.11]);
        assert_eq!(s.uptime, Duration::from_secs(86400));
        assert_eq!(s.net.len(), 1, "{:?}", s.net);
        assert_eq!(s.net[0].interface, "en0");
        assert_eq!(s.net[0].rx_total, 250_000_000);
        assert_eq!(s.net[0].tx_total, 20_000_000);
        let mounts: Vec<&str> = s.disks.iter().map(|d| d.mount.as_str()).collect();
        assert_eq!(mounts, ["/", "/System/Volumes/Data", "/Volumes/My Disk"]);
        assert_eq!(s.process_count, 3);
        assert_eq!(s.top[0].name, "Google Chrome");
        assert_eq!(s.top[0].rss_bytes, 800000 * 1024);
        assert!((s.top[0].cpu_percent - 150.0).abs() < 0.01);

        // Rates on the next sample.
        let mut later = DARWIN.replace(" 250000000 ", " 260000000 ");
        later = later.replace("1765786400", "1765786402");
        let s2 = compute(Some(&raw), &parse_sample(&later), Duration::from_secs(2));
        assert!((s2.net[0].rx_bytes_per_sec - 5_000_000.0).abs() < 1.0);
    }

    #[allow(clippy::too_many_arguments)]
    fn fixture(
        cpu: &str,
        cpu0: &str,
        cpu1: &str,
        rx: u64,
        tx: u64,
        rd: u64,
        wr: u64,
        p1: u64,
    ) -> String {
        format!(
            "@@os\nLinux\n@@host\nweb-1\n@@kernel\n6.8.0-45-generic\n\
@@stat\n{cpu}\n{cpu0}\n{cpu1}\nintr 1 2 3\nctxt 99\nprocs_running 2\n\
@@meminfo\nMemTotal:        8000000 kB\nMemFree:          500000 kB\nMemAvailable:    6000000 kB\nBuffers: 1 kB\nSwapTotal:       2000000 kB\nSwapFree:        1500000 kB\n\
@@loadavg\n0.52 0.40 0.31 2/301 12345\n\
@@uptime\n12345.67 23456.00\n\
@@netdev\nInter-|   Receive                                                |  Transmit\n face |bytes    packets errs drop fifo frame compressed multicast|bytes    packets errs drop fifo colls carrier compressed\n    lo:  999 9 0 0 0 0 0 0  999 9 0 0 0 0 0 0\n  eth0: {rx} 100 0 0 0 0 0 0 {tx} 50 0 0 0 0 0 0\n\
@@diskstats\n   7       0 loop0 1 0 8 0 0 0 0 0 0 0 0\n 259       0 nvme0n1 100 0 {rd} 50 200 0 {wr} 70 0 0 0\n 259       1 nvme0n1p1 90 0 1000 40 150 0 2000 60 0 0 0\n\
@@blocks\nloop0\nnvme0n1\n\
@@df\nFilesystem     1024-blocks     Used Available Capacity Mounted on\n/dev/nvme0n1p1    100000000 40000000  60000000      40% /\ntmpfs               800000        0    800000       0% /run\n/dev/sdb1          5000000  1000000   4000000      20% /mnt/my data\n\
@@pagesize\n4096\n\
@@procs\n1 (systemd) S 0 1 1 0 -1 4194560 1 2 3 4 {p1} 20 0 0 20 0 1 0 5 100000 3000 18446744073709551615\n\
42 (my (odd) name) R 1 42 42 0 -1 0 0 0 0 0 500 100 0 0 20 0 1 0 6 200000 5000 18446744073709551615\n"
        )
    }

    fn first() -> String {
        fixture(
            "cpu  1000 0 500 8000 500 0 0 0 0 0",
            "cpu0 500 0 250 4000 250 0 0 0 0 0",
            "cpu1 500 0 250 4000 250 0 0 0 0 0",
            1_000_000,
            500_000,
            1000,
            2000,
            100,
        )
    }

    fn second() -> String {
        // +200 jiffies total: cpu0 fully busy (+100 user), cpu1 idle (+100 idle).
        fixture(
            "cpu  1100 0 500 8100 500 0 0 0 0 0",
            "cpu0 600 0 250 4000 250 0 0 0 0 0",
            "cpu1 500 0 250 4100 250 0 0 0 0 0",
            3_000_000,
            600_000,
            3000,
            2000,
            150,
        )
    }

    #[test]
    fn parses_a_sample() {
        let r = parse_sample(&first());
        assert_eq!((r.os.as_str(), r.hostname.as_str()), ("Linux", "web-1"));
        assert_eq!(r.cpu.len(), 3);
        assert_eq!(
            r.cpu[0],
            CpuTimes {
                total: 10_000,
                idle: 8500
            }
        );
        assert_eq!(r.mem.total, 8_000_000 * 1024);
        assert_eq!(r.mem.available, 6_000_000 * 1024);
        assert_eq!(r.load, [0.52, 0.40, 0.31]);
        assert_eq!(r.uptime.as_secs(), 12345);
        assert_eq!(
            r.net,
            vec![("lo".into(), 999, 999), ("eth0".into(), 1_000_000, 500_000)]
        );
        // Only whole disks, no loop devices or partitions.
        assert_eq!(r.disk_io, vec![("nvme0n1".into(), 1000, 2000)]);
        assert_eq!(r.disks.len(), 2);
        assert_eq!(r.disks[1].mount, "/mnt/my data");
        assert_eq!(r.disks[0].used, 40_000_000 * 1024);
        assert_eq!(r.procs.len(), 2);
        assert_eq!(r.procs[1].name, "my (odd) name");
        assert_eq!(r.procs[1].state, 'R');
        assert_eq!(r.procs[1].cpu, 600);
        assert_eq!(r.procs[1].rss_pages, 5000);
    }

    #[test]
    fn first_snapshot_has_no_rates() {
        let s = compute(None, &parse_sample(&first()), Duration::ZERO);
        assert_eq!(s.cpu_percent, None);
        assert!(s.per_core_percent.is_empty());
        assert_eq!(s.cores, 2);
        assert_eq!(s.mem_used, 2_000_000 * 1024);
        assert_eq!(s.swap_used, 500_000 * 1024);
        assert_eq!(s.net.len(), 1, "loopback is hidden");
        assert_eq!(s.net[0].rx_bytes_per_sec, 0.0);
        // Sorted by memory when there's no CPU data yet.
        assert_eq!(s.top[0].pid, 42);
        assert_eq!(s.top[0].rss_bytes, 5000 * 4096);
        assert_eq!(s.process_count, 2);
    }

    #[test]
    fn rates_from_two_samples() {
        let a = parse_sample(&first());
        let b = parse_sample(&second());
        let s = compute(Some(&a), &b, Duration::from_secs(2));
        assert_eq!(s.cpu_percent, Some(50.0));
        assert_eq!(s.per_core_percent, vec![100.0, 0.0]);
        assert_eq!(s.net[0].rx_bytes_per_sec, 1_000_000.0);
        assert_eq!(s.net[0].tx_bytes_per_sec, 50_000.0);
        assert_eq!(s.disk_io[0].read_bytes_per_sec, 1000.0 * 512.0);
        assert_eq!(s.disk_io[0].write_bytes_per_sec, 0.0);
        // systemd used 50 of the 200 jiffies on a 2-core box: 50% of one core.
        assert_eq!(s.top[0].pid, 1);
        assert_eq!(s.top[0].cpu_percent, 50.0);
        assert_eq!(s.top[1].cpu_percent, 0.0);
    }

    #[test]
    fn non_linux_output_is_recognised() {
        let r = parse_sample("@@os\nDarwin\n@@host\nmac\n@@kernel\n24.0.0\n");
        assert_eq!(r.os, "Darwin");
        assert!(r.cpu.is_empty());
    }
}
