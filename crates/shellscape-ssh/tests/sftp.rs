//! SFTP against a real local sshd (skipped if unavailable). The server runs
//! on this machine, so "remote" paths are paths in a temp dir here.

mod common;

use std::path::{Path, PathBuf};

use common::TestServer;
use shellscape_ssh::{EntryKind, RemoteFs, SshClient, SshError};

fn open(srv: &TestServer) -> RemoteFs {
    SshClient::connect(&srv.options()).unwrap().sftp().unwrap()
}

fn s(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}

/// Deterministic, non-repeating-ish test data.
fn data(len: usize) -> Vec<u8> {
    let mut x: u32 = 0x1234_5678;
    (0..len)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            x as u8
        })
        .collect()
}

fn tree(root: &Path) {
    std::fs::create_dir_all(root.join("sub/deeper")).unwrap();
    std::fs::write(root.join("b.txt"), "bee").unwrap();
    std::fs::write(root.join("A.bin"), data(300_000)).unwrap();
    std::fs::write(root.join(".hidden"), "").unwrap();
    std::fs::write(root.join("sub/deeper/z.txt"), "zzz").unwrap();
}

fn assert_same_tree(a: &Path, b: &Path) {
    let mut names_a: Vec<_> = std::fs::read_dir(a)
        .unwrap()
        .flatten()
        .map(|e| e.file_name())
        .collect();
    let mut names_b: Vec<_> = std::fs::read_dir(b)
        .unwrap()
        .flatten()
        .map(|e| e.file_name())
        .collect();
    names_a.sort();
    names_b.sort();
    assert_eq!(names_a, names_b, "{} vs {}", a.display(), b.display());
    for n in names_a {
        let (pa, pb) = (a.join(&n), b.join(&n));
        if pa.is_dir() {
            assert_same_tree(&pa, &pb);
        } else {
            assert_eq!(std::fs::read(&pa).unwrap(), std::fs::read(&pb).unwrap());
        }
    }
}

#[test]
fn listing_and_metadata() {
    let Some(srv) = TestServer::start("sftp-list") else {
        return;
    };
    let root = srv.dir.join("remote");
    tree(&root);
    #[cfg(unix)]
    std::os::unix::fs::symlink(root.join("b.txt"), root.join("link")).unwrap();

    let fs = open(&srv);
    assert!(!fs.home().unwrap().is_empty());
    let list = fs.list(&s(&root)).unwrap();
    let names: Vec<_> = list.iter().map(|e| e.name.as_str()).collect();
    #[cfg(unix)]
    assert_eq!(names, vec!["sub", ".hidden", "A.bin", "b.txt", "link"]);
    #[cfg(not(unix))]
    assert_eq!(names, vec!["sub", ".hidden", "A.bin", "b.txt"]);
    let a = list.iter().find(|e| e.name == "A.bin").unwrap();
    assert_eq!(a.kind, EntryKind::File);
    assert_eq!(a.size, 300_000);
    assert_eq!(a.path, s(&root.join("A.bin")));
    assert!(a.modified.is_some());
    assert!(a.mode.is_some_and(|m| m & 0o400 != 0));
    assert!(list[0].is_dir());
    assert!(list.iter().any(|e| e.is_hidden()));
    #[cfg(unix)]
    {
        let link = list.iter().find(|e| e.name == "link").unwrap();
        assert_eq!(link.kind, EntryKind::Symlink);
        // stat follows the link.
        let target = fs.stat(&link.path).unwrap().unwrap();
        assert_eq!((target.kind, target.size), (EntryKind::File, 3));
    }

    assert_eq!(fs.stat(&s(&root.join("missing"))).unwrap(), None);
    assert_eq!(fs.read_head(&s(&root.join("A.bin")), 10).unwrap(), data(10));
    assert_eq!(fs.read_head(&s(&root.join("b.txt")), 100).unwrap(), b"bee");
    // From an offset (the end of a log), and past the end.
    assert_eq!(
        fs.read_at(&s(&root.join("A.bin")), 5, 5).unwrap(),
        data(10)[5..].to_vec()
    );
    assert_eq!(fs.read_at(&s(&root.join("b.txt")), 1, 100).unwrap(), b"ee");
    assert!(
        fs.read_at(&s(&root.join("b.txt")), 10, 5)
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        fs.canonicalize(&format!("{}/sub/..", s(&root))).unwrap(),
        s(&root.canonicalize().unwrap())
    );
}

