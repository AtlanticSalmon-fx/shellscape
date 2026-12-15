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
    for (byte, ch) in text.char_indices() {
        at_byte(byte, col);
        let w = ch.width().unwrap_or(0);
        if w == 0 {
            continue;
        }
        if col + w > cols {
            break;
        }
        let base = row as usize * cols + col;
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
