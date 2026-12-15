//! Color resolution: xterm 256 palette on top of the theme's 16 colors.

use alacritty_terminal::term::color::Colors;
use alacritty_terminal::vte::ansi::{Color, NamedColor, Rgb as VRgb};
use shellscape_core::{Rgb, Theme};

fn indexed(i: u8, theme: &Theme) -> Rgb {
    match i {
        0..=15 => theme.ansi[i as usize],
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
pub fn resolve(color: Color, colors: &Colors, theme: &Theme) -> Rgb {
    match color {
        Color::Spec(c) => from_v(c),
        Color::Indexed(i) => colors[i as usize]
            .map(from_v)
            .unwrap_or_else(|| indexed(i, theme)),
        Color::Named(n) => {
            if let Some(c) = colors[n as usize] {
                return from_v(c);
            }
            let idx = n as usize;
            match n {
                NamedColor::Foreground | NamedColor::BrightForeground => theme.foreground,
                NamedColor::Background => theme.background,
                NamedColor::Cursor => theme.cursor.unwrap_or(theme.foreground),
                NamedColor::DimForeground => dim(theme.foreground),
                _ if idx < 16 => theme.ansi[idx],
                // Dim variants (DimBlack..DimWhite) follow Cursor.
                _ => {
                    let base = idx.saturating_sub(NamedColor::DimBlack as usize) % 8;
                    dim(theme.ansi[base])
                }
            }
        }
    }
}
