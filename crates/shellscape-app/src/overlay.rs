//! Drawing UI text into a copy of a screen snapshot (IME preedit, fold
//! summaries), so the renderer only ever sees cells.

use shellscape_core::{CellFlags, Rgb, ScreenCell, ScreenSnapshot};
use unicode_width::UnicodeWidthChar;

/// Halfway between two colors.
pub fn mix(a: Rgb, b: Rgb) -> Rgb {
    let m = |x: u8, y: u8| ((x as u16 + y as u16) / 2) as u8;
    Rgb::new(m(a.r, b.r), m(a.g, b.g), m(a.b, b.b))
}

/// Write `text` on `row` starting at `col`, clipped to the row. Wide
/// characters take two cells. Calls `at_byte(byte, col)` before each char
/// so callers can track a caret. Returns the column after the text.
pub fn put_text_with(
    snap: &mut ScreenSnapshot,
    row: u16,
    col: u16,
    text: &str,
    fg: Rgb,
    flags: CellFlags,
    mut at_byte: impl FnMut(usize, usize),
) -> usize {
    let cols = snap.cols as usize;
    let mut col = col as usize;
    if row >= snap.rows {
        return col;
    }
    let bg = snap.default_bg;
    // The last cell written, for combining characters.
    let mut last: Option<usize> = None;
    for (byte, ch) in text.char_indices() {
        at_byte(byte, col);
        let w = ch.width().unwrap_or(0);
        if w == 0 {
            if ch.width() == Some(0)
                && let Some(i) = last
            {
                let mut marks = snap.marks_of(&snap.cells[i]).to_owned();
                marks.push(ch);
                snap.cells[i].flags.marks = snap.add_marks(marks);
            }
            continue;
        }
        if col + w > cols {
            break;
        }
        let base = row as usize * cols + col;
        snap.split_wide(row, col, col + w);
        last = Some(base);
        snap.cells[base] = ScreenCell { ch, fg, bg, flags };
        if w == 2 {
            snap.cells[base + 1] = ScreenCell {
                ch: ' ',
                fg,
                bg,
                flags: CellFlags {
                    wide_spacer: true,
                    ..flags
                },
            };
        }
        col += w;
    }
    col
}

/// Blank `width` cells of `row` from `col`, with background `bg`.
pub fn fill(snap: &mut ScreenSnapshot, row: usize, col: usize, width: usize, bg: Rgb) {
    let cols = snap.cols as usize;
    let (col, end) = (col.min(cols), (col + width).min(cols));
    snap.split_wide(row as u16, col, end);
    for c in &mut snap.cells[row * cols + col..row * cols + end] {
        c.ch = ' ';
        c.bg = bg;
        c.flags = CellFlags::default();
    }
}

pub fn put_text(
    snap: &mut ScreenSnapshot,
    row: u16,
    col: u16,
    text: &str,
    fg: Rgb,
    flags: CellFlags,
) {
    put_text_with(snap, row, col, text, fg, flags, |_, _| {});
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snap(text: &str) -> ScreenSnapshot {
        let blank = ScreenCell {
            ch: ' ',
            fg: Default::default(),
            bg: Default::default(),
            flags: Default::default(),
        };
        let mut s = ScreenSnapshot {
            cols: 10,
            rows: 1,
            cells: vec![blank; 10],
            ..Default::default()
        };
        put_text(&mut s, 0, 0, text, blank.fg, blank.flags);
        s
    }

    #[test]
    fn drawing_over_half_a_wide_character_blanks_the_other_half() {
        let mut s = snap("中文好");
        put_text(&mut s, 0, 1, "ab", Default::default(), Default::default());
        assert_eq!(s.row_text(0), " ab 好");
        assert!(!s.row(0)[3].flags.wide_spacer);
        let mut s = snap("中文好");
        put_text(&mut s, 0, 1, "国", Default::default(), Default::default());
        assert_eq!(s.row_text(0), " 国 好");
    }

    #[test]
    fn a_box_over_half_a_wide_character_blanks_the_other_half() {
        let mut s = snap("中文好");
        fill(&mut s, 0, 1, 4, Default::default());
        assert_eq!(s.text(), "");
        let mut s = snap("中文好");
        fill(&mut s, 0, 3, 99, Default::default());
        assert_eq!(s.row_text(0), "中");
    }

    #[test]
    fn combining_characters_are_kept() {
        let s = snap("e\u{301}\u{323}中\u{301}x\u{7}");
        assert_eq!(s.row_text(0), "e\u{301}\u{323}中\u{301}x");
        assert_eq!(s.row(0)[3].ch, 'x');
    }
}
