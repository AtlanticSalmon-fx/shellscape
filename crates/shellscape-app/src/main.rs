//! shellscape desktop frontend.
//!
//! This crate is deliberately thin glue: window + input + renderer on one
//! side, `shellscape_core::Session` on the other. All terminal logic lives in
//! the engine crates.

mod blocks;
mod clipboard;
mod ime;
mod input;
mod mouse;
mod overlay;

use std::sync::Arc;

use anyhow::Result;
use shellscape_config::Config;
use shellscape_core::{
    BlockId, CellSide, CoreEvent, GridPoint, RowSource, ScreenSnapshot, SelectionKind, Session,
    SessionId, WindowSize,
};
use shellscape_plugin::{NullHost, PluginHost};
use shellscape_pty::{LocalPty, PtyOptions};
use shellscape_render::{FontOptions, Renderer};
use shellscape_term::{SessionConfig, TermSession};
use winit::application::ApplicationHandler;
use winit::dpi::{LogicalSize, PhysicalPosition, PhysicalSize};
use winit::event::{ElementState, Ime, MouseButton, MouseScrollDelta, WindowEvent};
use winit::event_loop::{ActiveEventLoop, EventLoop, EventLoopProxy};
use winit::keyboard::{Key, KeyCode, ModifiersState, NamedKey, PhysicalKey};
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
    /// The last snapshot drawn: maps pointer rows to lines (folds included).
    view: ScreenSnapshot,
}

impl Frontend {
    fn pointer_cell(&self, (x, y): (f64, f64)) -> (GridPoint, CellSide) {
        let (col, row, right) = self.renderer.cell_at(x as f32, y as f32);
        let side = if right {
            CellSide::Right
        } else {
            CellSide::Left
        };
        (GridPoint { col, row }, side)
    }

    /// Pointer cell as the program sees it (live screen coordinates), or
    /// `None` when that row isn't on the live screen.
    fn report_at(&self, at: GridPoint) -> Option<GridPoint> {
        let line = self.view.line_at_row(at.row)?;
        let row = line - self.view.live_top;
        (0..self.view.rows as i64)
            .contains(&row)
            .then_some(GridPoint {
                col: at.col,
                row: row as u16,
            })
    }

