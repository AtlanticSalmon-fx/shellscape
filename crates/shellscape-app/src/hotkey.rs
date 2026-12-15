//! A system-wide shortcut that shows and hides the window from anywhere
//! (`[window] hotkey = "ctrl+`"`), optionally as a drop-down terminal at
//! the top of the screen (`dropdown = true`, the Quake style).
//!
//! Registered through the OS (Carbon hot keys on macOS, RegisterHotKey on
//! Windows, XGrabKey on X11), so no accessibility permission is needed.
//! Wayland has no such thing; there it logs and does nothing.

use global_hotkey::hotkey::{Code, HotKey, Modifiers};
use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState};
use winit::dpi::{PhysicalPosition, PhysicalSize};
use winit::event_loop::EventLoopProxy;
use winit::window::{Window, WindowLevel};

use crate::UserEvent;
use crate::shortcuts::parse_combo;

/// Share of the screen height a drop-down window takes.
const DROPDOWN_HEIGHT: f64 = 0.45;

/// Our shortcut syntax (`"ctrl+`"`, `"cmd+shift+space"`) as an OS hot key.
pub fn parse(s: &str) -> Result<HotKey, String> {
    let combo = parse_combo(s)?;
    let code: Code = format!("{:?}", combo.key)
        .parse()
        .map_err(|_| format!("\"{s}\": key can't be a global shortcut"))?;
    let mut mods = Modifiers::empty();
    let m = combo.mods;
    for (on, flag) in [
        (m.cmd, Modifiers::META),
        (m.ctrl, Modifiers::CONTROL),
        (m.alt, Modifiers::ALT),
        (m.shift, Modifiers::SHIFT),
    ] {
        if on {
            mods |= flag;
        }
    }
    if mods.is_empty()
        && !matches!(
            code,
            Code::F1
                | Code::F2
                | Code::F3
                | Code::F4
                | Code::F5
                | Code::F6
                | Code::F7
                | Code::F8
                | Code::F9
                | Code::F10
                | Code::F11
                | Code::F12
        )
    {
        return Err(format!("\"{s}\": a global shortcut needs a modifier"));
    }
    Ok(HotKey::new(Some(mods), code))
}

pub struct Hotkey {
    manager: Option<GlobalHotKeyManager>,
    current: Option<HotKey>,
}

impl Hotkey {
    /// Route presses to the event loop. Call once the loop is running.
    pub fn new(proxy: EventLoopProxy<UserEvent>) -> Self {
        let proxy = std::sync::Mutex::new(proxy);
        GlobalHotKeyEvent::set_event_handler(Some(move |e: GlobalHotKeyEvent| {
            if e.state == HotKeyState::Pressed {
                let _ = proxy.lock().unwrap().send_event(UserEvent::Hotkey);
            }
        }));
        Self {
            manager: None,
            current: None,
        }
    }

    /// Register `spec` (replacing the previous one); `None` turns it off.
    /// Returns a message for the user when it can't be used.
    pub fn set(&mut self, spec: Option<&str>) -> Option<String> {
        let wanted = match spec.map(parse) {
            None => None,
            Some(Ok(h)) => Some(h),
            Some(Err(e)) => return Some(format!("全局快捷键：{e}")),
        };
        if wanted.map(|h| h.id()) == self.current.map(|h| h.id()) {
            return None;
        }
        if let (Some(m), Some(old)) = (&self.manager, self.current.take()) {
            let _ = m.unregister(old);
        }
        let hotkey = wanted?;
        if self.manager.is_none() {
            match GlobalHotKeyManager::new() {
                Ok(m) => self.manager = Some(m),
                Err(e) => return Some(format!("全局快捷键不可用：{e}")),
            }
        }
        let m = self.manager.as_ref()?;
        match m.register(hotkey) {
            Ok(()) => {
                log::info!("global hotkey registered: {}", spec.unwrap_or_default());
                self.current = Some(hotkey);
                None
            }
            Err(e) => Some(format!(
                "全局快捷键 {} 注册失败（可能被别的程序占用）：{e}",
                spec.unwrap_or_default()
            )),
        }
    }
}

/// Show the window (on top, focused) or, if it is already in front, hide
/// it so the previous app comes back (`hide` hides the whole app where
/// that's how it works, i.e. macOS). Returns whether it is now shown.
pub fn toggle(window: &Window, dropdown: bool, focused: bool, hide: impl FnOnce()) -> bool {
    let visible = window.is_visible().unwrap_or(true) && !window.is_minimized().unwrap_or(false);
    if visible && focused {
        hide();
        return false;
    }
    if dropdown && let Some(monitor) = window.current_monitor() {
        let pos = monitor.position();
        let size = monitor.size();
        let height = (size.height as f64 * DROPDOWN_HEIGHT).round() as u32;
        window.set_decorations(false);
        window.set_window_level(WindowLevel::AlwaysOnTop);
        window.set_outer_position(PhysicalPosition::new(pos.x, pos.y));
        let _ = window.request_inner_size(PhysicalSize::new(size.width, height));
    }
    window.set_minimized(false);
    window.set_visible(true);
    window.focus_window();
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_our_shortcut_syntax() {
        let h = parse("ctrl+`").unwrap();
        assert_eq!(h, HotKey::new(Some(Modifiers::CONTROL), Code::Backquote));
        let h = parse("cmd+shift+space").unwrap();
        assert_eq!(
            h,
            HotKey::new(Some(Modifiers::META | Modifiers::SHIFT), Code::Space)
        );
        assert_eq!(
            parse("opt+f12").unwrap(),
            HotKey::new(Some(Modifiers::ALT), Code::F12)
        );
        assert!(parse("f12").is_ok(), "a bare function key is fine");
        assert!(parse("t").is_err(), "a bare letter would eat typing");
        assert!(parse("hyper+t").is_err());
    }
}
