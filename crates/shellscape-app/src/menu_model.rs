//! What the menus contain, independent of how they are shown (native menus
//! via `muda` on macOS/Windows; a drawn menu could reuse this elsewhere).
//!
//! Item ids are script step names (see [`crate::script`]), so a menu click
//! and a scripted step run the same code. Context-menu items that act on
//! the clicked command block start with `ctx-`.

use crate::script::{Step, parse_step};
use crate::shortcuts::{Action, Keymap};

#[derive(Debug, Clone, PartialEq)]
pub enum Entry {
    Item {
        id: String,
        label: String,
        /// Shortcut shown next to the label (see [`Keymap::accelerator`]).
        accel: Option<String>,
        enabled: bool,
    },
    Separator,
}

/// Context-menu ids for the block under the pointer.
pub const CTX_COPY_OUTPUT: &str = "ctx-copy-output";
pub const CTX_TOGGLE_FOLD: &str = "ctx-toggle-fold";
pub const CTX_RERUN: &str = "ctx-rerun";
pub const CTX_TABLE: &str = "ctx-table";
pub const CTX_OPEN_LINK: &str = "ctx-open-link";
pub const CTX_COPY_LINK: &str = "ctx-copy-link";
pub const CTX_PREVIEW: &str = "ctx-preview";

fn item(id: &str, label: &str, keys: &Keymap) -> Entry {
    let accel = match parse_step(id) {
        Ok(Step::Action(a)) => keys.accelerator(a),
        _ => None,
    };
    Entry::Item {
        id: id.to_owned(),
        label: label.to_owned(),
        accel,
        enabled: true,
    }
}

fn disabled(mut e: Entry, on: bool) -> Entry {
    if let Entry::Item { enabled, .. } = &mut e {
        *enabled = on;
    }
    e
}

/// Menu id that opens an SSH tab to a destination.
pub const SSH_PREFIX: &str = "ssh:";

/// The SSH destination behind a menu id, if it is one.
pub fn ssh_destination(id: &str) -> Option<&str> {
    id.strip_prefix(SSH_PREFIX).filter(|d| !d.is_empty())
}

/// Opens the resource monitor for the focused pane's server.
pub const REMOTE_MONITOR: &str = "remote-monitor";

/// Opens the file browser for the focused pane's server.
pub const REMOTE_FILES: &str = "remote-files";

/// Writes logs and crash reports into one file in Downloads.
pub const EXPORT_DIAGNOSTICS: &str = "export-diagnostics";

/// Cancels every running upload and download.
pub const CANCEL_TRANSFERS: &str = "cancel-transfers";

/// Menu ids handled by the remote features rather than by a keymap action.
#[cfg(test)]
pub fn is_remote_command(id: &str) -> bool {
    ssh_destination(id).is_some()
        || id == REMOTE_MONITOR
        || id == REMOTE_FILES
        || id == CANCEL_TRANSFERS
        || id == EXPORT_DIAGNOSTICS
        || crate::sidebar::is_command(id)
}

/// "连接" menu: the monitor for the current server, then one item per host
/// alias in `~/.ssh/config`.
pub fn connections(hosts: &[String]) -> Vec<Entry> {
    let mut v = vec![
        Entry::Item {
            id: REMOTE_MONITOR.into(),
            label: "当前服务器的资源监控".into(),
            accel: None,
            enabled: true,
        },
        Entry::Item {
            id: REMOTE_FILES.into(),
            label: "浏览当前服务器的文件".into(),
            accel: None,
            enabled: true,
        },
        Entry::Item {
            id: CANCEL_TRANSFERS.into(),
            label: "取消所有传输".into(),
            accel: None,
            enabled: true,
        },
        Entry::Item {
            id: crate::sidebar::ADD.into(),
            label: "添加服务器到侧边栏…".into(),
            accel: None,
            enabled: true,
        },
        Entry::Separator,
    ];
    v.extend(host_entries(hosts));
    v
}

fn host_entries(hosts: &[String]) -> Vec<Entry> {
    if hosts.is_empty() {
        return vec![Entry::Item {
            id: SSH_PREFIX.into(),
            label: "~/.ssh/config 里还没有主机".into(),
            accel: None,
            enabled: false,
        }];
    }
    hosts
        .iter()
        .map(|h| Entry::Item {
            id: format!("{SSH_PREFIX}{h}"),
            label: h.clone(),
            accel: None,
            enabled: true,
        })
        .collect()
}