    fn toggle_fold(&self, id: BlockId, folded: bool) {
        self.session.set_folded(id, folded);
        self.window.request_redraw();
    }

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
    /// Pointer position in physical pixels.
    mouse_pos: (f64, f64),
    /// Button currently held (for drag reporting).
    held: Option<mouse::Button>,
    /// Last cell a motion event was reported for (avoid duplicates).
    last_motion: Option<GridPoint>,
    clicks: mouse::ClickCounter,
    selecting: bool,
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
                shell_integration: true,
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
            view: ScreenSnapshot::default(),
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
            WindowEvent::MouseInput { state, button, .. } => {
                let button = match button {
                    MouseButton::Left => mouse::Button::Left,
                    MouseButton::Middle => mouse::Button::Middle,
                    MouseButton::Right => mouse::Button::Right,
                    _ => return,
                };
                let pressed = state == ElementState::Pressed;
                self.held = pressed.then_some(button);
                let (at, side) = ui.pointer_cell(self.mouse_pos);
                let mode = ui.session.mouse_mode();

                // Programs that track the mouse (vim, htop, tmux) get the
                // events; holding Shift keeps local selection available.
                let route = mouse::route(mode, self.mods, self.selecting);
                if button == mouse::Button::Left && !pressed {
                    self.selecting = false;
                }
                if route == mouse::Route::Report {
                    let action = if pressed {
                        mouse::Action::Press
                    } else {
                        mouse::Action::Release
                    };
                    if let Some(at) = ui.report_at(at)
                        && let Some(bytes) = mouse::encode(mode, button, action, at, self.mods)
                    {
                        let _ = ui.session.write(&bytes);
                    }
                    return;
                }
                let source = ui.view.sources.get(at.row as usize).copied();
                match (button, pressed) {
                    (mouse::Button::Left, true)
                        if let Some(RowSource::Fold { start, end }) = source =>
                    {
                        // Click a fold summary to unfold it.
                        if let Some(id) = blocks::folded_block(&ui.session.blocks(), start, end) {
                            ui.toggle_fold(id, false);
                        }
                    }
                    (mouse::Button::Left, true)
                        if !ui.view.alt_screen
                            && ui.renderer.in_gutter(self.mouse_pos.0 as f32) =>
                    {
                        // Gutter: on the prompt row it folds/unfolds the
                        // block, below it selects the output.
                        let Some(line) = ui.view.line_at_row(at.row) else {
                            return;
                        };
                        let blocks = ui.session.blocks();
                        if let Some(b) = blocks::header_at(&blocks, line) {
                            ui.toggle_fold(b.id, !b.folded);
                        } else if let Some(id) =
                            blocks::block_at(&blocks, line, ui.view.cursor_line)
                        {
                            ui.session.select_block_output(id);
                            ui.window.request_redraw();
                        }
                    }
                    (mouse::Button::Left, true) => {
                        let kind = match self.clicks.click(at) {
                            2 => SelectionKind::Word,
                            3 => SelectionKind::Line,
                            _ if self.mods.alt_key() => SelectionKind::Block,
                            _ => SelectionKind::Simple,
                        };
                        ui.session.start_selection(at, side, kind);
                        self.selecting = true;
                        ui.window.request_redraw();
                    }
                    (mouse::Button::Left, false) => self.selecting = false,
                    (mouse::Button::Right | mouse::Button::Middle, true) => {
                        ui.paste(&mut self.clipboard)
                    }
                    _ => {}
                }
            }
            WindowEvent::CursorMoved { position, .. } => {
                self.mouse_pos = (position.x, position.y);
                let (at, side) = ui.pointer_cell(self.mouse_pos);
                if self.selecting {
                    ui.session.update_selection(at, side);
                    ui.window.request_redraw();
                    return;
                }
                let mode = ui.session.mouse_mode();
                if mouse::route(mode, self.mods, false) == mouse::Route::Report
                    && self.last_motion != Some(at)
                {
                    self.last_motion = Some(at);
                    let button = self.held.unwrap_or(mouse::Button::None);
                    if let Some(at) = ui.report_at(at)
                        && let Some(bytes) =
                            mouse::encode(mode, button, mouse::Action::Motion, at, self.mods)
                    {
                        let _ = ui.session.write(&bytes);
                    }
                }
            }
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
                    if let Key::Named(k @ (NamedKey::ArrowUp | NamedKey::ArrowDown)) =
                        &event.logical_key
                    {
                        // Jump between command prompts.
                        let top = ui.view.top_line();
                        let up = *k == NamedKey::ArrowUp;
                        if let Some(line) = blocks::jump_target(&ui.session.blocks(), top, up) {
                            ui.session.scroll_to_line(line);
                            ui.window.request_redraw();
                        }
                    }
                    // Physical keys: Option changes the character on macOS.
                    match event.physical_key {
                        PhysicalKey::Code(KeyCode::KeyV) => ui.paste(&mut self.clipboard),
                        PhysicalKey::Code(KeyCode::KeyC) if self.mods.alt_key() => {
                            // Copy the last command's output.
                            if let Some(text) = blocks::last_finished(&ui.session.blocks())
                                .and_then(|id| ui.session.block_output(id))
                            {
                                self.clipboard.set_text(&text);
                            }
                        }
                        PhysicalKey::Code(KeyCode::KeyC) => {
                            if let Some(text) = ui.session.selection_text() {
                                self.clipboard.set_text(&text);
                            }
                        }
                        PhysicalKey::Code(KeyCode::KeyF) if self.mods.alt_key() => {
                            let blocks = ui.session.blocks();
                            if self.mods.shift_key() && cfg!(target_os = "macos") {
                                // Fold everything (or unfold, if all folded).
                                ui.session.set_all_folded(blocks::fold_all_target(&blocks));
                                ui.window.request_redraw();
                            } else if let Some(b) = blocks::last_foldable(&blocks) {
                                ui.toggle_fold(b.id, !b.folded);
                            }
                        }
                        PhysicalKey::Code(KeyCode::KeyQ) if cfg!(target_os = "macos") => el.exit(),
                        _ => {}
                    }
                    return;
                }
                if let Some(bytes) = input::encode(&event, self.mods, ui.session.app_cursor_mode())
                {
                    ui.session.scroll(i32::MIN / 2); // jump back to the bottom on input
                    ui.session.clear_selection();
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
                if whole == 0.0 {
                    return;
                }
                self.scroll_accum -= whole;
                let mode = ui.session.mouse_mode();
                let (at, _) = ui.pointer_cell(self.mouse_pos);
                let up = whole > 0.0;
                let steps = (whole.abs() as usize).min(10);
                if mouse::route(mode, self.mods, false) == mouse::Route::Report {
                    let button = if up {
                        mouse::Button::WheelUp
                    } else {
                        mouse::Button::WheelDown
                    };
                    let Some(at) = ui.report_at(at) else { return };
                    for _ in 0..steps {
                        if let Some(bytes) =
                            mouse::encode(mode, button, mouse::Action::Press, at, self.mods)
                        {
                            let _ = ui.session.write(&bytes);
                        }
                    }
                } else if mode.alt_screen && mode.alternate_scroll {
                    // less, man, vim without mouse: wheel = arrow keys.
                    let key: &[u8] = match (up, ui.session.app_cursor_mode()) {
                        (true, true) => b"\x1bOA",
                        (true, false) => b"\x1b[A",
                        (false, true) => b"\x1bOB",
                        (false, false) => b"\x1b[B",
                    };
                    let _ = ui.session.write(&key.repeat(steps));
                } else {
                    ui.session.scroll(whole as i32);
                    ui.window.request_redraw();
                }
            }
            WindowEvent::RedrawRequested => {
                let mut snap = ui.session.snapshot();
                // Full-screen programs own the whole screen: no blocks there.
                let decorations = if snap.alt_screen {
                    Vec::new()
                } else {
                    blocks::label_folds(&mut snap);
                    blocks::decorations(
                        &ui.session.blocks(),
                        |l| snap.row_of_line(l),
                        snap.cursor_line,
                    )
                };
                ime::overlay(&mut snap, &ui.preedit, ui.preedit_caret);
                if let Err(e) = ui.renderer.render(&snap, &decorations) {
                    log::error!("render: {e:#}");
                }
                // Keep the IME candidate window next to the cursor.
                let (x, y) = ui.renderer.cell_origin(snap.cursor.col, snap.cursor.row);
                let (cw, ch) = ui.renderer.cell_size();
                ui.window.set_ime_cursor_area(
                    PhysicalPosition::new(x as f64, y as f64),
                    PhysicalSize::new(cw as f64, ch as f64),
                );
                ui.view = snap;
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
        mouse_pos: (0.0, 0.0),
        held: None,
        last_motion: None,
        clicks: mouse::ClickCounter::default(),
        selecting: false,
    };
    event_loop.run_app(&mut app)?;
    Ok(())
}
