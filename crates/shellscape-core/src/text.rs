//! How many cells text takes on the grid.
//!
//! The grid gives every character its own cells (0, 1 or 2) and never
//! joins emoji sequences, so text that is lined up in columns has to be
//! measured the same way. `UnicodeWidthStr` measures whole sequences: "❤️"
//! is 2 there but takes 1 cell here, a family emoji 2 there and 6 here.

use unicode_width::UnicodeWidthChar;

pub trait CellWidth {
    /// Cells the text takes when written on the grid.
    fn width(&self) -> usize;
}

impl CellWidth for str {
    fn width(&self) -> usize {
        self.chars().map(cells).sum()
    }
}

fn cells(c: char) -> usize {
    c.width().unwrap_or(0)
}

/// The end of `s` that fits in `max` cells: what a text field shows of a
/// long input, so the part being typed stays visible.
pub fn tail(s: &str, max: usize) -> &str {
    let mut over = s.width().saturating_sub(max);
    if over == 0 {
        return s;
    }
    let mut it = s.chars();
    while over > 0 {
        let Some(c) = it.next() else { return "" };
        over = over.saturating_sub(cells(c));
    }
    // Combining characters of the last one dropped go with it.
    it.as_str()
        .trim_start_matches(|c: char| c.width() == Some(0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn width_is_counted_per_character() {
        assert_eq!("a中é".width(), 4);
        assert_eq!("e\u{301}".width(), 1);
        assert_eq!("❤\u{fe0f}".width(), 1);
        assert_eq!("👨\u{200d}👩\u{200d}👧".width(), 6);
        assert_eq!("a\u{7}b".width(), 2, "control characters aren't drawn");
    }

    #[test]
    fn tail_keeps_whole_characters() {
        assert_eq!(tail("abc", 3), "abc");
        assert_eq!(tail("abcdef", 3), "def");
        assert_eq!(tail("你好世界", 5), "世界");
        assert_eq!(tail("e\u{301}x", 1), "x");
        assert_eq!(tail("中", 1), "");
        assert_eq!(tail("ab", 0), "");
    }
}
