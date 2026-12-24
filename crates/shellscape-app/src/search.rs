//! Scrollback search (Cmd+F): the find bar, match highlighting and
//! stepping between matches. The matching itself happens in the engine
//! ([`Session::search`]); this module only keeps UI state.

use shellscape_core::CellWidth;
use shellscape_core::{
    BlockId, CellFlags, CommandBlock, Rgb, ScreenSnapshot, SearchMatch, SearchQuery, Session,
};
use winit::event::KeyEvent;
use winit::keyboard::{Key, KeyCode, ModifiersState, NamedKey, PhysicalKey};

use crate::ime::{self, Preedit};
use crate::overlay;

/// Keep at most this many matches (the newest).
const LIMIT: usize = 10_000;

const MATCH_BG: Rgb = Rgb::new(0x6a, 0x5a, 0x1c);
const FOCUS_BG: Rgb = Rgb::new(0xf2, 0xa6, 0x3b);
const FOCUS_FG: Rgb = Rgb::new(0x1a, 0x1a, 0x1a);
const BAR_BG: Rgb = Rgb::new(0x30, 0x34, 0x3c);
const BAR_FG: Rgb = Rgb::new(0xe6, 0xe6, 0xe6);
const BAR_DIM: Rgb = Rgb::new(0x9a, 0xa0, 0xa8);
const BAR_ON: Rgb = Rgb::new(0x8c, 0xc8, 0xff);
const BAR_ERR: Rgb = Rgb::new(0xf0, 0x80, 0x80);

/// What a key press in the find bar asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyOutcome {
    /// The query changed: search again.
    Edited,
    /// Go to the next match towards older (`true`) or newer output.
    Step(bool),
    ToggleRegex,
    Close,
    /// The bar used the key and nothing else needs to happen.
    Ignored,
}

#[derive(Debug, Default)]
pub struct Search {
    pub query: String,
    pub regex: bool,
    matches: Vec<SearchMatch>,
    /// Index into `matches` of the current match.
    focus: Option<usize>,
    error: Option<String>,
    /// When the matches were last computed.
    updated: Option<std::time::Instant>,
}

impl Search {
    pub fn new(regex: bool) -> Self {
        Self {
            regex,
            ..Self::default()
        }
    }

    pub fn focused(&self) -> Option<SearchMatch> {
        self.focus.and_then(|i| self.matches.get(i)).copied()
    }

    pub fn count(&self) -> usize {
        self.matches.len()
    }

    /// Search again. The current match is the newest one starting at or
    /// above `anchor` (the bottom of the view), so the first hit is the
    /// one nearest to what the user is looking at.
    pub fn update(&mut self, session: &dyn Session, anchor: i64) {
        let query = SearchQuery {
            pattern: self.query.clone(),
            regex: self.regex,
        };
        self.updated = Some(std::time::Instant::now());
        let previous = self.focused();
        match session.search(&query, LIMIT) {
            Ok(m) => {
                self.matches = m;
                self.error = None;
            }
            Err(e) => {
                self.matches.clear();
                self.error = Some(match e {
                    shellscape_core::SearchError::InvalidPattern(m) => m,
                });
            }
        }
        // Keep the same match when it still exists (new output arrived).
        self.focus = previous
            .and_then(|p| self.matches.iter().position(|m| *m == p))
            .or_else(|| {
                let at_or_above = self.matches.iter().rposition(|m| m.start.line <= anchor);
                at_or_above.or(self.matches.len().checked_sub(1))
            });
    }

    /// Whether new output should trigger a fresh search (throttled, so a
    /// flood of output doesn't rescan the scrollback on every chunk).
    pub fn due(&self) -> bool {
        !self.query.is_empty()
            && self
                .updated
                .is_none_or(|t| t.elapsed() >= std::time::Duration::from_millis(300))
    }

    /// Move to the next match, wrapping around.
    pub fn step(&mut self, older: bool) -> Option<SearchMatch> {
        let n = self.matches.len();
        if n == 0 {
            return None;
        }
        let i = match self.focus {
            None => n - 1,
            Some(i) if older => (i + n - 1) % n,
            Some(i) => (i + 1) % n,
        };
        self.focus = Some(i);
        self.focused()
    }

