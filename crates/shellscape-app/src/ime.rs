//! IME (input method) support: draw the in-progress composition (preedit)
//! at the cursor, on top of a screen snapshot.
//!
//! The preedit never reaches the program; only the committed text does.
//! Drawing it into a copy of the snapshot keeps the renderer unaware of IME.

use shellscape_core::{CellFlags, ScreenCell, ScreenSnapshot};
use unicode_width::UnicodeWidthChar;

/// Overlay `preedit` at the cursor. `caret` is the byte offset of the IME
/// caret inside `preedit`, if the IME reported one. Moves the snapshot
/// cursor to the caret so the candidate window can follow it.
pub fn overlay(snap: &mut ScreenSnapshot, preedit: &str, caret: Option<usize>) {
    if preedit.is_empty() || snap.cols == 0 {
        return;
    }
    let cols = snap.cols as usize;
    let row = snap.cursor.row as usize;
    let mut col = snap.cursor.col as usize;
    let mut caret_col = None;
    for (byte, ch) in preedit.char_indices() {
        if caret == Some(byte) {
            caret_col = Some(col);
        }
        let w = ch.width().unwrap_or(0);
        if w == 0 {
            continue;
        }
        if col + w > cols {
            break;
        }
        let base = row * cols + col;
        snap.cells[base] = ScreenCell {
            ch,
            fg: snap.default_fg,
            bg: snap.default_bg,
            flags: CellFlags {
                underline: true,
                ..Default::default()
            },
        };
        if w == 2 {
            snap.cells[base + 1] = ScreenCell {
                ch: ' ',
                fg: snap.default_fg,
                bg: snap.default_bg,
                flags: CellFlags {
                    underline: true,
                    wide_spacer: true,
                    ..Default::default()
                },
            };
        }
        col += w;
    }
    let end = caret_col.unwrap_or(col).min(cols - 1);
    snap.cursor.col = end as u16;
}

#[cfg(test)]
mod tests {
    use super::*;
    use shellscape_core::Cursor;

    fn snap() -> ScreenSnapshot {
        let blank = ScreenCell {
            ch: ' ',
            fg: Default::default(),
            bg: Default::default(),
            flags: Default::default(),
        };
        ScreenSnapshot {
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

    #[test]
    fn preedit_is_drawn_wide_and_underlined() {
        let mut s = snap();
        overlay(&mut s, "ni你", None);
        assert_eq!(s.row_text(1), "  ni你");
        assert!(s.row(1)[2].flags.underline);
        assert!(s.row(1)[5].flags.wide_spacer);
        assert_eq!(s.cursor.col, 6);
    }

    #[test]
    fn caret_inside_preedit() {
        let mut s = snap();
        overlay(&mut s, "你好", Some(3)); // caret before 好
        assert_eq!(s.cursor.col, 4);
    }

    #[test]
    fn clipped_at_right_edge() {
        let mut s = snap();
        s.cursor.col = 8;
        overlay(&mut s, "你好", None);
        assert_eq!(s.row_text(1), "        你");
        assert_eq!(s.cursor.col, 9);
    }
}
