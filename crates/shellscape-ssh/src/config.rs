//! A reader for OpenSSH client config (`~/.ssh/config`).
//!
//! Covers what a connection manager needs: the list of host aliases the user
//! has defined, and for each the effective `HostName`, `User`, `Port`,
//! `IdentityFile`s and `ProxyJump`, following OpenSSH's "first value wins"
//! rule across matching `Host` blocks. `Include` is followed (with `*`/`?`
//! wildcards in the file name). `Match` blocks are skipped: their conditions
//! depend on runtime state we can't evaluate here.

use std::path::{Path, PathBuf};

/// How deep `Include` may nest before we stop (OpenSSH uses 16).
const MAX_INCLUDE_DEPTH: usize = 16;

/// One `Host` block (or the implicit block before the first `Host`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Block {
    /// Patterns from the `Host` line; empty for the leading global block.
    patterns: Vec<String>,
    /// `Match` blocks are kept so their lines are not mistaken for globals,
    /// but they never apply.
    is_match: bool,
    /// Lowercased keyword, raw value(s).
    options: Vec<(String, Vec<String>)>,
}

impl Block {
    fn matches(&self, alias: &str) -> bool {
        if self.is_match {
            return false;
        }
        if self.patterns.is_empty() {
            return true;
        }
        let mut any = false;
        for p in &self.patterns {
            if let Some(neg) = p.strip_prefix('!') {
                if wildcard_match(neg, alias) {
                    return false;
                }
            } else if wildcard_match(p, alias) {
                any = true;
            }
        }
        any
    }
}

/// A parsed config file (with its includes inlined).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SshConfig {
    blocks: Vec<Block>,
}

/// The settings that apply to one host alias.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostConfig {
    /// What the user typed / picked in the list.
    pub alias: String,
    /// Real host name or address (`HostName`, `%h` expanded), else the alias.
    pub hostname: String,
    pub user: Option<String>,
    pub port: u16,
    /// `IdentityFile`s in order, `~` and `%d`/`%u`/`%h`/`%r` expanded.
    pub identity_files: Vec<PathBuf>,
    /// `IdentitiesOnly yes`: don't offer agent keys other than the above.
    pub identities_only: bool,
    pub proxy_jump: Option<String>,
}

impl SshConfig {
    /// Parse config text. `Include` directives are resolved relative to
    /// `base_dir` (normally `~/.ssh`); pass `None` to ignore them.
    pub fn parse(text: &str, base_dir: Option<&Path>) -> Self {
        let mut cfg = SshConfig {
            blocks: vec![Block::default()],
        };
        cfg.parse_into(text, base_dir, 0);
        cfg
    }

    /// Read `~/.ssh/config`. A missing file is an empty config.
    pub fn load_user() -> Self {
        let Some(home) = home_dir() else {
            return Self::default();
        };
        let dir = home.join(".ssh");
        Self::load_file(&dir.join("config"), Some(&dir))
    }

    /// Read a config file; unreadable files are treated as empty.
    pub fn load_file(path: &Path, base_dir: Option<&Path>) -> Self {
        let text = std::fs::read_to_string(path).unwrap_or_default();
        Self::parse(&text, base_dir)
    }

    fn parse_into(&mut self, text: &str, base_dir: Option<&Path>, depth: usize) {
        for line in text.lines() {
            let Some((key, args)) = split_line(line) else {
                continue;
            };
            match key.as_str() {
                "host" => self.blocks.push(Block {
                    patterns: args,
                    ..Block::default()
                }),
                "match" => self.blocks.push(Block {
                    is_match: true,
                    ..Block::default()
                }),
                "include" => {
                    let (Some(base), true) = (base_dir, depth < MAX_INCLUDE_DEPTH) else {
                        continue;
                    };
                    let outer = self.blocks.len() - 1;
                    for pattern in args {
                        for file in expand_include(&pattern, base) {
                            if let Ok(t) = std::fs::read_to_string(&file) {
                                // Included lines belong to the current block
                                // until the included file opens its own.
                                self.parse_into(&t, base_dir, depth + 1);
                            }
                        }
                    }
                    // Lines after the Include belong to the block it sat in.
                    if self.blocks.len() - 1 != outer {
                        let b = &self.blocks[outer];
                        let resume = Block {
                            patterns: b.patterns.clone(),
                            is_match: b.is_match,
                            options: Vec::new(),
                        };
                        self.blocks.push(resume);
                    }
                }
                _ => {
                    if let Some(b) = self.blocks.last_mut() {
                        b.options.push((key, args));
                    }
                }
            }
        }
    }

