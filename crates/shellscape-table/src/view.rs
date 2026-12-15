//! Sorting and filtering, kept apart from the table so the raw data never
//! changes and several views can share one table.

use crate::{ColumnKind, SortKey, Table};
use std::cmp::Ordering;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SortDir {
    Asc,
    Desc,
}

/// One filter term. Terms are ANDed.
#[derive(Debug, Clone, PartialEq)]
enum Term {
    /// Case-insensitive substring anywhere (or in one column).
    Contains {
        col: Option<usize>,
        text: String,
        negate: bool,
    },
    /// Numeric comparison on one column: `%cpu>5`, `size>=1M`.
    Compare {
        col: usize,
        op: Ordering,
        or_equal: bool,
        value: f64,
    },
}

/// Which rows are visible, in which order.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TableView {
    pub sort: Option<(usize, SortDir)>,
    filter: String,
    terms: Vec<Term>,
    rows: Vec<usize>,
}

impl TableView {
    pub fn new(table: &Table) -> Self {
        let mut v = TableView::default();
        v.refresh(table);
        v
    }

    /// Visible rows (indices into `table.rows`), in display order.
    pub fn rows(&self) -> &[usize] {
        &self.rows
    }

    pub fn filter(&self) -> &str {
        &self.filter
    }

    /// Filter syntax, terms separated by spaces, all must match:
    ///
    /// * `nginx` — any cell contains it (case-insensitive)
    /// * `user:root` / `user=root` — that column contains it (column names
    ///   match by prefix)
    /// * `%cpu>5`, `size>=1G`, `pid<100` — numeric comparison
    /// * `-idle` or `!idle` — exclude rows containing it
    /// * `"two words"` — a phrase
    pub fn set_filter(&mut self, table: &Table, filter: &str) {
        self.filter = filter.to_string();
        self.terms = parse_filter(table, filter);
        self.refresh(table);
    }

    /// Header click: first click sorts (numbers biggest-first, text A→Z),
    /// second reverses, third restores the original order.
    pub fn toggle_sort(&mut self, table: &Table, col: usize) {
        let numeric = table
            .columns
            .get(col)
            .is_some_and(|c| c.kind != ColumnKind::Text);
        let first = if numeric { SortDir::Desc } else { SortDir::Asc };
        self.sort = match self.sort {
            Some((c, d)) if c == col && d == first => Some((col, flip(first))),
            Some((c, _)) if c == col => None,
            _ => Some((col, first)),
        };
        self.refresh(table);
    }

    pub fn set_sort(&mut self, table: &Table, sort: Option<(usize, SortDir)>) {
        self.sort = sort;
        self.refresh(table);
    }

    /// Recompute visible rows (call after the table changes).
    pub fn refresh(&mut self, table: &Table) {
        let mut rows: Vec<usize> = (0..table.rows.len())
            .filter(|&r| self.terms.iter().all(|t| matches(table, r, t)))
            .collect();
        if let Some((col, dir)) = self.sort
            && col < table.columns.len()
        {
            let kind = table.columns[col].kind;
            let keys: Vec<SortKey> = (0..table.rows.len())
                .map(|r| SortKey::of(kind, table.cell(r, col)))
                .collect();
            // Stable, empties last either way.
            rows.sort_by(|&a, &b| {
                let (ka, kb) = (&keys[a], &keys[b]);
                match (ka.is_empty(), kb.is_empty()) {
                    (true, false) => Ordering::Greater,
                    (false, true) => Ordering::Less,
                    _ if dir == SortDir::Desc => kb.compare(ka),
                    _ => ka.compare(kb),
                }
            });
        }
        self.rows = rows;
    }
}

fn flip(d: SortDir) -> SortDir {
    match d {
        SortDir::Asc => SortDir::Desc,
        SortDir::Desc => SortDir::Asc,
    }
}

fn matches(table: &Table, row: usize, term: &Term) -> bool {
    match term {
        Term::Contains { col, text, negate } => {
            let hit = match col {
                Some(c) => table.cell(row, *c).to_lowercase().contains(text),
                None => (0..table.columns.len())
                    .any(|c| table.cell(row, c).to_lowercase().contains(text)),
            };
            hit != *negate
        }
        Term::Compare {
            col,
            op,
            or_equal,
            value,
        } => match SortKey::of(table.columns[*col].kind, table.cell(row, *col)) {
            SortKey::Num(n) => {
                let o = n.total_cmp(value);
                o == *op || (*or_equal && o == Ordering::Equal)
            }
            _ => false,
        },
    }
}

/// Column by exact name, else by unique prefix (case-insensitive).
fn find_column(table: &Table, name: &str) -> Option<usize> {
    let l = name.to_lowercase();
    if let Some(i) = table
        .columns
        .iter()
        .position(|c| c.name.to_lowercase() == l)
    {
        return Some(i);
    }
    let mut hits = table
        .columns
        .iter()
        .enumerate()
        .filter(|(_, c)| c.name.to_lowercase().starts_with(&l));
    match (hits.next(), hits.next()) {
        (Some((i, _)), None) => Some(i),
        _ => None,
    }
}

