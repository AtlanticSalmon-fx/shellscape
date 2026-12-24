//! Shared command history: every command that finishes in any pane, tab,
//! window or SSH session, kept in one file and searchable from the history
//! palette (Cmd+R / Ctrl+Shift+R). Picking one types it at the prompt.
//!
//! Commands typed with a leading space are not recorded (the shells'
//! `HISTIGNORESPACE` habit).

use std::io::Write;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::palette::Item;

/// Entries kept in memory and offered in the palette.
const KEEP: usize = 5000;
/// The file is rewritten without duplicates once it grows past this.
const COMPACT_AT: usize = 20_000;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Entry {
    pub cmd: String,
    pub cwd: Option<String>,
    /// SSH destination, `None` for local.
    pub host: Option<String>,
    pub exit: Option<i32>,
    /// Unix seconds.
    pub time: u64,
}

#[derive(Debug, Default)]
pub struct History {
    /// Oldest first.
    entries: Vec<Entry>,
    path: Option<PathBuf>,
    /// Lines in the file (for compaction).
    lines: usize,
}

/// `$SHELLSCAPE_STATE_DIR/history.jsonl`, else the platform state dir.
/// Scripted runs only record when the variable is set.
fn path() -> Option<PathBuf> {
    crate::restore::path().map(|p| p.with_file_name("history.jsonl"))
}

impl History {
    pub fn load() -> Self {
        let path = path();
        let text = path
            .as_ref()
            .and_then(|p| std::fs::read_to_string(p).ok())
            .unwrap_or_default();
        let mut h = Self::from_lines(&text);
        h.path = path;
        log::info!("history: {} commands", h.len());
        h
    }

    fn from_lines(text: &str) -> Self {
        let mut entries: Vec<Entry> = Vec::new();
        let mut lines = 0;
        for line in text.lines() {
            lines += 1;
            if let Ok(e) = serde_json::from_str::<Entry>(line) {
                entries.push(e);
            }
        }
        let mut h = Self {
            entries,
            path: None,
            lines,
        };
        h.dedupe();
        h
    }

    /// Keep only the newest copy of each command (same host), and at most
    /// [`KEEP`] of them.
    fn dedupe(&mut self) {
        let mut seen = std::collections::HashSet::new();
        let mut kept: Vec<Entry> = self
            .entries
            .drain(..)
            .rev()
            .filter(|e| seen.insert((e.cmd.clone(), e.host.clone())))
            .take(KEEP)
            .collect();
        kept.reverse();
        self.entries = kept;
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Record a finished command. Returns whether it was kept.
    pub fn add(
        &mut self,
        cmd: &str,
        cwd: Option<String>,
        host: Option<String>,
        exit: Option<i32>,
    ) -> bool {
        if cmd.starts_with(' ') || cmd.trim().is_empty() {
            return false;
        }
        // Nothing a person typed: keys, not text, when put at the prompt.
        if cmd.contains(|c: char| c.is_control() && !matches!(c, '\n' | '\t')) {
            return false;
        }
        let entry = Entry {
            cmd: cmd.trim_end().to_owned(),
            cwd,
            host,
            exit,
            time: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |d| d.as_secs()),
        };
        self.entries
            .retain(|e| !(e.cmd == entry.cmd && e.host == entry.host));
        self.entries.push(entry.clone());
        if self.entries.len() > KEEP {
            self.entries.remove(0);
        }
        self.append(&entry);
        true
    }

    fn append(&mut self, entry: &Entry) {
        let Some(path) = &self.path else { return };
        let result = (|| -> std::io::Result<()> {
            if let Some(dir) = path.parent() {
                std::fs::create_dir_all(dir)?;
            }
            if self.lines >= COMPACT_AT {
                let mut text = String::new();
                for e in &self.entries {
                    text.push_str(&serde_json::to_string(e)?);
                    text.push('\n');
                }
                let tmp = path.with_extension("jsonl.tmp");
                let _ = std::fs::remove_file(&tmp);
                private(std::fs::OpenOptions::new().write(true).create_new(true))
                    .open(&tmp)?
                    .write_all(text.as_bytes())?;
                std::fs::rename(&tmp, path)?;
                self.lines = self.entries.len();
                return Ok(());
            }
            let mut f =
                private(std::fs::OpenOptions::new().create(true).append(true)).open(path)?;
            writeln!(f, "{}", serde_json::to_string(entry)?)?;
            self.lines += 1;
            Ok(())
        })();
        if let Err(e) = result {
            log::warn!("history {}: {e}", path.display());
        }
    }

