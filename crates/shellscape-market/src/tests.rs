use std::path::{Path, PathBuf};

use super::*;

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "shellscape-market-{name}-{}-{:?}",
        std::process::id(),
        std::thread::current().id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

const THEME_TOML: &str = "id = \"calm\"\nname = \"Calm\"\nversion = \"VERSION\"\n\n[[themes]]\nname = \"Calm Sea\"\nfile = \"sea.toml\"\n";
const SEA: &str = "background = \"#102030\"\nforeground = \"#e0e0e0\"\n";

/// A market folder with one theme entry, version `v`; returns the index
/// path.
fn market(root: &Path, v: &str) -> String {
    let files = root.join("plugins/calm");
    std::fs::create_dir_all(&files).unwrap();
    let manifest = THEME_TOML.replace("VERSION", v);
    std::fs::write(files.join("plugin.toml"), &manifest).unwrap();
    std::fs::write(files.join("sea.toml"), SEA).unwrap();
    let index = format!(
        r#"{{"version":1,"items":[{{"id":"calm","name":"Calm","version":"{v}","kind":"theme",
        "files":[{{"path":"plugin.toml","sha256":"{}"}},{{"path":"sea.toml","sha256":"{}"}}]}}]}}"#,
        sha256(manifest.as_bytes()),
        sha256(SEA.as_bytes())
    );
    let path = root.join("index.json");
    std::fs::write(&path, index).unwrap();
    path.to_string_lossy().into_owned()
}

#[test]
fn install_update_and_remove() {
    let root = temp_dir("cycle");
    let plugins = root.join("plugins-dir");
    let url = market(&root.join("m1"), "0.1.0");
    let index = Index::load(&url).unwrap();
    let item = index.get("calm").unwrap();
    assert_eq!(item.kind, Kind::Theme);
    assert_eq!(status(item, &installed(&plugins)), Status::NotInstalled);

    install(&plugins, &url, item).unwrap();
    let now = installed(&plugins);
    assert_eq!(now.len(), 1);
    assert_eq!(now[0].version, "0.1.0");
    assert_eq!(now[0].themes, vec!["Calm Sea".to_string()]);
    assert!(now[0].from_market);
    assert_eq!(now[0].kind, Kind::Theme);
    assert_eq!(status(item, &now), Status::UpToDate);
    // The app's loader sees it.
    let loaded = shellscape_plugin::Plugins::load(&plugins, &mut Vec::new());
    assert!(loaded.theme("calm sea").is_some());

    let url2 = market(&root.join("m2"), "0.2.0");
    let index2 = Index::load(&url2).unwrap();
    let item2 = index2.get("calm").unwrap();
    assert_eq!(status(item2, &now), Status::Update("0.1.0".into()));
    install(&plugins, &url2, item2).unwrap();
    let now = installed(&plugins);
    assert_eq!(now.len(), 1);
    assert_eq!(now[0].version, "0.2.0");
    // No staging or old folders left behind.
    let names: Vec<_> = std::fs::read_dir(&plugins)
        .unwrap()
        .flatten()
        .map(|e| e.file_name())
        .collect();
    assert_eq!(names, vec![std::ffi::OsString::from("calm")]);

    uninstall(&plugins, "calm").unwrap();
    assert!(installed(&plugins).is_empty());
    assert!(uninstall(&plugins, "calm").is_err());
}

#[test]
fn bad_hash_leaves_nothing() {
    let root = temp_dir("hash");
    let plugins = root.join("plugins-dir");
    let url = market(&root.join("m"), "0.1.0");
    std::fs::write(root.join("m/plugins/calm/sea.toml"), "tampered").unwrap();
    let index = Index::load(&url).unwrap();
    let e = install(&plugins, &url, index.get("calm").unwrap()).unwrap_err();
    assert!(e.0.contains("校验值"), "{e}");
    assert!(std::fs::read_dir(&plugins).unwrap().next().is_none());
}

#[test]
fn failed_update_keeps_old_version() {
    let root = temp_dir("keep");
    let plugins = root.join("plugins-dir");
    let url = market(&root.join("m1"), "0.1.0");
    let index = Index::load(&url).unwrap();
    install(&plugins, &url, index.get("calm").unwrap()).unwrap();
    let url2 = market(&root.join("m2"), "0.2.0");
    let index2 = Index::load(&url2).unwrap();
    let e = install_with(&plugins, &url2, index2.get("calm").unwrap(), |_| {
        Err(err("network down"))
    });
    assert!(e.is_err());
    let now = installed(&plugins);
    assert_eq!(now[0].version, "0.1.0");
}

