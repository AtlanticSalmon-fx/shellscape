//! Built-in color schemes by name (`[colors] scheme = "Dracula"`), so a
//! WezTerm `color_scheme` or a favorite theme carries over without
//! spelling out 20 colors.
//!
//! The set (`schemes.txt`, one scheme per line: name, foreground,
//! background, cursor, selection, then the 16 ANSI colors) comes from
//! iTerm2-Color-Schemes (MIT) as vendored by `@electerm/electerm-themes`
//! (MIT); see `THIRD_PARTY.md` in the repository root.

use shellscape_core::{Rgb, Theme};

const DATA: &str = include_str!("schemes.txt");

/// Lowercase letters and digits only, so "Tokyo Night", "tokyonight" and
/// "tokyo-night" are the same name.
fn key(name: &str) -> String {
    name.chars()
        .filter(char::is_ascii_alphanumeric)
        .collect::<String>()
        .to_ascii_lowercase()
}

/// Other terminals' names for schemes listed under another name here.
const ALIASES: &[(&str, &str)] = &[
    ("tokyonightnight", "tokyonight"),
    ("tokyonightstorm", "tokyonight-storm"),
    ("tokyonightday", "tokyonight-day"),
    ("tokyonightmoon", "tokyonight-storm"),
    ("gruvboxdark", "GruvboxDark"),
    ("gruvboxdarkhard", "GruvboxDarkHard"),
    ("gruvboxmaterialdark", "GruvboxDark"),
    ("onedark", "OneHalfDark"),
    ("onelight", "OneHalfLight"),
    ("atomonedark", "OneHalfDark"),
    ("githublight", "Github"),
    ("nordic", "nord"),
    ("rosepinemain", "rose-pine"),
    ("solarizeddark", "Builtin Solarized Dark"),
    ("solarizedlight", "Builtin Solarized Light"),
];

/// Names of all built-in schemes, in file order.
pub fn names() -> impl Iterator<Item = &'static str> {
    DATA.lines().filter_map(|l| l.split('|').next())
}

/// The scheme called `name` (spelling and case don't matter; WezTerm's
/// "Builtin " prefix and "(Gogh)"-style suffixes are ignored).
pub fn find(name: &str) -> Option<(&'static str, Theme)> {
    let mut wanted = name.trim();
    if let Some(rest) = wanted.strip_prefix("Builtin ") {
        wanted = rest;
    }
    let exact = key(wanted);
    let base = key(wanted.split(" (").next().unwrap_or(wanted));
    let alias = |k: &str| {
        ALIASES
            .iter()
            .find(|(a, _)| *a == k)
            .map(|(_, target)| key(target))
    };
    // An exact name first: "Dracula" and "Dracula+" squash to the same key.
    if let Some(line) = DATA.lines().find(|l| {
        l.split('|')
            .next()
            .is_some_and(|n| n.eq_ignore_ascii_case(wanted))
    }) {
        return parse(line);
    }
    [
        Some(exact.clone()),
        alias(&exact),
        Some(base.clone()),
        alias(&base),
    ]
    .into_iter()
    .flatten()
    .find_map(|k| {
        DATA.lines()
            .find(|l| key(l.split('|').next().unwrap_or("")) == k)
    })
    .and_then(parse)
}

fn parse(line: &'static str) -> Option<(&'static str, Theme)> {
    let mut f = line.split('|');
    let name = f.next()?;
    let mut next = || -> Option<Option<Rgb>> {
        let s = f.next()?;
        Some(if s.is_empty() {
            None
        } else {
            Rgb::parse_hex(s)
        })
    };
    let foreground = next()??;
    let background = next()??;
    let cursor = next()?;
    let selection = next()?;
    let mut ansi = [Rgb::default(); 16];
    for c in &mut ansi {
        *c = next()??;
    }
    Some((
        name,
        Theme {
            foreground,
            background,
            cursor,
            selection,
            ansi,
        },
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_line_parses() {
        let n = DATA.lines().count();
        assert!(n > 300, "{n}");
        for line in DATA.lines() {
            assert!(parse(line).is_some(), "{line}");
        }
        assert_eq!(names().count(), n);
    }

    #[test]
    fn finds_by_any_spelling() {
        let (name, t) = find("Dracula").unwrap();
        assert_eq!(name, "Dracula");
        assert_eq!(t.ansi[1], Rgb::new(0xff, 0x55, 0x55));
        assert_eq!(find("Catppuccin Mocha").unwrap().0, "catppuccin-mocha");
        assert_eq!(find("Tokyo Night").unwrap().0, "tokyonight");
        assert_eq!(
            find("Builtin Solarized Dark").unwrap().0,
            "Builtin Solarized Dark"
        );
        assert_eq!(find("solarized dark").unwrap().0, "Builtin Solarized Dark");
        assert_eq!(find("Gruvbox Dark").unwrap().0, "GruvboxDark");
        assert_eq!(
            find("Catppuccin Mocha (Gogh)").unwrap().0,
            "catppuccin-mocha"
        );
        assert_eq!(find("tokyonight_moon").unwrap().0, "tokyonight-storm");
        assert!(find("No Such Scheme").is_none());
    }
}
