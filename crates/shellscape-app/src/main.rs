// A GUI app on Windows: no console window behind it (release builds;
// debug builds keep one for logs).
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

//! shellscape desktop frontend.
//!
//! This crate is deliberately thin glue: window + input + renderer on one
//! side, `shellscape_core::Session`s arranged by a `Workspace` (tabs and
//! split panes) on the other. All terminal logic lives in the engine crates.

mod a11y;
mod blocks;
mod clipboard;
mod complete;
mod complete_menu;
mod diag;
mod first_run;
mod guide;
mod history;
mod hotkey;
mod ime;
mod input;
mod links;
mod market_page;
mod menu;
mod menu_model;
mod mouse;
mod notice;
mod overlay;
mod palette;
mod preview;
mod remote_open;
mod restore;
mod script;
mod search;
mod settings;
mod settings_page;
mod shortcuts;
mod sidebar;
mod sysprefs;
mod table;
mod upload;
mod welcome;

use std::collections::HashMap;
use std::sync::Arc;

use anyhow::Result;
use shellscape_config::Config;
use shellscape_core::{
    BlockId, BlockState, CellFlags, CellSide, Closed, CoreEvent, GridPoint, LinkHit, Rect,
    RowSource, ScreenSnapshot, SelectionKind, Session, SessionId, Shape, SplitDir, Theme,
    Transport, WindowSize, Workspace,
};
use shellscape_plugin::Plugins;
use shellscape_pty::{LocalPty, PtyOptions};
use shellscape_render::{
    FontOptions, Frame, PaletteView, PaneView, Renderer, SidebarRow, SidebarView, TabBar,
};
use shellscape_ssh::{ConnectOptions, Reach, SshClient, SshConfig};
use shellscape_term::{SessionConfig, TermSession};
use shortcuts::{Action, Bound, Keymap};
use winit::application::ApplicationHandler;
use winit::dpi::{LogicalSize, PhysicalPosition, PhysicalSize};
use winit::event::{ElementState, Ime, MouseButton, MouseScrollDelta, WindowEvent};
use winit::event_loop::{ActiveEventLoop, EventLoop, EventLoopProxy};
use winit::keyboard::{Key, ModifiersState, NamedKey, PhysicalKey};
use winit::window::{CursorIcon, ImePurpose, Window, WindowId};

const APP_NAME: &str = "shellscape";

/// Events delivered to the winit loop from other threads.
#[derive(Debug)]
enum UserEvent {
    Core(CoreEvent),
    /// A step of a scripted test run (see [`script`]).
    Script(script::Step),
    /// The config file changed on disk.
    ConfigChanged,
    /// Something timed out (e.g. a notice); redraw.
    Redraw,
    /// The global show/hide shortcut was pressed.
    Hotkey,
    /// Show a notice (text, is_error) from a background job.
    Notice(String, bool),
    /// Type text into a pane, if it still exists.
    TypeInto(SessionId, String),
    /// A menu item was chosen (id from [`menu_model`]).
    #[cfg_attr(not(any(target_os = "macos", target_os = "windows")), allow(dead_code))]
    Menu(String),
    /// A screen reader asked for the tree or an action.
    AccessKit(accesskit_winit::Event),
    /// Which sidebar hosts answered.
    HostStatus(Vec<(String, Reach)>),
    /// Preview a file from the focused pane (see [`preview`]).
    Preview(preview::Request),
    /// A plugin market download finished.
    Market,
}

/// A host double-clicked in the sidebar whose file browser and monitor
/// open once its tab has logged in.
#[derive(Debug, Clone)]
struct PendingTools {
    pane: SessionId,
    dest: String,
    /// Give up after this (nobody typed the password).
    until: std::time::Instant,
}

impl From<accesskit_winit::Event> for UserEvent {
    fn from(e: accesskit_winit::Event) -> Self {
        UserEvent::AccessKit(e)
    }
}

/// The pane and command block a context menu was opened on.
#[derive(Debug, Clone)]
struct ContextTarget {
    pane: SessionId,
    block: Option<BlockId>,
    link: Option<links::Openable>,
    /// A file path under the pointer that can be previewed.
    preview: Option<String>,
}

/// Everything needed to start another shell (new tab or split).
struct Spawner {
    program: Option<String>,
    args: Vec<String>,
    scrollback: usize,
    theme: Theme,
    proxy: EventLoopProxy<UserEvent>,
    next_id: u64,
    /// Installed plugins, handed to every new pane.
    plugins: Plugins,
}

impl Spawner {
    /// Start a local shell, or an SSH session when `remote` names a
    /// destination.
    fn spawn(
        &mut self,
        size: WindowSize,
        cwd: Option<String>,
        remote: Option<&str>,
    ) -> Result<(SessionId, TermSession)> {
        let transport: Box<dyn Transport> = match remote {
            // Connects in the background; host-key questions and passwords
            // are asked inside the pane.
            Some(dest) => {
                let opts = ConnectOptions::for_destination(&SshConfig::load_user(), dest);
                Box::new(shellscape_ssh::connect_in_terminal(opts, size))
            }
            None => Box::new(LocalPty::spawn(
                PtyOptions {
                    program: self.program.clone(),
                    args: self.args.clone(),
                    cwd: cwd.map(Into::into),
                    env: vec![("TERM_PROGRAM".into(), APP_NAME.into())],
                    shell_integration: true,
                },
                size,
            )?),
        };
        self.start(size, transport)
    }

    /// Run a session on any transport (shell, SSH, monitor dashboard, …).
    fn start(
        &mut self,
        size: WindowSize,
        transport: Box<dyn Transport>,
    ) -> Result<(SessionId, TermSession)> {
        let id = SessionId(self.next_id);
        self.next_id += 1;
        let proxy = self.proxy.clone();
        let session = TermSession::spawn(
            id,
            transport,
            SessionConfig {
                scrollback: self.scrollback,
                size,
                theme: self.theme,
            },
            Arc::new(move |e: CoreEvent| {
                let _ = proxy.send_event(UserEvent::Core(e));
            }),
        )?;
        log::info!("shell {id:?} started");
        Ok((id, session))
    }
}

/// One terminal in the window.
struct Pane {
    session: TermSession,
    grid: (u16, u16),
    /// Where it was last laid out (physical pixels, padding included).
    rect: Rect,
    /// The last snapshot drawn: maps pointer rows to lines (folds included).
    view: ScreenSnapshot,
    /// Open find bar, if any.
    search: Option<search::Search>,
    /// SSH destination this pane is connected to; new tabs and splits
    /// from it go to the same place.
    remote: Option<String>,
    /// Finished blocks already checked for tabular output (`None` = not
    /// a table).
    tables: HashMap<BlockId, Option<Arc<shellscape_table::Table>>>,
    /// Open table view, covering the pane.
    table: Option<table::TableUi>,
    /// Plugins, for their table parsers.
    plugins: Plugins,
    /// Card buttons as last drawn (fold, copy, rerun).
    chips: Vec<blocks::Chip>,
    /// Directory when output last arrived in a background tab: the tab bar
    /// shows its name.
    seen_cwd: Option<String>,
}

impl Pane {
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

    /// Re-run the search (new query or new output).
    fn refresh_search(&mut self) {
        let anchor = search::view_last_line(&self.view);
        if let Some(s) = &mut self.search {
            s.update(&self.session, anchor);
        }
    }

    /// Search again and show the current match.
    fn search_edited(&mut self) {
        self.refresh_search();
        if let Some(m) = self.search.as_ref().and_then(search::Search::focused) {
            search::reveal(&self.session, &self.view, m);
        }
    }

    /// Step to the next match and show it.
    fn search_step(&mut self, older: bool) {
        self.refresh_search();
        if let Some(m) = self.search.as_mut().and_then(|s| s.step(older)) {
            search::reveal(&self.session, &self.view, m);
        }
    }

    /// Open the find bar, seeded with a one-line selection.
    fn open_search(&mut self, regex: bool) {
        if self.search.is_some() {
            return;
        }
        let mut s = search::Search::new(regex);
        if let Some(text) = self.session.selection_text()
            && !text.trim().is_empty()
            && !text.trim_end().contains('\n')
        {
            s.insert(text.trim_end());
        }
        self.search = Some(s);
        self.search_edited();
    }

    /// Check newly finished blocks for tabular output (once per block).
    fn scan_tables(&mut self) {
        // The output can't be read now; look again afterwards.
        if self.session.mouse_mode().alt_screen {
            return;
        }
        let blocks = self.session.blocks();
        // Tables whose output has left the scrollback can't be opened any
        // more; a large one takes megabytes.
        let oldest = self.session.oldest_line();
        self.tables.retain(|id, _| {
            blocks
                .binary_search_by_key(&id.0, |b| b.id.0)
                .is_ok_and(|i| blocks[i].end_line.is_some_and(|end| end > oldest))
        });
        for b in blocks {
            // Gone from the scrollback (or empty): nothing to read.
            if b.end_line.is_none_or(|end| end <= oldest) {
                continue;
            }
            if !matches!(b.state, BlockState::Finished { .. }) || self.tables.contains_key(&b.id) {
                continue;
            }
            let found = self
                .session
                .block_output(b.id)
                // Without its first lines (the header) it is no table.
                .filter(|_| b.output_line >= Some(self.session.oldest_line()))
                .and_then(|out| table::detect(&b, &out, &self.plugins));
            if let Some(t) = &found {
                log::info!(
                    "block {:?} output is a {:?} table ({} rows)",
                    b.id,
                    t.kind,
                    t.rows.len()
                );
            }
            self.tables.insert(b.id, found);
        }
    }

    fn has_table(&self, id: BlockId) -> bool {
        self.tables.get(&id).is_some_and(Option::is_some)
    }

    /// Open the table view for a block (or close it if already open).
    fn toggle_table(&mut self, id: Option<BlockId>) {
        if self.table.take().is_some() {
            return;
        }
        self.scan_tables();
        self.search = None;
        let blocks = self.session.blocks();
        let id = id.or_else(|| table::last_with_table(&blocks, |id| self.has_table(id)));
        let Some(id) = id else { return };
        let (Some(Some(t)), Some(b)) = (self.tables.get(&id), blocks.iter().find(|b| b.id == id))
        else {
            return;
        };
        self.table = Some(table::TableUi::new(b, t.clone()));
    }

    /// The shell is waiting at a prompt (safe to type a command).
    fn at_prompt(&self) -> bool {
        !self.session.mouse_mode().alt_screen
            && self
                .session
                .blocks()
                .last()
                .is_some_and(|b| b.state == BlockState::Prompt)
    }

    /// Carry out what the table view asked for.
    fn table_outcome(
        &mut self,
        outcome: table::Outcome,
        clipboard: &mut clipboard::Clipboard,
        proxy: &EventLoopProxy<UserEvent>,
    ) {
        use shellscape_table::ActionKind;
        let action = match outcome {
            table::Outcome::Close => {
                self.table = None;
                return;
            }
            table::Outcome::Act(a) => a,
            table::Outcome::Redraw | table::Outcome::Ignored => return,
        };
        log::info!("table action: {action:?}");
        match action.kind {
            ActionKind::Run(cmd) => {
                if !self.at_prompt() {
                    if let Some(t) = &mut self.table {
                        t.set_flash("命令还在运行，等它结束再试");
                    }
                    return;
                }
                // Ctrl+U clears anything half-typed at the prompt.
                self.session.scroll(i32::MIN / 2);
                let cmd = if cfg!(windows) && self.remote.is_none() {
                    clipboard::powershell_quotes(&cmd)
                } else {
                    cmd
                };
                let _ = self.session.write(b"\x15");
                self.type_text(&cmd);
                let _ = self.session.write(b"\r");
                self.table = None;
            }
            ActionKind::Copy(text) => {
                clipboard.set_text(&text);
                if let Some(t) = &mut self.table {
                    t.set_flash(format!("已复制：{}", text.lines().next().unwrap_or("")));
                }
            }
            ActionKind::Open(name) if self.remote.is_some() => {
                let dest = self.remote.clone().unwrap_or_default();
                let ls_dir = self
                    .table
                    .as_ref()
                    .and_then(|t| listed_dir(&t.table().source));
                remote_open::start(
                    dest.clone(),
                    self.session.cwd(),
                    ls_dir,
                    name.clone(),
                    proxy.clone(),
                );
                if let Some(t) = &mut self.table {
                    t.set_flash(format!("正在从 {dest} 下载 {name}，下好就打开"));
                }
            }
            ActionKind::Preview(name) => {
                let req = if self.remote.is_some() {
                    let ls_dir = self
                        .table
                        .as_ref()
                        .and_then(|t| listed_dir(&t.table().source));
                    Some(preview::Request {
                        path: name.clone(),
                        ls_dir,
                    })
                } else {
                    self.resolve_path(&name)
                        .map(|p| preview::Request::new(p.display().to_string()))
                };
                match req {
                    Some(req) => {
                        let _ = proxy.send_event(UserEvent::Preview(req));
                        self.table = None;
                    }
                    None => {
                        if let Some(t) = &mut self.table {
                            t.set_flash(format!("本机找不到 {name}"));
                        }
                    }
                }
            }
            ActionKind::Open(name) => {
                let msg = match self.resolve_path(&name) {
                    Some(path) => match links::open_file(&path) {
                        Ok(()) => format!("已打开：{}", path.display()),
                        Err(e) => format!("打开失败：{e}"),
                    },
                    None => format!("本机找不到 {name}（远程主机上的文件？）"),
                };
                if let Some(t) = &mut self.table {
                    t.set_flash(msg);
                }
            }
        }
    }

    /// A name from a listing, as a local path: relative to the directory
    /// `ls` listed (when it listed one) and the shell's directory.
    fn resolve_path(&self, name: &str) -> Option<std::path::PathBuf> {
        use std::path::PathBuf;
        let mut base = self.session.cwd().map(PathBuf::from).unwrap_or_default();
        if let Some(dir) = self
            .table
            .as_ref()
            .and_then(|t| listed_dir(&t.table().source))
        {
            let dir = expand_home(&dir);
            if dir.is_dir() {
                base = base.join(dir);
            }
        }
        let path = base.join(expand_home(name));
        (!links::on_network(&path) && path.exists()).then_some(path)
    }

    fn toggle_fold(&self, id: BlockId, folded: bool) {
        self.session.set_folded(id, folded);
    }

    fn paste(&self, clipboard: &mut clipboard::Clipboard) {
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

    /// Put text at the prompt without running it.
    fn type_text(&self, text: &str) {
        let bytes = clipboard::encode_typed(text, self.session.bracketed_paste_mode());
        let _ = self.session.write(&bytes);
    }

    /// Tab label: the running command, else the directory, else the title.
    fn label(&self) -> String {
        let running = self
            .session
            .blocks()
            .last()
            .filter(|b| b.state == BlockState::Running)
            .and_then(|b| b.command.clone());
        let home = dirs_home();
        tab_label(
            running.as_deref(),
            self.session.cwd().as_deref(),
            home.as_deref(),
            &self.session.title(),
        )
    }
}

fn dirs_home() -> Option<String> {
    dirs::home_dir().map(|h| h.to_string_lossy().replace('\\', "/"))
}

/// The one directory a listing command was given (`ls -l logs`), if any.
fn listed_dir(src: &shellscape_table::CommandLine) -> Option<String> {
    let dirs: Vec<&String> = src.args.iter().filter(|a| !a.starts_with('-')).collect();
    match dirs.as_slice() {
        [dir] => Some((*dir).clone()),
        _ => None,
    }
}

fn expand_home(p: &str) -> std::path::PathBuf {
    match (p.strip_prefix("~/"), dirs_home()) {
        (Some(rest), Some(home)) => std::path::Path::new(&home).join(rest),
        _ if p == "~" => dirs_home().unwrap_or_default().into(),
        _ => p.into(),
    }
}

/// "vim" while `vim notes.md` runs; "~" or "src" at a prompt.
fn tab_label(running: Option<&str>, cwd: Option<&str>, home: Option<&str>, title: &str) -> String {
    if let Some(cmd) = running
        && let Some(prog) = cmd.split_whitespace().next()
    {
        let name = prog.rsplit(['/', '\\']).next().unwrap_or(prog);
        let name = name
            .strip_suffix(".exe")
            .or_else(|| name.strip_suffix(".EXE"))
            .unwrap_or(name);
        return name.to_owned();
    }
    if let Some(dir) = cwd {
        let dir = &dir.replace('\\', "/");
        if home.is_some_and(|h| h.trim_end_matches('/') == dir.trim_end_matches('/')) {
            return "~".into();
        }
        if let Some(name) = dir.rsplit('/').find(|s| !s.is_empty()) {
            return name.to_owned();
        }
        return "/".into();
    }
    if title.is_empty() {
        "shell".into()
    } else {
        title.to_owned()
    }
}

struct Frontend {
    window: Arc<Window>,
    renderer: Renderer,
    spawner: Spawner,
    panes: HashMap<SessionId, Pane>,
    workspace: Workspace,
    /// In-progress IME composition and caret byte offset within it.
    preedit: ime::Preedit,
    /// Regex mode of the last find bar, reused for the next one.
    search_regex: bool,
    /// Pane and cell under the pointer while the link modifier is held.
    hover_link: Option<(SessionId, GridPoint)>,
    /// Command card under the pointer (highlighted, with buttons).
    hover_card: Option<(SessionId, BlockId)>,
    /// Message in the corner (config reloaded / broken).
    notice: Option<notice::Notice>,
    menus: menu::Menus,
    /// What the open (or last) context menu applies to.
    context: Option<ContextTarget>,
    /// The command palette, while open.
    palette: Option<palette::Palette>,
    /// Scheme shown while browsing the scheme list (`Some(None)` = the
    /// default colors); `None` when the configured theme is showing.
    theme_preview: Option<Option<String>>,
    /// The settings page, while open (drawn over the focused pane).
    settings: Option<settings_page::SettingsPage>,
    /// The plugin market page, while open (drawn like the settings page).
    market: Option<market_page::MarketPage>,
    /// Font size change from Cmd+= / Cmd+- (points), on top of the config.
    font_zoom: f32,
    /// Every pane was closed (nothing worth restoring next time).
    empty: bool,
    /// Inline history suggestion for a pane: the rest of the command.
    suggestion: Option<(SessionId, String)>,
    /// The completion menu under the cursor of a pane, while several
    /// names could finish the path being typed.
    completion: Option<(SessionId, complete_menu::Menu)>,
    /// Prompt input the menu was closed (or used) at: it stays away
    /// until the input changes.
    completion_closed: Option<(SessionId, String)>,
    /// Screen reader bridge (`None` only while it is being updated).
    a11y: Option<accesskit_winit::Adapter>,
    /// Last thing announced to the screen reader.
    announcement: String,
    /// The server list on the left.
    sidebar: sidebar::Sidebar,
    sidebar_shown: bool,
    /// Its width in cells.
    sidebar_cells: u16,
    /// Sidebar connections waiting to open their tools.
    pending_tools: Vec<PendingTools>,
}

impl Frontend {
    fn focused(&self) -> &Pane {
        &self.panes[&self.workspace.focused()]
    }

