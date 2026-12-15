//! shellscape desktop frontend.
//!
//! This crate is deliberately thin glue: window + input + renderer on one
//! side, `shellscape_core::Session` on the other. All terminal logic lives in
//! the engine crates.

mod clipboard;
mod ime;
mod input;

use std::sync::Arc;

use anyhow::Result;
use shellscape_config::Config;
use shellscape_core::{CoreEvent, Session, SessionId, WindowSize};
use shellscape_plugin::{NullHost, PluginHost};
use shellscape_pty::{LocalPty, PtyOptions};
use shellscape_render::{FontOptions, Renderer};
use shellscape_term::{SessionConfig, TermSession};
use winit::application::ApplicationHandler;
use winit::dpi::{LogicalSize, PhysicalPosition, PhysicalSize};
use winit::event::{ElementState, Ime, MouseButton, MouseScrollDelta, WindowEvent};
use winit::event_loop::{ActiveEventLoop, EventLoop, EventLoopProxy};
use winit::keyboard::{Key, ModifiersState};
use winit::window::{ImePurpose, Window, WindowId};

const APP_NAME: &str = "shellscape";

struct Frontend {
    window: Arc<Window>,
    renderer: Renderer,
    session: TermSession,
    grid: (u16, u16),
    /// In-progress IME composition and caret byte offset within it.
    preedit: String,
    preedit_caret: Option<usize>,
}

impl Frontend {
    fn paste(&mut self, clipboard: &mut clipboard::Clipboard) {
        let Some(text) = clipboard.get_text() else {
            return;
        };
        if text.is_empty() {
            return;
        }
        let bytes = clipboard::encode_paste(&text, self.session.bracketed_paste_mode());
        self.session.scroll(i32::MIN / 2);
        let _ = self.session.write(&bytes);
    }

    /// Recompute the grid from the surface + cell size and tell the session
    /// if it changed. Called on resize and on DPI changes.
    fn sync_grid(&mut self) {
        let grid = self.renderer.grid_size();
        if grid == self.grid {
            return;
        }
        self.grid = grid;
        let (cw, ch) = self.renderer.cell_size();
        log::info!("grid {}x{} (cell {cw}x{ch}px)", grid.0, grid.1);
        let _ = self.session.resize(WindowSize {
            cols: grid.0,
            rows: grid.1,
            cell_width: cw as u16,
            cell_height: ch as u16,
        });
    }
}

struct App {
    config: Config,
    proxy: EventLoopProxy<CoreEvent>,
    plugins: Box<dyn PluginHost>,
    ui: Option<Frontend>,
    mods: ModifiersState,
    clipboard: clipboard::Clipboard,
    scroll_accum: f64,
}

impl App {
    fn start(&mut self, el: &ActiveEventLoop) -> Result<()> {
        let attrs = Window::default_attributes()
            .with_title(APP_NAME)
            .with_inner_size(LogicalSize::new(
                self.config.window.width,
                self.config.window.height,
            ));
        let window = Arc::new(el.create_window(attrs)?);
        window.set_ime_allowed(true);
        window.set_ime_purpose(ImePurpose::Terminal);
        let size = window.inner_size();
        let scale = window.scale_factor() as f32;

        let font = FontOptions {
            family: self.config.font.family.clone(),
            cjk_family: self.config.font.cjk_family.clone(),
            size: self.config.font.size,
            line_height: self.config.font.line_height,
        };
        let renderer = pollster::block_on(Renderer::new(
            window.clone(),
            size.width,
            size.height,
            scale,
            font,
            self.config.window.padding,
        ))?;
        let (cols, rows) = renderer.grid_size();
        let (cw, ch) = renderer.cell_size();
        let wsize = WindowSize {
            cols,
            rows,
            cell_width: cw as u16,
            cell_height: ch as u16,
        };
        log::info!(
            "window {}x{}px, scale {scale}, cell {cw}x{ch}px, grid {cols}x{rows}",
            size.width,
            size.height
        );

        let pty = LocalPty::spawn(
            PtyOptions {
                program: self.config.shell.program.clone(),
                args: self.config.shell.args.clone(),
                env: vec![("TERM_PROGRAM".into(), APP_NAME.into())],
                ..Default::default()
            },
            wsize,
        )?;
        let proxy = self.proxy.clone();
        let session = TermSession::spawn(
            SessionId(0),
            Box::new(pty),
            SessionConfig {
                scrollback: self.config.scrollback,
                size: wsize,
            },
            Arc::new(move |e: CoreEvent| {
                let _ = proxy.send_event(e);
            }),
        )?;
        log::info!("shell started");
        self.ui = Some(Frontend {
            window,
            renderer,
            session,
            grid: (cols, rows),
            preedit: String::new(),
            preedit_caret: None,
        });
        Ok(())
    }
}

impl ApplicationHandler<CoreEvent> for App {
    fn resumed(&mut self, el: &ActiveEventLoop) {
        if self.ui.is_none()
            && let Err(e) = self.start(el)
        {
            log::error!("failed to start: {e:#}");
            el.exit();
        }
    }

