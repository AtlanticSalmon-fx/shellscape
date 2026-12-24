//! Command output as a table: the "⊞ 表格" badge on blocks whose output
//! was recognised, and the table view that covers the pane while open
//! (sort by clicking a header, type to filter, act on a row, Esc for the
//! raw text again). Recognition, sorting, filtering and row actions live in
//! `shellscape-table`; this module only draws cells and maps input.

use std::sync::Arc;

use shellscape_core::{BlockId, BlockState, CellFlags, CommandBlock, Rgb, ScreenSnapshot};
use shellscape_table::{ActionKind, RowAction, SortDir, Table, TableKind, TableView, row_actions};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};
use winit::event::KeyEvent;
use winit::keyboard::{Key, ModifiersState, NamedKey};

use crate::ime::{self, Preedit};
use crate::overlay;

const BAR_BG: Rgb = Rgb::new(0x30, 0x34, 0x3c);
const HEAD_BG: Rgb = Rgb::new(0x26, 0x29, 0x30);
const SEL_BG: Rgb = Rgb::new(0x2f, 0x4a, 0x6e);
const FG: Rgb = Rgb::new(0xe6, 0xe6, 0xe6);
const DIM: Rgb = Rgb::new(0x9a, 0xa0, 0xa8);
const ACCENT: Rgb = Rgb::new(0x8c, 0xc8, 0xff);
const DANGER: Rgb = Rgb::new(0xf0, 0x80, 0x80);
const BUTTON_BG: Rgb = Rgb::new(0x3c, 0x42, 0x4c);
const ARMED_BG: Rgb = Rgb::new(0x8a, 0x2c, 0x2c);

/// Badge shown at the right end of a block's prompt row.
pub const BADGE: &str = " ⊞ 表格 ";

/// Widest a column gets before it is cut with "…".
const MAX_COL: usize = 48;
const GAP: usize = 2;

/// Recognise a finished block's output. `None` = not a table. Plugin
/// parsers that claim the command's program go first.
pub fn detect(
    block: &CommandBlock,
    output: &str,
    plugins: &shellscape_plugin::Plugins,
) -> Option<Arc<Table>> {
    let command = block.command.as_deref();
    plugins
        .parse_table(command, output)
        .and_then(|t| shellscape_table::from_cells(command, t.columns, t.rows))
        .or_else(|| shellscape_table::detect(command, output))
        .map(Arc::new)
}

/// Keys the table view understands, separated from winit for testing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TableKey {
    Up,
    Down,
    PageUp,
    PageDown,
    Home,
    End,
    Left,
    Right,
    /// Sort by the focused column (cycles).
    Sort,
    /// The selected row's first action.
    Enter,
    Escape,
    Backspace,
    DeleteWord,
    Text(String),
}

impl TableKey {
    pub fn from_event(event: &KeyEvent, mods: ModifiersState) -> Option<TableKey> {
        let word = mods.alt_key() || mods.control_key() || mods.super_key();
        Some(match &event.logical_key {
            Key::Named(NamedKey::ArrowUp) => TableKey::Up,
            Key::Named(NamedKey::ArrowDown) => TableKey::Down,
            Key::Named(NamedKey::PageUp) => TableKey::PageUp,
            Key::Named(NamedKey::PageDown) => TableKey::PageDown,
            Key::Named(NamedKey::Home) => TableKey::Home,
            Key::Named(NamedKey::End) => TableKey::End,
            Key::Named(NamedKey::ArrowLeft) => TableKey::Left,
            Key::Named(NamedKey::ArrowRight) => TableKey::Right,
            Key::Named(NamedKey::Tab) => TableKey::Sort,
            Key::Named(NamedKey::Enter) => TableKey::Enter,
            Key::Named(NamedKey::Escape) => TableKey::Escape,
            Key::Named(NamedKey::Backspace) if word => TableKey::DeleteWord,
            Key::Named(NamedKey::Backspace) => TableKey::Backspace,
            Key::Named(NamedKey::Space) => TableKey::Text(" ".into()),
            _ if mods.control_key() || mods.super_key() => return None,
            Key::Character(_) => match event.text.as_deref() {
                Some(t) if !t.chars().any(char::is_control) => TableKey::Text(t.into()),
                _ => return None,
            },
            _ => return None,
        })
    }

    /// Names used by scripted tests (`table-key:down`).
    pub fn parse(name: &str) -> Option<TableKey> {
        Some(match name {
            "up" => TableKey::Up,
            "down" => TableKey::Down,
            "pageup" => TableKey::PageUp,
            "pagedown" => TableKey::PageDown,
            "home" => TableKey::Home,
            "end" => TableKey::End,
            "left" => TableKey::Left,
            "right" => TableKey::Right,
            "tab" | "sort" => TableKey::Sort,
            "enter" => TableKey::Enter,
            "esc" => TableKey::Escape,
            "backspace" => TableKey::Backspace,
            _ => return None,
        })
    }
}

