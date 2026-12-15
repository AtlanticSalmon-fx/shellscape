//! App shortcuts. On macOS they hang off Cmd; elsewhere off Ctrl+Shift
//! (plain Ctrl combinations belong to the shell). Matched on physical keys
//! because Option changes the character on macOS.

use shellscape_core::{Direction, SplitDir};
use winit::keyboard::{KeyCode, ModifiersState};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Paste,
    Copy,
    CopyLastOutput,
    Quit,
    /// Jump to the previous (`true`) or next prompt.
    JumpPrompt(bool),
    ToggleFoldLast,
    ToggleFoldAll,
    NewTab,
    ClosePane,
    Split(SplitDir),
    FocusPane(Direction),
    /// Previous (-1) or next (1) tab.
    CycleTab(isize),
    /// Tab by 0-based index.
    SelectTab(usize),
    /// Open the find bar (or keep it open).
    Find,
    /// Next match towards older (`true`) or newer output.
    FindStep(bool),
}

/// The action for a key press, if it is a shortcut.
pub fn action(key: KeyCode, mods: ModifiersState, mac: bool) -> Option<Action> {
    // `extra` is the second modifier: Shift on macOS (Cmd+Shift+…), Alt
    // elsewhere (Shift is already part of Ctrl+Shift).
    let (held, extra) = if mac {
        (mods.super_key(), mods.shift_key())
    } else {
        (mods.control_key() && mods.shift_key(), mods.alt_key())
    };
    if !held {
        return None;
    }
    let alt = mods.alt_key();
    use KeyCode::*;
    Some(match key {
        KeyV => Action::Paste,
        KeyC if alt => Action::CopyLastOutput,
        KeyC => Action::Copy,
        KeyQ if mac => Action::Quit,
        KeyF if alt && mac && extra => Action::ToggleFoldAll,
        KeyF if alt => Action::ToggleFoldLast,
        KeyF => Action::Find,
        KeyG => Action::FindStep(!extra),
        KeyT => Action::NewTab,
        KeyW => Action::ClosePane,
        KeyD if extra => Action::Split(SplitDir::Down),
        KeyD => Action::Split(SplitDir::Right),
        ArrowUp if alt => Action::FocusPane(Direction::Up),
        ArrowDown if alt => Action::FocusPane(Direction::Down),
        ArrowLeft if alt => Action::FocusPane(Direction::Left),
        ArrowRight if alt => Action::FocusPane(Direction::Right),
        ArrowUp => Action::JumpPrompt(true),
        ArrowDown => Action::JumpPrompt(false),
        BracketLeft => Action::CycleTab(-1),
        BracketRight => Action::CycleTab(1),
        Digit1 => Action::SelectTab(0),
        Digit2 => Action::SelectTab(1),
        Digit3 => Action::SelectTab(2),
        Digit4 => Action::SelectTab(3),
        Digit5 => Action::SelectTab(4),
        Digit6 => Action::SelectTab(5),
        Digit7 => Action::SelectTab(6),
        Digit8 => Action::SelectTab(7),
        Digit9 => Action::SelectTab(8),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const CMD: ModifiersState = ModifiersState::SUPER;
    const OPT: ModifiersState = ModifiersState::ALT;
    const SHIFT: ModifiersState = ModifiersState::SHIFT;
    const CTRL: ModifiersState = ModifiersState::CONTROL;

    #[test]
    fn mac_shortcuts() {
        let a = |k, m| action(k, m, true);
        assert_eq!(a(KeyCode::KeyT, CMD), Some(Action::NewTab));
        assert_eq!(a(KeyCode::KeyD, CMD), Some(Action::Split(SplitDir::Right)));
        assert_eq!(
            a(KeyCode::KeyD, CMD | SHIFT),
            Some(Action::Split(SplitDir::Down))
        );
        assert_eq!(
            a(KeyCode::ArrowLeft, CMD | OPT),
            Some(Action::FocusPane(Direction::Left))
        );
        assert_eq!(a(KeyCode::ArrowUp, CMD), Some(Action::JumpPrompt(true)));
        assert_eq!(a(KeyCode::Digit3, CMD), Some(Action::SelectTab(2)));
        assert_eq!(
            a(KeyCode::BracketRight, CMD | SHIFT),
            Some(Action::CycleTab(1))
        );
        assert_eq!(a(KeyCode::KeyF, CMD | OPT), Some(Action::ToggleFoldLast));
        assert_eq!(
            a(KeyCode::KeyF, CMD | OPT | SHIFT),
            Some(Action::ToggleFoldAll)
        );
        assert_eq!(a(KeyCode::KeyC, CMD | OPT), Some(Action::CopyLastOutput));
        assert_eq!(a(KeyCode::KeyF, CMD), Some(Action::Find));
        assert_eq!(a(KeyCode::KeyG, CMD), Some(Action::FindStep(true)));
        assert_eq!(a(KeyCode::KeyG, CMD | SHIFT), Some(Action::FindStep(false)));
        assert_eq!(a(KeyCode::KeyT, CTRL), None, "Ctrl+T goes to the shell");
    }

    #[test]
    fn other_platforms_use_ctrl_shift() {
        let a = |k, m| action(k, m, false);
        let cs = CTRL | SHIFT;
        assert_eq!(a(KeyCode::KeyT, cs), Some(Action::NewTab));
        assert_eq!(a(KeyCode::KeyT, CTRL), None);
        assert_eq!(a(KeyCode::KeyD, cs), Some(Action::Split(SplitDir::Right)));
        assert_eq!(
            a(KeyCode::KeyD, cs | OPT),
            Some(Action::Split(SplitDir::Down))
        );
        assert_eq!(a(KeyCode::KeyQ, cs), None);
        assert_eq!(a(KeyCode::KeyF, cs | OPT), Some(Action::ToggleFoldLast));
        assert_eq!(a(KeyCode::KeyF, cs), Some(Action::Find));
    }
}
