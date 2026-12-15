//! Short-lived messages in the corner of the focused pane ("config
//! reloaded", "config has an error: …").

use std::time::{Duration, Instant};

use shellscape_core::{CellFlags, Rgb, ScreenSnapshot};
use unicode_width::UnicodeWidthStr;

use crate::overlay;

/// How long a notice stays up.
pub const SHOW_FOR: Duration = Duration::from_secs(5);
/// Errors stay longer: they need reading.
pub const SHOW_ERROR_FOR: Duration = Duration::from_secs(10);

const BG: Rgb = Rgb::new(0x30, 0x34, 0x3c);
const FG: Rgb = Rgb::new(0xe6, 0xe6, 0xe6);
const ERR_BG: Rgb = Rgb::new(0x5a, 0x24, 0x28);

#[derive(Debug, Clone)]
pub struct Notice {
    pub text: String,
    pub error: bool,
    pub until: Instant,
}

impl Notice {
    pub fn new(text: impl Into<String>, error: bool) -> Self {
        let ttl = if error { SHOW_ERROR_FOR } else { SHOW_FOR };
        Self {
            text: text.into(),
            error,
            until: Instant::now() + ttl,
        }
    }

    pub fn expired(&self) -> bool {
        Instant::now() >= self.until
    }

    /// Draw on the bottom row, right-aligned, clipped to the view.
    pub fn draw(&self, snap: &mut ScreenSnapshot) {
        if snap.rows == 0 || snap.cols < 4 {
            return;
        }
        let cols = snap.cols as usize;
        // Multi-line messages (parse errors) show their first line.
        let first = self.text.lines().next().unwrap_or_default();
        let mut text = format!(" {first} ");
        while text.width() > cols {
            text.pop();
        }
        let start = cols - text.width();
        let row = snap.rows - 1;
        overlay::put_text(snap, row, start as u16, &text, FG, CellFlags::default());
        let base = row as usize * cols;
        let bg = if self.error { ERR_BG } else { BG };
        for c in &mut snap.cells[base + start..base + cols] {
            c.bg = bg;
        }
        if snap.cursor.row == row && snap.cursor.col as usize >= start {
            snap.cursor.visible = false;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use shellscape_core::ScreenCell;

    #[test]
    fn draws_clipped_on_the_bottom_row() {
        let blank = ScreenCell {
            ch: ' ',
            fg: FG,
            bg: Rgb::new(0, 0, 0),
            flags: CellFlags::default(),
        };
        let mut snap = ScreenSnapshot {
            cols: 12,
            rows: 2,
            cells: vec![blank; 24],
            ..Default::default()
        };
        Notice::new("配置已重新加载 and more", false).draw(&mut snap);
        let bottom = snap.row_text(1);
        assert!(bottom.trim_start().starts_with("配置"), "{bottom:?}");
        assert_eq!(snap.row_text(0), "");
        assert_eq!(snap.row(1)[11].bg, BG);
    }
}
