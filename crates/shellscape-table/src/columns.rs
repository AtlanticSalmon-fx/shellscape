//! Column-oriented tool output with a header line.
//!
//! Two layouts cover most tools:
//!
//! * **aligned** (`docker ps`, `kubectl get`): header names are separated
//!   by two or more spaces and may contain single spaces (`CONTAINER ID`);
//!   every value starts at its header's column. Values may contain spaces.
//! * **whitespace** (`ps`, `df`): header names are single words; values are
//!   separated by any whitespace (numbers are often right-aligned) and only
//!   the last column may contain spaces.

use crate::{Column, ColumnKind, Row, Table, TableKind};
use unicode_width::UnicodeWidthChar;

/// A line as display cells: `(display column, char)` for every char.
fn cells(line: &str) -> Vec<(usize, char)> {
    let mut col = 0;
    line.chars()
        .map(|c| {
            let at = col;
            col += c.width().unwrap_or(0);
            (at, c)
        })
        .collect()
}

fn lines(output: &str) -> Vec<&str> {
    output
        .lines()
        .map(|l| l.trim_end())
        .filter(|l| !l.is_empty())
        .collect()
}

/// Header words separated by 2+ spaces: `(start display col, name)`.
fn aligned_header(line: &str) -> Vec<(usize, String)> {
    let cs = cells(line);
    let mut out: Vec<(usize, String)> = Vec::new();
    let mut i = 0;
    while i < cs.len() {
        if cs[i].1 == ' ' {
            i += 1;
            continue;
        }
        let start = cs[i].0;
        let mut name = String::new();
        while i < cs.len() {
            let single_space = cs[i].1 == ' ' && cs.get(i + 1).is_some_and(|n| n.1 != ' ');
            if cs[i].1 != ' ' || single_space {
                name.push(cs[i].1);
                i += 1;
            } else {
                break;
            }
        }
        out.push((start, name));
    }
    out
}

/// A plausible header: 2+ names, mostly letters, no name repeated, and at
/// least one name that is not a number (so data rows aren't headers).
fn plausible_header(names: &[String]) -> bool {
    if names.len() < 2 {
        return false;
    }
    let mut seen = std::collections::HashSet::new();
    names.iter().all(|n| seen.insert(n.to_lowercase()))
        && names.iter().all(|n| {
            n.chars().count() <= 40
                && n.chars().any(|c| c.is_alphabetic())
                && n.chars()
                    .all(|c| c.is_alphanumeric() || " %_-./#():?".contains(c))
        })
}

/// Slice a row by display columns `[starts[i], starts[i+1])`, nudging a
/// boundary right when it would cut a word in half (a value wider than its
/// column pushes the rest along).
fn slice_row(line: &str, starts: &[usize]) -> Vec<String> {
    let cs = cells(line);
    let mut out = vec![String::new(); starts.len()];
    let mut col_idx = 0;
    let mut prev_space = true;
    for (at, c) in cs {
        while col_idx + 1 < starts.len() && at >= starts[col_idx + 1] && (prev_space || c == ' ') {
            col_idx += 1;
        }
        out[col_idx].push(c);
        prev_space = c == ' ';
    }
    out.into_iter().map(|s| s.trim().to_string()).collect()
}

pub(crate) fn parse_aligned(output: &str, kind: TableKind) -> Option<Table> {
    let ls = lines(output);
    let (header, body) = ls.split_first()?;
    let head = aligned_header(header);
    let names: Vec<String> = head.iter().map(|(_, n)| n.clone()).collect();
    if !plausible_header(&names) || header.trim_start() != *header {
        return None;
    }
    let starts: Vec<usize> = head.iter().map(|(s, _)| *s).collect();
    let rows: Vec<Row> = body
        .iter()
        .map(|l| Row {
            cells: slice_row(l, &starts),
        })
        .collect();
    // Reject when most rows don't line up with the header at all.
    let misaligned = body
        .iter()
        .filter(|l| {
            let cs = cells(l);
            starts[1..].iter().any(|&s| {
                cs.iter()
                    .position(|(at, _)| *at == s)
                    .is_some_and(|i| i > 0 && cs[i - 1].1 != ' ' && cs[i].1 != ' ')
            })
        })
        .count();
    if misaligned * 2 > body.len() {
        return None;
    }
    let columns = names
        .into_iter()
        .map(|n| Column::new(n, ColumnKind::Text))
        .collect();
    Some(Table::build(kind, columns, rows))
}

