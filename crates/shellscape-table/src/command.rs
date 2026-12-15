//! Just enough command-line parsing to use the command as a hint.

/// The last stage of a command line, split into words.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CommandLine {
    /// Basename of the program, after `sudo`, `env`, `time` and `VAR=x`.
    pub program: String,
    pub args: Vec<String>,
    /// Programs the output was piped through, in order.
    pub filters: Vec<String>,
    /// Arguments of the first stage (where the data comes from).
    first_args: Vec<String>,
}

const WRAPPERS: &[&str] = &[
    "sudo", "doas", "env", "time", "command", "builtin", "exec", "nice", "nohup", "noglob",
];

/// Filters that keep lines (and the header) intact.
const SHAPE_KEEPING: &[&str] = &[
    "head", "tail", "sort", "less", "more", "cat", "column", "tee",
];

impl CommandLine {
    pub fn parse(line: &str) -> Self {
        // Only the last command of a list matters (`cd x && ls -l`).
        let last = split_top(line, &["&&", "||", ";"])
            .pop()
            .unwrap_or_default();
        let stages = split_top(&last, &["|"]);
        let mut words: Vec<Vec<String>> = stages.iter().map(|s| strip_wrappers(words(s))).collect();
        words.retain(|w| !w.is_empty());
        let Some(first) = words.first().cloned() else {
            return Self::default();
        };
        let filters = words[1..]
            .iter()
            .map(|w| basename(&w[0]).to_string())
            .collect();
        CommandLine {
            program: basename(&first[0]).to_string(),
            args: first[1..].to_vec(),
            filters,
            first_args: first[1..].to_vec(),
        }
    }

    /// Short flag present, alone or bundled (`-l`, `-la`, `-alh`).
    pub fn has_short_flag(&self, flag: char) -> bool {
        self.args.iter().any(|a| {
            a.starts_with('-') && !a.starts_with("--") && a[1..].chars().any(|c| c == flag)
        })
    }

    /// Whether the first stage's output reaches the screen with its lines
    /// (and header) untouched.
    pub fn output_shape_kept(&self) -> bool {
        self.filters
            .iter()
            .all(|f| SHAPE_KEEPING.contains(&f.as_str()))
    }

    /// Extension of a data file named in the command (`cat x.csv`,
    /// `head -5 data.tsv`, `jq . x.json`), lowercased.
    pub fn data_file_ext(&self) -> Option<&'static str> {
        const EXTS: &[&str] = &["csv", "tsv", "tab", "json", "jsonl", "ndjson"];
        let filter_ok = self.filters.iter().all(|f| {
            SHAPE_KEEPING.contains(&f.as_str()) || matches!(f.as_str(), "jq" | "yq" | "gron")
        });
        if !filter_ok {
            return None;
        }
        self.first_args.iter().rev().find_map(|a| {
            let ext = a.rsplit_once('.')?.1.to_ascii_lowercase();
            EXTS.iter().find(|e| **e == ext).copied()
        })
    }
}

fn basename(p: &str) -> &str {
    p.rsplit('/').next().unwrap_or(p)
}

fn strip_wrappers(mut w: Vec<String>) -> Vec<String> {
    loop {
        let Some(first) = w.first() else { return w };
        let is_assign = first.split_once('=').is_some_and(|(k, _)| {
            !k.is_empty() && k.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        });
        if is_assign || WRAPPERS.contains(&basename(first)) {
            w.remove(0);
            // Drop the wrapper's own flags (`sudo -u root`, `nice -n 5`).
            while w.first().is_some_and(|a| a.starts_with('-')) {
                let f = w.remove(0);
                if matches!(f.as_str(), "-u" | "-g" | "-n") && !w.is_empty() {
                    w.remove(0);
                }
            }
        } else {
            return w;
        }
    }
}

/// Split on top-level separators, outside quotes.
fn split_top(s: &str, seps: &[&str]) -> Vec<String> {
    let mut out = vec![String::new()];
    let mut quote: Option<char> = None;
    let mut chars = s.char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        match quote {
            Some(q) if c == q => quote = None,
            Some(_) => {}
            None if c == '\'' || c == '"' => quote = Some(c),
            None if c == '\\' => {
                out.last_mut().unwrap().push(c);
                if let Some((_, n)) = chars.next() {
                    out.last_mut().unwrap().push(n);
                }
                continue;
            }
            None => {
                if let Some(sep) = seps.iter().find(|sep| s[i..].starts_with(**sep)) {
                    // `||` is not two pipes.
                    if *sep == "|" && s[i..].starts_with("||") {
                        out.last_mut().unwrap().push_str("||");
                        chars.next();
                        continue;
                    }
                    for _ in 1..sep.len() {
                        chars.next();
                    }
                    out.push(String::new());
                    continue;
                }
            }
        }
        out.last_mut().unwrap().push(c);
    }
    out.into_iter().map(|s| s.trim().to_string()).collect()
}

/// Shell-like word splitting (quotes and backslashes; no expansion).
fn words(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut in_word = false;
    let mut quote: Option<char> = None;
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        match quote {
            Some(q) if c == q => quote = None,
            Some('"') if c == '\\' => {
                if let Some(n) = chars.next() {
                    cur.push(n);
                }
            }
            Some(_) => cur.push(c),
            None => match c {
                '\'' | '"' => {
                    quote = Some(c);
                    in_word = true;
                }
                '\\' => {
                    if let Some(n) = chars.next() {
                        cur.push(n);
                    }
                    in_word = true;
                }
                c if c.is_whitespace() => {
                    if in_word {
                        out.push(std::mem::take(&mut cur));
                        in_word = false;
                    }
                }
                _ => {
                    cur.push(c);
                    in_word = true;
                }
            },
        }
    }
    if in_word {
        out.push(cur);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn program_and_flags() {
        let c = CommandLine::parse("sudo -u root LANG=C /bin/ls -lah ~/x");
        assert_eq!(c.program, "ls");
        assert!(c.has_short_flag('l') && c.has_short_flag('h'));
        assert!(!c.has_short_flag('R'));
        assert!(c.output_shape_kept());
    }

    #[test]
    fn last_command_and_pipes() {
        let c = CommandLine::parse("cd /tmp && ps aux | grep 'a|b' | head");
        assert_eq!(c.program, "ps");
        assert_eq!(c.filters, ["grep", "head"]);
        assert!(!c.output_shape_kept());
        assert!(CommandLine::parse("docker ps | head -3").output_shape_kept());
        assert_eq!(CommandLine::parse("false || ls").program, "ls");
    }

    #[test]
    fn data_files() {
        assert_eq!(
            CommandLine::parse("cat 'my data.CSV'").data_file_ext(),
            Some("csv")
        );
        assert_eq!(
            CommandLine::parse("jq . x.json | less").data_file_ext(),
            Some("json")
        );
        assert_eq!(
            CommandLine::parse("grep a x.csv | wc -l").data_file_ext(),
            None
        );
        assert_eq!(CommandLine::parse("vim x.rs").data_file_ext(), None);
    }

    #[test]
    fn words_quotes() {
        assert_eq!(words(r#"a "b c" 'd e' f\ g"#), ["a", "b c", "d e", "f g"]);
        assert_eq!(words(r#""x\"y""#), ["x\"y"]);
    }
}
