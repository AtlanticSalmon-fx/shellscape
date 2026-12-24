//! A remote file browser as a terminal pane.
//!
//! Like [`crate::monitor_view`], [`FileBrowserPane`] is a [`Transport`]
//! whose output is drawn with ANSI text, so the terminal renderer shows it
//! and no extra UI toolkit is needed. It browses the server over SFTP on
//! the pane's shared SSH connection, previews text files, and downloads
//! files or folders to the local Downloads folder.
//!
//! Keys: ↑/↓ or j/k move, Enter/→ opens a folder (or previews a file),
//! ←/Backspace goes up, PgUp/PgDn, g/G, `.` shows hidden files,
//! `d` downloads, `r` refreshes, `q`/Esc closes.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use shellscape_core::{CellWidth, tail};
use shellscape_core::{Transport, TransportError, TransportKind, WindowSize};
use unicode_width::UnicodeWidthChar;

use crate::client::{SshClient, SshError};
use crate::monitor_view::human_bytes;
use crate::sftp::{EntryKind, RemoteEntry, RemoteFs, remote_parent};

/// Bytes read for a text preview.
const PREVIEW_BYTES: usize = 16 * 1024;
/// Biggest image shown inline in the preview.
const IMAGE_PREVIEW_BYTES: usize = 16 << 20;
/// Kitty image ids used by browser panes (any value works; these are
/// easy to recognise in logs).
const IMAGE_ID_BASE: u32 = 0x5353_0000;

/// Image files shown as pictures (decoded by the terminal's kitty
/// graphics support).
pub fn is_image(path: &str) -> bool {
    let ext = path.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase());
    matches!(
        ext.as_deref(),
        Some("png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp")
    )
}

/// An image in the preview area: sent to the terminal once (by id), then
/// placed on every frame.
#[derive(Debug, Default)]
pub struct PreviewImage {
    pub id: u32,
    pub path: String,
    /// Bytes not yet sent to the terminal.
    pub pending: Option<Vec<u8>>,
}

/// Kitty graphics: store `data` (any common image format) as image `id`,
/// in chunks, with no replies.
fn kitty_transmit(id: u32, data: &[u8]) -> String {
    use base64::Engine;
    let b64 = base64::engine::general_purpose::STANDARD.encode(data);
    let chunks: Vec<&str> = b64
        .as_bytes()
        .chunks(4096)
        .map(|c| std::str::from_utf8(c).unwrap_or(""))
        .collect();
    let mut out = String::new();
    for (i, c) in chunks.iter().enumerate() {
        let more = u8::from(i + 1 < chunks.len());
        if i == 0 {
            out.push_str(&format!("\x1b_Ga=t,f=100,i={id},q=2,m={more};{c}\x1b\\"));
        } else {
            out.push_str(&format!("\x1b_Gm={more};{c}\x1b\\"));
        }
    }
    out
}

// --------------------------------------------------------------- keys

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Key {
    Up,
    Down,
    PageUp,
    PageDown,
    Top,
    Bottom,
    Open,
    Back,
    ToggleHidden,
    Download,
    Refresh,
    /// Cancel the running download.
    Cancel,
    /// Show the last download in the file manager.
    Reveal,
    /// Delete the selection (asks first).
    Delete,
    /// Rename the selection.
    Rename,
    /// Make a folder here.
    NewFolder,
    Quit,
}

/// Decode terminal input bytes into keys (arrows in normal and
/// application cursor mode, a few letters).
pub fn parse_keys(bytes: &[u8]) -> Vec<Key> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        let rest = &bytes[i..];
        let (key, len) = match rest {
            [0x1b, b'[' | b'O', b'A', ..] => (Some(Key::Up), 3),
            [0x1b, b'[' | b'O', b'B', ..] => (Some(Key::Down), 3),
            [0x1b, b'[' | b'O', b'C', ..] => (Some(Key::Open), 3),
            [0x1b, b'[' | b'O', b'D', ..] => (Some(Key::Back), 3),
            [0x1b, b'[' | b'O', b'H', ..] => (Some(Key::Top), 3),
            [0x1b, b'[' | b'O', b'F', ..] => (Some(Key::Bottom), 3),
            [0x1b, b'[', b'5', b'~', ..] => (Some(Key::PageUp), 4),
            [0x1b, b'[', b'6', b'~', ..] => (Some(Key::PageDown), 4),
            [0x1b, b'[', b'3', b'~', ..] => (Some(Key::Delete), 4),
            [0x1b, b'O', b'Q', ..] => (Some(Key::Rename), 3),
            [0x1b, b'[', ..] => {
                // Unknown CSI: skip to its final byte.
                let end = rest[2..]
                    .iter()
                    .position(|b| (0x40..=0x7e).contains(b))
                    .map_or(rest.len(), |p| p + 3);
                (None, end)
            }
            [0x1b, ..] => (Some(Key::Quit), 1),
            [b'k', ..] => (Some(Key::Up), 1),
            [b'j', ..] => (Some(Key::Down), 1),
            [b'\r' | b'\n' | b'l', ..] => (Some(Key::Open), 1),
            [0x7f | 0x08 | b'h' | b'-', ..] => (Some(Key::Back), 1),
            [b'g', ..] => (Some(Key::Top), 1),
            [b'G', ..] => (Some(Key::Bottom), 1),
            [b'.', ..] => (Some(Key::ToggleHidden), 1),
            [b'd', ..] => (Some(Key::Download), 1),
            [b'r', ..] => (Some(Key::Refresh), 1),
            [b'x', ..] => (Some(Key::Cancel), 1),
            [b'o', ..] => (Some(Key::Reveal), 1),
            [b'D', ..] => (Some(Key::Delete), 1),
            [b'R', ..] => (Some(Key::Rename), 1),
            [b'n', ..] => (Some(Key::NewFolder), 1),
            [b'q' | b'Q' | 0x03, ..] => (Some(Key::Quit), 1),
            _ => (None, 1),
        };
        out.extend(key);
        i += len;
    }
    out
}