/// Header names that are two words in practice.
const TWO_WORD: &[(&str, &str)] = &[
    ("Mounted", "on"),
    ("IMAGE", "ID"),
    ("CONTAINER", "ID"),
    ("Local", "Address"),
    ("Foreign", "Address"),
    ("Local", "Address:Port"),
    ("Peer", "Address:Port"),
    ("PID/Program", "name"),
];

pub(crate) fn parse_whitespace(output: &str, kind: TableKind) -> Option<Table> {
    let ls = lines(output);
    let (header, body) = ls.split_first()?;
    let mut names: Vec<String> = Vec::new();
    for w in header.split_whitespace() {
        if let Some(prev) = names.last_mut()
            && TWO_WORD.iter().any(|(a, b)| prev == a && w == *b)
        {
            prev.push(' ');
            prev.push_str(w);
            continue;
        }
        names.push(w.to_string());
    }
    if !plausible_header(&names) {
        return None;
    }
    // `free`: an indented header over rows that start with a label.
    if header.starts_with(char::is_whitespace)
        && body
            .first()
            .is_some_and(|r| r.split_whitespace().count() == names.len() + 1)
    {
        names.insert(0, String::new());
    }
    let n = names.len();
    let mut rows = Vec::with_capacity(body.len());
    for l in body {
        let cells = split_n(l, n);
        // Allow missing trailing values, but not a row that is mostly empty.
        if cells.len() * 2 < n {
            return None;
        }
        rows.push(Row { cells });
    }
    let columns = names
        .into_iter()
        .map(|n| Column::new(n, ColumnKind::Text))
        .collect();
    Some(Table::build(kind, columns, rows))
}

/// Words of a line with their display-column spans `[start, end)` and
/// byte offset.
fn word_spans(line: &str) -> Vec<(usize, usize, usize, &str)> {
    let mut out = Vec::new();
    let mut col = 0;
    let mut start: Option<(usize, usize)> = None;
    for (i, c) in line.char_indices() {
        let w = c.width().unwrap_or(0);
        match (c.is_whitespace(), start) {
            (false, None) => start = Some((col, i)),
            (true, Some((sc, si))) => {
                out.push((sc, col, si, &line[si..i]));
                start = None;
            }
            _ => {}
        }
        col += w;
    }
    if let Some((sc, si)) = start {
        out.push((sc, col, si, &line[si..]));
    }
    out
}

