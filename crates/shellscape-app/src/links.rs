//! Cmd+click (Ctrl+click elsewhere) on links: decide whether what
//! [`shellscape_core::link_at`] found is something we can open, and open it
//! with the system's default handler.

use std::ffi::OsStr;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;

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
        LinkTarget::Url(u) => allowed(u).then(|| Openable::Url(u.clone())),
        LinkTarget::Path { .. } if remote => None,
        LinkTarget::Path { path, .. } => {
            let home = std::env::home_dir();
            existing(path, cwd.map(Path::new), home.as_deref()).map(Openable::File)
        }
    }
}

/// Schemes worth opening from terminal output. The system has handlers for
/// many more, some of which do things right away.
const SCHEMES: &[&str] = &[
    "http",
    "https",
    "ftp",
    "mailto",
    "vscode",
    "vscode-insiders",
    "cursor",
    "zed",
];

fn allowed(url: &str) -> bool {
    !url.contains(char::is_control)
        && url
            .split_once(':')
            .is_some_and(|(s, _)| SCHEMES.iter().any(|ok| s.eq_ignore_ascii_case(ok)))
}

/// A Windows network path (`\\server\share`). Even looking whether it
/// exists sends the user's credentials to that server.
pub fn on_network(path: &Path) -> bool {
    cfg!(windows) && {
        let p = path.as_os_str().to_string_lossy();
        p.starts_with(['/', '\\']) && p[1..].starts_with(['/', '\\'])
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
        (!on_network(&pb) && pb.exists()).then_some(pb)
    };
    full(path).or_else(|| {
        path.strip_prefix("a/")
            .or_else(|| path.strip_prefix("b/"))
            .and_then(full)
    })
}

/// Hand it to the system. A file that would run rather than be shown is
/// only pointed out in its folder. Under a scripted test run, only log it.
pub fn open(target: &Openable) {
    let text = target.text();
    if std::env::var_os("SHELLSCAPE_SCRIPT").is_some() {
        log::info!("open link (scripted, not opened): {text}");
        return;
    }
    log::info!("open link: {text}");
    let result = match target {
        Openable::Url(u) => system_open(OsStr::new(u)),
        Openable::File(p) if runs(p) => reveal(p),
        Openable::File(p) => open_file(p),
    };
    if let Err(e) = result {
        log::warn!("open {text}: {e}");
    }
}

/// Open a file or folder with the system's default app.
pub fn open_file(path: &Path) -> io::Result<()> {
    system_open(path.as_os_str())
}

/// Show a file in its folder.
pub fn reveal(path: &Path) -> io::Result<()> {
    if cfg!(target_os = "macos") {
        return spawn(Command::new("open").arg("-R").arg(path));
    }
    system_open(path.parent().unwrap_or(path).as_os_str())
}

/// Whether opening this file runs what is in it.
pub fn runs(path: &Path) -> bool {
    const RUN: &[&str] = if cfg!(target_os = "macos") {
        &[
            "app",
            "command",
            "tool",
            "terminal",
            "workflow",
            "action",
            "scpt",
            "applescript",
            "pkg",
            "mpkg",
            "dmg",
            "jar",
            "inetloc",
            "fileloc",
            "webloc",
            "prefpane",
            "shortcut",
        ]
    } else if cfg!(windows) {
        &[
            "exe",
            "com",
            "bat",
            "cmd",
            "pif",
            "scr",
            "cpl",
            "msi",
            "msp",
            "msc",
            "hta",
            "js",
            "jse",
            "vbs",
            "vbe",
            "wsf",
            "wsh",
            "ps1",
            "psm1",
            "psc1",
            "lnk",
            "url",
            "scf",
            "reg",
            "inf",
            "jar",
            "chm",
            "hlp",
            "gadget",
            "application",
            "appref-ms",
            "appx",
            "msix",
            "appinstaller",
            "library-ms",
            "search-ms",
            "settingcontent-ms",
            "diagcab",
            "xll",
            "iso",
            "img",
            "vhd",
            "vhdx",
            "py",
            "pyw",
        ]
    } else {
        &["desktop", "appimage", "run", "jar"]
    };
    // Windows ignores dots and spaces at the end of a name.
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    let name = name.trim_end_matches(['.', ' ']);
    if let Some((_, ext)) = name.rsplit_once('.') {
        // Except for app bundles, a folder is just a folder.
        return RUN.contains(&ext) && (cfg!(target_os = "macos") || !path.is_dir());
    }
    // macOS runs programs without an extension in Terminal, as may some
    // Linux desktops.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        path.metadata()
            .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    }
    #[cfg(not(unix))]
    false
}

#[cfg(not(windows))]
fn system_open(what: &OsStr) -> io::Result<()> {
    let opener = if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    spawn(Command::new(opener).arg(what))
}

/// Not through `cmd /C start`, which reads `&` and `%` in a link as its own.
#[cfg(windows)]
fn system_open(what: &OsStr) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use std::ptr::{null, null_mut};
    use windows_sys::Win32::UI::Shell::ShellExecuteW;
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

    let what: Vec<u16> = what.encode_wide().chain([0]).collect();
    // SAFETY: `what` ends in a NUL and outlives the call; the other
    // pointers may be null.
    let r = unsafe {
        ShellExecuteW(
            null_mut(),
            null(),
            what.as_ptr(),
            null(),
            null(),
            SW_SHOWNORMAL,
        )
    };
    // Up to 32 is an error code.
    if r as usize > 32 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

fn spawn(cmd: &mut Command) -> io::Result<()> {
    let mut child = cmd.spawn()?;
    // Reap it in the background so it doesn't linger as a zombie.
    std::thread::spawn(move || child.wait());
    Ok(())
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

    #[test]
    fn only_known_schemes_open() {
        for ok in ["https://a.b/?x=1&y=2", "HTTP://a", "mailto:a@b.c"] {
            assert!(allowed(ok), "{ok}");
        }
        for bad in [
            "ms-settings:x",
            "smb://host/x",
            "file:/x",
            "x",
            "",
            "https://a\nb",
        ] {
            assert!(!allowed(bad), "{bad:?}");
        }
    }

    #[test]
    fn programs_are_shown_not_run() {
        let bad = if cfg!(target_os = "macos") {
            ["x.command", "Y.APP", "a.b.terminal"]
        } else if cfg!(windows) {
            ["x.bat", "Y.EXE", "x.lnk. "]
        } else {
            ["x.desktop", "Y.AppImage", "x.run"]
        };
        for name in bad {
            assert!(runs(Path::new(name)), "{name}");
        }
        for name in ["notes.md", "main.rs", "photo.png", "README"] {
            assert!(!runs(Path::new(name)), "{name}");
        }
    }

    #[test]
    fn network_paths() {
        assert_eq!(on_network(Path::new(r"\\host\share")), cfg!(windows));
        assert_eq!(on_network(Path::new("//host/share")), cfg!(windows));
        assert!(!on_network(Path::new("/etc/hosts")));
        assert!(!on_network(Path::new("")));
    }
}
