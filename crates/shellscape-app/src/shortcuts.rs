//! App shortcuts, as a keymap: built-in defaults plus `[keybindings]` from
//! the config. On macOS the defaults hang off Cmd; elsewhere off Ctrl+Shift
//! (plain Ctrl combinations belong to the shell). Matched on physical keys
//! because Option changes the character on macOS.

use std::collections::{BTreeMap, HashMap};

use shellscape_config::Binding;
use shellscape_core::{Direction, SplitDir};
use winit::keyboard::{KeyCode, ModifiersState};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Paste,
    Copy,
    /// Copy the selection if there is one, else send Ctrl+C (Windows).
    CopyOrInterrupt,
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
    /// Show the last recognised command output as a table, or close it.
    ToggleTable,
    /// Open the find bar (or keep it open).
    Find,
    /// Next match towards older (`true`) or newer output.
    FindStep(bool),
    OpenPalette,
    /// Search the shared command history.
    History,
    /// The settings page.
    Settings,
    /// The first-launch tour.
    Welcome,
    /// Guided forms for common commands (ssh, tar, docker run, git…).
    Guide,
    /// Clear the scrollback and screen above the cursor line.
    ClearScrollback,
    /// Font size: bigger (1), smaller (-1) or back to the config (0).
    FontSize(i8),
    /// Show or hide the server sidebar.
    ToggleSidebar,
    /// The plugin and theme market.
    Market,
}

/// Config names of the actions, for `[keybindings]`.
const NAMES: &[(&str, Action)] = &[
    ("paste", Action::Paste),
    ("copy", Action::Copy),
    ("copy-or-interrupt", Action::CopyOrInterrupt),
    ("copy-last-output", Action::CopyLastOutput),
    ("quit", Action::Quit),
    ("prompt-up", Action::JumpPrompt(true)),
    ("prompt-down", Action::JumpPrompt(false)),
    ("fold-last", Action::ToggleFoldLast),
    ("fold-all", Action::ToggleFoldAll),
    ("new-tab", Action::NewTab),
    ("close", Action::ClosePane),
    ("split-right", Action::Split(SplitDir::Right)),
    ("split-down", Action::Split(SplitDir::Down)),
    ("focus-left", Action::FocusPane(Direction::Left)),
    ("focus-right", Action::FocusPane(Direction::Right)),
    ("focus-up", Action::FocusPane(Direction::Up)),
    ("focus-down", Action::FocusPane(Direction::Down)),
    ("prev-tab", Action::CycleTab(-1)),
    ("next-tab", Action::CycleTab(1)),
    ("tab-1", Action::SelectTab(0)),
    ("tab-2", Action::SelectTab(1)),
    ("tab-3", Action::SelectTab(2)),
    ("tab-4", Action::SelectTab(3)),
    ("tab-5", Action::SelectTab(4)),
    ("tab-6", Action::SelectTab(5)),
    ("tab-7", Action::SelectTab(6)),
    ("tab-8", Action::SelectTab(7)),
    ("tab-9", Action::SelectTab(8)),
    ("find", Action::Find),
    ("table", Action::ToggleTable),
    ("find-next", Action::FindStep(true)),
    ("find-prev", Action::FindStep(false)),
    ("palette", Action::OpenPalette),
    ("history", Action::History),
    ("settings", Action::Settings),
    ("welcome", Action::Welcome),
    ("guide", Action::Guide),
    ("clear", Action::ClearScrollback),
    ("font-bigger", Action::FontSize(1)),
    ("font-smaller", Action::FontSize(-1)),
    ("font-reset", Action::FontSize(0)),
    ("sidebar", Action::ToggleSidebar),
    ("market", Action::Market),
];

pub fn action_name(action: Action) -> Option<&'static str> {
    NAMES.iter().find(|(_, a)| *a == action).map(|(n, _)| *n)
}

pub fn action_by_name(name: &str) -> Option<Action> {
    NAMES.iter().find(|(n, _)| *n == name).map(|(_, a)| *a)
}

