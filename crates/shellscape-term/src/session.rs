use std::io::{Read, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use alacritty_terminal::Term;
use alacritty_terminal::event::{Event, EventListener};
use alacritty_terminal::grid::{Dimensions, Scroll};
use alacritty_terminal::index::{Column, Line, Point, Side};
use alacritty_terminal::selection::{Selection, SelectionType};
use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::term::{Config, TermMode};
use alacritty_terminal::vte::ansi::{self, Color, CursorShape, NamedColor};

use shellscape_core::{
    BlockId, BlockState, CellFlags, CellSide, CommandBlock, CoreEvent, Cursor, EventSink,
    GridPoint, MouseMode, ScreenCell, ScreenSnapshot, SelectionKind, Session, SessionId, Transport,
    TransportError, WindowSize,
};

use crate::osc133::{Mark, Scanner};
use crate::palette;

#[derive(Debug, Clone)]
pub struct SessionConfig {
    pub scrollback: usize,
    pub size: WindowSize,
}

impl Default for SessionConfig {
    fn default() -> Self {
        Self {
            scrollback: 10_000,
            size: WindowSize::cells(80, 24),
        }
    }
}

struct Dims {
    cols: usize,
    rows: usize,
}

impl Dimensions for Dims {
    fn total_lines(&self) -> usize {
        self.rows
    }
    fn screen_lines(&self) -> usize {
        self.rows
    }
    fn columns(&self) -> usize {
        self.cols
    }
}

type SharedWriter = Arc<Mutex<Box<dyn Write + Send>>>;

/// Bridges alacritty's events into core events.
#[derive(Clone)]
struct Listener {
    id: SessionId,
    sink: Arc<dyn EventSink>,
    writer: SharedWriter,
    title: Arc<Mutex<String>>,
}

impl EventListener for Listener {
    fn send_event(&self, event: Event) {
        match event {
            Event::Title(t) => {
                *self.title.lock().unwrap() = t.clone();
                self.sink.send(CoreEvent::TitleChanged(self.id, t));
            }
            Event::ResetTitle => {
                *self.title.lock().unwrap() = String::new();
                self.sink
                    .send(CoreEvent::TitleChanged(self.id, String::new()));
            }
            Event::Bell => self.sink.send(CoreEvent::Bell(self.id)),
            Event::ClipboardStore(_, s) => self.sink.send(CoreEvent::ClipboardStore(self.id, s)),
            // Replies the terminal must send back to the program (DSR, DA, …).
            Event::PtyWrite(s) => {
                let mut w = self.writer.lock().unwrap();
                let _ = w.write_all(s.as_bytes());
                let _ = w.flush();
            }
            Event::Wakeup => self.sink.send(CoreEvent::Wakeup(self.id)),
            // TODO: ClipboardLoad, ColorRequest, TextAreaSizeRequest.
            _ => {}
        }
    }
}

struct State {
    term: Term<Listener>,
    /// Lives next to the term so the sync-update watchdog can flush it.
    parser: ansi::Processor,
    blocks: Vec<CommandBlock>,
    next_block: u64,
}

impl State {
    fn cursor_abs_line(&self) -> i64 {
        let grid = self.term.grid();
        grid.cursor.point.line.0 as i64 + grid.history_size() as i64
    }

    fn apply_mark(&mut self, mark: Mark) -> Option<CoreEvent> {
        let line = self.cursor_abs_line();
        match mark {
            Mark::PromptStart => {
                let id = BlockId(self.next_block);
                self.next_block += 1;
                let b = CommandBlock {
                    id,
                    state: BlockState::Prompt,
                    prompt_line: line,
                    output_line: None,
                    end_line: None,
                    command: None,
                };
                self.blocks.push(b.clone());
                Some(CoreEvent::BlockStarted(SessionId(0), b))
            }
            Mark::CommandStart => None,
            Mark::OutputStart(command) => {
                let b = self.blocks.last_mut()?;
                b.state = BlockState::Running;
                b.output_line = Some(line);
                b.command = command;
                Some(CoreEvent::BlockUpdated(SessionId(0), b.clone()))
            }
            Mark::CommandEnd(code) => {
                let b = self.blocks.last_mut()?;
                match b.state {
                    BlockState::Finished { .. } => return None,
                    // Enter on an empty prompt: nothing ran, drop the block.
                    BlockState::Prompt => {
                        self.blocks.pop();
                        return None;
                    }
                    BlockState::Running => {}
                }
                b.state = BlockState::Finished { exit_code: code };
                b.end_line = Some(line);
                Some(CoreEvent::BlockFinished(SessionId(0), b.id, code))
            }
        }
    }
}

/// A terminal session: emulator state + transport + reader thread.
pub struct TermSession {
    id: SessionId,
    state: Arc<Mutex<State>>,
    writer: SharedWriter,
    transport: Arc<Mutex<Box<dyn Transport>>>,
    title: Arc<Mutex<String>>,
    alive: Arc<AtomicBool>,
}

impl TermSession {
    pub fn spawn(
        id: SessionId,
        mut transport: Box<dyn Transport>,
        config: SessionConfig,
        sink: Arc<dyn EventSink>,
    ) -> Result<Self, TransportError> {
        let reader = transport.take_reader()?;
        let writer: SharedWriter = Arc::new(Mutex::new(transport.take_writer()?));
        transport.resize(config.size)?;

        let title = Arc::new(Mutex::new(String::new()));
        let listener = Listener {
            id,
            sink: sink.clone(),
            writer: writer.clone(),
            title: title.clone(),
        };
        let term_config = Config {
            scrolling_history: config.scrollback,
            ..Config::default()
        };
        let dims = Dims {
            cols: config.size.cols as usize,
            rows: config.size.rows as usize,
        };
        let term = Term::new(term_config, &dims, listener);

        let state = Arc::new(Mutex::new(State {
            term,
            parser: ansi::Processor::new(),
            blocks: Vec::new(),
            next_block: 0,
        }));
        let alive = Arc::new(AtomicBool::new(true));
        let transport = Arc::new(Mutex::new(transport));

        {
            let state = state.clone();
            let alive = alive.clone();
            let transport = transport.clone();
            thread::Builder::new()
                .name(format!("session-{}-reader", id.0))
                .spawn({
                    let sink = sink.clone();
                    move || reader_loop(id, reader, state, sink, alive, transport)
                })
                .map_err(TransportError::Io)?;
        }
        {
            let state = state.clone();
            let alive = alive.clone();
            thread::Builder::new()
                .name(format!("session-{}-sync", id.0))
                .spawn(move || sync_watchdog(id, state, sink, alive))
                .map_err(TransportError::Io)?;
        }

        Ok(Self {
            id,
            state,
            writer,
            transport,
            title,
            alive,
        })
    }
}

fn reader_loop(
    id: SessionId,
    mut reader: Box<dyn Read + Send>,
    state: Arc<Mutex<State>>,
    sink: Arc<dyn EventSink>,
    alive: Arc<AtomicBool>,
    transport: Arc<Mutex<Box<dyn Transport>>>,
) {
    let mut scanner = Scanner::default();
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let n = match reader.read(&mut buf) {
            Ok(0) | Err(_) => break,
            Ok(n) => n,
        };
        let bytes = &buf[..n];
        let marks = scanner.scan(bytes);
        let mut events = Vec::new();
        {
            let mut guard = state.lock().unwrap();
            let st = &mut *guard;
            let mut pos = 0;
            for (end, mark) in marks {
                st.parser.advance(&mut st.term, &bytes[pos..end]);
                pos = end;
                if let Some(ev) = st.apply_mark(mark) {
                    events.push(with_id(ev, id));
                }
            }
            st.parser.advance(&mut st.term, &bytes[pos..]);
        }
        for ev in events {
            sink.send(ev);
        }
        sink.send(CoreEvent::Wakeup(id));
    }
    alive.store(false, Ordering::SeqCst);
    let code = transport.lock().unwrap().try_wait();
    sink.send(CoreEvent::Exited(id, code));
}

