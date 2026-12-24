//! "打开" on a file listed in an SSH pane: download it over the pane's
//! existing connection into a temporary folder, then open it with the
//! system's default app (like a local file).

use std::path::{Path, PathBuf};

use shellscape_ssh::{ConnectOptions, SshConfig, sftp};
use winit::event_loop::EventLoopProxy;

use crate::{UserEvent, links};

/// Remote path of `name` from a listing: relative to the directory `ls`
/// was given (if any) and the shell's directory (or the login directory).
pub fn remote_path(cwd: &str, ls_dir: Option<&str>, home: &str, name: &str) -> String {
    let expand = |p: &str| -> String {
        if p == "~" {
            home.to_owned()
        } else if let Some(rest) = p.strip_prefix("~/") {
            sftp::remote_join(home, rest)
        } else {
            p.to_owned()
        }
    };
    let name = expand(name);
    if name.starts_with('/') {
        return name;
    }
    let mut base = cwd.to_owned();
    if let Some(d) = ls_dir {
        let d = expand(d);
        base = if d.starts_with('/') {
            d
        } else {
            sftp::remote_join(&base, &d)
        };
    }
    sftp::remote_join(&base, &name)
}

/// Local copy location: `<dir>/remote/<dest>/<file name>`.
pub fn local_copy(dir: &Path, dest: &str, remote: &str) -> PathBuf {
    let safe: String = dest
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || "@.-_".contains(c) {
                c
            } else {
                '_'
            }
        })
        .collect();
    let file = remote.rsplit('/').find(|s| !s.is_empty()).unwrap_or("");
    dir.join("remote")
        .join(sftp::local_name(&safe).unwrap_or_else(|| "server".into()))
        .join(sftp::local_name(file).unwrap_or_else(|| "file".into()))
}

/// Download and open in the background; progress goes to notices.
pub fn start(
    dest: String,
    cwd: Option<String>,
    ls_dir: Option<String>,
    name: String,
    proxy: EventLoopProxy<UserEvent>,
) {
    std::thread::spawn(move || {
        let say = |text: String, error: bool| {
            let _ = proxy.send_event(UserEvent::Notice(text, error));
        };
        let opts = ConnectOptions::for_destination(&SshConfig::load_user(), &dest);
        let Some(client) = shellscape_ssh::shared_client(&opts) else {
            say(format!("打开失败：还没连上 {dest}"), true);
            return;
        };
        // Not a folder that other users of this machine can get into.
        let dir = match shellscape_pty::private_dir() {
            Ok(d) => d,
            Err(e) => {
                say(format!("打开失败：没有临时文件夹：{e}"), true);
                return;
            }
        };
        let result = (|| {
            let fs = client.sftp()?;
            let home = fs.home().unwrap_or_else(|_| ".".into());
            let cwd = cwd
                .filter(|d| d.starts_with('/'))
                .unwrap_or_else(|| home.clone());
            let remote = remote_path(&cwd, ls_dir.as_deref(), &home, &name);
            let local = local_copy(&dir, &dest, &remote);
            if let Some(parent) = local.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            say(format!("正在从 {dest} 下载 {remote}…"), false);
            fs.download(&remote, &local, &mut |_| true)?;
            Ok::<_, shellscape_ssh::SshError>((remote, local))
        })();
        match result {
            // The server chose the name: never run it.
            Ok((remote, local)) if links::runs(&local) => {
                let _ = links::reveal(&local);
                say(
                    format!(
                        "已下载 {dest}:{remote}。它是程序，没有直接运行，在 {}",
                        local.display()
                    ),
                    false,
                );
            }
            Ok((remote, local)) => match links::open_file(&local) {
                Ok(()) => say(format!("已下载并打开 {dest}:{remote}"), false),
                Err(e) => say(
                    format!("已下载到 {}，但打开失败：{e}", local.display()),
                    true,
                ),
            },
            Err(e) => say(format!("打开失败：{e}"), true),
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths() {
        assert_eq!(remote_path("/srv", None, "/home/u", "a.log"), "/srv/a.log");
        assert_eq!(
            remote_path("/srv", Some("logs"), "/home/u", "a.log"),
            "/srv/logs/a.log"
        );
        assert_eq!(
            remote_path("/srv", Some("/var/log"), "/home/u", "syslog"),
            "/var/log/syslog"
        );
        assert_eq!(
            remote_path("/srv", Some("~/x"), "/home/u", "f"),
            "/home/u/x/f"
        );
        assert_eq!(
            remote_path("/srv", None, "/home/u", "/etc/hosts"),
            "/etc/hosts"
        );
        let copy = |dest, remote| local_copy(Path::new("tmp"), dest, remote);
        assert_eq!(
            copy("me@web:2222", "/srv/a b.txt"),
            Path::new("tmp/remote/me@web_2222/a b.txt")
        );
        assert_eq!(copy("..", "/srv/.."), Path::new("tmp/remote/server/file"));
    }
}
