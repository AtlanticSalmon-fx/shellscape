//! Example Shellscape plugin.
//!
//! The contract (see docs/PLUGINS.md):
//! - export `ss_alloc(len) -> ptr`: the host copies the JSON input there;
//! - export `ss_command(ptr, len) -> i64` and/or `ss_parse(ptr, len) -> i64`,
//!   returning `ptr << 32 | len` of a JSON result (`0` = nothing);
//! - the only import available is `shellscape.log(ptr, len)`.
//!
//! Every call runs in a fresh instance, so leaking the buffers is fine.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

// ---- glue ---------------------------------------------------------------

#[link(wasm_import_module = "shellscape")]
unsafe extern "C" {
    #[link_name = "log"]
    fn host_log(ptr: *const u8, len: usize);
}

#[allow(dead_code)]
fn log(msg: &str) {
    unsafe { host_log(msg.as_ptr(), msg.len()) }
}

#[unsafe(no_mangle)]
pub extern "C" fn ss_alloc(len: usize) -> *mut u8 {
    Vec::<u8>::with_capacity(len).leak().as_mut_ptr()
}

/// Read the input the host wrote at `ptr`.
fn input<T: for<'a> Deserialize<'a>>(ptr: *const u8, len: usize) -> Option<T> {
    let bytes = unsafe { std::slice::from_raw_parts(ptr, len) };
    serde_json::from_slice(bytes).ok()
}

/// Hand `value` back to the host.
fn output(value: &impl Serialize) -> u64 {
    let bytes = serde_json::to_vec(value).unwrap_or_default().leak();
    ((bytes.as_ptr() as u64) << 32) | bytes.len() as u64
}

// ---- commands -----------------------------------------------------------

#[derive(Deserialize)]
struct Command {
    command: String,
    selection: Option<String>,
    last_command: Option<String>,
    last_output: Option<String>,
}

#[unsafe(no_mangle)]
pub extern "C" fn ss_command(ptr: *const u8, len: usize) -> u64 {
    let Some(c) = input::<Command>(ptr, len) else {
        return 0;
    };
    let notify = |text: String| json!([{ "type": "notify", "text": text }]);
    let actions: Value = match c.command.as_str() {
        "count-output" => match c.last_output {
            Some(out) => notify(format!(
                "上一条输出：{} 行，{} 个词，{} 个字符",
                out.lines().count(),
                out.split_whitespace().count(),
                out.chars().count()
            )),
            None => notify("还没有已结束的命令".into()),
        },
        "upper-selection" => match c.selection.filter(|s| !s.is_empty()) {
            Some(sel) => json!([
                { "type": "copy", "text": sel.to_uppercase() },
                { "type": "notify", "text": "已复制大写文字" },
            ]),
            None => notify("先选中一些文字".into()),
        },
        // Typed at the prompt without Enter: the user checks, then runs it.
        "retry-sudo" => match c.last_command {
            Some(cmd) => json!([{ "type": "write", "text": format!("sudo {cmd}") }]),
            None => notify("还没有上一条命令".into()),
        },
        _ => return 0,
    };
    output(&actions)
}

// ---- table parser -------------------------------------------------------

#[derive(Deserialize)]
struct Parse {
    parser: String,
    output: String,
}

#[unsafe(no_mangle)]
pub extern "C" fn ss_parse(ptr: *const u8, len: usize) -> u64 {
    let Some(p) = input::<Parse>(ptr, len) else {
        return 0;
    };
    if p.parser != "env" {
        return 0;
    }
    let mut rows: Vec<[String; 2]> = Vec::new();
    for line in p.output.lines() {
        match line.split_once('=') {
            Some((k, v)) if !k.is_empty() && !k.contains(' ') => {
                rows.push([k.to_owned(), v.to_owned()])
            }
            // A value that spans lines: glue it onto the previous one.
            _ => match rows.last_mut() {
                Some(last) => {
                    last[1].push(' ');
                    last[1].push_str(line);
                }
                None => return 0,
            },
        }
    }
    if rows.is_empty() {
        return 0;
    }
    rows.sort();
    output(&json!({ "columns": ["变量", "值"], "rows": rows }))
}
