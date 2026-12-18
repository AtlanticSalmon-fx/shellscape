//! Native menus: the macOS menu bar and right-click context menus (macOS,
//! Windows), built from [`crate::menu_model`]. Clicks come back as
//! [`UserEvent::Menu`] with the item id.
//!
//! Elsewhere (Linux for now) there are no native menus: `popup` returns
//! `false` and the caller falls back to the old right-click behaviour.

use winit::dpi::PhysicalPosition;
use winit::event_loop::EventLoopProxy;
use winit::window::Window;

use crate::UserEvent;
use crate::menu_model::Entry;
use crate::shortcuts::Keymap;

pub struct Menus {
    /// Keeps the menu bar alive.
    #[cfg(target_os = "macos")]
    _bar: Option<muda::Menu>,
}

#[cfg(any(target_os = "macos", target_os = "windows"))]
mod native {
    #[cfg(target_os = "macos")]
    use muda::Submenu;
    use muda::accelerator::Accelerator;
    use muda::{IsMenuItem, MenuItem, PredefinedMenuItem};

    use crate::menu_model::Entry;

    /// Our accelerator notation -> muda's (Cmd must be CmdOrCtrl on macOS).
    fn accelerator(accel: &str) -> Option<Accelerator> {
        let s = if cfg!(target_os = "macos") {
            accel.replace("Cmd", "CmdOrCtrl")
        } else {
            accel.to_owned()
        };
        s.parse().ok()
    }

    pub enum Built {
        Item(MenuItem),
        Separator(PredefinedMenuItem),
    }

    impl Built {
        pub fn as_item(&self) -> &dyn IsMenuItem {
            match self {
                Built::Item(i) => i,
                Built::Separator(s) => s,
            }
        }
    }

    pub fn build(entries: &[Entry]) -> Vec<Built> {
        entries
            .iter()
            .map(|e| match e {
                Entry::Item {
                    id,
                    label,
                    accel,
                    enabled,
                } => Built::Item(MenuItem::with_id(
                    id.as_str(),
                    label,
                    *enabled,
                    accel.as_deref().and_then(accelerator),
                )),
                Entry::Separator => Built::Separator(PredefinedMenuItem::separator()),
            })
            .collect()
    }

    #[cfg(target_os = "macos")]
    pub fn submenu(title: &str, entries: &[Entry]) -> Submenu {
        let built = build(entries);
        let items: Vec<&dyn IsMenuItem> = built.iter().map(Built::as_item).collect();
        let sub = Submenu::new(title, true);
        let _ = sub.append_items(&items);
        sub
    }
}

impl Menus {
    /// Route menu clicks to the event loop and, on macOS, install the menu
    /// bar. Call once the application is running (from `resumed`).
    pub fn install(proxy: EventLoopProxy<UserEvent>, keys: &Keymap) -> Self {
        #[cfg(any(target_os = "macos", target_os = "windows"))]
        {
            let proxy = std::sync::Mutex::new(proxy);
            let handler: muda::MenuEventHandler = std::sync::Arc::new(move |e: muda::MenuEvent| {
                let _ = proxy
                    .lock()
                    .unwrap()
                    .send_event(UserEvent::Menu(e.id().0.clone()));
            });
            muda::MenuEvent::set_event_handler(Some(handler));
        }
        #[cfg(not(any(target_os = "macos", target_os = "windows")))]
        let _ = proxy;

        #[allow(unused_mut)]
        let mut menus = Self {
            #[cfg(target_os = "macos")]
            _bar: None,
        };
        menus.set_keys(keys);
        menus
    }

    /// (Re)build the menu bar so its shortcuts follow `keys` (after a config
    /// reload, too: a menu shortcut fires even when the keymap no longer
    /// has it). Nothing to do where there is no menu bar.
    #[allow(unused_variables)]
    pub fn set_keys(&mut self, keys: &Keymap) {
        #[cfg(target_os = "macos")]
        {
            use muda::{AboutMetadata, Menu, PredefinedMenuItem, Submenu};
            let bar = Menu::new();
            let app = Submenu::new("Shellscape", true);
            let quit = native::build(&[crate::menu_model::Entry::Item {
                id: "quit".into(),
                label: "退出 Shellscape".into(),
                accel: keys.accelerator(crate::shortcuts::Action::Quit),
                enabled: true,
            }]);
            let prefs = native::build(&[crate::menu_model::Entry::Item {
                id: "settings".into(),
                label: "设置…".into(),
                accel: keys.accelerator(crate::shortcuts::Action::Settings),
                enabled: true,
            }]);
            let _ = app.append_items(&[
                &PredefinedMenuItem::about(
                    Some("关于 Shellscape"),
                    Some(AboutMetadata {
                        name: Some("Shellscape".into()),
                        version: Some(env!("CARGO_PKG_VERSION").into()),
                        ..Default::default()
                    }),
                ),
                &PredefinedMenuItem::separator(),
                prefs[0].as_item(),
                &PredefinedMenuItem::separator(),
                &PredefinedMenuItem::services(Some("服务")),
                &PredefinedMenuItem::separator(),
                &PredefinedMenuItem::hide(Some("隐藏 Shellscape")),
                &PredefinedMenuItem::hide_others(Some("隐藏其他")),
                &PredefinedMenuItem::show_all(Some("全部显示")),
                &PredefinedMenuItem::separator(),
                quit[0].as_item(),
            ]);
            let _ = bar.append(&app);
            let hosts = shellscape_ssh::SshConfig::load_user().hosts();
            for (title, entries) in crate::menu_model::menubar(keys, &hosts) {
                let sub = native::submenu(title, &entries);
                if title == "窗口" {
                    let _ = sub.append_items(&[
                        &PredefinedMenuItem::separator(),
                        &PredefinedMenuItem::minimize(Some("最小化")),
                        &PredefinedMenuItem::fullscreen(Some("进入全屏")),
                    ]);
                    sub.set_as_windows_menu_for_nsapp();
                }
                let _ = bar.append(&sub);
            }
            bar.init_for_nsapp();
            self._bar = Some(bar);
        }
    }

    /// Show a context menu at `pos` (physical pixels in the window). Blocks
    /// until it closes. Returns `false` where native menus aren't available.
    #[allow(unused_variables)]
    pub fn popup(&self, window: &Window, entries: &[Entry], pos: PhysicalPosition<f64>) -> bool {
        #[cfg(any(target_os = "macos", target_os = "windows"))]
        {
            use muda::ContextMenu;
            use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};

            let built = native::build(entries);
            let items: Vec<&dyn muda::IsMenuItem> =
                built.iter().map(native::Built::as_item).collect();
            let Ok(menu) = muda::Menu::with_items(&items) else {
                return false;
            };
            let Ok(handle) = window.window_handle() else {
                return false;
            };
            let scale = window.scale_factor();
            let at: muda::dpi::Position =
                muda::dpi::LogicalPosition::new(pos.x / scale, pos.y / scale).into();
            match handle.as_raw() {
                #[cfg(target_os = "macos")]
                RawWindowHandle::AppKit(h) => unsafe {
                    menu.show_context_menu_for_nsview(h.ns_view.as_ptr(), Some(at))
                },
                #[cfg(target_os = "windows")]
                RawWindowHandle::Win32(h) => unsafe {
                    menu.show_context_menu_for_hwnd(h.hwnd.get(), Some(at))
                },
                _ => false,
            }
        }
        #[cfg(not(any(target_os = "macos", target_os = "windows")))]
        false
    }
}