    /// Concrete aliases from `Host` lines, in file order, without duplicates.
    /// Wildcard and negated patterns are left out: they are not something one
    /// can click to connect to.
    pub fn hosts(&self) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for b in self.blocks.iter().filter(|b| !b.is_match) {
            for p in &b.patterns {
                let concrete = !p.starts_with('!') && !p.contains(['*', '?']);
                if concrete && !out.contains(p) {
                    out.push(p.clone());
                }
            }
        }
        out
    }

    /// First value of `key` (lowercase) among blocks matching `alias`.
    fn first(&self, alias: &str, key: &str) -> Option<&[String]> {
        self.blocks
            .iter()
            .filter(|b| b.matches(alias))
            .flat_map(|b| b.options.iter())
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.as_slice())
    }

    /// Effective settings for `alias`. In `IdentityFile`, `%u` is the local
    /// user and `%r` the remote one (falling back to the local user).
    pub fn resolve(&self, alias: &str) -> HostConfig {
        let one = |key: &str| {
            self.first(alias, key)
                .and_then(|v| v.first())
                .map(String::as_str)
        };
        let hostname = one("hostname")
            .map(|h| h.replace("%h", alias).replace("%%", "%"))
            .unwrap_or_else(|| alias.to_string());
        let user = one("user").map(str::to_string);
        let port = one("port").and_then(|p| p.parse().ok()).unwrap_or(22);
        let identities_only = one("identitiesonly").is_some_and(is_yes);
        let proxy_jump = one("proxyjump")
            .filter(|v| !v.eq_ignore_ascii_case("none"))
            .map(str::to_string);

        // Unlike most options, every matching IdentityFile line is kept.
        let local_user = local_user_name();
        let remote_user = user.clone().unwrap_or_else(|| local_user.clone());
        let mut identity_files: Vec<PathBuf> = Vec::new();
        for b in self.blocks.iter().filter(|b| b.matches(alias)) {
            for (k, v) in &b.options {
                if k != "identityfile" {
                    continue;
                }
                let Some(raw) = v.first() else { continue };
                if raw.eq_ignore_ascii_case("none") {
                    continue;
                }
                let expanded = raw
                    .replace("%h", &hostname)
                    .replace("%r", &remote_user)
                    .replace("%u", &local_user);
                let path = expand_home(&expanded);
                if !identity_files.contains(&path) {
                    identity_files.push(path);
                }
            }
        }

        HostConfig {
            alias: alias.to_string(),
            hostname,
            user,
            port,
            identity_files,
            identities_only,
            proxy_jump,
        }
    }
}

impl SshConfig {
    /// Settings for what a user would type after `ssh`: an alias from the
    /// config, `host`, `user@host`, `user@host:port` or
    /// `ssh://user@host:port`. An explicit user or port wins over the
    /// config, like on the `ssh` command line.
    pub fn resolve_destination(&self, dest: &str) -> HostConfig {
        let d = dest.strip_prefix("ssh://").unwrap_or(dest);
        let (user, rest) = match d.rsplit_once('@') {
            Some((u, r)) if !u.is_empty() => (Some(u.to_string()), r),
            _ => (None, d),
        };
        // `host:port`, but not a bare IPv6 address; `[v6]:port` is allowed.
        let (host, port) = if let Some(r) = rest.strip_prefix('[') {
            match r.split_once(']') {
                Some((h, p)) => (h, p.strip_prefix(':').and_then(|p| p.parse().ok())),
                None => (rest, None),
            }
        } else {
            match rest.rsplit_once(':') {
                Some((h, p)) if !h.contains(':') => match p.parse::<u16>() {
                    Ok(p) => (h, Some(p)),
                    Err(_) => (rest, None),
                },
                _ => (rest, None),
            }
        };
        let mut h = self.resolve(host);
        if user.is_some() {
            h.user = user;
        }
        if let Some(p) = port {
            h.port = p;
        }
        h
    }
}