    fn user_event(&mut self, el: &ActiveEventLoop, event: CoreEvent) {
        for action in self.plugins.dispatch(&event) {
            log::debug!("plugin action: {action:?}");
        }
        let Some(ui) = &mut self.ui else { return };
        match event {
            CoreEvent::Wakeup(_) => ui.window.request_redraw(),
            CoreEvent::TitleChanged(_, t) => {
                ui.window
                    .set_title(if t.is_empty() { APP_NAME } else { &t })
            }
            CoreEvent::BlockFinished(_, id, code) => {
                log::info!("command block {id:?} finished with {code:?}")
            }
            CoreEvent::ClipboardStore(_, text) => self.clipboard.set_text(&text),
            CoreEvent::Exited(..) => el.exit(),
            _ => {}
        }
    }

    fn window_event(&mut self, el: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
        let Some(ui) = &mut self.ui else { return };
        match event {
            WindowEvent::CloseRequested => el.exit(),
            WindowEvent::Resized(size) => {
                ui.renderer.resize(size.width, size.height);
                ui.sync_grid();
                ui.window.request_redraw();
            }
            WindowEvent::ScaleFactorChanged { scale_factor, .. } => {
                log::info!("scale factor changed to {scale_factor}");
                ui.renderer.set_scale(scale_factor as f32);
                ui.sync_grid();
                ui.window.request_redraw();
            }
            WindowEvent::ModifiersChanged(m) => self.mods = m.state(),
            WindowEvent::Ime(ime) => {
                match ime {
                    Ime::Preedit(text, caret) => {
                        ui.preedit = text;
                        ui.preedit_caret = caret.map(|(start, _)| start);
                    }
                    Ime::Commit(text) => {
                        ui.preedit.clear();
                        ui.preedit_caret = None;
                        ui.session.scroll(i32::MIN / 2);
                        let _ = ui.session.write(text.as_bytes());
                    }
                    Ime::Disabled => {
                        ui.preedit.clear();
                        ui.preedit_caret = None;
                    }
                    Ime::Enabled => {}
                }
                ui.window.request_redraw();
            }
            WindowEvent::MouseInput {
                state: ElementState::Pressed,
                button: MouseButton::Right | MouseButton::Middle,
                ..
            } => ui.paste(&mut self.clipboard),
            // While composing, keys belong to the IME, not the program.
            WindowEvent::KeyboardInput { event, .. }
                if event.state == ElementState::Pressed && ui.preedit.is_empty() =>
            {
                // App shortcuts: Cmd+V on macOS, Ctrl+Shift+V elsewhere.
                let shortcut = if cfg!(target_os = "macos") {
                    self.mods.super_key()
                } else {
                    self.mods.control_key() && self.mods.shift_key()
                };
                if shortcut {
                    if let Key::Character(c) = &event.logical_key {
                        if c.eq_ignore_ascii_case("v") {
                            ui.paste(&mut self.clipboard);
                        } else if cfg!(target_os = "macos") && c.eq_ignore_ascii_case("q") {
                            el.exit();
                        }
                    }
                    return;
                }
                if let Some(bytes) = input::encode(&event, self.mods, ui.session.app_cursor_mode())
                {
                    ui.session.scroll(i32::MIN / 2); // jump back to the bottom on input
                    let _ = ui.session.write(&bytes);
                }
            }
            WindowEvent::MouseWheel { delta, .. } => {
                let lines = match delta {
                    MouseScrollDelta::LineDelta(_, y) => y as f64 * 3.0,
                    MouseScrollDelta::PixelDelta(p) => p.y / ui.renderer.cell_size().1 as f64,
                };
                self.scroll_accum += lines;
                let whole = self.scroll_accum.trunc();
                if whole != 0.0 {
                    self.scroll_accum -= whole;
                    ui.session.scroll(whole as i32);
                    ui.window.request_redraw();
                }
            }
            WindowEvent::RedrawRequested => {
                let mut snap = ui.session.snapshot();
                ime::overlay(&mut snap, &ui.preedit, ui.preedit_caret);
                if let Err(e) = ui.renderer.render(&snap) {
                    log::error!("render: {e:#}");
                }
                // Keep the IME candidate window next to the cursor.
                let (x, y) = ui.renderer.cell_origin(snap.cursor.col, snap.cursor.row);
                let (cw, ch) = ui.renderer.cell_size();
                ui.window.set_ime_cursor_area(
                    PhysicalPosition::new(x as f64, y as f64),
                    PhysicalSize::new(cw as f64, ch as f64),
                );
            }
            _ => {}
        }
    }
}

fn main() -> Result<()> {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();
    let config = Config::load();
    let event_loop = EventLoop::<CoreEvent>::with_user_event().build()?;
    let mut app = App {
        config,
        proxy: event_loop.create_proxy(),
        plugins: Box::new(NullHost),
        ui: None,
        mods: ModifiersState::empty(),
        scroll_accum: 0.0,
        clipboard: clipboard::Clipboard::new(),
    };
    event_loop.run_app(&mut app)?;
    Ok(())
}
