//! System clipboard + paste encoding.

/// Turn clipboard text into the bytes a terminal sends for a paste.
///
/// Line endings become CR (what the Enter key sends). In bracketed-paste
/// mode the text is wrapped in `ESC[200~ … ESC[201~` and any ESC inside is
/// dropped, so pasted text can't end the bracket early and run as keystrokes.
pub fn encode_paste(text: &str, bracketed: bool) -> Vec<u8> {
    let normalized = text.replace("\r\n", "\r").replace('\n', "\r");
    if bracketed {
        let mut out = b"\x1b[200~".to_vec();
        out.extend(normalized.bytes().filter(|&b| b != 0x1b));
        out.extend_from_slice(b"\x1b[201~");
        out
    } else {
        normalized.into_bytes()
    }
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
}
