//! The completion menu: when several files or directories could finish
//! the path being typed, they are listed in a small box under the
//! cursor. Click one to type the rest of its name; or press ↓ to step
//! into the list, ↑/↓ to move, Enter or Tab to take it, Esc to close
//! (Esc closes it before stepping in too, and still reaches the shell).
//!
//! The menu only reads the screen and writes keystrokes, like the
//! inline hint: the shell never knows it is there.

use shellscape_core::{CellFlags, Rgb, ScreenSnapshot};
use unicode_width::UnicodeWidthStr;

use crate::complete::Candidates;
use crate::overlay;

/// Rows of names shown at once (the list scrolls past that).
const VISIBLE: usize = 8;
/// Widest the box gets, in columns.
const MAX_WIDTH: usize = 48;

/// Where the box was last drawn, in cells of its pane.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Area {
    pub row: u16,
    pub col: u16,
    pub width: u16,
    /// Rows of names (the count line below them, if any, isn't one).
    pub rows: u16,
}

#[derive(Debug)]
pub struct Menu {
    /// The prompt input the candidates are for.
    pub typed: String,
    pub candidates: Candidates,
    /// The highlighted name while the keyboard is in the list (then
    /// ↑, ↓, Enter, Tab and Esc go to the menu).
    pub selected: Option<usize>,
    /// The name under the pointer.
    pub hover: Option<usize>,
    /// First name shown.
    top: usize,
    pub area: Option<Area>,
}

/// What a key did to the menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Key {
    Up,
    Down,
    PageUp,
    PageDown,
    Accept,
    Close,
}

impl Key {
    /// Script names (`SHELLSCAPE_SCRIPT` `completion-key:<name>`).
    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "up" => Self::Up,
            "down" => Self::Down,
            "pgup" => Self::PageUp,
            "pgdn" => Self::PageDown,
            "enter" | "tab" => Self::Accept,
            "esc" => Self::Close,
            _ => return None,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyOutcome {
    /// The selection moved (or the keyboard stepped in or out).
    Moved,
    /// Type the rest of this name.
    Accept(usize),
    Close,
    /// Close the menu, but let the shell have the key too (Esc before
    /// stepping in: vi mode needs it).
    Dismiss,
    /// Not for the menu: let the shell have the key.
    Ignored,
}

impl Menu {
    pub fn new(typed: String, candidates: Candidates) -> Self {
        Self {
            typed,
            candidates,
            selected: None,
            hover: None,
            top: 0,
            area: None,
        }
    }

    pub fn len(&self) -> usize {
        self.candidates.items.len()
    }

    pub fn label(&self, i: usize) -> Option<String> {
        self.candidates.items.get(i).map(|c| c.label())
    }

    pub fn key(&mut self, key: Key) -> KeyOutcome {
        let n = self.len();
        let Some(sel) = self.selected else {
            // Only ↓ steps in: everything else stays the shell's.
            return match key {
                Key::Down if n > 0 => {
                    self.select(0);
                    KeyOutcome::Moved
                }
                Key::Close => KeyOutcome::Dismiss,
                _ => KeyOutcome::Ignored,
            };
        };
        match key {
            Key::Up if sel == 0 => {
                // ↑ past the first name leaves the list.
                self.selected = None;
                self.top = 0;
            }
            Key::Up => self.select(sel - 1),
            Key::Down => self.select((sel + 1) % n),
            Key::PageUp => self.select(sel.saturating_sub(VISIBLE)),
            Key::PageDown => self.select((sel + VISIBLE).min(n - 1)),
            Key::Accept => return KeyOutcome::Accept(sel),
            Key::Close => return KeyOutcome::Close,
        }
        KeyOutcome::Moved
    }

    fn select(&mut self, i: usize) {
        self.selected = Some(i);
        if i < self.top {
            self.top = i;
        } else if i >= self.top + VISIBLE {
            self.top = i + 1 - VISIBLE;
        }
    }

    /// Scroll the list by `lines` (positive = up, like the wheel).
    pub fn scroll_by(&mut self, lines: i32) {
        let max = self.len().saturating_sub(VISIBLE);
        let top = self.top as i64 - lines as i64;
        self.top = top.clamp(0, max as i64) as usize;
    }

    /// The name at a cell of the pane, if the box covers it.
    pub fn hit(&self, col: u16, row: u16) -> Option<usize> {
        let a = self.area?;
        let inside = row >= a.row && row < a.row + a.rows && col >= a.col && col < a.col + a.width;
        inside.then(|| self.top + (row - a.row) as usize)
    }

