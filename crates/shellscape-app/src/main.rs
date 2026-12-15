//! shellscape desktop frontend.
//!
//! This crate is deliberately thin glue: window + input + renderer on one
//! side, `shellscape_core::Session` on the other. All terminal logic lives in
//! the engine crates.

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
use winit::dpi::LogicalSize;
use winit::event::{ElementState, MouseScrollDelta, WindowEvent};
use winit::event_loop::{ActiveEventLoop, EventLoop, EventLoopProxy};
use winit::keyboard::ModifiersState;
use winit::window::{Window, WindowId};

const APP_NAME: &str = "shellscape";

struct Frontend {
    window: Arc<Window>,
    renderer: Renderer,
    session: TermSession,
    grid: (u16, u16),
}

struct App {
    config: Config,
    proxy: EventLoopProxy<CoreEvent>,
    plugins: Box<dyn PluginHost>,
    ui: Option<Frontend>,
    mods: ModifiersState,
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
        let size = window.inner_size();
        let scale = window.scale_factor() as f32;

        let font = FontOptions {
            family: self.config.font.family.clone(),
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
        self.ui = Some(Frontend {
            window,
            renderer,
            session,
            grid: (cols, rows),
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
                let grid = ui.renderer.grid_size();
                if grid != ui.grid {
                    ui.grid = grid;
                    let (cw, ch) = ui.renderer.cell_size();
                    let _ = ui.session.resize(WindowSize {
                        cols: grid.0,
                        rows: grid.1,
                        cell_width: cw as u16,
                        cell_height: ch as u16,
                    });
                }
                ui.window.request_redraw();
            }
            WindowEvent::ScaleFactorChanged { scale_factor, .. } => {
                ui.renderer.set_scale(scale_factor as f32);
            }
            WindowEvent::ModifiersChanged(m) => self.mods = m.state(),
            WindowEvent::KeyboardInput { event, .. } if event.state == ElementState::Pressed => {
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
                let snap = ui.session.snapshot();
                if let Err(e) = ui.renderer.render(&snap) {
                    log::error!("render: {e:#}");
                }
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
    };
    event_loop.run_app(&mut app)?;
    Ok(())
}
