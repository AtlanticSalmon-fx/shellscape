//! Markdown drawn as styled text: headings, emphasis, lists (with task
//! boxes), quotes, code blocks, tables, links and rules.

use pulldown_cmark::{Alignment, CodeBlockKind, Event, HeadingLevel, Options, Parser, Tag, TagEnd};
use unicode_width::UnicodeWidthStr;

use crate::line::{Line, Seg, fit};

const CODE_BG: &str = "48;5;236";
const DIM: &str = "90";

struct List {
    /// Next number of an ordered list.
    next: Option<u64>,
    /// Width of this level's marker (`• `, `12. `).
    marker_w: usize,
}

#[derive(Default)]
struct TableBuf {
    aligns: Vec<Alignment>,
    rows: Vec<Vec<String>>,
    cell: Option<String>,
}

struct R {
    width: usize,
    out: Vec<Line>,
    cur: Option<Line>,
    inline: Vec<&'static str>,
    heading: Option<&'static str>,
    quote: usize,
    lists: Vec<List>,
    marker: Option<String>,
    code: Option<(String, String)>,
    html: Option<String>,
    table: Option<TableBuf>,
    links: Vec<(String, String)>,
    blank: bool,
}

impl R {
    fn bars(&self) -> Vec<Seg> {
        if self.quote == 0 {
            Vec::new()
        } else {
            vec![Seg::new(DIM, "│ ".repeat(self.quote))]
        }
    }

    /// Prefix of a continuation row: quote bars + list indentation.
    fn cont(&self) -> Vec<Seg> {
        let mut v = self.bars();
        let indent: usize = self.lists.iter().map(|l| l.marker_w).sum();
        if indent > 0 {
            v.push(Seg::new("", " ".repeat(indent)));
        }
        v
    }

    fn prefix_width(&self) -> usize {
        self.cont().iter().map(|s| s.text.width()).sum()
    }

    fn ensure_line(&mut self) -> &mut Line {
        if self.cur.is_none() {
            let mut l = Line::new();
            l.segs = self.bars();
            if let Some(marker) = self.marker.take() {
                let outer: usize = self.lists.iter().rev().skip(1).map(|l| l.marker_w).sum();
                if outer > 0 {
                    l.push("", " ".repeat(outer));
                }
                l.push("38;5;75", marker);
            } else {
                let indent: usize = self.lists.iter().map(|l| l.marker_w).sum();
                if indent > 0 {
                    l.push("", " ".repeat(indent));
                }
            }
            l.cont = self.cont();
            self.cur = Some(l);
        }
        self.cur.as_mut().expect("line")
    }

    fn style(&self) -> String {
        let mut parts: Vec<&str> = Vec::new();
        if let Some(h) = self.heading {
            parts.push(h);
        }
        if self.quote > 0 {
            parts.push("3");
        }
        parts.extend(self.inline.iter().copied());
        parts.join(";")
    }

    fn text(&mut self, t: &str) {
        if let Some(cell) = self.table.as_mut().and_then(|t| t.cell.as_mut()) {
            cell.push_str(t);
            return;
        }
        if let Some((_, buf)) = &mut self.code {
            buf.push_str(t);
            return;
        }
        if let Some((_, text)) = self.links.last_mut() {
            text.push_str(t);
        }
        let style = self.style();
        let t = t.replace('\t', "    ");
        self.ensure_line().push(&style, t);
    }

    fn push_styled(&mut self, style: &str, t: &str) {
        if let Some(cell) = self.table.as_mut().and_then(|t| t.cell.as_mut()) {
            cell.push_str(t);
            return;
        }
        self.ensure_line().push(style, t);
    }

    fn flush(&mut self) {
        if let Some(l) = self.cur.take() {
            self.out.push(l);
        }
    }

    /// Start of a block: end the line, and leave a blank line after the
    /// previous block.
    fn block_start(&mut self) {
        self.flush();
        if self.blank && !self.out.is_empty() {
            let mut l = Line::new();
            l.segs = self.bars();
            self.out.push(l);
        }
        self.blank = false;
    }

