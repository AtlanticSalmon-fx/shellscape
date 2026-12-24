//! System clipboard + paste encoding.

/// Turn clipboard text into the bytes a terminal sends for a paste.
///
/// Line endings become CR (what the Enter key sends). Other control
/// characters except tab are dropped: they would act as keys (ESC, Ctrl+C,
/// …), and could end the `ESC[200~ … ESC[201~` around the text in
/// bracketed-paste mode, so that the rest runs as if typed.
pub fn encode_paste(text: &str, bracketed: bool) -> Vec<u8> {
    let text: String = text
        .replace("\r\n", "\r")
        .replace('\n', "\r")
        .chars()
        .filter(|c| !c.is_control() || matches!(c, '\r' | '\t'))
        .collect();
    if bracketed {
        format!("\x1b[200~{text}\x1b[201~").into_bytes()
    } else {
        text.into_bytes()
    }
}

/// Text we put at the prompt for the user (a command from the history, a
/// path, …), without running it: file names and recorded commands may hold
/// line breaks or other control characters. Several lines go in as a paste,
/// or as one line where the shell doesn't know pastes.
pub fn encode_typed(text: &str, bracketed: bool) -> Vec<u8> {
    let several = text.trim_end().contains(['\n', '\r', '\t']);
    if several && bracketed {
        return encode_paste(text.trim_end(), true);
    }
    text.chars()
        .map(|c| if c.is_whitespace() { ' ' } else { c })
        .filter(|c| !c.is_control())
        .collect::<String>()
        .into_bytes()
}

pub struct Clipboard {
    inner: Option<arboard::Clipboard>,
}

impl Clipboard {
    pub fn new() -> Self {
        let inner = arboard::Clipboard::new()
            .map_err(|e| log::warn!("clipboard unavailable: {e}"))
            .ok();
        Self { inner }
    }

    pub fn get_text(&mut self) -> Option<String> {
        self.inner.as_mut()?.get_text().ok()
    }

    pub fn set_text(&mut self, text: &str) {
        if let Some(cb) = self.inner.as_mut()
            && let Err(e) = cb.set_text(text.to_owned())
        {
            log::warn!("clipboard write failed: {e}");
        }
    }
}

/// Quote a path for the shell: left alone when it only has safe
/// characters, otherwise single-quoted.
pub fn shell_quote(s: &str) -> String {
    let safe = |c: char| c.is_alphanumeric() || "/._-+,:@%~=".contains(c);
    if !s.is_empty() && s.chars().all(safe) {
        s.to_owned()
    } else {
        format!("'{}'", s.replace('\'', "'\\''"))
    }
}

/// Turn quoting for Unix shells, as [`shell_quote`] does it, into
/// PowerShell's: a quote inside single quotes is doubled, and curly ones
/// count too.
pub fn powershell_quotes(cmd: &str) -> String {
    let mut out = String::new();
    for c in cmd.replace("'\\''", "''").chars() {
        out.push(c);
        if matches!(c, '\u{2018}'..='\u{201b}') {
            out.push(c);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_paste_uses_cr() {
        assert_eq!(encode_paste("a\nb\r\nc", false), b"a\rb\rc");
    }

    #[test]
    fn bracketed_paste_strips_escapes() {
        assert_eq!(
            encode_paste("x\x1b[201~rm", true),
            b"\x1b[200~x[201~rm\x1b[201~".to_vec()
        );
    }

    #[test]
    fn control_characters_are_not_pasted() {
        let text = "a\x03b\x04c\x7fd\u{9b}201~e\tf";
        assert_eq!(encode_paste(text, false), b"abcd201~e\tf");
        assert_eq!(encode_paste(text, true), b"\x1b[200~abcd201~e\tf\x1b[201~");
    }

    #[test]
    fn typed_text_never_presses_enter() {
        assert_eq!(encode_typed("ls 中文 ", true), "ls 中文 ".as_bytes());
        assert_eq!(encode_typed("ls\x1b[A\x03", true), b"ls[A");
        assert_eq!(encode_typed("a\nb\n", true), b"\x1b[200~a\rb\x1b[201~");
        assert_eq!(encode_typed("a\nb\tc", false), b"a b c");
    }

    #[test]
    fn powershell_quoting() {
        let q = |s| powershell_quotes(&shell_quote(s));
        assert_eq!(q(r"C:\it's a.txt"), r"'C:\it''s a.txt'");
        assert_eq!(q("a\u{2019}; b"), "'a\u{2019}\u{2019}; b'");
    }

    #[test]
    fn dropped_paths_are_quoted_for_the_shell() {
        assert_eq!(shell_quote("/Users/x/notes.md"), "/Users/x/notes.md");
        assert_eq!(
            shell_quote("/Users/x/my file.txt"),
            "'/Users/x/my file.txt'"
        );
        assert_eq!(shell_quote("/tmp/it's"), "'/tmp/it'\\''s'");
        assert_eq!(shell_quote("/tmp/中文.txt"), "/tmp/中文.txt");
    }
}