    /// Palette rows, best first when the query is empty: commands run in
    /// `cwd` (on the same host), newest first, then everything else newest
    /// first. Ids are `hist:<index>`.
    pub fn items(&self, cwd: Option<&str>, host: Option<&str>) -> Vec<Item> {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        let here =
            |e: &Entry| e.host.as_deref() == host && cwd.is_some() && e.cwd.as_deref() == cwd;
        let mut order: Vec<usize> = (0..self.entries.len()).rev().collect();
        order.sort_by_key(|&i| !here(&self.entries[i]));
        order
            .into_iter()
            .map(|i| {
                let e = &self.entries[i];
                let place = match (&e.host, &e.cwd) {
                    (Some(h), Some(d)) => format!("{h}:{}", short_dir(d)),
                    (Some(h), None) => h.clone(),
                    (None, Some(d)) => short_dir(d),
                    (None, None) => String::new(),
                };
                let failed = if e.exit.is_some_and(|c| c != 0) {
                    "✗ "
                } else {
                    ""
                };
                Item {
                    id: format!("hist:{i}"),
                    label: e.cmd.lines().next().unwrap_or_default().to_owned(),
                    keywords: format!(
                        "{} {}",
                        e.cwd.as_deref().unwrap_or(""),
                        e.host.as_deref().unwrap_or("")
                    ),
                    hint: Some(format!(
                        "{failed}{place} · {}",
                        ago(now.saturating_sub(e.time))
                    )),
                }
            })
            .collect()
    }

    /// The rest of the newest command that starts with `typed` (one line,
    /// longer than it): first among commands run in `cwd` on the same host,
    /// then any. For inline suggestions.
    pub fn suggest(&self, typed: &str, cwd: Option<&str>, host: Option<&str>) -> Option<&str> {
        if typed.trim().is_empty() {
            return None;
        }
        let fits = |e: &&Entry| {
            e.cmd.len() > typed.len() && e.cmd.starts_with(typed) && !e.cmd.contains('\n')
        };
        let newest = || self.entries.iter().rev().filter(fits);
        let here = newest()
            .find(|e| e.host.as_deref() == host && cwd.is_some() && e.cwd.as_deref() == cwd);
        let entry = here.or_else(|| newest().find(|e| e.host.as_deref() == host))?;
        Some(&entry.cmd[typed.len()..])
    }

    /// The command behind a palette id.
    pub fn command(&self, id: &str) -> Option<&str> {
        let i: usize = id.strip_prefix("hist:")?.parse().ok()?;
        self.entries.get(i).map(|e| e.cmd.as_str())
    }
}

/// Last two components of a directory, `~` for home.
fn short_dir(d: &str) -> String {
    let home = std::env::var("HOME").unwrap_or_default();
    let d = if !home.is_empty() && d.starts_with(&home) {
        format!("~{}", &d[home.len()..])
    } else {
        d.to_owned()
    };
    let parts: Vec<&str> = d.split('/').filter(|p| !p.is_empty()).collect();
    if parts.len() <= 2 {
        d
    } else {
        format!("…/{}", parts[parts.len() - 2..].join("/"))
    }
}

fn ago(secs: u64) -> String {
    match secs {
        0..60 => "刚才".into(),
        60..3600 => format!("{} 分钟前", secs / 60),
        3600..86400 => format!("{} 小时前", secs / 3600),
        _ => format!("{} 天前", secs / 86400),
    }
}