/// Guess the remote working directory from a shell window title such as
/// `user@host: ~/src` (bash, zsh defaults). Used when the shell does not
/// report its directory with OSC 7. `~` paths are resolved later.
pub fn dir_from_title(title: &str) -> Option<String> {
    let at = title.find('@')?;
    let rest = &title[at..];
    let colon = rest.find(':')?;
    let dir = rest[colon + 1..].trim();
    let dir = dir.split(" — ").next().unwrap_or(dir).trim();
    (dir.starts_with('/') || dir == "~" || dir.starts_with("~/")).then(|| dir.to_string())
}

// -------------------------------------------------------------- state

/// I/O the browser asks for; done off the drawing thread.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Job {
    List(String),
    Preview(String),
    Download(String),
    /// Remove a file or (`folder`) a whole folder, then list `dir` again.
    Delete {
        path: String,
        dir: String,
        folder: bool,
    },
    Rename {
        from: String,
        to: String,
        dir: String,
    },
    Mkdir {
        path: String,
        dir: String,
    },
}

/// A question in the footer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Prompt {
    /// "Delete X? (y/N)" for this path.
    Delete {
        path: String,
        name: String,
        dir: bool,
    },
    /// New name for this path; `input` starts as the old name.
    Rename { path: String, input: String },
    /// Name of a new folder.
    Mkdir { input: String },
}

/// Pure browser state: what is listed, selected and shown.
#[derive(Debug, Default)]
pub struct Browser {
    pub cwd: String,
    entries: Vec<RemoteEntry>,
    pub show_hidden: bool,
    pub selected: usize,
    scroll: usize,
    /// Name to select after the next listing (coming back up a level).
    reselect: Option<String>,
    pub preview: Option<(String, Vec<String>)>,
    pub image: Option<PreviewImage>,
    pub prompt: Option<Prompt>,
    images_sent: u32,
    pub status: String,
    pub loading: bool,
}

impl Browser {
    pub fn new(start: &str) -> (Self, Job) {
        let b = Self {
            cwd: start.to_string(),
            loading: true,
            ..Self::default()
        };
        (b, Job::List(start.to_string()))
    }

    pub fn visible(&self) -> Vec<&RemoteEntry> {
        self.entries
            .iter()
            .filter(|e| self.show_hidden || !e.is_hidden())
            .collect()
    }

    pub fn current(&self) -> Option<&RemoteEntry> {
        self.visible().get(self.selected).copied()
    }

    pub fn listed(&mut self, dir: String, r: Result<Vec<RemoteEntry>, String>) {
        self.loading = false;
        match r {
            Ok(entries) => {
                self.cwd = dir;
                self.entries = entries;
                self.selected = 0;
                self.scroll = 0;
                self.preview = None;
                self.image = None;
                if let Some(name) = self.reselect.take()
                    && let Some(i) = self.visible().iter().position(|e| e.name == name)
                {
                    self.selected = i;
                }
                self.status.clear();
            }
            Err(e) => self.status = format!("打不开 {dir}：{e}"),
        }
    }

    /// Apply a key. Returns I/O to start, and whether to close.
    pub fn key(&mut self, k: Key, page: usize) -> (Option<Job>, bool) {
        let n = self.visible().len();
        let last = n.saturating_sub(1);
        let page = page.max(1);
        match k {
            Key::Up => self.selected = self.selected.saturating_sub(1),
            Key::Down => self.selected = (self.selected + 1).min(last),
            Key::PageUp => self.selected = self.selected.saturating_sub(page),
            Key::PageDown => self.selected = (self.selected + page).min(last),
            Key::Top => self.selected = 0,
            Key::Bottom => self.selected = last,
            Key::ToggleHidden => {
                let name = self.current().map(|e| e.name.clone());
                self.show_hidden = !self.show_hidden;
                self.selected = name
                    .and_then(|nm| self.visible().iter().position(|e| e.name == nm))
                    .unwrap_or(0);
            }
            Key::Refresh => {
                self.reselect = self.current().map(|e| e.name.clone());
                self.loading = true;
                return (Some(Job::List(self.cwd.clone())), false);
            }
            Key::Back => {
                if self.cwd == "/" {
                    return (None, false);
                }
                self.reselect = Some(crate::sftp::remote_name(&self.cwd).to_string());
                self.loading = true;
                return (Some(Job::List(remote_parent(&self.cwd))), false);
            }
            Key::Open => {
                let Some(e) = self.current() else {
                    return (None, false);
                };
                let path = e.path.clone();
                return match e.kind {
                    // Symlinks may point at folders; listing tells.
                    EntryKind::Dir | EntryKind::Symlink => {
                        self.loading = true;
                        (Some(Job::List(path)), false)
                    }
                    _ => (Some(Job::Preview(path)), false),
                };
            }
            Key::Download => {
                return (self.current().map(|e| Job::Download(e.path.clone())), false);
            }
            Key::Cancel | Key::Reveal => {}
            Key::Delete => {
                self.prompt = self.current().map(|e| Prompt::Delete {
                    path: e.path.clone(),
                    name: e.name.clone(),
                    dir: e.is_dir(),
                });
            }
            Key::Rename => {
                self.prompt = self.current().map(|e| Prompt::Rename {
                    path: e.path.clone(),
                    input: e.name.clone(),
                });
            }
            Key::NewFolder => {
                self.prompt = Some(Prompt::Mkdir {
                    input: String::new(),
                })
            }
            Key::Quit => return (None, true),
        }
        // Moving clears a preview of another file.
        if self
            .preview
            .as_ref()
            .is_some_and(|(p, _)| Some(p) != self.current().map(|e| &e.path))
        {
            self.preview = None;
            self.image = None;
        }
        (None, false)
    }

