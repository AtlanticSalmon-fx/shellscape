//! IME (input method) support: draw the in-progress composition (preedit)
//! at the cursor, on top of a screen snapshot.
//!
//! The preedit never reaches the program; only the committed text does.
//! Drawing it into a copy of the snapshot keeps the renderer unaware of IME.

use shellscape_core::{CellFlags, Rgb, ScreenSnapshot};
use unicode_width::UnicodeWidthChar;

use crate::overlay;

/// The input method's unfinished text. It only mirrors what the input
/// method reports: switching panes or closing a page doesn't end the
/// composition, so the text just moves along with the focus.
#[derive(Debug, Default)]
pub struct Preedit {
    pub text: String,
    /// Byte offset of the input method's caret in `text`, if it has one.
    caret: Option<usize>,
}

impl Preedit {
    pub fn set(&mut self, text: String, caret: Option<usize>) {
        self.caret = caret.filter(|&c| text.is_char_boundary(c));
        self.text = text;
    }

    pub fn clear(&mut self) {
        self.set(String::new(), None);
    }

    pub fn is_empty(&self) -> bool {
        self.text.is_empty()
    }

    /// Byte offset of the caret; the end when the input method didn't say.
    pub fn caret(&self) -> usize {
        self.caret.unwrap_or(self.text.len())
    }

    /// Columns of the text before the caret.
    pub fn caret_width(&self) -> usize {
        cells(&self.text[..self.caret()])
    }

    pub fn width(&self) -> usize {
        cells(&self.text)
    }
}

fn cells(s: &str) -> usize {
    s.chars().map(|c| c.width().unwrap_or(0)).sum()
}

/// Where typed text goes, and so where the composition is drawn, the
/// candidate window sits and the finished text lands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target {
    Palette,
    /// Has no text field: finished text is dropped.
    Settings,
    Market,
    Table,
    Search,
    Terminal,
}

/// What is open on top of the focused pane's terminal.
#[derive(Debug, Clone, Copy, Default)]
pub struct Open {
    pub palette: bool,
    pub settings: bool,
    pub market: bool,
    pub table: bool,
    pub search: bool,
}

impl Open {
    /// The one that has the keyboard (same order as the key handling).
    pub fn target(self) -> Target {
        if self.palette {
            Target::Palette
        } else if self.settings {
            Target::Settings
        } else if self.market {
            Target::Market
        } else if self.table {
            Target::Table
        } else if self.search {
            Target::Search
        } else {
            Target::Terminal
        }
    }
}

/// Draw the composition at the cursor and move the snapshot's cursor to
/// its caret. Near the right edge it starts further left, so all of it
/// shows; one longer than the row shows the part around its end. Nothing
/// is drawn while the cursor's line is scrolled out of the view.
pub fn overlay(snap: &mut ScreenSnapshot, preedit: &Preedit) {
    if preedit.is_empty() || snap.cols == 0 || !cursor_in_view(snap) {
        return;
    }
    let cols = snap.cols as usize;
    let flags = CellFlags {
        underline: true,
        ..Default::default()
    };
    let mut text = preedit.text.as_str();
    let mut caret = preedit.caret();
    while cells(text) > cols {
        let first = text.chars().next().map_or(0, char::len_utf8);
        text = &text[first..];
        caret = caret.saturating_sub(first);
    }
    let start = (snap.cursor.col as usize).min(cols - cells(text));
    let (row, fg) = (snap.cursor.row, snap.default_fg);
    overlay::put_text(snap, row, start as u16, text, fg, flags);
    snap.cursor.col = (start + cells(&text[..caret])).min(cols - 1) as u16;
}

/// Draw the composition inside one of the app's own text fields: what is
/// typed so far is already on `row` up to column `at`. Returns
/// the columns of its end and of its caret.
pub fn put_in_field(
    snap: &mut ScreenSnapshot,
    row: u16,
    at: usize,
    preedit: &Preedit,
    fg: Rgb,
) -> (usize, usize) {
    let flags = CellFlags {
        underline: true,
        ..Default::default()
    };
    overlay::put_text(snap, row, at as u16, &preedit.text, fg, flags);
    let last = (snap.cols as usize).saturating_sub(1);
    let end = (at + preedit.width()).min(last + 1);
    (end, (at + preedit.caret_width()).min(last))
}

