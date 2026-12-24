//! Remote files over SFTP: the data layer for the remote file manager,
//! drag-and-drop upload/download and previews.
//!
//! SFTP is a subsystem every stock OpenSSH server already has, so nothing is
//! installed on the server. Remote paths are plain `/`-separated strings.

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use russh_sftp::client::SftpSession;
use russh_sftp::client::error::Error as SftpError;
use russh_sftp::protocol::{FileType, OpenFlags, StatusCode};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use crate::client::{SshClient, SshError, runtime};

const CHUNK: usize = 256 * 1024;
/// Deepest folder tree walked. The server decides what is in a folder, so
/// it could go on forever.
const MAX_DEPTH: usize = 100;
/// How long to wait for the SFTP subsystem to come up.
const OPEN_TIMEOUT: Duration = Duration::from_secs(15);

impl From<SftpError> for SshError {
    fn from(e: SftpError) -> Self {
        SshError::Sftp(e.to_string())
    }
}

fn local_err(path: &Path) -> impl FnOnce(std::io::Error) -> SshError + '_ {
    move |source| SshError::LocalIo {
        path: path.to_path_buf(),
        source,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum EntryKind {
    Dir,
    File,
    Symlink,
    Other,
}

/// One item in a remote directory listing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteEntry {
    pub name: String,
    /// Full remote path.
    pub path: String,
    pub kind: EntryKind,
    pub size: u64,
    pub modified: Option<SystemTime>,
    /// Unix mode bits (permission part), if the server sent them.
    pub mode: Option<u32>,
    pub owner: Option<String>,
    pub group: Option<String>,
}

impl RemoteEntry {
    pub fn is_dir(&self) -> bool {
        self.kind == EntryKind::Dir
    }

    pub fn is_hidden(&self) -> bool {
        self.name.starts_with('.')
    }
}

/// Bytes moved so far in a transfer. `total` is the size of everything the
/// transfer will move, when known up front.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Progress {
    pub done: u64,
    pub total: Option<u64>,
}

/// Join a remote directory and a name with exactly one `/`.
pub fn remote_join(dir: &str, name: &str) -> String {
    if dir.is_empty() {
        name.to_string()
    } else if dir.ends_with('/') {
        format!("{dir}{name}")
    } else {
        format!("{dir}/{name}")
    }
}

/// Parent of a remote path (`/` stays `/`).
pub fn remote_parent(path: &str) -> String {
    let trimmed = path.trim_end_matches('/');
    match trimmed.rfind('/') {
        Some(0) | None if path.starts_with('/') => "/".into(),
        None => ".".into(),
        Some(i) => trimmed[..i].to_string(),
    }
}

/// Last component of a remote path.
pub fn remote_name(path: &str) -> &str {
    path.trim_end_matches('/')
        .rsplit('/')
        .next()
        .unwrap_or(path)
}

/// `name` from a remote listing as a file name for this machine. `None` for
/// anything but a plain name: a listing must not lead out of the download
/// folder.
pub fn local_name(name: &str) -> Option<String> {
    if name.is_empty() || name == "." || name == ".." || name.contains(['/', '\0']) {
        return None;
    }
    if !cfg!(windows) {
        return Some(name.to_owned());
    }
    Some(windows_name(name))
}

/// Fine on the server, special on Windows: separators, drives and streams
/// (`:`), wildcards, trailing dots and device names.
fn windows_name(name: &str) -> String {
    let mut out: String = name
        .chars()
        .map(|c| match c {
            '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '_',
            c if c.is_control() => '_',
            c => c,
        })
        .collect();
    if out.ends_with(['.', ' ']) {
        out.pop();
        out.push('_');
    }
    let stem = out.split('.').next().unwrap_or("").trim_end();
    let numbered = |p: &str| {
        let rest = stem.get(3..).unwrap_or("");
        stem.get(..3).is_some_and(|s| s.eq_ignore_ascii_case(p))
            && rest.chars().count() == 1
            && rest.contains([
                '0', '1', '2', '3', '4', '5', '6', '7', '8', '9', '¹', '²', '³',
            ])
    };
    let device = ["con", "prn", "aux", "nul", "conin$", "conout$"]
        .iter()
        .any(|d| stem.eq_ignore_ascii_case(d));
    if device || numbered("com") || numbered("lpt") {
        out.insert(0, '_');
    }
    out
}

fn too_deep(path: &str) -> SshError {
    SshError::Sftp(format!("{path}: folders nested too deeply"))
}

fn kind_of(t: FileType) -> EntryKind {
    match t {
        FileType::Dir => EntryKind::Dir,
        FileType::File => EntryKind::File,
        FileType::Symlink => EntryKind::Symlink,
        FileType::Other => EntryKind::Other,
    }
}

