//! Styled lines: runs of text with an SGR style, word-wrapped to the pane
//! and turned into ANSI.

use shellscape_core::CellWidth;
use unicode_width::UnicodeWidthChar;

use crate::log::Level;

/// A run of text in one style. `style` holds SGR parameters such as
/// `"1;31"` (empty = default).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Seg {
    pub style: String,
    pub text: String,
}

impl Seg {
    pub fn new(style: impl Into<String>, text: impl Into<String>) -> Self {
        Seg {
            style: style.into(),
            text: text.into(),
        }
    }
}

/// One logical line (wrapped when drawn).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Line {
    pub segs: Vec<Seg>,
    /// Drawn at the start of each wrapped continuation row (indent, quote
    /// bars, gutter).
    pub cont: Vec<Seg>,
    /// Background style that pads the row to the full width (code blocks).
    pub fill: Option<String>,
    /// Log level, for the level filter.
    pub level: Option<Level>,
    /// Kept when a text filter is on (headers).
    pub sticky: bool,
}

impl Line {
    pub fn new() -> Self {
        Line::default()
    }

    pub fn plain_text(text: impl Into<String>) -> Self {
        let mut l = Line::new();
        l.push("", text);
        l
    }

    pub fn styled(style: &str, text: impl Into<String>) -> Self {
        let mut l = Line::new();
        l.push(style, text);
        l
    }

    /// Append text, merging with the last run when the style matches.
    pub fn push(&mut self, style: &str, text: impl Into<String>) {
        let text = text.into();
        if text.is_empty() {
            return;
        }
        match self.segs.last_mut() {
            Some(last) if last.style == style => last.text.push_str(&text),
            _ => self.segs.push(Seg::new(style, text)),
        }
    }

    pub fn plain(&self) -> String {
        self.segs.iter().map(|s| s.text.as_str()).collect()
    }

    pub fn width(&self) -> usize {
        self.segs.iter().map(|s| s.text.width()).sum()
    }

    pub fn is_blank(&self) -> bool {
        self.segs.iter().all(|s| s.text.trim().is_empty())
    }

    /// Characters with the index of their style.
    fn flat(&self) -> (Vec<(char, usize)>, Vec<&str>) {
        let styles: Vec<&str> = self.segs.iter().map(|s| s.style.as_str()).collect();
        let chars = self
            .segs
            .iter()
            .enumerate()
            .flat_map(|(i, s)| s.text.chars().map(move |c| (c, i)))
            .collect();
        (chars, styles)
    }

    fn from_flat(chars: &[(char, usize)], styles: &[&str]) -> Vec<Seg> {
        let mut out: Vec<Seg> = Vec::new();
        for &(c, i) in chars {
            match out.last_mut() {
                Some(s) if s.style == styles[i] => s.text.push(c),
                _ => out.push(Seg::new(styles[i], c.to_string())),
            }
        }
        out
    }

    /// Mark every case-insensitive occurrence of `needle` (reverse video).
    pub fn highlight(&self, needle: &str) -> Line {
        let needle: Vec<char> = needle.chars().flat_map(char::to_lowercase).collect();
        if needle.is_empty() {
            return self.clone();
        }
        let (chars, styles) = self.flat();
        let lower: Vec<char> = chars
            .iter()
            .map(|(c, _)| c.to_lowercase().next().unwrap_or(*c))
            .collect();
        let mut hit = vec![false; chars.len()];
        let mut i = 0;
        let mut any = false;
        while i + needle.len() <= lower.len() {
            if lower[i..i + needle.len()] == needle[..] {
                hit[i..i + needle.len()].fill(true);
                i += needle.len();
                any = true;
            } else {
                i += 1;
            }
        }
        if !any {
            return self.clone();
        }
        let marked: Vec<String> = styles
            .iter()
            .map(|s| {
                if s.is_empty() {
                    "1;30;43".to_string()
                } else {
                    format!("{s};1;30;43")
                }
            })
            .collect();
        let mut all: Vec<&str> = styles.clone();
        all.extend(marked.iter().map(String::as_str));
        let n = styles.len();
        let chars: Vec<(char, usize)> = chars
            .iter()
            .zip(&hit)
            .map(|(&(c, s), &h)| (c, if h { s + n } else { s }))
            .collect();
        Line {
            segs: Line::from_flat(&chars, &all),
            ..self.clone()
        }
    }

