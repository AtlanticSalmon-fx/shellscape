use std::collections::HashMap;
use std::io::Read;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Instant;

use alacritty_terminal::Term;
use alacritty_terminal::event::{Event, EventListener};
use alacritty_terminal::grid::{Dimensions, Scroll};
use alacritty_terminal::index::{Column, Line, Point, Side};
use alacritty_terminal::selection::{Selection, SelectionType};
use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::term::{Config, SEMANTIC_ESCAPE_CHARS, TermMode};
use alacritty_terminal::vte::ansi::{self, Color, CursorShape, NamedColor};

use shellscape_core::{
    BlockId, BlockState, CellFlags, CellSide, CommandBlock, CoreEvent, Cursor, EventSink,
    GridPoint, Image, ImagePlacement, MouseMode, PromptInput, RowSource, ScreenCell,
    ScreenSnapshot, SearchError, SearchMatch, SearchQuery, SelectionKind, Session, SessionId,
    Theme, Transport, TransportError, TransportKind, WindowSize,
};

use crate::images::{Advance, Graphics, Op, Place};
use crate::osc133::{Mark, Scanner};
use crate::outbox::Outbox;
use crate::palette;

#[derive(Debug, Clone)]
pub struct SessionConfig {
    pub scrollback: usize,
    pub size: WindowSize,
    pub theme: Theme,
}

