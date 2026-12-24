//! Scripted UI runs for testing without a person (or OS automation
//! permissions) at the keyboard.
//!
//! `SHELLSCAPE_SCRIPT="split-right; type:cd /tmp\n; new-tab; dump"` makes
//! the app perform those steps one by one after start-up, as if the
//! shortcuts had been pressed. `dump` logs the layout (panes, rectangles,
//! grid sizes, directories) so a test can check it; screenshots show the
//! rest.

use std::time::Duration;

use shellscape_core::{Direction, SplitDir};

use crate::shortcuts::Action;

/// Pause between steps, so each one gets drawn.
pub const STEP_DELAY: Duration = Duration::from_millis(700);

#[derive(Debug, Clone, PartialEq)]
pub enum Step {
    Action(Action),
    /// Send text to the focused shell (`\n` = Enter).
    Type(String),
    /// Resize the window (logical pixels).
    Resize(u32, u32),
    Wait(Duration),
    /// Unfinished input method text, as if composing (empty = cancelled).
    Compose(String),
    /// Text the input method finished.
    Commit(String),
    /// Log the current layout.
    Dump,
    /// Panic on purpose (tests the crash report).
    Crash,
    /// Open the find bar and type into it.
    Find(String),
    /// Toggle regex mode in the find bar.
    FindRegex,
    /// Close the find bar.
    FindClose,
    /// Run context-menu item `id` as if row `row` of the focused pane had
    /// been right-clicked (native menus are modal, so tests skip them).
    Context {
        row: u16,
        id: String,
    },
    /// Pretend a file was dropped on the window.
    Drop(String),
    /// Type into the open command palette.
    PaletteQuery(String),
    /// Run the palette's selected command.
    PaletteRun,
    /// A key in the open palette: ±1 = ↑/↓, ±2 = ←/→, 0 = space.
    PaletteKey(i8),
    /// Take the inline history suggestion (as → does).
    AcceptSuggestion,
    /// Open an SSH tab (like the 连接 menu).
    Ssh(String),
    /// Preview a file from the focused pane (like right-click → 预览).
    Preview(String),
    /// Type into the open table's filter.
    TableText(String),
    /// A key in the open table (`down`, `tab`, `enter`, `esc`, …).
    TableKey(crate::table::TableKey),
    /// A key on the open settings page (`down`, `right`, `tab`, `enter`,
    /// `esc`, or a combination like `cmd+shift+k` while recording).
    SettingsKey(crate::settings_page::PageKey),
    /// A key, or typed text (`market-type:`), for the plugin market page.
    MarketKey(crate::market_page::PageKey),
    /// Left click on a cell (`col x row`) of the focused pane.
    Click(u16, u16),
    /// Move the pointer over a cell (`col x row`) of the focused pane.
    Hover(u16, u16),
    /// A key for the completion menu (`down`, `up`, `enter`, `esc`, …).
    CompletionKey(crate::complete_menu::Key),
    /// Click the server sidebar (`times` = 2 is a double click).
    SidebarClick {
        line: SidebarLine,
        times: u8,
    },
    /// Log the right-click menu of a sidebar host (empty = the sidebar
    /// itself), without showing it.
    SidebarMenu(String),
    /// Hover the link at a cell of the focused pane as if Cmd were held
    /// (underlined, logged), and with `open` click it.
    Link {
        row: u16,
        col: u16,
        open: bool,
    },
}

/// Where on the sidebar a scripted click lands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SidebarLine {
    Title,
    Plus,
    Row(usize),
}

pub fn parse(script: &str) -> Result<Vec<Step>, String> {
    script
        .split(';')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(parse_step)
        .collect()
}