/// Tables whose values line up under their headers in either direction
/// (`lsof`, `netstat`, `ss`): every word goes to the header it overlaps
/// (or is nearest to), never left of the previous word's column; the last
/// column takes the rest of the line. Lines before the header (a title
/// like `Active Internet connections`) are skipped up to the first line
/// `is_header` accepts; the body ends at a line `is_end` accepts.
pub(crate) fn parse_spans(
    output: &str,
    kind: TableKind,
    is_header: impl Fn(&str) -> bool,
    is_end: impl Fn(&str) -> bool,
) -> Option<Table> {
    let ls = lines(output);
    let at = ls.iter().take(4).position(|l| is_header(l))?;
    let header = ls[at];
    let mut heads: Vec<(usize, usize, String)> = Vec::new();
    for (s, e, _, w) in word_spans(header) {
        if let Some(prev) = heads.last_mut()
            && TWO_WORD.iter().any(|(a, b)| prev.2 == *a && w == *b)
        {
            prev.1 = e;
            prev.2.push(' ');
            prev.2.push_str(w);
            continue;
        }
        heads.push((s, e, w.to_string()));
    }
    let names: Vec<String> = heads.iter().map(|h| h.2.clone()).collect();
    if !plausible_header(&names) {
        return None;
    }
    let n = heads.len();
    let mut rows = Vec::new();
    for line in &ls[at + 1..] {
        if is_end(line) {
            break;
        }
        let mut cells = vec![String::new(); n];
        let mut min_col = 0;
        for (s, e, byte, w) in word_spans(line) {
            let dist = |h: &(usize, usize, String)| {
                if s < h.1 && e > h.0 {
                    0
                } else if e <= h.0 {
                    h.0 - e + 1
                } else {
                    s - h.1 + 1
                }
            };
            let col = (min_col..n)
                .min_by_key(|&c| (dist(&heads[c]), c))
                .unwrap_or(n - 1);
            if col == n - 1 {
                cells[col] = line[byte..].trim().to_string();
                break;
            }
            let cell = &mut cells[col];
            if !cell.is_empty() {
                cell.push(' ');
            }
            cell.push_str(w);
            min_col = col;
        }
        rows.push(Row { cells });
    }
    if rows.is_empty() {
        return None;
    }
    let columns = names
        .into_iter()
        .map(|n| Column::new(n, ColumnKind::Text))
        .collect();
    Some(Table::build(kind, columns, rows))
}

