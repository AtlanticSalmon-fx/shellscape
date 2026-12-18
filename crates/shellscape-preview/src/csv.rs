//! CSV / TSV files as an aligned table: frozen header, one column
//! selected (←/→) for sorting, filtered with the table filter syntax.

use shellscape_table::{ColumnKind, SortDir, Table, TableView};
use unicode_width::UnicodeWidthStr;

use crate::line::{Line, Seg, pad, pad_left};

/// Widest a column gets.
const MAX_COL: usize = 40;

pub struct CsvDoc {
    pub table: Table,
    pub view: TableView,
    /// Selected column.
    pub col: usize,
    widths: Vec<usize>,
}

impl CsvDoc {
    pub fn parse(text: &str, delim: Option<char>) -> Option<Self> {
        let table = shellscape_table::parse_delimited(text, delim)?;
        let widths = (0..table.columns.len())
            .map(|c| {
                let cells = table
                    .rows
                    .iter()
                    .take(2000)
                    .map(|r| r.cells.get(c).map_or(0, |s| s.width()));
                cells
                    .chain([table.columns[c].name.width() + 2])
                    .max()
                    .unwrap_or(1)
                    .clamp(3, MAX_COL)
            })
            .collect();
        let view = TableView::new(&table);
        Some(CsvDoc {
            table,
            view,
            col: 0,
            widths,
        })
    }

    pub fn set_filter(&mut self, filter: &str) {
        self.view.set_filter(&self.table, filter);
    }

    pub fn move_col(&mut self, delta: isize) {
        let n = self.table.columns.len();
        self.col = (self.col as isize + delta).clamp(0, n.saturating_sub(1) as isize) as usize;
    }

    /// Sort by the selected column; again flips the direction, a third
    /// time goes back to file order.
    pub fn sort(&mut self) {
        self.view.toggle_sort(&self.table, self.col);
    }

    pub fn total(&self) -> usize {
        self.table.rows.len()
    }

    pub fn shown(&self) -> usize {
        self.view.rows().len()
    }

    /// First column drawn so that the selected one is on screen.
    fn first_col(&self, avail: usize) -> usize {
        let mut first = self.col;
        let mut used = self.widths[self.col] + 3;
        while first > 0 && used + self.widths[first - 1] + 3 <= avail {
            first -= 1;
            used += self.widths[first] + 3;
        }
        first
    }

    /// Header rows and body rows, `width` cells wide.
    pub fn lines(&self, width: usize) -> (Vec<Line>, Vec<Line>) {
        let gutter = self.total().to_string().len().max(2);
        let avail = width.saturating_sub(gutter + 2);
        let first = self.first_col(avail);
        // Columns that fit, from `first` (the last one may be cut).
        let mut cols = Vec::new();
        let mut used = 0;
        for (c, &full) in self.widths.iter().enumerate().skip(first) {
            if used + 3 > avail {
                break;
            }
            let w = full.min(avail - used - 3).max(1);
            cols.push((c, w));
            used += w + 3;
        }
        let right = |c: usize| {
            matches!(
                self.table.columns[c].kind,
                ColumnKind::Number | ColumnKind::Size
            )
        };

        let mut head = Line::new();
        head.push("90", format!("{} ", pad_left("#", gutter)));
        if first > 0 {
            head.push("90", "‹");
        }
        for &(c, w) in &cols {
            let arrow = match self.view.sort {
                Some((s, SortDir::Asc)) if s == c => " ▲",
                Some((s, SortDir::Desc)) if s == c => " ▼",
                _ => "",
            };
            let name = format!("{}{arrow}", self.table.columns[c].name);
            let style = if c == self.col { "1;7" } else { "1;4" };
            head.push("", if c == first && first == 0 { " " } else { "" });
            head.push(style, format!(" {} ", pad(&name, w)));
            head.push("90", "│");
        }
        let mut rule = Line::new();
        rule.push("90", "─".repeat(width.min(gutter + 2 + used)));

        let mut body = Vec::new();
        for (i, &r) in self.view.rows().iter().enumerate() {
            let mut l = Line::new();
            l.push("90", format!("{} ", pad_left(&(r + 1).to_string(), gutter)));
            if first > 0 {
                l.push("90", " ");
            } else {
                l.push("", " ");
            }
            let zebra = i % 2 == 1;
            for &(c, w) in &cols {
                let cell = self.table.cell(r, c);
                let text = if right(c) {
                    pad_left(cell, w)
                } else {
                    pad(cell, w)
                };
                let style = match (c == self.col, zebra) {
                    (true, _) => "48;5;237",
                    (false, true) => "48;5;235",
                    (false, false) => "",
                };
                l.push(style, format!(" {text} "));
                l.push("90", "│");
            }
            body.push(l);
        }
        if body.is_empty() {
            body.push(Line {
                segs: vec![Seg::new("90", "（没有符合过滤条件的行）")],
                ..Line::default()
            });
        }
        (vec![head, rule], body)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DATA: &str = "name,size,city\nalpha,10,Paris\nbeta,2,Berlin\ngamma,300,Tokyo\n";

    #[test]
    fn draws_aligned_rows() {
        let d = CsvDoc::parse(DATA, Some(',')).unwrap();
        let (head, body) = d.lines(80);
        assert!(head[0].plain().contains("name"));
        assert_eq!(body.len(), 3);
        // Numbers right-aligned.
        assert!(body[1].plain().contains("   2 "), "{:?}", body[1].plain());
        for l in head.iter().chain(&body) {
            assert!(l.width() <= 80);
        }
    }

    #[test]
    fn sorts_filters_and_scrolls_columns() {
        let mut d = CsvDoc::parse(DATA, None).unwrap();
        d.move_col(1);
        d.sort();
        let (head, body) = d.lines(80);
        // Numbers sort biggest first.
        assert!(head[0].plain().contains("size ▼"));
        assert!(body[0].plain().contains("gamma"));
        d.set_filter("tokyo");
        assert_eq!(d.shown(), 1);
        d.set_filter("");
        // Narrow: the selected column stays visible.
        d.move_col(1);
        let (head, _) = d.lines(16);
        assert!(head[0].plain().contains("city"), "{:?}", head[0].plain());
        assert!(head[0].width() <= 16);
    }
}
