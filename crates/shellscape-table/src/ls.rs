//! `ls` output: long listings and plain name grids.

use crate::{Column, ColumnKind, Row, Table, TableKind};
use unicode_width::UnicodeWidthChar;

/// Column order of a long listing.
pub const NAME: usize = 0;
pub const TYPE: usize = 1;
pub const SIZE: usize = 2;
pub const MODIFIED: usize = 3;
pub const PERMISSIONS: usize = 4;
pub const OWNER: usize = 5;
pub const GROUP: usize = 6;
pub const LINKS: usize = 7;
pub const TARGET: usize = 8;

fn is_mode(t: &str) -> bool {
    let b = t.as_bytes();
    (10..=11).contains(&b.len())
        && b"-dlcbpsDn".contains(&b[0])
        && b[1..10].iter().all(|c| b"rwxsStTl-".contains(c))
        && b.get(10).is_none_or(|c| b"@+.".contains(c))
}

fn type_of(mode: &str) -> &'static str {
    match mode.as_bytes()[0] {
        b'd' => "dir",
        b'l' => "link",
        b'-' => "file",
        b'c' | b'b' => "device",
        b'p' => "pipe",
        b's' => "socket",
        _ => "other",
    }
}

/// Words with their byte offsets.
fn tokens(line: &str) -> Vec<(usize, &str)> {
    let mut out = Vec::new();
    let mut start = None;
    for (i, c) in line.char_indices() {
        match (c.is_whitespace(), start) {
            (false, None) => start = Some(i),
            (true, Some(s)) => {
                out.push((s, &line[s..i]));
                start = None;
            }
            _ => {}
        }
    }
    if let Some(s) = start {
        out.push((s, &line[s..]));
    }
    out
}

fn is_time(t: &str) -> bool {
    let mut it = t.split(':');
    it.next()
        .is_some_and(|h| h.len() <= 2 && h.parse::<u8>().is_ok())
        && it
            .next()
            .is_some_and(|m| m.len() == 2 && m.parse::<u8>().is_ok())
}

/// One entry line → cells, or `None` if it isn't one.
fn parse_entry(line: &str) -> Option<Vec<String>> {
    let tk = tokens(line);
    if tk.len() < 7 || !is_mode(tk[0].1) {
        return None;
    }
    tk[1].1.parse::<u64>().ok()?;
    let mut i = 2;
    let owner = tk[i].1;
    i += 1;
    // Group is missing with `-o`/`-G` style listings: the next token is
    // then already the size.
    let group = if looks_size(tk[i].1) && !looks_size(tk[i + 1].1) {
        ""
    } else {
        i += 1;
        tk[i - 1].1
    };
    // Size, or `major, minor` for devices.
    let mut size = tk.get(i)?.1.to_string();
    i += 1;
    if size.ends_with(',') {
        size.push(' ');
        size.push_str(tk.get(i)?.1);
        i += 1;
    } else if !looks_size(&size) {
        return None;
    }
    // Date: `2025-12-15 21:34[:56.1 +0800]` or three words.
    let date_start = i;
    let first = tk.get(i)?.1;
    if first.len() == 10 && first.as_bytes()[4] == b'-' {
        i += 1;
        if tk.get(i).is_some_and(|t| t.1.contains(':')) {
            i += 1;
        }
        if tk
            .get(i)
            .is_some_and(|t| t.1.len() == 5 && t.1.starts_with(['+', '-']))
        {
            i += 1;
        }
    } else {
        let third = tk.get(i + 2)?.1;
        if !(is_time(third) || third.len() == 4 && third.parse::<u16>().is_ok()) {
            return None;
        }
        i += 3;
    }
    let (name_at, _) = *tk.get(i)?;
    let date = tk[date_start..i]
        .iter()
        .map(|t| t.1)
        .collect::<Vec<_>>()
        .join(" ");
    let mut name = line[name_at..].trim_end().to_string();
    let mode = tk[0].1;
    let mut target = String::new();
    if mode.starts_with('l')
        && let Some((n, t)) = name.split_once(" -> ")
    {
        target = unquote(t);
        name = n.to_string();
    }
    let name = unquote(&name);
    let mut cells = vec![String::new(); 9];
    cells[NAME] = name;
    cells[TYPE] = type_of(mode).to_string();
    cells[SIZE] = size;
    cells[MODIFIED] = date;
    cells[PERMISSIONS] = mode.to_string();
    cells[OWNER] = owner.to_string();
    cells[GROUP] = group.to_string();
    cells[LINKS] = tk[1].1.to_string();
    cells[TARGET] = target;
    Some(cells)
}