impl Default for SessionConfig {
    fn default() -> Self {
        Self {
            scrollback: 10_000,
            size: WindowSize::cells(80, 24),
            theme: Theme::default(),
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

/// Bridges alacritty's events into core events.
///
/// Titles, bells and clipboard writes are kept until [`Listener::flush`]:
/// only the last of each counts, and output full of them must not bury the
/// UI in events.
#[derive(Clone)]
struct Listener {
    writer: Outbox,
    title: Arc<Mutex<String>>,
    pending: Arc<Mutex<Pending>>,
}

#[derive(Default)]
struct Pending {
    title: bool,
    bell: bool,
    clipboard: Option<String>,
}

impl Listener {
    /// Tell the UI what happened since the last call.
    fn flush(&self, id: SessionId, sink: &dyn EventSink) {
        let p = std::mem::take(&mut *self.pending.lock().unwrap());
        if p.title {
            let title = self.title.lock().unwrap().clone();
            sink.send(CoreEvent::TitleChanged(id, title));
        }
        if p.bell {
            sink.send(CoreEvent::Bell(id));
        }
        if let Some(text) = p.clipboard {
            sink.send(CoreEvent::ClipboardStore(id, text));
        }
    }
}

impl EventListener for Listener {
    fn send_event(&self, event: Event) {
        match event {
            Event::Title(t) => {
                *self.title.lock().unwrap() = t;
                self.pending.lock().unwrap().title = true;
            }
            Event::ResetTitle => {
                *self.title.lock().unwrap() = String::new();
                self.pending.lock().unwrap().title = true;
            }
            Event::Bell => self.pending.lock().unwrap().bell = true,
            Event::ClipboardStore(_, s) => self.pending.lock().unwrap().clipboard = Some(s),
            // Replies the terminal must send back to the program (DSR, DA, …).
            Event::PtyWrite(s) => self.writer.reply(s.as_bytes()),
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
    /// Lines that have left the top of the scrollback (trimmed or erased).
    /// Absolute line = `evicted` + index from the top of the scrollback, so
    /// block line numbers stay valid when history is dropped.
    evicted: i64,
    /// Scrollback the user asked for; the emulator holds up to
    /// `scrollback + SLACK` between trims so we can count what we drop.
    scrollback: usize,
    /// Saw `CSI 3 J`; a following `CSI 2 J` is part of the same `clear`.
    clearing: bool,
    cwd: Option<String>,
    theme: Theme,
    /// Block positions taken when the alternate screen was entered. While
    /// it is up the main screen can't be read but still reflows on resize,
    /// so the blocks are re-placed from these once it comes back.
    alt_anchors: Option<Anchors>,
    /// See `Transport::redraws_on_resize`.
    redraws_on_resize: bool,
    /// The window was resized while the alternate screen was up.
    alt_resized: bool,
    /// Where typing starts at the current prompt (absolute line, column),
    /// from OSC 133 B.
    input_start: Option<(i64, usize)>,
    /// Inline images, oldest first.
    images: Vec<Placed>,
    /// Pixel size of one cell (for sizing images given in pixels).
    cell: (u32, u32),
    /// Rows that images may still take up in this read, see
    /// [`MAX_IMAGE_ROWS`].
    image_rows: u32,
}

/// An image placed on the grid.
#[derive(Debug, Clone)]
struct Placed {
    image: Arc<Image>,
    /// Absolute line of its top row.
    line: i64,
    col: u16,
    cols: u16,
    rows: u16,
    /// Placed on the alternate screen (gone when it is left).
    alt: bool,
    kitty_id: u32,
    keep_aspect: bool,
}

/// Where a block mark sits in terms that survive reflow: the logical
/// (unwrapped) line counted from the top of the scrollback, and the
/// column offset into it.
#[derive(Debug, Clone, Copy)]
struct Anchor {
    logical: usize,
    offset: usize,
}

#[derive(Debug)]
struct Anchors {
    /// Per block id: prompt, output and end lines.
    marks: Vec<(BlockId, [Option<Anchor>; 3])>,
    /// Per main-screen image (same order as `State::images`): its top.
    images: Vec<Option<Anchor>>,
    /// Where the cursor was. It stays on its text through a reflow, so it
    /// tells how many lines dropped off the top (blank ones may also have
    /// dropped off the bottom).
    cursor: Option<Anchor>,
}

/// Punctuation that ends a word on double click, besides the ASCII set.
const CJK_PUNCTUATION: &str = "\u{3000}，。、；：？！…—·“”‘’（）【】《》〈〉「」『』〔〕～￥";

/// Combining characters shown per cell, at most.
const MAX_MARKS: usize = 16;

/// Most images kept per session, and their pixel data in bytes.
const MAX_PLACEMENTS: usize = 256;
const MAX_IMAGE_BYTES: usize = 384 * 1024 * 1024;

/// Rows all images in one read may take up together. A few bytes can ask for
/// thousands of them, each scrolling the screen while the UI waits.
const MAX_IMAGE_ROWS: u32 = 16 * 1024;

/// Most command blocks kept; the oldest go first, some at a time.
const MAX_BLOCKS: usize = 4096;
const DROP_BLOCKS: usize = 512;

/// Most block events passed on per read. A shell sends a handful; only the
/// last ones matter when a file full of marks is printed.
const MAX_BLOCK_EVENTS: usize = 32;

/// Headroom above the configured scrollback. Every parser step is at most
/// one read (64 KiB), which can't push more lines than this.
const SLACK: usize = 64 * 1024;

/// Most line feeds and bytes (which wrap into lines) fed between trims.
const STEP_LINES: usize = 500;
const STEP_BYTES: usize = 16 * 1024;

/// How much of `bytes` to feed to the parser before trimming again.
fn step_len(bytes: &[u8]) -> usize {
    let max = bytes.len().min(STEP_BYTES);
    bytes[..max]
        .iter()
        .enumerate()
        .filter(|&(_, &b)| b == b'\n')
        .nth(STEP_LINES - 1)
        .map_or(max, |(i, _)| i + 1)
}

impl State {
    /// Absolute line of the live screen's top row.
    fn live_top(&self) -> i64 {
        self.evicted + self.term.grid().history_size() as i64
    }

    fn cursor_abs_line(&self) -> i64 {
        self.term.grid().cursor.point.line.0 as i64 + self.live_top()
    }

    /// The summary row for the fold `start..end`.
    fn fold_row(&self, start: i64, end: i64) -> RowSource {
        let cols = self.term.columns();
        let grid = self.term.grid();
        let top = self.evicted;
        let wraps = |abs: i64| {
            abs >= top
                && abs <= self.max_line()
                && grid[self.line_of(abs)][Column(cols - 1)]
                    .flags
                    .contains(Flags::WRAPLINE)
        };
        // A row starts a logical line unless the row above wrapped into it.
        let lines = (start..end)
            .filter(|&l| l == start || !wraps(l - 1))
            .count();
        RowSource::Fold {
            start,
            end,
            lines: lines as u32,
        }
    }

    /// Absolute line -> emulator grid line.
    fn line_of(&self, abs: i64) -> Line {
        Line((abs - self.live_top()) as i32)
    }

    /// Feed bytes to the parser, then drop history beyond the configured
    /// scrollback ourselves so `evicted` stays exact.
    ///
    /// In small steps: the emulator reallocates its whole scrollback when
    /// it has to give back more than 1000 lines at once, which made output
    /// of short lines (`yes`) 20 to 50 times slower than other output.
    fn advance(&mut self, bytes: &[u8]) {
        let mut rest = bytes;
        while !rest.is_empty() {
            let (step, tail) = rest.split_at(step_len(rest));
            self.advance_step(step);
            rest = tail;
        }
    }

    fn advance_step(&mut self, bytes: &[u8]) {
        self.parser.advance(&mut self.term, bytes);
        if !self.term.mode().contains(TermMode::ALT_SCREEN)
            && let Some(anchors) = self.alt_anchors.take()
            && std::mem::take(&mut self.alt_resized)
        {
            self.place(&anchors);
        }
        if !self.term.mode().contains(TermMode::ALT_SCREEN) && self.images.iter().any(|i| i.alt) {
            self.images.retain(|i| !i.alt);
        }
        self.trim();
    }

    /// When an open synchronized update has to end.
    fn sync_deadline(&self) -> Option<Instant> {
        self.parser.sync_timeout().sync_timeout()
    }

    /// Drop history beyond the configured scrollback, counting it.
    fn trim(&mut self) {
        let history = self.term.grid().history_size();
        if history > self.scrollback {
            let grid = self.term.grid_mut();
            grid.update_history(self.scrollback);
            grid.update_history(self.scrollback + SLACK);
            self.evicted += (history - self.scrollback) as i64;
        }
        // The emulator lets the view offset outgrow a shrunken history (some
        // clear, scroll-region and resize combinations): pull it back, or
        // drawing would read lines that don't exist.
        if self.term.grid().display_offset() > self.term.grid().history_size() {
            self.term.grid_mut().scroll_display(Scroll::Delta(0));
        }
        self.prune_images();
    }

    /// Keep image memory bounded: at most [`MAX_PLACEMENTS`] placements
    /// and [`MAX_IMAGE_BYTES`] of pixels (an image shown twice counts
    /// once); the oldest go first.
    fn limit_images(&mut self) {
        loop {
            let mut seen = std::collections::HashSet::new();
            let bytes: usize = self
                .images
                .iter()
                .filter(|i| seen.insert(i.image.id))
                .map(|i| i.image.rgba.len())
                .sum();
            if self.images.len() <= MAX_PLACEMENTS && bytes <= MAX_IMAGE_BYTES
                || self.images.len() <= 1
            {
                break;
            }
            self.images.remove(0);
        }
    }

    /// Forget images whose lines have all left the scrollback.
    fn prune_images(&mut self) {
        let top = self.evicted;
        self.images
            .retain(|i| i.alt || i.line + i.rows as i64 > top);
    }

    /// Put a decoded image at the cursor and move the cursor past it.
    fn place_image(&mut self, p: Place) {
        let (cols, rows) = (self.term.columns() as u32, self.term.screen_lines() as u32);
        let (w, h) = shellscape_graphics::cells_for(
            (p.image.width, p.image.height),
            p.size,
            p.keep_aspect,
            self.cell,
            (cols, rows),
        );
        let point = self.term.grid().cursor.point;
        let col = point.column.0 as u16;
        let alt = self.term.mode().contains(TermMode::ALT_SCREEN);
        // Make room: new lines scroll the screen like text would, and the
        // image (anchored to its absolute line) scrolls with them.
        let h = h.min(4096);
        let Some(left) = self.image_rows.checked_sub(h) else {
            log::debug!("too many image rows at once, image dropped");
            return;
        };
        self.image_rows = left;
        let mut moves = "\n".repeat(h.saturating_sub(1) as usize);
        match p.advance {
            Advance::NextLine => moves.push_str("\r\n"),
            Advance::Right => moves.push_str(&format!("\x1b[{w}C")),
            Advance::Stay => moves.clear(),
        }
        self.parser.advance(&mut self.term, moves.as_bytes());
        let down = match p.advance {
            Advance::NextLine => h as i64,
            Advance::Right => h as i64 - 1,
            Advance::Stay => 0,
        };
        // Absolute lines don't move when the main screen scrolls, but the
        // alternate screen has no history: there the image's top moves up
        // with the content. Measuring back from the cursor covers both.
        let line = self.cursor_abs_line() - down;
        self.images.push(Placed {
            image: p.image,
            line,
            col,
            cols: w as u16,
            rows: h as u16,
            alt,
            kitty_id: p.kitty_id,
            keep_aspect: p.keep_aspect,
        });
        self.limit_images();
        self.trim();
    }

    fn apply_graphic(&mut self, op: Op) {
        match op {
            Op::Place(p) => self.place_image(p),
            Op::Delete(target) => {
                let alt = self.term.mode().contains(TermMode::ALT_SCREEN);
                self.images
                    .retain(|i| i.alt != alt || target.is_some_and(|t| t != i.kitty_id));
            }
        }
    }

    /// Images that show in the current view, with their viewport rows.
    fn image_placements(&self, sources: &[RowSource]) -> Vec<ImagePlacement> {
        let alt = self.term.mode().contains(TermMode::ALT_SCREEN);
        self.images
            .iter()
            .filter(|i| i.alt == alt)
            .filter_map(|i| {
                let end = i.line + i.rows as i64;
                let (r, src) = sources
                    .iter()
                    .enumerate()
                    .find(|(_, s)| (i.line..end).any(|l| s.covers(l)))?;
                // Folded away: don't draw it over the summary row.
                let RowSource::Line(l) = *src else {
                    return None;
                };
                Some(ImagePlacement {
                    image: i.image.clone(),
                    row: r as i32 - (l - i.line) as i32,
                    col: i.col,
                    cols: i.cols,
                    rows: i.rows,
                    keep_aspect: i.keep_aspect,
                })
            })
            .collect()
    }

    /// First absolute line of each logical (unwrapped) line of the main
    /// screen and its scrollback, top to bottom. Only meaningful while the
    /// main screen is the active one.
    fn logical_starts(&self) -> Vec<i64> {
        let grid = self.term.grid();
        let cols = self.term.columns();
        let top = -(grid.history_size() as i32);
        let bottom = self.term.screen_lines() as i32;
        let mut starts = Vec::new();
        let mut continues = false;
        for (i, l) in (top..bottom).enumerate() {
            if !continues {
                starts.push(self.evicted + i as i64);
            }
            continues = grid[Line(l)][Column(cols - 1)]
                .flags
                .contains(Flags::WRAPLINE);
        }
        starts
    }

    /// Where absolute line `abs` sits among the logical lines `starts`.
    fn anchor(&self, starts: &[i64], abs: i64) -> Option<Anchor> {
        if abs < self.evicted {
            return None;
        }
        let logical = starts.partition_point(|&s| s <= abs).checked_sub(1)?;
        Some(Anchor {
            logical,
            offset: (abs - starts[logical]) as usize * self.term.columns(),
        })
    }

    /// Record every block mark as an [`Anchor`], before a reflow.
    fn anchors(&self) -> Anchors {
        let starts = self.logical_starts();
        let anchor = |abs: Option<i64>| self.anchor(&starts, abs?);
        Anchors {
            marks: self
                .blocks
                .iter()
                .map(|b| {
                    (
                        b.id,
                        [
                            anchor(Some(b.prompt_line)),
                            anchor(b.output_line),
                            anchor(b.end_line),
                        ],
                    )
                })
                .collect(),
            images: self
                .images
                .iter()
                .map(|i| (!i.alt).then(|| anchor(Some(i.line))).flatten())
                .collect(),
            cursor: anchor(Some(self.cursor_abs_line())),
        }
    }

    /// Put the block marks back after a reflow. Lines the reflow pushed
    /// off the top are gone; marks in them go to the first line.
    fn place(&mut self, anchors: &Anchors) {
        let starts = self.logical_starts();
        if starts.is_empty() {
            return;
        }
        let cols = self.term.columns().max(1);
        let max = self.max_line();
        let cursor = self.anchor(&starts, self.cursor_abs_line());
        let dropped = match (anchors.cursor, cursor) {
            (Some(before), Some(now)) => before.logical.saturating_sub(now.logical),
            _ => 0,
        };
        let line = |a: Anchor| {
            let Some(j) = a.logical.checked_sub(dropped) else {
                return self.evicted;
            };
            let Some(&start) = starts.get(j) else {
                return max;
            };
            let end = starts.get(j + 1).map_or(max, |&n| n - 1);
            (start + (a.offset / cols) as i64).min(end)
        };
        let by_id: HashMap<_, _> = anchors.marks.iter().map(|(id, m)| (*id, *m)).collect();
        for b in &mut self.blocks {
            let Some([prompt, output, end]) = by_id.get(&b.id) else {
                continue;
            };
            if let Some(a) = prompt {
                b.prompt_line = line(*a);
            }
            if let (Some(a), Some(_)) = (output, b.output_line) {
                b.output_line = Some(line(*a));
            }
            if let (Some(a), Some(_)) = (end, b.end_line) {
                b.end_line = Some(line(*a));
            }
        }
        if anchors.images.len() == self.images.len() {
            let lines: Vec<Option<i64>> = anchors.images.iter().map(|a| a.map(line)).collect();
            for (img, l) in self.images.iter_mut().zip(lines) {
                if let Some(l) = l {
                    img.line = l;
                }
            }
        }
    }

    /// Resize the emulator, keeping block marks on their lines through
    /// the reflow.
    fn resize(&mut self, cols: usize, rows: usize) {
        if self.term.mode().contains(TermMode::ALT_SCREEN) {
            self.alt_resized |= cols != self.term.columns();
            self.term.resize(Dims { cols, rows });
            return;
        }
        let reflows = cols != self.term.columns();
        let mut input = None;
        if reflows && let Some((line, col)) = self.input_start.take() {
            // The input start moves with the rewrap. A Unix shell redraws
            // its prompt and marks it again; ConPTY's redraw has no marks.
            if self.redraws_on_resize {
                input = self.above_cursor(line).map(|a| (a, col));
            }
        }
        let anchors = reflows.then(|| self.anchors());
        let top = self
            .redraws_on_resize
            .then(|| self.above_cursor(self.live_top()))
            .flatten();
        self.term.resize(Dims { cols, rows });
        if let Some(top) = top {
            self.keep_top(top);
        }
        if let Some(a) = anchors {
            self.place(&a);
        }
        if let Some((from_cursor, col)) = input {
            let offset = from_cursor.offset + col;
            self.input_start = self
                .find_above_cursor(Anchor {
                    offset,
                    ..from_cursor
                })
                .map(|l| (l, offset % self.term.columns()));
        }
        self.trim();
    }

    /// Absolute line `abs`, given by how many logical lines it is above the
    /// cursor's: the cursor stays on its text through a reflow.
    fn above_cursor(&self, abs: i64) -> Option<Anchor> {
        let starts = self.logical_starts();
        let at = self.anchor(&starts, abs)?;
        let cursor = self.anchor(&starts, self.cursor_abs_line())?;
        Some(Anchor {
            logical: cursor.logical.checked_sub(at.logical)?,
            offset: at.offset,
        })
    }

    /// The absolute line an [`State::above_cursor`] anchor is on now;
    /// `None` if it dropped off the top of the scrollback.
    fn find_above_cursor(&self, a: Anchor) -> Option<i64> {
        let starts = self.logical_starts();
        let cursor = self.cursor_abs_line();
        let l = self
            .anchor(&starts, cursor)?
            .logical
            .checked_sub(a.logical)?;
        let end = starts.get(l + 1).map_or(cursor, |&n| n - 1);
        Some((starts[l] + (a.offset / self.term.columns()) as i64).min(end))
    }

    /// After a resize, lay the screen out like ConPTY does: the line that
    /// was at the top stays there, and only scrolls away as far as needed
    /// to keep the cursor on screen. (The emulator itself fills the screen
    /// from the scrollback when there is room, and scrolls although there
    /// are blank lines left at the bottom.)
    ///
    /// `old_top` comes from [`State::above_cursor`], before the resize.
    fn keep_top(&mut self, old_top: Anchor) {
        let (cols, rows) = (self.term.columns(), self.term.screen_lines());
        let cursor = self.cursor_abs_line();
        let old_top = self.find_above_cursor(old_top).unwrap_or(self.evicted);
        let top = old_top.max(cursor - (rows as i64 - 1)).min(cursor);
        let live = self.live_top();
        if top < live {
            // Grow into the scrollback, then drop the blank lines below.
            let extra = (live - top) as usize;
            self.term.resize(Dims {
                cols,
                rows: rows + extra,
            });
            self.term.resize(Dims { cols, rows });
        } else if top > live {
            let n = (top - live) as usize;
            let grid = self.term.grid_mut();
            grid.scroll_up(&(Line(0)..Line(rows as i32)), n);
            grid.cursor.point.line -= n;
            let saved = &mut grid.saved_cursor.point.line;
            *saved = (*saved - n).max(Line(0));
        }
    }

    fn prompt_input(&self) -> Option<PromptInput> {
        if self.term.mode().contains(TermMode::ALT_SCREEN)
            || !self
                .blocks
                .last()
                .is_some_and(|b| b.state == BlockState::Prompt)
        {
            return None;
        }
        let (line, col) = self.input_start?;
        let cursor = self.term.grid().cursor.point;
        let cursor_line = cursor.line.0 as i64 + self.live_top();
        if cursor_line < line || cursor_line - line > 32 || line < self.evicted {
            return None;
        }
        let cols = self.term.columns();
        let grid = self.term.grid();
        let mut chars: Vec<char> = Vec::new();
        let mut cursor_at = None;
        let mut l = line;
        let mut c = col.min(cols);
        loop {
            let row = &grid[self.line_of(l)];
            for x in c..cols {
                if l == cursor_line && x == cursor.column.0 {
                    cursor_at = Some(chars.len());
                }
                let cell = &row[Column(x)];
                if !cell
                    .flags
                    .intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER)
                {
                    chars.push(cell.c);
                    chars.extend(cell.zerowidth().unwrap_or_default());
                }
            }
            let wraps = row[Column(cols - 1)].flags.contains(Flags::WRAPLINE);
            if l >= self.max_line() || (l >= cursor_line && !wraps) {
                break;
            }
            l += 1;
            c = 0;
        }
        let at = cursor_at.unwrap_or(chars.len());
        let text: String = chars.iter().collect::<String>().trim_end().to_owned();
        let at_end = chars[at.min(chars.len())..].iter().all(|c| *c == ' ');
        Some(PromptInput { text, at_end })
    }

    /// Last absolute line of the live screen.
    fn max_line(&self) -> i64 {
        self.live_top() + self.term.screen_lines() as i64 - 1
    }

    /// Clamp the absolute lines `start..end` to those that still exist (the
    /// top may have left the scrollback, a clear may have cut the bottom).
    /// `None` when nothing is left.
    fn existing(&self, start: i64, end: i64) -> Option<(i64, i64)> {
        let (start, end) = (start.max(self.evicted), end.min(self.max_line() + 1));
        (start < end).then_some((start, end))
    }

    /// Run `read` (which turns lines up to `end` into text) without the
    /// emulator's lookup of a wide character that didn't fit on `end`: it
    /// looks one line up instead of down, so it adds a wrong character, or
    /// reads past the top of the scrollback.
    fn text_up_to<R>(&mut self, end: Line, read: impl FnOnce(&Term<Listener>) -> R) -> R {
        let last = Point::new(end, Column(self.term.columns() - 1));
        let flags = self.term.grid()[last].flags;
        let spacer = Flags::LEADING_WIDE_CHAR_SPACER;
        self.term.grid_mut()[last].flags.remove(spacer);
        let text = read(&self.term);
        self.term.grid_mut()[last].flags.insert(flags & spacer);
        text
    }

    /// Folded output ranges (`start..end`, absolute), sorted. Folds only
    /// apply to the primary screen, where the blocks live.
    fn hidden(&self) -> Vec<(i64, i64)> {
        if self.term.mode().contains(TermMode::ALT_SCREEN) {
            return Vec::new();
        }
        let mut v: Vec<_> = self
            .blocks
            .iter()
            .filter(|b| b.folded)
            .filter_map(CommandBlock::output_range)
            .filter(|&(s, e)| e > s && e > self.evicted)
            .map(|(s, e)| (s.max(self.evicted), e))
            .collect();
        v.sort_unstable();
        v
    }

    /// Absolute line at the bottom of the view. A fold is one view row,
    /// represented by its last line.
    fn view_bottom(&self, hidden: &[(i64, i64)]) -> i64 {
        let offset = self.term.grid().display_offset() as i64;
        unit_end(hidden, self.max_line() - offset)
    }

    /// Scroll so the view ends at absolute line `bottom`.
    fn set_view_bottom(&mut self, bottom: i64) {
        let rows = self.term.screen_lines() as i64;
        let max = self.max_line();
        let bottom = bottom.clamp((self.evicted + rows - 1).min(max), max);
        let history = self.term.grid().history_size() as i64;
        let target = (max - bottom).clamp(0, history);
        let current = self.term.grid().display_offset() as i64;
        self.term
            .scroll_display(Scroll::Delta((target - current) as i32));
    }

    /// What each viewport row shows: walk up from the bottom of the view,
    /// collapsing folds, then fill any remaining rows downwards.
    fn view_sources(&self) -> Vec<RowSource> {
        let rows = self.term.screen_lines();
        let hidden = self.hidden();
        let bottom = self.view_bottom(&hidden);
        let max = self.max_line();
        let mut out = Vec::with_capacity(rows);
        let mut cur = bottom;
        while out.len() < rows && cur >= self.evicted {
            match fold_at(&hidden, cur) {
                Some((start, end)) => {
                    out.push(self.fold_row(start, end));
                    cur = start - 1;
                }
                None => {
                    out.push(RowSource::Line(cur));
                    cur -= 1;
                }
            }
        }
        out.reverse();
        let mut cur = bottom + 1;
        while out.len() < rows && cur <= max {
            match fold_at(&hidden, cur) {
                Some((start, end)) => {
                    out.push(self.fold_row(start, end));
                    cur = end;
                }
                None => {
                    out.push(RowSource::Line(cur));
                    cur += 1;
                }
            }
        }
        out.resize(rows, RowSource::Empty);
        out
    }

    /// Viewport cell -> emulator grid point, through the current view.
    fn view_point(&self, at: GridPoint) -> Point {
        let sources = self.view_sources();
        let row = (at.row as usize).min(sources.len().saturating_sub(1));
        let abs = match sources.get(row) {
            Some(RowSource::Line(l)) => *l,
            Some(RowSource::Fold { end, .. }) => (end - 1).min(self.max_line()),
            _ => self.max_line(),
        };
        let col = (at.col as usize).min(self.term.columns().saturating_sub(1));
        Point::new(self.line_of(abs), Column(col))
    }

    fn apply_mark(&mut self, mark: Mark) -> Option<CoreEvent> {
        let line = self.cursor_abs_line();
        let clearing = std::mem::take(&mut self.clearing);
        match mark {
            Mark::PromptStart => {
                self.input_start = None;
                let id = BlockId(self.next_block);
                self.next_block += 1;
                let b = CommandBlock {
                    id,
                    state: BlockState::Prompt,
                    prompt_line: line,
                    output_line: None,
                    end_line: None,
                    command: None,
                    folded: false,
                    cwd: None,
                };
                if self.blocks.len() >= MAX_BLOCKS {
                    self.blocks.drain(..DROP_BLOCKS);
                }
                self.blocks.push(b.clone());
                Some(CoreEvent::BlockStarted(SessionId(0), b))
            }
            Mark::CommandStart => {
                if self
                    .blocks
                    .last()
                    .is_some_and(|b| b.state == BlockState::Prompt)
                {
                    let col = self.term.grid().cursor.point.column.0;
                    self.input_start = Some((line, col));
                }
                None
            }
            Mark::OutputStart(command) => {
                // Shells that mark the start before the newline after the
                // command (PowerShell's Enter handler) leave the cursor on
                // the command line: output starts on the next one.
                let line = if self.term.grid().cursor.point.column.0 > 0 {
                    line + 1
                } else {
                    line
                };
                let b = self.blocks.last_mut()?;
                b.state = BlockState::Running;
                b.output_line = Some(line);
                b.command = command;
                b.cwd = self.cwd.clone();
                Some(CoreEvent::BlockUpdated(SessionId(0), b.clone()))
            }
            Mark::ClearHistory => {
                // Everything in the scrollback is about to go.
                self.evicted += self.term.grid().history_size() as i64;
                self.clearing = true;
                None
            }
            Mark::Cwd(path) => {
                self.cwd = Some(path);
                None
            }
            Mark::EnterAlt => {
                if !self.term.mode().contains(TermMode::ALT_SCREEN) {
                    self.alt_anchors = Some(self.anchors());
                    self.alt_resized = false;
                    self.images.retain(|i| !i.alt);
                }
                None
            }
            Mark::ClearScreen => {
                // macOS `clear` sends 3J *then* 2J, and erasing the screen
                // pushes it into the scrollback. Drop that too, so nothing
                // from before the clear is left to scroll back to.
                if clearing {
                    self.evicted += self.term.grid().history_size() as i64;
                    self.term.grid_mut().clear_history();
                }
                // Ctrl+L at a prompt: the shell redraws the prompt at the
                // top without marking input again; it is as tall as before.
                if let Some((l, c)) = self.input_start
                    && let Some(b) = self.blocks.last()
                    && b.state == BlockState::Prompt
                {
                    self.input_start = Some((line + (l - b.prompt_line).max(0), c));
                }
                None
            }
            // Decoded and applied by the reader loop.
            Mark::Graphic(_) | Mark::Skip(_) => None,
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
    writer: Outbox,
    transport: Arc<Mutex<Box<dyn Transport>>>,
    title: Arc<Mutex<String>>,
    alive: Arc<AtomicBool>,
}

/// The emulator needs two columns: a wide character panics in one.
fn usable(size: WindowSize) -> WindowSize {
    WindowSize {
        cols: size.cols.max(alacritty_terminal::term::MIN_COLUMNS as u16),
        rows: size.rows.max(1),
        ..size
    }
}

impl TermSession {
    pub fn spawn(
        id: SessionId,
        mut transport: Box<dyn Transport>,
        mut config: SessionConfig,
        sink: Arc<dyn EventSink>,
    ) -> Result<Self, TransportError> {
        config.size = usable(config.size);
        let reader = transport.take_reader()?;
        let writer = Outbox::new(format!("session-{}-writer", id.0), transport.take_writer()?)
            .map_err(TransportError::Io)?;
        // The transport was usually opened at this size already; a backend
        // that can't resize (Wine's ConPTY) should still get a working pane.
        if let Err(e) = transport.resize(config.size) {
            log::warn!("initial resize failed: {e}");
        }

        let title = Arc::new(Mutex::new(String::new()));
        let listener = Listener {
            writer: writer.clone(),
            title: title.clone(),
            pending: Arc::default(),
        };
        let term_config = Config {
            scrolling_history: config.scrollback + SLACK,
            semantic_escape_chars: format!("{SEMANTIC_ESCAPE_CHARS}{CJK_PUNCTUATION}"),
            ..Config::default()
        };
        let dims = Dims {
            cols: config.size.cols as usize,
            rows: config.size.rows as usize,
        };
        let term = Term::new(term_config, &dims, listener.clone());

        let state = Arc::new(Mutex::new(State {
            term,
            parser: ansi::Processor::new(),
            blocks: Vec::new(),
            next_block: 0,
            evicted: 0,
            scrollback: config.scrollback,
            clearing: false,
            cwd: None,
            theme: config.theme,
            alt_anchors: None,
            alt_resized: false,
            redraws_on_resize: transport.redraws_on_resize(),
            input_start: None,
            images: Vec::new(),
            cell: cell_px(config.size),
            image_rows: MAX_IMAGE_ROWS,
        }));
        let alive = Arc::new(AtomicBool::new(true));
        let (sync_tx, sync_rx) = channel();
        // Kitty may name image files; only trust that from local programs.
        let graphics = Graphics::new(transport.kind() == TransportKind::LocalPty);
        let transport = Arc::new(Mutex::new(transport));

        {
            let state = state.clone();
            let alive = alive.clone();
            let transport = transport.clone();
            thread::Builder::new()
                .name(format!("session-{}-reader", id.0))
                .spawn({
                    let sink = sink.clone();
                    let listener = listener.clone();
                    move || {
                        reader_loop(
                            id,
                            reader,
                            state,
                            sink,
                            alive,
                            transport,
                            (listener, graphics, sync_tx),
                        )
                    }
                })
                .map_err(TransportError::Io)?;
        }
        {
            let state = state.clone();
            thread::Builder::new()
                .name(format!("session-{}-sync", id.0))
                .spawn(move || sync_watchdog(id, state, sink, sync_rx, listener))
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
    (listener, mut graphics, sync_started): (Listener, Graphics, Sender<Instant>),
) {
    let mut scanner = Scanner::default();
    let mut deadline = None;
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let n = match reader.read(&mut buf) {
            Ok(0) | Err(_) => break,
            Ok(n) => n,
        };
        let bytes = &buf[..n];
        let mut marks = scanner.scan(bytes);
        // Decode images before taking the lock, so drawing isn't held up.
        let mut ops: Vec<Option<Op>> = Vec::new();
        if marks.iter().any(|(_, m)| matches!(m, Mark::Graphic(_))) {
            let bg = state.lock().unwrap().theme.background;
            for (_, m) in &mut marks {
                if let Mark::Graphic(g) = m {
                    let g = std::mem::replace(g, crate::osc133::Graphic::Kitty(Vec::new()));
                    let (op, reply) = graphics.process(g, [bg.r, bg.g, bg.b]);
                    if let Some(r) = reply {
                        listener.writer.reply(&r);
                    }
                    ops.push(op);
                }
            }
        }
        let mut ops = ops.into_iter();
        let mut events = Vec::new();
        {
            let mut guard = state.lock().unwrap();
            let st = &mut *guard;
            st.image_rows = MAX_IMAGE_ROWS;
            let mut pos = 0;
            for (end, mark) in marks {
                let skip = match mark {
                    Mark::Skip(n) => n,
                    _ => 0,
                };
                st.advance(&bytes[pos..end - skip]);
                pos = end;
                if matches!(mark, Mark::Graphic(_)) {
                    if let Some(op) = ops.next().flatten() {
                        st.apply_graphic(op);
                    }
                    continue;
                }
                if let Some(ev) = st.apply_mark(mark) {
                    events.push(with_id(ev, id));
                }
            }
            st.advance(&bytes[pos..]);
            let before = std::mem::replace(&mut deadline, st.sync_deadline());
            if let Some(d) = deadline.filter(|_| before != deadline) {
                let _ = sync_started.send(d);
            }
        }
        listener.flush(id, &*sink);
        let extra = events.len().saturating_sub(MAX_BLOCK_EVENTS);
        for ev in events.into_iter().skip(extra) {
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
/// has to run on its own thread. It sleeps until the reader reports the
/// deadline of an update that has begun (an idle tab must not use any CPU),
/// and ends with the reader.
fn sync_watchdog(
    id: SessionId,
    state: Arc<Mutex<State>>,
    sink: Arc<dyn EventSink>,
    started: Receiver<Instant>,
    listener: Listener,
) {
    while let Ok(mut deadline) = started.recv() {
        // The update may end and others begin meanwhile: look again at the
        // deadline of the one that is open by then.
        loop {
            thread::sleep(deadline.saturating_duration_since(Instant::now()));
            let mut guard = state.lock().unwrap();
            let st = &mut *guard;
            match st.sync_deadline() {
                None => break,
                Some(next) if next > Instant::now() => deadline = next,
                Some(_) => {
                    st.parser.stop_sync(&mut st.term);
                    drop(guard);
                    listener.flush(id, &*sink);
                    sink.send(CoreEvent::Wakeup(id));
                    break;
                }
            }
        }
    }
}

/// Cell size in pixels, guessing when the frontend didn't say.
fn cell_px(size: WindowSize) -> (u32, u32) {
    if size.cell_width > 0 && size.cell_height > 0 {
        (size.cell_width as u32, size.cell_height as u32)
    } else {
        (8, 16)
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
        Ok(self.writer.send(bytes)?)
    }

    fn resize(&self, size: WindowSize) -> Result<(), TransportError> {
        if size.cols == 0 || size.rows == 0 {
            return Ok(());
        }
        let size = usable(size);
        {
            let mut st = self.state.lock().unwrap();
            st.cell = cell_px(size);
            st.resize(size.cols as usize, size.rows as usize);
        }
        self.transport.lock().unwrap().resize(size)
    }

    fn snapshot(&self) -> ScreenSnapshot {
        let st = self.state.lock().unwrap();
        let term = &st.term;
        let cols = term.columns();
        let rows = term.screen_lines();
        let live_top = st.live_top();
        // Not `renderable_content()`: it underflows when half of a wide
        // character ends up in the first column with the cursor on it.
        let colors = term.colors();
        let selection = term.selection.as_ref().and_then(|s| s.to_range(term));
        let mut cursor_point = term.grid().cursor.point;
        if cursor_point.column > 0
            && term.grid()[cursor_point]
                .flags
                .contains(Flags::WIDE_CHAR_SPACER)
        {
            cursor_point.column -= 1;
        }
        let cursor_shown = term.mode().contains(TermMode::SHOW_CURSOR)
            && term.cursor_style().shape != CursorShape::Hidden;
        let sources = st.view_sources();

        let blank = ScreenCell {
            ch: ' ',
            fg: st.theme.foreground,
            bg: st.theme.background,
            flags: CellFlags::default(),
        };
        let mut cells = vec![blank; cols * rows];
        let mut links: Vec<String> = Vec::new();
        let mut marks: Vec<String> = Vec::new();
        let mut link_ids: HashMap<String, usize> = HashMap::new();

        for (r, src) in sources.iter().enumerate() {
            let abs = match *src {
                RowSource::Line(abs) => abs,
                RowSource::Fold { start, .. } => {
                    // Highlight the summary row when a selection spans it.
                    let point = Point::new(st.line_of(start), Column(0));
                    if selection.is_some_and(|s| s.contains(point)) {
                        for c in &mut cells[r * cols..(r + 1) * cols] {
                            c.flags.selected = true;
                        }
                    }
                    continue;
                }
                RowSource::Empty => continue,
            };
            let line = st.line_of(abs);
            let grid_row = &term.grid()[line];
            for col in 0..cols {
                let cell = &grid_row[Column(col)];
                let f = cell.flags;
                let mut fg_color = cell.fg;
                if f.contains(Flags::BOLD)
                    && let Color::Named(n) = fg_color
                    && (n as usize) < 8
                {
                    fg_color = Color::Indexed(n as u8 + 8);
                }
                let mut fg = palette::resolve(fg_color, colors, &st.theme);
                let mut bg = palette::resolve(cell.bg, colors, &st.theme);
                if f.contains(Flags::DIM) {
                    fg = palette::resolve(
                        Color::Named(NamedColor::DimForeground),
                        colors,
                        &st.theme,
                    );
                }
                if f.contains(Flags::INVERSE) {
                    std::mem::swap(&mut fg, &mut bg);
                }
                if f.contains(Flags::HIDDEN) {
                    fg = bg;
                }
                let point = Point::new(line, Column(col));
                let link = cell.hyperlink().map_or(0, |h| {
                    let uri = h.uri();
                    let i = link_ids.get(uri).copied().unwrap_or_else(|| {
                        links.push(uri.to_owned());
                        link_ids.insert(uri.to_owned(), links.len() - 1);
                        links.len() - 1
                    });
                    (i + 1).min(u16::MAX as usize) as u16
                });
                let marks = match cell.zerowidth() {
                    Some(z) if !z.is_empty() && marks.len() < u16::MAX as usize => {
                        marks.push(z.iter().take(MAX_MARKS).collect());
                        marks.len() as u16
                    }
                    _ => 0,
                };
                cells[r * cols + col] = ScreenCell {
                    ch: cell.c,
                    fg,
                    bg,
                    flags: CellFlags {
                        bold: f.contains(Flags::BOLD),
                        italic: f.contains(Flags::ITALIC),
                        underline: f.intersects(Flags::ALL_UNDERLINES),
                        strikeout: f.contains(Flags::STRIKEOUT),
                        wide_spacer: f.contains(Flags::WIDE_CHAR_SPACER),
                        leading_spacer: f.contains(Flags::LEADING_WIDE_CHAR_SPACER),
                        selected: selection.is_some_and(|s| s.contains(point)),
                        wraps: f.contains(Flags::WRAPLINE),
                        link,
                        marks,
                    },
                };
                // Copying takes a wide character whole when either half
                // is selected: show it that way.
                if col > 0 && f.contains(Flags::WIDE_CHAR_SPACER) {
                    let i = r * cols + col;
                    let selected = cells[i - 1].flags.selected || cells[i].flags.selected;
                    cells[i - 1].flags.selected = selected;
                    cells[i].flags.selected = selected;
                }
            }
        }

        let cursor_line = cursor_point.line.0 as i64 + live_top;
        let cursor_row = sources
            .iter()
            .position(|s| *s == RowSource::Line(cursor_line));
        let cursor = Cursor {
            col: cursor_point.column.0 as u16,
            row: cursor_row.unwrap_or(0) as u16,
            visible: cursor_shown && cursor_row.is_some(),
        };

        let images = st.image_placements(&sources);
        ScreenSnapshot {
            sources,
            live_top,
            alt_screen: term.mode().contains(TermMode::ALT_SCREEN),
            cursor_line,
            cols: cols as u16,
            rows: rows as u16,
            cells,
            cursor,
            default_bg: palette::resolve(Color::Named(NamedColor::Background), colors, &st.theme),
            default_fg: palette::resolve(Color::Named(NamedColor::Foreground), colors, &st.theme),
            links,
            marks,
            images,
        }
    }

    fn blocks(&self) -> Vec<CommandBlock> {
        self.state.lock().unwrap().blocks.clone()
    }

    fn scroll(&self, lines: i32) {
        let mut st = self.state.lock().unwrap();
        let hidden = st.hidden();
        if hidden.is_empty() {
            st.term.scroll_display(Scroll::Delta(lines));
            return;
        }
        let max = st.max_line();
        let mut bottom = st.view_bottom(&hidden);
        let steps = (lines.unsigned_abs() as i64).min(max + 1);
        for _ in 0..steps {
            bottom = if lines > 0 {
                unit_end(&hidden, unit_start(&hidden, bottom) - 1)
            } else {
                unit_end(&hidden, bottom + 1)
            };
            if bottom < st.evicted || bottom > max {
                break;
            }
        }
        st.set_view_bottom(bottom);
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
        let point = st.view_point(at);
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
        let point = st.view_point(at);
        if let Some(sel) = st.term.selection.as_mut() {
            sel.update(point, side_of(side));
        }
    }

    fn clear_selection(&self) {
        self.state.lock().unwrap().term.selection = None;
    }

    fn selection_text(&self) -> Option<String> {
        let mut st = self.state.lock().unwrap();
        let selection = st.term.selection.as_ref()?;
        if selection.is_empty() {
            return None;
        }
        let end = selection.to_range(&st.term)?.end.line;
        st.text_up_to(end, Term::selection_to_string)
            .filter(|s| !s.is_empty())
    }

    fn block_output(&self, id: BlockId) -> Option<String> {
        let mut st = self.state.lock().unwrap();
        // The blocks' lines are on the main screen.
        if st.term.mode().contains(TermMode::ALT_SCREEN) {
            return None;
        }
        let b = st.blocks.iter().find(|b| b.id == id)?;
        let Some((start, end)) = st.existing(b.output_line?, b.end_line?) else {
            return Some(String::new());
        };
        let last_col = Column(st.term.columns().saturating_sub(1));
        let (first, last) = (st.line_of(start), st.line_of(end - 1));
        let text = st.text_up_to(last, |term| {
            term.bounds_to_string(Point::new(first, Column(0)), Point::new(last, last_col))
        });
        Some(text.trim_end_matches('\n').to_string())
    }

    fn oldest_line(&self) -> i64 {
        self.state.lock().unwrap().evicted
    }

    fn select_block_output(&self, id: BlockId) {
        let mut st = self.state.lock().unwrap();
        if st.term.mode().contains(TermMode::ALT_SCREEN) {
            return;
        }
        let Some(b) = st.blocks.iter().find(|b| b.id == id).cloned() else {
            return;
        };
        let Some(start) = b.output_line else { return };
        let end = b.end_line.unwrap_or_else(|| st.cursor_abs_line() + 1);
        let Some((start, end)) = st.existing(start, end) else {
            return;
        };
        let mut sel = Selection::new(
            SelectionType::Lines,
            Point::new(st.line_of(start), Column(0)),
            Side::Left,
        );
        sel.update(Point::new(st.line_of(end - 1), Column(0)), Side::Right);
        st.term.selection = Some(sel);
    }

    fn scroll_to_line(&self, abs: i64) {
        let mut st = self.state.lock().unwrap();
        // Put `abs` at the top: the bottom is rows-1 view rows further down.
        let hidden = st.hidden();
        let rows = st.term.screen_lines();
        let max = st.max_line();
        let mut bottom = unit_end(&hidden, abs.max(st.evicted));
        for _ in 1..rows {
            if bottom >= max {
                break;
            }
            bottom = unit_end(&hidden, bottom + 1);
        }
        st.set_view_bottom(bottom);
    }

    fn set_folded(&self, id: BlockId, folded: bool) -> bool {
        let mut st = self.state.lock().unwrap();
        let Some(b) = st.blocks.iter_mut().find(|b| b.id == id) else {
            return false;
        };
        if b.folded == folded || (folded && !b.foldable()) {
            return false;
        }
        b.folded = folded;
        true
    }

    fn set_all_folded(&self, folded: bool) {
        let mut st = self.state.lock().unwrap();
        for b in &mut st.blocks {
            b.folded = folded && b.foldable();
        }
    }

    fn search(&self, query: &SearchQuery, limit: usize) -> Result<Vec<SearchMatch>, SearchError> {
        let st = self.state.lock().unwrap();
        crate::search::search(&st.term, st.live_top(), query, limit)
    }

    fn clear_scrollback(&self) {
        use alacritty_terminal::vte::ansi::Handler;
        let mut st = self.state.lock().unwrap();
        if !st.term.mode().contains(TermMode::ALT_SCREEN) {
            // Scroll the cursor line to the top: what was above it joins
            // the scrollback, which then goes. Absolute lines stay valid.
            let row = st.term.grid().cursor.point.line.0.max(0) as usize;
            if row > 0 {
                st.term.scroll_up(row);
                st.term.move_up(row);
            }
        }
        st.evicted += st.term.grid().history_size() as i64;
        st.term.grid_mut().clear_history();
        st.term.selection = None;
        st.term.scroll_display(Scroll::Bottom);
    }

    fn set_theme(&self, theme: Theme) {
        self.state.lock().unwrap().theme = theme;
    }

    fn is_alive(&self) -> bool {
        self.alive.load(Ordering::SeqCst)
    }

    fn prompt_input(&self) -> Option<PromptInput> {
        self.state.lock().unwrap().prompt_input()
    }

    fn cwd(&self) -> Option<String> {
        self.state.lock().unwrap().cwd.clone()
    }

    fn close(&self) {
        self.transport.lock().unwrap().kill();
    }
}

/// The fold containing absolute line `l`.
fn fold_at(hidden: &[(i64, i64)], l: i64) -> Option<(i64, i64)> {
    hidden.iter().copied().find(|&(s, e)| s <= l && l < e)
}

/// First line of the view row containing `l`.
fn unit_start(hidden: &[(i64, i64)], l: i64) -> i64 {
    fold_at(hidden, l).map_or(l, |(s, _)| s)
}

/// Last line of the view row containing `l`.
fn unit_end(hidden: &[(i64, i64)], l: i64) -> i64 {
    fold_at(hidden, l).map_or(l, |(_, e)| e - 1)
}

fn side_of(side: CellSide) -> Side {
    match side {
        CellSide::Left => Side::Left,
        CellSide::Right => Side::Right,
    }
}
