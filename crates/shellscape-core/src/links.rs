//! Finding links in what is on screen: OSC 8 hyperlinks the program set,
//! plus URLs and file paths spotted in the text. Works on the
//! [`ScreenSnapshot`] alone, so any frontend can use it.
//!
//! Paths are only candidates here: whether one exists (and relative to
//! which directory) is for the caller to decide.

use crate::screen::{RowSource, ScreenSnapshot};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LinkTarget {
    /// A URL (from the text or an OSC 8 hyperlink).
    Url(String),
    /// Something that looks like a file path, as written (maybe relative,
    /// maybe starting with `~`), with a `:line[:col]` suffix split off.
    Path {
        path: String,
        line: Option<u32>,
        col: Option<u32>,
    },
}

impl LinkTarget {
    /// The text to show or copy.
    pub fn text(&self) -> String {
        match self {
            LinkTarget::Url(u) => u.clone(),
            LinkTarget::Path { path, line, col } => match (line, col) {
                (Some(l), Some(c)) => format!("{path}:{l}:{c}"),
                (Some(l), None) => format!("{path}:{l}"),
                _ => path.clone(),
            },
        }
    }
}

/// A link under the pointer and the cells it covers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkHit {
    pub target: LinkTarget,
    /// `(row, first col, one past last col)` per viewport row.
    pub spans: Vec<(u16, u16, u16)>,
}

/// URL schemes recognised in plain text.
const SCHEMES: &[&str] = &["https://", "http://", "file://", "ftp://"];

/// The link at viewport cell (`row`, `col`), if any.
pub fn link_at(snap: &ScreenSnapshot, row: u16, col: u16) -> Option<LinkHit> {
    if row >= snap.rows || col >= snap.cols {
        return None;
    }
    let (rows, text, map) = logical_line(snap, row);
    // Char index of the pointer in `text`.
    let at = map.iter().rposition(|&(r, c)| r == row && c <= col)?;
    if let Some(hit) = osc8_at(snap, &rows, row, col) {
        return Some(hit);
    }
    let chars: Vec<char> = text.chars().collect();
    let (start, end, target) = url_at(&chars, at).or_else(|| path_at(&chars, at))?;
    Some(LinkHit {
        target,
        spans: spans(snap, &map, start, end),
    })
}

/// Rows that form the logical (unwrapped) line through `row`, its text, and
/// for every char the cell it came from.
fn logical_line(snap: &ScreenSnapshot, row: u16) -> (Vec<u16>, String, Vec<(u16, u16)>) {
    let wraps = |r: u16| snap.row(r).last().is_some_and(|c| c.flags.wraps);
    // Rows only join when they are consecutive lines (not across a fold).
    let joined = |r: u16| {
        matches!(
            (snap.sources.get(r as usize), snap.sources.get(r as usize + 1)),
            (Some(RowSource::Line(a)), Some(RowSource::Line(b))) if *b == a + 1
        ) && wraps(r)
    };
    let mut first = row;
    while first > 0 && joined(first - 1) {
        first -= 1;
    }
    let mut last = row;
    while last + 1 < snap.rows && joined(last) {
        last += 1;
    }
    let rows: Vec<u16> = (first..=last).collect();
    let mut text = String::new();
    let mut map = Vec::new();
    for &r in &rows {
        for (c, cell) in snap.row(r).iter().enumerate() {
            if cell.flags.wide_spacer || cell.flags.leading_spacer {
                continue;
            }
            for ch in std::iter::once(cell.ch).chain(snap.marks_of(cell).chars()) {
                text.push(ch);
                map.push((r, c as u16));
            }
        }
    }
    (rows, text, map)
}

/// The OSC 8 hyperlink under the pointer: every cell of the logical line
/// that carries the same link, contiguous with the pointer.
fn osc8_at(snap: &ScreenSnapshot, rows: &[u16], row: u16, col: u16) -> Option<LinkHit> {
    let id = snap.row(row)[col as usize].flags.link;
    if id == 0 {
        return None;
    }
    let uri = snap.links.get(id as usize - 1)?.clone();
    let cells: Vec<(u16, u16)> = rows
        .iter()
        .flat_map(|&r| (0..snap.cols).map(move |c| (r, c)))
        .collect();
    let here = cells.iter().position(|&p| p == (row, col))?;
    let has = |i: usize| snap.row(cells[i].0)[cells[i].1 as usize].flags.link == id;
    let mut s = here;
    while s > 0 && has(s - 1) {
        s -= 1;
    }
    let mut e = here + 1;
    while e < cells.len() && has(e) {
        e += 1;
    }
    let target = match uri.strip_prefix("file://") {
        Some(rest) => LinkTarget::Path {
            // file://host/path: keep the path.
            path: rest.find('/').map_or(rest, |i| &rest[i..]).to_owned(),
            line: None,
            col: None,
        },
        None => LinkTarget::Url(uri),
    };
    Some(LinkHit {
        target,
        spans: spans(snap, &cells, s, e),
    })
}

