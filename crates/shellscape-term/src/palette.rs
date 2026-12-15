//! Default color palette (xterm 256 + named defaults).

use alacritty_terminal::term::color::Colors;
use alacritty_terminal::vte::ansi::{Color, NamedColor, Rgb as VRgb};
use shellscape_core::Rgb;

const BASE16: [Rgb; 16] = [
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
];

pub const DEFAULT_FG: Rgb = Rgb::new(0xd8, 0xdb, 0xe0);
pub const DEFAULT_BG: Rgb = Rgb::new(0x16, 0x18, 0x1d);
pub const CURSOR: Rgb = Rgb::new(0xe0, 0xe0, 0xe0);

fn indexed(i: u8) -> Rgb {
    match i {
        0..=15 => BASE16[i as usize],
        16..=231 => {
            let i = i - 16;
            let step = |v: u8| if v == 0 { 0 } else { v * 40 + 55 };
            Rgb::new(step(i / 36), step((i / 6) % 6), step(i % 6))
        }
        _ => {
            let v = 8 + (i - 232) * 10;
            Rgb::new(v, v, v)
        }
    }
}

fn from_v(c: VRgb) -> Rgb {
    Rgb::new(c.r, c.g, c.b)
}

fn dim(c: Rgb) -> Rgb {
    Rgb::new(
        (c.r as u16 * 2 / 3) as u8,
        (c.g as u16 * 2 / 3) as u8,
        (c.b as u16 * 2 / 3) as u8,
    )
}

/// Resolve an emulator color to RGB, honoring runtime palette overrides
/// (OSC 4/10/11) stored in `colors`.
pub fn resolve(color: Color, colors: &Colors) -> Rgb {
    match color {
        Color::Spec(c) => from_v(c),
        Color::Indexed(i) => colors[i as usize].map(from_v).unwrap_or_else(|| indexed(i)),
        Color::Named(n) => {
            if let Some(c) = colors[n as usize] {
                return from_v(c);
            }
            let idx = n as usize;
            match n {
                NamedColor::Foreground | NamedColor::BrightForeground => DEFAULT_FG,
                NamedColor::Background => DEFAULT_BG,
                NamedColor::Cursor => CURSOR,
                NamedColor::DimForeground => dim(DEFAULT_FG),
                _ if idx < 16 => BASE16[idx],
                // Dim variants (DimBlack..DimWhite) follow Cursor.
                _ => {
                    let base = idx.saturating_sub(NamedColor::DimBlack as usize) % 8;
                    dim(BASE16[base])
                }
            }
        }
    }
}
