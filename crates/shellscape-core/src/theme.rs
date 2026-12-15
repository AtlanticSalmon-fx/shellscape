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

impl Theme {
    /// White on black with every color at least 7:1 against the
    /// background (WCAG AAA), for `[accessibility] high_contrast`.
    pub fn high_contrast() -> Self {
        Self {
            foreground: Rgb::new(0xff, 0xff, 0xff),
            background: Rgb::new(0x00, 0x00, 0x00),
            cursor: Some(Rgb::new(0xff, 0xff, 0x00)),
            selection: Some(Rgb::new(0x00, 0x4f, 0xc4)),
            ansi: [
                Rgb::new(0x00, 0x00, 0x00),
                Rgb::new(0xff, 0x7a, 0x7a),
                Rgb::new(0x5f, 0xff, 0x5f),
                Rgb::new(0xff, 0xff, 0x5f),
                Rgb::new(0x8c, 0xb4, 0xff),
                Rgb::new(0xff, 0x8c, 0xff),
                Rgb::new(0x5f, 0xff, 0xff),
                Rgb::new(0xff, 0xff, 0xff),
                Rgb::new(0xb0, 0xb0, 0xb0),
                Rgb::new(0xff, 0x9e, 0x9e),
                Rgb::new(0x9e, 0xff, 0x9e),
                Rgb::new(0xff, 0xff, 0x9e),
                Rgb::new(0xb0, 0xcc, 0xff),
                Rgb::new(0xff, 0xb0, 0xff),
                Rgb::new(0x9e, 0xff, 0xff),
                Rgb::new(0xff, 0xff, 0xff),
            ],
        }
    }
}

/// WCAG contrast ratio between two colors (1.0 to 21.0).
pub fn contrast_ratio(a: Rgb, b: Rgb) -> f32 {
    fn lum(c: Rgb) -> f32 {
        let ch = |v: u8| {
            let v = v as f32 / 255.0;
            if v <= 0.040_45 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * ch(c.r) + 0.7152 * ch(c.g) + 0.0722 * ch(c.b)
    }
    let (x, y) = (lum(a), lum(b));
    (x.max(y) + 0.05) / (x.min(y) + 0.05)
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

    #[test]
    fn high_contrast_meets_aaa() {
        let t = Theme::high_contrast();
        assert!(contrast_ratio(t.foreground, t.background) >= 21.0 - 0.01);
        // Every color but black (used as a background) reads at 7:1.
        for (i, c) in t.ansi.iter().enumerate().filter(|(i, _)| *i != 0) {
            let r = contrast_ratio(*c, t.background);
            assert!(r >= 7.0, "ansi {i} is only {r:.1}:1");
        }
        // Text stays readable on the selection.
        assert!(contrast_ratio(t.foreground, t.selection.unwrap()) >= 7.0);
    }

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
