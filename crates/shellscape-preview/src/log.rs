//! Log files: severity levels, timestamps and `key=value` pairs coloured;
//! levels drive the level filter.

use std::sync::OnceLock;

use regex::Regex;

use crate::line::Line;

/// Severity, lowest first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Level {
    Debug,
    Info,
    Warn,
    Error,
}

impl Level {
    pub fn label(self) -> &'static str {
        match self {
            Level::Debug => "调试",
            Level::Info => "信息",
            Level::Warn => "警告",
            Level::Error => "错误",
        }
    }

    fn style(self) -> &'static str {
        match self {
            Level::Error => "1;31",
            Level::Warn => "1;33",
            Level::Info => "32",
            Level::Debug => "36",
        }
    }
}

fn level_word(w: &str) -> Option<Level> {
    Some(match w.to_ascii_lowercase().as_str() {
        "fatal" | "crit" | "critical" | "panic" | "emerg" | "alert" | "error" | "err"
        | "severe" => Level::Error,
        "warn" | "warning" => Level::Warn,
        "info" | "notice" => Level::Info,
        "debug" | "trace" | "verbose" => Level::Debug,
        _ => return None,
    })
}

fn timestamp_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(concat!(
            r"^\s*\[?(?:",
            // 2026-12-18T10:00:00.123Z, 2026/12/18 10:00:00,123 +0800
            r"\d{4}[-/]\d{2}[-/]\d{2}[T ]\d{2}:\d{2}:\d{2}(?:[.,]\d+)?(?:\s?(?:Z|[+-]\d{2}:?\d{2}|UTC))?",
            // Dec 18 10:00:00 (syslog)
            r"|[A-Z][a-z]{2} [ \d]\d \d{2}:\d{2}:\d{2}",
            // 18/Dec/2026:10:00:00 +0000 (access logs, inside brackets)
            r"|\d{2}/[A-Z][a-z]{2}/\d{4}:\d{2}:\d{2}:\d{2}(?: [+-]\d{4})?",
            // 10:00:00.123
            r"|\d{2}:\d{2}:\d{2}(?:[.,]\d+)?",
            r")\]?",
        ))
        .expect("timestamp regex")
    })
}

fn word_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i)\b(fatal|critical|crit|panic|emerg|alert|severe|error|err|warning|warn|notice|info|debug|trace|verbose)\b")
            .expect("level regex")
    })
}

fn status_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    // `"GET / HTTP/1.1" 502 ` in access logs.
    RE.get_or_init(|| Regex::new(r#"HTTP/[\d.]+" ([1-5]\d\d) "#).expect("status regex"))
}

fn kv_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\b[A-Za-z_][\w.-]*=").expect("kv regex"))
}

/// Where the level is named in `line`, and which level.
fn find_level(line: &str) -> Option<(std::ops::Range<usize>, Level)> {
    // Only the first 200 bytes: a message mentioning "error" later on
    // doesn't make an INFO line an error.
    let head_end = line
        .char_indices()
        .map(|(i, _)| i)
        .find(|&i| i >= 200)
        .unwrap_or(line.len());
    for m in word_re().find_iter(&line[..head_end]) {
        let w = m.as_str();
        let before = line[..m.start()].chars().next_back();
        let after = line[m.end()..].chars().next();
        // Upper-case anywhere (`ERROR`), or marked like a level:
        // `[error]`, `level=error`, `"level":"error"`, `<warn>`, `error:`.
        let upper = w.chars().all(|c| c.is_ascii_uppercase());
        let marked = matches!(before, Some('[' | '=' | '"' | '<' | '|'))
            || matches!(after, Some(']' | ':' | '>' | '|'));
        if upper || marked {
            return Some((m.range(), level_word(w)?));
        }
    }
    let status = status_re().captures(line)?;
    let code = status.get(1)?;
    let level = match code.as_str().as_bytes()[0] {
        b'5' => Level::Error,
        b'4' => Level::Warn,
        _ => Level::Info,
    };
    Some((code.range(), level))
}

/// Level of a line, if it names one.
pub fn level_of(line: &str) -> Option<Level> {
    find_level(line).map(|(_, l)| l)
}

/// Most of the first lines start with a timestamp or name a level.
pub fn looks_like_log(text: &str) -> bool {
    let lines: Vec<&str> = text
        .lines()
        .filter(|l| !l.trim().is_empty())
        .take(40)
        .collect();
    if lines.len() < 3 {
        return false;
    }
    let hits = lines
        .iter()
        .filter(|l| timestamp_re().is_match(l) || level_of(l).is_some())
        .count();
    hits * 2 >= lines.len()
}

