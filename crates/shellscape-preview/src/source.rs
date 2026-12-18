//! Where file bytes come from (this machine, or a server over SFTP), and
//! how much of a file is read for a preview.

use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use crate::kind::{self, Kind};

/// Pictures bigger than this are not shown.
pub const IMAGE_MAX: u64 = 32 << 20;
/// Text read from the start of a file.
pub const HEAD_MAX: usize = 4 << 20;
/// Logs read from the end.
pub const TAIL_MAX: usize = 2 << 20;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Meta {
    pub size: u64,
    pub modified: Option<SystemTime>,
    pub is_dir: bool,
}

/// Reads files for a preview. Methods block; they run on the pane's
/// worker thread. Errors are messages for the user.
pub trait Source: Send + 'static {
    /// Prefix shown before paths in the title (`web1:`), empty for local.
    fn label(&self) -> String;
    /// Absolute form of a path the user gave (relative to the shell's
    /// directory, `~` expanded).
    fn resolve(&self, path: &str) -> Result<String, String>;
    fn meta(&self, path: &str) -> Result<Meta, String>;
    /// Up to `max` bytes from `offset`.
    fn read(&self, path: &str, offset: u64, max: usize) -> Result<Vec<u8>, String>;
}

/// Files on this machine.
#[derive(Debug, Clone, Default)]
pub struct LocalSource {
    /// Base for relative paths.
    pub cwd: Option<PathBuf>,
}

impl Source for LocalSource {
    fn label(&self) -> String {
        String::new()
    }

    fn resolve(&self, path: &str) -> Result<String, String> {
        let home = std::env::home_dir();
        let p = if path == "~" {
            home.ok_or("找不到主目录")?
        } else if let Some(rest) = path.strip_prefix("~/") {
            home.ok_or("找不到主目录")?.join(rest)
        } else if Path::new(path).is_absolute() {
            PathBuf::from(path)
        } else {
            self.cwd
                .clone()
                .or_else(|| std::env::current_dir().ok())
                .unwrap_or_default()
                .join(path)
        };
        let p = p.canonicalize().unwrap_or(p);
        Ok(p.display().to_string())
    }

    fn meta(&self, path: &str) -> Result<Meta, String> {
        let m = std::fs::metadata(path).map_err(|e| io_message(&e))?;
        Ok(Meta {
            size: m.len(),
            modified: m.modified().ok(),
            is_dir: m.is_dir(),
        })
    }

    fn read(&self, path: &str, offset: u64, max: usize) -> Result<Vec<u8>, String> {
        let mut f = std::fs::File::open(path).map_err(|e| io_message(&e))?;
        f.seek(SeekFrom::Start(offset))
            .map_err(|e| io_message(&e))?;
        let mut buf = Vec::new();
        f.take(max as u64)
            .read_to_end(&mut buf)
            .map_err(|e| io_message(&e))?;
        Ok(buf)
    }
}

/// An I/O error in plain words.
pub fn io_message(e: &std::io::Error) -> String {
    match e.kind() {
        std::io::ErrorKind::NotFound => "文件不存在".into(),
        std::io::ErrorKind::PermissionDenied => "没有权限读取".into(),
        _ => e.to_string(),
    }
}

/// Which part of the file was read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cut {
    Whole,
    /// Only the first bytes.
    Head,
    /// Only the last bytes (logs).
    Tail,
}

/// A file read for previewing.
#[derive(Debug, Clone)]
pub struct Loaded {
    pub path: String,
    pub meta: Meta,
    pub kind: Kind,
    pub bytes: Vec<u8>,
    pub cut: Cut,
}

