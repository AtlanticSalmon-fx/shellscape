//! Cell values: kind inference and sort keys.

use crate::ColumnKind;
use std::cmp::Ordering;

/// A comparable form of a cell. Empty cells sort last in both directions
/// (handled by the view); numbers compare numerically; text compares
/// case-insensitively and "naturally" (`file2` < `file10`).
#[derive(Debug, Clone, PartialEq)]
pub enum SortKey {
    Empty,
    Num(f64),
    Text(String),
}

impl SortKey {
    pub fn of(kind: ColumnKind, text: &str) -> SortKey {
        let t = text.trim();
        if t.is_empty() || t == "-" || t == "<none>" {
            return SortKey::Empty;
        }
        let num = match kind {
            ColumnKind::Number => parse_number(t),
            ColumnKind::Size => parse_size(t),
            ColumnKind::Time => parse_ls_time(t),
            ColumnKind::Text => None,
        };
        match num {
            Some(n) => SortKey::Num(n),
            None => SortKey::Text(t.to_lowercase()),
        }
    }

    pub fn is_empty(&self) -> bool {
        matches!(self, SortKey::Empty)
    }

    /// Total order: numbers before text, empties last.
    pub fn compare(&self, other: &SortKey) -> Ordering {
        use SortKey::*;
        match (self, other) {
            (Empty, Empty) => Ordering::Equal,
            (Empty, _) => Ordering::Greater,
            (_, Empty) => Ordering::Less,
            (Num(a), Num(b)) => a.total_cmp(b),
            (Num(_), Text(_)) => Ordering::Less,
            (Text(_), Num(_)) => Ordering::Greater,
            (Text(a), Text(b)) => natural_cmp(a, b),
        }
    }
}

/// Compare with digit runs as numbers.
pub(crate) fn natural_cmp(a: &str, b: &str) -> Ordering {
    let (mut a, mut b) = (a, b);
    loop {
        match (a.chars().next(), b.chars().next()) {
            (None, None) => return Ordering::Equal,
            (None, _) => return Ordering::Less,
            (_, None) => return Ordering::Greater,
            (Some(x), Some(y)) if x.is_ascii_digit() && y.is_ascii_digit() => {
                let da = a.len() - a.trim_start_matches(|c: char| c.is_ascii_digit()).len();
                let db = b.len() - b.trim_start_matches(|c: char| c.is_ascii_digit()).len();
                let (na, nb) = (
                    a[..da].trim_start_matches('0'),
                    b[..db].trim_start_matches('0'),
                );
                let ord = na.len().cmp(&nb.len()).then_with(|| na.cmp(nb));
                if ord != Ordering::Equal {
                    return ord;
                }
                a = &a[da..];
                b = &b[db..];
            }
            (Some(x), Some(y)) => {
                if x != y {
                    return x.cmp(&y);
                }
                a = &a[x.len_utf8()..];
                b = &b[y.len_utf8()..];
            }
        }
    }
}

/// `12`, `-3.5`, `1,234`, `45%`, `0.0`.
pub(crate) fn parse_number(t: &str) -> Option<f64> {
    let t = t.strip_suffix('%').unwrap_or(t);
    if t.is_empty() || !t.chars().any(|c| c.is_ascii_digit()) {
        return None;
    }
    if !t
        .chars()
        .all(|c| c.is_ascii_digit() || matches!(c, '.' | '-' | '+' | ',' | 'e' | 'E'))
    {
        return None;
    }
    t.replace(',', "").parse().ok()
}

/// `512`, `4.0K`, `1.2G`, `13.4MB`, `3.5 MiB`, `0B`, `1.21kB`.
pub(crate) fn parse_size(t: &str) -> Option<f64> {
    let t = t.trim();
    let split = t
        .find(|c: char| !(c.is_ascii_digit() || c == '.' || c == ','))
        .unwrap_or(t.len());
    let (num, unit) = t.split_at(split);
    let n: f64 = num.replace(',', "").parse().ok()?;
    let unit = unit.trim();
    let mut u = unit.chars();
    let mult = match u.next().map(|c| c.to_ascii_uppercase()) {
        None => return Some(n),
        Some('B') if unit.len() == 1 => 1.0,
        Some('K') => 1024f64,
        Some('M') => 1024f64.powi(2),
        Some('G') => 1024f64.powi(3),
        Some('T') => 1024f64.powi(4),
        Some('P') => 1024f64.powi(5),
        Some('E') => 1024f64.powi(6),
        _ => return None,
    };
    // Allow K, KB, Ki, KiB, kB — nothing else.
    let rest: String = u.collect();
    if !matches!(rest.as_str(), "" | "B" | "b" | "i" | "iB") {
        return None;
    }
    Some(n * mult)
}

const MONTHS: [&str; 12] = [
    "jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec",
];

fn month(t: &str) -> Option<u32> {
    let l = t.to_lowercase();
    if let Some(i) = MONTHS.iter().position(|m| l.starts_with(m)) {
        return Some(i as u32 + 1);
    }
    // Chinese / Japanese locales: `12月`.
    let n: u32 = l.strip_suffix('月')?.parse().ok()?;
    (1..=12).contains(&n).then_some(n)
}

