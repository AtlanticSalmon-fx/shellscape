//! The server sidebar: saved SSH hosts in groups, each with a dot that says
//! whether it answers. Double-click connects in a new tab (and, by default,
//! opens the file browser and monitor once the login is done).
//!
//! Hosts come from two places: `hosts.toml` next to the config file (added
//! from the sidebar, with groups), and every concrete `Host` alias in
//! `~/.ssh/config`, so the list is never empty for people who already use
//! SSH. Pure state; the renderer draws [`Sidebar::view_rows`].

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use shellscape_ssh::Reach;

use crate::menu_model::Entry;

/// Header for hosts without a group (only shown when some have one).
pub const UNGROUPED: &str = "未分组";

/// Two clicks on the same row within this time are a double click.
const DOUBLE_CLICK: Duration = Duration::from_millis(450);

/// Menu / palette ids (see `App::sidebar_command`).
pub const CONNECT: &str = "sidebar-connect:";
/// Connect without opening the file browser and monitor.
pub const SHELL_ONLY: &str = "sidebar-shell:";
/// Opens the group picker for a host.
pub const PICK_GROUP: &str = "sidebar-group:";
/// `sidebar-move:<dest>\t<group>` (empty group = ungrouped).
pub const MOVE: &str = "sidebar-move:";
pub const REMOVE: &str = "sidebar-remove:";
/// Opens the "add host" input.
pub const ADD: &str = "sidebar-add";
/// `sidebar-add-host:<dest>` from that input.
pub const ADD_HOST: &str = "sidebar-add-host:";
pub const EDIT_FILE: &str = "sidebar-edit";
pub const REFRESH: &str = "sidebar-refresh";
pub const TOGGLE: &str = "sidebar-toggle";

/// `hosts.toml`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct HostsFile {
    pub host: Vec<SavedHost>,
    /// `~/.ssh/config` aliases taken out of the sidebar.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub hidden: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SavedHost {
    /// What `ssh` would take: an alias, `user@host` or `user@host:port`.
    pub dest: String,
    /// Shown instead of `dest`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
}

const FILE_HEADER: &str = "\
# Shellscape 服务器侧边栏：保存的主机和分组。
# 在侧边栏里右键主机可以改分组、移除；也可以直接编辑这个文件。
# [[host]]
# dest = \"me@example.com:22\"   # 和 ssh 命令后面写的一样，或 ~/.ssh/config 里的别名
# name = \"博客服务器\"           # 可选，显示的名字
# group = \"生产\"                # 可选，分组
";

impl HostsFile {
    /// `hosts.toml` beside the config file.
    pub fn path(config_path: Option<&Path>) -> Option<PathBuf> {
        Some(config_path?.parent()?.join("hosts.toml"))
    }

