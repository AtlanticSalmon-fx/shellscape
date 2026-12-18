//! Path suggestions at the prompt: when history has nothing, the gray
//! inline hint completes the file or directory name being typed, like
//! fish does. Local panes only (an SSH pane's paths are on the server).
//!
//! Only arguments are completed, never the command name, and only when
//! the completion is certain: a single match, or the part every match
//! shares.

use std::cell::RefCell;
use std::path::{Path, PathBuf};

/// Directory entries looked at, at most (huge directories stay fast).
const MAX_ENTRIES: usize = 5000;

/// Commands whose arguments are directories.
const DIR_COMMANDS: &[&str] = &["cd", "pushd", "rmdir", "z"];

/// The rest of the path being typed at the end of `typed`, relative to
/// `cwd`. `None` when there's nothing certain to add.
pub fn suggest(typed: &str, cwd: &Path, home: Option<&Path>) -> Option<String> {
    if typed.ends_with(char::is_whitespace) {
        return None;
    }
    let (command, word) = split_last_word(typed)?;
    if word.is_empty()
        || word.starts_with('-')
        || word.contains(['"', '\'', '$', '`', '*', '?', '=', '|', ';', '&', '<', '>'])
    {
        return None;
    }
    let raw = unescape(word);
    let (dir_part, prefix) = match raw.rfind('/') {
        Some(i) => (&raw[..=i], &raw[i + 1..]),
        None => ("", raw.as_str()),
    };
    if prefix.is_empty() {
        return None;
    }
    let dir = resolve_dir(dir_part, cwd, home)?;
    let dirs_only = DIR_COMMANDS.contains(&command);
    let mut matches: Vec<(String, bool)> = Vec::new();
    for entry in std::fs::read_dir(&dir).ok()?.take(MAX_ENTRIES).flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        if !name.starts_with(prefix) || (name.starts_with('.') && !prefix.starts_with('.')) {
            continue;
        }
        // Follows symlinks, so a link to a directory counts as one.
        let is_dir = entry.path().is_dir();
        if dirs_only && !is_dir {
            continue;
        }
        matches.push((name.to_owned(), is_dir));
    }
    let rest = match matches.as_slice() {
        [] => return None,
        [(name, is_dir)] => {
            let mut s = name[prefix.len()..].to_owned();
            if *is_dir {
                s.push('/');
            }
            s
        }
        _ => {
            let shared = common_prefix(matches.iter().map(|(n, _)| n.as_str()));
            shared[prefix.len()..].to_owned()
        }
    };
    (!rest.is_empty()).then(|| escape(&rest))
}

/// The first word (the command) and the word being typed, if the cursor
/// is past the command.
fn split_last_word(typed: &str) -> Option<(&str, &str)> {
    let command = typed.split_whitespace().next()?;
    // The last space that isn't escaped with a backslash.
    let bytes = typed.as_bytes();
    let start = (0..bytes.len())
        .rev()
        .find(|&i| bytes[i] == b' ' && (i == 0 || bytes[i - 1] != b'\\'))?;
    Some((command, &typed[start + 1..]))
}

fn resolve_dir(dir_part: &str, cwd: &Path, home: Option<&Path>) -> Option<PathBuf> {
    let p = if dir_part.is_empty() {
        cwd.to_path_buf()
    } else if dir_part == "~/" {
        home?.to_path_buf()
    } else if let Some(rest) = dir_part.strip_prefix("~/") {
        home?.join(rest)
    } else if Path::new(dir_part).is_absolute() {
        PathBuf::from(dir_part)
    } else {
        cwd.join(dir_part)
    };
    Some(p)
}

fn common_prefix<'a>(mut names: impl Iterator<Item = &'a str>) -> &'a str {
    let first = names.next().unwrap_or("");
    let mut len = first.len();
    for n in names {
        len = first
            .char_indices()
            .zip(n.chars())
            .take_while(|((_, a), b)| a == b)
            .last()
            .map_or(0, |((i, c), _)| i + c.len_utf8())
            .min(len);
    }
    &first[..len]
}

fn unescape(word: &str) -> String {
    let mut out = String::new();
    let mut chars = word.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            if let Some(n) = chars.next() {
                out.push(n);
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// Backslash-escape what the shell would split or expand.
fn escape(s: &str) -> String {
    let mut out = String::new();
    for c in s.chars() {
        if c.is_whitespace() || "\\'\"$`!*?[](){}<>|&;#~".contains(c) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// Remembers the last answer: the hint is asked for on every redraw,
/// and listing a directory each frame would be wasteful.
#[derive(Default)]
pub struct Cache(RefCell<Option<Answer>>);

/// (typed, cwd) and the hint for them.
type Answer = ((String, PathBuf), Option<String>);

impl Cache {
    pub fn suggest(&self, typed: &str, cwd: &Path) -> Option<String> {
        let key = (typed.to_owned(), cwd.to_path_buf());
        if let Some((k, v)) = &*self.0.borrow()
            && *k == key
        {
            return v.clone();
        }
        let home = dirs::home_dir();
        let v = suggest(typed, cwd, home.as_deref());
        *self.0.borrow_mut() = Some((key, v.clone()));
        v
    }

    /// Forget the last answer (the directory may have changed).
    pub fn clear(&self) {
        self.0.borrow_mut().take();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tree(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("shellscape-complete-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        for d in ["src", "scripts", "my docs", ".git"] {
            std::fs::create_dir_all(dir.join(d)).unwrap();
        }
        for f in [
            "README.md",
            "Cargo.toml",
            "Cargo.lock",
            "src/main.rs",
            "my docs/notes.txt",
        ] {
            std::fs::write(dir.join(f), "").unwrap();
        }
        dir
    }

    #[test]
    fn completes_files_and_directories() {
        let d = tree("files");
        let s = |t: &str| suggest(t, &d, None);
        assert_eq!(s("cat REA").as_deref(), Some("DME.md"));
        assert_eq!(s("vim sr").as_deref(), Some("c/"));
        assert_eq!(s("vim src/ma").as_deref(), Some("in.rs"));
        // Two matches: only what they share.
        assert_eq!(s("cat Car").as_deref(), Some("go."));
        assert_eq!(s("cat Cargo.").as_deref(), None);
        // Spaces are escaped, and an escaped path keeps completing.
        assert_eq!(s("cd my").as_deref(), Some("\\ docs/"));
        assert_eq!(s("cat my\\ docs/no").as_deref(), Some("tes.txt"));
        // Paths are typed with `/` (Windows accepts it too; a `\` here
        // is an escape).
        let abs = format!("cat {}/READ", d.display().to_string().replace('\\', "/"));
        assert_eq!(s(&abs).as_deref(), Some("ME.md"));
        std::fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn stays_quiet_when_unsure() {
        let d = tree("quiet");
        let s = |t: &str| suggest(t, &d, None);
        assert_eq!(s("REA"), None, "command names aren't paths");
        assert_eq!(s("cat "), None);
        assert_eq!(s("ls -l"), None, "options");
        assert_eq!(s("echo $HO"), None);
        assert_eq!(s("cat nothing"), None);
        assert_eq!(
            s("cat .g").as_deref(),
            Some("it/"),
            "hidden only when asked"
        );
        // cd only offers directories: "src" and "scripts" share just "s".
        assert_eq!(s("cd s"), None);
        assert_eq!(s("cd R"), None, "README.md is a file");
        std::fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn home_paths() {
        let d = tree("home");
        assert_eq!(
            suggest("ls ~/sr", Path::new("/"), Some(&d)).as_deref(),
            Some("c/")
        );
        std::fs::remove_dir_all(d).unwrap();
    }
}