/// What a bound key does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Bound {
    Action(Action),
    /// Text for the program, as if typed.
    Send(String),
}

/// A key plus the exact modifiers held with it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Combo {
    pub key: KeyCode,
    pub mods: Mods,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Mods {
    pub cmd: bool,
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
}

impl From<ModifiersState> for Mods {
    fn from(m: ModifiersState) -> Self {
        Self {
            cmd: m.super_key(),
            ctrl: m.control_key(),
            alt: m.alt_key(),
            shift: m.shift_key(),
        }
    }
}

/// Parse `"cmd+shift+d"`, `"ctrl+alt+left"`, `"cmd+["`.
pub fn parse_combo(s: &str) -> Result<Combo, String> {
    let mut mods = Mods::default();
    let lower = s.trim().to_ascii_lowercase();
    let parts: Vec<&str> = lower.split('+').map(str::trim).collect();
    let (key, modifiers) = parts
        .split_last()
        .filter(|(k, _)| !k.is_empty())
        .ok_or_else(|| format!("\"{s}\": no key"))?;
    for m in modifiers {
        match *m {
            "cmd" | "command" | "super" | "win" | "meta" => mods.cmd = true,
            "ctrl" | "control" => mods.ctrl = true,
            "alt" | "opt" | "option" => mods.alt = true,
            "shift" => mods.shift = true,
            other => return Err(format!("\"{s}\": unknown modifier \"{other}\"")),
        }
    }
    let key = key_code(key).ok_or_else(|| format!("\"{s}\": unknown key \"{key}\""))?;
    Ok(Combo { key, mods })
}

fn key_code(name: &str) -> Option<KeyCode> {
    use KeyCode::*;
    const LETTERS: [KeyCode; 26] = [
        KeyA, KeyB, KeyC, KeyD, KeyE, KeyF, KeyG, KeyH, KeyI, KeyJ, KeyK, KeyL, KeyM, KeyN, KeyO,
        KeyP, KeyQ, KeyR, KeyS, KeyT, KeyU, KeyV, KeyW, KeyX, KeyY, KeyZ,
    ];
    const DIGITS: [KeyCode; 10] = [
        Digit0, Digit1, Digit2, Digit3, Digit4, Digit5, Digit6, Digit7, Digit8, Digit9,
    ];
    const FKEYS: [KeyCode; 12] = [F1, F2, F3, F4, F5, F6, F7, F8, F9, F10, F11, F12];
    let mut chars = name.chars();
    if let (Some(c), None) = (chars.next(), chars.next()) {
        if c.is_ascii_lowercase() {
            return Some(LETTERS[(c as u8 - b'a') as usize]);
        }
        if c.is_ascii_digit() {
            return Some(DIGITS[(c as u8 - b'0') as usize]);
        }
    }
    if let Some(n) = name.strip_prefix('f').and_then(|n| n.parse::<usize>().ok())
        && (1..=12).contains(&n)
    {
        return Some(FKEYS[n - 1]);
    }
    Some(match name {
        "up" => ArrowUp,
        "down" => ArrowDown,
        "left" => ArrowLeft,
        "right" => ArrowRight,
        "enter" | "return" => Enter,
        "tab" => Tab,
        "space" => Space,
        "esc" | "escape" => Escape,
        "backspace" => Backspace,
        "delete" | "del" => Delete,
        "insert" => Insert,
        "home" => Home,
        "end" => End,
        "pageup" => PageUp,
        "pagedown" => PageDown,
        "[" => BracketLeft,
        "]" => BracketRight,
        ";" => Semicolon,
        "'" => Quote,
        "," => Comma,
        "." => Period,
        "/" => Slash,
        "\\" => Backslash,
        "-" | "minus" => Minus,
        "=" | "equal" | "plus" => Equal,
        "`" => Backquote,
        _ => return None,
    })
}