    fn focused_mut(&mut self) -> &mut Pane {
        self.panes
            .get_mut(&self.workspace.focused())
            .expect("focused pane exists")
    }

    /// Below the tab bar (shown once there are two tabs or more), right
    /// of the sidebar.
    fn content_area(&self) -> Rect {
        let (w, h) = self.renderer.surface_size();
        let top = if self.workspace.tabs().len() > 1 {
            self.renderer.tab_bar_height()
        } else {
            0.0
        };
        let left = self.sidebar_width();
        Rect::new(left, top, (w - left).max(1.0), (h - top).max(1.0))
    }

    /// Width of the sidebar in physical pixels; 0 when hidden or when the
    /// window is too narrow to spare it.
    fn sidebar_width(&self) -> f32 {
        if !self.sidebar_shown {
            return 0.0;
        }
        let w = self.renderer.sidebar_width(self.sidebar_cells);
        let (total, _) = self.renderer.surface_size();
        if total < w * 3.0 { 0.0 } else { w }
    }

    /// The sidebar line under a pixel: `Some(None)` is the title (with
    /// whether it is on its "+"), `Some(Some(n))` list line `n`.
    fn sidebar_hit(&self, (x, y): (f64, f64)) -> Option<(Option<usize>, bool)> {
        let w = self.sidebar_width();
        if w <= 0.0 || x as f32 >= w {
            return None;
        }
        let row_h = self.renderer.sidebar_row_height();
        let line = (y as f32 / row_h).floor().max(0.0) as usize;
        if line == 0 {
            let (cw, _) = self.renderer.cell_size();
            return Some((None, x as f32 >= w - cw * 3.0));
        }
        Some((Some(line - 1), false))
    }

    /// How many list lines fit under the sidebar's title.
    fn sidebar_fit(&self) -> usize {
        let (_, h) = self.renderer.surface_size();
        let row_h = self.renderer.sidebar_row_height().max(1.0);
        ((h / row_h).floor() as usize).saturating_sub(1)
    }

    /// SSH destinations with a pane open, for the "已打开" hints.
    fn connected_hosts(&self) -> std::collections::HashSet<&str> {
        self.panes
            .values()
            .filter_map(|p| p.remote.as_deref())
            .collect()
    }

    /// The sidebar as the renderer draws it.
    fn sidebar_rows(&self) -> Vec<SidebarRow> {
        let connected = self.connected_hosts();
        let grouped = !self.sidebar.groups().is_empty();
        // Fixed traffic-light colors: theme greens and reds are often dull.
        let theme = self.spawner.theme;
        let green = shellscape_core::Rgb::new(0x3f, 0xc2, 0x6b);
        let red = shellscape_core::Rgb::new(0xe5, 0x5b, 0x5b);
        let gray = overlay::mix(theme.foreground, theme.background);
        self.sidebar
            .visible_rows(self.sidebar_fit())
            .into_iter()
            .map(|row| match row {
                sidebar::Row::Group {
                    name,
                    count,
                    collapsed,
                } => SidebarRow {
                    label: format!("{} {name}", if collapsed { "▸" } else { "▾" }),
                    hint: Some(count.to_string()),
                    header: true,
                    ..SidebarRow::default()
                },
                sidebar::Row::Host(i) => {
                    let h = &self.sidebar.hosts()[i];
                    let dot = match self.sidebar.status(&h.dest) {
                        Some(Reach::Online) => green,
                        Some(Reach::Offline) => red,
                        Some(Reach::Unknown) | None => gray,
                    };
                    SidebarRow {
                        label: h.label.clone(),
                        hint: connected.contains(h.dest.as_str()).then(|| "已打开".into()),
                        dot: Some(dot),
                        indent: grouped,
                        selected: self.sidebar.selected.as_deref() == Some(h.dest.as_str()),
                        ..SidebarRow::default()
                    }
                }
                sidebar::Row::Empty => SidebarRow {
                    label: "＋ 添加服务器".into(),
                    header: true,
                    ..SidebarRow::default()
                },
            })
            .collect()
    }

    fn layout(&self) -> Vec<(SessionId, Rect)> {
        self.workspace
            .layout(self.content_area(), self.renderer.divider())
    }

    /// Fit every pane (background tabs too) to its rectangle and resize
    /// its terminal.
    fn relayout(&mut self) {
        let (cw, ch) = self.renderer.cell_size();
        let (area, gap) = (self.content_area(), self.renderer.divider());
        let all: Vec<_> = (0..self.workspace.tabs().len())
            .flat_map(|i| self.workspace.layout_tab(i, area, gap))
            .collect();
        for (id, rect) in all {
            let grid = self.renderer.grid_size(rect);
            let Some(pane) = self.panes.get_mut(&id) else {
                continue;
            };
            pane.rect = rect;
            if grid != pane.grid {
                pane.grid = grid;
                let _ = pane.session.resize(WindowSize {
                    cols: grid.0,
                    rows: grid.1,
                    cell_width: cw as u16,
                    cell_height: ch as u16,
                });
            }
        }
        self.update_title();
        self.window.request_redraw();
    }

    /// The layout to reopen next time.
    fn saved(&self) -> restore::Saved {
        let size = self.window.inner_size();
        let scale = self.window.scale_factor();
        let window = (
            (size.width as f64 / scale).round() as u32,
            (size.height as f64 / scale).round() as u32,
        );
        let tabs = self
            .workspace
            .tabs()
            .iter()
            .map(|tab| {
                let shape = tab.shape();
                let focus = shape
                    .panes()
                    .iter()
                    .position(|id| **id == tab.focused())
                    .unwrap_or(0);
                let specs = shape.map(&mut |id| {
                    self.panes
                        .get(id)
                        .map(|p| restore::PaneSpec {
                            cwd: p.session.cwd(),
                            remote: p.remote.clone(),
                        })
                        .unwrap_or_default()
                });
                restore::SavedTab {
                    focus,
                    layout: restore::Node::from_shape(&specs),
                }
            })
            .collect();
        restore::Saved::new(Some(window), self.workspace.active_index(), tabs)
    }

    fn update_title(&self) {
        let title = self.focused().session.title();
        self.window
            .set_title(if title.is_empty() { APP_NAME } else { &title });
    }

    /// Start a shell like the focused pane: same directory (local) or the
    /// same server (SSH), same size.
    fn spawn(&mut self) -> Option<SessionId> {
        let remote = self.focused().remote.clone();
        self.spawn_with(remote)
    }

    /// Size of the focused pane, for a new one.
    fn focused_size(&self) -> WindowSize {
        let (cw, ch) = self.renderer.cell_size();
        let focused = self.focused();
        WindowSize {
            cols: focused.grid.0,
            rows: focused.grid.1,
            cell_width: cw as u16,
            cell_height: ch as u16,
        }
    }

    /// Start a shell sized like the focused pane; `remote` = SSH destination.
    fn spawn_with(&mut self, remote: Option<String>) -> Option<SessionId> {
        let size = self.focused_size();
        let cwd = self.focused().session.cwd();
        let started = self.spawner.spawn(size, cwd, remote.as_deref());
        self.add_pane(started, size, remote)
    }

    /// The focused pane's server connection, for side panes.
    fn focused_server(&self, what: &str) -> std::result::Result<(String, SshClient), String> {
        let Some(dest) = self.focused().remote.clone() else {
            return Err(format!("{what}需要先连上服务器（当前是本地窗格）"));
        };
        let opts = ConnectOptions::for_destination(&SshConfig::load_user(), &dest);
        match shellscape_ssh::shared_client(&opts) {
            Some(c) => Ok((dest, c)),
            None => Err(format!("还没连上 {dest}")),
        }
    }

    /// Open a side pane beside the focused one (it gets the focus).
    fn open_side_pane(
        &mut self,
        remote: Option<String>,
        transport: Box<dyn Transport>,
        size: WindowSize,
        dir: SplitDir,
    ) -> std::result::Result<(), String> {
        let started = self.spawner.start(size, transport);
        let id = self.add_pane(started, size, remote).ok_or("窗格没能打开")?;
        self.workspace.split(id, dir);
        self.relayout();
        Ok(())
    }

    /// Open the resource monitor for the focused pane's server as a split.
    /// `Err` explains why it can't (not a remote pane, not connected).
    fn open_monitor(&mut self) -> std::result::Result<(), String> {
        self.open_monitor_split(SplitDir::Right)
    }

    fn open_monitor_split(&mut self, dir: SplitDir) -> std::result::Result<(), String> {
        let (dest, client) = self.focused_server("资源监控")?;
        let size = self.focused_size();
        let pane = shellscape_ssh::MonitorPane::open(client, size);
        self.open_side_pane(Some(dest), Box::new(pane), size, dir)
    }

    /// Files on the right of a remote shell, the monitor under them; the
    /// focus goes back to where it was.
    fn open_tools(&mut self, shell: SessionId) -> std::result::Result<(), String> {
        let before = self.workspace.focused();
        self.workspace.focus(shell);
        let r = self
            .open_files()
            .and_then(|_| self.open_monitor_split(SplitDir::Down));
        self.workspace.focus(before);
        self.update_title();
        self.window.request_redraw();
        r
    }

    /// Browse the focused pane's server (from its directory if known).
    fn open_files(&mut self) -> std::result::Result<(), String> {
        let (dest, client) = self.focused_server("文件浏览")?;
        let size = self.focused_size();
        let session = &self.focused().session;
        // OSC 7 if the remote shell sends it, else the "user@host: dir" title.
        let start = session
            .cwd()
            .or_else(|| shellscape_ssh::browser_view::dir_from_title(&session.title()));
        let downloads = dirs::download_dir()
            .or_else(|| dirs::home_dir().map(|h| h.join("Downloads")))
            .unwrap_or_else(std::env::temp_dir);
        let pane = shellscape_ssh::FileBrowserPane::open(client, start, downloads, size);
        self.open_side_pane(Some(dest), Box::new(pane), size, SplitDir::Right)
    }

    /// Preview a file beside the focused pane: from this machine for a
    /// local pane, over SFTP for an SSH pane.
    fn open_preview(&mut self, req: preview::Request) -> std::result::Result<(), String> {
        let size = self.focused_size();
        let session = &self.focused().session;
        let cwd = session.cwd();
        let title = session.title();
        let (remote, source): (Option<String>, Box<dyn shellscape_preview::Source>) =
            if self.focused().remote.is_some() {
                let (dest, client) = self.focused_server("预览")?;
                let cwd = cwd.or_else(|| shellscape_ssh::browser_view::dir_from_title(&title));
                let src = preview::RemoteSource::new(dest.clone(), client, cwd, req.ls_dir);
                (Some(dest), Box::new(src))
            } else {
                let src = shellscape_preview::LocalSource {
                    cwd: cwd.map(std::path::PathBuf::from),
                };
                (None, Box::new(src))
            };
        log::info!("preview {:?} (remote {remote:?})", req.path);
        let pane = shellscape_preview::PreviewPane::open(source, req.path, size);
        self.open_side_pane(remote, Box::new(pane), size, SplitDir::Right)
    }

    fn add_pane(
        &mut self,
        started: Result<(SessionId, TermSession)>,
        size: WindowSize,
        remote: Option<String>,
    ) -> Option<SessionId> {
        match started {
            Ok((id, session)) => {
                self.panes.insert(
                    id,
                    Pane {
                        session,
                        grid: (size.cols, size.rows),
                        rect: Rect::default(),
                        view: ScreenSnapshot::default(),
                        search: None,
                        remote,
                        tables: HashMap::new(),
                        table: None,
                        chips: Vec::new(),
                        seen_cwd: None,
                        plugins: self.spawner.plugins.clone(),
                    },
                );
                Some(id)
            }
            Err(e) => {
                log::error!("failed to start a shell: {e:#}");
                None
            }
        }
    }

    /// Drop a pane. Returns `true` when it was the last one.
    fn remove(&mut self, id: SessionId) -> bool {
        if let Some(pane) = self.panes.remove(&id) {
            pane.session.close();
        }
        match self.workspace.close(id) {
            Closed::Everything => {
                self.empty = true;
                true
            }
            Closed::NotFound => false,
            Closed::Pane | Closed::Tab => {
                self.relayout();
                false
            }
        }
    }

    /// Remember what's under `at` in the focused pane and describe it for
    /// the context menu.
    fn context_at(&mut self, at: GridPoint) -> menu_model::ContextInfo {
        let id = self.workspace.focused();
        let pane = &self.panes[&id];
        let blocks = pane.session.blocks();
        let block = pane
            .view
            .line_at_row(at.row)
            .and_then(|line| blocks::block_at(&blocks, line, pane.view.cursor_line))
            .and_then(|b| blocks.iter().find(|x| x.id == b));
        // Rerun only at an idle prompt, never into a running program.
        let idle = !pane.view.alt_screen
            && blocks
                .last()
                .is_none_or(|b| b.state == BlockState::Prompt || b.end_line.is_some());
        let link = self.link_under(id, at).map(|(_, open)| open);
        // Local: an existing file. Remote: any path (checked when read).
        let preview = match &link {
            Some(links::Openable::File(p)) if p.is_file() => Some(p.display().to_string()),
            _ if pane.remote.is_some() => {
                match shellscape_core::link_at(&pane.view, at.row, at.col).map(|h| h.target) {
                    Some(shellscape_core::LinkTarget::Path { path, .. }) => Some(path),
                    _ => None,
                }
            }
            _ => None,
        };
        self.context = Some(ContextTarget {
            pane: id,
            block: block.map(|b| b.id),
            link: link.clone(),
            preview: preview.clone(),
        });
        menu_model::ContextInfo {
            has_selection: pane.session.selection_text().is_some(),
            block_has_output: block.is_some_and(|b| b.foldable()),
            block_folded: block.is_some_and(|b| b.folded),
            block_has_table: block.is_some_and(|b| pane.has_table(b.id)),
            rerun: block
                .and_then(|b| b.command.clone())
                .filter(|c| idle && !c.trim().is_empty()),
            link: link.map(|l| l.text()),
            preview,
        }
    }

    /// The finished command card under a pixel, if any.
    fn card_under(&self, pos: (f64, f64)) -> Option<(SessionId, BlockId)> {
        let id = self.pane_at(pos)?;
        let pane = &self.panes[&id];
        if pane.view.alt_screen || pane.table.is_some() {
            return None;
        }
        let (at, _) = self.pointer_cell(pane, pos);
        let line = pane.view.line_at_row(at.row)?;
        blocks::card_at(&pane.session.blocks(), line, pane.view.cursor_line).map(|b| (id, b))
    }

    /// The openable link at a cell of a pane, as last drawn.
    fn link_under(&self, id: SessionId, at: GridPoint) -> Option<(LinkHit, links::Openable)> {
        let pane = self.panes.get(&id)?;
        let cwd = pane.session.cwd();
        links::find(
            &pane.view,
            at.row,
            at.col,
            cwd.as_deref(),
            pane.remote.is_some(),
        )
    }

    /// Run a context-menu item on the remembered target.
    fn context_action(&mut self, id: &str, clipboard: &mut clipboard::Clipboard) {
        let Some(target) = self.context.clone() else {
            return;
        };
        match (id, &target.link) {
            (menu_model::CTX_OPEN_LINK, Some(link)) => return links::open(link),
            (menu_model::CTX_COPY_LINK, Some(link)) => return clipboard.set_text(&link.text()),
            _ => {}
        }
        let Some(pane) = self.panes.get(&target.pane) else {
            return;
        };
        let blocks = pane.session.blocks();
        let Some(block) = target.block.and_then(|b| blocks.iter().find(|x| x.id == b)) else {
            return;
        };
        match id {
            menu_model::CTX_COPY_OUTPUT => {
                if let Some(text) = pane.session.block_output(block.id) {
                    clipboard.set_text(&text);
                }
            }
            menu_model::CTX_TOGGLE_FOLD => pane.toggle_fold(block.id, !block.folded),
            menu_model::CTX_TABLE => {
                let id = block.id;
                if let Some(pane) = self.panes.get_mut(&target.pane) {
                    pane.table = None;
                    pane.toggle_table(Some(id));
                }
            }
            menu_model::CTX_RERUN => {
                if let Some(cmd) = &block.command {
                    pane.session.scroll(i32::MIN / 2);
                    let bracketed = cmd.contains('\n') && pane.session.bracketed_paste_mode();
                    let mut bytes = clipboard::encode_paste(cmd, bracketed);
                    bytes.push(b'\r');
                    let _ = pane.session.write(&bytes);
                }
            }
            _ => {}
        }
        self.window.request_redraw();
    }

    /// The pane under a pixel, if any.
    fn pane_at(&self, (x, y): (f64, f64)) -> Option<SessionId> {
        self.workspace.pane_at(
            self.content_area(),
            self.renderer.divider(),
            x as f32,
            y as f32,
        )
    }