/// What the frontend should do after input.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// Nothing visible changed.
    Ignored,
    Redraw,
    /// Back to the raw output.
    Close,
    /// Carry out a row action (already confirmed if destructive).
    Act(RowAction),
}

/// Where a cell is in the table view.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hit {
    Close,
    Header(usize),
    /// Index into the visible rows.
    Row(usize),
    Action(usize),
    Nothing,
}

/// Screen layout for a pane size.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Layout {
    /// `(start col, width)` per column; zero width = hidden.
    cols: Vec<(usize, usize)>,
    /// Rows available for data.
    body: usize,
    /// First body row on screen.
    body_top: usize,
}

pub struct TableUi {
    pub block: BlockId,
    table: Arc<Table>,
    view: TableView,
    title: String,
    /// Natural column widths (header and cells, capped).
    widths: Vec<usize>,
    /// Selected position in the visible rows.
    selected: usize,
    /// Column that Tab sorts by.
    column: usize,
    /// First visible row.
    scroll: usize,
    /// A destructive action waiting for a second press.
    armed: Option<RowAction>,
    /// One-line feedback ("已复制") shown in the action bar.
    flash: Option<String>,
    /// Body rows last drawn, for paging.
    page: usize,
}

impl TableUi {
    pub fn new(block: &CommandBlock, table: Arc<Table>) -> Self {
        let n = table.columns.len();
        let mut widths: Vec<usize> = table
            .columns
            .iter()
            .map(|c| c.name.width() + 2) // room for the sort arrow
            .collect();
        // Sample at most 2000 rows: enough for widths, quick for huge tables.
        for r in table.rows.iter().take(2000) {
            for (w, c) in widths.iter_mut().zip(&r.cells) {
                *w = (*w).max(display_width(c));
            }
        }
        for w in &mut widths {
            *w = (*w).min(MAX_COL);
        }
        let title = block
            .command
            .clone()
            .filter(|c| !c.trim().is_empty())
            .unwrap_or_else(|| kind_name(table.kind).to_string());
        let view = TableView::new(&table);
        debug_assert_eq!(widths.len(), n);
        TableUi {
            block: block.id,
            table,
            view,
            title,
            widths,
            selected: 0,
            column: 0,
            scroll: 0,
            armed: None,
            flash: None,
            page: 10,
        }
    }

    pub fn table(&self) -> &Table {
        &self.table
    }

    pub fn title(&self) -> &str {
        &self.title
    }

    /// Position of the selected row among the visible (filtered) rows.
    pub fn selected_index(&self) -> usize {
        self.selected
    }

    /// Select the row at `pos` among the visible rows (screen readers).
    pub fn select_at(&mut self, pos: usize) {
        self.select(pos.min(isize::MAX as usize) as isize);
    }

    pub fn filter(&self) -> &str {
        self.view.filter()
    }

    pub fn sort(&self) -> Option<(usize, SortDir)> {
        self.view.sort
    }

    pub fn visible_rows(&self) -> &[usize] {
        self.view.rows()
    }

    /// Index into `table.rows` of the selected row.
    pub fn selected_row(&self) -> Option<usize> {
        self.view.rows().get(self.selected).copied()
    }

    pub fn armed(&self) -> Option<&RowAction> {
        self.armed.as_ref()
    }

    pub fn set_flash(&mut self, text: impl Into<String>) {
        self.flash = Some(text.into());
    }

    /// Text for Cmd+C: the selected cell in the focused column.
    pub fn copy_text(&self) -> Option<String> {
        let r = self.selected_row()?;
        Some(self.table.cell(r, self.column).to_string()).filter(|s| !s.is_empty())
    }

    pub fn actions(&self) -> Vec<RowAction> {
        let Some(r) = self.selected_row() else {
            return Vec::new();
        };
        let mut actions = row_actions(&self.table, r);
        // Never offer to kill Shellscape itself (Enter twice would do it).
        let me = std::process::id();
        let mine = [format!("kill {me}"), format!("kill -9 {me}")];
        actions.retain(|a| !matches!(&a.kind, ActionKind::Run(c) if mine.contains(c)));
        actions
    }

    pub fn set_filter(&mut self, filter: &str) {
        let keep = self.selected_row();
        self.view.set_filter(&self.table, filter);
        self.reselect(keep);
    }

    pub fn toggle_sort(&mut self, col: usize) {
        if col >= self.table.columns.len() {
            return;
        }
        let keep = self.selected_row();
        self.column = col;
        self.view.toggle_sort(&self.table, col);
        self.reselect(keep);
    }

    /// Keep the same row selected after the order changed, if visible.
    fn reselect(&mut self, keep: Option<usize>) {
        self.selected = keep
            .and_then(|k| self.view.rows().iter().position(|&r| r == k))
            .unwrap_or(0);
        self.armed = None;
        self.reveal();
    }

