//! The preview panel (see `shellscape_preview`) opened from the app:
//! right-click "预览" on a file path, or "预览" on an `ls` table row. Local
//! panes read this machine; SSH panes read the server over the pane's
//! own connection (SFTP), so remote files preview the same way.

use std::sync::Mutex;

use shellscape_preview::{Meta, Source};
use shellscape_ssh::sftp::RemoteFs;
use shellscape_ssh::{SshClient, SshError};

/// What to preview, relative to the focused pane.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Request {
    /// As written in the terminal (relative paths, `~`), or absolute.
    pub path: String,
    /// The directory `ls` listed, when the path came from a listing.
    pub ls_dir: Option<String>,
}

impl Request {
    pub fn new(path: impl Into<String>) -> Self {
        Request {
            path: path.into(),
            ls_dir: None,
        }
    }
}

/// Files on a server, read over SFTP.
pub struct RemoteSource {
    dest: String,
    client: SshClient,
    /// The shell's directory there (OSC 7 or the window title).
    cwd: Option<String>,
    ls_dir: Option<String>,
    fs: Mutex<Option<RemoteFs>>,
}

impl RemoteSource {
    pub fn new(
        dest: String,
        client: SshClient,
        cwd: Option<String>,
        ls_dir: Option<String>,
    ) -> Self {
        RemoteSource {
            dest,
            client,
            cwd,
            ls_dir,
            fs: Mutex::new(None),
        }
    }

    /// The SFTP session, opened on first use.
    fn fs(&self) -> Result<RemoteFs, String> {
        let mut fs = self.fs.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(f) = &*fs {
            return Ok(f.clone());
        }
        let f = self.client.sftp().map_err(|e| message(&e))?;
        *fs = Some(f.clone());
        Ok(f)
    }
}

fn message(e: &SshError) -> String {
    let s = e.to_string();
    if s.contains("No such file") || s.contains("NoSuchFile") {
        "文件不存在".into()
    } else if s.contains("Permission denied") || s.contains("PermissionDenied") {
        "没有权限读取".into()
    } else {
        s
    }
}

impl Source for RemoteSource {
    fn label(&self) -> String {
        format!("{}:", self.dest)
    }

    fn resolve(&self, path: &str) -> Result<String, String> {
        let fs = self.fs()?;
        let home = fs.home().unwrap_or_else(|_| "/".into());
        let cwd = self
            .cwd
            .clone()
            .filter(|d| d.starts_with('/'))
            .unwrap_or_else(|| home.clone());
        Ok(crate::remote_open::remote_path(
            &cwd,
            self.ls_dir.as_deref(),
            &home,
            path,
        ))
    }

    fn meta(&self, path: &str) -> Result<Meta, String> {
        match self.fs()?.stat(path).map_err(|e| message(&e))? {
            Some(e) => Ok(Meta {
                size: e.size,
                modified: e.modified,
                is_dir: e.is_dir(),
            }),
            None => Err("文件不存在".into()),
        }
    }

    fn read(&self, path: &str, offset: u64, max: usize) -> Result<Vec<u8>, String> {
        self.fs()?
            .read_at(path, offset, max)
            .map_err(|e| message(&e))
    }
}