/// How a key is written in menu accelerators (and parsed back by
/// [`parse_combo`]). `None` for keys menus can't show.
fn key_label(key: KeyCode) -> Option<String> {
    use KeyCode::*;
    let dbg = format!("{key:?}");
    if let Some(c) = dbg.strip_prefix("Key").filter(|c| c.len() == 1) {
        return Some(c.to_owned());
    }
    if let Some(d) = dbg.strip_prefix("Digit") {
        return Some(d.to_owned());
    }
    if let Some(n) = dbg.strip_prefix('F').filter(|n| n.parse::<u8>().is_ok()) {
        return Some(format!("F{n}"));
    }
    Some(
        match key {
            ArrowUp => "Up",
            ArrowDown => "Down",
            ArrowLeft => "Left",
            ArrowRight => "Right",
            Enter => "Enter",
            Tab => "Tab",
            Space => "Space",
            Escape => "Escape",
            Backspace => "Backspace",
            Delete => "Delete",
            Home => "Home",
            End => "End",
            PageUp => "PageUp",
            PageDown => "PageDown",
            BracketLeft => "[",
            BracketRight => "]",
            Semicolon => ";",
            Quote => "'",
            Comma => ",",
            Period => ".",
            Slash => "/",
            Backslash => "\\",
            Minus => "-",
            Equal => "=",
            Backquote => "`",
            _ => return None,
        }
        .to_owned(),
    )
}

/// How a combo is shown, e.g. `Cmd+Shift+D` (modifiers `Cmd`, `Ctrl`,
/// `Alt`, `Shift`, then the key); [`parse_combo`] reads it back.
pub fn combo_label(combo: Combo) -> Option<String> {
    let m = combo.mods;
    let mut parts: Vec<&str> = Vec::new();
    for (on, name) in [
        (m.cmd, "Cmd"),
        (m.ctrl, "Ctrl"),
        (m.alt, "Alt"),
        (m.shift, "Shift"),
    ] {
        if on {
            parts.push(name);
        }
    }
    let key = key_label(combo.key)?;
    Some(format!(
        "{}{}{key}",
        parts.join("+"),
        if parts.is_empty() { "" } else { "+" }
    ))
}

/// The built-in shortcuts of `action`, as written in `[keybindings]`.
pub fn default_combos(mac: bool, action: Action) -> Vec<String> {
    defaults(mac)
        .into_iter()
        .filter(|(_, a)| *a == action)
        .map(|(c, _)| c)
        .collect()
}