    /// The tab under a pixel, when the tab bar is shown.
    fn tab_at(&self, (x, y): (f64, f64)) -> Option<usize> {
        let n = self.workspace.tabs().len();
        if n < 2 {
            return None;
        }
        self.renderer
            .tab_rects(n, self.sidebar_width())
            .iter()
            .position(|r| r.contains(x as f32, y as f32))
    }

    fn pointer_cell(&self, pane: &Pane, (x, y): (f64, f64)) -> (GridPoint, CellSide) {
        let (col, row, right) = self.renderer.cell_at(pane.rect, x as f32, y as f32);
        let side = if right {
            CellSide::Right
        } else {
            CellSide::Left
        };
        (GridPoint { col, row }, side)
    }

    /// Apply what a key press in the focused pane's find bar asked for.
    fn search_key(&mut self, outcome: search::KeyOutcome) {
        use search::KeyOutcome;
        let pane = self.focused_mut();
        match outcome {
            KeyOutcome::Edited => pane.search_edited(),
            KeyOutcome::Step(older) => pane.search_step(older),
            KeyOutcome::ToggleRegex => {
                if let Some(s) = &mut pane.search {
                    s.regex = !s.regex;
                    let regex = s.regex;
                    pane.search_edited();
                    self.search_regex = regex;
                }
            }
            KeyOutcome::Close => pane.search = None,
            KeyOutcome::Ignored => return,
        }
        self.window.request_redraw();
    }

    /// Whether output in pane `id` changes what the window shows. A flood in
    /// a background tab must not redraw the one in front all the time.
    fn output_shows(&mut self, id: SessionId) -> bool {
        if self.layout().iter().any(|(p, _)| *p == id) {
            return true;
        }
        let Some(pane) = self.panes.get_mut(&id) else {
            return false;
        };
        let cwd = pane.session.cwd();
        let moved = cwd != pane.seen_cwd;
        pane.seen_cwd = cwd;
        moved
    }

    fn tab_titles(&self) -> Vec<String> {
        self.workspace
            .tabs()
            .iter()
            .map(|t| {
                self.panes
                    .get(&t.focused())
                    .map_or_else(String::new, Pane::label)
            })
            .collect()
    }

    fn open_palette(&mut self, keys: &Keymap) {
        let hosts = shellscape_ssh::SshConfig::load_user().hosts();
        let mut items = menu_model::palette_items(keys, &self.tab_titles(), &hosts);
        items.extend(
            self.spawner
                .plugins
                .commands()
                .into_iter()
                .map(|c| palette::Item {
                    label: format!("{}：{}", c.plugin, c.title),
                    keywords: format!("plugin 插件 {} {}", c.plugin, c.keywords),
                    id: c.id,
                    hint: None,
                }),
        );
        self.palette = Some(palette::Palette::new(items));
        self.window.request_redraw();
    }

    /// Open the settings page over the focused pane.
    fn open_settings(&mut self, config: &Config, keys: &Keymap) {
        let fonts = self.renderer.font_families();
        let mac = cfg!(target_os = "macos");
        self.settings = Some(settings_page::SettingsPage::new(config, keys, mac, fonts));
        self.market = None;
        self.palette = None;
        self.window.request_redraw();
    }

    /// Open the plugin market over the focused pane.
    fn open_market(&mut self, config: &Config, config_path: Option<&std::path::Path>) {
        let Some(path) = config_path else {
            log::warn!("market: no config directory");
            return;
        };
        let dir = Plugins::default_dir(path);
        let url = config
            .market
            .index
            .clone()
            .filter(|u| !u.trim().is_empty())
            .unwrap_or_else(|| shellscape_market::DEFAULT_INDEX.to_owned());
        let proxy = self.spawner.proxy.clone();
        let wake = std::sync::Arc::new(move || {
            let _ = proxy.send_event(UserEvent::Market);
        });
        self.market = Some(market_page::MarketPage::new(
            url,
            dir,
            config.colors.scheme.clone(),
            wake,
        ));
        self.settings = None;
        self.palette = None;
        self.window.request_redraw();
    }

    /// The choices for one setting.
    fn open_setting(&mut self, key: &str, config: &Config) {
        let fonts = self.renderer.font_families();
        let schemes: Vec<String> = self
            .spawner
            .plugins
            .themes()
            .into_iter()
            .map(|t| t.name)
            .collect();
        let (items, free, placeholder) = settings::options(key, config, &fonts, &schemes);
        let mut p = palette::Palette::new(items);
        p.placeholder = placeholder.into();
        p.free_input = free;
        p.select_where(|i| i.hint.is_some());
        self.palette = Some(p);
        self.window.request_redraw();
    }

    /// The command guide: straight into the form for the command typed
    /// at the prompt (`docker run` → its form), else the list of forms.
    fn open_guide(&mut self) {
        let typed = self
            .focused()
            .session
            .prompt_input()
            .and_then(|i| guide::for_input(&i.text));
        let p = match typed {
            Some(t) => palette::Palette::form(guide::Form::new(t)),
            None => {
                let mut p = palette::Palette::new(guide::items());
                p.placeholder = "选择要生成的命令：填几个空，自动拼好并解释每一部分".into();
                p
            }
        };
        self.palette = Some(p);
        self.window.request_redraw();
    }

    /// Put a command from the guide at the focused prompt, in place of
    /// what was typed there, without running it.
    fn insert_command(&mut self, cmd: &str) {
        let pane = self.focused();
        pane.session.scroll(i32::MIN / 2);
        let mut bytes = Vec::new();
        if let Some(input) = pane.session.prompt_input()
            && input.at_end
        {
            // Erase the typed text (DEL works in every shell's line editor).
            let n = input.text.trim_end().chars().count();
            bytes.extend(std::iter::repeat_n(0x7f, n));
        }
        let _ = pane.session.write(&bytes);
        pane.type_text(cmd);
    }

    /// The first-launch tour (see `welcome`).
    fn open_welcome(&mut self, keys: &Keymap) {
        let mut p = palette::Palette::new(welcome::items(keys));
        p.placeholder = welcome::PLACEHOLDER.into();
        self.palette = Some(p);
        self.window.request_redraw();
    }

    /// Type a dropped file's path (shell-quoted) into the focused pane.
    fn drop_file(&self, path: &str) {
        let pane = self.focused();
        if let Some(dest) = &pane.remote {
            upload::start(
                self.workspace.focused(),
                dest.clone(),
                pane.session.cwd(),
                path.into(),
                self.spawner.proxy.clone(),
            );
            self.window.focus_window();
            return;
        }
        let mut path = clipboard::shell_quote(path);
        if cfg!(windows) {
            path = clipboard::powershell_quotes(&path);
        }
        pane.type_text(&format!("{path} "));
        self.window.focus_window();
    }

    /// Log the layout for scripted tests: tabs, panes, sizes, directories.
    fn dump(&self) {
        if self.sidebar_width() > 0.0 {
            let rows: Vec<String> = self
                .sidebar_rows()
                .iter()
                .map(|r| {
                    let mut s = r.label.clone();
                    if let Some(h) = &r.hint {
                        s.push_str(&format!(" [{h}]"));
                    }
                    if r.selected {
                        s.push_str(" *");
                    }
                    s
                })
                .collect();
            log::info!(
                "dump: sidebar width={} rows={rows:?} pending_tools={}",
                self.sidebar_width(),
                self.pending_tools.len()
            );
        } else {
            log::info!("dump: sidebar hidden");
        }
        let tabs = self.workspace.tabs().len();
        log::info!(
            "dump: tabs={tabs} active={} focused={:?} window={:?}",
            self.workspace.active_index() + 1,
            self.workspace.focused().0,
            self.renderer.surface_size(),
        );
        for (i, tab) in self.workspace.tabs().iter().enumerate() {
            for id in tab.sessions() {
                let Some(p) = self.panes.get(&id) else {
                    continue;
                };
                log::info!(
                    "dump:   tab {} pane {} rect=({},{} {}x{}) grid={}x{} cwd={:?} label={:?}",
                    i + 1,
                    id.0,
                    p.rect.x,
                    p.rect.y,
                    p.rect.w,
                    p.rect.h,
                    p.grid.0,
                    p.grid.1,
                    p.session.cwd(),
                    p.label(),
                );
                for img in p.session.snapshot().images {
                    log::info!(
                        "dump:   image {}x{} px at row {} col {} size {}x{} cells",
                        img.image.width,
                        img.image.height,
                        img.row,
                        img.col,
                        img.cols,
                        img.rows,
                    );
                }
                if let Some(t) = &p.table {
                    let tb = t.table();
                    let sel = t.selected_row().map(|r| tb.rows[r].cells.join(" | "));
                    log::info!(
                        "dump:   table block={:?} kind={:?} columns={:?} rows={}/{} sort={:?} filter={:?} selected={:?} armed={:?}",
                        t.block.0,
                        tb.kind,
                        tb.columns
                            .iter()
                            .map(|c| c.name.as_str())
                            .collect::<Vec<_>>(),
                        t.visible_rows().len(),
                        tb.rows.len(),
                        t.sort(),
                        t.filter(),
                        sel,
                        t.armed().map(|a| &a.kind),
                    );
                }
                let found = p.tables.values().filter(|t| t.is_some()).count();
                log::info!("dump:   blocks recognised as tables: {found}");
                for c in &p.chips {
                    log::info!(
                        "dump:   card chip block={:?} {:?} row={} cols={}..{}",
                        c.block.0,
                        c.action,
                        c.row,
                        c.start,
                        c.end
                    );
                }
                if let Some(s) = &p.search {
                    log::info!(
                        "dump:   search query={:?} regex={} matches={} status={:?} focused={:?} top_line={}",
                        s.query,
                        s.regex,
                        s.count(),
                        s.status(),
                        s.focused(),
                        p.view.top_line(),
                    );
                }
            }
        }
    }

    /// Where the input method's text goes.
    fn ime_target(&self) -> ime::Target {
        let pane = self.focused();
        ime::Open {
            palette: self.palette.is_some(),
            settings: self.settings.is_some(),
            market: self.market.is_some(),
            table: pane.table.is_some(),
            search: pane.search.is_some(),
        }
        .target()
    }

    fn redraw(&mut self) {
        if self.notice.as_ref().is_some_and(notice::Notice::expired) {
            self.notice = None;
        }
        let focus = self.workspace.focused();
        let target = self.ime_target();
        // Cell of the input method's caret in the focused pane.
        let mut ime_at = None;
        let mut frames = Vec::new();
        for (id, rect) in self.layout() {
            let Some(pane) = self.panes.get_mut(&id) else {
                continue;
            };
            pane.scan_tables();
            let mut snap = pane.session.snapshot();
            let settings_here = id == focus && self.settings.is_some();
            let market_here = id == focus && self.market.is_some();
            // Full-screen programs own the whole screen: no blocks there.
            pane.chips.clear();
            let decorations = if let Some(page) = self.settings.as_mut().filter(|_| settings_here) {
                // The page covers the pane; images would show through.
                snap.images.clear();
                page.draw(&mut snap);
                Vec::new()
            } else if let Some(page) = self.market.as_mut().filter(|_| market_here) {
                snap.images.clear();
                page.draw(
                    &mut snap,
                    (target == ime::Target::Market).then_some(&self.preedit),
                );
                ime_at = Some((snap.cursor.col, snap.cursor.row));
                Vec::new()
            } else if snap.alt_screen {
                Vec::new()
            } else if let Some(t) = &mut pane.table {
                // The table covers the output; images would show through.
                snap.images.clear();
                let here = id == focus && target == ime::Target::Table;
                let at = t.draw(&mut snap, here.then_some(&self.preedit));
                if here {
                    ime_at = at;
                }
                Vec::new()
            } else {
                let blocks = pane.session.blocks();
                blocks::label_folds(&mut snap);
                table::draw_badges(&mut snap, &blocks, |id| pane.has_table(id));
                let ctx = blocks::CardContext {
                    hovered: self.hover_card.filter(|(p, _)| *p == id).map(|(_, b)| b),
                    idle: blocks
                        .last()
                        .is_none_or(|b| b.state == BlockState::Prompt || b.end_line.is_some()),
                };
                pane.chips = blocks::draw_cards(&mut snap, &blocks, &ctx, |b| {
                    if pane.has_table(b) {
                        shellscape_core::CellWidth::width(table::BADGE) + 1
                    } else {
                        0
                    }
                });
                blocks::decorations(&blocks, |l| snap.row_of_line(l), snap.cursor_line)
            };
            if let Some((hid, at)) = self.hover_link
                && hid == id
                && let Some((hit, _)) = links::find(
                    &snap,
                    at.row,
                    at.col,
                    pane.session.cwd().as_deref(),
                    pane.remote.is_some(),
                )
            {
                links::underline(&mut snap, &hit);
            }
            if let Some(s) = &pane.search {
                s.highlight(&mut snap);
                let here = id == focus && target == ime::Target::Search;
                let at = s.draw_bar(&mut snap, here.then_some(&self.preedit));
                if here {
                    ime_at = at;
                }
            }
            // History suggestion: the rest of the command in gray after
            // the cursor (→ accepts it).
            if let Some((sid, rest)) = &self.suggestion
                && *sid == id
                && self.preedit.is_empty()
                && snap.cursor.visible
            {
                let fg = overlay::mix(snap.default_fg, snap.default_bg);
                let (row, col) = (snap.cursor.row, snap.cursor.col);
                overlay::put_text(&mut snap, row, col, rest, fg, CellFlags::default());
            }
            if let Some((mid, menu)) = &mut self.completion
                && *mid == id
            {
                if self.preedit.is_empty() && self.palette.is_none() {
                    menu.draw(&mut snap);
                } else {
                    menu.area = None;
                }
            }
            if id == focus && target == ime::Target::Terminal {
                ime::overlay(&mut snap, &self.preedit);
                if ime::cursor_in_view(&snap) {
                    ime_at = Some((snap.cursor.col, snap.cursor.row));
                }
            }
            if id == focus
                && let Some(n) = &self.notice
            {
                n.draw(&mut snap);
            }
            frames.push((id, rect, snap, decorations));
        }
        let titles = self.tab_titles();
        let palette_rows: Vec<(String, Option<String>)>;
        let palette_query: String;
        let palette_view = match &self.palette {
            Some(p) => {
                let (rows, selected) = p.visible();
                palette_rows = rows
                    .iter()
                    .map(|i| (i.label.clone(), i.hint.clone()))
                    .collect();
                palette_query = format!("{}{}", p.query, self.preedit.text);
                Some(PaletteView {
                    query: &palette_query,
                    caret: p.query.len() + self.preedit.caret(),
                    placeholder: &p.placeholder,
                    rows: &palette_rows,
                    selected,
                })
            }
            None => None,
        };
        let side_w = self.sidebar_width();
        let tab_bar = (titles.len() > 1).then(|| TabBar {
            titles: &titles,
            active: self.workspace.active_index(),
            left: side_w,
        });
        let side_rows = if side_w > 0.0 {
            self.sidebar_rows()
        } else {
            Vec::new()
        };
        let side_view = (side_w > 0.0).then(|| SidebarView {
            width: side_w,
            title: "服务器",
            rows: &side_rows,
        });
        let views: Vec<PaneView> = frames
            .iter()
            .map(|(id, rect, snap, decorations)| PaneView {
                id: id.0,
                snap,
                decorations,
                rect: *rect,
                focused: *id == focus,
                ui_text: *id == focus && (self.settings.is_some() || self.market.is_some()),
            })
            .collect();
        match self.renderer.render(
            &views,
            tab_bar.as_ref(),
            side_view.as_ref(),
            palette_view.as_ref(),
        ) {
            // Not drawn: try again now, or when the window shows again
            // (see the Occluded/Focused events).
            Ok(Frame::Retry) => self.window.request_redraw(),
            Ok(Frame::Drawn | Frame::Occluded) => {}
            Err(e) => log::error!("render: {e:#}"),
        }
        self.place_ime(ime_at);
        for (id, _, snap, _) in frames {
            if let Some(pane) = self.panes.get_mut(&id) {
                pane.view = snap;
            }
        }
        self.update_a11y();
    }

    /// Keep the IME candidate window next to where the text goes: the
    /// palette's search field, or the cell `at` of the focused pane.
    fn place_ime(&self, at: Option<(u16, u16)>) {
        let caret = self.renderer.palette_caret().or_else(|| {
            let (col, row) = at?;
            let rect = self.focused().rect;
            Some(self.renderer.cell_origin(rect, col, row))
        });
        let Some((x, y)) = caret else { return };
        let (cw, ch) = self.renderer.cell_size();
        let y = if ime::spot_is_below(&self.window) {
            y + ch
        } else {
            y
        };
        self.window.set_ime_cursor_area(
            PhysicalPosition::new(x as f64, y as f64),
            PhysicalSize::new(cw as f64, ch as f64),
        );
    }

    /// Send the screen reader the current tree (only while one is running).
    fn update_a11y(&mut self) {
        if let Some(mut adapter) = self.a11y.take() {
            adapter.update_if_active(|| a11y::build(&self.a11y_model()));
            self.a11y = Some(adapter);
        }
    }

    fn announce(&mut self, text: String) {
        self.announcement = text;
        self.update_a11y();
    }