/// The menu bar (macOS): title and entries of each menu after the app menu.
/// `hosts` are the SSH aliases for the "连接" menu.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub fn menubar(keys: &Keymap, hosts: &[String]) -> Vec<(&'static str, Vec<Entry>)> {
    use Entry::Separator;
    vec![
        (
            "编辑",
            vec![
                item("copy", "复制", keys),
                item("paste", "粘贴", keys),
                Separator,
                item("copy-last-output", "复制上一条命令的输出", keys),
                Separator,
                item("find-open", "查找…", keys),
                item("find-next", "查找下一个", keys),
                item("find-prev", "查找上一个", keys),
                Separator,
                item("action:clear", "清屏并清空回滚区", keys),
            ],
        ),
        (
            "Shell",
            vec![
                item("new-tab", "新建标签页", keys),
                item("split-right", "左右分屏", keys),
                item("split-down", "上下分屏", keys),
                Separator,
                item("guide", "常用命令向导…", keys),
                Separator,
                item("close", "关闭窗格", keys),
            ],
        ),
        ("连接", connections(hosts)),
        (
            "显示",
            vec![
                item("palette", "命令面板…", keys),
                item("history", "历史命令…", keys),
                item("welcome", "新手引导…", keys),
                item("market", "插件和主题市场…", keys),
                item("sidebar", "显示/隐藏服务器侧边栏", keys),
                Separator,
                item("prev-prompt", "上一个提示符", keys),
                item("next-prompt", "下一个提示符", keys),
                Separator,
                item("fold", "折叠/展开上一条命令的输出", keys),
                item("fold-all", "全部折叠/展开", keys),
                Separator,
                item("action:font-bigger", "放大字体", keys),
                item("action:font-smaller", "缩小字体", keys),
                item("action:font-reset", "实际大小", keys),
                Separator,
                item("table", "以表格查看上一条命令的输出", keys),
            ],
        ),
        (
            "窗口",
            vec![
                item("prev-tab", "上一个标签页", keys),
                item("next-tab", "下一个标签页", keys),
                Separator,
                item("focus-left", "切到左边窗格", keys),
                item("focus-right", "切到右边窗格", keys),
                item("focus-up", "切到上边窗格", keys),
                item("focus-down", "切到下边窗格", keys),
            ],
        ),
        (
            "帮助",
            vec![Entry::Item {
                id: EXPORT_DIAGNOSTICS.into(),
                label: "导出诊断日志…".into(),
                accel: None,
                enabled: true,
            }],
        ),
    ]
}

/// What was right-clicked.
#[derive(Debug, Clone, Default)]
pub struct ContextInfo {
    pub has_selection: bool,
    /// A finished block with output is under the pointer.
    pub block_has_output: bool,
    pub block_folded: bool,
    /// Its output was recognised as a table.
    pub block_has_table: bool,
    /// Its command line, if it can be run again.
    pub rerun: Option<String>,
    /// A link (URL or existing file) under the pointer, as text.
    pub link: Option<String>,
    /// A file under the pointer that can be previewed.
    pub preview: Option<String>,
}

pub fn context_menu(info: &ContextInfo, keys: &Keymap) -> Vec<Entry> {
    use Entry::Separator;
    let mut v = Vec::new();
    if let Some(path) = &info.preview {
        let name = path
            .rsplit(['/', '\\'])
            .find(|s| !s.is_empty())
            .unwrap_or(path);
        let short: String = name.chars().take(40).collect();
        let more = if name.chars().count() > 40 { "…" } else { "" };
        v.push(item(CTX_PREVIEW, &format!("预览 {short}{more}"), keys));
        if info.link.is_none() {
            v.push(Separator);
        }
    }
    if let Some(link) = &info.link {
        let short: String = link.chars().take(50).collect();
        let more = if link.chars().count() > 50 { "…" } else { "" };
        v.extend([
            item(CTX_OPEN_LINK, &format!("打开 {short}{more}"), keys),
            item(CTX_COPY_LINK, "复制链接", keys),
            Separator,
        ]);
    }
    v.extend([
        disabled(item("copy", "复制", keys), info.has_selection),
        item("paste", "粘贴", keys),
        Separator,
        disabled(
            item(CTX_COPY_OUTPUT, "复制这条命令的输出", keys),
            info.block_has_output,
        ),
        disabled(
            item(
                CTX_TOGGLE_FOLD,
                if info.block_folded {
                    "展开这条命令的输出"
                } else {
                    "折叠这条命令的输出"
                },
                keys,
            ),
            info.block_has_output,
        ),
    ]);
    let rerun = match &info.rerun {
        Some(cmd) => {
            let short: String = cmd.chars().take(40).collect();
            let more = if cmd.chars().count() > 40 { "…" } else { "" };
            item(CTX_RERUN, &format!("重新运行 “{short}{more}”"), keys)
        }
        None => disabled(item(CTX_RERUN, "重新运行这条命令", keys), false),
    };
    v.push(rerun);
    if info.block_has_table {
        v.push(item(CTX_TABLE, "以表格查看", keys));
    }
    v.extend([
        Separator,
        item("split-right", "左右分屏", keys),
        item("split-down", "上下分屏", keys),
        item("new-tab", "新建标签页", keys),
        Separator,
        item("close", "关闭窗格", keys),
    ]);
    v
}