fn is_yes(v: &str) -> bool {
    v.eq_ignore_ascii_case("yes") || v.eq_ignore_ascii_case("true")
}

/// Split a config line into a lowercased keyword and its arguments.
/// Handles `Key value`, `Key=value`, `Key = value`, comments and quotes.
fn split_line(line: &str) -> Option<(String, Vec<String>)> {
    let line = line.trim();
    if line.is_empty() || line.starts_with('#') {
        return None;
    }
    let end = line
        .find(|c: char| c.is_whitespace() || c == '=')
        .unwrap_or(line.len());
    let key = line[..end].to_ascii_lowercase();
    let mut rest = line[end..].trim_start();
    if let Some(r) = rest.strip_prefix('=') {
        rest = r.trim_start();
    }
    Some((key, split_args(rest)))
}

fn split_args(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut in_quotes = false;
    let mut has_token = false;
    for c in s.chars() {
        match c {
            '"' => {
                in_quotes = !in_quotes;
                has_token = true;
            }
            '#' if !in_quotes && !has_token => break,
            c if c.is_whitespace() && !in_quotes => {
                if has_token {
                    out.push(std::mem::take(&mut cur));
                    has_token = false;
                }
            }
            c => {
                cur.push(c);
                has_token = true;
            }
        }
    }
    if has_token {
        out.push(cur);
    }
    out
}

/// OpenSSH-style glob: `*` any run, `?` any one char. Case-insensitive like
/// ssh's host matching.
pub(crate) fn wildcard_match(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.to_lowercase().chars().collect();
    let t: Vec<char> = text.to_lowercase().chars().collect();
    let (mut pi, mut ti) = (0, 0);
    let (mut star, mut mark) = (None, 0);
    while ti < t.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == t[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star = Some(pi);
            mark = ti;
            pi += 1;
        } else if let Some(s) = star {
            pi = s + 1;
            mark += 1;
            ti = mark;
        } else {
            return false;
        }
    }
    p[pi..].iter().all(|&c| c == '*')
}

fn home_dir() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
}

fn local_user_name() -> String {
    std::env::var("USER")
        .or_else(|_| std::env::var("USERNAME"))
        .unwrap_or_default()
}

fn expand_home(p: &str) -> PathBuf {
    let p = match home_dir() {
        Some(h) => p.replace("%d", &h.to_string_lossy()),
        None => p.to_string(),
    };
    match (p.strip_prefix("~/"), home_dir()) {
        (Some(rest), Some(h)) => h.join(rest),
        _ if p == "~" => home_dir().unwrap_or_else(|| PathBuf::from("~")),
        _ => PathBuf::from(p),
    }
}

