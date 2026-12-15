//! Automatic shell integration: make the shell emit OSC 133 marks without
//! the user editing their rc files.
//!
//! * zsh: point `ZDOTDIR` at a bootstrap `.zshenv` that restores the user's
//!   `ZDOTDIR`, sources their `.zshenv`, then loads our script.
//! * fish: prepend a data dir whose `fish/vendor_conf.d` loads our script.
//! * PowerShell: run the script after the profile via `-EncodedCommand`
//!   (inline commands aren't subject to the execution policy), keeping the
//!   session open with `-NoExit`.
//! * bash: no reliable hook; the script is installed and can be sourced from
//!   `~/.bashrc` via `$SHELLSCAPE_SHELL_DIR`.

use std::io;
use std::path::{Path, PathBuf};

use portable_pty::CommandBuilder;

const ZSH_SCRIPT: &str = include_str!("../shell/shellscape.zsh");
const ZSH_BOOTSTRAP: &str = include_str!("../shell/zsh/.zshenv");
const FISH_SCRIPT: &str = include_str!("../shell/shellscape.fish");
const BASH_SCRIPT: &str = include_str!("../shell/shellscape.bash");
const PWSH_SCRIPT: &str = include_str!("../shell/shellscape.ps1");

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShellKind {
    Zsh,
    Fish,
    Bash,
    /// `pwsh` or Windows PowerShell.
    PowerShell,
    Other,
}

pub fn shell_kind(program: &str) -> ShellKind {
    let name = Path::new(program)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(program)
        .trim_start_matches('-');
    let lower = name.to_ascii_lowercase();
    let name = lower.strip_suffix(".exe").unwrap_or(&lower);
    match name {
        "zsh" => ShellKind::Zsh,
        "fish" => ShellKind::Fish,
        "bash" => ShellKind::Bash,
        "pwsh" | "powershell" => ShellKind::PowerShell,
        _ => ShellKind::Other,
    }
}

/// Write the scripts to a per-user directory and return it.
fn install() -> io::Result<PathBuf> {
    let user = std::env::var("USER")
        .or_else(|_| std::env::var("USERNAME"))
        .unwrap_or_else(|_| "user".into());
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
    std::fs::write(dir.join("shellscape.ps1"), PWSH_SCRIPT)?;
    Ok(dir)
}

/// Configure `cmd` so `shell` loads the integration. `own_args` is
/// whether the user gave the shell arguments (then PowerShell is left
/// alone: we'd have to add ours). Failures only disable integration; the
/// shell still starts.
pub fn apply(cmd: &mut CommandBuilder, shell: &str, own_args: bool) {
    let kind = shell_kind(shell);
    if kind == ShellKind::Other {
        return;
    }
    if kind == ShellKind::PowerShell {
        if !own_args {
            cmd.args(["-NoLogo", "-NoExit", "-EncodedCommand"]);
            cmd.arg(encode_command(PWSH_SCRIPT));
        }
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
        ShellKind::Bash | ShellKind::PowerShell | ShellKind::Other => {}
    }
}

/// PowerShell's `-EncodedCommand`: base64 of the UTF-16LE text.
pub fn encode_command(script: &str) -> String {
    let bytes: Vec<u8> = script.encode_utf16().flat_map(u16::to_le_bytes).collect();
    base64(&bytes)
}

fn base64(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let b = [
            chunk[0],
            chunk.get(1).copied().unwrap_or(0),
            chunk.get(2).copied().unwrap_or(0),
        ];
        let n = (b[0] as u32) << 16 | (b[1] as u32) << 8 | b[2] as u32;
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(T[(n >> (18 - 6 * i)) as usize & 63] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encoded_command_is_utf16le_base64() {
        assert_eq!(base64(b"Man"), "TWFu");
        assert_eq!(base64(b"Ma"), "TWE=");
        assert_eq!(base64(b"M"), "TQ==");
        // "ab" in UTF-16LE is 61 00 62 00.
        assert_eq!(encode_command("ab"), "YQBiAA==");
    }

    #[test]
    fn detects_shells() {
        assert_eq!(shell_kind("/bin/zsh"), ShellKind::Zsh);
        assert_eq!(shell_kind("-zsh"), ShellKind::Zsh);
        assert_eq!(shell_kind("/opt/homebrew/bin/fish"), ShellKind::Fish);
        assert_eq!(shell_kind("bash"), ShellKind::Bash);
        assert_eq!(shell_kind("/bin/sh"), ShellKind::Other);
        assert_eq!(
            shell_kind(r"C:\Program Files\PowerShell\7\pwsh.exe"),
            if cfg!(windows) {
                ShellKind::PowerShell
            } else {
                // `\` isn't a separator on Unix; the whole string is the name.
                ShellKind::Other
            }
        );
        assert_eq!(shell_kind("powershell.exe"), ShellKind::PowerShell);
        assert_eq!(shell_kind("PWSH"), ShellKind::PowerShell);
    }
}