    /// A missing file is empty; a broken one is an error to show.
    pub fn load(path: &Path) -> Result<Self, String> {
        match std::fs::read_to_string(path) {
            Ok(t) => toml::from_str(&t).map_err(|e| format!("{}: {e}", path.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(format!("{}: {e}", path.display())),
        }
    }

    pub fn save(&self, path: &Path) -> Result<(), String> {
        let body = toml::to_string(self).map_err(|e| e.to_string())?;
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        }
        std::fs::write(path, format!("{FILE_HEADER}\n{body}"))
            .map_err(|e| format!("{}: {e}", path.display()))
    }

    fn find(&mut self, dest: &str) -> Option<&mut SavedHost> {
        self.host.iter_mut().find(|h| h.dest == dest)
    }

    /// Save a host (again visible if it had been removed). `false` if it
    /// was already listed.
    pub fn add(&mut self, dest: &str, group: Option<String>) -> bool {
        self.hidden.retain(|h| h != dest);
        if self.find(dest).is_some() {
            return false;
        }
        self.host.push(SavedHost {
            dest: dest.to_owned(),
            name: None,
            group,
        });
        true
    }

    /// Put a host in a group (`None` = ungrouped). A `~/.ssh/config` host
    /// gets an entry here to remember it.
    pub fn set_group(&mut self, dest: &str, group: Option<String>) {
        let group = group.filter(|g| !g.trim().is_empty() && g != UNGROUPED);
        match self.find(dest) {
            Some(h) => h.group = group,
            None => {
                self.add(dest, group);
            }
        }
    }

    /// Take a host out of the sidebar. `~/.ssh/config` hosts are hidden
    /// rather than deleted (that file is the user's).
    pub fn remove(&mut self, dest: &str, in_ssh_config: bool) {
        self.host.retain(|h| h.dest != dest);
        if in_ssh_config && !self.hidden.iter().any(|h| h == dest) {
            self.hidden.push(dest.to_owned());
        }
    }
}

/// One host in the list.
#[derive(Debug, Clone, PartialEq)]
pub struct Host {
    pub dest: String,
    pub label: String,
    pub group: Option<String>,
    pub in_ssh_config: bool,
}

/// Saved hosts in file order, then `~/.ssh/config` hosts not saved or
/// hidden.
pub fn merge(file: &HostsFile, ssh_hosts: &[String]) -> Vec<Host> {
    let mut out: Vec<Host> = file
        .host
        .iter()
        .filter(|h| !h.dest.trim().is_empty())
        .map(|h| Host {
            dest: h.dest.clone(),
            label: h.name.clone().unwrap_or_else(|| h.dest.clone()),
            group: h.group.clone().filter(|g| !g.trim().is_empty()),
            in_ssh_config: ssh_hosts.contains(&h.dest),
        })
        .collect();
    for alias in ssh_hosts {
        if !out.iter().any(|h| &h.dest == alias) && !file.hidden.contains(alias) {
            out.push(Host {
                dest: alias.clone(),
                label: alias.clone(),
                group: None,
                in_ssh_config: true,
            });
        }
    }
    out
}

/// A line of the sidebar below its title.
#[derive(Debug, Clone, PartialEq)]
pub enum Row {
    Group {
        name: String,
        count: usize,
        collapsed: bool,
    },
    /// Index into the host list.
    Host(usize),
    /// Shown when there are no hosts at all.
    Empty,
}

/// What a click did.
#[derive(Debug, Clone, PartialEq)]
pub enum Click {
    Nothing,
    /// Opened or closed a group, or selected a host: redraw.
    Changed,
    /// Double click on a host: connect.
    Connect(String),
    /// The title's "+".
    Add,
}

#[derive(Debug, Default)]
pub struct Sidebar {
    pub file: HostsFile,
    ssh_hosts: Vec<String>,
    hosts: Vec<Host>,
    collapsed: HashSet<String>,
    status: HashMap<String, Reach>,
    /// Selected host (`dest`).
    pub selected: Option<String>,
    /// First list row shown (scrolling).
    scroll: usize,
    last_click: Option<(usize, Instant)>,
}

impl Sidebar {
    #[cfg(test)]
    pub fn new(file: HostsFile, ssh_hosts: Vec<String>) -> Self {
        let mut s = Self::default();
        s.set_sources(file, ssh_hosts);
        s
    }

    /// New contents (file edited, `~/.ssh/config` re-read).
    pub fn set_sources(&mut self, file: HostsFile, ssh_hosts: Vec<String>) {
        self.hosts = merge(&file, &ssh_hosts);
        self.file = file;
        self.ssh_hosts = ssh_hosts;
        if let Some(sel) = &self.selected
            && !self.hosts.iter().any(|h| &h.dest == sel)
        {
            self.selected = None;
        }
    }

    pub fn hosts(&self) -> &[Host] {
        &self.hosts
    }

    pub fn host(&self, dest: &str) -> Option<&Host> {
        self.hosts.iter().find(|h| h.dest == dest)
    }

    pub fn is_empty(&self) -> bool {
        self.hosts.is_empty()
    }