    /// What is on screen, for [`a11y::build`].
    fn a11y_model(&self) -> a11y::Model {
        let cell = self.renderer.cell_size();
        let focus = self.workspace.focused();
        let panes = self
            .layout()
            .into_iter()
            .filter_map(|(id, rect)| {
                let pane = self.panes.get(&id)?;
                let snap = pane.session.snapshot();
                let blocks = if snap.alt_screen {
                    Vec::new()
                } else {
                    let all = pane.session.blocks();
                    let skip = all.len().saturating_sub(50);
                    all.iter()
                        .enumerate()
                        .skip(skip)
                        .filter(|(_, b)| b.command.is_some() || b.state != BlockState::Prompt)
                        .map(|(index, b)| a11y::BlockInfo {
                            index,
                            label: a11y::block_label(b.command.as_deref(), &b.state),
                        })
                        .collect()
                };
                let mut label = pane.label();
                if let Some(remote) = &pane.remote {
                    label = format!("{label}（{remote}）");
                }
                Some(a11y::PaneInfo {
                    id: id.0,
                    label,
                    rect: (rect.x, rect.y, rect.w, rect.h),
                    cell,
                    lines: (0..snap.rows).map(|r| snap.row_text(r)).collect(),
                    cursor: snap
                        .cursor
                        .visible
                        .then_some((snap.cursor.row, snap.cursor.col)),
                    focused: id == focus,
                    blocks,
                    table: pane.table.as_ref().map(a11y::TableInfo::from_ui),
                })
            })
            .collect();
        let palette = self.palette.as_ref().map(|p| {
            let (rows, selected) = p.visible();
            a11y::PaletteInfo {
                query: format!("{}{}", p.query, self.preedit.text),
                placeholder: p.placeholder.to_string(),
                items: rows
                    .iter()
                    .map(|i| (i.label.clone(), i.hint.clone()))
                    .collect(),
                selected,
            }
        });
        a11y::Model {
            tabs: self.tab_titles(),
            active_tab: self.workspace.active_index(),
            panes,
            palette,
            announcement: self.announcement.clone(),
        }
    }
}

struct App {
    config: Config,
    /// SSH destination from the command line, if any.
    remote: Option<String>,
    /// Theme from `config`, resolved.
    theme: Theme,
    /// High-contrast colors are in use (forced, or the system asks).
    high_contrast: bool,
    keymap: Keymap,
    /// Commands from every pane, for the history palette.
    history: history::History,
    /// Path hints at the prompt (see `complete`).
    paths: complete::Cache,
    /// The global show/hide shortcut, once the loop runs.
    hotkey: Option<hotkey::Hotkey>,
    /// The window has keyboard focus.
    window_focused: bool,
    /// Where `config` came from (watched for changes).
    config_path: Option<std::path::PathBuf>,
    _watcher: Option<shellscape_config::Watcher>,
    /// Problems found while loading the config, shown once the window is up.
    startup_notice: Option<notice::Notice>,
    proxy: EventLoopProxy<UserEvent>,
    /// Installed plugins (manifests only until one is used).
    plugins: Plugins,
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
    /// Background status checks for the sidebar's hosts.
    prober: Option<sidebar::Prober>,
}

impl App {
    fn start(&mut self, el: &ActiveEventLoop) -> Result<()> {
        // `shellscape ssh host` opens just that; otherwise the last layout.
        let saved = if self.config.window.restore_session && self.remote.is_none() {
            restore::load()
        } else {
            None
        };
        let (width, height) = saved
            .as_ref()
            .and_then(|s| s.window)
            .filter(|&(w, h)| w >= 200 && h >= 100)
            .unwrap_or((self.config.window.width, self.config.window.height));
        // Hidden until the screen reader bridge is attached (AccessKit
        // needs that order).
        let attrs = Window::default_attributes()
            .with_title(APP_NAME)
            .with_window_icon(window_icon())
            .with_inner_size(LogicalSize::new(width, height))
            .with_visible(false);
        let window = Arc::new(el.create_window(attrs)?);
        let a11y = accesskit_winit::Adapter::with_event_loop_proxy(el, &window, self.proxy.clone());
        window.set_visible(true);
        window.set_ime_allowed(true);
        window.set_ime_purpose(ImePurpose::Terminal);
        let size = window.inner_size();
        let scale = window.scale_factor() as f32;

        let font = font_options(&self.config);
        let mut renderer = pollster::block_on(Renderer::new(
            window.clone(),
            size.width,
            size.height,
            scale,
            font,
            self.config.window.padding,
        ))?;
        renderer.set_colors(self.theme.cursor, self.theme.selection);
        let (w, h) = renderer.surface_size();
        let (cols, rows) = renderer.grid_size(Rect::new(0.0, 0.0, w, h));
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

        let mut spawner = Spawner {
            program: self.config.shell.program.clone(),
            args: self.config.shell.args.clone(),
            scrollback: self.config.scrollback,
            theme: self.theme,
            proxy: self.proxy.clone(),
            next_id: 0,
            plugins: self.plugins.clone(),
        };
        let mut panes = HashMap::new();
        let plugins = self.plugins.clone();
        let new_pane = |session: TermSession, remote: Option<String>| Pane {
            session,
            grid: (cols, rows),
            rect: Rect::new(0.0, 0.0, w, h),
            view: ScreenSnapshot::default(),
            search: None,
            remote,
            tables: HashMap::new(),
            table: None,
            chips: Vec::new(),
            seen_cwd: None,
            plugins: plugins.clone(),
        };
        let restored = saved.and_then(|saved| {
            let mut tabs = Vec::new();
            for tab in &saved.tabs {
                let shape = tab.layout.to_shape();
                let mut ids = Vec::new();
                let tree = shape.map(&mut |spec: &restore::PaneSpec| {
                    let started = spawner.spawn(wsize, spec.cwd.clone(), spec.remote.as_deref());
                    match started {
                        Ok((id, session)) => {
                            panes.insert(id, new_pane(session, spec.remote.clone()));
                            ids.push(Some(id));
                            Some(id)
                        }
                        Err(e) => {
                            log::warn!("restore: {e:#}");
                            ids.push(None);
                            None
                        }
                    }
                });
                // A pane that failed to start takes its whole tab down
                // rather than leaving a hole in the tree.
                let Some(tree) = shape_of(tree) else { continue };
                let focus = ids.get(tab.focus).copied().flatten();
                tabs.push((tree, focus));
            }
            let n = tabs.len();
            let ws = Workspace::from_shapes(tabs, saved.active)?;
            log::info!("restored {n} tab(s), {} pane(s)", panes.len());
            Some(ws)
        });
        let workspace = match restored {
            Some(ws) => ws,
            None => {
                for (_, p) in panes.drain() {
                    p.session.close();
                }
                let (id, session) = spawner.spawn(wsize, None, self.remote.as_deref())?;
                panes.insert(id, new_pane(session, self.remote.clone()));
                Workspace::new(id)
            }
        };
        self.ui = Some(Frontend {
            window,
            renderer,
            spawner,
            panes,
            workspace,
            preedit: ime::Preedit::default(),
            search_regex: false,
            hover_link: None,
            hover_card: None,
            notice: None,
            menus: menu::Menus::install(self.proxy.clone(), &self.keymap),
            context: None,
            palette: None,
            theme_preview: None,
            settings: None,
            market: None,
            font_zoom: 0.0,
            empty: false,
            suggestion: None,
            completion: None,
            completion_closed: None,
            a11y: Some(a11y),
            announcement: String::new(),
            sidebar: sidebar::Sidebar::default(),
            sidebar_shown: false,
            sidebar_cells: 24,
            pending_tools: Vec::new(),
        });
        let proxy = self.proxy.clone();
        self.prober = Some(sidebar::Prober::spawn(move |r| {
            let _ = proxy.send_event(UserEvent::HostStatus(r));
        }));
        self.refresh_sidebar();
        if let Some(ui) = &mut self.ui {
            ui.relayout();
            if welcome::first_launch() {
                log::info!("first launch: showing the tour");
                ui.open_welcome(&self.keymap);
            }
        }
        if let Some(msg) = self.apply_hotkey() {
            self.show_notice(notice::Notice::new(msg, true));
        }
        Ok(())
    }

    /// Run a shortcut. Returns `false` if the app should quit.
    fn run(&mut self, action: Action) -> bool {
        if action == Action::ToggleSidebar {
            self.toggle_sidebar();
            return true;
        }
        let Some(ui) = &mut self.ui else { return true };
        // Cmd+V (often delivered through the menu) belongs to whatever page
        // is open on top, never to the shell hidden behind it.
        if action == Action::Paste
            && (ui.palette.is_some() || ui.market.is_some() || ui.settings.is_some())
        {
            if let Some(text) = self.clipboard.get_text() {
                let line = text.lines().next().unwrap_or_default();
                if let Some(p) = &mut ui.palette {
                    p.push_str(line);
                } else if let Some(page) = &mut ui.market {
                    page.type_text(line);
                }
            }
            ui.window.request_redraw();
            return true;
        }
        let pane = ui.focused();
        match action {
            Action::Paste => pane.paste(&mut self.clipboard),
            Action::Copy if pane.table.is_some() => {
                if let Some(text) = pane.table.as_ref().and_then(table::TableUi::copy_text) {
                    self.clipboard.set_text(&text);
                }
            }
            Action::ToggleTable => {
                ui.focused_mut().toggle_table(None);
            }
            Action::Copy => {
                if let Some(text) = pane.session.selection_text() {
                    self.clipboard.set_text(&text);
                }
            }
            Action::CopyOrInterrupt => match pane.session.selection_text() {
                // Windows Terminal habit: Ctrl+C copies a selection, else
                // it is Ctrl+C for the program.
                Some(text) => {
                    self.clipboard.set_text(&text);
                    pane.session.clear_selection();
                }
                None => {
                    pane.session.scroll(i32::MIN / 2);
                    let _ = pane.session.write(b"\x03");
                }
            },
            Action::CopyLastOutput => {
                if let Some(text) = blocks::last_finished(&pane.session.blocks())
                    .and_then(|id| pane.session.block_output(id))
                {
                    self.clipboard.set_text(&text);
                }
            }
            Action::Quit => return false,
            Action::JumpPrompt(up) => {
                let top = pane.view.top_line();
                if let Some(line) = blocks::jump_target(&pane.session.blocks(), top, up) {
                    pane.session.scroll_to_line(line);
                }
            }
            Action::ToggleFoldLast => {
                if let Some(b) = blocks::last_foldable(&pane.session.blocks()) {
                    pane.toggle_fold(b.id, !b.folded);
                }
            }
            Action::ToggleFoldAll => {
                let fold = blocks::fold_all_target(&pane.session.blocks());
                pane.session.set_all_folded(fold);
            }
            Action::NewTab => {
                if let Some(id) = ui.spawn() {
                    ui.workspace.add_tab(id);
                    ui.relayout();
                }
            }
            Action::Split(dir) => {
                if let Some(id) = ui.spawn() {
                    ui.workspace.split(id, dir);
                    ui.relayout();
                }
            }
            Action::ClosePane => {
                let id = ui.workspace.focused();
                if ui.remove(id) {
                    return false;
                }
            }
            Action::FocusPane(dir) => {
                let (area, gap) = (ui.content_area(), ui.renderer.divider());
                if ui.workspace.focus_dir(area, gap, dir) {
                    ui.update_title();
                }
            }
            Action::CycleTab(delta) => {
                ui.workspace.cycle_tab(delta);
                ui.relayout();
            }
            Action::SelectTab(i) => {
                ui.workspace.select_tab(i);
                ui.relayout();
            }
            Action::Find => {
                let regex = ui.search_regex;
                ui.focused_mut().open_search(regex);
            }
            Action::FindStep(older) => {
                let regex = ui.search_regex;
                let pane = ui.focused_mut();
                if pane.search.is_none() {
                    pane.open_search(regex);
                } else {
                    pane.search_step(older);
                }
            }
            Action::OpenPalette => {
                if ui.palette.take().is_none() {
                    ui.open_palette(&self.keymap);
                }
            }
            Action::History => {
                if ui.palette.take().is_none() {
                    let pane = ui.focused();
                    let items = self
                        .history
                        .items(pane.session.cwd().as_deref(), pane.remote.as_deref());
                    let mut p = palette::Palette::new(items);
                    p.placeholder = "搜索所有标签页和窗口里运行过的命令（回车填到提示符）".into();
                    ui.palette = Some(p);
                    ui.window.request_redraw();
                }
            }
            Action::Settings => {
                if ui.settings.take().is_none() {
                    ui.open_settings(&self.config, &self.keymap);
                }
            }
            Action::Market => {
                if ui.market.take().is_none() {
                    ui.open_market(&self.config, self.config_path.as_deref());
                }
            }
            Action::ToggleSidebar => {}
            Action::Welcome => {
                if ui.palette.take().is_none() {
                    ui.open_welcome(&self.keymap);
                }
            }
            Action::Guide => {
                if ui.palette.take().is_none() {
                    ui.open_guide();
                }
            }
            Action::ClearScrollback => {
                let pane = ui.focused_mut();
                pane.session.clear_scrollback();
                pane.refresh_search();
            }
            Action::FontSize(step) => {
                ui.font_zoom = match step {
                    0 => 0.0,
                    s => (ui.font_zoom + s as f32).clamp(6.0 - self.config.font.size, 72.0),
                };
                let mut font = font_options(&self.config);
                font.size += ui.font_zoom;
                if ui.renderer.set_font(font) {
                    ui.relayout();
                }
            }
        }
        ui.window.request_redraw();
        true
    }
}

impl App {
    /// Play `SHELLSCAPE_SCRIPT`, if set, from a timer thread.
    fn start_script(&self) {
        let Ok(text) = std::env::var("SHELLSCAPE_SCRIPT") else {
            return;
        };
        let steps = match script::parse(&text) {
            Ok(s) => s,
            Err(e) => {
                log::error!("{e}");
                return;
            }
        };
        let proxy = self.proxy.clone();
        std::thread::spawn(move || {
            std::thread::sleep(script::STEP_DELAY * 2);
            for step in steps {
                if let script::Step::Wait(d) = step {
                    std::thread::sleep(d);
                    continue;
                }
                log::info!("script: {step:?}");
                if proxy.send_event(UserEvent::Script(step)).is_err() {
                    return;
                }
                std::thread::sleep(script::STEP_DELAY);
            }
        });
    }

    /// A screen reader wants the tree, or to act on a node.
    fn accesskit_event(&mut self, el: &ActiveEventLoop, event: accesskit_winit::WindowEvent) {
        use a11y::Target;
        use accesskit::Action as A;
        let Some(ui) = &mut self.ui else { return };
        let req = match event {
            accesskit_winit::WindowEvent::InitialTreeRequested => {
                log::info!("screen reader attached");
                return ui.update_a11y();
            }
            accesskit_winit::WindowEvent::AccessibilityDeactivated => return,
            accesskit_winit::WindowEvent::ActionRequested(req) => req,
        };
        match (req.action, a11y::target(req.target_node)) {
            (A::Focus | A::Click, Target::Pane(p)) => ui.workspace.focus(SessionId(p)),
            (A::Click, Target::Tab(i)) => {
                ui.workspace.select_tab(i);
                ui.relayout();
            }
            (A::Click, Target::Block { pane, index }) => {
                let id = SessionId(pane);
                if let Some(p) = ui.panes.get(&id)
                    && let Some(b) = p.session.blocks().get(index).cloned()
                {
                    ui.workspace.focus(id);
                    p.session.scroll_to_line(b.prompt_line);
                    p.session.select_block_output(b.id);
                    let name = b.command.unwrap_or_else(|| "命令".into());
                    ui.announce(format!("已选中 {name} 的输出，可以复制"));
                }
            }
            (A::Click | A::Focus, Target::TableRow { pane, row }) => {
                if let Some(t) = ui
                    .panes
                    .get_mut(&SessionId(pane))
                    .and_then(|p| p.table.as_mut())
                    && row > 0
                {
                    let first = a11y::TableInfo::from_ui(t).first;
                    t.select_at(first + row - 1);
                }
            }
            (A::Click, Target::PaletteItem(i)) => {
                if let Some(p) = &mut ui.palette
                    && p.form.is_some()
                {
                    if let Some(done) = p.form_click(i) {
                        ui.palette = None;
                        ui.window.request_redraw();
                        self.guide_done(done);
                        return;
                    }
                } else if let Some(p) = &mut ui.palette {
                    let (_, selected) = p.visible();
                    p.move_by(i as isize - selected as isize);
                    self.palette_run(el);
                    return;
                }
            }
            _ => return,
        }
        ui.window.request_redraw();
    }

    /// Run the palette's selected command and close it.
    fn palette_run(&mut self, el: &ActiveEventLoop) {
        let Some(ui) = &mut self.ui else { return };
        let Some(mut p) = ui.palette.take() else {
            return;
        };
        ui.window.request_redraw();
        if p.form.is_some() {
            match p.form_enter() {
                Some(done) => self.guide_done(done),
                None => ui.palette = Some(p),
            }
            return;
        }
        if let Some(id) = p.chosen_id() {
            if let Some(t) = id.strip_prefix(guide::PREFIX).and_then(guide::template) {
                ui.palette = Some(palette::Palette::form(guide::Form::new(t)));
                return;
            }
            log::info!("palette: {id}");
            if let Some(choice) = settings::choose(&id, &self.config) {
                self.settings_choice(choice);
                return;
            }
            if let Some(cmd) = self.history.command(&id) {
                // Typed at the prompt, not run: the user can still edit it.
                let pane = ui.focused();
                pane.session.scroll(i32::MIN / 2);
                pane.type_text(cmd);
                return;
            }
            if let Some(step) = welcome::step(&id) {
                self.welcome_step(step);
                return;
            }
            self.menu_item(el, &id);
        }
    }

    /// A finished guided form: put the command at the prompt or copy it.
    fn guide_done(&mut self, done: guide::Done) {
        let Some(ui) = &mut self.ui else { return };
        match done {
            guide::Done::Insert(cmd) => {
                log::info!("guide: insert {cmd:?}");
                ui.insert_command(&cmd);
            }
            guide::Done::Copy(cmd) => {
                log::info!("guide: copy {cmd:?}");
                self.clipboard.set_text(&cmd);
                self.show_notice(notice::Notice::new("命令已复制", false));
            }
        }
    }

