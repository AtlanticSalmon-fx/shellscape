//! What a click on a row can do. Actions are plain data; the frontend
//! decides how to run them (and asks before destructive ones).

use crate::{Table, TableKind};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ActionId {
    /// Open a file or directory with the system default app.
    Open,
    /// Show a file in Shellscape's preview pane.
    Preview,
    /// `cd` into a directory.
    Cd,
    /// Terminate a process (`kill`).
    Kill,
    /// Kill a process that won't stop (`kill -9`).
    ForceKill,
    Logs,
    Shell,
    Stop,
    Restart,
    RunImage,
    RemoveImage,
    Describe,
    /// Copy the row's main identifier (pid, id, name, path).
    CopyId,
    /// Copy the whole row, tab-separated.
    CopyRow,
}

impl ActionId {
    pub fn label(self) -> &'static str {
        match self {
            ActionId::Open => "Open",
            ActionId::Preview => "Preview",
            ActionId::Cd => "cd",
            ActionId::Kill => "Kill",
            ActionId::ForceKill => "Force kill",
            ActionId::Logs => "Logs",
            ActionId::Shell => "Shell",
            ActionId::Stop => "Stop",
            ActionId::Restart => "Restart",
            ActionId::RunImage => "Run",
            ActionId::RemoveImage => "Remove",
            ActionId::Describe => "Describe",
            ActionId::CopyId => "Copy",
            ActionId::CopyRow => "Copy row",
        }
    }

    pub fn label_zh(self) -> &'static str {
        match self {
            ActionId::Open => "打开",
            ActionId::Preview => "预览",
            ActionId::Cd => "进入",
            ActionId::Kill => "结束",
            ActionId::ForceKill => "强制结束",
            ActionId::Logs => "日志",
            ActionId::Shell => "进入容器",
            ActionId::Stop => "停止",
            ActionId::Restart => "重启",
            ActionId::RunImage => "运行",
            ActionId::RemoveImage => "删除",
            ActionId::Describe => "详情",
            ActionId::CopyId => "复制",
            ActionId::CopyRow => "复制整行",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ActionKind {
    /// Run this command line in the session's shell (already quoted).
    Run(String),
    /// Open a path, relative to the block's working directory.
    Open(String),
    /// Preview a file (path relative like [`ActionKind::Open`]).
    Preview(String),
    /// Put text on the clipboard.
    Copy(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RowAction {
    pub id: ActionId,
    pub kind: ActionKind,
    /// Changes or stops something: confirm before running.
    pub destructive: bool,
}

impl RowAction {
    fn run(id: ActionId, cmd: String, destructive: bool) -> Self {
        RowAction {
            id,
            kind: ActionKind::Run(cmd),
            destructive,
        }
    }
}

/// Quote for POSIX shells (and fish): bare when safe, else single quotes.
pub fn shell_quote(s: &str) -> String {
    let safe = !s.is_empty()
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || "-_./:=@%+,".contains(c));
    if safe {
        s.to_string()
    } else {
        format!("'{}'", s.replace('\'', r"'\''"))
    }
}

fn first_col(table: &Table, names: &[&str]) -> Option<usize> {
    names.iter().find_map(|n| table.column(n))
}

/// Actions for one row, most useful first. Empty when the row has nothing
/// to act on beyond copying.
pub fn row_actions(table: &Table, row: usize) -> Vec<RowAction> {
    let mut out = Vec::new();
    let cell = |c: Option<usize>| {
        c.map(|c| table.cell(row, c).trim())
            .filter(|s| !s.is_empty())
    };
    // The command line comes from the output's marks, which any program can
    // print: only take a plain name.
    let program = &table.source.program;
    let plain = |c: char| c.is_ascii_alphanumeric() || "._-".contains(c);
    let tool = if program.is_empty() || program.starts_with('-') || !program.chars().all(plain) {
        "docker".to_string()
    } else {
        program.clone()
    };
    let mut id: Option<String> = None;
    match table.kind {
        TableKind::Sockets => {
            // `1201/nginx` (netstat -p) or `users:(("nginx",pid=1201,fd=6))` (ss -p).
            let pid = (0..table.columns.len()).find_map(|c| {
                let v = table.cell(row, c);
                let name = &table.columns[c].name;
                if name.starts_with("PID") {
                    let d: String = v.chars().take_while(char::is_ascii_digit).collect();
                    return (!d.is_empty()).then_some(d);
                }
                let at = v.find("pid=")? + 4;
                let d: String = v[at..].chars().take_while(char::is_ascii_digit).collect();
                (!d.is_empty()).then_some(d)
            });
            if let Some(pid) = pid {
                out.push(RowAction::run(ActionId::Kill, format!("kill {pid}"), true));
                out.push(RowAction::run(
                    ActionId::ForceKill,
                    format!("kill -9 {pid}"),
                    true,
                ));
                id = Some(pid);
            }
        }
        TableKind::Ps | TableKind::Lsof => {
            if let Some(pid) = cell(first_col(table, &["PID"])).filter(|p| p.parse::<u32>().is_ok())
            {
                out.push(RowAction::run(ActionId::Kill, format!("kill {pid}"), true));
                out.push(RowAction::run(
                    ActionId::ForceKill,
                    format!("kill -9 {pid}"),
                    true,
                ));
                id = Some(pid.to_string());
            }
        }
        TableKind::Ls | TableKind::LsLong => {
            if let Some(name) = cell(first_col(table, &["Name"])) {
                let is_dir = cell(first_col(table, &["Type"])) == Some("dir");
                out.push(RowAction {
                    id: ActionId::Open,
                    kind: ActionKind::Open(name.to_string()),
                    destructive: false,
                });
                if !is_dir {
                    out.push(RowAction {
                        id: ActionId::Preview,
                        kind: ActionKind::Preview(name.to_string()),
                        destructive: false,
                    });
                }
                if is_dir {
                    out.push(RowAction::run(
                        ActionId::Cd,
                        format!("cd {}", shell_quote(name)),
                        false,
                    ));
                }
                id = Some(name.to_string());
            }
        }
        TableKind::DockerPs => {
            let name = cell(first_col(table, &["NAMES", "CONTAINER ID", "ID", "NAME"]));
            if let Some(c) = name {
                let q = shell_quote(c);
                out.push(RowAction::run(
                    ActionId::Logs,
                    format!("{tool} logs --tail 200 {q}"),
                    false,
                ));
                out.push(RowAction::run(
                    ActionId::Shell,
                    format!("{tool} exec -it {q} sh"),
                    false,
                ));
                out.push(RowAction::run(
                    ActionId::Restart,
                    format!("{tool} restart {q}"),
                    true,
                ));
                out.push(RowAction::run(
                    ActionId::Stop,
                    format!("{tool} stop {q}"),
                    true,
                ));
                id = Some(c.to_string());
            }
        }
        TableKind::DockerImages => {
            let repo = cell(first_col(table, &["REPOSITORY"]));
            let tag = cell(first_col(table, &["TAG"]));
            let image_id = cell(first_col(table, &["IMAGE ID", "ID"]));
            let reference = match (repo, tag) {
                (Some(r), Some(t)) if r != "<none>" && t != "<none>" => Some(format!("{r}:{t}")),
                (Some(r), _) if r != "<none>" => Some(r.to_string()),
                _ => image_id.map(str::to_string),
            };
            if let Some(r) = reference {
                out.push(RowAction::run(
                    ActionId::RunImage,
                    format!("{tool} run --rm -it {}", shell_quote(&r)),
                    false,
                ));
            }
            if let Some(i) = image_id {
                out.push(RowAction::run(
                    ActionId::RemoveImage,
                    format!("{tool} rmi {}", shell_quote(i)),
                    true,
                ));
                id = Some(i.to_string());
            }
        }
        TableKind::Columns if matches!(table.source.program.as_str(), "kubectl" | "k" | "oc") => {
            id = kube_actions(table, row, &mut out);
        }
        _ => {}
    }
    if let Some(id) = id {
        out.push(RowAction {
            id: ActionId::CopyId,
            kind: ActionKind::Copy(id),
            destructive: false,
        });
    }
    out.push(RowAction {
        id: ActionId::CopyRow,
        kind: ActionKind::Copy(
            table
                .to_tsv(&[row])
                .lines()
                .nth(1)
                .unwrap_or("")
                .to_string(),
        ),
        destructive: false,
    });
    out
}

/// `kubectl get <resource> [-n ns | -A]`: describe, logs for pods.
fn kube_actions(table: &Table, row: usize, out: &mut Vec<RowAction>) -> Option<String> {
    let args = &table.source.args;
    if args.first().map(String::as_str) != Some("get") {
        return None;
    }
    let resource = args
        .iter()
        .skip(1)
        .find(|a| !a.starts_with('-'))?
        .split(',')
        .next()?
        .to_string();
    let name = table
        .column("NAME")
        .map(|c| table.cell(row, c).trim().to_string())
        .filter(|n| !n.is_empty())?;
    // Namespace: the NAMESPACE column (with -A), else the -n flag.
    let ns = table
        .column("NAMESPACE")
        .map(|c| table.cell(row, c).trim().to_string())
        .or_else(|| {
            let i = args.iter().position(|a| a == "-n" || a == "--namespace")?;
            args.get(i + 1).cloned()
        })
        .or_else(|| {
            args.iter()
                .find_map(|a| {
                    a.strip_prefix("--namespace=")
                        .or_else(|| a.strip_prefix("-n"))
                        .filter(|s| !s.is_empty())
                })
                .map(str::to_string)
        });
    let prog = &table.source.program;
    let ns_flag = ns
        .map(|n| format!(" -n {}", shell_quote(&n)))
        .unwrap_or_default();
    // `pods/foo` style names already carry the resource.
    let target = if name.contains('/') {
        shell_quote(&name)
    } else {
        format!("{} {}", shell_quote(&resource), shell_quote(&name))
    };
    out.push(RowAction::run(
        ActionId::Describe,
        format!("{prog} describe {target}{ns_flag}"),
        false,
    ));
    if matches!(resource.as_str(), "po" | "pod" | "pods") {
        out.push(RowAction::run(
            ActionId::Logs,
            format!("{prog} logs --tail 200 {}{ns_flag}", shell_quote(&name)),
            false,
        ));
    }
    Some(name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::detect;

    fn kinds(t: &Table, row: usize) -> Vec<(ActionId, ActionKind)> {
        row_actions(t, row)
            .into_iter()
            .map(|a| (a.id, a.kind))
            .collect()
    }

    #[test]
    fn quoting() {
        assert_eq!(shell_quote("abc-1.2/x"), "abc-1.2/x");
        assert_eq!(shell_quote("my file"), "'my file'");
        assert_eq!(shell_quote("it's"), r"'it'\''s'");
        assert_eq!(shell_quote(""), "''");
        assert_eq!(shell_quote("$(rm -rf ~)"), "'$(rm -rf ~)'");
    }

    #[test]
    fn ps_kill() {
        let t = detect(
            Some("ps"),
            "  PID TTY           TIME CMD\n  501 ttys000    0:00.10 -zsh\n",
        )
        .unwrap();
        let a = row_actions(&t, 0);
        assert_eq!(a[0].kind, ActionKind::Run("kill 501".into()));
        assert!(a[0].destructive);
        assert_eq!(a[2].kind, ActionKind::Copy("501".into()));
    }

    #[test]
    fn ls_open_and_cd() {
        let t = detect(Some("ls -l"), "drwxr-xr-x 2 jo jo 64 Dec 15 21:34 my dir\n").unwrap();
        let a = kinds(&t, 0);
        assert_eq!(a[0], (ActionId::Open, ActionKind::Open("my dir".into())));
        assert_eq!(a[1], (ActionId::Cd, ActionKind::Run("cd 'my dir'".into())));
        let t = detect(
            Some("ls -l"),
            "-rw-r--r-- 1 jo jo 64 Dec 15 21:34 notes.md\n",
        )
        .unwrap();
        let a = kinds(&t, 0);
        assert_eq!(
            a[1],
            (ActionId::Preview, ActionKind::Preview("notes.md".into()))
        );
    }

    #[test]
    fn podman_uses_podman() {
        let out = "CONTAINER ID  IMAGE         NAMES\nabc123        nginx:latest  web\n";
        let t = detect(Some("podman ps"), out).unwrap();
        let a = kinds(&t, 0);
        assert_eq!(a[0].1, ActionKind::Run("podman logs --tail 200 web".into()));
        assert!(
            a.iter()
                .any(|x| x.1 == ActionKind::Run("podman stop web".into()))
        );
    }

    #[test]
    fn docker_images() {
        let out = "REPOSITORY   TAG       IMAGE ID       CREATED       SIZE\n\
                   redis        7         0f3e2f5b4c1a   2 weeks ago   117MB\n\
                   <none>       <none>    9a8b7c6d5e4f   3 weeks ago   1.1GB\n";
        let t = detect(Some("docker images"), out).unwrap();
        assert_eq!(
            kinds(&t, 0)[0].1,
            ActionKind::Run("docker run --rm -it redis:7".into())
        );
        assert_eq!(
            kinds(&t, 1)[0].1,
            ActionKind::Run("docker run --rm -it 9a8b7c6d5e4f".into())
        );
        assert_eq!(
            kinds(&t, 1)[1].1,
            ActionKind::Run("docker rmi 9a8b7c6d5e4f".into())
        );
    }

    #[test]
    fn kubectl() {
        let out = "NAME                     READY   STATUS    RESTARTS   AGE\n\
                   web-7d4b9c8f5d-abcde     1/1     Running   0          2d\n";
        let t = detect(Some("kubectl get pods -n prod"), out).unwrap();
        let a = kinds(&t, 0);
        assert_eq!(
            a[0].1,
            ActionKind::Run("kubectl describe pods web-7d4b9c8f5d-abcde -n prod".into())
        );
        assert_eq!(
            a[1].1,
            ActionKind::Run("kubectl logs --tail 200 web-7d4b9c8f5d-abcde -n prod".into())
        );
        let out = "NAMESPACE   NAME   TYPE        CLUSTER-IP   PORT(S)\nkube        dns    ClusterIP   10.0.0.10    53/UDP\n";
        let t = detect(Some("kubectl get svc -A"), out).unwrap();
        assert_eq!(
            kinds(&t, 0)[0].1,
            ActionKind::Run("kubectl describe svc dns -n kube".into())
        );
    }

    #[test]
    fn sockets_kill_owner() {
        let out = "State  Recv-Q Send-Q Local Address:Port Peer Address:Port Process\n\
LISTEN 0      511          0.0.0.0:80        0.0.0.0:*    users:((\"nginx\",pid=1201,fd=6))\n\
LISTEN 0      128          0.0.0.0:22        0.0.0.0:*\n";
        let t = detect(Some("ss -tlnp"), out).unwrap();
        assert_eq!(t.kind, TableKind::Sockets);
        assert_eq!(t.cell(0, 3), "0.0.0.0:80");
        assert_eq!(kinds(&t, 0)[0].1, ActionKind::Run("kill 1201".into()));
        assert_eq!(kinds(&t, 1)[0].0, ActionId::CopyRow);
        let out = "COMMAND PID USER   FD   TYPE DEVICE SIZE/OFF NODE NAME\n\
node     77 jo     23u  IPv6    0x1      0t0  TCP *:3000 (LISTEN)\n";
        let t = detect(Some("lsof -i :3000"), out).unwrap();
        assert_eq!(t.kind, TableKind::Lsof);
        assert_eq!(kinds(&t, 0)[0].1, ActionKind::Run("kill 77".into()));
    }

    #[test]
    fn json_only_copies() {
        let t = detect(None, "[{\"a\":1,\"b\":\"x\"}]").unwrap();
        assert_eq!(
            kinds(&t, 0),
            [(ActionId::CopyRow, ActionKind::Copy("1\tx".into()))]
        );
    }

    #[test]
    fn only_a_plain_program_name_is_run() {
        let out = "CONTAINER ID   IMAGE   COMMAND   CREATED   STATUS   PORTS   NAMES\n\
                   0123456789ab   nginx   \"x\"       1h ago    Up 1h            web\n";
        let mut t = detect(Some("docker ps"), out).unwrap();
        for bad in ["x;id;", "$(id)", "a b", "-x"] {
            t.source.program = bad.into();
            for (_, kind) in kinds(&t, 0) {
                if let ActionKind::Run(cmd) = kind {
                    assert!(cmd.starts_with("docker "), "{cmd}");
                }
            }
        }
    }
}
