//! Cmd+click (Ctrl+click elsewhere) on links: decide whether what
//! [`shellscape_core::link_at`] found is something we can open, and open it
//! with the system's default handler.

use std::path::{Path, PathBuf};

use shellscape_core::{LinkHit, LinkTarget, ScreenSnapshot, link_at};
use winit::keyboard::ModifiersState;

/// Something that can be opened.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Openable {
    Url(String),
    /// An existing local file or directory.
    File(PathBuf),
}

impl Openable {
    /// For menus and copying.
    pub fn text(&self) -> String {
        match self {
            Openable::Url(u) => u.clone(),
            Openable::File(p) => p.display().to_string(),
        }
    }
}

/// The modifier that turns text into links under the pointer: Cmd on
/// macOS, Ctrl elsewhere (as in iTerm2, VS Code, Windows Terminal).
pub fn modifier_held(mods: ModifiersState) -> bool {
    if cfg!(target_os = "macos") {
        mods.super_key()
    } else {
        mods.control_key()
    }
}

/// The openable link at a viewport cell. `cwd` resolves relative paths;
/// `remote` panes only get URLs (their paths are on the server).
pub fn find(
    snap: &ScreenSnapshot,
    row: u16,
    col: u16,
    cwd: Option<&str>,
    remote: bool,
) -> Option<(LinkHit, Openable)> {
    let hit = link_at(snap, row, col)?;
    let open = resolve(&hit.target, cwd, remote)?;
    Some((hit, open))
}

pub fn resolve(target: &LinkTarget, cwd: Option<&str>, remote: bool) -> Option<Openable> {
    match target {
        LinkTarget::Url(u) => Some(Openable::Url(u.clone())),
        LinkTarget::Path { .. } if remote => None,
        LinkTarget::Path { path, .. } => {
            let home = std::env::home_dir();
            existing(path, cwd.map(Path::new), home.as_deref()).map(Openable::File)
        }
    }
}

/// `path` as an existing file: `~` expanded, relative to `cwd`. Also tries
/// without the `a/` `b/` prefixes of `git diff`.
fn existing(path: &str, cwd: Option<&Path>, home: Option<&Path>) -> Option<PathBuf> {
    let full = |p: &str| -> Option<PathBuf> {
        let pb = if p == "~" {
            home?.to_path_buf()
        } else if let Some(rest) = p.strip_prefix("~/") {
            home?.join(rest)
        } else if Path::new(p).is_absolute() {
            PathBuf::from(p)
        } else {
            cwd?.join(p)
        };
        pb.exists().then_some(pb)
    };
    full(path).or_else(|| {
        path.strip_prefix("a/")
            .or_else(|| path.strip_prefix("b/"))
            .and_then(full)
    })
}

/// Hand it to the system (`open`, `xdg-open`, `start`). Under a scripted
/// test run, only log it.
pub fn open(target: &Openable) {
    let arg = match target {
        Openable::Url(u) => u.clone(),
        Openable::File(p) => p.display().to_string(),
    };
    if std::env::var_os("SHELLSCAPE_SCRIPT").is_some() {
        log::info!("open link (scripted, not opened): {arg}");
        return;
    }
    log::info!("open link: {arg}");
    let mut cmd = if cfg!(target_os = "macos") {
        std::process::Command::new("open")
    } else if cfg!(target_os = "windows") {
        let mut c = std::process::Command::new("cmd");
        c.args(["/C", "start", ""]);
        c
    } else {
        std::process::Command::new("xdg-open")
    };
    cmd.arg(&arg);
    match cmd.spawn() {
        // Reap it in the background so it doesn't linger as a zombie.
        Ok(mut child) => {
            std::thread::spawn(move || child.wait());
        }
        Err(e) => log::warn!("open {arg}: {e}"),
    }
}

/// Underline the link's cells.
pub fn underline(snap: &mut ScreenSnapshot, hit: &LinkHit) {
    let cols = snap.cols as usize;
    for &(r, a, b) in &hit.spans {
        for c in a..b {
            if let Some(cell) = snap.cells.get_mut(r as usize * cols + c as usize) {
                cell.flags.underline = true;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_resolve_against_cwd_and_home() {
        let dir = std::env::temp_dir().join(format!("shellscape-links-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(dir.join("src/main.rs"), "").unwrap();
        let cwd = Some(dir.as_path());
        assert_eq!(
            existing("src/main.rs", cwd, None),
            Some(dir.join("src/main.rs"))
        );
        assert_eq!(
            existing("b/src/main.rs", cwd, None),
            Some(dir.join("src/main.rs"))
        );
        assert_eq!(existing("nope.rs", cwd, None), None);
        assert_eq!(existing("~/src", None, cwd), Some(dir.join("src")));
        assert_eq!(existing("src/main.rs", None, None), None, "no cwd");
        let abs = dir.join("src/main.rs").display().to_string();
        assert!(existing(&abs, None, None).is_some());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn remote_panes_only_open_urls() {
        // An absolute directory that exists on every platform.
        let dir = std::env::temp_dir();
        let path = LinkTarget::Path {
            path: dir.display().to_string(),
            line: None,
            col: None,
        };
        assert_eq!(resolve(&path, None, true), None);
        assert_eq!(resolve(&path, None, false), Some(Openable::File(dir)));
        let url = LinkTarget::Url("https://example.com".into());
        assert!(resolve(&url, None, true).is_some());
    }
}