    fn rule(&mut self, style: &str, ch: &str, w: usize) {
        let mut l = Line::new();
        l.segs = self.cont();
        l.push(style, ch.repeat(w));
        self.out.push(l);
    }

    fn code_block(&mut self, lang: &str, buf: &str) {
        let mut cont = self.cont();
        cont.push(Seg::new(CODE_BG, " "));
        if !lang.is_empty() {
            let mut l = Line::new();
            l.segs = self.cont();
            l.push(&format!("{DIM};{CODE_BG}"), format!(" {lang}"));
            l.fill = Some(CODE_BG.into());
            self.out.push(l);
        }
        let body = buf.strip_suffix('\n').unwrap_or(buf);
        for src in body.split('\n') {
            let mut l = Line::new();
            l.segs = self.cont();
            l.push(
                &format!("38;5;252;{CODE_BG}"),
                format!(" {}", crate::text::sanitize_line(src)),
            );
            l.fill = Some(CODE_BG.into());
            l.cont = cont.clone();
            self.out.push(l);
        }
    }

    fn table(&mut self, t: TableBuf) {
        let n = t.rows.iter().map(Vec::len).max().unwrap_or(0);
        if n == 0 {
            return;
        }
        let mut widths = vec![1usize; n];
        for row in &t.rows {
            for (i, c) in row.iter().enumerate() {
                widths[i] = widths[i].max(c.width());
            }
        }
        let avail = self
            .width
            .saturating_sub(self.prefix_width() + 3 * n + 1)
            .max(n * 3);
        shrink(&mut widths, avail);
        let border = |l: &str, m: &str, r: &str| -> String {
            let parts: Vec<String> = widths.iter().map(|w| "─".repeat(w + 2)).collect();
            format!("{l}{}{r}", parts.join(m))
        };
        let push = |r: &mut R, segs: Vec<Seg>| {
            let mut l = Line::new();
            l.segs = r.cont();
            l.segs.extend(segs);
            r.out.push(l);
        };
        push(self, vec![Seg::new(DIM, border("┌", "┬", "┐"))]);
        for (ri, row) in t.rows.iter().enumerate() {
            let mut segs = vec![Seg::new(DIM, "│")];
            for (i, w) in widths.iter().enumerate() {
                let c = fit(row.get(i).map_or("", |s| s.trim()), *w);
                let space = w.saturating_sub(c.width());
                let (left, right) = match t.aligns.get(i) {
                    Some(Alignment::Right) => (space, 0),
                    Some(Alignment::Center) => (space / 2, space - space / 2),
                    _ => (0, space),
                };
                let style = if ri == 0 { "1" } else { "" };
                segs.push(Seg::new(
                    style,
                    format!(" {}{c}{} ", " ".repeat(left), " ".repeat(right)),
                ));
                segs.push(Seg::new(DIM, "│"));
            }
            push(self, segs);
            if ri == 0 && t.rows.len() > 1 {
                push(self, vec![Seg::new(DIM, border("├", "┼", "┤"))]);
            }
        }
        push(self, vec![Seg::new(DIM, border("└", "┴", "┘"))]);
    }

    fn event(&mut self, ev: Event) {
        match ev {
            Event::Start(tag) => self.start(tag),
            Event::End(tag) => self.end(tag),
            Event::Text(t) => {
                if let Some(h) = &mut self.html {
                    h.push_str(&t);
                } else {
                    self.text(&t);
                }
            }
            Event::Code(t) => {
                if let Some((_, text)) = self.links.last_mut() {
                    text.push_str(&t);
                }
                self.push_styled(&format!("38;5;216;{CODE_BG}"), &t);
            }
            Event::Html(t) => match &mut self.html {
                Some(h) => h.push_str(&t),
                None => self.push_styled(DIM, t.trim_end()),
            },
            Event::InlineHtml(t) | Event::InlineMath(t) | Event::DisplayMath(t) => {
                self.push_styled(DIM, &t)
            }
            Event::FootnoteReference(name) => self.push_styled(DIM, &format!("[^{name}]")),
            Event::SoftBreak => self.text(" "),
            Event::HardBreak => self.flush(),
            Event::Rule => {
                self.block_start();
                let w = self.width.saturating_sub(self.prefix_width()).max(3);
                self.rule(DIM, "─", w);
                self.blank = true;
            }
            Event::TaskListMarker(done) => {
                let (style, mark) = if done { ("32", "☑ ") } else { (DIM, "☐ ") };
                self.push_styled(style, mark);
            }
        }
    }