#[test]
fn file_round_trip_with_progress() {
    let Some(srv) = TestServer::start("sftp-file") else {
        return;
    };
    let fs = open(&srv);
    let src = srv.dir.join("up.bin");
    let body = data(1_000_000);
    std::fs::write(&src, &body).unwrap();
    let remote = s(&srv.dir.join("remote-up.bin"));

    let mut seen = Vec::new();
    let n = fs
        .upload(&src, &remote, &mut |p| {
            seen.push(p);
            true
        })
        .unwrap();
    assert_eq!(n, 1_000_000);
    assert!(seen.len() > 1);
    assert!(seen.windows(2).all(|w| w[0].done < w[1].done));
    assert_eq!(seen.last().unwrap().done, 1_000_000);
    assert!(seen.iter().all(|p| p.total == Some(1_000_000)));
    assert_eq!(std::fs::read(&remote).unwrap(), body);

    // Overwrite with something shorter: must truncate.
    std::fs::write(&src, b"short").unwrap();
    fs.upload(&src, &remote, &mut |_| true).unwrap();
    assert_eq!(std::fs::read(&remote).unwrap(), b"short");

    let back = srv.dir.join("down.bin");
    assert_eq!(fs.download(&remote, &back, &mut |_| true).unwrap(), 5);
    assert_eq!(std::fs::read(&back).unwrap(), b"short");
}

#[test]
fn directory_round_trip_and_management() {
    let Some(srv) = TestServer::start("sftp-dir") else {
        return;
    };
    let fs = open(&srv);
    let local = srv.dir.join("local-tree");
    tree(&local);
    let remote = s(&srv.dir.join("remote-tree"));

    let n = fs.upload(&local, &remote, &mut |_| true).unwrap();
    assert_eq!(n, 300_000 + 3 + 3);
    assert_same_tree(&local, Path::new(&remote));

    let back: PathBuf = srv.dir.join("back-tree");
    let mut last = None;
    fs.download(&remote, &back, &mut |p| {
        last = Some(p);
        true
    })
    .unwrap();
    assert_eq!(last.unwrap().total, Some(300_006));
    assert_same_tree(&local, &back);

    let moved = format!("{remote}-moved");
    fs.rename(&remote, &moved).unwrap();
    assert!(fs.stat(&remote).unwrap().is_none());
    fs.create_dir(&format!("{moved}/new")).unwrap();
    assert!(fs.stat(&format!("{moved}/new")).unwrap().unwrap().is_dir());
    fs.remove_all(&moved).unwrap();
    assert!(!Path::new(&moved).exists());
}

#[test]
fn cancel_removes_partial_files() {
    let Some(srv) = TestServer::start("sftp-cancel") else {
        return;
    };
    let fs = open(&srv);
    let src = srv.dir.join("big.bin");
    std::fs::write(&src, data(2_000_000)).unwrap();
    let remote = s(&srv.dir.join("big-remote.bin"));

    let r = fs.upload(&src, &remote, &mut |p| p.done < 500_000);
    assert!(matches!(r, Err(SshError::Cancelled)), "{r:?}");
    assert!(!Path::new(&remote).exists());

    fs.upload(&src, &remote, &mut |_| true).unwrap();
    let local = srv.dir.join("big-local.bin");
    let r = fs.download(&remote, &local, &mut |p| p.done < 500_000);
    assert!(matches!(r, Err(SshError::Cancelled)), "{r:?}");
    assert!(!local.exists());
}