/// English words to search each command by, beyond its id.
fn keywords(id: &str) -> &'static str {
    match id {
        "copy-last-output" => "output result",
        "split-right" => "vertical pane",
        "split-down" => "horizontal pane",
        "close" => "pane tab exit kill",
        "fold" | "fold-all" => "collapse expand unfold output",
        "prev-prompt" | "next-prompt" => "jump command block",
        "palette" => "command search",
        "settings" => "settings preferences options font theme 偏好 设置",
        "welcome" => "welcome tour onboarding help tips 欢迎 帮助 入门",
        "guide" => {
            "guide wizard form builder ssh scp tar docker git find 向导 表单 生成 命令 帮我写"
        }
        "action:clear" => "clear cls reset scrollback buffer",
        "action:font-bigger" | "action:font-smaller" | "action:font-reset" => "zoom font size",
        "table" => "table grid sort filter ls ps docker json csv",
        "sidebar" => "sidebar servers hosts ssh panel 侧边栏 服务器 主机 列表",
        "market" => {
            "plugins themes market store extensions install update 插件 主题 配色 市场 安装 更新 扩展"
        }
        _ => "",
    }
}

/// Everything the command palette offers: menu bar commands (SSH hosts
/// from `hosts` included), then tabs.
pub fn palette_items(
    keys: &Keymap,
    tabs: &[String],
    hosts: &[String],
) -> Vec<crate::palette::Item> {
    let mut out = Vec::new();
    for (menu, entries) in menubar(keys, hosts) {
        for e in entries {
            if let Entry::Item {
                id,
                label,
                accel,
                enabled,
            } = e
            {
                if id == "palette" || !enabled {
                    continue;
                }
                let words = match ssh_destination(&id) {
                    Some(host) => format!("ssh connect remote server {host}"),
                    None if id == REMOTE_MONITOR => {
                        "monitor cpu memory disk network top process server ssh".into()
                    }
                    None if id == REMOTE_FILES => {
                        "files browse sftp download preview finder server ssh".into()
                    }
                    None if id == EXPORT_DIAGNOSTICS => {
                        "export logs crash report diagnostics bug 日志 崩溃 诊断 导出".into()
                    }
                    None if id == crate::sidebar::ADD => {
                        "add server host sidebar ssh 添加 服务器 主机 侧边栏".into()
                    }
                    None if id == CANCEL_TRANSFERS => {
                        "cancel stop upload download transfer sftp 取消 传输 上传 下载".into()
                    }
                    None => format!("{} {}", id.replace('-', " "), keywords(&id)),
                };
                out.push(crate::palette::Item {
                    id,
                    label: format!("{menu}：{label}"),
                    keywords: words,
                    hint: accel,
                });
            }
        }
    }
    out.push(crate::palette::Item {
        id: "settings".into(),
        label: "Shellscape：设置…".into(),
        keywords: format!("settings {}", keywords("settings")),
        hint: keys.accelerator(Action::Settings),
    });
    out.push(crate::palette::Item {
        id: "settings:colors.scheme".into(),
        label: "Shellscape：浏览配色方案（实时预览）…".into(),
        keywords: "theme themes gallery color scheme colors preview 配色 主题 颜色 预览".into(),
        hint: None,
    });
    for (i, title) in tabs.iter().enumerate() {
        out.push(crate::palette::Item {
            id: format!("tab:{}", i + 1),
            label: format!("切换到标签页 {}：{title}", i + 1),
            keywords: format!("tab {title}"),
            hint: keys.accelerator(Action::SelectTab(i)),
        });
    }
    out
}