    fn start(&mut self, tag: Tag) {
        match tag {
            Tag::Paragraph => {
                if self.marker.is_none() && self.cur.is_some() {
                    self.flush();
                }
                if self.marker.is_none() {
                    self.block_start();
                }
            }
            Tag::Heading { level, .. } => {
                self.block_start();
                self.heading = Some(match level {
                    HeadingLevel::H1 => "1;38;5;75",
                    HeadingLevel::H2 => "1;38;5;114",
                    HeadingLevel::H3 => "1;38;5;180",
                    _ => "1",
                });
                let hashes = match level {
                    HeadingLevel::H1 | HeadingLevel::H2 => 0,
                    HeadingLevel::H3 => 3,
                    HeadingLevel::H4 => 4,
                    HeadingLevel::H5 => 5,
                    HeadingLevel::H6 => 6,
                };
                if hashes > 0 {
                    self.push_styled(DIM, &format!("{} ", "#".repeat(hashes)));
                }
            }
            Tag::BlockQuote(_) => {
                self.block_start();
                self.quote += 1;
            }
            Tag::CodeBlock(kind) => {
                self.block_start();
                let lang = match kind {
                    CodeBlockKind::Fenced(l) => {
                        l.split([',', ' ']).next().unwrap_or("").to_string()
                    }
                    CodeBlockKind::Indented => String::new(),
                };
                self.code = Some((lang, String::new()));
            }
            Tag::HtmlBlock => {
                self.block_start();
                self.html = Some(String::new());
            }
            Tag::List(start) => {
                if self.lists.is_empty() {
                    self.block_start();
                } else {
                    self.flush();
                }
                self.lists.push(List {
                    next: start,
                    marker_w: 2,
                });
            }
            Tag::Item => {
                self.flush();
                if self.blank {
                    self.block_start();
                }
                let depth = self.lists.len();
                if let Some(list) = self.lists.last_mut() {
                    let marker = match &mut list.next {
                        Some(n) => {
                            let m = format!("{n}. ");
                            *n += 1;
                            m
                        }
                        None => match depth {
                            1 => "• ".to_string(),
                            2 => "◦ ".to_string(),
                            _ => "▪ ".to_string(),
                        },
                    };
                    list.marker_w = marker.width();
                    self.marker = Some(marker);
                }
            }
            Tag::Table(aligns) => {
                self.block_start();
                self.table = Some(TableBuf {
                    aligns,
                    ..TableBuf::default()
                });
            }
            Tag::TableHead | Tag::TableRow => {
                if let Some(t) = &mut self.table {
                    t.rows.push(Vec::new());
                }
            }
            Tag::TableCell => {
                if let Some(t) = &mut self.table {
                    t.cell = Some(String::new());
                }
            }
            Tag::Emphasis => self.inline.push("3"),
            Tag::Strong => self.inline.push("1"),
            Tag::Strikethrough => self.inline.push("9"),
            Tag::Superscript | Tag::Subscript => self.inline.push(""),
            Tag::Link { dest_url, .. } => {
                self.inline.push("4;38;5;75");
                self.links.push((dest_url.to_string(), String::new()));
            }
            Tag::Image { .. } => {
                self.push_styled(DIM, "[图片: ");
                self.inline.push(DIM);
            }
            _ => {}
        }
    }