fn entry(name: String, path: String, m: &russh_sftp::client::fs::Metadata) -> RemoteEntry {
    RemoteEntry {
        name,
        path,
        kind: kind_of(m.file_type()),
        size: m.size.unwrap_or(0),
        modified: m
            .mtime
            .map(|t| UNIX_EPOCH + Duration::from_secs(u64::from(t))),
        mode: m.permissions.map(|p| p & 0o7777),
        owner: m.user.clone(),
        group: m.group.clone(),
    }
}

fn is_not_found(e: &SftpError) -> bool {
    matches!(e, SftpError::Status(s) if s.status_code == StatusCode::NoSuchFile)
}

/// An SFTP session on an [`SshClient`] connection. Blocking API; cheap to
/// clone.
#[derive(Clone)]
pub struct RemoteFs {
    sftp: Arc<SftpSession>,
    _client: SshClient,
}

impl SshClient {
    /// Open the SFTP subsystem on this connection.
    pub fn sftp(&self) -> Result<RemoteFs, SshError> {
        let client = self.clone();
        let open = async move {
            let ch = client.handle.channel_open_session().await?;
            ch.request_subsystem(true, "sftp").await?;
            let sftp = SftpSession::new(ch.into_stream()).await?;
            Ok(RemoteFs {
                sftp: Arc::new(sftp),
                _client: client,
            })
        };
        // A server without an sftp subsystem just closes the channel, which
        // the handshake doesn't always notice; don't wait forever.
        runtime().block_on(async {
            tokio::time::timeout(OPEN_TIMEOUT, open)
                .await
                .unwrap_or_else(|_| {
                    Err(SshError::Unsupported(
                        "the server did not start SFTP (no sftp subsystem?)".into(),
                    ))
                })
        })
    }
}

impl RemoteFs {
    /// Absolute form of `path` (resolves `.`, `..`, symlinks).
    pub fn canonicalize(&self, path: &str) -> Result<String, SshError> {
        let s = runtime().block_on(self.sftp.canonicalize(path))?;
        Ok(String::from_utf8_lossy(s.as_bytes()).into_owned())
    }

    /// The login directory (where SFTP starts).
    pub fn home(&self) -> Result<String, SshError> {
        self.canonicalize(".")
    }

    /// Entries of a directory, without `.`/`..`, directories first, then by
    /// name. Symlinks are reported as symlinks; use [`stat`](Self::stat) to
    /// see what they point to.
    pub fn list(&self, dir: &str) -> Result<Vec<RemoteEntry>, SshError> {
        let rd = runtime().block_on(self.sftp.read_dir(dir))?;
        let mut out: Vec<RemoteEntry> = rd
            .filter_map(|e| {
                let name = String::from_utf8_lossy(e.file_name().as_bytes()).into_owned();
                if name == "." || name == ".." {
                    return None;
                }
                let path = remote_join(dir, &name);
                Some(entry(name, path, &e.metadata()))
            })
            .collect();
        out.sort_by(|a, b| {
            b.is_dir()
                .cmp(&a.is_dir())
                .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
                .then_with(|| a.name.cmp(&b.name))
        });
        Ok(out)
    }

    /// Metadata of `path`, following symlinks. `Ok(None)` if it doesn't exist.
    pub fn stat(&self, path: &str) -> Result<Option<RemoteEntry>, SshError> {
        match runtime().block_on(self.sftp.metadata(path)) {
            Ok(m) => Ok(Some(entry(
                remote_name(path).to_string(),
                path.to_string(),
                &m,
            ))),
            Err(e) if is_not_found(&e) => Ok(None),
            Err(e) => Err(e.into()),
        }
    }

    /// Up to `max` bytes from the start of a file, for previews.
    pub fn read_head(&self, path: &str, max: usize) -> Result<Vec<u8>, SshError> {
        runtime().block_on(async {
            let mut f = self.sftp.open(path).await?;
            let mut buf = Vec::with_capacity(max.min(CHUNK));
            (&mut f)
                .take(max as u64)
                .read_to_end(&mut buf)
                .await
                .map_err(|e| SshError::Sftp(e.to_string()))?;
            Ok(buf)
        })
    }

    /// Up to `max` bytes starting at `offset` (the end of a log).
    pub fn read_at(&self, path: &str, offset: u64, max: usize) -> Result<Vec<u8>, SshError> {
        use tokio::io::AsyncSeekExt;
        runtime().block_on(async {
            let mut f = self.sftp.open(path).await?;
            if offset > 0 {
                f.seek(std::io::SeekFrom::Start(offset))
                    .await
                    .map_err(|e| SshError::Sftp(e.to_string()))?;
            }
            let mut buf = Vec::with_capacity(max.min(CHUNK));
            (&mut f)
                .take(max as u64)
                .read_to_end(&mut buf)
                .await
                .map_err(|e| SshError::Sftp(e.to_string()))?;
            Ok(buf)
        })
    }