fn split_terms(filter: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quoted = false;
    for c in filter.chars() {
        match c {
            '"' => quoted = !quoted,
            c if c.is_whitespace() && !quoted => {
                if !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                }
            }
            c => cur.push(c),
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

fn parse_filter(table: &Table, filter: &str) -> Vec<Term> {
    split_terms(filter)
        .into_iter()
        .map(|raw| {
            let (negate, body) = match raw.strip_prefix(['-', '!']) {
                Some(rest) if !rest.is_empty() && rest.parse::<f64>().is_err() => (true, rest),
                _ => (false, raw.as_str()),
            };
            // Comparison: name, operator, number.
            for (opstr, op, eq) in [
                (">=", Ordering::Greater, true),
                ("<=", Ordering::Less, true),
                (">", Ordering::Greater, false),
                ("<", Ordering::Less, false),
            ] {
                if let Some((name, val)) = body.split_once(opstr)
                    && let Some(col) = find_column(table, name)
                {
                    let kind = table.columns[col].kind;
                    let num_kind = if kind == ColumnKind::Text {
                        ColumnKind::Number
                    } else {
                        kind
                    };
                    if let SortKey::Num(value) = SortKey::of(num_kind, val) {
                        return Term::Compare {
                            col,
                            op,
                            or_equal: eq,
                            value,
                        };
                    }
                }
            }
            if let Some((name, val)) = body.split_once([':', '='])
                && !val.is_empty()
                && let Some(col) = find_column(table, name)
            {
                return Term::Contains {
                    col: Some(col),
                    text: val.to_lowercase(),
                    negate,
                };
            }
            Term::Contains {
                col: None,
                text: body.to_lowercase(),
                negate,
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Column, Row, TableKind};

    fn table() -> Table {
        let rows = [
            ["root", "1", "0.0", "1.2M", "/sbin/launchd"],
            ["jo", "500", "12.5", "300M", "Google Chrome Helper"],
            ["jo", "42", "3.1", "", "zsh"],
            ["_www", "77", "0.4", "2G", "nginx: worker"],
        ];
        Table::build(
            TableKind::Ps,
            ["USER", "PID", "%CPU", "RSS", "COMMAND"]
                .iter()
                .map(|n| Column::new(*n, ColumnKind::Text))
                .collect(),
            rows.iter()
                .map(|r| Row {
                    cells: r.iter().map(|s| s.to_string()).collect(),
                })
                .collect(),
        )
    }

    #[test]
    fn sort_cycle() {
        let t = table();
        let mut v = TableView::new(&t);
        assert_eq!(v.rows(), [0, 1, 2, 3]);
        v.toggle_sort(&t, 2); // %CPU: biggest first
        assert_eq!(v.rows(), [1, 2, 3, 0]);
        v.toggle_sort(&t, 2);
        assert_eq!(v.rows(), [0, 3, 2, 1]);
        v.toggle_sort(&t, 2);
        assert_eq!(v.rows(), [0, 1, 2, 3]);
        v.toggle_sort(&t, 0); // USER A→Z
        assert_eq!(v.rows(), [3, 1, 2, 0]);
    }

    #[test]
    fn sizes_sort_with_empties_last() {
        let t = table();
        assert_eq!(t.columns[3].kind, ColumnKind::Size);
        let mut v = TableView::new(&t);
        v.toggle_sort(&t, 3);
        assert_eq!(v.rows(), [3, 1, 0, 2]);
        v.toggle_sort(&t, 3);
        assert_eq!(v.rows(), [0, 1, 3, 2]);
    }

    #[test]
    fn filters() {
        let t = table();
        let mut v = TableView::new(&t);
        let mut check = |f: &str, want: &[usize]| {
            v.set_filter(&t, f);
            assert_eq!(v.rows(), want, "filter {f:?}");
        };
        check("CHROME", &[1]);
        check("user:jo", &[1, 2]);
        check("user=jo -zsh", &[1]);
        check("%cpu>3", &[1, 2]);
        check("%c>=3.1", &[1, 2]);
        check("pid<50", &[0, 2]);
        check("rss>1G", &[3]);
        check("\"chrome helper\"", &[1]);
        check("!jo", &[0, 3]);
        check("nosuchthing", &[]);
        check("", &[0, 1, 2, 3]);
        // Unknown column: plain text search for the whole term.
        check("bogus:1", &[]);
    }

    #[test]
    fn sort_and_filter_together() {
        let t = table();
        let mut v = TableView::new(&t);
        v.set_filter(&t, "jo");
        v.toggle_sort(&t, 1);
        assert_eq!(v.rows(), [1, 2]);
        v.set_filter(&t, "");
        assert_eq!(v.rows(), [1, 3, 2, 0]);
    }
}