    /// Typed bytes while a prompt is open. Returns a job once answered.
    pub fn prompt_input(&mut self, bytes: &[u8]) -> Option<Job> {
        let prompt = self.prompt.take()?;
        let dir = self.cwd.clone();
        if let Prompt::Delete {
            path,
            name,
            dir: folder,
        } = prompt
        {
            if matches!(bytes.first(), Some(b'y' | b'Y')) {
                self.reselect = None;
                self.status = format!("正在删除 {name}…");
                return Some(Job::Delete { path, dir, folder });
            }
            self.status = "已取消".into();
            return None;
        }
        let (mut input, rename_from) = match prompt {
            Prompt::Rename { path, input } => (input, Some(path)),
            Prompt::Mkdir { input } => (input, None),
            Prompt::Delete { .. } => unreachable!(),
        };
        let reopen = |input: String, from: &Option<String>| match from {
            Some(path) => Prompt::Rename {
                path: path.clone(),
                input,
            },
            None => Prompt::Mkdir { input },
        };
        let text = String::from_utf8_lossy(bytes);
        // A lone Esc (not an arrow key's sequence), Ctrl+C: give up.
        if bytes == [0x1b] || bytes.contains(&0x03) {
            self.status = "已取消".into();
            return None;
        }
        if bytes.first() == Some(&0x1b) {
            self.prompt = Some(reopen(input, &rename_from));
            return None;
        }
        let mut in_escape = false;
        for c in text.chars() {
            if in_escape {
                // Skip arrow keys and other sequences up to their final byte.
                in_escape = !(c.is_ascii_alphabetic() || c == '~');
                continue;
            }
            match c {
                '\x1b' => in_escape = true,
                '\r' | '\n' => {
                    let name = input.trim().to_string();
                    if name.is_empty() || name.contains('/') || name == "." || name == ".." {
                        self.status = "名字不能为空，也不能含 /".into();
                        self.prompt = Some(reopen(input, &rename_from));
                        return None;
                    }
                    let target = crate::sftp::remote_join(&dir, &name);
                    self.reselect = Some(name);
                    return Some(match rename_from {
                        Some(from) if from == target => return None,
                        Some(from) => Job::Rename {
                            from,
                            to: target,
                            dir,
                        },
                        None => Job::Mkdir { path: target, dir },
                    });
                }
                '\x7f' | '\x08' => {
                    input.pop();
                }
                // Ctrl+U: clear the line.
                '\x15' => input.clear(),
                c if !c.is_control() => input.push(c),
                _ => {}
            }
        }
        self.prompt = Some(reopen(input, &rename_from));
        None
    }

    /// Show `bytes` (the start of `path`, or all of it for images).
    pub fn previewed(&mut self, path: String, bytes: Vec<u8>, width: usize) {
        if is_image(&path) && !bytes.is_empty() {
            self.images_sent += 1;
            let info = format!(
                "\x1b[90m（图片，{}）\x1b[0m",
                human_bytes(bytes.len() as f64)
            );
            self.image = Some(PreviewImage {
                id: IMAGE_ID_BASE + self.images_sent,
                path: path.clone(),
                pending: Some(bytes),
            });
            self.preview = Some((path, vec![info]));
        } else {
            self.image = None;
            self.preview = Some((path.clone(), preview_lines(&bytes, width)));
        }
    }

    /// Keep the selection on screen for a list `height` rows tall.
    fn scroll_into_view(&mut self, height: usize) {
        let height = height.max(1);
        if self.selected < self.scroll {
            self.scroll = self.selected;
        } else if self.selected >= self.scroll + height {
            self.scroll = self.selected + 1 - height;
        }
    }

