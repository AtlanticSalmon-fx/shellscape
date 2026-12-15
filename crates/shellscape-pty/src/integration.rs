//! Automatic shell integration: make the shell emit OSC 133 marks without
//! the user editing their rc files.
//!
//! * zsh: point `ZDOTDIR` at a bootstrap `.zshenv` that restores the user's
//!   `ZDOTDIR`, sources their `.zshenv`, then loads our script.
//! * fish: prepend a data dir whose `fish/vendor_conf.d` loads our script.
//! * bash: no reliable hook; the script is installed and can be sourced from
//!   `~/.bashrc` via `$SHELLSCAPE_SHELL_DIR`.

use std::io;
use std::path::{Path, PathBuf};

use portable_pty::CommandBuilder;

const ZSH_SCRIPT: &str = include_str!("../shell/shellscape.zsh");
const ZSH_BOOTSTRAP: &str = include_str!("../shell/zsh/.zshenv");
const FISH_SCRIPT: &str = include_str!("../shell/shellscape.fish");
const BASH_SCRIPT: &str = include_str!("../shell/shellscape.bash");

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShellKind {
    Zsh,
    Fish,
    Bash,
    Other,
}

pub fn shell_kind(program: &str) -> ShellKind {
    let name = Path::new(program)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(program)
        .trim_start_matches('-');
    match name {
        "zsh" => ShellKind::Zsh,
        "fish" => ShellKind::Fish,
        "bash" => ShellKind::Bash,
        _ => ShellKind::Other,
    }
}

/// Write the scripts to a per-user directory and return it.
fn install() -> io::Result<PathBuf> {
    let user = std::env::var("USER").unwrap_or_else(|_| "user".into());
    let dir = std::env::temp_dir()
        .join(format!("shellscape-{user}"))
        .join("shell");
    std::fs::create_dir_all(dir.join("zsh"))?;
    std::fs::create_dir_all(dir.join("fish-data/fish/vendor_conf.d"))?;
    std::fs::write(dir.join("shellscape.zsh"), ZSH_SCRIPT)?;
    std::fs::write(dir.join("zsh/.zshenv"), ZSH_BOOTSTRAP)?;
    std::fs::write(dir.join("shellscape.fish"), FISH_SCRIPT)?;
    std::fs::write(
        dir.join("fish-data/fish/vendor_conf.d/shellscape.fish"),
        FISH_SCRIPT,
    )?;
    std::fs::write(dir.join("shellscape.bash"), BASH_SCRIPT)?;
    Ok(dir)
}

/// Configure `cmd` so `shell` loads the integration. Failures only disable
/// integration; the shell still starts.
pub fn apply(cmd: &mut CommandBuilder, shell: &str) {
    let kind = shell_kind(shell);
    if kind == ShellKind::Other {
        return;
    }
    let dir = match install() {
        Ok(d) => d,
        Err(_) => return,
    };
    cmd.env("SHELLSCAPE_SHELL_DIR", &dir);
    match kind {
        ShellKind::Zsh => {
            if let Some(orig) = std::env::var_os("ZDOTDIR") {
                cmd.env("SHELLSCAPE_ORIG_ZDOTDIR", orig);
            }
            cmd.env("ZDOTDIR", dir.join("zsh"));
        }
        ShellKind::Fish => {
            let existing = std::env::var("XDG_DATA_DIRS")
                .unwrap_or_else(|_| "/usr/local/share:/usr/share".into());
            let data = dir.join("fish-data");
            cmd.env("XDG_DATA_DIRS", format!("{}:{existing}", data.display()));
        }
        ShellKind::Bash | ShellKind::Other => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_shells() {
        assert_eq!(shell_kind("/bin/zsh"), ShellKind::Zsh);
        assert_eq!(shell_kind("-zsh"), ShellKind::Zsh);
        assert_eq!(shell_kind("/opt/homebrew/bin/fish"), ShellKind::Fish);
        assert_eq!(shell_kind("bash"), ShellKind::Bash);
        assert_eq!(shell_kind("/bin/sh"), ShellKind::Other);
    }
}