    fn select(&mut self, i: isize) {
        let n = self.view.rows().len();
        if n == 0 {
            return;
        }
        self.selected = i.clamp(0, n as isize - 1) as usize;
        self.armed = None;
        self.flash = None;
        self.reveal();
    }

    /// Scroll so the selection is on screen.
    fn reveal(&mut self) {
        let page = self.page.max(1);
        if self.selected < self.scroll {
            self.scroll = self.selected;
        } else if self.selected >= self.scroll + page {
            self.scroll = self.selected + 1 - page;
        }
        let max = self.view.rows().len().saturating_sub(page);
        self.scroll = self.scroll.min(max);
    }

    /// Wheel: positive scrolls towards the top.
    pub fn scroll_by(&mut self, lines: i32) {
        let max = self.view.rows().len().saturating_sub(self.page.max(1));
        self.scroll = (self.scroll as i64 - lines as i64).clamp(0, max as i64) as usize;
    }

    /// Run an action; destructive ones need a second press.
    fn trigger(&mut self, action: RowAction) -> Outcome {
        if action.destructive && self.armed.as_ref() != Some(&action) {
            self.armed = Some(action);
            return Outcome::Redraw;
        }
        self.armed = None;
        Outcome::Act(action)
    }

    pub fn key(&mut self, key: TableKey) -> Outcome {
        let sel = self.selected as isize;
        let page = self.page.max(1) as isize;
        match key {
            TableKey::Up => self.select(sel - 1),
            TableKey::Down => self.select(sel + 1),
            TableKey::PageUp => self.select(sel - page),
            TableKey::PageDown => self.select(sel + page),
            TableKey::Home => self.select(0),
            TableKey::End => self.select(isize::MAX / 2),
            TableKey::Left => self.column = self.column.saturating_sub(1),
            TableKey::Right => {
                self.column = (self.column + 1).min(self.table.columns.len().saturating_sub(1))
            }
            TableKey::Sort => self.toggle_sort(self.column),
            TableKey::Enter => {
                return match self.actions().into_iter().next() {
                    Some(a) => self.trigger(a),
                    None => Outcome::Ignored,
                };
            }
            TableKey::Escape => {
                if self.armed.take().is_some() {
                    return Outcome::Redraw;
                }
                return Outcome::Close;
            }
            TableKey::Backspace => {
                let mut f = self.view.filter().to_string();
                if f.pop().is_none() {
                    return Outcome::Ignored;
                }
                self.set_filter(&f);
            }
            TableKey::DeleteWord => {
                let f = self.view.filter().trim_end();
                let cut = f.rfind(char::is_whitespace).map_or(0, |i| i + 1);
                let f = f[..cut].to_string();
                self.set_filter(&f);
            }
            TableKey::Text(t) => {
                let clean: String = t
                    .chars()
                    .map(|c| if c.is_whitespace() { ' ' } else { c })
                    .filter(|c| !c.is_control())
                    .collect();
                if clean.is_empty() {
                    return Outcome::Ignored;
                }
                let f = format!("{}{clean}", self.view.filter());
                self.set_filter(&f);
            }
        }
        // Anything but a second Enter/click cancels a pending confirmation.
        self.armed = None;
        Outcome::Redraw
    }

    /// A left click on cell `(col, row)` of a pane `cols × rows`.
    pub fn click(&mut self, col: u16, row: u16, cols: u16, rows: u16) -> Outcome {
        match self.hit(col, row, cols, rows) {
            Hit::Close => Outcome::Close,
            Hit::Header(c) => {
                self.toggle_sort(c);
                Outcome::Redraw
            }
            Hit::Row(i) => {
                self.select((self.scroll + i) as isize);
                Outcome::Redraw
            }
            Hit::Action(i) => match self.actions().into_iter().nth(i) {
                Some(a) => self.trigger(a),
                None => Outcome::Ignored,
            },
            Hit::Nothing => Outcome::Ignored,
        }
    }

    fn layout(&self, cols: usize, rows: usize) -> Layout {
        let avail = cols.saturating_sub(1); // left margin
        let fitted = fit_widths(&self.widths, avail, GAP);
        let mut x = 1;
        let cols_out = fitted
            .iter()
            .map(|&w| {
                let at = x;
                if w > 0 {
                    x += w + GAP;
                }
                (at, w)
            })
            .collect();
        Layout {
            cols: cols_out,
            body: rows.saturating_sub(3),
            body_top: 2,
        }
    }