/// Group chars `start..end` of a line into per-row cell spans.
fn spans(
    snap: &ScreenSnapshot,
    map: &[(u16, u16)],
    start: usize,
    end: usize,
) -> Vec<(u16, u16, u16)> {
    let mut out: Vec<(u16, u16, u16)> = Vec::new();
    for &(r, c) in &map[start..end] {
        let wide = snap
            .row(r)
            .get(c as usize + 1)
            .is_some_and(|n| n.flags.wide_spacer);
        let past = c + 1 + u16::from(wide);
        match out.last_mut() {
            Some(s) if s.0 == r => s.2 = past,
            _ => out.push((r, c, past)),
        }
    }
    out
}

/// Ends a URL or path: whitespace, quotes, brackets that can't be part of
/// it, and full-width punctuation (Chinese text around a link).
fn stops(c: char) -> bool {
    c.is_whitespace()
        || matches!(c, '"' | '\'' | '`' | '<' | '>' | '|' | '\0')
        || ('\u{3000}'..='\u{303f}').contains(&c)
        || ('\u{ff00}'..='\u{ffef}').contains(&c)
}

/// Drop trailing punctuation and closing brackets with no opening match.
fn trim_end(chars: &[char], start: usize, mut end: usize) -> usize {
    loop {
        let Some(&c) = chars[start..end].last() else {
            return end;
        };
        let unbalanced = |open: char, close: char| {
            c == close && {
                let s = &chars[start..end];
                s.iter().filter(|&&x| x == open).count() < s.iter().filter(|&&x| x == close).count()
            }
        };
        if matches!(c, '.' | ',' | ';' | ':' | '!' | '?')
            || unbalanced('(', ')')
            || unbalanced('[', ']')
            || unbalanced('{', '}')
        {
            end -= 1;
        } else {
            return end;
        }
    }
}

fn url_at(chars: &[char], at: usize) -> Option<(usize, usize, LinkTarget)> {
    // The token around `at`, then a scheme inside it at or before `at`.
    let mut s = at;
    while s > 0 && !stops(chars[s - 1]) {
        s -= 1;
    }
    let mut e = at;
    while e < chars.len() && !stops(chars[e]) {
        e += 1;
    }
    let token: String = chars[s..e].iter().collect();
    let start = SCHEMES
        .iter()
        .filter_map(|scheme| token.find(scheme))
        .min()
        .map(|byte| s + token[..byte].chars().count())?;
    if start > at {
        return None;
    }
    // Opening brackets before the scheme aren't part of it.
    let end = trim_end(chars, start, e);
    let url: String = chars[start..end].iter().collect();
    if at >= end || SCHEMES.iter().any(|sc| url == *sc) {
        return None;
    }
    Some((start, end, LinkTarget::Url(url)))
}