/// Synchronized updates (DECSET 2026) buffer output until the program ends
/// the update. If it never does (crash, bug), flush after the parser's
/// timeout so the screen can't freeze. The reader blocks on I/O, so this
/// has to run on its own thread.
fn sync_watchdog(
    id: SessionId,
    state: Arc<Mutex<State>>,
    sink: Arc<dyn EventSink>,
    alive: Arc<AtomicBool>,
) {
    while alive.load(Ordering::SeqCst) {
        thread::sleep(Duration::from_millis(25));
        let mut guard = state.lock().unwrap();
        let st = &mut *guard;
        let expired = st
            .parser
            .sync_timeout()
            .sync_timeout()
            .is_some_and(|deadline| Instant::now() >= deadline);
        if expired {
            st.parser.stop_sync(&mut st.term);
            drop(guard);
            sink.send(CoreEvent::Wakeup(id));
        }
    }
}

fn with_id(ev: CoreEvent, id: SessionId) -> CoreEvent {
    match ev {
        CoreEvent::BlockStarted(_, b) => CoreEvent::BlockStarted(id, b),
        CoreEvent::BlockUpdated(_, b) => CoreEvent::BlockUpdated(id, b),
        CoreEvent::BlockFinished(_, b, c) => CoreEvent::BlockFinished(id, b, c),
        other => other,
    }
}