    pub fn hit(&self, col: u16, row: u16, cols: u16, rows: u16) -> Hit {
        let (col, row, cols_n, rows_n) = (col as usize, row as usize, cols as usize, rows as usize);
        if rows_n < 4 {
            return Hit::Nothing;
        }
        let lay = self.layout(cols_n, rows_n);
        if row == 0 {
            return if col + close_label().width() >= cols_n {
                Hit::Close
            } else {
                Hit::Nothing
            };
        }
        if row == 1 {
            return lay
                .cols
                .iter()
                .position(|&(at, w)| w > 0 && col >= at && col < at + w + GAP)
                .map_or(Hit::Nothing, Hit::Header);
        }
        if row == rows_n - 1 {
            return action_spans(&self.actions(), self.armed.as_ref())
                .iter()
                .position(|&(at, w)| col >= at && col < at + w)
                .map_or(Hit::Nothing, Hit::Action);
        }
        let i = row - lay.body_top;
        if self.scroll + i < self.view.rows().len() {
            Hit::Row(i)
        } else {
            Hit::Nothing
        }
    }

    /// Paint the table over the whole pane, with the input method's
    /// unfinished text (if it goes here) in the filter. Returns the cell
    /// of the filter's caret.
    pub fn draw(
        &mut self,
        snap: &mut ScreenSnapshot,
        preedit: Option<&Preedit>,
    ) -> Option<(u16, u16)> {
        let (cols, rows) = (snap.cols as usize, snap.rows as usize);
        if cols < 10 || rows < 4 {
            return None;
        }
        let lay = self.layout(cols, rows);
        // Keep the wheel's scroll position; only clamp it to the new size.
        self.page = lay.body.max(1);
        self.scroll_by(0);
        let plain = CellFlags::default();
        let bold = CellFlags {
            bold: true,
            ..plain
        };
        let bg = snap.default_bg;
        for r in 0..rows {
            fill(snap, r, 0, cols, bg);
        }
        snap.cursor.visible = false;

        // Title bar: "⊞ docker ps -a   3/5 行   筛选 up▏          原文 Esc"
        fill(snap, 0, 0, cols, BAR_BG);
        let shown = self.view.rows().len();
        let total = self.table.rows.len();
        let more = if self.table.truncated { "+" } else { "" };
        let count = if shown == total {
            format!("{total}{more} 行")
        } else {
            format!("{shown}/{total}{more} 行")
        };
        let close = close_label();
        let mut x = put(snap, 0, 1, "⊞ ", ACCENT, bold, BAR_BG);
        let title_room = (cols / 3).max(8);
        x = put(
            snap,
            0,
            x,
            &truncate(&self.title, title_room),
            FG,
            bold,
            BAR_BG,
        );
        x = put(snap, 0, x + 2, &count, DIM, plain, BAR_BG);
        x = put(snap, 0, x + 3, "筛选 ", DIM, plain, BAR_BG);
        let filter_room = cols.saturating_sub(x + close.width() + 2);
        let f = self.view.filter();
        let preedit = preedit.filter(|p| !p.is_empty());
        let composing = preedit.map_or(0, Preedit::width);
        let f_shown = tail(f, filter_room.saturating_sub(1 + composing));
        let mut caret = x;
        if f.is_empty() && preedit.is_none() {
            let hint = "输入文字筛选，如 user:root %cpu>5";
            put(snap, 0, x, "▏", ACCENT, plain, BAR_BG);
            put(
                snap,
                0,
                x + 1,
                &truncate(hint, filter_room.saturating_sub(1)),
                DIM,
                plain,
                BAR_BG,
            );
        } else {
            let mut x2 = put(snap, 0, x, &f_shown, FG, plain, BAR_BG);
            caret = x2;
            if let Some(p) = preedit {
                let from = x2.min(cols);
                (x2, caret) = ime::put_in_field(snap, 0, from, p, FG);
                for c in &mut snap.cells[from..x2.max(from)] {
                    c.bg = BAR_BG;
                }
            }
            put(snap, 0, x2, "▏", ACCENT, plain, BAR_BG);
        }
        put(snap, 0, cols - close.width(), &close, ACCENT, plain, BAR_BG);

        // Header.
        fill(snap, 1, 0, cols, HEAD_BG);
        for (c, &(at, w)) in lay.cols.iter().enumerate() {
            if w == 0 {
                continue;
            }
            let arrow = match self.view.sort {
                Some((s, SortDir::Asc)) if s == c => " ▲",
                Some((s, SortDir::Desc)) if s == c => " ▼",
                _ => "",
            };
            let name = format!("{}{arrow}", self.table.columns[c].name);
            let fg = if c == self.column { ACCENT } else { FG };
            let text = truncate(&name, w);
            let x = if self.table.columns[c].align_right {
                at + w - text.width()
            } else {
                at
            };
            put(snap, 1, x, &text, fg, bold, HEAD_BG);
        }

        // Body.
        let visible = self.view.rows();
        for i in 0..lay.body {
            let Some(&r) = visible.get(self.scroll + i) else {
                break;
            };
            let row = lay.body_top + i;
            let selected = self.scroll + i == self.selected;
            let rbg = if selected { SEL_BG } else { bg };
            if selected {
                fill(snap, row, 0, cols, rbg);
            }
            for (c, &(at, w)) in lay.cols.iter().enumerate() {
                if w == 0 {
                    continue;
                }
                let text = truncate(&one_line(self.table.cell(r, c)), w);
                let x = if self.table.columns[c].align_right {
                    at + w - text.width()
                } else {
                    at
                };
                let fg = cell_color(&self.table, r, c).unwrap_or(snap.default_fg);
                put(snap, row, x, &text, fg, plain, rbg);
            }
        }
        if visible.is_empty() {
            let msg = if total == 0 {
                "（空）"
            } else {
                "没有匹配的行"
            };
            put(snap, lay.body_top, 2, msg, DIM, plain, bg);
        }

        // Action bar (or a confirmation / feedback line).
        let last = rows - 1;
        fill(snap, last, 0, cols, BAR_BG);
        let actions = self.actions();
        let spans = action_spans(&actions, self.armed.as_ref());
        for (a, &(at, w)) in actions.iter().zip(&spans) {
            let armed = self.armed.as_ref() == Some(a);
            let label = action_label(a, armed);
            let (fg, b) = match (armed, a.destructive) {
                (true, _) => (FG, ARMED_BG),
                (false, true) => (DANGER, BUTTON_BG),
                (false, false) => (FG, BUTTON_BG),
            };
            if at + w <= cols {
                fill(snap, last, at, w, b);
                put(snap, last, at + 1, &label, fg, plain, b);
            }
        }
        let end = spans.last().map_or(1, |&(at, w)| at + w + 2);
        let note = match (&self.armed, &self.flash) {
            (Some(a), _) => match &a.kind {
                ActionKind::Run(cmd) => format!("再按一次确认：{cmd}"),
                _ => "再按一次确认".into(),
            },
            (None, Some(f)) => f.clone(),
            (None, None) => "↑↓ 选择  ←→ 选列  Tab 排序  ⏎ 第一个操作  Esc 原文".into(),
        };
        if end < cols {
            let color = if self.armed.is_some() { DANGER } else { DIM };
            put(
                snap,
                last,
                end,
                &truncate(&note, cols - end),
                color,
                plain,
                BAR_BG,
            );
        }
        Some((caret.min(cols - 1) as u16, 0))
    }
}