pub fn parse_step(s: &str) -> Result<Step, String> {
    let (name, arg) = match s.split_once(':') {
        Some((n, a)) => (n.trim(), Some(a)),
        None => (s, None),
    };
    let bad = || format!("bad script step: {s:?}");
    let num = |a: Option<&str>| a.and_then(|a| a.trim().parse::<u64>().ok()).ok_or_else(bad);
    Ok(match name {
        "split-right" => Step::Action(Action::Split(SplitDir::Right)),
        "split-down" => Step::Action(Action::Split(SplitDir::Down)),
        "new-tab" => Step::Action(Action::NewTab),
        "close" => Step::Action(Action::ClosePane),
        "focus-left" => Step::Action(Action::FocusPane(Direction::Left)),
        "focus-right" => Step::Action(Action::FocusPane(Direction::Right)),
        "focus-up" => Step::Action(Action::FocusPane(Direction::Up)),
        "focus-down" => Step::Action(Action::FocusPane(Direction::Down)),
        "next-tab" => Step::Action(Action::CycleTab(1)),
        "prev-tab" => Step::Action(Action::CycleTab(-1)),
        "tab" => Step::Action(Action::SelectTab(num(arg)?.saturating_sub(1) as usize)),
        "fold" => Step::Action(Action::ToggleFoldLast),
        "fold-all" => Step::Action(Action::ToggleFoldAll),
        "quit" => Step::Action(Action::Quit),
        "copy" => Step::Action(Action::Copy),
        "paste" => Step::Action(Action::Paste),
        "copy-last-output" => Step::Action(Action::CopyLastOutput),
        "prev-prompt" => Step::Action(Action::JumpPrompt(true)),
        "next-prompt" => Step::Action(Action::JumpPrompt(false)),
        "type" => Step::Type(arg.ok_or_else(bad)?.replace("\\n", "\r")),
        "compose" => Step::Compose(arg.unwrap_or_default().to_owned()),
        "commit" => Step::Commit(arg.ok_or_else(bad)?.to_owned()),
        "wait" => Step::Wait(Duration::from_millis(num(arg)?)),
        "resize" => {
            let (w, h) = arg.and_then(|a| a.trim().split_once('x')).ok_or_else(bad)?;
            Step::Resize(w.parse().map_err(|_| bad())?, h.parse().map_err(|_| bad())?)
        }
        "dump" => Step::Dump,
        "crash" => Step::Crash,
        "find" => Step::Find(arg.ok_or_else(bad)?.to_owned()),
        "find-open" => Step::Action(Action::Find),
        "find-next" => Step::Action(Action::FindStep(true)),
        "find-prev" => Step::Action(Action::FindStep(false)),
        "find-regex" => Step::FindRegex,
        "find-close" => Step::FindClose,
        "palette" => Step::Action(Action::OpenPalette),
        "history" => Step::Action(Action::History),
        "settings" => Step::Action(Action::Settings),
        "settings-key" => Step::SettingsKey(
            crate::settings_page::PageKey::parse(arg.ok_or_else(bad)?).ok_or_else(bad)?,
        ),
        "market" => Step::Action(Action::Market),
        "market-key" => Step::MarketKey(
            crate::market_page::PageKey::parse(arg.ok_or_else(bad)?).ok_or_else(bad)?,
        ),
        "market-type" => Step::MarketKey(crate::market_page::PageKey::Text(
            arg.ok_or_else(bad)?.to_owned(),
        )),
        "welcome" => Step::Action(Action::Welcome),
        "sidebar" => Step::Action(Action::ToggleSidebar),
        // `sidebar-click:3` = list line 3 (from 0), `:title`, `:+`; a
        // second number after a comma clicks that many times (2 = double).
        "sidebar-click" => {
            let a = arg.ok_or_else(bad)?.trim();
            let (line, times) = match a.split_once(',') {
                Some((l, n)) => (l.trim(), n.trim().parse().map_err(|_| bad())?),
                None => (a, 1),
            };
            let line = match line {
                "title" => SidebarLine::Title,
                "+" => SidebarLine::Plus,
                n => SidebarLine::Row(n.parse().map_err(|_| bad())?),
            };
            Step::SidebarClick { line, times }
        }
        "sidebar-menu" => Step::SidebarMenu(arg.unwrap_or_default().trim().to_owned()),
        "guide" => Step::Action(Action::Guide),
        "palette-key" => Step::PaletteKey(match arg.map(str::trim) {
            Some("up") => -1,
            Some("down" | "tab") => 1,
            Some("left") => -2,
            Some("right") => 2,
            Some("space") => 0,
            _ => return Err(bad()),
        }),
        "palette-query" => Step::PaletteQuery(arg.unwrap_or_default().to_owned()),
        "palette-run" => Step::PaletteRun,
        "accept-suggestion" => Step::AcceptSuggestion,
        "ctx" => {
            let (row, id) = arg.and_then(|a| a.split_once(':')).ok_or_else(bad)?;
            Step::Context {
                row: row.trim().parse().map_err(|_| bad())?,
                id: id.trim().to_owned(),
            }
        }
        "drop" => Step::Drop(arg.ok_or_else(bad)?.to_owned()),
        // Any keybinding action by its config name, e.g. `action:clear`.
        "action" => Step::Action(
            crate::shortcuts::action_by_name(arg.ok_or_else(bad)?.trim()).ok_or_else(bad)?,
        ),
        "ssh" => Step::Ssh(
            arg.map(str::trim)
                .filter(|a| !a.is_empty())
                .ok_or_else(bad)?
                .to_owned(),
        ),
        "preview" => Step::Preview(
            arg.map(str::trim)
                .filter(|a| !a.is_empty())
                .ok_or_else(bad)?
                .to_owned(),
        ),
        "table" => Step::Action(Action::ToggleTable),
        "table-filter" => Step::TableText(arg.ok_or_else(bad)?.to_owned()),
        "table-key" => Step::TableKey(
            crate::table::TableKey::parse(arg.ok_or_else(bad)?.trim()).ok_or_else(bad)?,
        ),
        "completion-key" => Step::CompletionKey(
            crate::complete_menu::Key::parse(arg.ok_or_else(bad)?.trim()).ok_or_else(bad)?,
        ),
        "click" | "hover" => {
            let (c, r) = arg.and_then(|a| a.trim().split_once('x')).ok_or_else(bad)?;
            let (c, r) = (c.parse().map_err(|_| bad())?, r.parse().map_err(|_| bad())?);
            if name == "click" {
                Step::Click(c, r)
            } else {
                Step::Hover(c, r)
            }
        }
        "link" | "link-open" => {
            let (row, col) = arg.and_then(|a| a.split_once(',')).ok_or_else(bad)?;
            Step::Link {
                row: row.trim().parse().map_err(|_| bad())?,
                col: col.trim().parse().map_err(|_| bad())?,
                open: name == "link-open",
            }
        }
        _ => return Err(bad()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_steps() {
        let steps =
            parse("split-right; type:cd /tmp\\n ;tab:2; resize:800x600; wait:50; dump;").unwrap();
        assert_eq!(
            steps,
            vec![
                Step::Action(Action::Split(SplitDir::Right)),
                Step::Type("cd /tmp\r".into()),
                Step::Action(Action::SelectTab(1)),
                Step::Resize(800, 600),
                Step::Wait(Duration::from_millis(50)),
                Step::Dump,
            ]
        );
        assert!(parse("explode").is_err());
        assert_eq!(
            parse("ctx:3:ctx-rerun; drop:/tmp/a b; link-open:2,14").unwrap(),
            vec![
                Step::Context {
                    row: 3,
                    id: "ctx-rerun".into()
                },
                Step::Drop("/tmp/a b".into()),
                Step::Link {
                    row: 2,
                    col: 14,
                    open: true
                },
            ]
        );
        assert_eq!(
            parse("action:clear").unwrap(),
            vec![Step::Action(Action::ClearScrollback)]
        );
        assert!(parse("action:explode").is_err());
        assert_eq!(
            parse("compose:ni hao; commit:你好; compose").unwrap(),
            vec![
                Step::Compose("ni hao".into()),
                Step::Commit("你好".into()),
                Step::Compose(String::new()),
            ]
        );
        assert_eq!(
            parse("ssh:me@web:2222").unwrap(),
            vec![Step::Ssh("me@web:2222".into())]
        );
        assert!(parse("ssh:").is_err());
        assert_eq!(
            parse("table; table-filter:vim; table-key:down; click:3x1").unwrap(),
            vec![
                Step::Action(Action::ToggleTable),
                Step::TableText("vim".into()),
                Step::TableKey(crate::table::TableKey::Down),
                Step::Click(3, 1),
            ]
        );
        assert!(parse("table-key:fly").is_err());
        assert_eq!(
            parse("sidebar; sidebar-click:2,2; sidebar-click:+; sidebar-menu:web").unwrap(),
            vec![
                Step::Action(Action::ToggleSidebar),
                Step::SidebarClick {
                    line: SidebarLine::Row(2),
                    times: 2
                },
                Step::SidebarClick {
                    line: SidebarLine::Plus,
                    times: 1
                },
                Step::SidebarMenu("web".into()),
            ]
        );
        assert!(parse("sidebar-click:x").is_err());
    }
}