/// One log line, coloured.
pub fn style(line: &str) -> Line {
    let mut out = Line::new();
    let level = find_level(line);
    let ts_end = timestamp_re().find(line).map_or(0, |m| m.end());
    // Message colour by severity.
    let body = match level.as_ref().map(|l| l.1) {
        Some(Level::Error) => "38;5;210",
        Some(Level::Warn) => "38;5;222",
        Some(Level::Debug) => "90",
        _ => "",
    };
    // Cut points: timestamp end, level token, key= runs.
    let mut marks: Vec<(usize, usize, &str)> = Vec::new();
    if ts_end > 0 {
        marks.push((0, ts_end, "90"));
    }
    if let Some((r, l)) = &level
        && r.start >= ts_end
    {
        marks.push((r.start, r.end, l.style()));
    }
    let key_style = if body == "90" { "90" } else { "36" };
    for m in kv_re().find_iter(line) {
        if m.start() >= ts_end && !marks.iter().any(|(s, e, _)| m.start() < *e && *s < m.end()) {
            marks.push((m.start(), m.end(), key_style));
        }
    }
    marks.sort_by_key(|m| m.0);
    let mut at = 0;
    for (s, e, st) in marks {
        if s < at {
            continue;
        }
        out.push(body, &line[at..s]);
        out.push(st, &line[s..e]);
        at = e;
    }
    out.push(body, &line[at..]);
    out.level = level.map(|l| l.1);
    // Continuation rows of a wrapped line are indented a little.
    out.cont = vec![crate::line::Seg::new("90", "  ↳ ")];
    out
}

/// Lines with no level of their own (stack traces) take the level of the
/// line above, so the level filter keeps them together.
pub fn inherit_levels(lines: &mut [Line]) {
    let mut last = None;
    for l in lines {
        if l.level.is_some() {
            last = l.level;
        } else if !l.plain().trim().is_empty() {
            let starts_new = l.plain().chars().next().is_some_and(|c| !c.is_whitespace())
                && timestamp_re().is_match(&l.plain());
            if starts_new {
                last = None;
            } else {
                l.level = last;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_levels() {
        assert_eq!(
            level_of("2026-12-18 10:00:00 ERROR boom"),
            Some(Level::Error)
        );
        assert_eq!(level_of("[warn] slow query"), Some(Level::Warn));
        assert_eq!(level_of("ts=1 level=info msg=hi"), Some(Level::Info));
        assert_eq!(
            level_of(r#"{"level":"debug","msg":"x"}"#),
            Some(Level::Debug)
        );
        assert_eq!(
            level_of("Dec 18 10:00:00 web sshd[12]: error: bad key"),
            Some(Level::Error)
        );
        // Lower-case words in a sentence are not levels.
        assert_eq!(level_of("the error was fixed"), None);
        assert_eq!(
            level_of(r#"1.2.3.4 - - [18/Dec/2026:10:00:00 +0000] "GET / HTTP/1.1" 502 12"#),
            Some(Level::Error)
        );
        assert_eq!(
            level_of(r#"1.2.3.4 - - [18/Dec/2026:10:00:00 +0000] "GET /x HTTP/1.1" 404 0"#),
            Some(Level::Warn)
        );
    }

    #[test]
    fn styles_timestamp_level_and_keys() {
        let l = style("2026-12-18T10:00:00Z ERROR failed user=bob");
        assert_eq!(l.level, Some(Level::Error));
        assert_eq!(l.segs[0].text, "2026-12-18T10:00:00Z");
        assert_eq!(l.segs[0].style, "90");
        let lvl = l.segs.iter().find(|s| s.text == "ERROR").unwrap();
        assert_eq!(lvl.style, "1;31");
        assert!(l.segs.iter().any(|s| s.text == "user=" && s.style == "36"));
        assert_eq!(l.plain(), "2026-12-18T10:00:00Z ERROR failed user=bob");
    }

    #[test]
    fn stack_traces_inherit() {
        let mut v: Vec<Line> = [
            "10:00:00 ERROR boom",
            "    at foo()",
            "10:00:01 hello",
            "  indented",
        ]
        .iter()
        .map(|l| style(l))
        .collect();
        inherit_levels(&mut v);
        assert_eq!(v[1].level, Some(Level::Error));
        assert_eq!(v[3].level, None);
    }

    #[test]
    fn detects_logs() {
        assert!(looks_like_log(
            "Dec 18 10:00:00 a\nDec 18 10:00:01 b\nDec 18 10:00:02 c\n"
        ));
        assert!(!looks_like_log("hello\nworld\nthis is prose\n"));
    }
}