/// Split on whitespace into at most `n` fields; the last keeps its spaces.
fn split_n(line: &str, n: usize) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = line.trim();
    while !rest.is_empty() {
        if out.len() + 1 == n {
            out.push(rest.to_string());
            break;
        }
        let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
        out.push(rest[..end].to_string());
        rest = rest[end..].trim_start();
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn header_split() {
        let h = aligned_header("CONTAINER ID   IMAGE     NAMES");
        assert_eq!(
            h,
            [
                (0, "CONTAINER ID".into()),
                (15, "IMAGE".into()),
                (25, "NAMES".into())
            ]
        );
    }

    #[test]
    fn slice_with_overflow_and_cjk() {
        assert_eq!(slice_row("ab    cd", &[0, 6]), ["ab", "cd"]);
        // A value running past the next start keeps going until a space.
        assert_eq!(slice_row("abcdefgh x", &[0, 6]), ["abcdefgh", "x"]);
        // Wide chars count two columns.
        assert_eq!(slice_row("中文  x", &[0, 6]), ["中文", "x"]);
        assert_eq!(slice_row("short", &[0, 6, 9]), ["short", "", ""]);
    }

    #[test]
    fn split_last_greedy() {
        assert_eq!(split_n("a  b c d", 3), ["a", "b", "c d"]);
        assert_eq!(split_n("a", 3), ["a"]);
    }

    #[test]
    fn df_two_word_header() {
        let out = "Filesystem     Size   Used  Avail Capacity  Mounted on\n\
                   /dev/disk3s1  460Gi   10Gi  300Gi     4%    /\n\
                   devfs         215Ki  215Ki    0Bi   100%    /dev\n";
        let t = parse_whitespace(out, TableKind::Columns).unwrap();
        assert_eq!(t.columns.last().unwrap().name, "Mounted on");
        assert_eq!(t.cell(0, 5), "/");
        assert_eq!(t.columns[1].kind, ColumnKind::Size);
        assert_eq!(t.columns[4].kind, ColumnKind::Number);
    }

    #[test]
    fn free_row_labels() {
        let out = "               total        used        free      shared  buff/cache   available\n\
                   Mem:           15Gi       4.1Gi       8.0Gi       1.0Mi       3.5Gi        11Gi\n\
                   Swap:         2.0Gi          0B       2.0Gi\n";
        let t = parse_whitespace(out, TableKind::Columns).unwrap();
        assert_eq!(t.columns.len(), 7);
        assert_eq!(t.cell(1, 0), "Swap:");
        assert_eq!(t.cell(1, 2), "0B");
        assert_eq!(t.cell(1, 4), "");
        assert_eq!(t.columns[1].kind, ColumnKind::Size);
    }

    #[test]
    fn lsof_spans() {
        let out = "COMMAND   PID USER   FD   TYPE DEVICE SIZE/OFF NODE NAME\n\
rclone-fi 366 root    7u  IPv4  11126      0t0  TCP 192.0.2.2:45110->api.example.com:https (ESTABLISHED)\n\
claude    416 root   10u  IPv4    205      0t0  TCP localhost:44097 (LISTEN)\n\
sleep    9433 root  cwd    DIR  254,0     4096 1237 /tmp/tt/my dir\n\
kernel_ta   0 root  txt    REG    1,4             2 /mach_kernel\n";
        let t = parse_spans(
            out,
            TableKind::Lsof,
            |l| l.starts_with("COMMAND"),
            |_| false,
        )
        .unwrap();
        assert_eq!(t.columns.len(), 9);
        assert_eq!(
            t.cell(0, 8),
            "192.0.2.2:45110->api.example.com:https (ESTABLISHED)"
        );
        assert_eq!(t.cell(1, 3), "10u");
        assert_eq!(t.cell(2, 1), "9433");
        assert_eq!(t.cell(2, 5), "254,0");
        assert_eq!(t.cell(2, 8), "/tmp/tt/my dir");
        // Empty SIZE/OFF stays empty; the rest keeps its columns.
        assert_eq!(t.cell(3, 6), "");
        assert_eq!(t.cell(3, 7), "2");
        assert_eq!(t.cell(3, 8), "/mach_kernel");
        assert_eq!(t.columns[1].kind, ColumnKind::Number);
    }

    #[test]
    fn netstat_linux_and_mac() {
        let out = "Active Internet connections (only servers)\n\
Proto Recv-Q Send-Q Local Address           Foreign Address         State       PID/Program name\n\
tcp        0      0 127.0.0.53:53           0.0.0.0:*               LISTEN      600/systemd-resolve\n\
tcp6       0      0 :::80                   :::*                    LISTEN      1201/nginx: master\n\
Active UNIX domain sockets (only servers)\n\
Proto RefCnt Flags       Type       State         I-Node   Path\n";
        let t = parse_spans(
            out,
            TableKind::Sockets,
            |l| l.starts_with("Proto"),
            |l| l.starts_with("Active "),
        )
        .unwrap();
        assert_eq!(t.rows.len(), 2);
        assert_eq!(t.columns[3].name, "Local Address");
        assert_eq!(t.cell(1, 3), ":::80");
        assert_eq!(t.cell(1, 6), "1201/nginx: master");
        let mac = "Active Internet connections\n\
Proto Recv-Q Send-Q  Local Address          Foreign Address        (state)\n\
tcp4       0      0  192.168.1.5.52344      17.57.146.5.5223       ESTABLISHED\n\
udp4       0      0  *.5353                 *.*\n";
        let t = parse_spans(
            mac,
            TableKind::Sockets,
            |l| l.starts_with("Proto"),
            |l| l.starts_with("Active "),
        )
        .unwrap();
        assert_eq!(t.cell(0, 5), "ESTABLISHED");
        assert_eq!(t.cell(1, 4), "*.*");
        assert_eq!(t.cell(1, 5), "");
    }

    #[test]
    fn prose_is_not_a_header() {
        assert!(
            parse_whitespace("hello world\nfoo bar\n", TableKind::Columns)
                .is_some_and(|t| t.rows.len() == 1)
        );
        assert!(parse_whitespace("Hello, world!\nfoo\n", TableKind::Columns).is_none());
        assert!(parse_aligned("1  2\n3  4\n", TableKind::Columns).is_none());
    }
}
