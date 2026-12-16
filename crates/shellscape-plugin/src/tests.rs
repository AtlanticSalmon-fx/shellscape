use std::path::PathBuf;

use super::*;

/// A fresh plugins directory under the system temp dir.
fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "shellscape-plugin-test-{name}-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// Write a plugin folder with `manifest` and the module `wat` (text).
fn install(root: &Path, id: &str, manifest: &str, wat: Option<&str>) {
    let dir = root.join(id);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("plugin.toml"), manifest).unwrap();
    if let Some(wat) = wat {
        std::fs::write(dir.join("plugin.wasm"), wat::parse_str(wat).unwrap()).unwrap();
    }
}

/// Module text whose `ss_command` and `ss_parse` return fixed strings.
fn fixed(command_result: &str, parse_result: &str) -> String {
    let esc = |s: &str| s.replace('\\', "\\\\").replace('"', "\\\"");
    format!(
        r#"(module
  (import "shellscape" "log" (func $log (param i32 i32)))
  (memory (export "memory") 2)
  (global $next (mut i32) (i32.const 65536))
  (data (i32.const 1024) "{c}")
  (data (i32.const 8192) "{p}")
  (func (export "ss_alloc") (param $n i32) (result i32)
    (local $p i32)
    (local.set $p (global.get $next))
    (global.set $next (i32.add (global.get $next) (local.get $n)))
    (local.get $p))
  (func (export "ss_command") (param i32 i32) (result i64)
    (call $log (i32.const 1024) (i32.const 4))
    (i64.or (i64.shl (i64.const 1024) (i64.const 32)) (i64.const {cl})))
  (func (export "ss_parse") (param i32 i32) (result i64)
    (i64.or (i64.shl (i64.const 8192) (i64.const 32)) (i64.const {pl}))))"#,
        c = esc(command_result),
        p = esc(parse_result),
        cl = command_result.len(),
        pl = parse_result.len(),
    )
}

/// Module whose `ss_command` hands its input straight back.
const ECHO: &str = r#"(module
  (memory (export "memory") 2)
  (global $next (mut i32) (i32.const 65536))
  (func (export "ss_alloc") (param $n i32) (result i32)
    (local $p i32)
    (local.set $p (global.get $next))
    (global.set $next (i32.add (global.get $next) (local.get $n)))
    (local.get $p))
  (func (export "ss_command") (param $p i32) (param $n i32) (result i64)
    (i64.or (i64.shl (i64.extend_i32_u (local.get $p)) (i64.const 32))
            (i64.extend_i32_u (local.get $n)))))"#;

const MANIFEST: &str = r#"
id = "demo"
name = "Demo"
version = "1.0.0"

[[commands]]
id = "go"
title = "Do the thing"
keywords = "thing"

[[parsers]]
id = "kv"
programs = ["kv"]

[[themes]]
name = "Demo Dark"
file = "dark.toml"
"#;

#[test]
fn manifests_load_without_starting_the_runtime() {
    let root = temp_dir("lazy");
    install(&root, "demo", MANIFEST, Some(&fixed("[]", "null")));
    install(&root, "broken", "id = \"bad id!\"", None);
    let mut warnings = Vec::new();
    let p = Plugins::load(&root, &mut warnings);
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert_eq!(
        p.commands(),
        vec![PaletteCommand {
            id: "plugin:demo/go".into(),
            title: "Do the thing".into(),
            keywords: "thing".into(),
            plugin: "Demo".into(),
        }]
    );
    assert_eq!(
        p.theme("demo dark").unwrap().path,
        root.join("demo/dark.toml")
    );
    assert!(!p.runtime_started(), "nothing ran yet");
    // A command that is not for this program does not start it either.
    assert_eq!(p.parse_table(Some("ls -l"), "x"), None);
    assert!(!p.runtime_started());
}

#[test]
fn missing_directory_means_no_plugins() {
    let mut warnings = Vec::new();
    let p = Plugins::load(Path::new("/definitely/not/here"), &mut warnings);
    assert!(p.is_empty() && warnings.is_empty());
}