/// GNU `ls` quotes names when writing to a terminal
/// (`QUOTING_STYLE=shell-escape`): `'my dir'`, `'it'\''s'`,
/// `$'\344\270\255'` (non-UTF-8 locale). Undo that; leave anything that
/// isn't cleanly quoted as it is.
pub(crate) fn unquote(name: &str) -> String {
    if !name.starts_with(['\'', '"', '$']) && !name.contains("'$'") {
        return name.to_string();
    }
    let mut out: Vec<u8> = Vec::new();
    let b = name.as_bytes();
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'\'' => {
                let Some(end) = name[i + 1..].find('\'') else {
                    return name.to_string();
                };
                out.extend_from_slice(&b[i + 1..i + 1 + end]);
                i += end + 2;
            }
            b'"' => {
                let Some(end) = name[i + 1..].find('"') else {
                    return name.to_string();
                };
                out.extend_from_slice(&b[i + 1..i + 1 + end]);
                i += end + 2;
            }
            b'$' if b.get(i + 1) == Some(&b'\'') => {
                i += 2;
                loop {
                    match b.get(i) {
                        None => return name.to_string(),
                        Some(b'\'') => {
                            i += 1;
                            break;
                        }
                        Some(b'\\') => {
                            let rest = &b[i + 1..];
                            let (byte, used) = match rest.first() {
                                Some(b'n') => (b'\n', 1),
                                Some(b't') => (b'\t', 1),
                                Some(b'r') => (b'\r', 1),
                                Some(b'\\') => (b'\\', 1),
                                Some(b'\'') => (b'\'', 1),
                                Some(b'x') => {
                                    let hex: String =
                                        rest[1..].iter().take(2).map(|&c| c as char).collect();
                                    match u8::from_str_radix(&hex, 16) {
                                        Ok(v) if hex.len() == 2 => (v, 3),
                                        _ => return name.to_string(),
                                    }
                                }
                                Some(b'0'..=b'7') => {
                                    let oct: String = rest
                                        .iter()
                                        .take(3)
                                        .take_while(|c| (b'0'..=b'7').contains(c))
                                        .map(|&c| c as char)
                                        .collect();
                                    match u8::from_str_radix(&oct, 8) {
                                        Ok(v) => (v, oct.len()),
                                        Err(_) => return name.to_string(),
                                    }
                                }
                                _ => return name.to_string(),
                            };
                            out.push(byte);
                            i += 1 + used;
                        }
                        Some(&c) => {
                            out.push(c);
                            i += 1;
                        }
                    }
                }
            }
            b'\\' if i + 1 < b.len() => {
                out.push(b[i + 1]);
                i += 2;
            }
            c => {
                out.push(c);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn looks_size(t: &str) -> bool {
    crate::value::parse_size(t).is_some()
}

/// `ls -l` (any flags that keep the long format). Skips `total N`, blank
/// lines, `dir:` headings and indented extended-attribute lines; fails if
/// anything else doesn't parse, so non-listings are rejected.
pub(crate) fn parse_long(output: &str) -> Option<Table> {
    let mut rows = Vec::new();
    for line in output.lines() {
        let l = line.trim_end();
        // `-i` / `-s` put (right-aligned) inode / block counts first.
        let entry = l.trim_start_matches(|c: char| c.is_ascii_digit() || c == ' ');
        if is_mode(entry.split_whitespace().next().unwrap_or("")) {
            rows.push(Row {
                cells: parse_entry(entry)?,
            });
            continue;
        }
        let skip = l.is_empty()
            || l.starts_with(char::is_whitespace)
            || l.starts_with("total ")
            || l.starts_with("合计 ")
            || l.starts_with("总计 ")
            || l.ends_with(':');
        if !skip {
            return None;
        }
    }
    if rows.is_empty() {
        return None;
    }
    let mut columns = vec![
        Column::new("Name", ColumnKind::Text),
        Column::new("Type", ColumnKind::Text),
        Column::new("Size", ColumnKind::Size),
        Column::new("Modified", ColumnKind::Time),
        Column::new("Permissions", ColumnKind::Text),
        Column::new("Owner", ColumnKind::Text),
        Column::new("Group", ColumnKind::Text),
        Column::new("Links", ColumnKind::Number),
        Column::new("Target", ColumnKind::Text),
    ];
    columns[MODIFIED].align_right = false;
    // Drop columns that are empty everywhere (group with -o, target).
    let keep: Vec<bool> = (0..columns.len())
        .map(|c| c <= TYPE || rows.iter().any(|r: &Row| !r.cells[c].is_empty()))
        .collect();
    let columns = columns
        .into_iter()
        .zip(&keep)
        .filter_map(|(c, k)| k.then_some(c))
        .collect();
    let rows = rows
        .into_iter()
        .map(|r| Row {
            cells: r
                .cells
                .into_iter()
                .zip(&keep)
                .filter_map(|(c, k)| k.then_some(c))
                .collect(),
        })
        .collect();
    Some(Table {
        truncated: false,
        kind: TableKind::LsLong,
        columns,
        rows,
        source: Default::default(),
    })
}

/// Plain `ls`: names in a grid (columns found by alignment) or one per
/// line. `-F` / `-p` markers (`/`, `*`, `@`, `|`, `=`) become a type.
pub(crate) fn parse_names(output: &str) -> Option<Table> {
    let lines: Vec<&str> = output
        .lines()
        .map(str::trim_end)
        .filter(|l| !l.is_empty())
        .collect();
    if lines.is_empty()
        || lines
            .iter()
            .any(|l| l.ends_with(':') || l.starts_with("ls: "))
    {
        return None;
    }
    let grids: Vec<Vec<(usize, char)>> = lines
        .iter()
        .map(|l| {
            let mut col = 0;
            l.chars()
                .map(|c| {
                    let at = col;
                    col += c.width().unwrap_or(0);
                    (at, c)
                })
                .collect()
        })
        .collect();
    let char_at =
        |g: &Vec<(usize, char)>, col: usize| g.iter().find(|(a, _)| *a == col).map(|x| x.1);
    // Candidate column starts: a non-space after a space in some line; keep
    // those where every line long enough agrees.
    let widest = grids.iter().max_by_key(|g| g.len())?;
    // (column, agrees with every line, evidence beyond a lone space)
    let mut candidates: Vec<(usize, bool, bool)> = Vec::new();
    for w in widest.windows(2) {
        let (prev, cur) = (w[0], w[1]);
        if prev.1 != ' ' || cur.1 == ' ' {
            continue;
        }
        let col = cur.0;
        let agrees = grids.iter().all(|g| {
            let width = g
                .last()
                .map(|(a, c)| a + c.width().unwrap_or(1))
                .unwrap_or(0);
            width <= col
                || char_at(g, col).is_some_and(|c| c != ' ')
                    && g.iter().any(|(a, c)| *a + 1 == col && *c == ' ')
        });
        // Evidence beyond one name with a space in it: content at this
        // column in two lines, or a 2+ space gap before it somewhere.
        let filled = grids
            .iter()
            .filter(|g| char_at(g, col).is_some_and(|c| c != ' '))
            .count();
        let gap2 = grids.iter().any(|g| {
            char_at(g, col - 1) == Some(' ') && col >= 2 && char_at(g, col - 2) == Some(' ')
        });
        candidates.push((col, agrees, filled >= 2 || gap2));
    }
    // BSD/macOS `ls` pads with tabs, so on a single line a name that
    // nearly fills its tab stop is followed by just one space. Trust a
    // 1-space gap there when it lands on a tab stop and every clear gap
    // does too.
    let tab_layout = grids.len() == 1
        && candidates.iter().any(|c| c.2)
        && candidates.iter().filter(|c| c.2).all(|c| c.0 % 8 == 0);
    let mut starts: Vec<usize> = vec![0];
    for (col, agrees, evidence) in candidates {
        if agrees && (evidence || tab_layout && col % 8 == 0) {
            starts.push(col);
        }
    }
    let mut names = Vec::new();
    for g in &grids {
        for (i, &s) in starts.iter().enumerate() {
            let end = starts.get(i + 1).copied().unwrap_or(usize::MAX);
            let n: String = g
                .iter()
                .filter(|(a, _)| *a >= s && *a < end)
                .map(|x| x.1)
                .collect();
            let n = n.trim();
            if !n.is_empty() {
                names.push(unquote(n));
            }
        }
    }
    // Grids are column-major: reading row by row scrambles the order, so
    // sort by name (what ls did anyway).
    names.sort_by(|a, b| crate::value::natural_cmp(&a.to_lowercase(), &b.to_lowercase()));
    let classify = |n: &str| -> (String, &'static str) {
        for (suffix, ty) in [
            ("/", "dir"),
            ("@", "link"),
            ("*", "exec"),
            ("|", "pipe"),
            ("=", "socket"),
        ] {
            if let Some(base) = n.strip_suffix(suffix).filter(|b| !b.is_empty()) {
                return (base.to_string(), ty);
            }
        }
        (n.to_string(), "")
    };
    let typed = names.iter().any(|n| n.ends_with('/'));
    let rows: Vec<Row> = names
        .iter()
        .map(|n| {
            if typed {
                let (base, ty) = classify(n);
                Row {
                    cells: vec![base, if ty.is_empty() { "file" } else { ty }.into()],
                }
            } else {
                Row {
                    cells: vec![n.clone()],
                }
            }
        })
        .collect();
    let mut columns = vec![Column::new("Name", ColumnKind::Text)];
    if typed {
        columns.push(Column::new("Type", ColumnKind::Text));
    }
    Some(Table {
        truncated: false,
        kind: TableKind::Ls,
        columns,
        rows,
        source: Default::default(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const GNU: &str = "total 24\n\
drwxr-xr-x  2 jo staff  4096 Dec 15 21:34 src\n\
-rw-r--r--  1 jo staff 12034 Jan  2  2025 Cargo.lock\n\
-rwxr-xr-x  1 jo staff   880 Dec  1 09:05 my script.sh\n\
lrwxrwxrwx  1 jo staff     7 Dec 14 10:00 latest -> v1.2.3\n\
crw-rw-rw-  1 root wheel 3, 2 Dec 15 21:00 null\n";

    #[test]
    fn long_gnu() {
        let t = parse_long(GNU).unwrap();
        assert_eq!(t.rows.len(), 5);
        assert_eq!(t.cell(0, NAME), "src");
        assert_eq!(t.cell(0, TYPE), "dir");
        assert_eq!(t.cell(2, NAME), "my script.sh");
        assert_eq!(t.cell(3, NAME), "latest");
        assert_eq!(t.cell(3, TARGET), "v1.2.3");
        assert_eq!(t.cell(4, SIZE), "3, 2");
        assert_eq!(t.cell(1, MODIFIED), "Jan 2 2025");
        assert_eq!(t.cell(4, OWNER), "root");
    }

    #[test]
    fn long_macos_human_and_xattr() {
        let out = "total 16\n\
drwxr-xr-x@ 12 jo  staff   384B Dec 15 21:34 Desktop\n\
-rw-r--r--+  1 jo  staff   1.2K Dec 15 21:34 中文 文件.txt\n";
        let t = parse_long(out).unwrap();
        assert_eq!(t.cell(1, NAME), "中文 文件.txt");
        assert_eq!(t.cell(0, SIZE), "384B");
        assert_eq!(t.columns.len(), 8); // no symlink target column
    }

    #[test]
    fn long_iso_and_inode() {
        let out = "  34 -rw-r--r-- 1 jo jo 10 2025-12-15 21:34 a.txt\n\
5678 -rw-r--r-- 1 jo jo 20 2025-12-16 08:00 b.txt\n";
        let t = parse_long(out).unwrap();
        assert_eq!(t.cell(0, MODIFIED), "2025-12-15 21:34");
        assert_eq!(t.cell(1, NAME), "b.txt");
    }

    #[test]
    fn long_no_group() {
        let out = "-rw-r--r-- 1 jo 10 Dec 15 21:34 a\n";
        let t = parse_long(out).unwrap();
        assert_eq!(t.cell(0, NAME), "a");
        assert_eq!(t.column("Group"), None);
    }

    #[test]
    fn long_multiple_dirs() {
        let out = "a:\ntotal 0\n-rw-r--r-- 1 jo jo 0 Dec 15 21:34 x\n\nb:\ntotal 0\n-rw-r--r-- 1 jo jo 0 Dec 15 21:34 y\n";
        assert_eq!(parse_long(out).unwrap().rows.len(), 2);
    }

    #[test]
    fn long_rejects_other_text() {
        assert!(parse_long("hello\n").is_none());
        assert!(parse_long("drwxr-xr-x is a mode string\n").is_none());
    }

    #[test]
    fn names_grid() {
        // Column-major grid as `ls` prints it, with a name containing a space.
        let out = "Cargo.lock    docs          src\n\
Cargo.toml    my notes.md   target\n\
README.md     scripts\n";
        let t = parse_names(out).unwrap();
        let names: Vec<&str> = (0..t.rows.len()).map(|r| t.cell(r, 0)).collect();
        assert_eq!(
            names,
            [
                "Cargo.lock",
                "Cargo.toml",
                "docs",
                "my notes.md",
                "README.md",
                "scripts",
                "src",
                "target"
            ]
        );
    }

    #[test]
    fn names_classified_and_one_line() {
        let t = parse_names("bin/  run.sh*  link@  notes.txt\n").unwrap();
        assert_eq!(t.rows.len(), 4);
        assert_eq!(t.cell(0, 0), "bin");
        assert_eq!(t.cell(0, 1), "dir");
        assert_eq!(t.cell(1, 0), "link");
        assert_eq!(t.cell(1, 1), "link");
        assert_eq!(t.cell(2, 1), "file");
        let t = parse_names("a\nb c\n").unwrap();
        assert_eq!(t.cell(1, 0), "b c");
    }

    #[test]
    fn gnu_quoting() {
        assert_eq!(unquote("'my dir'"), "my dir");
        assert_eq!(unquote(r"'it'\''s'"), "it's");
        assert_eq!(
            unquote(r"''$'\344\270\255\346\226\207'' 文件.md'"),
            "中文 文件.md"
        );
        assert_eq!(unquote(r"$'a\nb'"), "a\nb");
        assert_eq!(unquote("plain.txt"), "plain.txt");
        assert_eq!(unquote("'unterminated"), "'unterminated");
        let out = "-rw-r--r-- 1 jo jo 3 Dec 15 21:55 'my file.txt'\n\
lrwxrwxrwx 1 jo jo 3 Dec 15 21:55 'a link' -> 'the target'\n";
        let t = parse_long(out).unwrap();
        assert_eq!(t.cell(0, NAME), "my file.txt");
        assert_eq!(t.cell(1, NAME), "a link");
        assert_eq!(t.cell(1, TARGET), "the target");
        let t = parse_names("'my dir'   src\n").unwrap();
        assert_eq!(t.cell(0, 0), "my dir");
    }

    #[test]
    fn names_bsd_tab_stops() {
        // `ls` on macOS: "abcdefg\tDesktop\t\tmy notes" expanded by the terminal.
        let t = parse_names("abcdefg Desktop         my notes\n").unwrap();
        let names: Vec<&str> = (0..t.rows.len()).map(|r| t.cell(r, 0)).collect();
        assert_eq!(names, ["abcdefg", "Desktop", "my notes"]);
        // GNU single line, two spaces: a name with a space stays whole.
        let t = parse_names("a b  cd\n").unwrap();
        assert_eq!(t.cell(0, 0), "a b");
        // Multi-line BSD grid where the longest name leaves one space.
        let out = "abcdefghijklmno Library\nDesktop         Movies\n";
        let t = parse_names(out).unwrap();
        assert_eq!(t.rows.len(), 4);
    }

    #[test]
    fn names_rejects_errors() {
        assert!(parse_names("ls: x: No such file or directory\n").is_none());
    }
}
