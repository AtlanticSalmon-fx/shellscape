//! Real-world output captured from macOS and Linux tools.

use shellscape_table::{ColumnKind, TableKind, TableView, detect};

fn names(t: &shellscape_table::Table) -> Vec<&str> {
    t.columns.iter().map(|c| c.name.as_str()).collect()
}

#[test]
fn ps_aux_macos() {
    let out = "\
USER               PID  %CPU %MEM      VSZ    RSS   TT  STAT STARTED      TIME COMMAND
jo                 812  14.2  2.1 412345678 352000   ??  S     9:01PM   3:21.45 /Applications/Google Chrome.app/Contents/MacOS/Google Chrome --type=renderer
root                 1   0.3  0.1 410000000  20000   ??  Ss    8:59PM   0:30.01 /sbin/launchd
jo                4242   0.0  0.0 410200000   1200 s000  S+    9:30PM   0:00.02 -zsh";
    let t = detect(Some("ps aux"), out).unwrap();
    assert_eq!(t.kind, TableKind::Ps);
    assert_eq!(t.columns.len(), 11);
    assert_eq!(
        t.cell(0, 10),
        "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome --type=renderer"
    );
    assert_eq!(t.columns[1].kind, ColumnKind::Number);
    assert_eq!(t.columns[2].kind, ColumnKind::Number);
    let mut v = TableView::new(&t);
    v.toggle_sort(&t, 2);
    assert_eq!(v.rows(), [0, 1, 2]);
    v.set_filter(&t, "user:root");
    assert_eq!(v.rows(), [1]);
}

#[test]
fn ps_ef_linux() {
    let out = "\
UID          PID    PPID  C STIME TTY          TIME CMD
root           1       0  0 Dec14 ?        00:00:03 /sbin/init splash
www-data    1201    1200  0 21:02 ?        00:00:00 nginx: worker process";
    let t = detect(Some("ps -ef"), out).unwrap();
    assert_eq!(
        names(&t),
        ["UID", "PID", "PPID", "C", "STIME", "TTY", "TIME", "CMD"]
    );
    assert_eq!(t.cell(1, 7), "nginx: worker process");
    assert_eq!(t.cell(0, 4), "Dec14");
}

#[test]
fn docker_ps() {
    let out = "\
CONTAINER ID   IMAGE          COMMAND                  CREATED        STATUS                  PORTS                                   NAMES
3f2a1b9c8d7e   nginx:1.25     \"/docker-entrypoint.…\"   2 hours ago    Up 2 hours              0.0.0.0:8080->80/tcp, :::8080->80/tcp   web
a1b2c3d4e5f6   postgres:16    \"docker-entrypoint.s…\"   3 days ago     Up 3 days (healthy)     5432/tcp                                db
9f8e7d6c5b4a   redis:7        \"redis-server\"           5 weeks ago    Exited (0) 2 days ago                                           cache
";
    let t = detect(Some("docker ps -a"), out).unwrap();
    assert_eq!(t.kind, TableKind::DockerPs);
    assert_eq!(
        names(&t),
        [
            "CONTAINER ID",
            "IMAGE",
            "COMMAND",
            "CREATED",
            "STATUS",
            "PORTS",
            "NAMES"
        ]
    );
    assert_eq!(t.cell(0, 5), "0.0.0.0:8080->80/tcp, :::8080->80/tcp");
    assert_eq!(t.cell(1, 4), "Up 3 days (healthy)");
    assert_eq!(t.cell(2, 4), "Exited (0) 2 days ago");
    assert_eq!(t.cell(2, 5), "");
    assert_eq!(t.cell(2, 6), "cache");
    let mut v = TableView::new(&t);
    v.set_filter(&t, "status:up");
    assert_eq!(v.rows(), [0, 1]);
}

#[test]
fn docker_images_sizes() {
    let out = "\
REPOSITORY          TAG       IMAGE ID       CREATED        SIZE
ghcr.io/acme/api    v2.1.0    1a2b3c4d5e6f   2 days ago     312MB
redis               7         0f3e2f5b4c1a   2 weeks ago    117MB
postgres            16        aa11bb22cc33   3 weeks ago    1.21GB";
    let t = detect(Some("docker images"), out).unwrap();
    assert_eq!(t.kind, TableKind::DockerImages);
    assert_eq!(t.columns[4].kind, ColumnKind::Size);
    let mut v = TableView::new(&t);
    v.toggle_sort(&t, 4);
    assert_eq!(v.rows(), [2, 0, 1]);
}

#[test]
fn kubectl_get_pods() {
    let out = "\
NAME                          READY   STATUS             RESTARTS        AGE
api-6d5f7b8c9-x2x7k           1/1     Running            0               3d4h
worker-5c4b3a2d1-qq9zz        0/1     CrashLoopBackOff   12 (2m ago)     1h";
    let t = detect(Some("kubectl get pods"), out).unwrap();
    assert_eq!(t.cell(1, 2), "CrashLoopBackOff");
    assert_eq!(t.cell(1, 3), "12 (2m ago)");
}