fn close_label() -> String {
    " 原文 Esc ".into()
}

fn kind_name(kind: TableKind) -> &'static str {
    match kind {
        TableKind::LsLong | TableKind::Ls => "文件",
        TableKind::Ps => "进程",
        TableKind::Lsof => "打开的文件",
        TableKind::Sockets => "网络连接",
        TableKind::DockerPs => "容器",
        TableKind::DockerImages => "镜像",
        TableKind::Columns => "表格",
        TableKind::Json => "JSON",
        TableKind::Csv => "CSV",
        TableKind::Tsv => "TSV",
    }
}

fn action_label(a: &RowAction, armed: bool) -> String {
    if armed {
        format!("确认{}", a.id.label_zh())
    } else {
        a.id.label_zh().to_string()
    }
}

/// `(start col, width)` of each action button in the bottom bar.
fn action_spans(actions: &[RowAction], armed: Option<&RowAction>) -> Vec<(usize, usize)> {
    let mut x = 1;
    actions
        .iter()
        .map(|a| {
            let w = action_label(a, armed == Some(a)).width() + 2;
            let at = x;
            x += w + 1;
            (at, w)
        })
        .collect()
}

/// Directories and links stand out in file listings; failed states in
/// container and pod lists.
fn cell_color(t: &Table, row: usize, col: usize) -> Option<Rgb> {
    let name = t.columns.get(col)?.name.as_str();
    let cell = t.cell(row, col);
    match t.kind {
        TableKind::LsLong | TableKind::Ls if name == "Name" => {
            match t.column("Type").map(|c| t.cell(row, c)) {
                Some("dir") => Some(Rgb::new(0x7a, 0xa6, 0xda)),
                Some("link") => Some(Rgb::new(0x5f, 0xc8, 0xc8)),
                Some("exec") => Some(Rgb::new(0x5f, 0xb8, 0x6a)),
                _ => None,
            }
        }
        _ if name.eq_ignore_ascii_case("status") => {
            let l = cell.to_ascii_lowercase();
            if l.starts_with("up") || l == "running" || l.starts_with("completed") {
                Some(Rgb::new(0x5f, 0xb8, 0x6a))
            } else if l.starts_with("exited")
                || l.contains("error")
                || l.contains("crash")
                || l.contains("backoff")
            {
                Some(DANGER)
            } else {
                None
            }
        }
        _ => None,
    }
}

