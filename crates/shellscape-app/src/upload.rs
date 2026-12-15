//! Drop a file on a remote (SSH) pane to upload it there over SFTP, on the
//! pane's existing connection. Progress and the result show as notices;
//! when done the remote path is typed at the prompt, just like dropping a
//! file on a local pane types its local path.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use shellscape_core::SessionId;
use shellscape_ssh::{ConnectOptions, SshConfig, sftp};
use winit::event_loop::EventLoopProxy;

use crate::UserEvent;
use crate::clipboard::shell_quote;

/// How often progress notices may update.
const PROGRESS_EVERY: Duration = Duration::from_millis(500);

/// Where an upload goes: the pane's directory if the remote shell reports
/// one (OSC 7), else the login directory.
pub fn target_dir(pane_cwd: Option<&str>, home: impl FnOnce() -> Option<String>) -> Option<String> {
    pane_cwd
        .filter(|d| d.starts_with('/'))
        .map(str::to_owned)
        .or_else(home)
}

/// Upload `local` to the server of `pane` in the background.
pub fn start(
    pane: SessionId,
    dest: String,
    pane_cwd: Option<String>,
    local: PathBuf,
    proxy: EventLoopProxy<UserEvent>,
) {
    std::thread::spawn(move || {
        let say = |text: String, error: bool| {
            if error {
                log::warn!("upload: {text}");
            } else {
                log::info!("upload: {text}");
            }
            let _ = proxy.send_event(UserEvent::Notice(text, error));
        };
        let name = local
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| local.display().to_string());
        log::info!("upload: {} -> {dest}", local.display());
        let opts = ConnectOptions::for_destination(&SshConfig::load_user(), &dest);
        let Some(client) = shellscape_ssh::shared_client(&opts) else {
            say(format!("上传失败：还没连上 {dest}"), true);
            return;
        };
        let result = (|| {
            log::debug!("upload: opening sftp");
            let fs = client.sftp()?;
            log::debug!("upload: sftp open");
            let dir =
                target_dir(pane_cwd.as_deref(), || fs.home().ok()).unwrap_or_else(|| ".".into());
            let remote = sftp::remote_join(&dir, &name);
            say(format!("正在上传 {name} → {dest}:{dir}"), false);
            let transfer = shellscape_ssh::transfers::begin(format!("上传 {name} → {dest}"));
            let mut last = Instant::now();
            fs.upload(&local, &remote, &mut |p| {
                let go_on = transfer.update(p.done, p.total);
                if go_on && last.elapsed() >= PROGRESS_EVERY {
                    last = Instant::now();
                    say(
                        format!(
                            "正在上传 {name}：{}　（命令面板「取消传输」可停止）",
                            transfer.progress_text(p.total)
                        ),
                        false,
                    );
                }
                go_on
            })?;
            Ok::<_, shellscape_ssh::SshError>(remote)
        })();
        match result {
            Ok(remote) => {
                say(format!("已上传到 {dest}:{remote}"), false);
                let _ = proxy.send_event(UserEvent::TypeInto(
                    pane,
                    format!("{} ", shell_quote(&remote)),
                ));
            }
            Err(shellscape_ssh::SshError::Cancelled) => say(format!("已取消上传 {name}"), false),
            Err(e) => say(format!("上传 {name} 失败：{e}"), true),
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn upload_goes_to_the_pane_directory_or_home() {
        let home = || Some("/home/me".to_string());
        assert_eq!(target_dir(Some("/srv/app"), home), Some("/srv/app".into()));
        assert_eq!(target_dir(None, home), Some("/home/me".into()));
        // Not an absolute remote path (e.g. unknown): fall back to home.
        assert_eq!(target_dir(Some(""), home), Some("/home/me".into()));
    }
}