    /// Rows of at most `width` cells, breaking at spaces where possible.
    pub fn wrap(&self, width: usize) -> Vec<Line> {
        let width = width.max(1);
        if self.width() <= width {
            return vec![self.clone()];
        }
        let cont_w: usize = self.cont.iter().map(|s| s.text.width()).sum();
        let cont: &[Seg] = if cont_w * 2 < width { &self.cont } else { &[] };
        let cont_w = if cont.is_empty() { 0 } else { cont_w };
        let (chars, styles) = self.flat();
        let mut rows = Vec::new();
        let mut start = 0;
        let mut first = true;
        while start < chars.len() {
            let avail = if first { width } else { width - cont_w };
            // Longest prefix that fits.
            let mut w = 0;
            let mut end = start;
            while end < chars.len() {
                let cw = chars[end].0.width().unwrap_or(0);
                if w + cw > avail {
                    break;
                }
                w += cw;
                end += 1;
            }
            let mut next = end;
            if end < chars.len() {
                // Break after the last space, unless that leaves too little.
                if let Some(sp) = (start..end).rev().find(|&i| chars[i].0 == ' ')
                    && sp > start
                    && (sp - start) * 3 > (end - start)
                {
                    end = sp;
                    next = sp + 1;
                } else if end == start {
                    // A character wider than the row: show it anyway.
                    end = start + 1;
                    next = end;
                }
            }
            let mut segs = if first { Vec::new() } else { cont.to_vec() };
            segs.extend(Line::from_flat(&chars[start..end], &styles));
            rows.push(Line {
                segs,
                cont: Vec::new(),
                fill: self.fill.clone(),
                level: self.level,
                sticky: self.sticky,
            });
            start = next;
            first = false;
        }
        rows
    }

    /// ANSI for one row of `width` cells (the row must already fit).
    pub fn to_ansi(&self, width: usize) -> String {
        let mut out = String::new();
        for s in &self.segs {
            out.push_str("\x1b[0");
            if !s.style.is_empty() {
                out.push(';');
                out.push_str(&s.style);
            }
            out.push('m');
            // The text comes from the file: it must not hold sequences of
            // its own (a Markdown file with an ESC in it, say).
            out.extend(s.text.chars().filter(|c| !c.is_control()));
        }
        if let Some(fill) = &self.fill {
            let pad = width.saturating_sub(self.width());
            out.push_str(&format!("\x1b[0;{fill}m{}", " ".repeat(pad)));
        }
        out.push_str("\x1b[0m\x1b[K");
        out
    }
}

/// `s` cut to `width` cells, with `…` when cut.
pub fn fit(s: &str, width: usize) -> String {
    // Titles hold file names, which may contain anything.
    let s: String = s.chars().filter(|c| !c.is_control()).collect();
    if s.width() <= width {
        return s;
    }
    let mut out = String::new();
    let mut w = 0;
    for c in s.chars() {
        let cw = c.width().unwrap_or(0);
        if w + cw + 1 > width {
            break;
        }
        out.push(c);
        w += cw;
    }
    out.push('…');
    out
}

/// `s` padded with spaces (or cut) to exactly `width` cells.
pub fn pad(s: &str, width: usize) -> String {
    let s = fit(s, width);
    let w = s.width();
    format!("{s}{}", " ".repeat(width.saturating_sub(w)))
}

/// Same, right-aligned.
pub fn pad_left(s: &str, width: usize) -> String {
    let s = fit(s, width);
    let w = s.width();
    format!("{}{s}", " ".repeat(width.saturating_sub(w)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wraps_at_spaces_with_continuation() {
        let mut l = Line::plain_text("the quick brown fox jumps");
        l.cont = vec![Seg::new("", "  ")];
        let rows: Vec<String> = l.wrap(10).iter().map(Line::plain).collect();
        assert_eq!(rows, vec!["the quick", "  brown", "  fox", "  jumps"]);
        for r in l.wrap(10) {
            assert!(r.width() <= 10);
        }
    }

    #[test]
    fn wraps_wide_chars_and_long_words() {
        let l = Line::plain_text("中文字符很宽");
        let rows: Vec<String> = l.wrap(5).iter().map(Line::plain).collect();
        assert_eq!(rows, vec!["中文", "字符", "很宽"]);
        let l = Line::plain_text("abcdefghij");
        assert_eq!(l.wrap(4).len(), 3);
    }

    #[test]
    fn keeps_styles_across_wraps() {
        let mut l = Line::new();
        l.push("31", "red red ");
        l.push("32", "green");
        let rows = l.wrap(8);
        assert_eq!(rows[0].segs, vec![Seg::new("31", "red red")]);
        assert_eq!(rows[1].segs, vec![Seg::new("32", "green")]);
    }

    #[test]
    fn highlight_marks_matches_case_insensitively() {
        let mut l = Line::new();
        l.push("31", "Error: ");
        l.push("", "disk error");
        let h = l.highlight("error");
        let marked: Vec<&str> = h
            .segs
            .iter()
            .filter(|s| s.style.ends_with("43"))
            .map(|s| s.text.as_str())
            .collect();
        assert_eq!(marked, vec!["Error", "error"]);
        assert_eq!(h.plain(), l.plain());
    }

    #[test]
    fn ansi_pads_fill() {
        let mut l = Line::styled("1", "ab");
        l.fill = Some("48;5;236".into());
        let a = l.to_ansi(5);
        assert!(a.starts_with("\x1b[0;1mab"));
        assert!(a.contains("\x1b[0;48;5;236m   "));
        assert_eq!(fit("abcdef", 4), "abc…");
        assert_eq!(pad("ab", 4), "ab  ");
        assert_eq!(pad_left("ab", 4), "  ab");
    }
}