    pub fn in_ssh_config(&self, dest: &str) -> bool {
        self.ssh_hosts.iter().any(|h| h == dest)
    }

    pub fn status(&self, dest: &str) -> Option<Reach> {
        self.status.get(dest).copied()
    }

    pub fn set_status(&mut self, results: Vec<(String, Reach)>) {
        self.status.extend(results);
    }

    /// Group names in the order they first appear.
    pub fn groups(&self) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for h in &self.hosts {
            if let Some(g) = &h.group
                && !out.contains(g)
            {
                out.push(g.clone());
            }
        }
        out
    }

    /// Every list row (not just the visible ones). Without any groups the
    /// hosts are a flat list; otherwise ungrouped hosts come last under
    /// [`UNGROUPED`].
    pub fn rows(&self) -> Vec<Row> {
        if self.hosts.is_empty() {
            return vec![Row::Empty];
        }
        let groups = self.groups();
        if groups.is_empty() {
            return (0..self.hosts.len()).map(Row::Host).collect();
        }
        let mut out = Vec::new();
        let section = |name: &str, members: Vec<usize>, out: &mut Vec<Row>| {
            if members.is_empty() {
                return;
            }
            let collapsed = self.collapsed.contains(name);
            out.push(Row::Group {
                name: name.to_owned(),
                count: members.len(),
                collapsed,
            });
            if !collapsed {
                out.extend(members.into_iter().map(Row::Host));
            }
        };
        for g in &groups {
            let members = (0..self.hosts.len())
                .filter(|&i| self.hosts[i].group.as_ref() == Some(g))
                .collect();
            section(g, members, &mut out);
        }
        let loose = (0..self.hosts.len())
            .filter(|&i| self.hosts[i].group.is_none())
            .collect();
        section(UNGROUPED, loose, &mut out);
        out
    }

    /// Rows from the scroll position, at most `fit` of them.
    pub fn visible_rows(&self, fit: usize) -> Vec<Row> {
        self.rows()
            .into_iter()
            .skip(self.scroll)
            .take(fit)
            .collect()
    }

    /// Scroll by `delta` rows (positive = up, like the wheel), keeping at
    /// least the last `fit` rows in view.
    pub fn scroll_by(&mut self, delta: i32, fit: usize) {
        let max = self.rows().len().saturating_sub(fit.max(1));
        let s = (self.scroll as i64 - delta as i64).clamp(0, max as i64);
        self.scroll = s as usize;
    }

    /// The row under the pointer: `line` counts from the first visible list
    /// row (the title is not a list row).
    pub fn row_at(&self, line: usize) -> Option<Row> {
        self.rows().into_iter().nth(self.scroll + line)
    }

    /// A left click on list line `line` (`None` = the title; `on_plus` =
    /// on its "+").
    pub fn click(&mut self, line: Option<usize>, on_plus: bool, now: Instant) -> Click {
        let Some(line) = line else {
            self.last_click = None;
            return if on_plus { Click::Add } else { Click::Nothing };
        };
        let double = self
            .last_click
            .is_some_and(|(l, t)| l == line && now.duration_since(t) <= DOUBLE_CLICK);
        // A third click starts a new pair.
        self.last_click = (!double).then_some((line, now));
        match self.row_at(line) {
            Some(Row::Group { name, .. }) => {
                if !self.collapsed.remove(&name) {
                    self.collapsed.insert(name);
                }
                self.last_click = None;
                Click::Changed
            }
            Some(Row::Host(i)) => {
                let dest = self.hosts[i].dest.clone();
                self.selected = Some(dest.clone());
                if double {
                    Click::Connect(dest)
                } else {
                    Click::Changed
                }
            }
            Some(Row::Empty) => Click::Add,
            None => {
                self.selected = None;
                Click::Changed
            }
        }
    }

    /// Hosts to probe: `(dest, alias)` pairs.
    pub fn probe_targets(&self) -> Vec<String> {
        self.hosts.iter().map(|h| h.dest.clone()).collect()
    }
}

