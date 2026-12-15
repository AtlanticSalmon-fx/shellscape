//! First-launch onboarding: a short tour shown once in the command
//! palette, so it looks like the rest of the app and goes away with Esc.
//! Each row either does the thing (split, run `ls -la`, open the config)
//! or explains a habit (Cmd+click, → for suggestions), with its shortcut.
//! It can be opened again from the palette or 显示 > 新手引导.

use std::path::PathBuf;

use crate::palette::Item;
use crate::shortcuts::{Action, Keymap};

/// Placeholder shown above the tour.
pub const PLACEHOLDER: &str = "欢迎使用 Shellscape！↑↓ 选择，回车试一下，Esc 关闭";

/// What a tour row does when chosen (ids are `welcome:<name>`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    /// Type `ls -la` and run it, to show the table view.
    TryTable,
    /// Reopen the palette filtered to SSH hosts.
    Ssh,
    /// Open the config file in the default editor.
    Config,
    /// A tip; choosing it just closes the tour.
    Tip,
}

pub fn step(id: &str) -> Option<Step> {
    Some(match id.strip_prefix("welcome:")? {
        "ls" => Step::TryTable,
        "ssh" => Step::Ssh,
        "config" => Step::Config,
        _ => Step::Tip,
    })
}

/// The tour rows. Shortcut hints follow the user's keybindings.
pub fn items(keys: &Keymap) -> Vec<Item> {
    let link_mod = if cfg!(target_os = "macos") {
        "Cmd"
    } else {
        "Ctrl"
    };
    let row = |id: &str, label: String, hint: Option<String>| Item {
        id: id.to_owned(),
        label,
        keywords: String::new(),
        hint,
    };
    vec![
        row(
            "palette",
            "命令面板：所有功能都能在这里搜到".into(),
            keys.accelerator(Action::OpenPalette),
        ),
        row(
            "welcome:ls",
            "试试表格：运行 ls -la，输出可以排序、筛选、点击".into(),
            keys.accelerator(Action::ToggleTable),
        ),
        row(
            "history",
            "历史命令：所有标签页、窗口和 SSH 共享，可搜索".into(),
            keys.accelerator(Action::History),
        ),
        row(
            "welcome:suggest",
            "输入时的灰色提示来自历史命令，按 → 接受".into(),
            Some("→".into()),
        ),
        row(
            "split-right",
            "分屏：左右或上下分开，各自独立".into(),
            keys.accelerator(Action::Split(shellscape_core::SplitDir::Right)),
        ),
        row(
            "welcome:ssh",
            "连接服务器：读取 ~/.ssh/config，远程也能看文件和监控".into(),
            None,
        ),
        row(
            "welcome:links",
            format!("按住 {link_mod} 点击输出里的网址或 文件:行号 直接打开"),
            Some(format!("{link_mod}+点击")),
        ),
        row(
            "welcome:config",
            "打开配置文件：字体、主题、快捷键，保存即生效".into(),
            None,
        ),
    ]
}

/// Where we remember that the tour was shown: next to the saved session.
fn marker() -> Option<PathBuf> {
    crate::restore::path().map(|p| p.with_file_name("welcomed"))
}

/// `true` the first time it is called on this machine (and from then on
/// remembers it). Scripted runs only get the tour with
/// `SHELLSCAPE_WELCOME=1`, so it never swallows a test's keystrokes.
pub fn first_launch() -> bool {
    let scripted = std::env::var_os("SHELLSCAPE_SCRIPT").is_some();
    if scripted && std::env::var_os("SHELLSCAPE_WELCOME").is_none() {
        return false;
    }
    let Some(path) = marker() else { return false };
    if path.exists() {
        return false;
    }
    let write = || -> std::io::Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::write(&path, b"")
    };
    if let Err(e) = write() {
        // Better to skip the tour than to show it on every launch.
        log::warn!("{}: {e}", path.display());
        return false;
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keys() -> Keymap {
        Keymap::new(true, &Default::default(), &mut Vec::new())
    }

    #[test]
    fn rows_show_the_users_shortcuts() {
        let keys = keys();
        let items = items(&keys);
        let palette = items.iter().find(|i| i.id == "palette").unwrap();
        assert!(palette.hint.as_deref().unwrap().contains('P'));
        assert_eq!(palette.hint, keys.accelerator(Action::OpenPalette));
        let history = items.iter().find(|i| i.id == "history").unwrap();
        assert_eq!(history.hint.as_deref(), Some("Cmd+R"));
    }

    #[test]
    fn every_row_does_something() {
        for item in items(&keys()) {
            let known = step(&item.id).is_some() || crate::menu_model::action(&item.id).is_some();
            assert!(known, "{} does nothing", item.id);
        }
        assert_eq!(step("welcome:ls"), Some(Step::TryTable));
        assert_eq!(step("split-right"), None);
    }
}