/// Built-in shortcuts. `p` is the platform's shortcut prefix and `x` its
/// second modifier: Cmd and Shift on macOS, Ctrl+Shift and Alt elsewhere.
fn defaults(mac: bool) -> Vec<(String, Action)> {
    let (p, x) = if mac {
        ("cmd", "shift")
    } else {
        ("ctrl+shift", "alt")
    };
    let mut v: Vec<(String, Action)> = vec![
        (format!("{p}+v"), Action::Paste),
        (format!("{p}+c"), Action::Copy),
        (format!("{p}+alt+c"), Action::CopyLastOutput),
        (format!("{p}+alt+f"), Action::ToggleFoldLast),
        (format!("{p}+f"), Action::Find),
        (format!("{p}+g"), Action::FindStep(true)),
        (format!("{p}+{x}+g"), Action::FindStep(false)),
        (format!("{p}+t"), Action::NewTab),
        (format!("{p}+alt+t"), Action::ToggleTable),
        (format!("{p}+w"), Action::ClosePane),
        (format!("{p}+d"), Action::Split(SplitDir::Right)),
        (format!("{p}+{x}+d"), Action::Split(SplitDir::Down)),
        (format!("{p}+alt+up"), Action::FocusPane(Direction::Up)),
        (format!("{p}+alt+down"), Action::FocusPane(Direction::Down)),
        (format!("{p}+alt+left"), Action::FocusPane(Direction::Left)),
        (
            format!("{p}+alt+right"),
            Action::FocusPane(Direction::Right),
        ),
        (format!("{p}+up"), Action::JumpPrompt(true)),
        (format!("{p}+down"), Action::JumpPrompt(false)),
        (format!("{p}+,"), Action::Settings),
        (format!("{p}+["), Action::CycleTab(-1)),
        (format!("{p}+]"), Action::CycleTab(1)),
        (format!("{p}+b"), Action::ToggleSidebar),
    ];
    if mac {
        v.push(("cmd+p".into(), Action::OpenPalette));
        v.push(("cmd+r".into(), Action::History));
        v.push(("cmd+shift+e".into(), Action::Guide));
        v.push(("cmd+shift+p".into(), Action::OpenPalette));
        v.push(("cmd+k".into(), Action::ClearScrollback));
        v.push(("cmd+=".into(), Action::FontSize(1)));
        v.push(("cmd+shift+=".into(), Action::FontSize(1)));
        v.push(("cmd+-".into(), Action::FontSize(-1)));
        v.push(("cmd+0".into(), Action::FontSize(0)));
        v.push(("cmd+q".into(), Action::Quit));
        v.push(("cmd+alt+shift+f".into(), Action::ToggleFoldAll));
        // Cmd+Shift+[ / ] is the macOS habit (Safari, iTerm2, Terminal).
        v.push(("cmd+shift+[".into(), Action::CycleTab(-1)));
        v.push(("cmd+shift+]".into(), Action::CycleTab(1)));
    } else {
        if cfg!(windows) {
            // Windows Terminal: Ctrl+C copies a selection, Ctrl+V pastes.
            v.push(("ctrl+c".into(), Action::CopyOrInterrupt));
            v.push(("ctrl+v".into(), Action::Paste));
        }
        // Windows Terminal / GNOME Terminal habits.
        v.push(("ctrl+shift+k".into(), Action::ClearScrollback));
        v.push(("ctrl+=".into(), Action::FontSize(1)));
        v.push(("ctrl+shift+=".into(), Action::FontSize(1)));
        v.push(("ctrl+-".into(), Action::FontSize(-1)));
        v.push(("ctrl+0".into(), Action::FontSize(0)));
    }
    if !mac {
        v.push(("ctrl+shift+p".into(), Action::OpenPalette));
        v.push(("ctrl+shift+r".into(), Action::History));
        v.push(("ctrl+shift+e".into(), Action::Guide));
    }
    for i in 1..=9 {
        v.push((format!("{p}+{i}"), Action::SelectTab(i - 1)));
    }
    v
}

#[derive(Debug, Clone)]
pub struct Keymap {
    map: HashMap<Combo, Bound>,
    /// When each combo was bound (defaults first, then the user's), so
    /// menus show the most recently defined shortcut of an action.
    order: HashMap<Combo, usize>,
    mac: bool,
}

impl Keymap {
    /// Defaults with the user's `[keybindings]` on top. Bad entries are
    /// skipped and reported in `warnings`.
    pub fn new(mac: bool, user: &BTreeMap<String, Binding>, warnings: &mut Vec<String>) -> Self {
        let mut map = HashMap::new();
        let mut order = HashMap::new();
        for (combo, action) in defaults(mac) {
            let c = parse_combo(&combo).expect("built-in shortcut parses");
            order.insert(c, order.len());
            map.insert(c, Bound::Action(action));
        }
        for (combo, binding) in user {
            let c = match parse_combo(combo) {
                Ok(c) => c,
                Err(e) => {
                    warnings.push(format!("keybindings: {e}"));
                    continue;
                }
            };
            match binding {
                Binding::Action(name) if name == "none" => {
                    map.remove(&c);
                }
                Binding::Action(name) => match action_by_name(name) {
                    Some(a) => {
                        order.insert(c, order.len());
                        map.insert(c, Bound::Action(a));
                    }
                    None => warnings.push(format!(
                        "keybindings: \"{combo}\" = \"{name}\": unknown action"
                    )),
                },
                Binding::Send { send } => {
                    map.insert(c, Bound::Send(send.clone()));
                }
            }
        }
        Self { map, order, mac }
    }