/// Shrink the widest columns until everything fits in `avail` (columns
/// never go below 4 cells; if even that doesn't fit, trailing columns are
/// hidden).
fn fit_widths(natural: &[usize], avail: usize, gap: usize) -> Vec<usize> {
    let mut w = natural.to_vec();
    let total = |w: &[usize]| -> usize {
        let shown: Vec<_> = w.iter().filter(|&&x| x > 0).collect();
        shown.iter().map(|&&x| x).sum::<usize>() + gap * shown.len().saturating_sub(1)
    };
    while total(&w) > avail {
        let (i, &max) = match w
            .iter()
            .enumerate()
            .max_by_key(|(i, x)| (**x, std::cmp::Reverse(*i)))
        {
            Some(m) => m,
            None => break,
        };
        if max > 4 {
            w[i] -= 1;
        } else if let Some(last) = w.iter().rposition(|&x| x > 0) {
            if last == 0 {
                w[0] = avail.max(1);
                break;
            }
            w[last] = 0;
        } else {
            break;
        }
    }
    w
}

fn display_width(s: &str) -> usize {
    s.chars().map(|c| c.width().unwrap_or(0)).sum()
}

fn one_line(s: &str) -> String {
    if s.contains(['\n', '\t', '\r']) {
        s.replace(['\n', '\t', '\r'], " ")
    } else {
        s.to_string()
    }
}

/// Cut to `max` display cells, ending in "…" when cut.
pub(crate) fn truncate(s: &str, max: usize) -> String {
    if s.width() <= max {
        return s.to_string();
    }
    if max == 0 {
        return String::new();
    }
    let mut out = String::new();
    let mut w = 0;
    for c in s.chars() {
        let cw = c.width().unwrap_or(0);
        if w + cw + 1 > max {
            break;
        }
        out.push(c);
        w += cw;
    }
    out.push('…');
    out
}

/// The end of `s` that fits in `max` cells.
fn tail(s: &str, max: usize) -> String {
    let mut shown = s;
    while shown.width() > max {
        let mut it = shown.chars();
        it.next();
        shown = it.as_str();
    }
    shown.to_string()
}

fn fill(snap: &mut ScreenSnapshot, row: usize, col: usize, width: usize, bg: Rgb) {
    let cols = snap.cols as usize;
    let base = row * cols;
    for c in &mut snap.cells[base + col.min(cols)..base + (col + width).min(cols)] {
        c.ch = ' ';
        c.bg = bg;
        c.flags = CellFlags::default();
    }
}

/// Text on a colored background. Returns the column after it.
fn put(
    snap: &mut ScreenSnapshot,
    row: usize,
    col: usize,
    text: &str,
    fg: Rgb,
    flags: CellFlags,
    bg: Rgb,
) -> usize {
    let cols = snap.cols as usize;
    if col >= cols {
        return col;
    }
    let end = overlay::put_text_with(snap, row as u16, col as u16, text, fg, flags, |_, _| {});
    let base = row * cols;
    for c in &mut snap.cells[base + col..base + end.min(cols)] {
        c.bg = bg;
    }
    end
}

/// The blocks whose prompt row gets a badge: finished, recognised, and
/// with room at the end of the row.
pub fn draw_badges(
    snap: &mut ScreenSnapshot,
    blocks: &[CommandBlock],
    has_table: impl Fn(BlockId) -> bool,
) {
    let cols = snap.cols as usize;
    let w = BADGE.width();
    if cols < w + 20 {
        return;
    }
    for b in blocks {
        if !matches!(b.state, BlockState::Finished { .. }) || !has_table(b.id) {
            continue;
        }
        let row = snap.row_of_line(b.prompt_line);
        if row < 0 || row >= snap.rows as i32 {
            continue;
        }
        let row = row as u16;
        let start = cols - w;
        if snap.row(row)[start - 1..].iter().any(|c| c.ch != ' ') {
            continue;
        }
        let dim = overlay::mix(snap.default_fg, snap.default_bg);
        let chip = overlay::mix(snap.default_bg, BAR_BG);
        put(
            snap,
            row as usize,
            start,
            BADGE,
            dim,
            CellFlags::default(),
            chip,
        );
    }
}

/// The block whose badge is at `(col, row)`.
pub fn badge_at(
    snap: &ScreenSnapshot,
    blocks: &[CommandBlock],
    col: u16,
    row: u16,
    has_table: impl Fn(BlockId) -> bool,
) -> Option<BlockId> {
    let cols = snap.cols as usize;
    if (col as usize) < cols.saturating_sub(BADGE.width()) {
        return None;
    }
    let line = snap.line_at_row(row)?;
    let b = blocks.iter().find(|b| b.prompt_line == line)?;
    // Only when the badge was actually drawn there.
    let drawn = snap.row_text(row).contains("⊞ 表格");
    (drawn && has_table(b.id)).then_some(b.id)
}