fn entry(id: String, label: &str) -> Entry {
    Entry::Item {
        id,
        label: label.to_owned(),
        accel: None,
        enabled: true,
    }
}

/// Right-click menu of a host.
pub fn host_menu(dest: &str, open_tools: bool) -> Vec<Entry> {
    let mut v = Vec::new();
    if open_tools {
        v.push(entry(
            format!("{CONNECT}{dest}"),
            "连接（终端 + 文件 + 监控）",
        ));
        v.push(entry(format!("{SHELL_ONLY}{dest}"), "只打开终端"));
    } else {
        v.push(entry(format!("{SHELL_ONLY}{dest}"), "连接"));
        v.push(entry(format!("{CONNECT}{dest}"), "连接并打开文件和监控"));
    }
    v.extend([
        Entry::Separator,
        entry(format!("{PICK_GROUP}{dest}"), "移到分组…"),
        entry(format!("{REMOVE}{dest}"), "从侧边栏移除"),
        Entry::Separator,
    ]);
    v.extend(sidebar_menu());
    v
}

/// Right-click menu of the sidebar's empty space and title.
pub fn sidebar_menu() -> Vec<Entry> {
    vec![
        entry(ADD.into(), "添加服务器…"),
        entry(REFRESH.into(), "刷新在线状态"),
        entry(EDIT_FILE.into(), "编辑 hosts.toml"),
        entry(TOGGLE.into(), "隐藏侧边栏"),
    ]
}

/// Whether a menu id is one of the sidebar's.
pub fn is_command(id: &str) -> bool {
    id.starts_with("sidebar-")
}

/// How often the status dots are refreshed.
const PROBE_EVERY: Duration = Duration::from_secs(60);
/// How long one host may take to answer.
const PROBE_TIMEOUT: Duration = Duration::from_secs(3);

/// Checks in the background which hosts answer, every minute and
/// whenever the host list changes. An empty list pauses it.
pub struct Prober {
    tx: std::sync::mpsc::Sender<Vec<String>>,
}

impl Prober {
    /// `report` gets `(dest, reach)` for every host after each round.
    pub fn spawn(report: impl Fn(Vec<(String, Reach)>) + Send + 'static) -> Self {
        let (tx, rx) = std::sync::mpsc::channel::<Vec<String>>();
        let spawned = std::thread::Builder::new()
            .name("host-probe".into())
            .spawn(move || {
                use std::sync::mpsc::RecvTimeoutError;
                let mut targets: Vec<String> = Vec::new();
                loop {
                    let wait = if targets.is_empty() {
                        Duration::MAX
                    } else {
                        PROBE_EVERY
                    };
                    match rx.recv_timeout(wait) {
                        Ok(t) => targets = t,
                        Err(RecvTimeoutError::Timeout) => {}
                        Err(RecvTimeoutError::Disconnected) => return,
                    }
                    // Only the newest list matters.
                    while let Ok(t) = rx.try_recv() {
                        targets = t;
                    }
                    if !targets.is_empty() {
                        report(probe_all(&targets));
                    }
                }
            });
        if let Err(e) = spawned {
            log::warn!("host status thread: {e}");
        }
        Self { tx }
    }

    /// Probe these hosts now and then every minute.
    pub fn set(&self, targets: Vec<String>) {
        let _ = self.tx.send(targets);
    }
}

/// Probe every destination at once (one short-lived thread each).
fn probe_all(dests: &[String]) -> Vec<(String, Reach)> {
    let config = shellscape_ssh::SshConfig::load_user();
    let handles: Vec<_> = dests
        .iter()
        .map(|d| {
            let host = config.resolve_destination(d);
            let d = d.clone();
            std::thread::spawn(move || {
                let r = shellscape_ssh::probe(&host, PROBE_TIMEOUT);
                (d, r)
            })
        })
        .collect();
    handles.into_iter().filter_map(|h| h.join().ok()).collect()
}

