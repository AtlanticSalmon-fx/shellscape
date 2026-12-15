//! # shellscape-graphics
//!
//! Images in the terminal: the three protocols programs use to draw them,
//! turned into plain RGBA bitmaps plus a size in cells.
//!
//! * [`iterm`]: iTerm2 inline images (`OSC 1337 ; File=… : <base64> BEL`),
//!   used by `imgcat`, many CLI tools and WezTerm.
//! * [`kitty`]: the kitty graphics protocol (`APC G … ST`), used by
//!   `kitten icat`, yazi, ranger, timg, chafa, matplotlib backends.
//! * [`sixel`]: DEC sixel (`DCS … q … ST`), used by `img2sixel`, gnuplot,
//!   libsixel tools.
//!
//! Nothing here knows about the terminal grid or the GPU; the engine keeps
//! placements, the renderer uploads textures.

pub mod iterm;
pub mod kitty;
pub mod sixel;

use std::fmt;

/// A decoded image, 8-bit RGBA, rows top to bottom.
#[derive(Clone, PartialEq, Eq)]
pub struct Bitmap {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

impl fmt::Debug for Bitmap {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Bitmap({}x{})", self.width, self.height)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    /// The bytes aren't an image format we can read.
    Decode(String),
    /// The command is malformed.
    Invalid(String),
    /// Valid, but not something we do (animation, shared memory, …).
    Unsupported(String),
    /// Larger than [`MAX_PIXELS`].
    TooLarge,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Decode(m) => write!(f, "cannot decode image: {m}"),
            Error::Invalid(m) => write!(f, "invalid: {m}"),
            Error::Unsupported(m) => write!(f, "unsupported: {m}"),
            Error::TooLarge => write!(f, "image too large"),
        }
    }
}

impl std::error::Error for Error {}

/// Biggest image we accept (about 64 MB of RGBA).
pub const MAX_PIXELS: u64 = 16 * 1024 * 1024;

/// Decode PNG, JPEG, GIF (first frame), BMP or WebP.
pub fn decode(bytes: &[u8]) -> Result<Bitmap, Error> {
    let reader = image::ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|e| Error::Decode(e.to_string()))?;
    let (w, h) = reader
        .into_dimensions()
        .map_err(|e| Error::Decode(e.to_string()))?;
    if w as u64 * h as u64 > MAX_PIXELS {
        return Err(Error::TooLarge);
    }
    let img = image::load_from_memory(bytes).map_err(|e| Error::Decode(e.to_string()))?;
    let rgba = img.to_rgba8();
    Ok(Bitmap {
        width: rgba.width(),
        height: rgba.height(),
        rgba: rgba.into_raw(),
    })
}

/// A requested dimension.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Dim {
    #[default]
    Auto,
    Cells(u32),
    Pixels(u32),
    /// Percent of the terminal's width or height.
    Percent(u32),
}

/// How big to show a `width × height` px image, in cells.
///
/// `cell` is the cell size in px, `screen` the terminal size in cells.
/// Unset dimensions follow the image (keeping its aspect ratio when the
/// other one is set and `keep_aspect`), and the result never exceeds the
/// screen width.
pub fn cells_for(
    (width, height): (u32, u32),
    want: (Dim, Dim),
    keep_aspect: bool,
    cell: (u32, u32),
    screen: (u32, u32),
) -> (u32, u32) {
    let (cw, ch) = (cell.0.max(1) as f64, cell.1.max(1) as f64);
    let to_px = |d: Dim, cell_px: f64, screen_cells: u32| -> Option<f64> {
        match d {
            Dim::Auto => None,
            Dim::Cells(n) => Some(n as f64 * cell_px),
            Dim::Pixels(n) => Some(n as f64),
            Dim::Percent(p) => Some(screen_cells as f64 * cell_px * p as f64 / 100.0),
        }
    };
    let (iw, ih) = (width.max(1) as f64, height.max(1) as f64);
    let (mut w, mut h) = match (to_px(want.0, cw, screen.0), to_px(want.1, ch, screen.1)) {
        (None, None) => (iw, ih),
        (Some(w), None) => (w, if keep_aspect { w * ih / iw } else { ih }),
        (None, Some(h)) => (if keep_aspect { h * iw / ih } else { iw }, h),
        (Some(w), Some(h)) if keep_aspect => {
            // Fit inside the box.
            let s = (w / iw).min(h / ih);
            (iw * s, ih * s)
        }
        (Some(w), Some(h)) => (w, h),
    };
    // Never wider than the screen (shrink, keeping the shape).
    let max_w = screen.0.max(1) as f64 * cw;
    if w > max_w {
        h *= max_w / w;
        w = max_w;
    }
    (
        ((w / cw).ceil() as u32).max(1),
        ((h / ch).ceil() as u32).max(1),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A tiny PNG, for tests in every module.
    pub(crate) fn png(w: u32, h: u32) -> Vec<u8> {
        let img = image::RgbaImage::from_fn(w, h, |x, y| image::Rgba([x as u8, y as u8, 200, 255]));
        let mut out = std::io::Cursor::new(Vec::new());
        img.write_to(&mut out, image::ImageFormat::Png).unwrap();
        out.into_inner()
    }

    #[test]
    fn decodes_png() {
        let b = decode(&png(3, 2)).unwrap();
        assert_eq!((b.width, b.height), (3, 2));
        assert_eq!(&b.rgba[4..8], &[1, 0, 200, 255]);
        assert!(matches!(decode(b"not an image"), Err(Error::Decode(_))));
    }

    #[test]
    fn sizing() {
        let cell = (10, 20);
        let screen = (80, 24);
        // Natural size: 100x40 px -> 10x2 cells.
        assert_eq!(
            cells_for((100, 40), (Dim::Auto, Dim::Auto), true, cell, screen),
            (10, 2)
        );
        // Width in cells, height follows.
        assert_eq!(
            cells_for((100, 40), (Dim::Cells(20), Dim::Auto), true, cell, screen),
            (20, 4)
        );
        // Box with aspect kept: fits inside 20x20 cells (200x400 px).
        assert_eq!(
            cells_for(
                (100, 100),
                (Dim::Cells(20), Dim::Cells(20)),
                true,
                cell,
                screen
            ),
            (20, 10)
        );
        // Stretched.
        assert_eq!(
            cells_for(
                (100, 100),
                (Dim::Cells(20), Dim::Cells(20)),
                false,
                cell,
                screen
            ),
            (20, 20)
        );
        // Percent of the screen.
        assert_eq!(
            cells_for(
                (100, 100),
                (Dim::Percent(50), Dim::Auto),
                true,
                cell,
                screen
            )
            .0,
            40
        );
        // Huge images shrink to the screen width.
        let (c, r) = cells_for((4000, 2000), (Dim::Auto, Dim::Auto), true, cell, screen);
        assert_eq!(c, 80);
        assert_eq!(r, 20);
    }
}