/// The action behind a (non-context) menu id.
pub fn action(id: &str) -> Option<Action> {
    match parse_step(id) {
        Ok(Step::Action(a)) => Some(a),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keys() -> Keymap {
        Keymap::new(true, &Default::default(), &mut Vec::new())
    }

    #[test]
    fn every_menubar_item_is_an_action_with_its_shortcut() {
        let keys = keys();
        for (_, entries) in menubar(&keys, &["web".into()]) {
            for e in entries {
                if let Entry::Item { id, accel, .. } = e {
                    if is_remote_command(&id) {
                        continue;
                    }
                    let a = action(&id).unwrap_or_else(|| panic!("{id} has no action"));
                    assert_eq!(accel, keys.accelerator(a), "{id}");
                    // The tour and the market are opened rarely; they need
                    // no key of their own.
                    assert!(
                        accel.is_some() || id == "welcome" || id == "market",
                        "{id} should show a shortcut"
                    );
                }
            }
        }
    }

    #[test]
    fn palette_lists_commands_and_tabs() {
        let items = palette_items(&keys(), &["~".into(), "vim".into()], &["web".into()]);
        let web = items
            .iter()
            .find(|i| i.id == "ssh:web")
            .expect("ssh host in palette");
        assert!(web.keywords.contains("ssh"));
        assert!(items.iter().all(|i| i.id != "palette"));
        let split = items.iter().find(|i| i.id == "split-right").unwrap();
        assert_eq!(split.label, "Shell：左右分屏");
        assert_eq!(split.hint.as_deref(), Some("Cmd+D"));
        let tab = items.iter().find(|i| i.id == "tab:2").unwrap();
        assert_eq!(tab.label, "切换到标签页 2：vim");
        assert_eq!(tab.hint.as_deref(), Some("Cmd+2"));
        for i in &items {
            assert!(
                action(&i.id).is_some() || is_remote_command(&i.id),
                "{} runs nothing",
                i.id
            );
        }
    }

    #[test]
    fn context_menu_follows_what_was_clicked() {
        let find = |m: &[Entry], want: &str| {
            m.iter()
                .find_map(|e| match e {
                    Entry::Item {
                        id, label, enabled, ..
                    } if id == want => Some((label.clone(), *enabled)),
                    _ => None,
                })
                .unwrap()
        };
        let plain = context_menu(&ContextInfo::default(), &keys());
        assert!(!find(&plain, "copy").1);
        assert!(!find(&plain, CTX_COPY_OUTPUT).1);
        assert!(!find(&plain, CTX_RERUN).1);
        assert!(
            !plain
                .iter()
                .any(|e| matches!(e, Entry::Item { id, .. } if *id == CTX_OPEN_LINK))
        );

        let info = ContextInfo {
            has_selection: true,
            block_has_output: true,
            block_folded: true,
            block_has_table: true,
            rerun: Some("cargo test --workspace".into()),
            link: Some("https://example.com/docs".into()),
            preview: None,
        };
        let m = context_menu(&info, &keys());
        assert!(find(&m, "copy").1);
        assert_eq!(find(&m, CTX_TOGGLE_FOLD).0, "展开这条命令的输出");
        assert_eq!(
            find(&m, CTX_RERUN),
            ("重新运行 “cargo test --workspace”".into(), true)
        );
        assert_eq!(
            m[0],
            item(CTX_OPEN_LINK, "打开 https://example.com/docs", &keys())
        );
        assert_eq!(find(&m, CTX_TABLE), ("以表格查看".into(), true));
        assert!(
            !plain
                .iter()
                .any(|e| matches!(e, Entry::Item { id, .. } if *id == CTX_TABLE)),
            "no table item when the output isn't a table"
        );
    }

    #[test]
    fn connections_menu_lists_ssh_hosts() {
        let m = connections(&["web".into(), "db-1".into()]);
        assert!(matches!(&m[0], Entry::Item { id, .. } if id == REMOTE_MONITOR));
        let ids: Vec<_> = m
            .iter()
            .filter_map(|e| match e {
                Entry::Item { id, enabled, .. } => Some((id.clone(), *enabled)),
                Entry::Separator => None,
            })
            .collect();
        assert_eq!(
            ids,
            vec![
                (REMOTE_MONITOR.into(), true),
                (REMOTE_FILES.into(), true),
                (CANCEL_TRANSFERS.into(), true),
                (crate::sidebar::ADD.into(), true),
                ("ssh:web".into(), true),
                ("ssh:db-1".into(), true)
            ]
        );
        assert_eq!(ssh_destination("ssh:db-1"), Some("db-1"));
        assert_eq!(ssh_destination("ssh:"), None);
        assert_eq!(ssh_destination("copy"), None);
        // No hosts: one disabled hint.
        assert!(matches!(
            host_entries(&[]).as_slice(),
            [Entry::Item { enabled: false, .. }]
        ));
    }

    #[test]
    fn preview_item_names_the_file() {
        let info = ContextInfo {
            preview: Some("/var/log/nginx/access.log".into()),
            ..ContextInfo::default()
        };
        let m = context_menu(&info, &keys());
        assert!(matches!(&m[0], Entry::Item { id, label, enabled: true, .. }
                if *id == CTX_PREVIEW && label == "预览 access.log"));
        assert!(matches!(m[1], Entry::Separator));
    }
}