    pub fn create_dir(&self, path: &str) -> Result<(), SshError> {
        Ok(runtime().block_on(self.sftp.create_dir(path))?)
    }

    pub fn remove_file(&self, path: &str) -> Result<(), SshError> {
        Ok(runtime().block_on(self.sftp.remove_file(path))?)
    }

    /// Remove a directory and everything in it.
    pub fn remove_all(&self, path: &str) -> Result<(), SshError> {
        self.remove_tree(path, 0)
    }

    fn remove_tree(&self, path: &str, depth: usize) -> Result<(), SshError> {
        if depth > MAX_DEPTH {
            return Err(too_deep(path));
        }
        for e in self.list(path)? {
            // A name with a `/` would delete something somewhere else.
            if e.name.contains('/') {
                return Err(SshError::Sftp(format!("{path}: bad name {:?}", e.name)));
            }
            if e.is_dir() {
                self.remove_tree(&e.path, depth + 1)?;
            } else {
                self.remove_file(&e.path)?;
            }
        }
        Ok(runtime().block_on(self.sftp.remove_dir(path))?)
    }

    pub fn rename(&self, from: &str, to: &str) -> Result<(), SshError> {
        Ok(runtime().block_on(self.sftp.rename(from, to))?)
    }

    /// Download a file or a whole directory tree to `local`.
    ///
    /// `progress` is called after every chunk; return `false` to cancel
    /// (the partial file is removed and [`SshError::Cancelled`] returned).
    /// Returns the number of bytes transferred.
    pub fn download(
        &self,
        remote: &str,
        local: &Path,
        progress: &mut dyn FnMut(Progress) -> bool,
    ) -> Result<u64, SshError> {
        let total = self.remote_size(remote, 0)?;
        let mut done = 0;
        self.download_inner(remote, local, total, &mut done, progress, 0)?;
        Ok(done)
    }

    fn remote_size(&self, path: &str, depth: usize) -> Result<u64, SshError> {
        if depth > MAX_DEPTH {
            return Err(too_deep(path));
        }
        let Some(e) = self.stat(path)? else {
            return Err(SshError::Sftp(format!("{path}: no such file")));
        };
        if !e.is_dir() {
            return Ok(e.size);
        }
        let mut sum: u64 = 0;
        for c in self.list(path)? {
            let size = match c.kind {
                EntryKind::Dir => self.remote_size(&c.path, depth + 1)?,
                EntryKind::Symlink => self.stat(&c.path)?.map_or(0, |t| {
                    // Symlinked dirs are not followed (avoid loops).
                    if t.is_dir() { 0 } else { t.size }
                }),
                _ => c.size,
            };
            sum = sum.saturating_add(size);
        }
        Ok(sum)
    }

    fn download_inner(
        &self,
        remote: &str,
        local: &Path,
        total: u64,
        done: &mut u64,
        progress: &mut dyn FnMut(Progress) -> bool,
        depth: usize,
    ) -> Result<(), SshError> {
        if depth > MAX_DEPTH {
            return Err(too_deep(remote));
        }
        let meta = self
            .stat(remote)?
            .ok_or_else(|| SshError::Sftp(format!("{remote}: no such file")))?;
        if meta.is_dir() {
            let entries = self.list(remote)?;
            std::fs::create_dir_all(local).map_err(local_err(local))?;
            for e in entries {
                let Some(name) = local_name(&e.name) else {
                    return Err(SshError::Sftp(format!("{remote}: bad name {:?}", e.name)));
                };
                let target = local.join(name);
                let is_dir_link =
                    e.kind == EntryKind::Symlink && self.stat(&e.path)?.is_some_and(|t| t.is_dir());
                if is_dir_link {
                    continue;
                }
                self.download_inner(&e.path, &target, total, done, progress, depth + 1)?;
            }
            return Ok(());
        }
        let r = runtime().block_on(async {
            let mut src = self.sftp.open(remote).await?;
            let mut dst = tokio::fs::File::create(local)
                .await
                .map_err(local_err(local))?;
            let mut buf = vec![0u8; CHUNK];
            loop {
                let n = src
                    .read(&mut buf)
                    .await
                    .map_err(|e| SshError::Sftp(e.to_string()))?;
                if n == 0 {
                    break;
                }
                dst.write_all(&buf[..n]).await.map_err(local_err(local))?;
                *done += n as u64;
                if !progress(Progress {
                    done: *done,
                    total: Some(total),
                }) {
                    return Err(SshError::Cancelled);
                }
            }
            dst.flush().await.map_err(local_err(local))?;
            Ok(())
        });
        if r.is_err() {
            let _ = std::fs::remove_file(local);
        }
        r
    }