    /// Handle a key press while the bar has the keyboard.
    pub fn key(&mut self, event: &KeyEvent, mods: ModifiersState) -> KeyOutcome {
        if mods.alt_key() && event.physical_key == PhysicalKey::Code(KeyCode::KeyR) {
            return KeyOutcome::ToggleRegex;
        }
        match &event.logical_key {
            Key::Named(NamedKey::Escape) => KeyOutcome::Close,
            Key::Named(NamedKey::Enter) => KeyOutcome::Step(!mods.shift_key()),
            Key::Named(NamedKey::ArrowUp) => KeyOutcome::Step(true),
            Key::Named(NamedKey::ArrowDown) => KeyOutcome::Step(false),
            Key::Named(NamedKey::Backspace) => {
                if mods.alt_key() || mods.control_key() || mods.super_key() {
                    delete_word(&mut self.query);
                } else {
                    self.query.pop();
                }
                KeyOutcome::Edited
            }
            Key::Named(NamedKey::Space) => self.insert(" "),
            _ if mods.control_key() || mods.super_key() => KeyOutcome::Ignored,
            Key::Character(_) => match event.text.as_deref() {
                Some(t) if !t.chars().any(char::is_control) => self.insert(t),
                _ => KeyOutcome::Ignored,
            },
            _ => KeyOutcome::Ignored,
        }
    }

    /// Typed, pasted or IME-committed text. Newlines become spaces.
    pub fn insert(&mut self, text: &str) -> KeyOutcome {
        let clean: String = text
            .chars()
            .map(|c| {
                if c == '\n' || c == '\r' || c == '\t' {
                    ' '
                } else {
                    c
                }
            })
            .filter(|c| !c.is_control())
            .collect();
        if clean.is_empty() {
            return KeyOutcome::Ignored;
        }
        self.query.push_str(&clean);
        KeyOutcome::Edited
    }

    /// "3/17", "无结果" (no matches) or the regex error.
    pub fn status(&self) -> String {
        if let Some(e) = &self.error {
            return e.clone();
        }
        if self.query.is_empty() {
            return String::new();
        }
        match (self.focus, self.matches.len()) {
            (_, 0) => "0/0".into(),
            (Some(i), n) => format!("{}/{n}", i + 1),
            (None, n) => format!("{n}"),
        }
    }

    /// Recolor matching cells in a snapshot.
    pub fn highlight(&self, snap: &mut ScreenSnapshot) {
        if self.matches.is_empty() {
            return;
        }
        let cols = snap.cols;
        let focused = self.focused();
        // Only matches that can touch the view.
        let (first, last) = (snap.top_line(), view_last_line(snap));
        let lo = self.matches.partition_point(|m| m.end.line < first);
        for m in &self.matches[lo..] {
            if m.start.line > last {
                break;
            }
            let is_focus = Some(*m) == focused;
            for line in m.start.line..=m.end.line {
                let row = snap.row_of_line(line);
                if row < 0 || row >= snap.rows as i32 {
                    continue;
                }
                // Lines hidden in a fold share a row: skip those.
                if snap.sources[row as usize] != shellscape_core::RowSource::Line(line) {
                    continue;
                }
                let Some((from, to)) = m.cols_on(line, cols) else {
                    continue;
                };
                let base = row as usize * cols as usize;
                let next = base + to as usize + 1;
                // The last character may be a wide one.
                let wide = (to + 1) < cols && snap.cells[next].flags.wide_spacer;
                let to = to + u16::from(wide);
                for c in &mut snap.cells[base + from as usize..=base + to as usize] {
                    if is_focus {
                        c.bg = FOCUS_BG;
                        c.fg = FOCUS_FG;
                    } else {
                        c.bg = MATCH_BG;
                    }
                }
            }
        }
    }

