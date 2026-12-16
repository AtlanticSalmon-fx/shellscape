//! Hostile or broken output: detection never panics, and huge output is
//! cut down to something the UI can sort and filter quickly.

use shellscape_table::{MAX_COLUMNS, MAX_INPUT, MAX_ROWS, SortDir, TableView, detect, row_actions};

fn exercise(cmd: Option<&str>, out: &str) {
    if let Some(t) = detect(cmd, out) {
        let mut v = TableView::new(&t);
        for c in 0..t.columns.len() {
            v.set_sort(&t, Some((c, SortDir::Desc)));
        }
        v.set_filter(&t, "a:>1 -\" x");
        for r in 0..t.rows.len().min(3) {
            let _ = row_actions(&t, r);
        }
    }
}

#[test]
fn garbage_does_not_panic() {
    let cases = [
        "\u{0}\u{1}\u{7f}\u{fffd}",
        "COMMAND PID\n",
        "PID\n\n\n",
        "   \n\t\t\n",
        "\"unterminated,csv\nx,y\n",
        "a,b\n1\n1,2,3,4\n",
        "{\"items\": 3}",
        "[1, [2], {\"a\": {}}]",
        "{\"a\":",
        "-rw-r--r-- 1 x\n-rw-r--r--\n",
        "total 0\n",
        "USER PID\nroot\n",
        "NAME   READY\n名字   ✓\n",
        "🙂 🙂\n🙂 🙂\n",
    ];
    let cmds = [
        None,
        Some("ls -l"),
        Some("ps aux"),
        Some("docker ps"),
        Some("kubectl get pods"),
        Some("lsof -i"),
        Some("ss -tp"),
        Some("netstat -tlnp"),
        Some("df -h"),
        Some("free -m"),
        Some("cat x.csv"),
        Some("'"),
        Some("\"unbalanced"),
    ];
    for out in cases {
        for cmd in cmds {
            exercise(cmd, out);
        }
    }
    // Deep nesting stops at serde_json's recursion limit.
    exercise(Some("cat a.json"), &"[".repeat(100_000));
    exercise(None, &"{\"a\":".repeat(10_000));
}

#[test]
fn huge_output_is_cut_to_max_rows() {
    let out = "-rw-r--r-- 1 root root 1 Dec 15 21:34 f\n".repeat(MAX_ROWS + 500);
    let t = detect(Some("ls -l"), &out).unwrap();
    assert_eq!(t.rows.len(), MAX_ROWS);
    assert!(t.truncated);
    let t = detect(Some("ls -l"), &out[..out.len() / (MAX_ROWS + 500) * 10]).unwrap();
    assert!(!t.truncated);
    // JSON is parsed whole, then cut.
    let json = format!("[{}]", vec!["{\"a\":1}"; MAX_ROWS + 1].join(","));
    let t = detect(None, &json).unwrap();
    assert_eq!((t.rows.len(), t.truncated), (MAX_ROWS, true));
    // Past MAX_INPUT nothing is parsed.
    assert!(detect(Some("ls"), &"x\n".repeat(MAX_INPUT / 2 + 1)).is_none());
}

#[test]
fn too_many_columns_is_not_a_table() {
    let header = (0..=MAX_COLUMNS)
        .map(|i| format!("c{i}"))
        .collect::<Vec<_>>()
        .join(",");
    let row = vec!["1"; MAX_COLUMNS + 1].join(",");
    assert!(detect(Some("cat a.csv"), &format!("{header}\n{row}\n")).is_none());
    let header = (0..10)
        .map(|i| format!("c{i}"))
        .collect::<Vec<_>>()
        .join(",");
    let row = ["1"; 10].join(",");
    assert!(detect(Some("cat a.csv"), &format!("{header}\n{row}\n")).is_some());
}