    fn welcome_step(&mut self, step: welcome::Step) {
        let Some(ui) = &mut self.ui else { return };
        match step {
            welcome::Step::TryTable => {
                let pane = ui.focused();
                pane.session.scroll(i32::MIN / 2);
                let _ = pane.session.write(b"ls -la\r");
            }
            welcome::Step::Ssh => {
                ui.open_palette(&self.keymap);
                if let Some(p) = &mut ui.palette {
                    p.set_query("ssh");
                }
            }
            welcome::Step::Config => match &self.config_path {
                Some(path) => links::open(&links::Openable::File(path.clone())),
                None => self.show_notice(notice::Notice::new("找不到配置目录", true)),
            },
            welcome::Step::Tip => {}
        }
    }

    /// The inline suggestion for the focused pane: the rest of a command
    /// from history that starts with what is typed at the prompt.
    fn suggestion(&self) -> Option<(SessionId, String)> {
        if !self.config.shell.suggestions {
            return None;
        }
        let ui = self.ui.as_ref()?;
        // Stepping through the menu previews the highlighted name.
        if let Some((id, menu)) = &ui.completion
            && let Some(sel) = menu.selected
            && *id == ui.workspace.focused()
        {
            return Some((*id, menu.candidates.insert_text(sel)?));
        }
        if ui.palette.is_some() {
            return None;
        }
        let id = ui.workspace.focused();
        let pane = ui.panes.get(&id)?;
        if pane.search.is_some()
            || pane.table.is_some()
            || pane.view.top_line() > pane.view.cursor_line
        {
            return None;
        }
        let input = pane.session.prompt_input()?;
        if !input.at_end {
            return None;
        }
        let cwd = pane.session.cwd();
        if let Some(rest) =
            self.history
                .suggest(&input.text, cwd.as_deref(), pane.remote.as_deref())
        {
            return Some((id, rest.to_owned()));
        }
        // Nothing in history: complete the path being typed (local only).
        if pane.remote.is_some() {
            return None;
        }
        let rest = self
            .paths
            .suggest(&input.text, std::path::Path::new(cwd.as_deref()?))?;
        Some((id, rest))
    }

    /// The path names that could finish what is typed at the focused
    /// pane's prompt, when there's a choice to make (see `complete_menu`).
    fn completion_candidates(&self) -> Option<(SessionId, String, complete::Candidates)> {
        if !self.config.shell.suggestions || !self.config.shell.completion_menu {
            return None;
        }
        let ui = self.ui.as_ref()?;
        if ui.palette.is_some() {
            return None;
        }
        let id = ui.workspace.focused();
        let pane = ui.panes.get(&id)?;
        if pane.remote.is_some()
            || pane.search.is_some()
            || pane.table.is_some()
            || pane.view.top_line() > pane.view.cursor_line
        {
            return None;
        }
        let input = pane.session.prompt_input()?;
        if !input.at_end {
            return None;
        }
        let cwd = pane.session.cwd()?;
        let c = self
            .paths
            .candidates(&input.text, std::path::Path::new(&cwd))?;
        // One match with part of it typed is the inline hint's job.
        let wanted = if c.prefix.is_empty() { 1 } else { 2 };
        (c.items.len() >= wanted).then_some((id, input.text, c))
    }

    /// Open, keep or close the completion menu for what is typed now.
    fn sync_completion(&mut self) {
        let found = self.completion_candidates();
        let Some(ui) = &mut self.ui else { return };
        let Some((id, typed, candidates)) = found else {
            ui.completion = None;
            return;
        };
        if ui
            .completion_closed
            .as_ref()
            .is_some_and(|(cid, t)| *cid == id && *t == typed)
        {
            ui.completion = None;
            return;
        }
        ui.completion_closed = None;
        let same = ui
            .completion
            .as_ref()
            .is_some_and(|(mid, m)| *mid == id && m.typed == typed && m.candidates == candidates);
        if !same {
            ui.completion = Some((id, complete_menu::Menu::new(typed, candidates)));
        }
    }

    /// A key for the completion menu. `true` when the menu took it.
    fn completion_key(&mut self, key: complete_menu::Key) -> bool {
        let Some(ui) = &mut self.ui else { return false };
        let focus = ui.workspace.focused();
        let Some((id, menu)) = &mut ui.completion else {
            return false;
        };
        if *id != focus {
            return false;
        }
        match menu.key(key) {
            complete_menu::KeyOutcome::Ignored => false,
            complete_menu::KeyOutcome::Moved => {
                let label = menu.selected.and_then(|i| menu.label(i));
                ui.window.request_redraw();
                if let Some(label) = label {
                    ui.announce(label);
                }
                true
            }
            complete_menu::KeyOutcome::Accept(i) => self.accept_completion(i),
            outcome @ (complete_menu::KeyOutcome::Close | complete_menu::KeyOutcome::Dismiss) => {
                let typed = menu.typed.clone();
                ui.completion_closed = Some((focus, typed));
                ui.completion = None;
                ui.window.request_redraw();
                outcome == complete_menu::KeyOutcome::Close
            }
        }
    }

    /// Type the rest of the menu's name `i` at the focused prompt.
    fn accept_completion(&mut self, i: usize) -> bool {
        let Some(ui) = &mut self.ui else { return false };
        let Some((id, menu)) = ui.completion.take() else {
            return false;
        };
        let (Some(text), Some(pane)) = (menu.candidates.insert_text(i), ui.panes.get(&id)) else {
            return false;
        };
        log::info!("completion: {:?}", menu.label(i));
        pane.session.scroll(i32::MIN / 2);
        pane.session.clear_selection();
        pane.type_text(&text);
        // Until the shell echoes it, the old input would bring the menu back.
        ui.completion_closed = Some((id, menu.typed));
        ui.window.request_redraw();
        true
    }

    /// Whether the pointer is over the focused pane's completion menu
    /// (`None` when not), and the name under it.
    fn completion_under_pointer(&self) -> Option<Option<usize>> {
        let ui = self.ui.as_ref()?;
        let (id, menu) = ui.completion.as_ref()?;
        let pane = ui.panes.get(id)?;
        if *id != ui.workspace.focused()
            || !pane
                .rect
                .contains(self.mouse_pos.0 as f32, self.mouse_pos.1 as f32)
        {
            return None;
        }
        let (at, _) = ui.pointer_cell(pane, self.mouse_pos);
        menu.covers(at.col, at.row)
            .then(|| menu.hit(at.col, at.row))
    }

    /// A click on the completion menu picks the name. `true` when the
    /// click landed on the menu.
    fn completion_click(&mut self, button: mouse::Button, pressed: bool) -> bool {
        let Some(name) = self.completion_under_pointer() else {
            return false;
        };
        if button == mouse::Button::Left
            && pressed
            && let Some(i) = name
        {
            self.accept_completion(i);
        }
        true
    }

    /// Highlight the menu name under the pointer.
    fn completion_hover(&mut self) {
        let hover = self.completion_under_pointer().flatten();
        let Some(ui) = &mut self.ui else { return };
        if let Some((_, menu)) = &mut ui.completion
            && menu.hover != hover
        {
            menu.hover = hover;
            ui.window.request_redraw();
        }
    }

    /// Type the rest of the suggested command. `false` if there is none.
    fn accept_suggestion(&mut self) -> bool {
        let Some((id, rest)) = self.suggestion() else {
            return false;
        };
        let Some(pane) = self.ui.as_ref().and_then(|ui| ui.panes.get(&id)) else {
            return false;
        };
        pane.session.scroll(i32::MIN / 2);
        pane.type_text(&rest);
        true
    }

    /// While the scheme list is open, show the highlighted scheme live;
    /// put the configured colors back once it closes or moves on.
    fn sync_theme_preview(&mut self) {
        let Some(ui) = &mut self.ui else { return };
        let want = ui
            .palette
            .as_ref()
            .and_then(|p| p.chosen())
            .and_then(|i| settings::scheme_row(&i.id));
        if want == ui.theme_preview {
            return;
        }
        let theme = match &want {
            Some(name) => {
                let mut config = self.config.clone();
                config.colors.scheme = name.clone();
                resolve_theme(&config, &self.plugins, false, &mut Vec::new())
            }
            None => self.theme,
        };
        ui.theme_preview = want;
        for pane in ui.panes.values() {
            pane.session.set_theme(theme);
        }
        ui.renderer.set_colors(theme.cursor, theme.selection);
    }

    /// Carry out what a key or click on the settings page asked for.
    fn settings_outcome(&mut self, outcome: settings_page::Outcome) {
        use settings_page::Outcome;
        let Some(ui) = &mut self.ui else { return };
        ui.window.request_redraw();
        match outcome {
            Outcome::Ignored | Outcome::Redraw => {}
            Outcome::Close => ui.settings = None,
            Outcome::Set(key, value) => self.settings_choice(settings::Choice::Set(key, value)),
            Outcome::Open(key) => ui.open_setting(key, &self.config),
            Outcome::OpenFile => self.settings_choice(settings::Choice::OpenFile),
            Outcome::Keybindings(changes, note) => {
                let Some(path) = self.config_path.clone() else {
                    self.show_notice(notice::Notice::new("找不到配置目录", true));
                    return;
                };
                log::info!("settings: keybindings {changes:?}");
                if let Err(e) = shellscape_config::edit::set_keybindings(&path, &changes) {
                    self.show_notice(notice::Notice::new(format!("没有保存：{e}"), true));
                    return;
                }
                self.reload_config();
                if let Some(ui) = &mut self.ui
                    && let Some(page) = &mut ui.settings
                {
                    page.refresh(&self.config, &self.keymap);
                    page.set_flash(note);
                }
            }
        }
    }

    /// Carry out what the market page asked for.
    fn market_outcome(&mut self, outcome: market_page::Outcome) {
        use market_page::Outcome;
        let Some(ui) = &mut self.ui else { return };
        ui.window.request_redraw();
        match outcome {
            Outcome::Ignored | Outcome::Redraw => {}
            Outcome::Close => ui.market = None,
            Outcome::Open(url) => links::open(&links::Openable::Url(url)),
            Outcome::PluginsChanged => self.reload_plugins(),
            Outcome::UseTheme(name) => {
                self.settings_choice(settings::Choice::Set(
                    "colors.scheme",
                    shellscape_config::edit::Value::Str(name),
                ));
                if let Some(ui) = &mut self.ui
                    && let Some(page) = &mut ui.market
                {
                    page.set_scheme(self.config.colors.scheme.clone());
                }
            }
        }
    }

    fn settings_choice(&mut self, choice: settings::Choice) {
        use settings::Choice;
        let Some(ui) = &mut self.ui else { return };
        match choice {
            Choice::Open(key) => ui.open_setting(key, &self.config),
            Choice::OpenFile => match &self.config_path {
                Some(path) => {
                    if !path.exists()
                        && let Err(e) = std::fs::write(path, "")
                    {
                        log::warn!("{}: {e}", path.display());
                    }
                    links::open(&links::Openable::File(path.clone()));
                }
                None => self.show_notice(notice::Notice::new("找不到配置目录", true)),
            },
            Choice::Invalid(msg) => self.show_notice(notice::Notice::new(msg, true)),
            Choice::Set(key, value) => {
                let Some(path) = self.config_path.clone() else {
                    self.show_notice(notice::Notice::new("找不到配置目录", true));
                    return;
                };
                log::info!("settings: {key} = {value:?}");
                if let Err(e) = shellscape_config::edit::set(&path, key, &value) {
                    self.show_notice(notice::Notice::new(format!("没有保存：{e}"), true));
                    return;
                }
                // Apply now rather than waiting for the file watcher.
                self.reload_config();
                if let Some(ui) = &mut self.ui
                    && let Some(page) = &mut ui.settings
                {
                    page.refresh(&self.config, &self.keymap);
                }
            }
        }
    }

    /// Track the link under the pointer while the link modifier is held:
    /// underline it and show a hand cursor.
    fn update_hover(&mut self) {
        let Some(ui) = &mut self.ui else { return };
        let hover = if links::modifier_held(self.mods) {
            ui.pane_at(self.mouse_pos).and_then(|id| {
                let (at, _) = ui.pointer_cell(&ui.panes[&id], self.mouse_pos);
                ui.link_under(id, at).map(|_| (id, at))
            })
        } else {
            None
        };
        let card = ui.card_under(self.mouse_pos);
        if card != ui.hover_card {
            ui.hover_card = card;
            ui.window.request_redraw();
        }
        if hover != ui.hover_link {
            ui.hover_link = hover;
            ui.window.set_cursor(if hover.is_some() {
                CursorIcon::Pointer
            } else {
                CursorIcon::Default
            });
            ui.window.request_redraw();
        }
    }

    fn menu_item(&mut self, el: &ActiveEventLoop, id: &str) {
        if let Some(dest) = menu_model::ssh_destination(id) {
            self.open_ssh_tab(dest);
        } else if sidebar::is_command(id) {
            self.sidebar_command(id);
        } else if id.starts_with(shellscape_plugin::COMMAND_PREFIX) {
            self.run_plugin_command(id);
        } else if id == menu_model::EXPORT_DIAGNOSTICS {
            let dest = dirs::download_dir()
                .or_else(|| dirs::home_dir().map(|h| h.join("Downloads")))
                .unwrap_or_else(std::env::temp_dir);
            let n = match diag::export(&dest, self.config_path.as_deref()) {
                Ok(path) => {
                    log::info!("diagnostics exported to {}", path.display());
                    let _ = shellscape_ssh::browser_view::reveal(&path);
                    notice::Notice::new(format!("诊断日志已导出到 {}", path.display()), false)
                }
                Err(e) => notice::Notice::new(format!("导出诊断日志失败：{e}"), true),
            };
            self.show_notice(n);
        } else if id == menu_model::CANCEL_TRANSFERS {
            let n = shellscape_ssh::transfers::cancel_all();
            let text = if n == 0 {
                "没有进行中的传输".to_string()
            } else {
                format!("已取消 {n} 个传输")
            };
            self.show_notice(notice::Notice::new(text, false));
        } else if id == menu_model::REMOTE_MONITOR || id == menu_model::REMOTE_FILES {
            let open = if id == menu_model::REMOTE_MONITOR {
                Frontend::open_monitor
            } else {
                Frontend::open_files
            };
            let r = self.ui.as_mut().map(open);
            if let Some(Err(msg)) = r {
                self.show_notice(notice::Notice::new(msg, true));
            }
        } else if id == menu_model::CTX_PREVIEW {
            let path = self
                .ui
                .as_ref()
                .and_then(|ui| ui.context.as_ref())
                .and_then(|c| c.preview.clone());
            if let Some(path) = path {
                self.preview(preview::Request::new(path));
            }
        } else if id.starts_with("ctx-") {
            if let Some(ui) = &mut self.ui {
                ui.context_action(id, &mut self.clipboard);
            }
        } else if let Some(action) = menu_model::action(id)
            && !self.run(action)
        {
            el.exit();
        }
    }

    fn hosts_path(&self) -> Option<std::path::PathBuf> {
        sidebar::HostsFile::path(self.config_path.as_deref())
    }

    /// Re-read `hosts.toml` and `~/.ssh/config`, show or hide the sidebar
    /// as configured, and check the hosts again.
    fn refresh_sidebar(&mut self) {
        let file = match self.hosts_path().map(|p| sidebar::HostsFile::load(&p)) {
            Some(Ok(f)) => Some(f),
            None => Some(sidebar::HostsFile::default()),
            Some(Err(e)) => {
                log::warn!("hosts: {e}");
                self.show_notice(notice::Notice::new(format!("服务器列表有误：{e}"), true));
                None
            }
        };
        let ssh_hosts = SshConfig::load_user().hosts();
        let Some(ui) = &mut self.ui else { return };
        let file = file.unwrap_or_else(|| ui.sidebar.file.clone());
        ui.sidebar.set_sources(file, ssh_hosts);
        let cells = self.config.sidebar.width.clamp(12, 60);
        let shown = self.config.sidebar.show.resolve(|| !ui.sidebar.is_empty());
        if shown != ui.sidebar_shown || cells != ui.sidebar_cells {
            ui.sidebar_shown = shown;
            ui.sidebar_cells = cells;
            ui.relayout();
        }
        ui.window.request_redraw();
        if let Some(p) = &self.prober {
            p.set(if shown {
                ui.sidebar.probe_targets()
            } else {
                Vec::new()
            });
        }
    }

    /// Show or hide the sidebar, and remember it in the config.
    fn toggle_sidebar(&mut self) {
        let Some(ui) = &self.ui else { return };
        let show = !ui.sidebar_shown;
        use shellscape_config::Follow;
        self.config.sidebar.show = if show { Follow::On } else { Follow::Off };
        if let Some(path) = &self.config_path {
            let v = shellscape_config::edit::Value::Str(if show { "on" } else { "off" }.into());
            if let Err(e) = shellscape_config::edit::set(path, "sidebar.show", &v) {
                log::warn!("sidebar: {e}");
            }
        }
        log::info!("sidebar: {}", if show { "shown" } else { "hidden" });
        self.refresh_sidebar();
    }

    /// Change `hosts.toml` and show the result.
    fn edit_hosts(&mut self, change: impl FnOnce(&mut sidebar::HostsFile)) -> bool {
        let Some(path) = self.hosts_path() else {
            self.show_notice(notice::Notice::new("找不到配置目录", true));
            return false;
        };
        let Some(ui) = &self.ui else { return false };
        let mut file = ui.sidebar.file.clone();
        change(&mut file);
        if let Err(e) = file.save(&path) {
            self.show_notice(notice::Notice::new(format!("没有保存：{e}"), true));
            return false;
        }
        self.refresh_sidebar();
        true
    }

    fn sidebar_click(&mut self, line: Option<usize>, plus: bool) {
        let Some(ui) = &mut self.ui else { return };
        let click = ui.sidebar.click(line, plus, std::time::Instant::now());
        log::info!("sidebar click {line:?} plus={plus}: {click:?}");
        match click {
            sidebar::Click::Nothing => {}
            sidebar::Click::Changed => ui.window.request_redraw(),
            sidebar::Click::Connect(dest) => {
                let tools = self.config.sidebar.open_tools;
                self.connect_from_sidebar(&dest, tools);
            }
            sidebar::Click::Add => self.sidebar_command(sidebar::ADD),
        }
    }

