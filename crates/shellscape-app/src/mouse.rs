//! Mouse reporting (xterm protocol) and click counting for selection.

use std::time::{Duration, Instant};

use shellscape_core::{GridPoint, MouseMode};
use winit::keyboard::ModifiersState;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Button {
    Left,
    Middle,
    Right,
    WheelUp,
    WheelDown,
    /// Motion with no button held.
    None,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Press,
    Release,
    Motion,
}

/// Encode one mouse event for the program, or `None` if the current mode
/// doesn't want it.
pub fn encode(
    mode: MouseMode,
    button: Button,
    action: Action,
    at: GridPoint,
    mods: ModifiersState,
) -> Option<Vec<u8>> {
    match action {
        Action::Motion if button == Button::None && !mode.motion => return None,
        Action::Motion if !(mode.drag || mode.motion) => return None,
        _ if !mode.reporting() => return None,
        _ => {}
    }
    let mut code: u32 = match button {
        Button::Left => 0,
        Button::Middle => 1,
        Button::Right => 2,
        Button::None => 3,
        Button::WheelUp => 64,
        Button::WheelDown => 65,
    };
    if action == Action::Motion {
        code += 32;
    }
    if mods.shift_key() {
        code += 4;
    }
    if mods.alt_key() {
        code += 8;
    }
    if mods.control_key() {
        code += 16;
    }
    let (x, y) = (at.col as u32 + 1, at.row as u32 + 1);

    if mode.sgr {
        let end = if action == Action::Release { 'm' } else { 'M' };
        return Some(format!("\x1b[<{code};{x};{y}{end}").into_bytes());
    }

    // Legacy X10 encoding: releases don't say which button.
    if action == Action::Release {
        code = (code & !0b11) | 3;
    }
    let mut out = b"\x1b[M".to_vec();
    let mut push = |v: u32| {
        let v = v + 32;
        if mode.utf8 {
            let c = char::from_u32(v.min(2047)).unwrap_or(' ');
            let mut buf = [0u8; 4];
            out.extend_from_slice(c.encode_utf8(&mut buf).as_bytes());
        } else {
            out.push(v.min(255) as u8);
        }
    };
    push(code);
    push(x);
    push(y);
    Some(out)
}

/// Who gets a mouse event: the running program, or local selection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Route {
    Report,
    Local,
}

/// Programs that track the mouse get events, except while Shift is held
/// (so text can still be selected), and except for the rest of a drag
/// that started as a local selection, even if Shift is let go mid-drag.
pub fn route(mode: MouseMode, mods: ModifiersState, selecting: bool) -> Route {
    if !selecting && mode.reporting() && !mods.shift_key() {
        Route::Report
    } else {
        Route::Local
    }
}

/// Counts consecutive clicks on the same cell (1 = single, 2 = double, 3 = triple).
#[derive(Default)]
pub struct ClickCounter {
    last: Option<(Instant, GridPoint)>,
    count: u8,
}

const MULTI_CLICK: Duration = Duration::from_millis(400);

impl ClickCounter {
    pub fn click(&mut self, at: GridPoint) -> u8 {
        let now = Instant::now();
        self.count = match self.last {
            Some((t, p)) if p == at && now.duration_since(t) < MULTI_CLICK => self.count % 3 + 1,
            _ => 1,
        };
        self.last = Some((now, at));
        self.count
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const AT: GridPoint = GridPoint { col: 4, row: 9 };

    fn mode(sgr: bool) -> MouseMode {
        MouseMode {
            click: true,
            drag: true,
            sgr,
            ..Default::default()
        }
    }

    #[test]
    fn sgr_press_release() {
        let m = ModifiersState::empty();
        assert_eq!(
            encode(mode(true), Button::Left, Action::Press, AT, m).unwrap(),
            b"\x1b[<0;5;10M"
        );
        assert_eq!(
            encode(mode(true), Button::Left, Action::Release, AT, m).unwrap(),
            b"\x1b[<0;5;10m"
        );
    }

    #[test]
    fn x10_wheel_with_ctrl() {
        let enc = encode(
            mode(false),
            Button::WheelUp,
            Action::Press,
            AT,
            ModifiersState::CONTROL,
        )
        .unwrap();
        assert_eq!(enc, vec![0x1b, b'[', b'M', 32 + 64 + 16, 32 + 5, 32 + 10]);
    }

    #[test]
    fn motion_only_when_asked() {
        let m = ModifiersState::empty();
        let click_only = MouseMode {
            click: true,
            ..Default::default()
        };
        assert!(encode(click_only, Button::Left, Action::Motion, AT, m).is_none());
        assert!(encode(mode(true), Button::Left, Action::Motion, AT, m).is_some());
        assert!(encode(mode(true), Button::None, Action::Motion, AT, m).is_none());
        assert!(encode(MouseMode::default(), Button::Left, Action::Press, AT, m).is_none());
    }

    #[test]
    fn shift_drag_in_mouse_mode_stays_local() {
        let vim = mode(true);
        let shift = ModifiersState::SHIFT;
        let none = ModifiersState::empty();
        // Without Shift, vim gets press, drag and release.
        assert_eq!(route(vim, none, false), Route::Report);
        // Shift+press starts a local selection...
        assert_eq!(route(vim, shift, false), Route::Local);
        // ...drag and release stay local even after Shift is let go.
        assert_eq!(route(vim, none, true), Route::Local);
        // With no mouse mode, everything is local.
        assert_eq!(route(MouseMode::default(), none, false), Route::Local);
    }

    #[test]
    fn click_counter_cycles() {
        let mut c = ClickCounter::default();
        assert_eq!(c.click(AT), 1);
        assert_eq!(c.click(AT), 2);
        assert_eq!(c.click(AT), 3);
        assert_eq!(c.click(AT), 1);
        assert_eq!(c.click(GridPoint { col: 0, row: 0 }), 1);
    }
}