    /// The shortcut to show next to `action` in menus, e.g. `Cmd+Shift+D`
    /// (modifiers `Cmd`, `Ctrl`, `Alt`, `Shift`, then the key). Follows the
    /// user's rebinding; `None` if nothing is bound to it.
    pub fn accelerator(&self, action: Action) -> Option<String> {
        let combo = self
            .map
            .iter()
            .filter(|(c, b)| **b == Bound::Action(action) && key_label(c.key).is_some())
            .map(|(c, _)| c)
            .max_by_key(|c| self.order.get(c).copied().unwrap_or(0))?;
        combo_label(*combo)
    }

    /// What `combo` does now.
    pub fn get(&self, combo: &Combo) -> Option<&Bound> {
        self.map.get(combo)
    }

    pub fn lookup(&self, key: KeyCode, mods: ModifiersState) -> Option<&Bound> {
        self.map.get(&Combo {
            key,
            mods: mods.into(),
        })
    }

    /// Whether an unbound key press should still be kept from the shell:
    /// on macOS, Cmd combinations never type anything.
    pub fn swallow(&self, mods: ModifiersState) -> bool {
        self.mac && mods.super_key()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CMD: ModifiersState = ModifiersState::SUPER;
    const OPT: ModifiersState = ModifiersState::ALT;
    const SHIFT: ModifiersState = ModifiersState::SHIFT;
    const CTRL: ModifiersState = ModifiersState::CONTROL;

    fn action(k: KeyCode, m: ModifiersState, mac: bool) -> Option<Action> {
        let km = Keymap::new(mac, &BTreeMap::new(), &mut Vec::new());
        match km.lookup(k, m)? {
            Bound::Action(a) => Some(*a),
            Bound::Send(_) => None,
        }
    }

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
        assert_eq!(a(KeyCode::KeyK, CMD), Some(Action::ClearScrollback));
        assert_eq!(a(KeyCode::Equal, CMD), Some(Action::FontSize(1)));
        assert_eq!(a(KeyCode::Minus, CMD), Some(Action::FontSize(-1)));
        assert_eq!(a(KeyCode::Digit0, CMD), Some(Action::FontSize(0)));
        assert_eq!(a(KeyCode::KeyT, CMD | OPT), Some(Action::ToggleTable));
    }

    #[test]
    fn other_platforms_use_ctrl_shift() {
        let a = |k, m| action(k, m, false);
        let cs = CTRL | SHIFT;
        assert_eq!(a(KeyCode::KeyT, cs), Some(Action::NewTab));
        assert_eq!(a(KeyCode::KeyT, CTRL), None);
        assert_eq!(a(KeyCode::KeyT, cs | OPT), Some(Action::ToggleTable));
        assert_eq!(a(KeyCode::KeyD, cs), Some(Action::Split(SplitDir::Right)));
        assert_eq!(
            a(KeyCode::KeyD, cs | OPT),
            Some(Action::Split(SplitDir::Down))
        );
        assert_eq!(a(KeyCode::KeyQ, cs), None);
        assert_eq!(a(KeyCode::KeyF, cs | OPT), Some(Action::ToggleFoldLast));
        assert_eq!(a(KeyCode::KeyF, cs), Some(Action::Find));
    }

    #[test]
    fn user_bindings_override_add_and_remove() {
        let mut user = BTreeMap::new();
        user.insert("cmd+t".into(), Binding::Action("none".into()));
        user.insert("Cmd+Shift+T".into(), Binding::Action("new-tab".into()));
        user.insert(
            "ctrl+alt+x".into(),
            Binding::Send {
                send: "\x1b[A".into(),
            },
        );
        user.insert("cmd+k".into(), Binding::Action("explode".into()));
        user.insert("hyper+k".into(), Binding::Action("copy".into()));
        let mut warnings = Vec::new();
        let km = Keymap::new(true, &user, &mut warnings);
        assert_eq!(km.lookup(KeyCode::KeyT, CMD), None);
        assert_eq!(
            km.lookup(KeyCode::KeyT, CMD | SHIFT),
            Some(&Bound::Action(Action::NewTab))
        );
        assert_eq!(
            km.lookup(KeyCode::KeyX, CTRL | OPT),
            Some(&Bound::Send("\x1b[A".into()))
        );
        assert_eq!(warnings.len(), 2, "{warnings:?}");
        assert!(km.swallow(CMD));
        assert!(!km.swallow(CTRL));
    }