impl Session for TermSession {
    fn id(&self) -> SessionId {
        self.id
    }

    fn title(&self) -> String {
        self.title.lock().unwrap().clone()
    }

    fn write(&self, bytes: &[u8]) -> Result<(), TransportError> {
        let mut w = self.writer.lock().unwrap();
        w.write_all(bytes)?;
        w.flush()?;
        Ok(())
    }

    fn resize(&self, size: WindowSize) -> Result<(), TransportError> {
        if size.cols == 0 || size.rows == 0 {
            return Ok(());
        }
        self.state.lock().unwrap().term.resize(Dims {
            cols: size.cols as usize,
            rows: size.rows as usize,
        });
        self.transport.lock().unwrap().resize(size)
    }

    fn snapshot(&self) -> ScreenSnapshot {
        let st = self.state.lock().unwrap();
        let term = &st.term;
        let content = term.renderable_content();
        let cols = term.columns();
        let rows = term.screen_lines();
        let offset = content.display_offset as i32;
        let colors = content.colors;
        let selection = content.selection;

        let blank = ScreenCell {
            ch: ' ',
            fg: palette::DEFAULT_FG,
            bg: palette::DEFAULT_BG,
            flags: CellFlags::default(),
        };
        let mut cells = vec![blank; cols * rows];

        for indexed in content.display_iter {
            let row = indexed.point.line.0 + offset;
            if row < 0 || row as usize >= rows {
                continue;
            }
            let col = indexed.point.column.0;
            let cell = indexed.cell;
            let f = cell.flags;

            let mut fg_color = cell.fg;
            if f.contains(Flags::BOLD)
                && let Color::Named(n) = fg_color
                && (n as usize) < 8
            {
                fg_color = Color::Indexed(n as u8 + 8);
            }
            let mut fg = palette::resolve(fg_color, colors);
            let mut bg = palette::resolve(cell.bg, colors);
            if f.contains(Flags::DIM) {
                fg = palette::resolve(Color::Named(NamedColor::DimForeground), colors);
            }
            if f.contains(Flags::INVERSE) {
                std::mem::swap(&mut fg, &mut bg);
            }
            if f.contains(Flags::HIDDEN) {
                fg = bg;
            }
            cells[row as usize * cols + col] = ScreenCell {
                ch: cell.c,
                fg,
                bg,
                flags: CellFlags {
                    bold: f.contains(Flags::BOLD),
                    italic: f.contains(Flags::ITALIC),
                    underline: f.intersects(Flags::ALL_UNDERLINES),
                    strikeout: f.contains(Flags::STRIKEOUT),
                    wide_spacer: f.contains(Flags::WIDE_CHAR_SPACER),
                    selected: selection.is_some_and(|r| r.contains(indexed.point)),
                },
            };
        }

        let cur_row = content.cursor.point.line.0 + offset;
        let cursor = Cursor {
            col: content.cursor.point.column.0 as u16,
            row: cur_row.max(0) as u16,
            visible: content.cursor.shape != CursorShape::Hidden
                && cur_row >= 0
                && (cur_row as usize) < rows,
        };

        ScreenSnapshot {
            top_line: term.grid().history_size() as i64 - offset as i64,
            cols: cols as u16,
            rows: rows as u16,
            cells,
            cursor,
            default_bg: palette::resolve(Color::Named(NamedColor::Background), colors),
            default_fg: palette::resolve(Color::Named(NamedColor::Foreground), colors),
        }
    }

    fn blocks(&self) -> Vec<CommandBlock> {
        self.state.lock().unwrap().blocks.clone()
    }

    fn scroll(&self, lines: i32) {
        self.state
            .lock()
            .unwrap()
            .term
            .scroll_display(Scroll::Delta(lines));
    }

    fn app_cursor_mode(&self) -> bool {
        self.state
            .lock()
            .unwrap()
            .term
            .mode()
            .contains(TermMode::APP_CURSOR)
    }

    fn bracketed_paste_mode(&self) -> bool {
        self.state
            .lock()
            .unwrap()
            .term
            .mode()
            .contains(TermMode::BRACKETED_PASTE)
    }

