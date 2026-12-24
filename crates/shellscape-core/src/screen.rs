//! A renderer-neutral snapshot of what is on screen.
//!
//! Frontends render this; they never see the emulator's internal grid type,
//! so the emulator can be swapped without touching any UI code.

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Rgb {
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

impl Rgb {
    pub const fn new(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct CellFlags {
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub strikeout: bool,
    /// Second half of a double-width glyph; draw nothing.
    pub wide_spacer: bool,
    /// Blank last cell of a row whose next character was too wide to fit
    /// there; not part of the text.
    pub leading_spacer: bool,
    /// Inside the current text selection.
    pub selected: bool,
    /// Last cell of a row whose text continues on the next row (soft wrap).
    pub wraps: bool,
    /// OSC 8 hyperlink: index + 1 into [`ScreenSnapshot::links`], 0 = none.
    pub link: u16,
    /// Combining characters on top of the cell's character: index + 1
    /// into [`ScreenSnapshot::marks`], 0 = none.
    pub marks: u16,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScreenCell {
    pub ch: char,
    /// Colors are already resolved (palette, inverse, dim applied).
    pub fg: Rgb,
    pub bg: Rgb,
    pub flags: CellFlags,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Cursor {
    pub col: u16,
    pub row: u16,
    pub visible: bool,
}

/// Where a viewport row comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RowSource {
    /// An absolute (scrollback-inclusive) line.
    Line(i64),
    /// Placeholder for the folded absolute lines `start..end`. Its cells are
    /// blank; the frontend draws the summary. `lines` counts logical lines:
    /// a long line wrapped over several rows counts once.
    Fold { start: i64, end: i64, lines: u32 },
    /// Nothing (the view is taller than what is left to show).
    Empty,
}

impl RowSource {
    /// Whether this row shows (or stands in for) absolute line `abs`.
    pub fn covers(&self, abs: i64) -> bool {
        match *self {
            RowSource::Line(l) => l == abs,
            RowSource::Fold { start, end, .. } => start <= abs && abs < end,
            RowSource::Empty => false,
        }
    }

    /// First absolute line of the row, if any.
    pub fn first_line(&self) -> Option<i64> {
        match *self {
            RowSource::Line(l) => Some(l),
            RowSource::Fold { start, .. } => Some(start),
            RowSource::Empty => None,
        }
    }
}

/// A decoded inline image (kitty graphics, iTerm2 inline image, sixel).
pub struct Image {
    /// Unique per decoded image, so frontends can cache its texture.
    pub id: u64,
    pub width: u32,
    pub height: u32,
    /// `width * height` RGBA pixels, not premultiplied.
    pub rgba: Vec<u8>,
}

impl std::fmt::Debug for Image {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Image#{}({}x{})", self.id, self.width, self.height)
    }
}

/// An image on screen, stretched over a rectangle of cells.
#[derive(Debug, Clone)]
pub struct ImagePlacement {
    pub image: std::sync::Arc<Image>,
    /// Viewport row of the image's top edge; negative when it starts
    /// above the view (only its lower part shows).
    pub row: i32,
    pub col: u16,
    pub cols: u16,
    pub rows: u16,
    /// Draw at the image's shape inside the cells (top-left aligned)
    /// instead of stretching it over them.
    pub keep_aspect: bool,
}

#[derive(Debug, Clone, Default)]
pub struct ScreenSnapshot {
    /// Source of each viewport row (`rows` entries, top to bottom). Folded
    /// command output makes this non-contiguous.
    pub sources: Vec<RowSource>,
    /// Absolute line of the emulator's live screen row 0 (where mouse
    /// reports are counted from).
    pub live_top: i64,
    /// A full-screen program (vim, less) owns the screen; command blocks
    /// don't apply to it.
    pub alt_screen: bool,
    /// Absolute line the cursor is on (even when it is off the view).
    pub cursor_line: i64,
    pub cols: u16,
    pub rows: u16,
    /// Row-major, `rows * cols` cells.
    pub cells: Vec<ScreenCell>,
    pub cursor: Cursor,
    pub default_bg: Rgb,
    pub default_fg: Rgb,
    /// URIs of the OSC 8 hyperlinks on screen (see [`CellFlags::link`]).
    pub links: Vec<String>,
    /// Combining characters (accents, vowel signs, emoji selectors) of
    /// cells on screen (see [`CellFlags::marks`]).
    pub marks: Vec<String>,
    /// Inline images that touch the view, oldest first (draw in order).
    pub images: Vec<ImagePlacement>,
}

impl ScreenSnapshot {
    /// Absolute line at the top of the view.
    pub fn top_line(&self) -> i64 {
        self.sources
            .iter()
            .find_map(RowSource::first_line)
            .unwrap_or(self.live_top)
    }

    /// Viewport row that shows absolute line `abs`. Lines above the view map
    /// to -1 and lines below it to `rows`, so ranges can be clipped.
    pub fn row_of_line(&self, abs: i64) -> i32 {
        if let Some(r) = self.sources.iter().position(|s| s.covers(abs)) {
            return r as i32;
        }
        if abs < self.top_line() {
            -1
        } else {
            self.rows as i32
        }
    }

    /// Absolute line under viewport row `row` (folds count as their last
    /// line, so a selection across one keeps the hidden text).
    pub fn line_at_row(&self, row: u16) -> Option<i64> {
        match self.sources.get(row as usize)? {
            RowSource::Line(l) => Some(*l),
            RowSource::Fold { end, .. } => Some(end - 1),
            RowSource::Empty => None,
        }
    }

    pub fn row(&self, row: u16) -> &[ScreenCell] {
        let start = row as usize * self.cols as usize;
        &self.cells[start..start + self.cols as usize]
    }

    /// The combining characters of a cell of this snapshot.
    pub fn marks_of(&self, cell: &ScreenCell) -> &str {
        match cell.flags.marks {
            0 => "",
            i => self.marks.get(i as usize - 1).map_or("", String::as_str),
        }
    }

    /// Keep `text` as combining characters; the value for
    /// [`CellFlags::marks`].
    pub fn add_marks(&mut self, text: String) -> u16 {
        if self.marks.len() >= u16::MAX as usize {
            return 0;
        }
        self.marks.push(text);
        self.marks.len() as u16
    }

    /// Blank the other half of a wide character that `row`'s columns
    /// `start..end` cut in two, before drawing over them.
    pub fn split_wide(&mut self, row: u16, start: usize, end: usize) {
        let cols = self.cols as usize;
        let Some(cells) = self
            .cells
            .get_mut(row as usize * cols..(row as usize + 1) * cols)
        else {
            return;
        };
        if start > 0 && start < cols && cells[start].flags.wide_spacer {
            cells[start - 1].ch = ' ';
            cells[start - 1].flags.marks = 0;
        }
        if end < cols && cells[end].flags.wide_spacer {
            cells[end].flags.wide_spacer = false;
        }
    }

    /// Plain text of one row with trailing blanks trimmed.
    pub fn row_text(&self, row: u16) -> String {
        let mut s = String::new();
        for c in self.row(row) {
            if c.flags.wide_spacer || c.flags.leading_spacer {
                continue;
            }
            s.push(c.ch);
            s.push_str(self.marks_of(c));
        }
        s.trim_end().to_string()
    }

    /// Plain text of the whole screen (for tests, search, copy).
    pub fn text(&self) -> String {
        (0..self.rows)
            .map(|r| self.row_text(r))
            .collect::<Vec<_>>()
            .join("\n")
    }
}