/// The group picker's palette rows for `dest`: every existing group, then
/// "ungrouped". Typing a new name creates that group.
pub fn group_items(sidebar: &Sidebar, dest: &str) -> Vec<crate::palette::Item> {
    let current = sidebar.host(dest).and_then(|h| h.group.clone());
    let mut out: Vec<_> = sidebar
        .groups()
        .into_iter()
        .map(|g| crate::palette::Item {
            id: format!("{MOVE}{dest}\t{g}"),
            hint: (current.as_ref() == Some(&g)).then(|| "当前".to_owned()),
            keywords: g.clone(),
            label: g,
        })
        .collect();
    out.push(crate::palette::Item {
        id: format!("{MOVE}{dest}\t"),
        label: UNGROUPED.into(),
        keywords: "none ungrouped".into(),
        hint: current.is_none().then(|| "当前".to_owned()),
    });
    out
}

/// `(dest, group)` from a [`MOVE`] id.
pub fn parse_move(id: &str) -> Option<(&str, Option<&str>)> {
    let (dest, group) = id.strip_prefix(MOVE)?.split_once('\t')?;
    let group = group.trim();
    (!dest.is_empty()).then_some((dest, (!group.is_empty()).then_some(group)))
}

/// A typed destination, cleaned up (`ssh me@host` works too).
pub fn clean_dest(typed: &str) -> Option<String> {
    let t = typed.trim();
    let t = t.strip_prefix("ssh ").map(str::trim).unwrap_or(t);
    (!t.is_empty() && !t.contains(char::is_whitespace)).then(|| t.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(text: &str) -> HostsFile {
        toml::from_str(text).unwrap()
    }

    fn ssh(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn merges_saved_and_ssh_config_hosts() {
        let f = file(
            r#"
            hidden = ["old"]
            [[host]]
            dest = "me@db:2222"
            name = "数据库"
            group = "生产"
            [[host]]
            dest = "web"
            group = "生产"
            "#,
        );
        let hosts = merge(&f, &ssh(&["web", "old", "dev"]));
        let dests: Vec<_> = hosts.iter().map(|h| h.dest.as_str()).collect();
        assert_eq!(dests, ["me@db:2222", "web", "dev"]);
        assert_eq!(hosts[0].label, "数据库");
        assert!(hosts[1].in_ssh_config && !hosts[0].in_ssh_config);
    }

    #[test]
    fn flat_without_groups_sections_with_them() {
        let mut s = Sidebar::new(HostsFile::default(), ssh(&["a", "b"]));
        assert_eq!(s.rows(), vec![Row::Host(0), Row::Host(1)]);
        s.file.set_group("b", Some("测试".into()));
        let f = s.file.clone();
        s.set_sources(f, ssh(&["a", "b"]));
        // "b" is saved now, so it comes first; "a" is ungrouped.
        assert_eq!(
            s.rows(),
            vec![
                Row::Group {
                    name: "测试".into(),
                    count: 1,
                    collapsed: false
                },
                Row::Host(0),
                Row::Group {
                    name: UNGROUPED.into(),
                    count: 1,
                    collapsed: false
                },
                Row::Host(1),
            ]
        );
        assert_eq!(s.hosts()[0].dest, "b");
        assert_eq!(
            Sidebar::new(HostsFile::default(), vec![]).rows(),
            vec![Row::Empty]
        );
    }

    #[test]
    fn clicks_select_collapse_and_double_click_connects() {
        let f =
            file("[[host]]\ndest = \"web\"\ngroup = \"g\"\n[[host]]\ndest = \"db\"\ngroup = \"g\"");
        let mut s = Sidebar::new(f, vec![]);
        let t0 = Instant::now();
        let later = |ms| t0 + Duration::from_millis(ms);
        assert_eq!(s.click(Some(1), false, t0), Click::Changed);
        assert_eq!(s.selected.as_deref(), Some("web"));
        assert_eq!(
            s.click(Some(1), false, later(200)),
            Click::Connect("web".into())
        );
        // Too slow: two single clicks.
        assert_eq!(s.click(Some(2), false, later(1000)), Click::Changed);
        assert_eq!(s.click(Some(2), false, later(2000)), Click::Changed);
        // Clicks on different rows are not a double click.
        assert_eq!(s.click(Some(1), false, later(2100)), Click::Changed);
        // Collapse the group: its hosts disappear.
        assert_eq!(s.click(Some(0), false, later(3000)), Click::Changed);
        assert_eq!(s.rows().len(), 1);
        s.click(Some(0), false, later(4000));
        assert_eq!(s.rows().len(), 3);
        assert_eq!(s.click(None, true, later(5000)), Click::Add);
        assert_eq!(s.click(None, false, later(5000)), Click::Nothing);
        // Below the list: deselect.
        s.click(Some(9), false, later(6000));
        assert_eq!(s.selected, None);
    }

    #[test]
    fn scrolling_stays_in_range() {
        let names: Vec<String> = (0..10).map(|i| format!("h{i}")).collect();
        let mut s = Sidebar::new(HostsFile::default(), names);
        s.scroll_by(-3, 4);
        assert_eq!(s.visible_rows(4)[0], Row::Host(3));
        s.scroll_by(-100, 4);
        assert_eq!(s.visible_rows(4)[0], Row::Host(6));
        assert_eq!(s.row_at(0), Some(Row::Host(6)));
        s.scroll_by(100, 4);
        assert_eq!(s.visible_rows(4)[0], Row::Host(0));
    }

    #[test]
    fn edit_file_round_trips() {
        let dir = std::env::temp_dir().join(format!("ss-sidebar-{}", std::process::id()));
        let path = dir.join("hosts.toml");
        let mut f = HostsFile::default();
        assert!(f.add("me@web", Some("生产".into())));
        assert!(!f.add("me@web", None));
        f.set_group("cfg-alias", Some("测试".into()));
        f.set_group("me@web", Some(UNGROUPED.into()));
        f.remove("gone", true);
        f.save(&path).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.starts_with("# Shellscape"), "{text}");
        let back = HostsFile::load(&path).unwrap();
        assert_eq!(back, f);
        assert_eq!(back.host[0].group, None);
        assert_eq!(back.host[1].group.as_deref(), Some("测试"));
        assert_eq!(back.hidden, ["gone"]);
        // Adding a hidden host shows it again.
        let mut again = back.clone();
        again.add("gone", None);
        assert!(again.hidden.is_empty());
        again.remove("me@web", false);
        assert!(again.hidden.iter().all(|h| h != "me@web"));
        assert!(
            HostsFile::load(&dir.join("missing.toml"))
                .unwrap()
                .host
                .is_empty()
        );
        std::fs::write(&path, "host = 3").unwrap();
        assert!(HostsFile::load(&path).is_err());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn ids_and_typed_destinations() {
        assert_eq!(
            parse_move("sidebar-move:me@h:22\t生产"),
            Some(("me@h:22", Some("生产")))
        );
        assert_eq!(parse_move("sidebar-move:web\t"), Some(("web", None)));
        assert_eq!(parse_move("sidebar-move:\tx"), None);
        assert_eq!(
            clean_dest("  ssh  me@host:2222 "),
            Some("me@host:2222".into())
        );
        assert_eq!(clean_dest("web"), Some("web".into()));
        assert_eq!(clean_dest("two words"), None);
        assert_eq!(clean_dest("   "), None);
        let s = Sidebar::new(file("[[host]]\ndest = \"web\"\ngroup = \"g\""), ssh(&["x"]));
        let items = group_items(&s, "web");
        assert_eq!(items[0].id, "sidebar-move:web\tg");
        assert_eq!(items[0].hint.as_deref(), Some("当前"));
        assert_eq!(items.last().unwrap().label, UNGROUPED);
    }
}