    fn end(&mut self, tag: TagEnd) {
        match tag {
            TagEnd::Paragraph => {
                self.flush();
                self.blank = true;
            }
            TagEnd::Heading(level) => {
                let w = self.cur.as_ref().map_or(0, Line::width);
                self.flush();
                self.heading = None;
                let max = self.width.saturating_sub(self.prefix_width());
                match level {
                    HeadingLevel::H1 => self.rule("38;5;75", "═", w.min(max)),
                    HeadingLevel::H2 => self.rule(DIM, "─", w.min(max)),
                    _ => {}
                }
                self.blank = true;
            }
            TagEnd::BlockQuote(_) => {
                self.flush();
                self.quote = self.quote.saturating_sub(1);
                self.blank = true;
            }
            TagEnd::CodeBlock => {
                if let Some((lang, buf)) = self.code.take() {
                    self.code_block(&lang, &buf);
                }
                self.blank = true;
            }
            TagEnd::HtmlBlock => {
                if let Some(h) = self.html.take() {
                    for l in h.trim_end().lines() {
                        let mut line = Line::new();
                        line.segs = self.cont();
                        line.push(DIM, crate::text::sanitize_line(l));
                        self.out.push(line);
                    }
                }
                self.blank = true;
            }
            TagEnd::List(_) => {
                self.flush();
                self.lists.pop();
                if self.lists.is_empty() {
                    self.blank = true;
                }
            }
            TagEnd::Item => {
                // An empty item still shows its marker.
                if self.marker.is_some() {
                    self.ensure_line();
                }
                self.flush();
            }
            TagEnd::Table => {
                if let Some(t) = self.table.take() {
                    self.table(t);
                }
                self.blank = true;
            }
            TagEnd::TableCell => {
                if let Some(t) = &mut self.table
                    && let Some(c) = t.cell.take()
                    && let Some(row) = t.rows.last_mut()
                {
                    row.push(c);
                }
            }
            TagEnd::Emphasis
            | TagEnd::Strong
            | TagEnd::Strikethrough
            | TagEnd::Superscript
            | TagEnd::Subscript => {
                self.inline.pop();
            }
            TagEnd::Link => {
                self.inline.pop();
                if let Some((dest, text)) = self.links.pop()
                    && !dest.is_empty()
                    && !dest.starts_with('#')
                    && dest != text
                    && dest.strip_prefix("mailto:") != Some(text.as_str())
                {
                    self.push_styled(DIM, &format!(" ({dest})"));
                }
            }
            TagEnd::Image => {
                self.inline.pop();
                self.push_styled(DIM, "]");
            }
            _ => {}
        }
    }
}

/// Logical lines for `src` drawn `width` cells wide.
pub fn render(src: &str, width: usize) -> Vec<Line> {
    let mut opts = Options::empty();
    opts.insert(Options::ENABLE_TABLES);
    opts.insert(Options::ENABLE_STRIKETHROUGH);
    opts.insert(Options::ENABLE_TASKLISTS);
    opts.insert(Options::ENABLE_FOOTNOTES);
    let mut r = R {
        width: width.max(10),
        out: Vec::new(),
        cur: None,
        inline: Vec::new(),
        heading: None,
        quote: 0,
        lists: Vec::new(),
        marker: None,
        code: None,
        html: None,
        table: None,
        links: Vec::new(),
        blank: false,
    };
    for ev in Parser::new_ext(src, opts) {
        r.event(ev);
    }
    r.flush();
    r.out
}