/// The block the table shortcut opens: the newest finished, recognised one.
pub fn last_with_table(
    blocks: &[CommandBlock],
    has_table: impl Fn(BlockId) -> bool,
) -> Option<BlockId> {
    blocks
        .iter()
        .rev()
        .filter(|b| matches!(b.state, BlockState::Finished { .. }))
        .map(|b| b.id)
        .find(|&id| has_table(id))
}

#[cfg(test)]
mod tests {
    use super::*;
    use shellscape_core::{RowSource, ScreenCell};
    use shellscape_table::ActionId;

    fn block(cmd: &str) -> CommandBlock {
        CommandBlock {
            id: BlockId(7),
            state: BlockState::Finished { exit_code: Some(0) },
            prompt_line: 0,
            output_line: Some(1),
            end_line: Some(5),
            command: Some(cmd.into()),
            folded: false,
            cwd: None,
        }
    }

    fn snap(cols: u16, rows: u16) -> ScreenSnapshot {
        let blank = ScreenCell {
            ch: ' ',
            fg: Rgb::new(200, 200, 200),
            bg: Rgb::new(0, 0, 0),
            flags: CellFlags::default(),
        };
        ScreenSnapshot {
            sources: (0..rows as i64).map(RowSource::Line).collect(),
            cols,
            rows,
            cells: vec![blank; cols as usize * rows as usize],
            ..Default::default()
        }
    }

    const PS: &str = "  PID TTY           TIME CMD\n  501 ttys000    0:00.10 -zsh\n  777 ttys001    1:02.00 vim 笔记.md\n   42 ttys002    0:00.01 top\n";

    fn ui() -> TableUi {
        let b = block("ps");
        let t = detect(&b, PS, &Default::default()).unwrap();
        TableUi::new(&b, t)
    }

    #[test]
    fn draws_header_rows_and_actions() {
        let mut t = ui();
        let mut s = snap(80, 10);
        t.draw(&mut s, None);
        let text = s.text();
        assert!(s.row_text(0).contains("⊞ ps"), "{text}");
        assert!(s.row_text(0).contains("3 行"));
        assert!(s.row_text(0).ends_with("原文 Esc"));
        assert!(s.row_text(1).contains("PID") && s.row_text(1).contains("CMD"));
        assert!(s.row_text(3).contains("vim 笔记.md"));
        assert!(s.row_text(9).contains("结束") && s.row_text(9).contains("强制结束"));
        assert!(!s.cursor.visible);
    }

    #[test]
    fn composing_shows_in_the_filter() {
        let mut p = Preedit::default();
        p.set("bi ji".into(), None);
        let mut t = ui();
        let mut s = snap(80, 10);
        let (col, row) = t.draw(&mut s, Some(&p)).unwrap();
        let top = s.row_text(0);
        assert!(top.contains("筛选 bi ji▏"), "{top}");
        assert!(!top.contains("输入文字"), "no hint under it: {top}");
        assert_eq!(row, 0);
        assert_eq!(s.row(0)[col as usize].ch, '▏', "candidates at the caret");
        assert!(s.row(0)[col as usize - 1].flags.underline);
        // After what is already typed, and with the bar's background.
        t.key(TableKey::Text("vim".into()));
        let mut s = snap(80, 10);
        let (col, _) = t.draw(&mut s, Some(&p)).unwrap();
        assert!(s.row_text(0).contains("筛选 vimbi ji▏"));
        assert_eq!(s.row(0)[col as usize - 1].bg, BAR_BG);
    }

    #[test]
    fn click_header_sorts_and_keeps_selection() {
        let mut t = ui();
        let mut s = snap(80, 10);
        t.draw(&mut s, None);
        t.key(TableKey::Down); // select pid 777
        assert_eq!(t.selected_row(), Some(1));
        // Click "PID": numbers sort biggest first.
        assert_eq!(t.click(3, 1, 80, 10), Outcome::Redraw);
        assert_eq!(t.sort(), Some((0, SortDir::Desc)));
        assert_eq!(t.visible_rows(), [1, 0, 2]);
        assert_eq!(t.selected_row(), Some(1), "selection follows the row");
        t.draw(&mut s, None);
        assert!(s.row_text(1).contains("PID ▼"));
        assert!(s.row_text(2).contains("777"));
    }

    #[test]
    fn typing_filters() {
        let mut t = ui();
        t.key(TableKey::Text("v".into()));
        t.key(TableKey::Text("im".into()));
        assert_eq!(t.filter(), "vim");
        assert_eq!(t.visible_rows(), [1]);
        let mut s = snap(80, 10);
        t.draw(&mut s, None);
        assert!(s.row_text(0).contains("1/3 行"));
        assert!(s.row_text(0).contains("筛选 vim▏"));
        t.key(TableKey::DeleteWord);
        assert_eq!(t.visible_rows().len(), 3);
        t.key(TableKey::Text("nothing".into()));
        t.draw(&mut s, None);
        assert!(s.text().contains("没有匹配的行"));
    }

