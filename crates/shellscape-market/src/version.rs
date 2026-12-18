//! Comparing version strings such as `0.10.2` and `1.0.0-beta.1`.

use std::cmp::Ordering;

/// Compare two versions part by part: numbers as numbers, other parts as
/// text. A pre-release (`1.0.0-beta`) comes before the release (`1.0.0`).
pub fn compare(a: &str, b: &str) -> Ordering {
    let (a_main, a_pre) = split(a);
    let (b_main, b_pre) = split(b);
    parts(a_main, b_main).then_with(|| match (a_pre, b_pre) {
        (None, None) => Ordering::Equal,
        (None, Some(_)) => Ordering::Greater,
        (Some(_), None) => Ordering::Less,
        (Some(x), Some(y)) => parts(x, y),
    })
}

fn split(v: &str) -> (&str, Option<&str>) {
    let v = v.trim().trim_start_matches(['v', 'V']);
    // Build metadata never counts.
    let v = v.split('+').next().unwrap_or(v);
    match v.split_once('-') {
        Some((main, pre)) => (main, Some(pre)),
        None => (v, None),
    }
}

fn parts(a: &str, b: &str) -> Ordering {
    let mut x = a.split('.');
    let mut y = b.split('.');
    loop {
        match (x.next(), y.next()) {
            (None, None) => return Ordering::Equal,
            (p, q) => {
                let p = p.filter(|s| !s.is_empty()).unwrap_or("0");
                let q = q.filter(|s| !s.is_empty()).unwrap_or("0");
                let o = match (p.parse::<u64>(), q.parse::<u64>()) {
                    (Ok(m), Ok(n)) => m.cmp(&n),
                    (Ok(_), Err(_)) => Ordering::Less,
                    (Err(_), Ok(_)) => Ordering::Greater,
                    _ => p.cmp(q),
                };
                if o.is_ne() {
                    return o;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::compare;
    use std::cmp::Ordering::*;

    #[test]
    fn orders_versions() {
        assert_eq!(compare("0.10.0", "0.9.9"), Greater);
        assert_eq!(compare("1.0", "1.0.0"), Equal);
        assert_eq!(compare("v1.2.3", "1.2.3"), Equal);
        assert_eq!(compare("1.0.0-beta.2", "1.0.0"), Less);
        assert_eq!(compare("1.0.0-beta.10", "1.0.0-beta.2"), Greater);
        assert_eq!(compare("1.0.0+build5", "1.0.0"), Equal);
        assert_eq!(compare("", "0.1.0"), Less);
    }
}