    /// Right click on the sidebar: a host's menu, or the sidebar's.
    fn sidebar_context(&mut self, line: Option<usize>) {
        let Some(ui) = &mut self.ui else { return };
        let entries = match line.and_then(|l| ui.sidebar.row_at(l)) {
            Some(sidebar::Row::Host(i)) => {
                let dest = ui.sidebar.hosts()[i].dest.clone();
                ui.sidebar.selected = Some(dest.clone());
                ui.window.request_redraw();
                sidebar::host_menu(&dest, self.config.sidebar.open_tools)
            }
            _ => sidebar::sidebar_menu(),
        };
        let pos = PhysicalPosition::new(self.mouse_pos.0, self.mouse_pos.1);
        if !ui.menus.popup(&ui.window, &entries, pos) {
            // No native menus here: the same choices in the palette.
            let items = entries
                .into_iter()
                .filter_map(|e| match e {
                    menu_model::Entry::Item { id, label, .. } => Some(palette::Item {
                        id,
                        keywords: label.clone(),
                        label,
                        hint: None,
                    }),
                    menu_model::Entry::Separator => None,
                })
                .collect();
            let mut p = palette::Palette::new(items);
            p.placeholder = "服务器操作：选一项后回车".into();
            ui.palette = Some(p);
            ui.window.request_redraw();
        }
    }

    /// Menu, palette and script ids starting with `sidebar-`.
    fn sidebar_command(&mut self, id: &str) {
        use sidebar::*;
        log::info!("sidebar: {id:?}");
        if let Some(dest) = id.strip_prefix(CONNECT) {
            self.connect_from_sidebar(dest, true);
        } else if let Some(dest) = id.strip_prefix(SHELL_ONLY) {
            self.connect_from_sidebar(dest, false);
        } else if let Some(dest) = id.strip_prefix(PICK_GROUP) {
            let Some(ui) = &mut self.ui else { return };
            let mut p = palette::Palette::new(group_items(&ui.sidebar, dest));
            p.placeholder = "移到哪个分组？输入新名字就新建一个".into();
            p.free_input = Some(format!("{MOVE}{dest}\t"));
            ui.palette = Some(p);
            ui.window.request_redraw();
        } else if let Some((dest, group)) = parse_move(id) {
            let group = group.map(str::to_owned);
            self.edit_hosts(|f| f.set_group(dest, group));
        } else if let Some(dest) = id.strip_prefix(REMOVE) {
            let in_config = self
                .ui
                .as_ref()
                .is_some_and(|ui| ui.sidebar.in_ssh_config(dest));
            self.edit_hosts(|f| f.remove(dest, in_config));
        } else if id == ADD {
            let Some(ui) = &mut self.ui else { return };
            let mut p = palette::Palette::new(Vec::new());
            p.placeholder =
                "输入服务器地址后回车，例如 me@example.com:22 或 ~/.ssh/config 里的别名".into();
            p.free_input = Some(ADD_HOST.into());
            ui.palette = Some(p);
            ui.window.request_redraw();
        } else if let Some(typed) = id.strip_prefix(ADD_HOST) {
            match clean_dest(typed) {
                Some(dest) => {
                    if self.edit_hosts(|f| {
                        f.add(&dest, None);
                    }) && let Some(ui) = &mut self.ui
                    {
                        ui.sidebar.selected = Some(dest.clone());
                        if !ui.sidebar_shown {
                            self.toggle_sidebar();
                        }
                    }
                }
                None => self.show_notice(notice::Notice::new(
                    "地址里不能有空格，例如 me@example.com:22",
                    true,
                )),
            }
        } else if id == EDIT_FILE {
            let Some(path) = self.hosts_path() else {
                return;
            };
            if !path.exists()
                && let Some(ui) = &self.ui
                && let Err(e) = ui.sidebar.file.save(&path)
            {
                log::warn!("{e}");
            }
            links::open(&links::Openable::File(path));
        } else if id == REFRESH {
            self.refresh_sidebar();
        } else if id == TOGGLE {
            self.toggle_sidebar();
        }
    }

    /// Open `dest` in a new tab; with `tools`, its files and monitor
    /// follow once it is logged in.
    fn connect_from_sidebar(&mut self, dest: &str, tools: bool) {
        let Some(id) = self.open_ssh_tab(dest) else {
            return;
        };
        if !tools {
            return;
        }
        if let Some(ui) = &mut self.ui {
            ui.pending_tools.push(PendingTools {
                pane: id,
                dest: dest.to_owned(),
                until: std::time::Instant::now() + std::time::Duration::from_secs(180),
            });
        }
        // A live connection is reused: no need to wait.
        self.check_pending_tools(id);
    }

    /// Open the waiting tools for `pane` if its server is connected now.
    fn check_pending_tools(&mut self, pane: SessionId) {
        let Some(ui) = &mut self.ui else { return };
        let Some(i) = ui.pending_tools.iter().position(|p| p.pane == pane) else {
            return;
        };
        if !ui.panes.contains_key(&pane) || std::time::Instant::now() > ui.pending_tools[i].until {
            ui.pending_tools.remove(i);
            return;
        }
        let opts =
            ConnectOptions::for_destination(&SshConfig::load_user(), &ui.pending_tools[i].dest);
        if shellscape_ssh::shared_client(&opts).is_none() {
            return;
        }
        let p = ui.pending_tools.remove(i);
        log::info!("sidebar: {} connected, opening files and monitor", p.dest);
        if let Err(msg) = ui.open_tools(p.pane) {
            self.show_notice(notice::Notice::new(msg, true));
        }
    }

    /// New tab connected to `dest` (an alias from ~/.ssh/config, or
    /// `user@host:port`).
    fn open_ssh_tab(&mut self, dest: &str) -> Option<SessionId> {
        let ui = self.ui.as_mut()?;
        let id = ui.spawn_with(Some(dest.to_owned()))?;
        ui.workspace.add_tab(id);
        ui.relayout();
        Some(id)
    }

    /// Clicks that the table view (or a block's table badge) takes.
    /// Returns `true` when the click was used.
    fn table_click(&mut self, button: mouse::Button, pressed: bool) -> bool {
        let Some(ui) = &mut self.ui else { return false };
        let id = ui.workspace.focused();
        let Some(pane) = ui.panes.get(&id) else {
            return false;
        };
        let (x, y) = self.mouse_pos;
        if !pane.rect.contains(x as f32, y as f32) {
            return false;
        }
        let (at, _) = ui.pointer_cell(pane, self.mouse_pos);
        let left = button == mouse::Button::Left && pressed;
        if let Some(page) = &mut ui.settings {
            if left {
                let outcome = page.click(at.col, at.row);
                self.settings_outcome(outcome);
            }
            return true;
        }
        if let Some(page) = &mut ui.market {
            if left {
                let outcome = page.click(at.col, at.row);
                self.market_outcome(outcome);
            }
            return true;
        }
        let proxy = ui.spawner.proxy.clone();
        let pane = ui.panes.get_mut(&id).expect("focused pane exists");
        if let Some(t) = &mut pane.table {
            if left {
                let outcome = t.click(at.col, at.row, pane.view.cols, pane.view.rows);
                pane.table_outcome(outcome, &mut self.clipboard, &proxy);
                ui.window.request_redraw();
            }
            return true;
        }
        if !left || pane.view.alt_screen {
            return false;
        }
        let blocks = pane.session.blocks();
        let Some(b) = table::badge_at(&pane.view, &blocks, at.col, at.row, |id| pane.has_table(id))
        else {
            return false;
        };
        pane.search = None;
        pane.toggle_table(Some(b));
        ui.window.request_redraw();
        true
    }

    /// Clicks on a command card's buttons. Returns `true` when used.
    fn card_click(&mut self, button: mouse::Button, pressed: bool) -> bool {
        if button != mouse::Button::Left || !pressed {
            return false;
        }
        let Some(ui) = &mut self.ui else { return false };
        let id = ui.workspace.focused();
        let pane = &ui.panes[&id];
        let (x, y) = self.mouse_pos;
        if !pane.rect.contains(x as f32, y as f32) {
            return false;
        }
        let (at, _) = ui.pointer_cell(pane, self.mouse_pos);
        let Some(chip) = blocks::chip_at(&pane.chips, at.col, at.row) else {
            return false;
        };
        log::info!("card {:?}: {:?}", chip.block, chip.action);
        ui.context = Some(ContextTarget {
            pane: id,
            block: Some(chip.block),
            link: None,
            preview: None,
        });
        let item = match chip.action {
            blocks::CardAction::Fold => menu_model::CTX_TOGGLE_FOLD,
            blocks::CardAction::Copy => menu_model::CTX_COPY_OUTPUT,
            blocks::CardAction::Rerun => menu_model::CTX_RERUN,
        };
        ui.context_action(item, &mut self.clipboard);
        ui.context = None;
        if chip.action == blocks::CardAction::Copy {
            let lines = ui.panes[&id]
                .session
                .block_output(chip.block)
                .map_or(0, |t| t.lines().count());
            self.show_notice(notice::Notice::new(format!("已复制 {lines} 行输出"), false));
        }
        true
    }

    /// A key for the focused pane's table view. Returns `false` when no
    /// table is open.
    fn ime_event(&mut self, event: Ime) {
        let Some(ui) = &mut self.ui else { return };
        match event {
            Ime::Preedit(text, caret) => {
                // Composing is typing: back to the cursor.
                if ui.preedit.is_empty()
                    && !text.is_empty()
                    && ui.ime_target() == ime::Target::Terminal
                {
                    ui.focused().session.scroll(i32::MIN / 2);
                }
                ui.preedit.set(text, caret.map(|(start, _)| start));
            }
            Ime::Commit(text) => {
                ui.preedit.clear();
                self.commit_text(text);
            }
            Ime::Disabled => ui.preedit.clear(),
            Ime::Enabled => {}
        }
        if let Some(ui) = &self.ui {
            ui.window.request_redraw();
        }
    }

    /// Text the input method finished goes where typed keys would.
    fn commit_text(&mut self, text: String) {
        let Some(ui) = &mut self.ui else { return };
        match ui.ime_target() {
            ime::Target::Palette => {
                if let Some(p) = &mut ui.palette {
                    p.push_str(&text);
                }
            }
            ime::Target::Settings => {}
            // Typing only edits the search.
            ime::Target::Market => {
                if let Some(page) = &mut ui.market {
                    page.type_text(&text);
                }
            }
            ime::Target::Table => {
                self.table_key(table::TableKey::Text(text));
            }
            ime::Target::Search => {
                if let Some(s) = &mut ui.focused_mut().search {
                    s.insert(&text);
                }
                ui.search_key(search::KeyOutcome::Edited);
            }
            ime::Target::Terminal => {
                let session = &ui.focused().session;
                session.scroll(i32::MIN / 2);
                session.clear_selection();
                let _ = session.write(text.as_bytes());
            }
        }
    }

    fn table_key(&mut self, key: table::TableKey) -> bool {
        let Some(ui) = &mut self.ui else { return false };
        let proxy = ui.spawner.proxy.clone();
        let pane = ui.focused_mut();
        let Some(t) = &mut pane.table else {
            return false;
        };
        let outcome = t.key(key);
        pane.table_outcome(outcome, &mut self.clipboard, &proxy);
        ui.window.request_redraw();
        true
    }

    fn script_step(&mut self, el: &ActiveEventLoop, step: script::Step) {
        let Some(ui) = &mut self.ui else { return };
        match step {
            script::Step::Action(a) => {
                if !self.run(a) {
                    el.exit();
                }
            }
            script::Step::Type(text) => {
                let _ = ui.focused().session.write(text.as_bytes());
            }
            script::Step::Compose(text) => self.ime_event(Ime::Preedit(text, None)),
            script::Step::Commit(text) => self.ime_event(Ime::Commit(text)),
            script::Step::Resize(w, h) => {
                let _ = ui.window.request_inner_size(LogicalSize::new(w, h));
            }
            script::Step::AcceptSuggestion => {
                let ok = self.accept_suggestion();
                log::info!("accept suggestion: {ok}");
            }
            script::Step::Dump => {
                ui.dump();
                if let Some(page) = &ui.settings {
                    log::info!("dump:   settings page {}", page.describe());
                }
                if let Some(page) = &ui.market {
                    log::info!("dump:   market page {}", page.describe());
                }
                let input = ui.focused().session.prompt_input();
                log::info!(
                    "dump:   prompt input {input:?}, suggestion {:?}",
                    self.suggestion()
                );
                if let Some(ui) = &self.ui
                    && let Some((_, m)) = &ui.completion
                {
                    let names: Vec<String> = (0..m.len()).filter_map(|i| m.label(i)).collect();
                    log::info!(
                        "dump:   completion {names:?} selected {:?} area {:?}",
                        m.selected,
                        m.area
                    );
                }
            }
            script::Step::Crash => panic!("scripted crash (SHELLSCAPE_SCRIPT)"),
            script::Step::Context { row, id } => {
                let info = ui.context_at(GridPoint { col: 0, row });
                log::info!("context menu at row {row}: {info:?}");
                self.menu_item(el, &id);
            }
            script::Step::Drop(path) => ui.drop_file(&path),
            script::Step::Link { row, col, open } => {
                let id = ui.workspace.focused();
                let at = GridPoint { col, row };
                match ui.link_under(id, at) {
                    Some((hit, link)) => {
                        log::info!("link at {row},{col}: {link:?} spans={:?}", hit.spans);
                        ui.hover_link = Some((id, at));
                        if open {
                            links::open(&link);
                        }
                    }
                    None => log::info!(
                        "link at {row},{col}: none (row text {:?})",
                        ui.panes[&id].view.row_text(row)
                    ),
                }
                ui.window.request_redraw();
            }
            script::Step::PaletteQuery(q) => {
                if let Some(p) = &mut ui.palette {
                    p.set_query(&q);
                    let (rows, sel) = p.visible();
                    let ids: Vec<&str> = rows.iter().map(|i| i.id.as_str()).collect();
                    log::info!("palette {q:?}: {ids:?} selected {sel}");
                    ui.window.request_redraw();
                }
            }
            script::Step::PaletteRun => self.palette_run(el),
            script::Step::Ssh(dest) => {
                self.open_ssh_tab(&dest);
            }
            script::Step::SidebarClick { line, times } => {
                let (line, plus) = match line {
                    script::SidebarLine::Title => (None, false),
                    script::SidebarLine::Plus => (None, true),
                    script::SidebarLine::Row(n) => (Some(n), false),
                };
                for _ in 0..times {
                    self.sidebar_click(line, plus);
                }
            }
            script::Step::SidebarMenu(dest) => {
                let entries = if dest.is_empty() {
                    sidebar::sidebar_menu()
                } else {
                    sidebar::host_menu(&dest, self.config.sidebar.open_tools)
                };
                let ids: Vec<&str> = entries
                    .iter()
                    .filter_map(|e| match e {
                        menu_model::Entry::Item { id, .. } => Some(id.as_str()),
                        menu_model::Entry::Separator => None,
                    })
                    .collect();
                log::info!("sidebar menu {dest:?}: {ids:?}");
            }
            script::Step::Preview(path) => self.preview(preview::Request::new(path)),
            script::Step::PaletteKey(k) => {
                if let Some(p) = &mut ui.palette {
                    match k {
                        0 => p.push_str(" "),
                        -2 | 2 => p.cycle(k as isize / 2),
                        _ => p.move_by(k as isize),
                    }
                    let (rows, sel) = p.visible();
                    log::info!(
                        "palette key {k}: {:?} selected {sel}",
                        rows.iter().map(|i| i.label.as_str()).collect::<Vec<_>>()
                    );
                    ui.window.request_redraw();
                }
            }
            script::Step::Wait(_) => {}
            script::Step::Find(text) => {
                let regex = ui.search_regex;
                let pane = ui.focused_mut();
                pane.open_search(regex);
                if let Some(s) = &mut pane.search {
                    s.insert(&text);
                }
                pane.search_edited();
                ui.window.request_redraw();
            }
            script::Step::FindRegex => ui.search_key(search::KeyOutcome::ToggleRegex),
            script::Step::FindClose => ui.search_key(search::KeyOutcome::Close),
            script::Step::TableText(text) => {
                self.table_key(table::TableKey::Text(text));
            }
            script::Step::TableKey(key) => {
                self.table_key(key);
            }
            script::Step::SettingsKey(key) => {
                if let Some(page) = &mut ui.settings {
                    let outcome = page.key(key);
                    self.settings_outcome(outcome);
                }
            }
            script::Step::MarketKey(key) => {
                if let Some(page) = &mut ui.market {
                    let outcome = page.key(key);
                    self.market_outcome(outcome);
                }
            }
            script::Step::Click(col, row) => {
                let pane = ui.focused();
                let (x, y) = ui.renderer.cell_origin(pane.rect, col, row);
                let (cw, ch) = ui.renderer.cell_size();
                self.mouse_pos = ((x + cw / 2.0) as f64, (y + ch / 2.0) as f64);
                self.completion_hover();
                if !self.completion_click(mouse::Button::Left, true) {
                    let _ = self.table_click(mouse::Button::Left, true)
                        || self.card_click(mouse::Button::Left, true);
                }
            }
            script::Step::CompletionKey(key) => {
                let took = self.completion_key(key);
                log::info!("completion key {key:?}: {took}");
            }
            script::Step::Hover(col, row) => {
                let pane = ui.focused();
                let (x, y) = ui.renderer.cell_origin(pane.rect, col, row);
                let (cw, ch) = ui.renderer.cell_size();
                self.mouse_pos = ((x + cw / 2.0) as f64, (y + ch / 2.0) as f64);
                self.update_hover();
            }
        }
    }
}

impl App {
    /// Give every pane the current plugins.
    fn share_plugins(ui: &mut Frontend, plugins: &Plugins) {
        ui.spawner.plugins = plugins.clone();
        for pane in ui.panes.values_mut() {
            pane.plugins = plugins.clone();
            // Plugins may now read output differently.
            pane.tables.clear();
        }
    }