    /// Draw the find bar in the top-right corner of the view:
    /// ` 查找 query▏  3/17  .* `
    /// with the input method's unfinished text (if it goes here) after the
    /// query. Returns the cell of the caret.
    pub fn draw_bar(
        &self,
        snap: &mut ScreenSnapshot,
        preedit: Option<&Preedit>,
    ) -> Option<(u16, u16)> {
        if snap.rows == 0 || snap.cols < 10 {
            return None;
        }
        let composing = preedit.map_or(0, Preedit::width);
        let status = self.status();
        let label = "查找 ";
        let regex = " .* ";
        let fixed = 1 + label.width() + 1 + 2 + status.width() + 1 + regex.width();
        let cols = snap.cols as usize;
        let want = (fixed + (self.query.width() + composing).max(14)).min(cols);
        // Show the end of a long query.
        let room = want.saturating_sub(fixed + composing);
        let shown = shellscape_core::tail(&self.query, room);
        let start = cols - want;
        let row = 0;
        let base = row * cols;
        overlay::fill(snap, row, start, cols, BAR_BG);
        let flags = CellFlags::default();
        let mut col = start + 1;
        col = overlay::put_text_with(snap, 0, col as u16, label, BAR_DIM, flags, |_, _| {});
        col = overlay::put_text_with(snap, 0, col as u16, shown, BAR_FG, flags, |_, _| {});
        let mut caret = col;
        if let Some(p) = preedit {
            (col, caret) = ime::put_in_field(snap, 0, col, p, BAR_FG);
        }
        overlay::put_text(snap, 0, col as u16, "▏", BAR_ON, flags);
        let status_col = cols - regex.width() - 1 - status.width();
        let color = if self.error.is_some() {
            BAR_ERR
        } else {
            BAR_DIM
        };
        overlay::put_text_with(snap, 0, status_col as u16, &status, color, flags, |_, _| {});
        let regex_col = cols - regex.width();
        let (fg, bold) = if self.regex {
            (BAR_ON, true)
        } else {
            (BAR_DIM, false)
        };
        overlay::put_text_with(
            snap,
            0,
            regex_col as u16,
            regex,
            fg,
            CellFlags { bold, ..flags },
            |_, _| {},
        );
        // put_text paints the default background: restore the bar's.
        for c in &mut snap.cells[base + start..base + cols] {
            c.bg = BAR_BG;
        }
        if snap.cursor.row == 0 && snap.cursor.col as usize >= start {
            snap.cursor.visible = false;
        }
        Some((caret.min(cols - 1) as u16, 0))
    }
}

/// Drop the last word and the blanks after it.
fn delete_word(s: &mut String) {
    let t = s.trim_end();
    let cut = t.rfind(char::is_whitespace).map_or(0, |i| i + 1);
    s.truncate(cut);
}

pub fn view_last_line(snap: &ScreenSnapshot) -> i64 {
    snap.sources
        .iter()
        .rev()
        .find_map(|s| match *s {
            shellscape_core::RowSource::Line(l) => Some(l),
            shellscape_core::RowSource::Fold { end, .. } => Some(end - 1),
            shellscape_core::RowSource::Empty => None,
        })
        .unwrap_or(snap.live_top)
}

/// The folded block hiding absolute line `line`, if any.
pub fn fold_hiding(blocks: &[CommandBlock], line: i64) -> Option<BlockId> {
    blocks
        .iter()
        .find(|b| b.folded && b.output_range().is_some_and(|(s, e)| s <= line && line < e))
        .map(|b| b.id)
}

/// Bring a match into view: unfold what hides it and scroll it to the
/// middle unless it is already on screen.
pub fn reveal(session: &dyn Session, view: &ScreenSnapshot, m: SearchMatch) {
    if let Some(id) = fold_hiding(&session.blocks(), m.start.line) {
        session.set_folded(id, false);
    } else {
        let row = view.row_of_line(m.start.line);
        // Row 0 is under the find bar.
        if row >= 1 && row < view.rows as i32 {
            return;
        }
    }
    let half = (view.rows / 2) as i64;
    session.scroll_to_line((m.start.line - half).max(0));
}

#[cfg(test)]
mod tests {
    use super::*;
    use shellscape_core::{LinePoint, RowSource, ScreenCell};

    fn m(line: i64, a: u16, b: u16) -> SearchMatch {
        SearchMatch {
            start: LinePoint { line, col: a },
            end: LinePoint { line, col: b },
        }
    }

    fn search_with(matches: Vec<SearchMatch>) -> Search {
        let mut s = Search::new(false);
        s.query = "x".into();
        s.focus = matches.len().checked_sub(1);
        s.matches = matches;
        s
    }

    fn snap(cols: u16, lines: &[i64]) -> ScreenSnapshot {
        let blank = ScreenCell {
            ch: ' ',
            fg: Rgb::new(200, 200, 200),
            bg: Rgb::new(0, 0, 0),
            flags: CellFlags::default(),
        };
        ScreenSnapshot {
            sources: lines.iter().map(|&l| RowSource::Line(l)).collect(),
            cols,
            rows: lines.len() as u16,
            cells: vec![blank; cols as usize * lines.len()],
            live_top: lines[0],
            ..Default::default()
        }
    }