    /// Upload a local file or directory tree to `remote` (the full target
    /// path, not its parent). Existing files are overwritten.
    /// Progress/cancel work as in [`download`](Self::download).
    pub fn upload(
        &self,
        local: &Path,
        remote: &str,
        progress: &mut dyn FnMut(Progress) -> bool,
    ) -> Result<u64, SshError> {
        let total = local_size(local)?;
        let mut done = 0;
        self.upload_inner(local, remote, total, &mut done, progress)?;
        Ok(done)
    }

    fn upload_inner(
        &self,
        local: &Path,
        remote: &str,
        total: u64,
        done: &mut u64,
        progress: &mut dyn FnMut(Progress) -> bool,
    ) -> Result<(), SshError> {
        let meta = std::fs::metadata(local).map_err(local_err(local))?;
        if meta.is_dir() {
            if self.stat(remote)?.is_none() {
                self.create_dir(remote)?;
            }
            let mut children: Vec<_> = std::fs::read_dir(local)
                .map_err(local_err(local))?
                .flatten()
                .collect();
            children.sort_by_key(|e| e.file_name());
            for c in children {
                let name = c.file_name().to_string_lossy().into_owned();
                // Don't follow symlinked directories (avoid loops).
                if c.file_type().is_ok_and(|t| t.is_symlink()) && c.path().is_dir() {
                    continue;
                }
                self.upload_inner(
                    &c.path(),
                    &remote_join(remote, &name),
                    total,
                    done,
                    progress,
                )?;
            }
            return Ok(());
        }
        let r = runtime().block_on(async {
            let mut src = tokio::fs::File::open(local)
                .await
                .map_err(local_err(local))?;
            let flags = OpenFlags::CREATE | OpenFlags::TRUNCATE | OpenFlags::WRITE;
            let mut dst = self.sftp.open_with_flags(remote, flags).await?;
            let mut buf = vec![0u8; CHUNK];
            loop {
                let n = src.read(&mut buf).await.map_err(local_err(local))?;
                if n == 0 {
                    break;
                }
                dst.write_all(&buf[..n])
                    .await
                    .map_err(|e| SshError::Sftp(e.to_string()))?;
                *done += n as u64;
                if !progress(Progress {
                    done: *done,
                    total: Some(total),
                }) {
                    return Err(SshError::Cancelled);
                }
            }
            dst.shutdown()
                .await
                .map_err(|e| SshError::Sftp(e.to_string()))?;
            Ok(())
        });
        if matches!(r, Err(SshError::Cancelled)) {
            let _ = self.remove_file(remote);
        }
        r
    }
}

fn local_size(p: &Path) -> Result<u64, SshError> {
    let m = std::fs::metadata(p).map_err(local_err(p))?;
    if !m.is_dir() {
        return Ok(m.len());
    }
    let mut sum = 0;
    for e in std::fs::read_dir(p).map_err(local_err(p))?.flatten() {
        if e.file_type().is_ok_and(|t| t.is_symlink()) && e.path().is_dir() {
            continue;
        }
        sum += local_size(&e.path())?;
    }
    Ok(sum)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_for_this_machine() {
        for bad in ["", ".", "..", "../x", "/etc/passwd", "a/b", "a\0"] {
            assert_eq!(local_name(bad), None, "{bad:?}");
        }
        assert!(local_name("报告 (1).pdf").is_some());
        for (name, expected) in [
            ("..\\..\\x.bat", ".._.._x.bat"),
            ("C:x", "C_x"),
            ("notes.txt:hidden", "notes.txt_hidden"),
            ("nul", "_nul"),
            ("COM1.txt", "_COM1.txt"),
            ("common.txt", "common.txt"),
            ("x. ", "x._"),
            ("报告.pdf", "报告.pdf"),
        ] {
            assert_eq!(windows_name(name), expected);
        }
    }

    #[test]
    fn path_helpers() {
        assert_eq!(remote_join("/home/u", "a"), "/home/u/a");
        assert_eq!(remote_join("/", "a"), "/a");
        assert_eq!(remote_join("", "a"), "a");
        assert_eq!(remote_parent("/home/u/a"), "/home/u");
        assert_eq!(remote_parent("/home/u/"), "/home");
        assert_eq!(remote_parent("/a"), "/");
        assert_eq!(remote_parent("/"), "/");
        assert_eq!(remote_parent("a"), ".");
        assert_eq!(remote_name("/home/u/a.txt"), "a.txt");
        assert_eq!(remote_name("/home/u/"), "u");
    }
}
