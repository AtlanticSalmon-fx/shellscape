//! JSON: pretty-printed with colours; JSON Lines one coloured record per
//! line; parse errors pointed at in the source.

use serde_json::Value;

use crate::line::{Line, Seg};

const KEY: &str = "36";
const STRING: &str = "32";
const NUMBER: &str = "33";
const LITERAL: &str = "35";
const PUNCT: &str = "90";

fn quoted(s: &str) -> String {
    serde_json::to_string(s).unwrap_or_else(|_| format!("\"{s}\""))
}

fn scalar(line: &mut Line, v: &Value) {
    match v {
        Value::String(s) => line.push(STRING, quoted(s)),
        Value::Number(n) => line.push(NUMBER, n.to_string()),
        Value::Bool(b) => line.push(LITERAL, b.to_string()),
        Value::Null => line.push(LITERAL, "null"),
        _ => {}
    }
}

/// Pretty lines for one value (2-space indent).
pub fn pretty(v: &Value) -> Vec<Line> {
    let mut out = Vec::new();
    let mut first = Line::new();
    write(&mut out, &mut first, v, 0, false);
    out
}

/// Writes `v` starting on `line` (which may hold the indent and key).
fn write(out: &mut Vec<Line>, line: &mut Line, v: &Value, depth: usize, comma: bool) {
    let indent = "  ".repeat(depth);
    let tail = |l: &mut Line| {
        if comma {
            l.push(PUNCT, ",");
        }
    };
    let (open, close, empty) = match v {
        Value::Array(a) => ("[", "]", a.is_empty()),
        Value::Object(o) => ("{", "}", o.is_empty()),
        _ => {
            scalar(line, v);
            tail(line);
            line.cont = vec![Seg::new("", format!("{indent}  "))];
            out.push(std::mem::take(line));
            return;
        }
    };
    if empty {
        line.push(PUNCT, format!("{open}{close}"));
        tail(line);
        out.push(std::mem::take(line));
        return;
    }
    line.push(PUNCT, open);
    out.push(std::mem::take(line));
    let inner = "  ".repeat(depth + 1);
    match v {
        Value::Array(a) => {
            for (i, item) in a.iter().enumerate() {
                let mut l = Line::plain_text(inner.clone());
                write(out, &mut l, item, depth + 1, i + 1 < a.len());
            }
        }
        Value::Object(o) => {
            for (i, (k, item)) in o.iter().enumerate() {
                let mut l = Line::plain_text(inner.clone());
                l.push(KEY, quoted(k));
                l.push(PUNCT, ": ");
                write(out, &mut l, item, depth + 1, i + 1 < o.len());
            }
        }
        _ => unreachable!(),
    }
    let mut end = Line::plain_text(indent);
    end.push(PUNCT, close);
    tail(&mut end);
    out.push(end);
}

/// One value on one line, coloured (JSON Lines records).
pub fn compact(v: &Value) -> Line {
    fn go(l: &mut Line, v: &Value) {
        match v {
            Value::Array(a) => {
                l.push(PUNCT, "[");
                for (i, x) in a.iter().enumerate() {
                    if i > 0 {
                        l.push(PUNCT, ", ");
                    }
                    go(l, x);
                }
                l.push(PUNCT, "]");
            }
            Value::Object(o) => {
                l.push(PUNCT, "{");
                for (i, (k, x)) in o.iter().enumerate() {
                    if i > 0 {
                        l.push(PUNCT, ", ");
                    }
                    l.push(KEY, quoted(k));
                    l.push(PUNCT, ": ");
                    go(l, x);
                }
                l.push(PUNCT, "}");
            }
            _ => scalar(l, v),
        }
    }
    let mut l = Line::new();
    go(&mut l, v);
    l.cont = vec![Seg::new("90", "  ↳ ")];
    l
}

/// What a JSON file turned into.
#[derive(Debug, Clone)]
pub enum Parsed {
    One(Value),
    Many(Vec<Value>),
    /// Message and 1-based line of the error.
    Error(String, usize),
}

pub fn parse(text: &str, lines_hint: bool) -> Parsed {
    let text = text.trim_start_matches('\u{feff}');
    if !lines_hint {
        match serde_json::from_str::<Value>(text) {
            Ok(v) => return Parsed::One(v),
            Err(e) => {
                // Maybe JSON Lines after all.
                if let Some(many) = parse_lines(text) {
                    return Parsed::Many(many);
                }
                return Parsed::Error(e.to_string(), e.line());
            }
        }
    }
    match parse_lines(text) {
        Some(v) => Parsed::Many(v),
        None => match serde_json::from_str::<Value>(text) {
            Ok(v) => Parsed::One(v),
            Err(e) => {
                // Point at the first bad record.
                let bad = text
                    .lines()
                    .enumerate()
                    .find(|(_, l)| {
                        !l.trim().is_empty() && serde_json::from_str::<Value>(l).is_err()
                    })
                    .map_or(e.line(), |(i, _)| i + 1);
                Parsed::Error(format!("第 {bad} 行不是有效的 JSON"), bad)
            }
        },
    }
}

fn parse_lines(text: &str) -> Option<Vec<Value>> {
    let v: Option<Vec<Value>> = text
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| serde_json::from_str(l).ok())
        .collect();
    v.filter(|v| v.len() >= 2 || text.lines().filter(|l| !l.trim().is_empty()).count() == 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plain(lines: &[Line]) -> Vec<String> {
        lines.iter().map(Line::plain).collect()
    }

    #[test]
    fn pretty_prints() {
        let v: Value = serde_json::from_str(r#"{"a":1,"b":[true,null],"c":{},"d":"x"}"#).unwrap();
        assert_eq!(
            plain(&pretty(&v)),
            vec![
                "{",
                "  \"a\": 1,",
                "  \"b\": [",
                "    true,",
                "    null",
                "  ],",
                "  \"c\": {},",
                "  \"d\": \"x\"",
                "}",
            ]
        );
        let l = &pretty(&v)[1];
        assert!(l.segs.iter().any(|s| s.style == KEY && s.text == "\"a\""));
        assert!(l.segs.iter().any(|s| s.style == NUMBER && s.text == "1"));
    }

    #[test]
    fn compact_and_lines() {
        let v: Value = serde_json::from_str(r#"{"k":[1,"s"]}"#).unwrap();
        assert_eq!(compact(&v).plain(), r#"{"k": [1, "s"]}"#);
        match parse("{\"a\":1}\n{\"a\":2}\n", false) {
            Parsed::Many(v) => assert_eq!(v.len(), 2),
            p => panic!("{p:?}"),
        }
    }

    #[test]
    fn errors_have_lines() {
        match parse("{\n  \"a\": 1,\n  oops\n}", false) {
            Parsed::Error(_, line) => assert_eq!(line, 3),
            p => panic!("{p:?}"),
        }
        match parse("{\"a\":1}\n{bad\n", true) {
            Parsed::Error(msg, line) => {
                assert_eq!(line, 2);
                assert!(msg.contains('2'));
            }
            p => panic!("{p:?}"),
        }
    }
}