fn path_at(chars: &[char], at: usize) -> Option<(usize, usize, LinkTarget)> {
    let path_stop =
        |c: char| stops(c) || matches!(c, '(' | ')' | '[' | ']' | '{' | '}' | '=' | ',');
    if path_stop(chars[at]) {
        return None;
    }
    let mut s = at;
    while s > 0 && !path_stop(chars[s - 1]) {
        s -= 1;
    }
    let mut e = at + 1;
    while e < chars.len() && !path_stop(chars[e]) {
        e += 1;
    }
    let e = trim_end(chars, s, e);
    if at >= e {
        return None;
    }
    let token: String = chars[s..e].iter().collect();
    // `path:line:col` (compilers, grep -n).
    let mut parts = token.rsplitn(3, ':').collect::<Vec<_>>();
    parts.reverse();
    let num = |p: &str| p.parse::<u32>().ok().filter(|_| !p.is_empty());
    let (path, line, col) = match parts.as_slice() {
        [p, l, c] if num(l).is_some() && num(c).is_some() => (p.to_string(), num(l), num(c)),
        [p, l, c] if num(c).is_some() => (format!("{p}:{l}"), num(c), None),
        [p, l] if num(l).is_some() => (p.to_string(), num(l), None),
        _ => (token.clone(), None, None),
    };
    // Something path-like: has a letter or digit, and isn't an option.
    if path.starts_with('-') || !path.chars().any(char::is_alphanumeric) {
        return None;
    }
    Some((s, e, LinkTarget::Path { path, line, col }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::screen::{CellFlags, Cursor, Rgb, ScreenCell};

    /// A snapshot of `lines`, `cols` wide; a line longer than that wraps.
    fn snap(cols: u16, lines: &[&str]) -> ScreenSnapshot {
        let mut rows: Vec<Vec<ScreenCell>> = Vec::new();
        for line in lines {
            let chars: Vec<char> = line.chars().collect();
            let chunks: Vec<&[char]> = if chars.is_empty() {
                vec![&[]]
            } else {
                chars.chunks(cols as usize).collect()
            };
            let n = chunks.len();
            for (i, chunk) in chunks.into_iter().enumerate() {
                let mut row: Vec<ScreenCell> = (0..cols)
                    .map(|c| ScreenCell {
                        ch: chunk.get(c as usize).copied().unwrap_or(' '),
                        fg: Rgb::default(),
                        bg: Rgb::default(),
                        flags: CellFlags::default(),
                    })
                    .collect();
                row.last_mut().unwrap().flags.wraps = i + 1 < n;
                rows.push(row);
            }
        }
        let n = rows.len() as u16;
        ScreenSnapshot {
            sources: (0..n as i64).map(RowSource::Line).collect(),
            live_top: 0,
            alt_screen: false,
            cursor_line: 0,
            cols,
            rows: n,
            cells: rows.into_iter().flatten().collect(),
            cursor: Cursor::default(),
            default_bg: Rgb::default(),
            default_fg: Rgb::default(),
            links: Vec::new(),
            marks: Vec::new(),
            images: Vec::new(),
        }
    }

    fn target_at(s: &ScreenSnapshot, row: u16, col: u16) -> Option<String> {
        link_at(s, row, col).map(|h| h.target.text())
    }

    /// Give `row` the two-cell layout of a real terminal.
    fn widen(s: &mut ScreenSnapshot, row: u16, text: &str) {
        let base = row as usize * s.cols as usize;
        let mut col = 0;
        for ch in text.chars() {
            s.cells[base + col].ch = ch;
            col += 1;
            if ch as u32 >= 0x2e80 {
                s.cells[base + col].flags.wide_spacer = true;
                col += 1;
            }
        }
    }

    #[test]
    fn wide_names_are_covered_whole() {
        let mut s = snap(12, &["", ""]);
        widen(&mut s, 0, "a 报告.md 文");
        // Either half of a character hits it.
        for col in [2, 3, 4, 5, 8] {
            let hit = link_at(&s, 0, col).unwrap();
            assert_eq!(hit.target.text(), "报告.md", "col {col}");
            assert_eq!(hit.spans, vec![(0, 2, 9)]);
        }
        let hit = link_at(&s, 0, 11).unwrap();
        assert_eq!(hit.spans, vec![(0, 10, 12)]);
    }

    #[test]
    fn a_wide_character_wrapped_early_does_not_break_the_name() {
        let mut s = snap(6, &["", ""]);
        widen(&mut s, 0, "/tmp/");
        widen(&mut s, 1, "文a");
        s.cells[5].flags.leading_spacer = true;
        s.cells[5].flags.wraps = true;
        assert_eq!(target_at(&s, 1, 1).as_deref(), Some("/tmp/文a"));
    }

    #[test]
    fn urls_in_text() {
        let s = snap(
            80,
            &["see (https://example.com/a_(b)?q=1). 文档：https://中文.cn/页面，谢谢"],
        );
        assert_eq!(
            target_at(&s, 0, 10).as_deref(),
            Some("https://example.com/a_(b)?q=1")
        );
        let hit = link_at(&s, 0, 5).unwrap();
        assert_eq!(hit.spans, vec![(0, 5, 34)]);
        assert_eq!(
            target_at(&s, 0, 45).as_deref(),
            Some("https://中文.cn/页面")
        );
        assert_eq!(
            target_at(&s, 0, 1),
            Some("see".into()),
            "a bare word is a path candidate"
        );
    }

    #[test]
    fn a_wrapped_url_is_one_link() {
        let s = snap(20, &["go https://example.com/very/long/path ok"]);
        let hit = link_at(&s, 1, 3).unwrap();
        assert_eq!(
            hit.target,
            LinkTarget::Url("https://example.com/very/long/path".into())
        );
        assert_eq!(hit.spans, vec![(0, 3, 20), (1, 0, 17)]);
    }

    #[test]
    fn paths_with_line_numbers() {
        let s = snap(
            80,
            &["error at src/main.rs:12:5, see ~/notes/a.md and ./run.sh: done --flag=x"],
        );
        assert_eq!(
            link_at(&s, 0, 10).unwrap().target,
            LinkTarget::Path {
                path: "src/main.rs".into(),
                line: Some(12),
                col: Some(5)
            }
        );
        assert_eq!(target_at(&s, 0, 32).as_deref(), Some("~/notes/a.md"));
        assert_eq!(target_at(&s, 0, 48).as_deref(), Some("./run.sh"));
        assert_eq!(target_at(&s, 0, 64), None, "--flag=x is an option");
        assert_eq!(target_at(&s, 0, 2).as_deref(), Some("error"));
        assert_eq!(target_at(&s, 0, 8), None, "blank");
    }

    #[test]
    fn osc8_hyperlinks_win() {
        let mut s = snap(30, &["click here please"]);
        s.links.push("https://shellscape.dev/".into());
        for cell in &mut s.cells[6..10] {
            cell.flags.link = 1;
        }
        let hit = link_at(&s, 0, 7).unwrap();
        assert_eq!(
            hit.target,
            LinkTarget::Url("https://shellscape.dev/".into())
        );
        assert_eq!(hit.spans, vec![(0, 6, 10)]);
        s.links[0] = "file://mac.local/Users/x/a.txt".into();
        assert_eq!(target_at(&s, 0, 7).as_deref(), Some("/Users/x/a.txt"));
    }
}