    /// Full-screen frame.
    pub fn render(&mut self, size: WindowSize) -> String {
        let cols = size.cols.max(10) as usize;
        let rows = size.rows.max(4) as usize;
        let mut lines: Vec<String> = Vec::new();
        let title = format!(
            " {}{}",
            clean(&self.cwd),
            if self.loading { "  …" } else { "" }
        );
        lines.push(format!("\x1b[7m{}\x1b[0m", pad(&title, cols)));

        let preview_rows = match &self.preview {
            Some(_) => (rows.saturating_sub(3)) / 2,
            None => 0,
        };
        let list_h = rows.saturating_sub(2 + preview_rows);
        self.scroll_into_view(list_h);
        let visible = self.visible();
        let name_w = cols.saturating_sub(26).max(8);
        if visible.is_empty() && !self.loading {
            lines.push("\x1b[90m  （空文件夹）\x1b[0m".into());
        }
        for (i, e) in visible.iter().enumerate().skip(self.scroll).take(list_h) {
            let color = match e.kind {
                EntryKind::Dir => "\x1b[1;34m",
                EntryKind::Symlink => "\x1b[36m",
                EntryKind::File if e.mode.is_some_and(|m| m & 0o111 != 0) => "\x1b[32m",
                _ => "",
            };
            let mark = if i == self.selected { "›" } else { " " };
            let size = if e.is_dir() {
                String::new()
            } else {
                human_bytes(e.size as f64)
            };
            let name = clean(&e.name);
            let name = match e.kind {
                EntryKind::Dir => format!("{name}/"),
                EntryKind::Symlink => format!("{name} ↪"),
                _ => name,
            };
            let body = format!(
                "{mark} {color}{}\x1b[0m {:>7}  {}",
                pad(&name, name_w),
                size,
                pad(&age(e.modified), cols.saturating_sub(name_w + 12))
            );
            if i == self.selected {
                let body = body.replace("\x1b[0m", "\x1b[0;48;5;238m");
                lines.push(format!("\x1b[48;5;238m{body}\x1b[K\x1b[0m"));
            } else {
                lines.push(body);
            }
        }
        let mut image_row = None;
        if let Some((path, text)) = &self.preview {
            while lines.len() < rows.saturating_sub(1 + preview_rows) {
                lines.push(String::new());
            }
            image_row = Some(lines.len() + 2);
            let name = format!("── {} ", clean(crate::sftp::remote_name(path)));
            lines.push(format!(
                "\x1b[90m{}\x1b[0m",
                fit(&name, cols) + &"─".repeat(cols.saturating_sub(name.width()))
            ));
            for l in text.iter().take(preview_rows.saturating_sub(1)) {
                lines.push(l.clone());
            }
        }

        // Pictures sit on top of the text grid: drop last frame's, then
        // place the current one (sent once, kept by id).
        let mut out = String::from("\x1b_Ga=d,d=a,q=2\x1b\\\x1b[H");
        for i in 0..rows - 1 {
            let l = lines.get(i).map(String::as_str).unwrap_or("");
            out.push_str(&clip_ansi(l, cols));
            out.push_str("\x1b[0m\x1b[K\r\n");
        }
        // Where a name is typed: the input method composes there.
        let mut caret = None;
        let mut field = |label: &str, input: &str| {
            // A long name shows its end, which is being typed.
            let shown = tail(input, cols.saturating_sub(label.width() + 1));
            caret = Some(label.width() + shown.width() + 1);
            format!("{label}\x1b[0m{shown}\x1b[7m \x1b[0m\x1b[90m  Enter 确定 · Esc 取消")
        };
        let foot = if let Some(p) = &self.prompt {
            match p {
                Prompt::Delete { name, dir, .. } => format!(
                    " \x1b[33m删除{} {}？\x1b[0m\x1b[90m y 确定，其他键取消",
                    if *dir {
                        "文件夹（含里面所有文件）"
                    } else {
                        ""
                    },
                    clean(name)
                ),
                Prompt::Rename { input, .. } => field(" 重命名为：", &clean(input)),
                Prompt::Mkdir { input } => field(" 新文件夹名：", &clean(input)),
            }
        } else if self.status.is_empty() {
            " ↑↓ 选择 · Enter 打开 · ← 上一级 · d 下载 · x 取消 · o 显示下载 · D 删除 · R 重命名 · n 新文件夹 · . 隐藏 · r 刷新 · q 关闭"
                .to_string()
        } else {
            format!(" {}", clean(&self.status))
        };
        out.push_str(&format!("\x1b[90m{}\x1b[0m\x1b[K", clip_ansi(&foot, cols)));
        if let (Some(img), Some(row)) = (&mut self.image, image_row) {
            if let Some(data) = img.pending.take() {
                out.push_str(&kitty_transmit(img.id, &data));
            }
            // Below the preview's title and info line; height only, so the
            // shape is kept and the width never exceeds the pane.
            let h = preview_rows.saturating_sub(2).max(1);
            out.push_str(&format!(
                "\x1b[{};1H\x1b_Ga=p,i={},r={h},C=1,q=2\x1b\\",
                row + 1,
                img.id
            ));
        }
        if let Some(col) = caret {
            out.push_str(&format!("\x1b[{rows};{col}H"));
        }
        out
    }
}

fn age(t: Option<SystemTime>) -> String {
    let Some(t) = t else { return String::new() };
    let Ok(d) = SystemTime::now().duration_since(t) else {
        return "刚刚".into();
    };
    let s = d.as_secs();
    match s {
        0..60 => "刚刚".into(),
        60..3600 => format!("{}分钟前", s / 60),
        3600..86_400 => format!("{}小时前", s / 3600),
        86_400..2_592_000 => format!("{}天前", s / 86_400),
        _ => format!("{}个月前", s / 2_592_000),
    }
}