    #[test]
    fn stepping_wraps_around() {
        let mut s = search_with(vec![m(1, 0, 0), m(5, 0, 0), m(9, 0, 0)]);
        assert_eq!(s.status(), "3/3");
        assert_eq!(s.step(true), Some(m(5, 0, 0)));
        assert_eq!(s.step(true), Some(m(1, 0, 0)));
        assert_eq!(s.step(true), Some(m(9, 0, 0)), "wraps to the newest");
        assert_eq!(s.step(false), Some(m(1, 0, 0)), "and back");
        assert_eq!(s.status(), "1/3");
    }

    #[test]
    fn highlights_matches_in_view() {
        let s = search_with(vec![m(10, 1, 2), m(11, 0, 0), m(50, 0, 0)]);
        let mut v = snap(5, &[10, 11, 12]);
        s.highlight(&mut v);
        assert_eq!(v.row(0)[1].bg, MATCH_BG);
        assert_eq!(v.row(0)[2].bg, MATCH_BG);
        assert_ne!(v.row(0)[3].bg, MATCH_BG);
        assert_eq!(v.row(1)[0].bg, MATCH_BG);
        let mut s = s;
        s.step(true); // focus line 11
        let mut v = snap(5, &[10, 11, 12]);
        s.highlight(&mut v);
        assert_eq!(v.row(1)[0].bg, FOCUS_BG);
    }

    #[test]
    fn highlight_covers_both_cells_of_a_wide_character() {
        let s = search_with(vec![m(10, 0, 2)]);
        let mut v = snap(5, &[10]);
        overlay::put_text(&mut v, 0, 0, "中文", BAR_FG, CellFlags::default());
        s.highlight(&mut v);
        let hit: Vec<bool> = v.row(0).iter().map(|c| c.bg == FOCUS_BG).collect();
        assert_eq!(hit, [true, true, true, true, false]);
    }

    #[test]
    fn typing_editing_and_keys() {
        let mut s = Search::new(false);
        assert_eq!(s.insert("foo\nbar"), KeyOutcome::Edited);
        assert_eq!(s.query, "foo bar");
        assert_eq!(s.insert("\u{7}"), KeyOutcome::Ignored);
        let mut q = "git log  ".to_string();
        delete_word(&mut q);
        assert_eq!(q, "git ");
        delete_word(&mut q);
        assert_eq!(q, "");
    }

    #[test]
    fn bar_fits_and_shows_status() {
        let s = search_with(vec![m(1, 0, 0), m(2, 0, 0)]);
        let mut v = snap(60, &[0, 1, 2]);
        s.draw_bar(&mut v, None);
        let top = v.row_text(0);
        assert!(top.contains("查找 x"), "{top:?}");
        assert!(top.contains("2/2"), "{top:?}");
        assert!(top.ends_with(".*"), "{top:?}");
        // A query longer than the view keeps its end visible.
        let mut long = Search::new(true);
        long.query = "a".repeat(100) + "END";
        let mut v = snap(30, &[0]);
        long.draw_bar(&mut v, None);
        assert!(v.row_text(0).contains("END"));
    }

    #[test]
    fn composing_shows_after_the_query() {
        let mut p = Preedit::default();
        p.set("中 guo".into(), Some("中".len()));
        for cols in [60, 30] {
            let mut s = Search::new(false);
            s.query = "日志错误信息很长很长很长很长".into();
            let mut v = snap(cols, &[0, 1]);
            let (col, row) = s.draw_bar(&mut v, Some(&p)).unwrap();
            let top = v.row_text(0);
            assert!(top.contains("很长中 guo▏"), "{cols}: {top:?}");
            assert_eq!(row, 0);
            assert_eq!(v.row(0)[col as usize + 1].ch, 'g', "at the caret");
        }
    }

    #[test]
    fn finds_the_fold_hiding_a_line() {
        let b = CommandBlock {
            id: BlockId(1),
            state: shellscape_core::BlockState::Finished { exit_code: Some(0) },
            prompt_line: 0,
            output_line: Some(1),
            end_line: Some(10),
            command: None,
            folded: true,
            cwd: None,
        };
        assert_eq!(fold_hiding(std::slice::from_ref(&b), 5), Some(BlockId(1)));
        assert_eq!(fold_hiding(std::slice::from_ref(&b), 10), None);
    }
}