/// Read `path` (already resolved): pictures whole, logs from the end,
/// everything else from the start.
pub fn load(src: &dyn Source, path: &str) -> Result<Loaded, String> {
    let meta = src.meta(path)?;
    if meta.is_dir {
        return Err("这是一个文件夹，不能预览".into());
    }
    let by_name = kind::by_name(path);
    let read_tail = |src: &dyn Source| -> Result<(Vec<u8>, Cut), String> {
        if meta.size as usize <= TAIL_MAX {
            return Ok((src.read(path, 0, TAIL_MAX)?, Cut::Whole));
        }
        let mut b = src.read(path, meta.size - TAIL_MAX as u64, TAIL_MAX)?;
        // Drop the partial first line.
        if let Some(nl) = b.iter().position(|&c| c == b'\n') {
            b.drain(..=nl);
        }
        Ok((b, Cut::Tail))
    };
    let (bytes, cut, kind) = match by_name {
        Some(Kind::Image) => {
            if meta.size > IMAGE_MAX {
                return Err(format!(
                    "图片太大（{}），预览最多支持 {}",
                    human_size(meta.size),
                    human_size(IMAGE_MAX)
                ));
            }
            let b = src.read(path, 0, IMAGE_MAX as usize)?;
            let k = kind::detect(path, &b);
            (b, Cut::Whole, k)
        }
        Some(Kind::Log) => {
            let (b, cut) = read_tail(src)?;
            let k = if kind::looks_binary(&b) {
                Kind::Binary
            } else {
                Kind::Log
            };
            (b, cut, k)
        }
        _ => {
            let b = src.read(path, 0, HEAD_MAX)?;
            let k = kind::detect(path, &b);
            let cut = if (b.len() as u64) < meta.size {
                Cut::Head
            } else {
                Cut::Whole
            };
            match k {
                Kind::Image if cut == Cut::Head => {
                    if meta.size > IMAGE_MAX {
                        return Err(format!("图片太大（{}）", human_size(meta.size)));
                    }
                    (src.read(path, 0, IMAGE_MAX as usize)?, Cut::Whole, k)
                }
                Kind::Log if cut == Cut::Head => {
                    let (b, cut) = read_tail(src)?;
                    (b, cut, k)
                }
                _ => (b, cut, k),
            }
        }
    };
    Ok(Loaded {
        path: path.to_string(),
        meta,
        kind,
        bytes,
        cut,
    })
}

/// `1.5 MB`, `320 KB`, `12 B`.
pub fn human_size(b: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut v = b as f64;
    let mut i = 0;
    while v >= 1024.0 && i < UNITS.len() - 1 {
        v /= 1024.0;
        i += 1;
    }
    if i == 0 {
        format!("{b} B")
    } else if v >= 100.0 {
        format!("{v:.0} {}", UNITS[i])
    } else {
        format!("{v:.1} {}", UNITS[i])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str, data: &[u8]) -> (PathBuf, String) {
        let dir = std::env::temp_dir().join(format!("ss-preview-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join(name);
        std::fs::write(&p, data).unwrap();
        let s = p.display().to_string();
        (dir, s)
    }

    #[test]
    fn local_reads_and_resolves() {
        let (dir, path) = tmp("a.md", b"# hi\n");
        let src = LocalSource {
            cwd: Some(dir.clone()),
        };
        let resolved = src.resolve("a.md").unwrap();
        assert!(resolved.ends_with("a.md"));
        let l = load(&src, &resolved).unwrap();
        assert_eq!(l.kind, Kind::Markdown);
        assert_eq!(l.bytes, b"# hi\n");
        assert_eq!(l.cut, Cut::Whole);
        assert_eq!(src.read(&path, 2, 2).unwrap(), b"hi");
        assert!(
            load(&src, &dir.display().to_string())
                .unwrap_err()
                .contains("文件夹")
        );
        assert_eq!(load(&src, "/no/such/file").unwrap_err(), "文件不存在");
    }

    #[test]
    fn big_logs_read_from_the_end() {
        let mut data = Vec::new();
        let mut i = 0;
        while data.len() < TAIL_MAX + 1000 {
            data.extend(format!("2026-12-18 10:00:00 INFO line {i}\n").as_bytes());
            i += 1;
        }
        let (_, path) = tmp("big.log", &data);
        let l = load(&LocalSource::default(), &path).unwrap();
        assert_eq!(l.cut, Cut::Tail);
        assert!(l.bytes.starts_with(b"2026-12-18"));
        assert!(l.bytes.ends_with(format!("line {}\n", i - 1).as_bytes()));
    }

    #[test]
    fn sizes() {
        assert_eq!(human_size(12), "12 B");
        assert_eq!(human_size(1536), "1.5 KB");
        assert_eq!(human_size(300 << 20), "300 MB");
    }
}