    #[test]
    fn destructive_needs_confirmation() {
        let mut t = ui();
        assert_eq!(t.key(TableKey::Enter), Outcome::Redraw);
        assert!(t.armed().is_some());
        let mut s = snap(80, 10);
        t.draw(&mut s, None);
        assert!(
            s.row_text(9).contains("再按一次确认：kill 501"),
            "{}",
            s.row_text(9)
        );
        match t.key(TableKey::Enter) {
            Outcome::Act(a) => assert_eq!(a.kind, ActionKind::Run("kill 501".into())),
            o => panic!("{o:?}"),
        }
        // Esc disarms before it closes.
        t.key(TableKey::Enter);
        assert_eq!(t.key(TableKey::Escape), Outcome::Redraw);
        assert_eq!(t.key(TableKey::Escape), Outcome::Close);
    }

    #[test]
    fn never_offers_to_kill_itself() {
        let me = std::process::id();
        let out = format!("PID CMD\n{me} shellscape\n1 init\n");
        let b = block("ps");
        let mut t = TableUi::new(&b, detect(&b, &out, &Default::default()).unwrap());
        assert!(t.actions().iter().all(|a| a.id != ActionId::Kill));
        assert_eq!(t.key(TableKey::Enter), Outcome::Act(t.actions()[0].clone()));
        t.key(TableKey::Down);
        assert_eq!(t.actions()[0].id, ActionId::Kill);
    }

    #[test]
    fn click_action_buttons() {
        let mut t = ui();
        let mut s = snap(80, 10);
        t.draw(&mut s, None);
        let row = s.row_text(9);
        // The third button is "复制" (copy pid).
        let col = row.find("复制").map(|b| row[..b].width()).unwrap() as u16;
        match t.click(col + 1, 9, 80, 10) {
            Outcome::Act(a) => assert_eq!(a.kind, ActionKind::Copy("501".into())),
            o => panic!("{o:?}"),
        }
        assert_eq!(t.click(79, 0, 80, 10), Outcome::Close);
    }

    #[test]
    fn scrolling_keeps_selection_visible() {
        let mut out = String::from("PID CMD\n");
        for i in 0..100 {
            out.push_str(&format!("{i} cmd{i}\n"));
        }
        let b = block("ps");
        let mut t = TableUi::new(&b, detect(&b, &out, &Default::default()).unwrap());
        let mut s = snap(40, 10); // 7 body rows
        t.draw(&mut s, None);
        t.key(TableKey::End);
        t.draw(&mut s, None);
        assert!(s.row_text(8).contains("cmd99"), "{}", s.text());
        t.key(TableKey::PageUp);
        assert_eq!(t.selected_row(), Some(92));
        t.scroll_by(1000);
        t.draw(&mut s, None);
        assert!(s.row_text(2).contains("cmd0"));
    }

    #[test]
    fn widths_fit() {
        assert_eq!(fit_widths(&[10, 10], 30, 2), [10, 10]);
        assert_eq!(fit_widths(&[40, 10], 30, 2), [18, 10]);
        let w = fit_widths(&[5, 5, 5, 5, 5, 5, 5, 5], 20, 2);
        assert!(w.iter().filter(|&&x| x > 0).count() >= 3);
        assert!(w.iter().sum::<usize>() + 2 * (w.iter().filter(|&&x| x > 0).count() - 1) <= 20);
        assert_eq!(truncate("abcdef", 4), "abc…");
        assert_eq!(truncate("中文字", 4), "中…");
        assert_eq!(tail("abcdef", 3), "def");
    }

    #[test]
    fn badges() {
        let b = block("ps");
        let mut s = snap(60, 6);
        overlay::put_text(
            &mut s,
            0,
            0,
            "$ ps",
            Rgb::new(1, 1, 1),
            CellFlags::default(),
        );
        draw_badges(&mut s, std::slice::from_ref(&b), |_| true);
        assert!(s.row_text(0).ends_with("⊞ 表格"));
        assert_eq!(
            badge_at(&s, std::slice::from_ref(&b), 58, 0, |_| true),
            Some(b.id)
        );
        assert_eq!(
            badge_at(&s, std::slice::from_ref(&b), 10, 0, |_| true),
            None
        );
        // No room (right prompt there): no badge.
        let mut s = snap(60, 6);
        overlay::put_text(
            &mut s,
            0,
            55,
            "12:00",
            Rgb::new(1, 1, 1),
            CellFlags::default(),
        );
        draw_badges(&mut s, std::slice::from_ref(&b), |_| true);
        assert!(!s.row_text(0).contains("表格"));
        assert_eq!(
            last_with_table(std::slice::from_ref(&b), |_| true),
            Some(b.id)
        );
        assert_eq!(last_with_table(std::slice::from_ref(&b), |_| false), None);
    }
}