#[test]
fn manifest_must_match_and_be_complete() {
    let root = temp_dir("manifest");
    let plugins = root.join("plugins-dir");
    let manifest = "id = \"other\"\n";
    let index = format!(
        r#"{{"items":[{{"id":"calm","name":"Calm","version":"1",
        "files":[{{"path":"plugin.toml","sha256":"{}"}}]}}]}}"#,
        sha256(manifest.as_bytes())
    );
    let index = Index::parse(index.as_bytes()).unwrap();
    let item = index.get("calm").unwrap();
    let e = install_with(&plugins, "x/index.json", item, |_| Ok(manifest.into())).unwrap_err();
    assert!(e.0.contains("另一个 id"), "{e}");

    // Declares a theme file the entry does not ship.
    let manifest = THEME_TOML.replace("VERSION", "1");
    let index = format!(
        r#"{{"items":[{{"id":"calm","name":"Calm","version":"1",
        "files":[{{"path":"plugin.toml","sha256":"{}"}}]}}]}}"#,
        sha256(manifest.as_bytes())
    );
    let index = Index::parse(index.as_bytes()).unwrap();
    let e = install_with(&plugins, "x/index.json", index.get("calm").unwrap(), |_| {
        Ok(manifest.clone().into())
    })
    .unwrap_err();
    assert!(e.0.contains("sea.toml"), "{e}");
    assert!(installed(&plugins).is_empty());
}

#[test]
fn index_rejects_unsafe_entries() {
    let hash = "0".repeat(64);
    for (id, path) in [
        ("../x", "plugin.toml"),
        (".hidden", "plugin.toml"),
        ("ok", "../plugin.toml"),
        ("ok", "/etc/passwd"),
        ("ok", "C:evil"),
        ("ok", "a\\b"),
        ("ok", ".market.json"),
    ] {
        let json = format!(
            r#"{{"items":[{{"id":{id:?},"name":"x","version":"1",
            "files":[{{"path":"plugin.toml","sha256":"{hash}"}},{{"path":{path:?},"sha256":"{hash}"}}]}}]}}"#
        );
        assert!(Index::parse(json.as_bytes()).is_err(), "{id} {path}");
    }
    let dup = format!(
        r#"{{"items":[{{"id":"a","name":"a","version":"1","files":[{{"path":"plugin.toml","sha256":"{hash}"}}]}},
        {{"id":"a","name":"a","version":"1","files":[{{"path":"plugin.toml","sha256":"{hash}"}}]}}]}}"#
    );
    assert!(Index::parse(dup.as_bytes()).is_err());
    assert!(Index::parse(br#"{"version":2,"items":[]}"#).is_err());
}

#[test]
fn file_urls_are_next_to_the_index() {
    let item = Item {
        id: "hello".into(),
        name: "Hello".into(),
        version: "1".into(),
        kind: Kind::Plugin,
        description: String::new(),
        author: String::new(),
        homepage: String::new(),
        files: Vec::new(),
    };
    let f = File {
        path: "plugin.wasm".into(),
        sha256: String::new(),
        url: None,
    };
    assert_eq!(
        file_url("https://example.com/m/index.json", &item, &f),
        "https://example.com/m/plugins/hello/plugin.wasm"
    );
    let f = File {
        url: Some("https://cdn.example.com/x.wasm".into()),
        ..f
    };
    assert_eq!(
        file_url("https://example.com/m/index.json", &item, &f),
        "https://cdn.example.com/x.wasm"
    );
}

/// The index shipped in `market/` must match its files, and every entry
/// must install.
#[test]
fn shipped_market_is_consistent() {
    let market = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../market");
    let url = market.join("index.json");
    let url = url.to_string_lossy();
    let index = Index::load(&url).unwrap();
    assert!(!index.items.is_empty());
    let plugins = temp_dir("shipped");
    for item in &index.items {
        install(&plugins, &url, item)
            .unwrap_or_else(|e| panic!("{}: {e} (run scripts/market-index.py)", item.id));
        let dir = market.join("plugins").join(&item.id);
        let shipped: usize = std::fs::read_dir(&dir).unwrap().count();
        assert_eq!(
            shipped,
            item.files.len(),
            "{}: files not in the index",
            item.id
        );
        let m = Manifest::load(&dir.join("plugin.toml")).unwrap();
        assert_eq!(
            m.version, item.version,
            "{}: version differs from plugin.toml",
            item.id
        );
    }
    let loaded = shellscape_plugin::Plugins::load(&plugins, &mut Vec::new());
    assert_eq!(loaded.manifests().count(), index.items.len());
}
