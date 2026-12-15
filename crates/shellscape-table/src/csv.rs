//! CSV / TSV (RFC 4180 quoting, `""` escapes, newlines inside quotes).

use crate::{Column, ColumnKind, Row, Table, TableKind};

/// Split into records. Returns `None` on an unterminated quote.
fn records(text: &str, delim: char) -> Option<Vec<Vec<String>>> {
    let mut out = Vec::new();
    let mut rec = Vec::new();
    let mut field = String::new();
    let mut quoted = false;
    let mut chars = text.chars().peekable();
    let mut at_field_start = true;
    while let Some(c) = chars.next() {
        if quoted {
            if c == '"' {
                if chars.peek() == Some(&'"') {
                    field.push('"');
                    chars.next();
                } else {
                    quoted = false;
                }
            } else {
                field.push(c);
            }
            continue;
        }
        match c {
            '"' if at_field_start => {
                quoted = true;
                at_field_start = false;
            }
            c if c == delim => {
                rec.push(std::mem::take(&mut field));
                at_field_start = true;
            }
            '\r' => {}
            '\n' => {
                rec.push(std::mem::take(&mut field));
                if !(rec.len() == 1 && rec[0].is_empty()) {
                    out.push(std::mem::take(&mut rec));
                }
                rec.clear();
                at_field_start = true;
            }
            c => {
                field.push(c);
                at_field_start = false;
            }
        }
    }
    if quoted {
        return None;
    }
    if !field.is_empty() || !rec.is_empty() {
        rec.push(field);
        out.push(rec);
    }
    Some(out)
}

fn build(recs: Vec<Vec<String>>, delim: char) -> Option<Table> {
    let (header, body) = recs.split_first()?;
    if body.is_empty() {
        return None;
    }
    let columns: Vec<Column> = header
        .iter()
        .enumerate()
        .map(|(i, h)| {
            let h = h.trim();
            Column::new(
                if h.is_empty() {
                    format!("{}", i + 1)
                } else {
                    h.to_string()
                },
                ColumnKind::Text,
            )
        })
        .collect();
    let rows = body
        .iter()
        .map(|r| Row {
            cells: r.iter().map(|c| c.trim().to_string()).collect(),
        })
        .collect();
    let kind = if delim == '\t' {
        TableKind::Tsv
    } else {
        TableKind::Csv
    };
    Some(Table::build(kind, columns, rows))
}

/// Parse with a known delimiter (the command named a `.csv`/`.tsv` file),
/// or the best of `,` `\t` `;` `|`.
pub(crate) fn parse(text: &str, delim: Option<char>) -> Option<Table> {
    match delim {
        Some(d) => build(records(text, d)?, d),
        None => sniff_inner(text, 2),
    }
}

/// Unprompted detection: stricter, since prose has commas too. Needs a
/// header plus 2+ rows, the same field count (2+) on every line, and a
/// header of distinct, short, non-numeric names.
pub(crate) fn sniff(text: &str) -> Option<Table> {
    sniff_inner(text, 3)
}

fn sniff_inner(text: &str, min_records: usize) -> Option<Table> {
    for d in [',', '\t', ';', '|'] {
        let Some(recs) = records(text, d) else {
            continue;
        };
        let n = recs.first()?.len();
        if n < 2 || recs.len() < min_records || recs.iter().any(|r| r.len() != n) {
            continue;
        }
        let header = &recs[0];
        let mut seen = std::collections::HashSet::new();
        let ok = header.iter().all(|h| {
            let h = h.trim();
            !h.is_empty()
                && h.chars().count() <= 40
                && crate::value::parse_number(h).is_none()
                && seen.insert(h.to_lowercase())
        });
        // Prose separated by `, ` would have a leading space in each field.
        let spaced = recs
            .iter()
            .flat_map(|r| r.iter().skip(1))
            .filter(|f| f.starts_with(' ') && !f.trim().is_empty())
            .count();
        if ok && spaced * 2 <= (recs.len() * (n - 1)) {
            return build(recs, d);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quoting() {
        let r = records("a,\"b,c\",\"say \"\"hi\"\"\"\n1,\"two\nlines\",3\n", ',').unwrap();
        assert_eq!(r[0], ["a", "b,c", "say \"hi\""]);
        assert_eq!(r[1], ["1", "two\nlines", "3"]);
        assert!(records("a,\"open", ',').is_none());
    }

    #[test]
    fn crlf_and_blank_lines() {
        let r = records("a,b\r\n\r\n1,2\r\n", ',').unwrap();
        assert_eq!(r, [vec!["a", "b"], vec!["1", "2"]]);
    }

    #[test]
    fn sniffing() {
        let t = sniff("name,age,city\nann,31,Oslo\nbob,4,Rome\n").unwrap();
        assert_eq!(t.kind, TableKind::Csv);
        assert_eq!(t.columns[1].kind, ColumnKind::Number);
        let t = sniff("a\tb\n1\t2\n3\t4\n").unwrap();
        assert_eq!(t.kind, TableKind::Tsv);
        // Prose with commas.
        assert!(sniff("Well, yes.\nNo, never.\nMaybe, later.\n").is_none());
        // Too short to be sure.
        assert!(sniff("a,b\n1,2\n").is_none());
        // Ragged.
        assert!(sniff("a,b\n1,2,3\n4,5\n").is_none());
    }

    #[test]
    fn explicit_delimiter() {
        let t = parse("x;y\n1;2\n", Some(';')).unwrap();
        assert_eq!(t.cell(0, 1), "2");
        assert!(parse("only a header\n", Some(',')).is_none());
    }
}