/// Text preview lines, or a note for binary files.
pub fn preview_lines(bytes: &[u8], width: usize) -> Vec<String> {
    if bytes.contains(&0) {
        return vec![format!(
            "\x1b[90m（二进制文件，{}）\x1b[0m",
            human_bytes(bytes.len() as f64)
        )];
    }
    String::from_utf8_lossy(bytes)
        .lines()
        .map(|l| {
            fit(
                &l.replace('\t', "    ")
                    .replace(|c: char| c.is_control(), ""),
                width,
            )
        })
        .collect()
}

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

/// Text from the server (names, error messages) without control characters,
/// which could otherwise act as escape sequences in the pane.
pub(crate) fn clean(s: &str) -> String {
    s.chars()
        .map(|c| if c.is_control() { '\u{fffd}' } else { c })
        .collect()
}

fn pad(s: &str, width: usize) -> String {
    let f = fit(s, width);
    let w = f.width();
    format!("{f}{}", " ".repeat(width.saturating_sub(w)))
}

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
            if w + cw <= width {
                w += cw;
                out.push(c);
            }
        }
    }
    out
}

/// A free local path for a download: `name`, `name (1)`, …
pub fn unique_local_path(dir: &Path, name: &str) -> PathBuf {
    let first = dir.join(name);
    if !first.exists() {
        return first;
    }
    let (stem, ext) = match name.rsplit_once('.') {
        Some((s, e)) if !s.is_empty() => (s.to_string(), format!(".{e}")),
        _ => (name.to_string(), String::new()),
    };
    (1..)
        .map(|i| dir.join(format!("{stem} ({i}){ext}")))
        .find(|p| !p.exists())
        .expect("some free name")
}

// --------------------------------------------------------------- pane

enum Msg {
    Keys(Vec<u8>),
    Resize(WindowSize),
    Listed(String, Result<Vec<RemoteEntry>, String>),
    Previewed(String, Result<Vec<u8>, String>),
    Status(String),
    Downloaded(PathBuf, String),
    /// The pane was closed.
    Quit,
}

/// See the module docs.
pub struct FileBrowserPane {
    host: String,
    tx: mpsc::Sender<Msg>,
    reader: Option<PaneReader>,
    exit: Arc<Mutex<Option<i32>>>,
}