    /// Load the plugins again after the market changed them; their themes
    /// may be the one in use.
    fn reload_plugins(&mut self) {
        let mut problems = Vec::new();
        self.plugins = load_plugins(self.config_path.as_deref(), &mut problems);
        self.theme = resolve_theme(
            &self.config,
            &self.plugins,
            self.high_contrast,
            &mut problems,
        );
        for p in &problems {
            log::warn!("plugins: {p}");
        }
        if let Some(ui) = &mut self.ui {
            for pane in ui.panes.values() {
                pane.session.set_theme(self.theme);
            }
            ui.renderer
                .set_colors(self.theme.cursor, self.theme.selection);
            ui.spawner.theme = self.theme;
            Self::share_plugins(ui, &self.plugins);
            ui.window.request_redraw();
        }
    }

    /// Re-read the config and apply what can change live: colors, fonts,
    /// padding and keybindings. Shell and scrollback apply to new tabs.
    fn reload_config(&mut self) {
        let Some(path) = self.config_path.clone() else {
            return;
        };
        let config = match Config::load_from(&path) {
            Ok(c) => c,
            Err(e) => {
                log::warn!("config: {e}");
                self.show_notice(notice::Notice::new(
                    format!("配置有误，保留原设置：{e}"),
                    true,
                ));
                return;
            }
        };
        if config == self.config {
            return;
        }
        let mut problems = Vec::new();
        self.plugins = load_plugins(Some(&path), &mut problems);
        let plugins = self.plugins.clone();
        self.high_contrast = config
            .accessibility
            .high_contrast
            .resolve(sysprefs::high_contrast);
        self.theme = resolve_theme(&config, &plugins, self.high_contrast, &mut problems);
        self.keymap = Keymap::new(
            cfg!(target_os = "macos"),
            &config.keybindings,
            &mut problems,
        );
        for p in &problems {
            log::warn!("config: {p}");
        }
        if let Some(ui) = &mut self.ui {
            ui.menus.set_keys(&self.keymap);
            for pane in ui.panes.values() {
                pane.session.set_theme(self.theme);
            }
            ui.renderer
                .set_colors(self.theme.cursor, self.theme.selection);
            let mut fo = font_options(&config);
            fo.size += ui.font_zoom;
            let font = ui.renderer.set_font(fo);
            let padding = ui.renderer.set_padding(config.window.padding);
            ui.spawner.theme = self.theme;
            ui.spawner.program = config.shell.program.clone();
            ui.spawner.args = config.shell.args.clone();
            ui.spawner.scrollback = config.scrollback;
            Self::share_plugins(ui, &self.plugins);
            if font || padding {
                ui.relayout();
            }
        }
        log::info!("config reloaded");
        self.config = config;
        self.refresh_sidebar();
        if let Some(msg) = self.apply_hotkey() {
            problems.insert(0, msg);
        }
        let n = match problems.first() {
            Some(p) => notice::Notice::new(format!("配置已重新加载，但有问题：{p}"), true),
            None => notice::Notice::new("配置已重新加载", false),
        };
        self.show_notice(n);
    }

    /// Register `[window] hotkey` (or drop it). A message if it failed.
    /// Switch to or from the high-contrast theme if the system setting
    /// changed.
    fn follow_system_contrast(&mut self) {
        let hc = sysprefs::high_contrast();
        if hc == self.high_contrast {
            return;
        }
        log::info!("system high contrast: {hc}");
        self.high_contrast = hc;
        let mut problems = Vec::new();
        self.theme = resolve_theme(&self.config, &self.plugins, hc, &mut problems);
        if let Some(ui) = &mut self.ui {
            for pane in ui.panes.values() {
                pane.session.set_theme(self.theme);
            }
            ui.renderer
                .set_colors(self.theme.cursor, self.theme.selection);
            ui.spawner.theme = self.theme;
            ui.window.request_redraw();
        }
    }

    fn apply_hotkey(&mut self) -> Option<String> {
        let spec = self.config.window.hotkey.clone();
        if spec.is_none() && self.hotkey.is_none() {
            return None;
        }
        let proxy = self.proxy.clone();
        let hk = self
            .hotkey
            .get_or_insert_with(|| hotkey::Hotkey::new(proxy));
        let msg = hk.set(spec.as_deref());
        if let Some(m) = &msg {
            log::warn!("{m}");
        }
        msg
    }

    /// Run a plugin's palette command against the focused pane and apply
    /// what it asks for.
    fn run_plugin_command(&mut self, id: &str) {
        let Some(ui) = &self.ui else { return };
        let pane = ui.focused();
        let session = &pane.session;
        let blocks = session.blocks();
        let last = blocks::last_finished(&blocks);
        let ctx = shellscape_plugin::CommandContext {
            cwd: session.cwd(),
            selection: session.selection_text(),
            last_command: last
                .and_then(|id| blocks.iter().find(|b| b.id == id))
                .and_then(|b| b.command.clone()),
            last_output: last.and_then(|id| session.block_output(id)),
        };
        let plugins = pane.plugins.clone();
        let actions = match plugins.run_command(id, &ctx) {
            Ok(a) => a,
            Err(e) => {
                log::warn!("{e}");
                return self.show_notice(notice::Notice::new(format!("插件出错：{e}"), true));
            }
        };
        for action in actions {
            log::info!("plugin {id}: {action:?}");
            match action {
                shellscape_plugin::PluginAction::Write { text } => {
                    if let Some(ui) = &self.ui {
                        let _ = ui.focused().session.write(text.as_bytes());
                    }
                }
                shellscape_plugin::PluginAction::Copy { text } => self.clipboard.set_text(&text),
                shellscape_plugin::PluginAction::Notify { text } => {
                    self.show_notice(notice::Notice::new(text, false))
                }
            }
        }
    }

    /// Open the preview panel; problems become a notice.
    fn preview(&mut self, req: preview::Request) {
        let r = self.ui.as_mut().map(|ui| ui.open_preview(req));
        if let Some(Err(msg)) = r {
            self.show_notice(notice::Notice::new(msg, true));
        }
    }

    fn show_notice(&mut self, n: notice::Notice) {
        let Some(ui) = &mut self.ui else {
            self.startup_notice = Some(n);
            return;
        };
        let wait = n.until.saturating_duration_since(std::time::Instant::now());
        ui.notice = Some(n);
        ui.window.request_redraw();
        let proxy = self.proxy.clone();
        std::thread::spawn(move || {
            std::thread::sleep(wait + std::time::Duration::from_millis(50));
            let _ = proxy.send_event(UserEvent::Redraw);
        });
    }
}

fn font_options(config: &Config) -> FontOptions {
    FontOptions {
        family: config.font.family.clone(),
        cjk_family: config.font.cjk_family.clone(),
        size: config.font.size,
        line_height: config.font.line_height,
    }
}

impl ApplicationHandler<UserEvent> for App {
    fn exiting(&mut self, _el: &ActiveEventLoop) {
        let Some(ui) = &self.ui else { return };
        // A window opened with `shellscape ssh host` doesn't replace the
        // saved layout.
        if self.remote.is_some() {
            return;
        }
        if !self.config.window.restore_session || ui.empty {
            restore::clear();
        } else {
            restore::save(&ui.saved());
        }
    }

    fn resumed(&mut self, el: &ActiveEventLoop) {
        if self.ui.is_none() {
            match self.start(el) {
                Ok(()) => {
                    if let Some(n) = self.startup_notice.take() {
                        self.show_notice(n);
                    }
                    self.start_script();
                }
                Err(e) => {
                    log::error!("failed to start: {e:#}");
                    el.exit();
                }
            }
        }
    }

    fn user_event(&mut self, el: &ActiveEventLoop, event: UserEvent) {
        let event = match event {
            UserEvent::Core(e) => e,
            UserEvent::Script(step) => return self.script_step(el, step),
            UserEvent::Preview(req) => return self.preview(req),
            UserEvent::Market => {
                let outcome = self
                    .ui
                    .as_mut()
                    .and_then(|ui| ui.market.as_mut())
                    .map(market_page::MarketPage::poll);
                if let Some(o) = outcome {
                    self.market_outcome(o);
                }
                return;
            }
            UserEvent::ConfigChanged => return self.reload_config(),
            UserEvent::Notice(text, error) => {
                return self.show_notice(notice::Notice::new(text, error));
            }
            UserEvent::TypeInto(id, text) => {
                if let Some(p) = self.ui.as_ref().and_then(|ui| ui.panes.get(&id)) {
                    p.type_text(&text);
                }
                return;
            }
            UserEvent::Redraw => {
                if let Some(ui) = &self.ui {
                    ui.window.request_redraw();
                }
                return;
            }
            UserEvent::Hotkey => {
                if let Some(ui) = &self.ui {
                    let shown = hotkey::toggle(
                        &ui.window,
                        self.config.window.dropdown,
                        self.window_focused,
                        || hide_app(el, &ui.window),
                    );
                    log::info!("global hotkey: {}", if shown { "shown" } else { "hidden" });
                }
                return;
            }
            UserEvent::Menu(id) => return self.menu_item(el, &id),
            UserEvent::AccessKit(e) => return self.accesskit_event(el, e.window_event),
            UserEvent::HostStatus(results) => {
                log::info!("host status: {results:?}");
                if let Some(ui) = &mut self.ui {
                    ui.sidebar.set_status(results);
                    ui.window.request_redraw();
                }
                return;
            }
        };
        if let CoreEvent::Wakeup(id) = &event
            && self
                .ui
                .as_ref()
                .is_some_and(|ui| ui.pending_tools.iter().any(|p| p.pane == *id))
        {
            self.check_pending_tools(*id);
        }
        let Some(ui) = &mut self.ui else { return };
        match event {
            CoreEvent::Wakeup(id) => {
                // Keep an open search current as output arrives.
                if let Some(pane) = ui.panes.get_mut(&id)
                    && pane.search.as_ref().is_some_and(search::Search::due)
                {
                    pane.refresh_search();
                }
                if ui.output_shows(id) {
                    ui.window.request_redraw();
                }
            }
            // The tab bar names the running command.
            CoreEvent::BlockStarted(..) | CoreEvent::BlockUpdated(..) => {
                ui.window.request_redraw();
            }
            CoreEvent::TitleChanged(..) => {
                ui.update_title();
                ui.window.request_redraw();
            }
            CoreEvent::BlockFinished(sid, id, code) => {
                ui.window.request_redraw();
                log::info!("command block {id:?} finished with {code:?}");
                // A command may have created or removed files.
                self.paths.clear();
                if let Some(pane) = ui.panes.get(&sid)
                    && let Some(b) = pane.session.blocks().into_iter().find(|b| b.id == id)
                    && let Some(cmd) = b.command.clone()
                {
                    let cwd = b.cwd.clone().or_else(|| pane.session.cwd());
                    self.history.add(&cmd, cwd, pane.remote.clone(), code);
                    let output = pane.session.block_output(id);
                    let text = a11y::finished_announcement(&cmd, code, output.as_deref());
                    ui.announce(text);
                }
            }
            CoreEvent::ClipboardStore(_, text) => self.clipboard.set_text(&text),
            CoreEvent::Exited(id, _) if ui.remove(id) => el.exit(),
            _ => {}
        }
    }