    fn mouse_mode(&self) -> MouseMode {
        let st = self.state.lock().unwrap();
        let m = *st.term.mode();
        MouseMode {
            click: m.contains(TermMode::MOUSE_REPORT_CLICK),
            drag: m.contains(TermMode::MOUSE_DRAG),
            motion: m.contains(TermMode::MOUSE_MOTION),
            sgr: m.contains(TermMode::SGR_MOUSE),
            utf8: m.contains(TermMode::UTF8_MOUSE),
            alt_screen: m.contains(TermMode::ALT_SCREEN),
            alternate_scroll: m.contains(TermMode::ALTERNATE_SCROLL),
        }
    }

    fn start_selection(&self, at: GridPoint, side: CellSide, kind: SelectionKind) {
        let mut st = self.state.lock().unwrap();
        let point = grid_point(&st.term, at);
        let ty = match kind {
            SelectionKind::Simple => SelectionType::Simple,
            SelectionKind::Word => SelectionType::Semantic,
            SelectionKind::Line => SelectionType::Lines,
            SelectionKind::Block => SelectionType::Block,
        };
        st.term.selection = Some(Selection::new(ty, point, side_of(side)));
    }

    fn update_selection(&self, at: GridPoint, side: CellSide) {
        let mut st = self.state.lock().unwrap();
        let point = grid_point(&st.term, at);
        if let Some(sel) = st.term.selection.as_mut() {
            sel.update(point, side_of(side));
        }
    }

    fn clear_selection(&self) {
        self.state.lock().unwrap().term.selection = None;
    }

    fn selection_text(&self) -> Option<String> {
        let st = self.state.lock().unwrap();
        if st.term.selection.as_ref()?.is_empty() {
            return None;
        }
        st.term.selection_to_string().filter(|s| !s.is_empty())
    }

    fn block_output(&self, id: BlockId) -> Option<String> {
        let st = self.state.lock().unwrap();
        let b = st.blocks.iter().find(|b| b.id == id)?;
        let (start, end) = (b.output_line?, b.end_line?);
        if end <= start {
            return Some(String::new());
        }
        let last_col = Column(st.term.columns().saturating_sub(1));
        let text = st.term.bounds_to_string(
            Point::new(abs_to_line(&st.term, start), Column(0)),
            Point::new(abs_to_line(&st.term, end - 1), last_col),
        );
        Some(text.trim_end_matches('\n').to_string())
    }

    fn select_block_output(&self, id: BlockId) {
        let mut st = self.state.lock().unwrap();
        let Some(b) = st.blocks.iter().find(|b| b.id == id).cloned() else {
            return;
        };
        let Some(start) = b.output_line else { return };
        let end = b.end_line.unwrap_or_else(|| st.cursor_abs_line() + 1);
        if end <= start {
            return;
        }
        let mut sel = Selection::new(
            SelectionType::Lines,
            Point::new(abs_to_line(&st.term, start), Column(0)),
            Side::Left,
        );
        sel.update(
            Point::new(abs_to_line(&st.term, end - 1), Column(0)),
            Side::Right,
        );
        st.term.selection = Some(sel);
    }

    fn scroll_to_line(&self, abs: i64) {
        let mut st = self.state.lock().unwrap();
        // Put `abs` at the top of the viewport (as far as history allows).
        let history = st.term.grid().history_size() as i64;
        let target = (history - abs).clamp(0, history);
        let current = st.term.grid().display_offset() as i64;
        st.term
            .scroll_display(Scroll::Delta((target - current) as i32));
    }

    fn is_alive(&self) -> bool {
        self.alive.load(Ordering::SeqCst)
    }
}

/// Absolute (scrollback-inclusive) line -> emulator grid line.
fn abs_to_line<T>(term: &Term<T>, abs: i64) -> Line {
    Line((abs - term.grid().history_size() as i64) as i32)
}

/// Viewport cell -> emulator grid point (accounts for scrollback offset).
fn grid_point<T>(term: &Term<T>, at: GridPoint) -> Point {
    let offset = term.grid().display_offset() as i32;
    let row = (at.row as usize).min(term.screen_lines().saturating_sub(1)) as i32;
    let col = (at.col as usize).min(term.columns().saturating_sub(1));
    Point::new(Line(row - offset), Column(col))
}

fn side_of(side: CellSide) -> Side {
    match side {
        CellSide::Left => Side::Left,
        CellSide::Right => Side::Right,
    }
}