impl FileBrowserPane {
    /// Browse `client` starting at `start` (the login directory if `None`);
    /// downloads go to `downloads`.
    pub fn open(
        client: SshClient,
        start: Option<String>,
        downloads: PathBuf,
        size: WindowSize,
    ) -> Self {
        let host = client.host().alias.clone();
        let (tx, rx) = mpsc::channel::<Msg>();
        let (out_tx, out_rx) = mpsc::channel::<Vec<u8>>();
        let (job_tx, job_rx) = mpsc::channel::<Job>();
        let exit = Arc::new(Mutex::new(None));

        // I/O worker: one SFTP session, jobs in order.
        let back = tx.clone();
        let current: Arc<Mutex<Option<u64>>> = Arc::default();
        let current_w = current.clone();
        std::thread::spawn(move || io_worker(client, start, downloads, job_rx, back, current_w));

        let exit_w = exit.clone();
        let title = host.clone();
        std::thread::spawn(move || {
            let mut size = size;
            let mut b = Browser {
                cwd: "…".into(),
                loading: true,
                ..Browser::default()
            };
            let _ =
                out_tx.send(format!("\x1b[?1049h\x1b[?25l\x1b]0;{title} 文件\x07").into_bytes());
            let _ = out_tx.send(b.render(size).into_bytes());
            let mut last_download: Option<PathBuf> = None;
            while let Ok(msg) = rx.recv() {
                match msg {
                    Msg::Keys(bytes) if b.prompt.is_some() => {
                        if let Some(j) = b.prompt_input(&bytes) {
                            let _ = job_tx.send(j);
                        }
                    }
                    Msg::Keys(bytes) => {
                        let page = size.rows.saturating_sub(3) as usize;
                        let mut quit = false;
                        for k in parse_keys(&bytes) {
                            if k == Key::Reveal {
                                b.status = match &last_download {
                                    Some(p) => match reveal(p) {
                                        Ok(()) => format!("已在文件管理器中显示 {}", p.display()),
                                        Err(e) => format!("打不开文件管理器：{e}"),
                                    },
                                    None => "还没有下载过文件".into(),
                                };
                            }
                            if k == Key::Cancel {
                                let running = *current.lock().unwrap();
                                if let Some(id) = running
                                    && crate::transfers::cancel(id)
                                {
                                    b.status = "正在取消下载…".into();
                                }
                            }
                            let (job, q) = b.key(k, page);
                            quit |= q;
                            if let Some(j) = job {
                                let _ = job_tx.send(j);
                            }
                        }
                        if quit {
                            break;
                        }
                    }
                    Msg::Quit => break,
                    Msg::Resize(s) => size = s,
                    Msg::Listed(dir, r) => b.listed(dir, r),
                    Msg::Previewed(path, r) => match r {
                        Ok(bytes) => b.previewed(path, bytes, size.cols as usize),
                        Err(e) => b.status = format!("预览失败：{e}"),
                    },
                    Msg::Status(s) => b.status = s,
                    Msg::Downloaded(path, s) => {
                        last_download = Some(path);
                        b.status = s;
                    }
                }
                if out_tx.send(b.render(size).into_bytes()).is_err() {
                    break;
                }
            }
            *exit_w.lock().unwrap() = Some(0);
            let _ = out_tx.send(b"\x1b_Ga=d,d=A,q=2\x1b\\\x1b[?25h\x1b[?1049l".to_vec());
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

/// Select `path` in the system file manager (Finder, Explorer), or open
/// its folder where selecting is not supported.
pub fn reveal(path: &std::path::Path) -> std::io::Result<()> {
    use std::process::{Command, Stdio};
    let mut cmd = if cfg!(target_os = "macos") {
        let mut c = Command::new("open");
        c.arg("-R").arg(path);
        c
    } else if cfg!(windows) {
        let mut c = Command::new("explorer");
        c.arg(format!("/select,{}", path.display()));
        c
    } else {
        let mut c = Command::new("xdg-open");
        c.arg(path.parent().unwrap_or(path));
        c
    };
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map(drop)
}

fn io_worker(
    client: SshClient,
    start: Option<String>,
    downloads: PathBuf,
    jobs: mpsc::Receiver<Job>,
    back: mpsc::Sender<Msg>,
    current: Arc<Mutex<Option<u64>>>,
) {
    let fs: RemoteFs = match client.sftp() {
        Ok(fs) => fs,
        Err(e) => {
            let _ = back.send(Msg::Listed("?".into(), Err(e.to_string())));
            return;
        }
    };
    let home = fs.home().ok();
    let start = match start {
        Some(s) if s.starts_with('/') => s,
        Some(s) if s == "~" || s.starts_with("~/") => match &home {
            Some(h) => format!("{h}{}", &s[1..]),
            None => "/".into(),
        },
        _ => home.unwrap_or_else(|| "/".into()),
    };
    let list = |dir: String| {
        let r = fs.list(&dir).map_err(|e: SshError| e.to_string());
        let dir = fs.canonicalize(&dir).unwrap_or(dir);
        Msg::Listed(dir, r)
    };
    if back.send(list(start)).is_err() {
        return;
    }
    while let Ok(job) = jobs.recv() {
        let msg = match job {
            Job::List(dir) => list(dir),
            Job::Delete { path, dir, folder } => {
                let name = crate::sftp::remote_name(&path).to_string();
                // Symlinks are listed as links, never as folders: removing
                // one never touches what it points to.
                let r = if folder {
                    fs.remove_all(&path)
                } else {
                    fs.remove_file(&path)
                };
                let _ = back.send(list(dir));
                Msg::Status(match r {
                    Ok(()) => format!("已删除 {name}"),
                    Err(e) => format!("删除 {name} 失败：{e}"),
                })
            }
            Job::Rename { from, to, dir } => {
                let r = if fs.stat(&to).ok().flatten().is_some() {
                    Err(format!("{} 已存在", crate::sftp::remote_name(&to)))
                } else {
                    fs.rename(&from, &to).map_err(|e| e.to_string())
                };
                let _ = back.send(list(dir));
                Msg::Status(match r {
                    Ok(()) => format!("已重命名为 {}", crate::sftp::remote_name(&to)),
                    Err(e) => format!("重命名失败：{e}"),
                })
            }
            Job::Mkdir { path, dir } => {
                let r = fs.create_dir(&path);
                let _ = back.send(list(dir));
                Msg::Status(match r {
                    Ok(()) => format!("已新建文件夹 {}", crate::sftp::remote_name(&path)),
                    Err(e) => format!("新建文件夹失败：{e}"),
                })
            }
            Job::Preview(path) => {
                let r = fs
                    .read_head(
                        &path,
                        if is_image(&path) {
                            IMAGE_PREVIEW_BYTES
                        } else {
                            PREVIEW_BYTES
                        },
                    )
                    .map_err(|e| e.to_string());
                Msg::Previewed(path, r)
            }
            Job::Download(path) => {
                let name = crate::sftp::remote_name(&path).to_string();
                let Some(name) = crate::sftp::local_name(&name) else {
                    let _ = back.send(Msg::Status(format!("下载不了：文件名 {name:?} 不正常")));
                    continue;
                };
                let _ = std::fs::create_dir_all(&downloads);
                let target = unique_local_path(&downloads, &name);
                let transfer =
                    crate::transfers::begin(format!("下载 {name} ← {}", client.host().alias));
                *current.lock().unwrap() = Some(transfer.id());
                let mut last = Instant::now();
                let back_p = back.clone();
                let r = fs.download(&path, &target, &mut |p| {
                    let go_on = transfer.update(p.done, p.total);
                    if go_on && last.elapsed() >= Duration::from_millis(300) {
                        last = Instant::now();
                        let _ = back_p.send(Msg::Status(format!(
                            "下载 {name}（x 取消）：{}",
                            transfer.progress_text(p.total)
                        )));
                    }
                    go_on
                });
                *current.lock().unwrap() = None;
                drop(transfer);
                match r {
                    Ok(n) => Msg::Downloaded(
                        target.clone(),
                        format!(
                            "已下载 {}（{}，o 显示）到 {}",
                            target
                                .file_name()
                                .map_or(name.clone(), |f| f.to_string_lossy().into_owned()),
                            human_bytes(n as f64),
                            downloads.display()
                        ),
                    ),
                    Err(SshError::Cancelled) => Msg::Status(format!("已取消下载 {name}")),
                    Err(e) => Msg::Status(format!("下载 {name} 失败：{e}")),
                }
            }
        };
        if back.send(msg).is_err() {
            return;
        }
    }
}

impl Transport for FileBrowserPane {
    fn kind(&self) -> TransportKind {
        TransportKind::Other(format!("files:{}", self.host))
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

    fn e(name: &str, kind: EntryKind, size: u64) -> RemoteEntry {
        RemoteEntry {
            name: name.into(),
            path: format!("/srv/{name}"),
            kind,
            size,
            modified: Some(SystemTime::now() - Duration::from_secs(7200)),
            mode: Some(0o644),
            owner: None,
            group: None,
        }
    }

    fn browser() -> Browser {
        let (mut b, job) = Browser::new("/srv");
        assert_eq!(job, Job::List("/srv".into()));
        b.listed(
            "/srv".into(),
            Ok(vec![
                e("app", EntryKind::Dir, 0),
                e(".env", EntryKind::File, 10),
                e("notes.txt", EntryKind::File, 2048),
                e("run.sh", EntryKind::File, 99),
            ]),
        );
        b
    }

    #[test]
    fn directory_from_window_title() {
        assert_eq!(
            dir_from_title("root@vm: ~/demo-files").as_deref(),
            Some("~/demo-files")
        );
        assert_eq!(
            dir_from_title("me@box:/srv/app").as_deref(),
            Some("/srv/app")
        );
        assert_eq!(dir_from_title("me@box: ~").as_deref(), Some("~"));
        assert_eq!(dir_from_title("vim notes.txt"), None);
        assert_eq!(dir_from_title("me@box: htop"), None);
    }

    #[test]
    fn images_are_sent_once_and_placed_every_frame() {
        assert!(is_image("/srv/a.PNG") && is_image("x.jpeg") && !is_image("notes.txt"));
        let mut b = Browser::default();
        b.listed("/srv".into(), Ok(vec![e("cat.png", EntryKind::File, 3)]));
        b.previewed("/srv/cat.png".into(), vec![1, 2, 3], 80);
        let size = WindowSize::cells(80, 24);
        let first = b.render(size);
        assert!(first.contains("a=t,f=100,i="), "transmitted");
        assert!(first.contains("a=p,i="), "placed");
        let second = b.render(size);
        assert!(!second.contains("a=t,"), "not sent twice");
        assert!(second.contains("a=p,i=") && second.starts_with("\x1b_Ga=d,d=a"));
        // Moving away drops it.
        b.key(Key::Down, 10);
        b.listed("/srv".into(), Ok(vec![]));
        assert!(!b.render(size).contains("a=p,"));
        // Chunked: big payloads split, last chunk m=0.
        let t = kitty_transmit(9, &vec![7u8; 10_000]);
        assert_eq!(t.matches("\x1b_G").count(), 4);
        assert!(t.contains("m=0;"));
    }

    #[test]
    fn delete_rename_and_new_folder_prompts() {
        let mut b = Browser::default();
        b.listed(
            "/srv".into(),
            Ok(vec![
                e("app", EntryKind::Dir, 0),
                e("notes.txt", EntryKind::File, 5),
            ]),
        );
        b.key(Key::Down, 10);
        // Delete asks first; anything but y cancels.
        b.key(Key::Delete, 10);
        assert!(matches!(b.prompt, Some(Prompt::Delete { .. })));
        assert_eq!(b.prompt_input(b"n"), None);
        assert!(b.prompt.is_none());
        b.key(Key::Delete, 10);
        assert_eq!(
            b.prompt_input(b"y"),
            Some(Job::Delete {
                path: "/srv/notes.txt".into(),
                dir: "/srv".into(),
                folder: false
            })
        );
        // Rename starts from the old name; backspace, UTF-8, Enter.
        b.key(Key::Rename, 10);
        assert_eq!(b.prompt_input("\x7f\x7f\x7f说明".as_bytes()), None);
        assert!(b.render(WindowSize::cells(80, 10)).contains("notes.说明"));
        assert_eq!(
            b.prompt_input(b"\r"),
            Some(Job::Rename {
                from: "/srv/notes.txt".into(),
                to: "/srv/notes.说明".into(),
                dir: "/srv".into()
            })
        );
        // New folder; arrow keys are ignored, Esc cancels, / is refused.
        b.key(Key::NewFolder, 10);
        assert_eq!(b.prompt_input(b"a/b\x1b[A"), None);
        assert!(matches!(&b.prompt, Some(Prompt::Mkdir { input }) if input == "a/b"));
        assert_eq!(b.prompt_input(b"\r"), None);
        assert!(b.status.contains('/'), "{}", b.status);
        assert_eq!(b.prompt_input(&[0x1b]), None);
        assert!(b.prompt.is_none());
        b.key(Key::NewFolder, 10);
        assert_eq!(
            b.prompt_input("新建\r".as_bytes()),
            Some(Job::Mkdir {
                path: "/srv/新建".into(),
                dir: "/srv".into()
            })
        );
        assert_eq!(
            parse_keys(b"\x1b[3~DRn"),
            vec![Key::Delete, Key::Delete, Key::Rename, Key::NewFolder]
        );
    }

    #[test]
    fn keys_are_decoded() {
        assert_eq!(
            parse_keys(b"\x1b[A\x1bOBjk\r\x7f.dq\x1b[5~\x1b[1;5C"),
            vec![
                Key::Up,
                Key::Down,
                Key::Down,
                Key::Up,
                Key::Open,
                Key::Back,
                Key::ToggleHidden,
                Key::Download,
                Key::Quit,
                Key::PageUp,
            ]
        );
        assert_eq!(parse_keys(b"\x1b"), vec![Key::Quit]);
    }

    #[test]
    fn navigation_and_jobs() {
        let mut b = browser();
        assert_eq!(b.visible().len(), 3, "hidden files are hidden by default");
        assert_eq!(b.key(Key::Open, 10).0, Some(Job::List("/srv/app".into())));
        b.key(Key::Down, 10);
        assert_eq!(
            b.key(Key::Open, 10).0,
            Some(Job::Preview("/srv/notes.txt".into()))
        );
        assert_eq!(
            b.key(Key::Download, 10).0,
            Some(Job::Download("/srv/notes.txt".into()))
        );
        b.key(Key::ToggleHidden, 10);
        assert_eq!(b.current().unwrap().name, "notes.txt", "selection kept");
        b.key(Key::Bottom, 10);
        assert_eq!(b.current().unwrap().name, "run.sh");
        b.key(Key::Down, 10);
        assert_eq!(b.current().unwrap().name, "run.sh", "stops at the end");
        assert_eq!(b.key(Key::Back, 10).0, Some(Job::List("/".into())));
        // Coming back up selects the folder we came from.
        b.listed(
            "/".into(),
            Ok(vec![
                e("etc", EntryKind::Dir, 0),
                e("srv", EntryKind::Dir, 0),
            ]),
        );
        assert_eq!(b.current().unwrap().name, "srv");
        assert_eq!(b.key(Key::Back, 10).0, None, "already at /");
        assert!(b.key(Key::Quit, 10).1);
    }

    #[test]
    fn render_fits_and_shows_entries() {
        let mut b = browser();
        b.preview = Some(("/srv/notes.txt".into(), preview_lines(b"hello\nworld", 40)));
        for cols in [24u16, 40, 100] {
            let f = b.render(WindowSize::cells(cols, 12));
            assert!(f.contains("app/"));
            assert_eq!(f.matches("\r\n").count(), 11);
            for line in f.split("\r\n") {
                // Drop kitty graphics commands (APC … ST).
                let mut line = line.to_string();
                while let Some(a) = line.find("\x1b_") {
                    let end = line[a..].find("\x1b\\").map_or(line.len(), |e| a + e + 2);
                    line.replace_range(a..end, "");
                }
                let plain: String = {
                    let mut s = String::new();
                    let mut esc = false;
                    for c in line.chars() {
                        if esc {
                            esc = !c.is_ascii_alphabetic();
                        } else if c == '\x1b' {
                            esc = true;
                        } else {
                            s.push(c);
                        }
                    }
                    s
                };
                assert!(plain.width() <= cols as usize, "{cols}: {plain:?}");
            }
        }
        let f = b.render(WindowSize::cells(80, 12));
        assert!(f.contains("2小时前") && f.contains("2.0K") && f.contains("world"));
    }

    #[test]
    fn typing_a_long_name_shows_its_end_and_leaves_the_cursor_there() {
        let mut b = browser();
        b.prompt = Some(Prompt::Mkdir {
            input: "很长的文件夹名字".repeat(5) + "结尾",
        });
        let f = b.render(WindowSize::cells(40, 12));
        let foot = f.rsplit("\r\n").next().unwrap();
        assert!(foot.contains("结尾\x1b[7m \x1b[0m"), "{foot:?}");
        assert!(foot.ends_with("\x1b[12;40H"), "{foot:?}");
        b.prompt = Some(Prompt::Mkdir {
            input: "资料".into(),
        });
        let f = b.render(WindowSize::cells(80, 12));
        // Colors don't count as text: the whole hint fits.
        assert!(f.contains("Enter 确定 · Esc 取消"));
        assert!(f.ends_with("\x1b[12;18H"), "{f:?}");
    }

    #[test]
    fn previews_and_download_names() {
        assert_eq!(preview_lines(b"a\tb\nc", 80), vec!["a    b", "c"]);
        assert!(preview_lines(b"\x00\x01", 80)[0].contains("二进制"));
        let dir = std::env::temp_dir().join(format!("ss-dl-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        assert_eq!(unique_local_path(&dir, "a.txt"), dir.join("a.txt"));
        std::fs::write(dir.join("a.txt"), "").unwrap();
        assert_eq!(unique_local_path(&dir, "a.txt"), dir.join("a (1).txt"));
        assert_eq!(unique_local_path(&dir, "README"), dir.join("README"));
        std::fs::remove_dir_all(&dir).ok();
    }
}