    #[test]
    fn menu_accelerators_match_the_keymap() {
        let mut user = BTreeMap::new();
        user.insert("cmd+d".into(), Binding::Action("none".into()));
        user.insert("ctrl+alt+s".into(), Binding::Action("split-right".into()));
        for (mac, user) in [
            (true, BTreeMap::new()),
            (false, BTreeMap::new()),
            (true, user),
        ] {
            let km = Keymap::new(mac, &user, &mut Vec::new());
            for (name, a) in NAMES {
                let Some(accel) = km.accelerator(*a) else {
                    // copy-or-interrupt is only bound by default on Windows.
                    assert!(
                        matches!(
                            a,
                            Action::CopyOrInterrupt | Action::Welcome | Action::Market
                        ) || matches!(a, Action::Quit | Action::ToggleFoldAll) && !mac,
                        "{name} has no shortcut (mac: {mac})"
                    );
                    continue;
                };
                let c = parse_combo(&accel).unwrap();
                assert_eq!(
                    km.map.get(&c),
                    Some(&Bound::Action(*a)),
                    "{accel} (mac: {mac})"
                );
            }
        }
        let mac = Keymap::new(true, &BTreeMap::new(), &mut Vec::new());
        assert_eq!(
            mac.accelerator(Action::Split(SplitDir::Down)).as_deref(),
            Some("Cmd+Shift+D")
        );
        assert_eq!(
            mac.accelerator(Action::CycleTab(1)).as_deref(),
            Some("Cmd+Shift+]")
        );
        assert_eq!(
            mac.accelerator(Action::ToggleFoldAll).as_deref(),
            Some("Cmd+Alt+Shift+F")
        );
        let other = Keymap::new(false, &BTreeMap::new(), &mut Vec::new());
        assert_eq!(
            other.accelerator(Action::FindStep(false)).as_deref(),
            Some("Ctrl+Alt+Shift+G")
        );
        assert_eq!(other.accelerator(Action::Quit), None);
        assert_eq!(
            mac.accelerator(Action::OpenPalette).as_deref(),
            Some("Cmd+Shift+P")
        );
        assert_eq!(
            other.accelerator(Action::OpenPalette).as_deref(),
            Some("Ctrl+Shift+P")
        );
        let mut user = BTreeMap::new();
        user.insert("cmd+d".into(), Binding::Action("none".into()));
        user.insert("ctrl+alt+s".into(), Binding::Action("split-right".into()));
        let rebound = Keymap::new(true, &user, &mut Vec::new());
        assert_eq!(
            rebound
                .accelerator(Action::Split(SplitDir::Right))
                .as_deref(),
            Some("Ctrl+Alt+S")
        );
    }

    #[test]
    fn combos_parse() {
        let c = parse_combo("ctrl+alt+left").unwrap();
        assert_eq!(c.key, KeyCode::ArrowLeft);
        assert!(c.mods.ctrl && c.mods.alt && !c.mods.cmd && !c.mods.shift);
        assert_eq!(parse_combo("cmd+F5").unwrap().key, KeyCode::F5);
        assert_eq!(parse_combo("cmd+[").unwrap().key, KeyCode::BracketLeft);
        assert!(parse_combo("cmd+").is_err());
        assert!(parse_combo("cmd+nope").is_err());
        // Every name round-trips.
        for (name, a) in NAMES {
            assert_eq!(action_by_name(name), Some(*a));
        }
    }
}
