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
    /// Inside the current text selection.
    pub selected: bool,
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

#[derive(Debug, Clone, Default)]
pub struct ScreenSnapshot {
    /// Absolute (scrollback-inclusive) line shown in viewport row 0; maps
    /// [`crate::CommandBlock`] lines onto the screen.
    pub top_line: i64,
    pub cols: u16,
    pub rows: u16,
    /// Row-major, `rows * cols` cells.
    pub cells: Vec<ScreenCell>,
    pub cursor: Cursor,
    pub default_bg: Rgb,
    pub default_fg: Rgb,
}

impl ScreenSnapshot {
    pub fn row(&self, row: u16) -> &[ScreenCell] {
        let start = row as usize * self.cols as usize;
        &self.cells[start..start + self.cols as usize]
    }

    /// Plain text of one row with trailing blanks trimmed.
    pub fn row_text(&self, row: u16) -> String {
        let s: String = self
            .row(row)
            .iter()
            .filter(|c| !c.flags.wide_spacer)
            .map(|c| c.ch)
            .collect();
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