/// Whether the terminal cursor's line is on screen (it isn't after
/// scrolling back).
pub fn cursor_in_view(snap: &ScreenSnapshot) -> bool {
    (0..snap.rows as i32).contains(&snap.row_of_line(snap.cursor_line))
}

/// X11 input methods get a point instead of an area to keep clear, and put
/// the candidate window right below it: that has to be the bottom of the
/// line, or the window covers the text being typed.
pub fn spot_is_below(window: &winit::window::Window) -> bool {
    use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
    window.window_handle().is_ok_and(|h| {
        matches!(
            h.as_raw(),
            RawWindowHandle::Xlib(_) | RawWindowHandle::Xcb(_)
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use shellscape_core::{Cursor, RowSource, ScreenCell};

    fn snap() -> ScreenSnapshot {
        let blank = ScreenCell {
            ch: ' ',
            fg: Default::default(),
            bg: Default::default(),
            flags: Default::default(),
        };
        ScreenSnapshot {
            sources: vec![RowSource::Line(0), RowSource::Line(1)],
            cursor_line: 1,
            cols: 10,
            rows: 2,
            cells: vec![blank; 20],
            cursor: Cursor {
                col: 2,
                row: 1,
                visible: true,
            },
            ..Default::default()
        }
    }

    fn preedit(text: &str, caret: Option<usize>) -> Preedit {
        let mut p = Preedit::default();
        p.set(text.into(), caret);
        p
    }

    #[test]
    fn preedit_is_drawn_wide_and_underlined() {
        let mut s = snap();
        overlay(&mut s, &preedit("ni你", None));
        assert_eq!(s.row_text(1), "  ni你");
        assert!(s.row(1)[2].flags.underline);
        assert!(s.row(1)[5].flags.wide_spacer);
        assert_eq!(s.cursor.col, 6);
    }

    #[test]
    fn caret_inside_preedit() {
        let mut s = snap();
        overlay(&mut s, &preedit("你好", Some(3))); // caret before 好
        assert_eq!(s.cursor.col, 4);
        // Not at a character: treated as unknown, not a panic.
        assert_eq!(preedit("你好", Some(1)).caret(), 6);
        assert_eq!(preedit("你好", Some(99)).caret(), 6);
    }

    #[test]
    fn moves_left_at_the_right_edge() {
        let mut s = snap();
        s.cursor.col = 8;
        overlay(&mut s, &preedit("你好", None));
        assert_eq!(s.row_text(1), "      你好");
        assert_eq!(s.cursor.col, 9);
    }

    #[test]
    fn longer_than_the_row_shows_the_end() {
        let mut s = snap();
        overlay(&mut s, &preedit("ni hao shi jie", None));
        assert_eq!(s.row_text(1), "ao shi jie");
        let mut s = snap();
        overlay(&mut s, &preedit("你好世界你好", Some(0)));
        assert_eq!(s.row_text(1), "好世界你好");
        assert_eq!(s.cursor.col, 0);
    }

    #[test]
    fn hidden_while_scrolled_back() {
        let mut s = snap();
        s.cursor_line = 7;
        s.cursor.row = 0;
        overlay(&mut s, &preedit("你好", None));
        assert_eq!(s.text().trim(), "");
    }

    #[test]
    fn goes_where_the_keyboard_goes() {
        let all = Open {
            palette: true,
            settings: true,
            market: true,
            table: true,
            search: true,
        };
        assert_eq!(all.target(), Target::Palette);
        let settings = Open {
            palette: false,
            ..all
        };
        assert_eq!(settings.target(), Target::Settings);
        let search = Open {
            search: true,
            ..Open::default()
        };
        assert_eq!(search.target(), Target::Search);
        assert_eq!(Open::default().target(), Target::Terminal);
    }
}