#[test]
fn ls_la_macos() {
    let out = "\
total 64
drwxr-xr-x   9 jo  staff    288 Dec 15 21:30 .
drwxr-x---+ 40 jo  staff   1280 Dec 15 20:11 ..
-rw-r--r--@  1 jo  staff   6148 Nov  2 10:00 .DS_Store
drwxr-xr-x  12 jo  staff    384 Dec 15 21:30 .git
-rw-r--r--   1 jo  staff  83012 Dec 15 21:29 Cargo.lock
-rw-r--r--   1 jo  staff   1100 Jun  1  2025 Cargo.toml
lrwxr-xr-x   1 jo  staff     11 Dec 10 08:00 docs -> ../all-docs";
    let t = detect(Some("ls -la"), out).unwrap();
    assert_eq!(t.kind, TableKind::LsLong);
    assert_eq!(t.rows.len(), 7);
    let size = t.column("Size").unwrap();
    let modified = t.column("Modified").unwrap();
    let mut v = TableView::new(&t);
    v.toggle_sort(&t, size);
    assert_eq!(t.cell(v.rows()[0], 0), "Cargo.lock");
    v.toggle_sort(&t, modified); // newest first
    assert_eq!(t.cell(v.rows()[0], 0), ".");
    assert_eq!(t.cell(*v.rows().last().unwrap(), 0), "Cargo.toml");
    v.set_filter(&t, "type:dir");
    assert_eq!(v.rows().len(), 3);
}

#[test]
fn ls_grid_and_alias() {
    // Terminals expand ls's tabs into spaces on the grid.
    let expanded =
        "Applications    Desktop         Documents\nDownloads       Library         Movies\n";
    let t = detect(Some("ls"), expanded).unwrap();
    assert_eq!(t.kind, TableKind::Ls);
    assert_eq!(t.rows.len(), 6);
    // `ll` is long, and doesn't fall back to a name grid.
    assert!(detect(Some("ll"), expanded).is_none());
}

#[test]
fn json_from_curl_and_jq() {
    let out = r#"[
  {
    "id": 3,
    "login": "octocat",
    "site_admin": false
  },
  {
    "id": 12,
    "login": "hubot",
    "site_admin": true
  }
]"#;
    let t = detect(Some("curl -s https://api.example.com/users | jq ."), out).unwrap();
    assert_eq!(t.kind, TableKind::Json);
    assert_eq!(names(&t), ["id", "login", "site_admin"]);
    assert_eq!(t.cell(1, 2), "true");
}

#[test]
fn csv_file() {
    let out = "date,amount,note\n2025-01-02,12.50,\"lunch, team\"\n2025-01-03,-4,refund\n";
    let t = detect(Some("cat ~/Downloads/expenses.csv"), out).unwrap();
    assert_eq!(t.kind, TableKind::Csv);
    assert_eq!(t.cell(0, 2), "lunch, team");
    assert_eq!(t.columns[1].kind, ColumnKind::Number);
    // Even a header + one row is enough when the file is named.
    assert!(detect(Some("head -2 x.csv"), "a,b\n1,2\n").is_some());
}

#[test]
fn not_tables() {
    let cases: &[(&str, &str)] = &[
        (
            "git log --oneline -3",
            "ea85078 Fold command output (#5)\n35bfd4b Command blocks (#4)\n7a1f9d8 Add text selection (#3)\n",
        ),
        (
            "cargo build",
            "   Compiling shellscape-table v0.1.0\n    Finished `dev` profile [unoptimized + debuginfo] target(s) in 1.2s\n",
        ),
        (
            "cat README.md",
            "# Shellscape\n\nA terminal, for people who live in servers.\n\n- fast, native\n- tables, remote files\n",
        ),
        (
            "make",
            "cc -O2 -c a.c, b.c\ncc -O2 -c c.c, d.c\ncc -O2 -c e.c, f.c\n",
        ),
        ("echo '{'", "{\n"),
        ("ls nosuch", "ls: nosuch: No such file or directory\n"),
        (
            "docker ps",
            "Cannot connect to the Docker daemon at unix:///var/run/docker.sock. Is the docker daemon running?\n",
        ),
        (
            "docker ps",
            "CONTAINER ID   IMAGE     COMMAND   CREATED   STATUS    PORTS     NAMES\n",
        ),
    ];
    for (cmd, out) in cases {
        assert!(
            detect(Some(cmd), out).is_none(),
            "{cmd} was detected as a table"
        );
    }
}

/// Truncated or mangled output (a block cut short, a resized window) must
/// never panic, whatever the command.
#[test]
fn never_panics_on_fragments() {
    let samples = [
        "USER  PID %CPU COMMAND\njo 1 2.0 a b c\nroot",
        "CONTAINER ID   IMAGE    NAMES\nabc  中文镜像:1   名字\n  x\n",
        "total 8\ndrwxr-xr-x 2 jo jo 4096 Dec 15 21:34 中 文\n-rw-r--r-- 1 jo jo 3, Dec",
        "[{\"a\":1},{\"b\":[1,2,{\"c\":null}]}]",
        "a,\"b\nc\",d\n1,2,3\n\"x",
        "a\tb\n1\t\n\t2\n",
        "Filesystem Size Mounted on\n/dev/x 1G /\n",
    ];
    let cmds = [
        None,
        Some("ls"),
        Some("ls -l"),
        Some("ps aux"),
        Some("docker ps"),
        Some("df -h"),
        Some("cat x.csv"),
        Some("kubectl get po"),
    ];
    for s in samples {
        for (i, _) in s.char_indices() {
            for c in cmds {
                if let Some(t) = detect(c, &s[..i]) {
                    let mut v = TableView::new(&t);
                    for col in 0..t.columns.len() {
                        v.toggle_sort(&t, col);
                    }
                    v.set_filter(&t, "a:1 -x >2 size>1k \"");
                    for r in 0..t.rows.len() {
                        let _ = shellscape_table::row_actions(&t, r);
                    }
                }
            }
        }
    }
}