    /// The box covers this cell (names or the count line).
    pub fn covers(&self, col: u16, row: u16) -> bool {
        self.area.is_some_and(|a| {
            let rows = a.rows + u16::from(self.len() > VISIBLE);
            row >= a.row && row < a.row + rows && col >= a.col && col < a.col + a.width
        })
    }

    /// Draw the box under the cursor (above it when there's no room
    /// below), lined up with the start of the name being typed.
    pub fn draw(&mut self, snap: &mut ScreenSnapshot) {
        self.area = None;
        let (cols, rows) = (snap.cols as usize, snap.rows as usize);
        let n = self.len();
        if n == 0 || cols < 8 || rows < 3 || !snap.cursor.visible {
            return;
        }
        let shown = n.min(VISIBLE);
        let more = n > VISIBLE;
        let count = more.then(|| match self.selected {
            Some(s) => format!("{}/{n} 项", s + 1),
            None => format!("共 {n} 项  ↓ 选择"),
        });
        let height = shown + usize::from(more);
        let cursor_row = snap.cursor.row as usize;
        let below = rows.saturating_sub(cursor_row + 1);
        let above = cursor_row;
        let (top_row, height) = if below >= height || below >= above {
            (cursor_row + 1, height.min(below))
        } else {
            let h = height.min(above);
            (cursor_row - h, h)
        };
        if height == 0 {
            return;
        }
        let name_rows = height.min(shown);
        self.top = self.top.min(n - name_rows);
        let labels: Vec<String> = (self.top..self.top + name_rows)
            .map(|i| self.candidates.items[i].label())
            .collect();
        let widest = labels
            .iter()
            .map(|l| l.width())
            .chain(count.iter().map(|c| c.width()))
            .max()
            .unwrap_or(0);
        let width = (widest + 2).clamp(8, MAX_WIDTH).min(cols);
        // Names start under the part already typed (the box's edge is a
        // column to the left), but the box stays on screen.
        let prefix_w = self.candidates.prefix.width();
        let start = (snap.cursor.col as usize).saturating_sub(prefix_w + 1);
        let col = start.min(cols - width);

        let (fg, bg) = (snap.default_fg, snap.default_bg);
        let box_bg = overlay::mix(bg, overlay::mix(fg, bg));
        let dim = overlay::mix(fg, box_bg);
        for (r, label) in labels.iter().enumerate() {
            let i = self.top + r;
            let on = self.selected == Some(i) || (self.selected.is_none() && self.hover == Some(i));
            let (text_fg, row_bg) = if on { (bg, fg) } else { (fg, box_bg) };
            let flags = CellFlags {
                bold: self.candidates.items[i].is_dir,
                ..CellFlags::default()
            };
            let row = (top_row + r) as u16;
            fill(snap, row, col, width, row_bg);
            let text = clip(label, width - 2);
            overlay::put_text(snap, row, (col + 1) as u16, &text, text_fg, flags);
            paint_bg(snap, row, col, width, row_bg);
        }
        if let Some(count) = count
            && height > name_rows
        {
            let row = (top_row + name_rows) as u16;
            fill(snap, row, col, width, box_bg);
            let text = clip(&count, width - 2);
            overlay::put_text(
                snap,
                row,
                (col + 1) as u16,
                &text,
                dim,
                CellFlags::default(),
            );
            paint_bg(snap, row, col, width, box_bg);
        }
        self.area = Some(Area {
            row: top_row as u16,
            col: col as u16,
            width: width as u16,
            rows: name_rows as u16,
        });
    }
}

/// Blank cells with background `bg`.
fn fill(snap: &mut ScreenSnapshot, row: u16, col: usize, width: usize, bg: Rgb) {
    let cols = snap.cols as usize;
    let base = row as usize * cols;
    for c in col..(col + width).min(cols) {
        let cell = &mut snap.cells[base + c];
        cell.ch = ' ';
        cell.bg = bg;
        cell.flags = CellFlags::default();
    }
}

/// `put_text` paints the default background: put the box's back.
fn paint_bg(snap: &mut ScreenSnapshot, row: u16, col: usize, width: usize, bg: Rgb) {
    let cols = snap.cols as usize;
    let base = row as usize * cols;
    for c in col..(col + width).min(cols) {
        snap.cells[base + c].bg = bg;
    }
}

/// `s` cut to `width` columns, with `…` when cut.
fn clip(s: &str, width: usize) -> String {
    if s.width() <= width {
        return s.to_owned();
    }
    let mut out = String::new();
    let mut w = 0;
    for ch in s.chars() {
        let cw = unicode_width::UnicodeWidthChar::width(ch).unwrap_or(0);
        if w + cw + 1 > width {
            break;
        }
        out.push(ch);
        w += cw;
    }
    out.push('…');
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::complete::Candidate;
    use shellscape_core::{Cursor, ScreenCell};

    fn menu(names: &[&str]) -> Menu {
        Menu::new(
            "cat a".into(),
            Candidates {
                prefix: "a".into(),
                items: names
                    .iter()
                    .map(|n| Candidate {
                        name: (*n).to_owned(),
                        is_dir: n.ends_with('d'),
                    })
                    .collect(),
            },
        )
    }

    fn snap(cols: u16, rows: u16, cursor: (u16, u16)) -> ScreenSnapshot {
        let blank = ScreenCell {
            ch: ' ',
            fg: Rgb::new(200, 200, 200),
            bg: Rgb::new(0, 0, 0),
            flags: CellFlags::default(),
        };
        ScreenSnapshot {
            cols,
            rows,
            cells: vec![blank; cols as usize * rows as usize],
            cursor: Cursor {
                row: cursor.0,
                col: cursor.1,
                visible: true,
            },
            default_fg: blank.fg,
            default_bg: blank.bg,
            ..Default::default()
        }
    }

    #[test]
    fn keyboard_steps_in_and_out() {
        let mut m = menu(&["a1", "a2", "a3"]);
        assert_eq!(m.key(Key::Up), KeyOutcome::Ignored, "↑ stays the shell's");
        assert_eq!(m.key(Key::Accept), KeyOutcome::Ignored);
        assert_eq!(
            m.key(Key::Close),
            KeyOutcome::Dismiss,
            "Esc still reaches the shell"
        );
        assert_eq!(m.key(Key::Down), KeyOutcome::Moved);
        assert_eq!(m.selected, Some(0));
        m.key(Key::Down);
        m.key(Key::Down);
        m.key(Key::Down);
        assert_eq!(m.selected, Some(0), "wraps around");
        assert_eq!(m.key(Key::Up), KeyOutcome::Moved);
        assert!(m.selected.is_none(), "↑ from the top leaves the list");
        m.key(Key::Down);
        m.key(Key::Down);
        assert_eq!(m.key(Key::Accept), KeyOutcome::Accept(1));
        assert_eq!(m.key(Key::Close), KeyOutcome::Close);
    }

    #[test]
    fn draws_under_the_cursor_and_hits_names() {
        let mut m = menu(&["abc", "add"]);
        let mut s = snap(40, 10, (2, 10));
        m.draw(&mut s);
        let a = m.area.unwrap();
        // Names line up with the "a" already typed (one column back).
        assert_eq!((a.row, a.col, a.rows), (3, 8, 2));
        assert_eq!(s.row_text(3).find("abc"), Some(9));
        assert!(s.row_text(3).contains("abc"));
        assert!(s.row_text(4).contains("add/"));
        assert_eq!(m.hit(a.col + 1, 4), Some(1));
        assert_eq!(m.hit(a.col + 1, 5), None);
        assert_eq!(m.hit(0, 3), None);
    }

    #[test]
    fn goes_above_at_the_bottom_and_scrolls() {
        let names: Vec<String> = (0..20).map(|i| format!("a{i:02}")).collect();
        let refs: Vec<&str> = names.iter().map(String::as_str).collect();
        let mut m = menu(&refs);
        let mut s = snap(40, 24, (23, 4));
        m.draw(&mut s);
        let a = m.area.unwrap();
        assert_eq!(a.rows as usize, VISIBLE);
        assert!(a.row + a.rows < 23, "above the cursor row");
        assert!(s.row_text(a.row + a.rows).contains("20 项"));
        for _ in 0..10 {
            m.key(Key::Down);
        }
        m.draw(&mut s);
        assert_eq!(m.selected, Some(9));
        assert_eq!(m.hit(a.col, a.row + a.rows - 1), Some(9), "scrolled to it");
    }

    #[test]
    fn long_names_are_clipped() {
        assert_eq!(clip("abcdef", 4), "abc…");
        assert_eq!(clip("文件名很长", 5), "文件…");
        assert_eq!(clip("ab", 4), "ab");
    }
}