/// Sort key for `ls -l` times: `Dec 15 21:34` (this year), `Dec 15  2025`,
/// `2025-12-15 21:34`, `2025-12-15 21:34:56.123 +0800`, `15 Dec 21:34`.
/// Recent entries without a year count as "this year", which sorts them
/// after any entry with an explicit year — right for ls, which only drops
/// the year for the last six months.
pub(crate) fn parse_ls_time(t: &str) -> Option<f64> {
    let parts: Vec<&str> = t.split_whitespace().collect();
    let hm = |s: &str| -> Option<f64> {
        let mut it = s.split(':');
        let h: f64 = it.next()?.parse().ok()?;
        let m: f64 = it.next()?.parse().ok()?;
        let sec: f64 = it.next().map(|s| s.parse().unwrap_or(0.0)).unwrap_or(0.0);
        Some(h * 3600.0 + m * 60.0 + sec)
    };
    let key =
        |y: f64, mo: u32, d: f64, secs: f64| y * 1e8 + mo as f64 * 1e6 + d * 1e4 + secs / 10.0;
    if let Some(date) = parts
        .first()
        .filter(|p| p.len() == 10 && p.as_bytes()[4] == b'-')
    {
        let y: f64 = date[0..4].parse().ok()?;
        let mo: u32 = date[5..7].parse().ok()?;
        let d: f64 = date[8..10].parse().ok()?;
        let secs = parts.get(1).and_then(|s| hm(s)).unwrap_or(0.0);
        return Some(key(y, mo, d, secs));
    }
    if parts.len() != 3 {
        return None;
    }
    let (mo, d) = match (month(parts[0]), month(parts[1])) {
        (Some(m), _) => (m, parts[1].trim_end_matches('日').parse().ok()?),
        (None, Some(m)) => (m, parts[0].parse().ok()?),
        _ => return None,
    };
    if parts[2].contains(':') {
        Some(key(9999.0, mo, d, hm(parts[2])?))
    } else {
        Some(key(parts[2].parse().ok()?, mo, d, 0.0))
    }
}

/// Pick the most specific kind every non-empty value fits.
pub(crate) fn infer_kind<'a>(values: impl Iterator<Item = &'a str>) -> ColumnKind {
    let (mut any, mut num, mut size, mut size_unit) = (false, true, true, false);
    for v in values {
        let v = v.trim();
        if v.is_empty() || v == "-" || v == "<none>" {
            continue;
        }
        any = true;
        num &= parse_number(v).is_some();
        let s = parse_size(v).is_some();
        size &= s;
        size_unit |= s && v.ends_with(|c: char| c.is_ascii_alphabetic());
        if !num && !size {
            return ColumnKind::Text;
        }
    }
    match (any, num, size && size_unit) {
        (false, _, _) => ColumnKind::Text,
        (_, true, _) => ColumnKind::Number,
        (_, _, true) => ColumnKind::Size,
        _ => ColumnKind::Text,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers() {
        assert_eq!(parse_number("12.5%"), Some(12.5));
        assert_eq!(parse_number("1,234"), Some(1234.0));
        assert_eq!(parse_number("-3"), Some(-3.0));
        assert_eq!(parse_number("abc"), None);
        assert_eq!(parse_number("9:00PM"), None);
        assert_eq!(parse_number("-"), None);
    }

    #[test]
    fn sizes() {
        assert_eq!(parse_size("512"), Some(512.0));
        assert_eq!(parse_size("4.0K"), Some(4096.0));
        assert_eq!(parse_size("1GB"), Some(1024f64.powi(3)));
        assert_eq!(parse_size("3.5 MiB"), Some(3.5 * 1024f64.powi(2)));
        assert_eq!(parse_size("0B"), Some(0.0));
        assert_eq!(parse_size("12 Kangaroos"), None);
        assert_eq!(parse_size("Up"), None);
    }

    #[test]
    fn ls_times() {
        let a = parse_ls_time("Dec 15  2025").unwrap();
        let b = parse_ls_time("Jan  2 09:05").unwrap();
        let c = parse_ls_time("Jan  2 10:00").unwrap();
        assert!(a < b && b < c);
        assert!(
            parse_ls_time("2025-12-15 21:34").unwrap() < parse_ls_time("2025-12-16 00:00").unwrap()
        );
        assert!(parse_ls_time("12月 15 21:34").is_some());
        assert!(parse_ls_time("15 Dec 21:34").is_some());
        assert!(parse_ls_time("hello world now").is_none());
    }

    #[test]
    fn inference() {
        assert_eq!(
            infer_kind(["1", "2.5", "-"].into_iter()),
            ColumnKind::Number
        );
        assert_eq!(
            infer_kind(["1.2G", "512", "4K"].into_iter()),
            ColumnKind::Size
        );
        assert_eq!(infer_kind(["1", "x"].into_iter()), ColumnKind::Text);
        assert_eq!(infer_kind(["", ""].into_iter()), ColumnKind::Text);
    }

    #[test]
    fn natural() {
        assert_eq!(natural_cmp("file2", "file10"), Ordering::Less);
        assert_eq!(natural_cmp("a", "b"), Ordering::Less);
        assert_eq!(natural_cmp("x007", "x7"), Ordering::Equal);
    }

    #[test]
    fn keys_order() {
        let e = SortKey::Empty;
        let n = SortKey::of(ColumnKind::Number, "3");
        let t = SortKey::of(ColumnKind::Text, "Zed");
        assert_eq!(n.compare(&t), Ordering::Less);
        assert_eq!(t.compare(&e), Ordering::Less);
        assert_eq!(
            SortKey::of(ColumnKind::Text, "B"),
            SortKey::Text("b".into())
        );
    }
}
