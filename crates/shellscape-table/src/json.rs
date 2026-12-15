//! JSON and JSON Lines.

use crate::{Column, ColumnKind, Row, Table, TableKind};
use serde_json::{Map, Value};

/// Pick the array of records to show:
/// * an array → itself;
/// * an object with exactly one array-of-objects field (`{"items": [...]}`,
///   as kubectl, GitHub and most APIs wrap lists) → that array;
/// * any other object → one row per key (`key`, `value`).
pub(crate) fn parse(output: &str) -> Option<Table> {
    let text = output.trim();
    let value = match serde_json::from_str::<Value>(text) {
        Ok(v) => v,
        Err(_) => return parse_lines(text),
    };
    match value {
        Value::Array(items) => records(items),
        Value::Object(map) => {
            let mut arrays = map.iter().filter(|(_, v)| {
                v.as_array()
                    .is_some_and(|a| !a.is_empty() && a.iter().all(Value::is_object))
            });
            match (arrays.next(), arrays.next()) {
                (Some((_, Value::Array(items))), None) => records(items.clone()),
                _ => key_values(map),
            }
        }
        _ => None,
    }
}

/// JSON Lines: every non-empty line is an object.
fn parse_lines(text: &str) -> Option<Table> {
    let mut items = Vec::new();
    for l in text.lines().map(str::trim).filter(|l| !l.is_empty()) {
        let v: Value = serde_json::from_str(l).ok()?;
        if !v.is_object() {
            return None;
        }
        items.push(v);
    }
    (items.len() >= 2).then(|| records(items)).flatten()
}

fn records(items: Vec<Value>) -> Option<Table> {
    if items.is_empty() {
        return None;
    }
    if !items.iter().all(Value::is_object) {
        // A list of scalars (or mixed): one column.
        let rows = items
            .iter()
            .map(|v| Row {
                cells: vec![cell(v)],
            })
            .collect();
        let columns = vec![Column::new("value", ColumnKind::Text)];
        return Some(Table::build(TableKind::Json, columns, rows));
    }
    // Union of keys, in order of first appearance.
    let mut names: Vec<String> = Vec::new();
    for v in &items {
        for k in v.as_object().into_iter().flat_map(Map::keys) {
            if !names.iter().any(|n| n == k) {
                names.push(k.clone());
            }
        }
    }
    let rows = items
        .iter()
        .map(|v| {
            let obj = v.as_object();
            Row {
                cells: names
                    .iter()
                    .map(|n| obj.and_then(|o| o.get(n)).map(cell).unwrap_or_default())
                    .collect(),
            }
        })
        .collect();
    let columns = names
        .into_iter()
        .map(|n| Column::new(n, ColumnKind::Text))
        .collect();
    Some(Table::build(TableKind::Json, columns, rows))
}

fn key_values(map: Map<String, Value>) -> Option<Table> {
    if map.is_empty() {
        return None;
    }
    let rows = map
        .iter()
        .map(|(k, v)| Row {
            cells: vec![k.clone(), cell(v)],
        })
        .collect();
    let columns = vec![
        Column::new("key", ColumnKind::Text),
        Column::new("value", ColumnKind::Text),
    ];
    Some(Table::build(TableKind::Json, columns, rows))
}

/// Scalars as plain text; nested values as compact JSON.
fn cell(v: &Value) -> String {
    match v {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => n.to_string(),
        other => other.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn array_of_objects() {
        let t =
            parse(r#"[{"name":"a","n":2,"tags":["x"]},{"name":"b","extra":null,"n":10}]"#).unwrap();
        let names: Vec<&str> = t.columns.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["name", "n", "tags", "extra"]);
        assert_eq!(t.columns[1].kind, ColumnKind::Number);
        assert_eq!(t.cell(0, 2), r#"["x"]"#);
        assert_eq!(t.cell(1, 2), "");
    }

    #[test]
    fn wrapped_list() {
        let t = parse(r#"{"kind":"List","items":[{"a":1},{"a":2}]}"#).unwrap();
        assert_eq!(t.rows.len(), 2);
        assert_eq!(t.columns[0].name, "a");
    }

    #[test]
    fn object_is_key_value() {
        let t = parse("{\n  \"version\": \"1.2\",\n  \"debug\": true\n}\n").unwrap();
        assert_eq!(t.cell(1, 0), "debug");
        assert_eq!(t.cell(1, 1), "true");
    }

    #[test]
    fn json_lines() {
        let t =
            parse("{\"level\":\"info\",\"msg\":\"up\"}\n{\"level\":\"warn\",\"msg\":\"slow\"}\n")
                .unwrap();
        assert_eq!(t.rows.len(), 2);
        assert_eq!(t.cell(1, 1), "slow");
    }

    #[test]
    fn scalars_and_garbage() {
        assert_eq!(
            parse("[1, 2, 3]").unwrap().columns[0].kind,
            ColumnKind::Number
        );
        assert!(parse("[]").is_none());
        assert!(parse("{}").is_none());
        assert!(parse("42").is_none());
        assert!(parse("[not json").is_none());
        assert!(parse("{\"a\":1}\n").is_some());
    }
}