    fn window_event(&mut self, el: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
        if let WindowEvent::Focused(f) = event {
            self.window_focused = f;
            // The system setting may have changed while we were away.
            if f && self.config.accessibility.high_contrast == shellscape_config::Follow::Auto {
                self.follow_system_contrast();
            }
        }
        let Some(ui) = &mut self.ui else { return };
        if let Some(adapter) = &mut ui.a11y {
            adapter.process_event(&ui.window, &event);
        }
        match event {
            WindowEvent::CloseRequested => el.exit(),
            WindowEvent::Resized(size) => {
                ui.renderer.resize(size.width, size.height);
                ui.relayout();
            }
            WindowEvent::ScaleFactorChanged { scale_factor, .. } => {
                log::info!("scale factor changed to {scale_factor}");
                ui.renderer.set_scale(scale_factor as f32);
                ui.relayout();
            }
            WindowEvent::ModifiersChanged(m) => {
                self.mods = m.state();
                self.update_hover();
            }
            // Coming back into view (or to the front): redraw, since frames
            // were skipped while hidden and an idle shell won't trigger one.
            WindowEvent::Occluded(false) | WindowEvent::Focused(true) => ui.window.request_redraw(),
            WindowEvent::Ime(ime) => self.ime_event(ime),
            WindowEvent::MouseInput { state, button, .. } => {
                let button = match button {
                    MouseButton::Left => mouse::Button::Left,
                    MouseButton::Middle => mouse::Button::Middle,
                    MouseButton::Right => mouse::Button::Right,
                    _ => return,
                };
                let pressed = state == ElementState::Pressed;
                self.held = pressed.then_some(button);

                if pressed && ui.palette.take().is_some() {
                    // Clicking outside the palette closes it.
                    ui.window.request_redraw();
                    return;
                }
                if !self.selecting
                    && let Some((line, plus)) = ui.sidebar_hit(self.mouse_pos)
                {
                    self.held = None;
                    match (button, pressed) {
                        (mouse::Button::Left, true) => self.sidebar_click(line, plus),
                        (mouse::Button::Right, true) => self.sidebar_context(line),
                        _ => {}
                    }
                    return;
                }
                if pressed {
                    if let Some(tab) = ui.tab_at(self.mouse_pos) {
                        ui.workspace.select_tab(tab);
                        ui.relayout();
                        return;
                    }
                    // Clicking a pane focuses it.
                    if let Some(id) = ui.pane_at(self.mouse_pos)
                        && id != ui.workspace.focused()
                    {
                        ui.workspace.focus(id);
                        ui.update_title();
                        ui.window.request_redraw();
                    }
                }
                if self.completion_click(button, pressed)
                    || self.table_click(button, pressed)
                    || self.card_click(button, pressed)
                {
                    return;
                }
                let Some(ui) = &mut self.ui else { return };
                let pane = ui.focused();
                let (at, side) = ui.pointer_cell(pane, self.mouse_pos);
                let mode = pane.session.mouse_mode();

                // Cmd+click (Ctrl+click elsewhere) opens a link, even in
                // programs that track the mouse.
                if button == mouse::Button::Left
                    && pressed
                    && links::modifier_held(self.mods)
                    && let Some((_, link)) = ui.link_under(ui.workspace.focused(), at)
                {
                    self.held = None;
                    links::open(&link);
                    return;
                }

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
                    if let Some(at) = pane.report_at(at)
                        && let Some(bytes) = mouse::encode(mode, button, action, at, self.mods)
                    {
                        let _ = pane.session.write(&bytes);
                    }
                    return;
                }
                let source = pane.view.sources.get(at.row as usize).copied();
                match (button, pressed) {
                    (mouse::Button::Left, true)
                        if let Some(RowSource::Fold { start, end, .. }) = source =>
                    {
                        // Click a fold summary to unfold it.
                        if let Some(id) = blocks::folded_block(&pane.session.blocks(), start, end) {
                            pane.toggle_fold(id, false);
                            ui.window.request_redraw();
                        }
                    }
                    (mouse::Button::Left, true)
                        if !pane.view.alt_screen
                            && ui.renderer.in_gutter(pane.rect, self.mouse_pos.0 as f32) =>
                    {
                        // Gutter: on the prompt row it folds/unfolds the
                        // block, below it selects the output.
                        let Some(line) = pane.view.line_at_row(at.row) else {
                            return;
                        };
                        let blocks = pane.session.blocks();
                        if let Some(b) = blocks::header_at(&blocks, line) {
                            pane.toggle_fold(b.id, !b.folded);
                        } else if let Some(id) =
                            blocks::block_at(&blocks, line, pane.view.cursor_line)
                        {
                            pane.session.select_block_output(id);
                        }
                        ui.window.request_redraw();
                    }
                    (mouse::Button::Left, true) => {
                        let kind = match self.clicks.click(at) {
                            2 => SelectionKind::Word,
                            3 => SelectionKind::Line,
                            _ if self.mods.alt_key() => SelectionKind::Block,
                            _ => SelectionKind::Simple,
                        };
                        pane.session.start_selection(at, side, kind);
                        self.selecting = true;
                        ui.window.request_redraw();
                    }
                    (mouse::Button::Left, false) => self.selecting = false,
                    (mouse::Button::Right, true) => {
                        let info = ui.context_at(at);
                        let entries = menu_model::context_menu(&info, &self.keymap);
                        let pos = PhysicalPosition::new(self.mouse_pos.0, self.mouse_pos.1);
                        if !ui.menus.popup(&ui.window, &entries, pos) {
                            // No native menus here: right click pastes.
                            ui.focused().paste(&mut self.clipboard);
                        }
                    }
                    (mouse::Button::Middle, true) => pane.paste(&mut self.clipboard),
                    _ => {}
                }
            }
            WindowEvent::CursorLeft { .. } => {
                if ui.hover_card.take().is_some() {
                    ui.window.request_redraw();
                }
            }
            WindowEvent::CursorMoved { position, .. } => {
                self.mouse_pos = (position.x, position.y);
                if !self.selecting {
                    self.update_hover();
                    self.completion_hover();
                }
                let Some(ui) = &mut self.ui else { return };
                if !self.selecting && ui.sidebar_hit(self.mouse_pos).is_some() {
                    return;
                }
                // Drags stay in the focused pane, even past its edge.
                let pane = ui.focused();
                let (at, side) = ui.pointer_cell(pane, self.mouse_pos);
                if self.selecting {
                    pane.session.update_selection(at, side);
                    ui.window.request_redraw();
                    return;
                }
                let mode = pane.session.mouse_mode();
                if mouse::route(mode, self.mods, false) == mouse::Route::Report
                    && self.last_motion != Some(at)
                    && (self.held.is_some()
                        || pane
                            .rect
                            .contains(self.mouse_pos.0 as f32, self.mouse_pos.1 as f32))
                {
                    self.last_motion = Some(at);
                    let button = self.held.unwrap_or(mouse::Button::None);
                    if let Some(at) = pane.report_at(at)
                        && let Some(bytes) =
                            mouse::encode(mode, button, mouse::Action::Motion, at, self.mods)
                    {
                        let _ = pane.session.write(&bytes);
                    }
                }
            }
            // While composing, keys belong to the IME, not the program.
            WindowEvent::KeyboardInput { event, .. }
                if event.state == ElementState::Pressed
                    && ui.preedit.is_empty()
                    && ui.palette.is_some() =>
            {
                use winit::keyboard::{Key, NamedKey};
                let toggle = matches!(
                    event.physical_key,
                    PhysicalKey::Code(code)
                        if self.keymap.lookup(code, self.mods)
                            == Some(&Bound::Action(Action::OpenPalette))
                );
                let Some(p) = &mut ui.palette else { return };
                match &event.logical_key {
                    Key::Named(NamedKey::Escape) => ui.palette = None,
                    Key::Named(NamedKey::Enter) => return self.palette_run(el),
                    Key::Named(NamedKey::ArrowUp) => p.move_by(-1),
                    Key::Named(NamedKey::ArrowDown) => p.move_by(1),
                    Key::Named(NamedKey::Tab) => {
                        p.move_by(if self.mods.shift_key() { -1 } else { 1 })
                    }
                    Key::Named(NamedKey::ArrowLeft) => p.cycle(-1),
                    Key::Named(NamedKey::ArrowRight) => p.cycle(1),
                    Key::Named(NamedKey::Backspace) => p.backspace(),
                    // The palette shortcut again closes it.
                    _ if toggle => ui.palette = None,
                    _ => {
                        if let Some(text) = &event.text
                            && !self.mods.super_key()
                            && !self.mods.control_key()
                        {
                            p.push_str(text);
                        }
                    }
                }
                ui.window.request_redraw();
            }
            // The settings page takes the keyboard; while it records a
            // shortcut, every key goes to it.
            WindowEvent::KeyboardInput { event, .. }
                if event.state == ElementState::Pressed
                    && ui.preedit.is_empty()
                    && ui.settings.is_some() =>
            {
                let recording = ui.settings.as_ref().is_some_and(|p| p.recording());
                let bound = match event.physical_key {
                    PhysicalKey::Code(code) if !recording => {
                        self.keymap.lookup(code, self.mods).cloned()
                    }
                    _ => None,
                };
                if let Some(Bound::Action(action)) = bound {
                    if !self.run(action) {
                        el.exit();
                    }
                    return;
                }
                if let Some(key) = settings_page::PageKey::from_event(&event, self.mods, recording)
                    && let Some(page) = &mut ui.settings
                {
                    let outcome = page.key(key);
                    self.settings_outcome(outcome);
                }
            }
            // The market page takes the keyboard too; typing searches.
            WindowEvent::KeyboardInput { event, .. }
                if event.state == ElementState::Pressed
                    && ui.preedit.is_empty()
                    && ui.market.is_some()
                    && ui.palette.is_none() =>
            {
                if let PhysicalKey::Code(code) = event.physical_key
                    && let Some(Bound::Action(action)) =
                        self.keymap.lookup(code, self.mods).cloned()
                {
                    if !self.run(action) {
                        el.exit();
                    }
                    return;
                }
                if let Some(key) = market_page::PageKey::from_event(&event, self.mods)
                    && let Some(page) = &mut ui.market
                {
                    let outcome = page.key(key);
                    self.market_outcome(outcome);
                }
            }
            WindowEvent::KeyboardInput { event, .. }
                if event.state == ElementState::Pressed && ui.preedit.is_empty() =>
            {
                let bound = match event.physical_key {
                    PhysicalKey::Code(code) => self.keymap.lookup(code, self.mods).cloned(),
                    _ => None,
                };
                if let Some(Bound::Send(text)) = bound {
                    if ui.focused().search.is_none() && ui.focused().table.is_none() {
                        let session = &ui.focused().session;
                        session.scroll(i32::MIN / 2);
                        let _ = session.write(text.as_bytes());
                    }
                    return;
                }
                if let Some(Bound::Action(action)) = bound {
                    // Paste goes into an open table filter or find bar.
                    if action == Action::Paste
                        && ui.focused().table.is_some()
                        && let Some(text) = self.clipboard.get_text()
                    {
                        self.table_key(table::TableKey::Text(text));
                        return;
                    }
                    if action == Action::Paste
                        && let Some(s) = &mut ui.focused_mut().search
                    {
                        if let Some(text) = self.clipboard.get_text() {
                            s.insert(&text);
                        }
                        ui.search_key(search::KeyOutcome::Edited);
                        return;
                    }
                    if !self.run(action) {
                        el.exit();
                    }
                    return;
                }
                // An open table takes the keyboard.
                if ui.focused().table.is_some() {
                    if let Some(key) = table::TableKey::from_event(&event, self.mods) {
                        self.table_key(key);
                    }
                    return;
                }
                // An open find bar takes the keyboard.
                if let Some(s) = &mut ui.focused_mut().search {
                    let outcome = s.key(&event, self.mods);
                    ui.search_key(outcome);
                    return;
                }
                if self.keymap.swallow(self.mods) {
                    return;
                }
                // The completion menu, once ↓ steps into it.
                if self.mods.is_empty()
                    && let Some(key) = completion_key_of(&event.logical_key)
                    && self.completion_key(key)
                {
                    return;
                }
                // → at the end of the line takes the history suggestion.
                if event.logical_key == Key::Named(NamedKey::ArrowRight)
                    && self.mods.is_empty()
                    && self.accept_suggestion()
                {
                    return;
                }
                let Some(ui) = &mut self.ui else { return };
                let session = &ui.focused().session;
                if let Some(bytes) = input::encode(&event, self.mods, session.app_cursor_mode()) {
                    session.scroll(i32::MIN / 2); // jump back to the bottom on input
                    session.clear_selection();
                    let _ = session.write(&bytes);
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
                if ui.sidebar_hit(self.mouse_pos).is_some() {
                    let fit = ui.sidebar_fit();
                    ui.sidebar.scroll_by(whole as i32, fit);
                    ui.window.request_redraw();
                    return;
                }
                // Over the completion menu, the wheel scrolls its list.
                if let Some((id, menu)) = &mut ui.completion
                    && let Some(pane) = ui.panes.get(id)
                    && pane
                        .rect
                        .contains(self.mouse_pos.0 as f32, self.mouse_pos.1 as f32)
                {
                    let (col, row, _) = ui.renderer.cell_at(
                        pane.rect,
                        self.mouse_pos.0 as f32,
                        self.mouse_pos.1 as f32,
                    );
                    if menu.covers(col, row) {
                        menu.scroll_by(whole as i32);
                        ui.window.request_redraw();
                        return;
                    }
                }
                // The wheel scrolls the pane under the pointer.
                let id = ui
                    .pane_at(self.mouse_pos)
                    .unwrap_or_else(|| ui.workspace.focused());
                if id == ui.workspace.focused()
                    && let Some(page) = &mut ui.settings
                {
                    page.scroll_by(whole as i32);
                    ui.window.request_redraw();
                    return;
                }
                if id == ui.workspace.focused()
                    && let Some(page) = &mut ui.market
                {
                    page.scroll_by(whole as i32);
                    ui.window.request_redraw();
                    return;
                }
                if let Some(t) = ui.panes.get_mut(&id).and_then(|p| p.table.as_mut()) {
                    t.scroll_by(whole as i32);
                    ui.window.request_redraw();
                    return;
                }
                let Some(pane) = ui.panes.get(&id) else {
                    return;
                };
                let mode = pane.session.mouse_mode();
                let (at, _) = ui.pointer_cell(pane, self.mouse_pos);
                let up = whole > 0.0;
                let steps = (whole.abs() as usize).min(10);
                if mouse::route(mode, self.mods, false) == mouse::Route::Report {
                    let button = if up {
                        mouse::Button::WheelUp
                    } else {
                        mouse::Button::WheelDown
                    };
                    let Some(at) = pane.report_at(at) else { return };
                    for _ in 0..steps {
                        if let Some(bytes) =
                            mouse::encode(mode, button, mouse::Action::Press, at, self.mods)
                        {
                            let _ = pane.session.write(&bytes);
                        }
                    }
                } else if mode.alt_screen && mode.alternate_scroll {
                    // less, man, vim without mouse: wheel = arrow keys.
                    let key: &[u8] = match (up, pane.session.app_cursor_mode()) {
                        (true, true) => b"\x1bOA",
                        (true, false) => b"\x1b[A",
                        (false, true) => b"\x1bOB",
                        (false, false) => b"\x1b[B",
                    };
                    let _ = pane.session.write(&key.repeat(steps));
                } else {
                    pane.session.scroll(whole as i32);
                    ui.window.request_redraw();
                }
            }
            // Files dropped on the window: insert their paths.
            WindowEvent::DroppedFile(path) => ui.drop_file(&path.to_string_lossy()),
            WindowEvent::RedrawRequested => {
                self.sync_theme_preview();
                self.sync_completion();
                let suggestion = self.suggestion();
                if let Some(ui) = &mut self.ui {
                    ui.suggestion = suggestion;
                    ui.redraw();
                }
            }
            _ => {}
        }
    }
}

/// The completion menu's key for a key press, if it has one.
fn completion_key_of(key: &winit::keyboard::Key) -> Option<complete_menu::Key> {
    use complete_menu::Key as K;
    use winit::keyboard::{Key, NamedKey};
    Some(match key {
        Key::Named(NamedKey::ArrowUp) => K::Up,
        Key::Named(NamedKey::ArrowDown) => K::Down,
        Key::Named(NamedKey::PageUp) => K::PageUp,
        Key::Named(NamedKey::PageDown) => K::PageDown,
        Key::Named(NamedKey::Enter | NamedKey::Tab | NamedKey::ArrowRight) => K::Accept,
        Key::Named(NamedKey::Escape) => K::Close,
        _ => return None,
    })
}

/// Read the plugin manifests next to the config file.
fn load_plugins(config_path: Option<&std::path::Path>, problems: &mut Vec<String>) -> Plugins {
    let Some(path) = config_path else {
        return Plugins::none();
    };
    let dir = Plugins::default_dir(path);
    let plugins = Plugins::load(&dir, problems);
    if !plugins.is_empty() {
        log::info!("plugins: {plugins:?} from {}", dir.display());
    }
    plugins
}

/// A color scheme contributed by a plugin, by name.
/// The configured colors, or the high-contrast theme when that is on.
fn resolve_theme(
    config: &Config,
    plugins: &Plugins,
    high_contrast: bool,
    problems: &mut Vec<String>,
) -> Theme {
    let theme = config.theme_with(&|name| plugin_theme(plugins, name), problems);
    if high_contrast {
        Theme::high_contrast()
    } else {
        theme
    }
}

fn plugin_theme(plugins: &Plugins, name: &str) -> Option<Theme> {
    let t = plugins.theme(name)?;
    let text = std::fs::read_to_string(&t.path)
        .map_err(|e| log::warn!("theme {name:?}: {}: {e}", t.path.display()))
        .ok()?;
    let colors = shellscape_config::ColorsConfig::parse_file(&text)
        .map_err(|e| log::warn!("theme {name:?}: {}: {e}", t.path.display()))
        .ok()?;
    if colors
        .scheme
        .as_deref()
        .is_some_and(|s| s.eq_ignore_ascii_case(name))
    {
        log::warn!("theme {name:?} names itself as its scheme");
        return None;
    }
    let mut problems = Vec::new();
    let theme = colors.theme(&mut problems);
    for p in problems {
        log::warn!("theme {name:?}: {p}");
    }
    Some(theme)
}

fn main() -> Result<()> {
    diag::init();
    let config_path = Config::path();
    // `shellscape --import iterm2|wezterm|alacritty`
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let [flag, name] = args.as_slice()
        && flag == "--import"
    {
        let path = config_path
            .clone()
            .ok_or_else(|| anyhow::anyhow!("no config directory"))?;
        match first_run::import_now(name, &path) {
            Ok(msg) => {
                println!("{msg}");
                return Ok(());
            }
            Err(e) => anyhow::bail!(e),
        }
    }
    let imported = config_path.as_deref().and_then(first_run::ensure_config);
    let (config, mut problems) = match config_path.as_deref().map(Config::load_from) {
        Some(Ok(c)) => (c, Vec::new()),
        Some(Err(e)) => (Config::default(), vec![e]),
        None => (Config::default(), Vec::new()),
    };
    let plugins = load_plugins(config_path.as_deref(), &mut problems);
    let high_contrast = config
        .accessibility
        .high_contrast
        .resolve(sysprefs::high_contrast);
    let theme = resolve_theme(&config, &plugins, high_contrast, &mut problems);
    if high_contrast {
        log::info!("high contrast colors");
    }
    let keymap = Keymap::new(
        cfg!(target_os = "macos"),
        &config.keybindings,
        &mut problems,
    );
    for p in &problems {
        log::warn!("config: {p}");
    }
    let crashed = diag::unseen_crash();
    let startup_notice = match (problems.first(), imported, crashed) {
        (Some(p), _, _) => Some(notice::Notice::new(format!("配置有误：{p}"), true)),
        (None, _, Some(_)) => Some(notice::Notice::new(
            "Shellscape 上次意外退出，已保存崩溃报告。帮助 → 导出诊断日志 可打包发给开发者",
            true,
        )),
        (None, Some(msg), None) => Some(notice::Notice::new(msg, false)),
        (None, None, None) => None,
    };
    let event_loop = EventLoop::<UserEvent>::with_user_event().build()?;
    let proxy = event_loop.create_proxy();
    let watcher = config_path.clone().and_then(|path| {
        let proxy = proxy.clone();
        shellscape_config::Watcher::spawn(path, std::time::Duration::from_millis(500), move || {
            let _ = proxy.send_event(UserEvent::ConfigChanged);
        })
        .ok()
    });
    if let Some(p) = &config_path {
        log::info!("config: {}", p.display());
    }
    let mut app = App {
        config,
        remote: remote_from_args(std::env::args().skip(1)),
        theme,
        high_contrast,
        keymap,
        history: history::History::load(),
        paths: complete::Cache::default(),
        hotkey: None,
        window_focused: true,
        config_path,
        _watcher: watcher,
        startup_notice,
        proxy,
        plugins,
        ui: None,
        mods: ModifiersState::empty(),
        scroll_accum: 0.0,
        clipboard: clipboard::Clipboard::new(),
        mouse_pos: (0.0, 0.0),
        held: None,
        last_motion: None,
        clicks: mouse::ClickCounter::default(),
        selecting: false,
        prober: None,
    };
    event_loop.run_app(&mut app)?;
    Ok(())
}

/// Hide the app so the previously active one comes back (macOS), or just
/// the window elsewhere.
fn hide_app(el: &ActiveEventLoop, window: &Window) {
    #[cfg(target_os = "macos")]
    {
        use winit::platform::macos::ActiveEventLoopExtMacOS;
        let _ = window;
        el.hide_application();
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = el;
        window.set_visible(false);
    }
}

/// The title bar / taskbar icon on Windows and Linux (macOS takes the
/// bundle's .icns). Made by scripts/make-icons.py.
fn window_icon() -> Option<winit::window::Icon> {
    const RGBA: &[u8] = include_bytes!("../assets/icon-64.rgba");
    winit::window::Icon::from_rgba(RGBA.to_vec(), 64, 64)
        .map_err(|e| log::warn!("window icon: {e}"))
        .ok()
}

/// A tree whose panes all started, or `None`.
fn shape_of(tree: Shape<Option<SessionId>>) -> Option<Shape<SessionId>> {
    if tree.panes().iter().any(|p| p.is_none()) {
        return None;
    }
    Some(tree.map(&mut |p| p.expect("checked above")))
}

/// `shellscape ssh <dest>` or `shellscape --ssh <dest>`.
fn remote_from_args(mut args: impl Iterator<Item = String>) -> Option<String> {
    while let Some(a) = args.next() {
        if a == "ssh" || a == "--ssh" {
            return args.next();
        }
        if let Some(d) = a.strip_prefix("--ssh=") {
            return Some(d.to_string());
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::{remote_from_args, tab_label};

    #[test]
    fn ssh_destination_from_args() {
        let a = |v: &[&str]| remote_from_args(v.iter().map(|s| s.to_string()));
        assert_eq!(a(&[]), None);
        assert_eq!(a(&["ssh", "web"]), Some("web".into()));
        assert_eq!(a(&["--ssh", "me@host:22"]), Some("me@host:22".into()));
        assert_eq!(a(&["--ssh=web"]), Some("web".into()));
        assert_eq!(a(&["-psn_0_123"]), None);
    }

    #[test]
    fn tab_labels_are_short() {
        let home = Some("/Users/x");
        assert_eq!(
            tab_label(Some("vim notes.md"), Some("/tmp"), home, "t"),
            "vim"
        );
        assert_eq!(
            tab_label(Some("/usr/bin/top -o cpu"), None, home, ""),
            "top"
        );
        assert_eq!(tab_label(None, Some("/Users/x"), home, "t"), "~");
        assert_eq!(tab_label(None, Some("/Users/x/src/"), home, "t"), "src");
        assert_eq!(tab_label(None, Some("/"), home, "t"), "/");
        assert_eq!(tab_label(None, None, home, "user@host: ~"), "user@host: ~");
        assert_eq!(tab_label(None, None, home, ""), "shell");
        // Windows paths and programs.
        let home = Some("C:/Users/x");
        assert_eq!(
            tab_label(Some(r"C:\tools\vim.exe a.txt"), None, home, ""),
            "vim"
        );
        assert_eq!(tab_label(None, Some(r"C:\Users\x"), home, ""), "~");
        assert_eq!(tab_label(None, Some("C:/Users/x/src"), home, ""), "src");
    }
}