/// Cut the widest columns down, to no less than 3, until all fit in `avail`.
fn shrink(widths: &mut [usize], avail: usize) {
    if widths
        .iter()
        .fold(0, |sum: usize, w| sum.saturating_add(*w))
        <= avail
    {
        return;
    }
    let total = |cap: usize| widths.iter().map(|w| *w.min(&cap)).sum::<usize>();
    // The largest cap that fits.
    let (mut cap, mut above) = (3, avail.max(3) + 1);
    while above - cap > 1 {
        let mid = cap + (above - cap) / 2;
        if total(mid) <= avail {
            cap = mid;
        } else {
            above = mid;
        }
    }
    let mut spare = avail.saturating_sub(total(cap));
    for w in widths.iter_mut().filter(|w| **w > cap) {
        *w = cap;
        if spare > 0 {
            *w += 1;
            spare -= 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plain(src: &str, width: usize) -> Vec<String> {
        render(src, width).iter().map(Line::plain).collect()
    }

    #[test]
    fn headings_and_paragraphs() {
        assert_eq!(
            plain("# Title\n\nHello *there*.\n\n## Sub\n\n### Three", 40),
            vec![
                "Title",
                "═════",
                "",
                "Hello there.",
                "",
                "Sub",
                "───",
                "",
                "### Three"
            ]
        );
        let l = &render("# Title", 40)[0];
        assert!(l.segs[0].style.starts_with('1'));
        let p = &render("a **b** `c`", 40)[0];
        assert!(p.segs.iter().any(|s| s.text == "b" && s.style == "1"));
        assert!(
            p.segs
                .iter()
                .any(|s| s.text == "c" && s.style.contains("236"))
        );
    }

    #[test]
    fn lists_and_tasks() {
        assert_eq!(
            plain(
                "- one\n- two\n  - nested\n\n1. first\n2. second\n\n- [x] done\n- [ ] todo",
                40
            ),
            vec![
                "• one",
                "• two",
                "  ◦ nested",
                "",
                "1. first",
                "2. second",
                "",
                "• ☑ done",
                "• ☐ todo",
            ]
        );
        // Wrapped item text lines up under the text, not the bullet.
        let rows = render("- a b c d e f g h", 8)[0].wrap(8);
        assert_eq!(rows[1].plain().find(|c: char| c != ' '), Some(2));
    }

    #[test]
    fn quotes_code_and_rules() {
        assert_eq!(
            plain("> quoted\n\n```rust\nfn main() {}\n```\n\n---", 20),
            vec![
                "│ quoted",
                "",
                " rust",
                " fn main() {}",
                "",
                "────────────────────"
            ]
        );
        let code = &render("```\nx\n```", 20)[0];
        assert_eq!(code.fill.as_deref(), Some(CODE_BG));
    }

    #[test]
    fn links_and_images() {
        assert_eq!(
            plain(
                "[docs](https://x.dev) and <https://y.dev> ![logo](a.png)",
                80
            ),
            vec!["docs (https://x.dev) and https://y.dev [图片: logo]"]
        );
    }

    #[test]
    fn tables() {
        let rows = plain("| a | bb |\n|---|---:|\n| 1 | 2 |\n| xyz | 3 |", 40);
        assert_eq!(
            rows,
            vec![
                "┌─────┬────┐",
                "│ a   │ bb │",
                "├─────┼────┤",
                "│ 1   │  2 │",
                "│ xyz │  3 │",
                "└─────┴────┘",
            ]
        );
        // Shrinks to fit narrow panes.
        let narrow = plain(
            "| aaaaaaaaaaaaaaaa | bbbbbbbbbbbbbbbbbbb |\n|-|-|\n|x|y|",
            20,
        );
        assert!(narrow.iter().all(|l| l.width() <= 20), "{narrow:?}");
    }

    #[test]
    fn columns_shrink_to_fit() {
        for (mut widths, avail, expected) in [
            (vec![2, 5], 10, vec![2, 5]),
            (vec![2, 50, 60], 21, vec![2, 10, 9]),
            (vec![50, 50], 4, vec![3, 3]),
            (vec![usize::MAX / 4, 1], 20, vec![19, 1]),
        ] {
            shrink(&mut widths, avail);
            assert_eq!(widths, expected);
        }
    }

    /// Files that are small but take long to lay out, or don't fit.
    #[test]
    fn odd_files_render_at_once() {
        let files = [
            format!("|a|b|\n|-|-|\n|{}|x|\n", "w".repeat(2_000_000)),
            format!("|{}\n|{}\n", "a|".repeat(2000), "-|".repeat(2000)),
            format!("|a|b|\n|-|-|\n|{}|x|\n", "\u{2764}\u{fe0f}".repeat(200)),
            ">".repeat(20_000),
            "[".repeat(20_000),
            "*a_".repeat(10_000),
            (0..300)
                .map(|n| format!("{}- x\n", "  ".repeat(n)))
                .collect(),
        ];
        for (n, text) in files.iter().enumerate() {
            let t = std::time::Instant::now();
            render(text, 80);
            render(text, 1);
            let took = t.elapsed();
            assert!(took.as_secs() < 10, "file {n} took {took:?}");
        }
    }
}