/// Commands may hold passwords: a new history file is for its user only.
fn private(options: &mut std::fs::OpenOptions) -> &mut std::fs::OpenOptions {
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(options, 0o600);
    options
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(cmd: &str, cwd: &str, host: Option<&str>, time: u64) -> String {
        serde_json::to_string(&Entry {
            cmd: cmd.into(),
            cwd: Some(cwd.into()),
            host: host.map(Into::into),
            exit: Some(0),
            time,
        })
        .unwrap()
    }

    #[test]
    fn newest_copy_wins_and_bad_lines_are_skipped() {
        let text = [
            entry("ls", "/a", None, 1),
            "not json".into(),
            entry("make", "/b", None, 2),
            entry("ls", "/c", None, 3),
            entry("ls", "/c", Some("web"), 4),
        ]
        .join("\n");
        let h = History::from_lines(&text);
        assert_eq!(h.len(), 3);
        let cmds: Vec<_> = h
            .entries
            .iter()
            .map(|e| (e.cmd.as_str(), e.cwd.as_deref()))
            .collect();
        assert_eq!(
            cmds,
            vec![("make", Some("/b")), ("ls", Some("/c")), ("ls", Some("/c"))]
        );
    }

    #[test]
    fn same_directory_comes_first() {
        let text = [
            entry("cargo test", "/proj", None, 1),
            entry("ls", "/tmp", None, 2),
            entry("git status", "/proj", None, 3),
            entry("uptime", "/proj", Some("web"), 4),
        ]
        .join("\n");
        let h = History::from_lines(&text);
        let labels: Vec<_> = h
            .items(Some("/proj"), None)
            .into_iter()
            .map(|i| i.label)
            .collect();
        assert_eq!(labels, vec!["git status", "cargo test", "uptime", "ls"]);
        let remote: Vec<_> = h
            .items(Some("/proj"), Some("web"))
            .into_iter()
            .map(|i| i.label)
            .collect();
        assert_eq!(remote[0], "uptime");
        assert_eq!(h.command("hist:0"), Some("cargo test"));
        assert_eq!(h.command("hist:9"), None);
    }

    #[test]
    fn adding_skips_private_and_moves_repeats_to_the_end() {
        let mut h = History::default();
        assert!(h.add("ls", None, None, Some(0)));
        assert!(h.add("make", None, None, Some(2)));
        assert!(!h.add(" secret --token x", None, None, Some(0)));
        assert!(!h.add("   ", None, None, None));
        assert!(h.add("ls", None, None, Some(0)));
        let cmds: Vec<_> = h.entries.iter().map(|e| e.cmd.as_str()).collect();
        assert_eq!(cmds, vec!["make", "ls"]);
        let items = h.items(None, None);
        assert!(
            items[1].hint.as_deref().unwrap().starts_with("✗ "),
            "{:?}",
            items[1].hint
        );
    }

    #[test]
    fn suggests_the_rest_of_a_matching_command() {
        let text = [
            entry("git status", "/proj", None, 1),
            entry("git stash pop", "/other", None, 2),
            entry("git stash list", "/proj", Some("web"), 3),
        ]
        .join("\n");
        let h = History::from_lines(&text);
        assert_eq!(h.suggest("git st", Some("/proj"), None), Some("atus"));
        assert_eq!(h.suggest("git st", Some("/tmp"), None), Some("ash pop"));
        assert_eq!(h.suggest("git st", None, Some("web")), Some("ash list"));
        assert_eq!(
            h.suggest("git status", Some("/proj"), None),
            None,
            "nothing left"
        );
        assert_eq!(h.suggest("", Some("/proj"), None), None);
        assert_eq!(h.suggest("ls", Some("/proj"), None), None);
    }

    #[test]
    fn writes_and_reads_back() {
        let dir = std::env::temp_dir().join(format!("shellscape-hist-{}", std::process::id()));
        let mut h = History {
            path: Some(dir.join("history.jsonl")),
            ..Default::default()
        };
        h.add("echo one", Some("/x".into()), None, Some(0));
        h.add("echo two", None, Some("web".into()), Some(1));
        let text = std::fs::read_to_string(dir.join("history.jsonl")).unwrap();
        let back = History::from_lines(&text);
        assert_eq!(back.entries, h.entries);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn only_typed_text_is_kept_and_only_for_the_user() {
        let dir = std::env::temp_dir().join(format!("ss-history-{}", std::process::id()));
        let path = dir.join("history.jsonl");
        let mut h = History {
            path: Some(path.clone()),
            ..History::from_lines("")
        };
        assert!(!h.add("ls\x03evil", None, None, None));
        assert!(!h.add("ls \u{9b}201~", None, None, None));
        assert!(h.add("for i in 1; do\n\techo\ndone", None, None, None));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = |p| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode(&path), 0o600);
            h.lines = COMPACT_AT;
            assert!(h.add("ls", None, None, None));
            assert_eq!(mode(&path), 0o600);
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