#[test]
fn commands_return_sanitized_actions() {
    let root = temp_dir("command");
    let result = r#"[{"type":"write","text":"rm -rf x\r\n\u001b[A"},{"type":"notify","text":"hi"},{"type":"copy","text":"a\nb"}]"#;
    install(&root, "demo", MANIFEST, Some(&fixed(result, "null")));
    let p = Plugins::load(&root, &mut Vec::new());
    let actions = p
        .run_command("plugin:demo/go", &CommandContext::default())
        .unwrap();
    assert_eq!(
        actions,
        vec![
            PluginAction::Write {
                text: "rm -rf x[A".into()
            },
            PluginAction::Notify { text: "hi".into() },
            PluginAction::Copy {
                text: "a\nb".into()
            },
        ]
    );
    assert_eq!(p.compiled(), 1);
    assert!(
        p.run_command("plugin:demo/nope", &CommandContext::default())
            .is_err()
    );
    assert!(
        p.run_command("plugin:other/go", &CommandContext::default())
            .is_err()
    );
}

#[test]
fn parsers_claim_their_programs() {
    let root = temp_dir("parse");
    let table = r#"{"columns":["Key","Value"],"rows":[["a","1"],["b","2"]]}"#;
    install(&root, "demo", MANIFEST, Some(&fixed("[]", table)));
    let p = Plugins::load(&root, &mut Vec::new());
    let t = p
        .parse_table(Some("sudo /usr/bin/kv --all"), "a=1\nb=2")
        .unwrap();
    assert_eq!(t.columns, ["Key", "Value"]);
    assert_eq!(t.rows.len(), 2);
    assert_eq!(p.parse_table(None, "a=1"), None);
}

#[test]
fn the_command_sees_its_context() {
    let root = temp_dir("context");
    let dir = root.join("echo");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("plugin.wasm"), wat::parse_str(ECHO).unwrap()).unwrap();
    let mut rt = Runtime::new();
    let out = rt
        .call(
            "echo",
            &dir.join("plugin.wasm"),
            "ss_command",
            br#"{"cwd":"/tmp"}"#,
        )
        .unwrap();
    assert_eq!(out, br#"{"cwd":"/tmp"}"#);
}

#[test]
fn runaway_plugins_are_stopped() {
    let root = temp_dir("loop");
    let looping = r#"(module
      (memory (export "memory") 1)
      (func (export "ss_alloc") (param i32) (result i32) (i32.const 0))
      (func (export "ss_command") (param i32 i32) (result i64)
        (loop $l (br $l))
        (i64.const 0)))"#;
    install(&root, "demo", MANIFEST, Some(looping));
    let p = Plugins::load(&root, &mut Vec::new());
    let err = p
        .run_command("plugin:demo/go", &CommandContext::default())
        .unwrap_err();
    assert!(err.0.contains("ran too long"), "{err}");
}

#[test]
fn plugins_cannot_import_anything_else() {
    let root = temp_dir("imports");
    let wasi = r#"(module
      (import "wasi_snapshot_preview1" "fd_write" (func (param i32 i32 i32 i32) (result i32)))
      (memory (export "memory") 1)
      (func (export "ss_alloc") (param i32) (result i32) (i32.const 0))
      (func (export "ss_command") (param i32 i32) (result i64) (i64.const 0)))"#;
    install(&root, "demo", MANIFEST, Some(wasi));
    let p = Plugins::load(&root, &mut Vec::new());
    let err = p
        .run_command("plugin:demo/go", &CommandContext::default())
        .unwrap_err();
    assert!(err.0.contains("instantiate"), "{err}");
}

#[test]
fn manifests_stay_inside_their_folder() {
    assert!(Manifest::parse("id = \"x\"\nwasm = \"../evil.wasm\"").is_err());
    assert!(Manifest::parse("id = \"x\"\nwasm = \"/abs.wasm\"").is_err());
    assert!(Manifest::parse("id = \"x\"\nwasm = \"C:\\\\x.wasm\"").is_err());
    assert!(Manifest::parse("id = \"x\"\nwasm = \"./sub/x.wasm\"").is_ok());
    assert!(Manifest::parse("id = \"x\"\nunknown = 1").is_err());
    let m = Manifest::parse("id = \"x\"").unwrap();
    assert_eq!((m.name.as_str(), m.wasm.as_str()), ("x", "plugin.wasm"));
}

#[test]
fn program_names() {
    assert_eq!(program_name("FOO=1 sudo /bin/env -0"), Some("env"));
    assert_eq!(program_name("C:\\tools\\kv.exe"), Some("kv"));
    assert_eq!(program_name("   "), None);
}
