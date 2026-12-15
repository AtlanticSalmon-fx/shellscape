//! Color theme: the 16 ANSI colors plus foreground, background, cursor and
//! selection. Programs can still override colors at runtime (OSC 4/10/11);
//! the theme is what they start from.

use crate::Rgb;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Theme {
    pub foreground: Rgb,
    pub background: Rgb,
    /// Cursor block color; `None` = the foreground.
    pub cursor: Option<Rgb>,
    /// Selection highlight; `None` = the built-in blue.
    pub selection: Option<Rgb>,
    /// Black, red, green, yellow, blue, magenta, cyan, white, then the
    /// bright variants in the same order.
    pub ansi: [Rgb; 16],
}

impl Default for Theme {
    fn default() -> Self {
        Self {
            foreground: Rgb::new(0xd8, 0xdb, 0xe0),
            background: Rgb::new(0x16, 0x18, 0x1d),
            cursor: None,
            selection: None,
            ansi: [
                Rgb::new(0x1d, 0x1f, 0x21),
                Rgb::new(0xcc, 0x66, 0x66),
                Rgb::new(0xb5, 0xbd, 0x68),
                Rgb::new(0xf0, 0xc6, 0x74),
                Rgb::new(0x81, 0xa2, 0xbe),
                Rgb::new(0xb2, 0x94, 0xbb),
                Rgb::new(0x8a, 0xbe, 0xb7),
                Rgb::new(0xc5, 0xc8, 0xc6),
                Rgb::new(0x66, 0x66, 0x66),
                Rgb::new(0xd5, 0x4e, 0x53),
                Rgb::new(0xb9, 0xca, 0x4a),
                Rgb::new(0xe7, 0xc5, 0x47),
                Rgb::new(0x7a, 0xa6, 0xda),
                Rgb::new(0xc3, 0x97, 0xd8),
                Rgb::new(0x70, 0xc0, 0xb1),
                Rgb::new(0xea, 0xea, 0xea),
            ],
        }
    }
}

impl Rgb {
    /// Parse `#rrggbb`, `rrggbb`, `#rgb` or `0xrrggbb`.
    pub fn parse_hex(s: &str) -> Option<Rgb> {
        let s = s.trim();
        let h = s
            .strip_prefix('#')
            .or_else(|| s.strip_prefix("0x"))
            .or_else(|| s.strip_prefix("0X"))
            .unwrap_or(s);
        if !h.chars().all(|c| c.is_ascii_hexdigit()) {
            return None;
        }
        let byte = |i: usize| u8::from_str_radix(&h[i..i + 2], 16).ok();
        match h.len() {
            6 => Some(Rgb::new(byte(0)?, byte(2)?, byte(4)?)),
            3 => {
                let d = |i: usize| u8::from_str_radix(&h[i..i + 1], 16).ok().map(|v| v * 17);
                Some(Rgb::new(d(0)?, d(1)?, d(2)?))
            }
            _ => None,
        }
    }

    /// `#rrggbb`.
    pub fn to_hex(self) -> String {
        format!("#{:02x}{:02x}{:02x}", self.r, self.g, self.b)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_round_trip() {
        assert_eq!(Rgb::parse_hex("#1d1F21"), Some(Rgb::new(0x1d, 0x1f, 0x21)));
        assert_eq!(Rgb::parse_hex("0xffffff"), Some(Rgb::new(255, 255, 255)));
        assert_eq!(Rgb::parse_hex("#f0a"), Some(Rgb::new(0xff, 0x00, 0xaa)));
        assert_eq!(Rgb::parse_hex("#12345"), None);
        assert_eq!(Rgb::parse_hex("red"), None);
        assert_eq!(Rgb::new(1, 2, 255).to_hex(), "#0102ff");
    }
}