/// Files an `Include` pattern names, sorted. Relative paths are taken from
/// `base` (ssh uses `~/.ssh` for the user config). Wildcards are supported
/// in the last path component only, which covers `config.d/*`.
fn expand_include(pattern: &str, base: &Path) -> Vec<PathBuf> {
    let p = expand_home(pattern);
    let p = if p.is_absolute() { p } else { base.join(p) };
    let name = p
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    if !name.contains(['*', '?']) {
        return vec![p];
    }
    let Some(dir) = p.parent() else {
        return Vec::new();
    };
    let mut files: Vec<PathBuf> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
        .filter(|e| wildcard_match(&name, &e.file_name().to_string_lossy()))
        .map(|e| e.path())
        .collect();
    files.sort();
    files
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"
# global defaults come last in practice, but a leading block applies too
ServerAliveInterval 30

Host web prod-db
    HostName 10.0.0.5
    User deploy
    Port 2222
    IdentityFile ~/.ssh/id_work

Host "quoted host"
  HostName=example.org

Host *.internal !secret.internal
    User ops
    ProxyJump bastion

Match host something
    User nobody

Host *
    User fallback
    Port 22
    IdentityFile ~/.ssh/id_ed25519
    IdentitiesOnly yes
"#;

    #[test]
    fn lists_concrete_hosts_only() {
        let c = SshConfig::parse(SAMPLE, None);
        assert_eq!(c.hosts(), vec!["web", "prod-db", "quoted host"]);
    }

    #[test]
    fn first_value_wins_and_identity_files_accumulate() {
        let c = SshConfig::parse(SAMPLE, None);
        let h = c.resolve("web");
        assert_eq!(h.hostname, "10.0.0.5");
        assert_eq!(h.user.as_deref(), Some("deploy"));
        assert_eq!(h.port, 2222);
        assert!(h.identities_only);
        assert_eq!(h.identity_files.len(), 2);
        assert!(h.identity_files[0].ends_with(".ssh/id_work"));
        assert!(h.identity_files[1].ends_with(".ssh/id_ed25519"));
    }

    #[test]
    fn wildcards_negation_and_match_blocks() {
        let c = SshConfig::parse(SAMPLE, None);
        let a = c.resolve("db.internal");
        assert_eq!(a.user.as_deref(), Some("ops"));
        assert_eq!(a.proxy_jump.as_deref(), Some("bastion"));
        assert_eq!(a.hostname, "db.internal");
        // Negated pattern excludes the whole block; `Match` never applies.
        let s = c.resolve("secret.internal");
        assert_eq!(s.user.as_deref(), Some("fallback"));
        assert_eq!(s.proxy_jump, None);
    }

    #[test]
    fn equals_syntax_and_quotes() {
        let c = SshConfig::parse(SAMPLE, None);
        assert_eq!(c.resolve("quoted host").hostname, "example.org");
        assert_eq!(
            split_args(r#""a b" c # comment"#),
            vec!["a b".to_string(), "c".to_string()]
        );
    }

    #[test]
    fn hostname_token_expansion() {
        let c = SshConfig::parse("Host *.lan\n  HostName %h.example.com\n", None);
        assert_eq!(c.resolve("nas.lan").hostname, "nas.lan.example.com");
    }

    #[test]
    fn destinations_like_the_ssh_command() {
        let c = SshConfig::parse(SAMPLE, None);
        let h = c.resolve_destination("web");
        assert_eq!((h.hostname.as_str(), h.port), ("10.0.0.5", 2222));
        let h = c.resolve_destination("root@web:2200");
        assert_eq!(h.user.as_deref(), Some("root"));
        assert_eq!((h.hostname.as_str(), h.port), ("10.0.0.5", 2200));
        let h = c.resolve_destination("ssh://me@example.net:2022");
        assert_eq!(h.alias, "example.net");
        assert_eq!((h.user.as_deref(), h.port), (Some("me"), 2022));
        let h = c.resolve_destination("[::1]:2222");
        assert_eq!((h.hostname.as_str(), h.port), ("::1", 2222));
        assert_eq!(c.resolve_destination("fe80::1").hostname, "fe80::1");
    }

    #[test]
    fn glob_matching() {
        assert!(wildcard_match("*", "anything"));
        assert!(wildcard_match("web-?", "WEB-1"));
        assert!(!wildcard_match("web-?", "web-10"));
        assert!(wildcard_match("*.example.*", "a.example.com"));
        assert!(!wildcard_match("*.example.com", "example.com"));
    }

    #[test]
    fn includes_are_followed() {
        let dir = std::env::temp_dir().join(format!("shellscape-sshcfg-{}", std::process::id()));
        let d = dir.join("config.d");
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("a.conf"), "Host alpha\n  Port 2200\n").unwrap();
        std::fs::write(d.join("b.conf"), "Host beta\n  User bob\n").unwrap();
        std::fs::write(d.join("skip.txt"), "Host nope\n").unwrap();
        let main = "Include config.d/*.conf\nHost gamma\n  HostName g.example\n";
        let c = SshConfig::parse(main, Some(&dir));
        assert_eq!(c.hosts(), vec!["alpha", "beta", "gamma"]);
        assert_eq!(c.resolve("alpha").port, 2200);
        assert_eq!(c.resolve("beta").user.as_deref(), Some("bob"));
        std::fs::remove_dir_all(&dir).ok();
    }
}
