//! DEC sixel graphics: `ESC P P1 ; P2 ; P3 q <data> ESC \`.
//!
//! Each data character (`?`..`~`) paints six vertical pixels in the
//! current color. `#n` selects color n, `#n;2;r;g;b` (percent) or
//! `#n;1;h;l;s` defines it, `!N c` repeats, `$` returns to the left edge,
//! `-` moves down six pixels, `"a;b;w;h` gives the size.

use crate::{Bitmap, Error, MAX_PIXELS};

/// The VT340 default palette for the first 16 registers.
const DEFAULT: [[u8; 3]; 16] = [
    [0, 0, 0],
    [51, 51, 204],
    [204, 36, 36],
    [51, 204, 51],
    [204, 51, 204],
    [51, 204, 204],
    [204, 204, 51],
    [135, 135, 135],
    [66, 66, 66],
    [84, 84, 153],
    [153, 66, 66],
    [84, 153, 84],
    [153, 84, 153],
    [84, 153, 153],
    [153, 153, 84],
    [204, 204, 204],
];

/// Decode a sixel image. `params` are the DCS parameters before `q`
/// (`P2 = 1` keeps unpainted pixels transparent), `data` everything after.
pub fn decode(params: &[u8], data: &[u8], background: [u8; 3]) -> Result<Bitmap, Error> {
    let p2 = std::str::from_utf8(params)
        .ok()
        .and_then(|p| p.split(';').nth(1).and_then(|v| v.parse::<u32>().ok()))
        .unwrap_or(0);
    let transparent = p2 == 1;
    let mut palette: Vec<[u8; 3]> = DEFAULT.to_vec();
    palette.resize(256, [0, 0, 0]);
    let mut color = 0usize;
    let (mut x, mut y) = (0usize, 0usize);
    let (mut width, mut height) = (0usize, 0usize);
    // Painted pixels: rows of RGBA; grown as needed.
    let mut px: Vec<Vec<[u8; 4]>> = Vec::new();
    let mut i = 0;
    let num = |i: &mut usize| -> Option<usize> {
        let start = *i;
        while *i < data.len() && data[*i].is_ascii_digit() {
            *i += 1;
        }
        std::str::from_utf8(&data[start..*i]).ok()?.parse().ok()
    };
    let params_list = |i: &mut usize| -> Vec<usize> {
        let mut v = vec![num(i).unwrap_or(0)];
        while *i < data.len() && data[*i] == b';' {
            *i += 1;
            v.push(num(i).unwrap_or(0));
        }
        v
    };
    let paint = |x: usize,
                 y: usize,
                 bits: u8,
                 rgb: [u8; 3],
                 px: &mut Vec<Vec<[u8; 4]>>|
     -> Result<(), Error> {
        for b in 0..6 {
            if bits & (1 << b) == 0 {
                continue;
            }
            let yy = y + b;
            if ((x + 1) * (yy + 1)) as u64 > MAX_PIXELS {
                return Err(Error::TooLarge);
            }
            if px.len() <= yy {
                px.resize(yy + 1, Vec::new());
            }
            let row = &mut px[yy];
            if row.len() <= x {
                row.resize(x + 1, [0, 0, 0, 0]);
            }
            row[x] = [rgb[0], rgb[1], rgb[2], 255];
        }
        Ok(())
    };
    while i < data.len() {
        let c = data[i];
        match c {
            b'"' => {
                i += 1;
                let v = params_list(&mut i);
                if let (Some(&w), Some(&h)) = (v.get(2), v.get(3)) {
                    if (w as u64).saturating_mul(h as u64) > MAX_PIXELS {
                        return Err(Error::TooLarge);
                    }
                    width = width.max(w);
                    height = height.max(h);
                }
            }
            b'#' => {
                i += 1;
                let v = params_list(&mut i);
                color = v[0].min(255);
                if v.len() >= 5 {
                    palette[color] = match v[1] {
                        1 => hls(v[2], v[3], v[4]),
                        _ => [pct(v[2]), pct(v[3]), pct(v[4])],
                    };
                }
            }
            b'!' => {
                i += 1;
                let n = num(&mut i).unwrap_or(1).max(1);
                if let Some(&ch) = data.get(i)
                    && (0x3f..=0x7e).contains(&ch)
                {
                    // Even an unpainted run makes the image that wide.
                    if (x as u64).saturating_add(n as u64) > MAX_PIXELS {
                        return Err(Error::TooLarge);
                    }
                    let bits = ch - 0x3f;
                    if bits != 0 {
                        for x in x..x + n {
                            paint(x, y, bits, palette[color], &mut px)?;
                        }
                    }
                    x += n;
                    width = width.max(x);
                    i += 1;
                }
            }
            b'$' => {
                x = 0;
                i += 1;
            }
            b'-' => {
                x = 0;
                y += 6;
                i += 1;
            }
            0x3f..=0x7e => {
                paint(x, y, c - 0x3f, palette[color], &mut px)?;
                x += 1;
                width = width.max(x);
                i += 1;
            }
            _ => i += 1,
        }
    }
    height = height.max(px.len());
    if width == 0 || height == 0 {
        return Err(Error::Invalid("empty sixel image".into()));
    }
    // Each painted pixel was checked, but a wide first band and a tall
    // narrow column together can still make a huge rectangle.
    if (width as u64).saturating_mul(height as u64) > MAX_PIXELS {
        return Err(Error::TooLarge);
    }
    let bg = if transparent {
        [0, 0, 0, 0]
    } else {
        [background[0], background[1], background[2], 255]
    };
    let mut rgba = Vec::with_capacity(width * height * 4);
    for yy in 0..height {
        for xx in 0..width {
            let p = px
                .get(yy)
                .and_then(|r| r.get(xx))
                .copied()
                .unwrap_or([0, 0, 0, 0]);
            rgba.extend_from_slice(if p[3] == 0 { &bg } else { &p });
        }
    }
    Ok(Bitmap {
        width: width as u32,
        height: height as u32,
        rgba,
    })
}

fn pct(v: usize) -> u8 {
    ((v.min(100) * 255 + 50) / 100) as u8
}

/// DEC HLS (hue 0 = blue) to RGB.
fn hls(h: usize, l: usize, s: usize) -> [u8; 3] {
    let h = ((h % 360 + 240) % 360) as f64;
    let (l, s) = (l.min(100) as f64 / 100.0, s.min(100) as f64 / 100.0);
    let c = (1.0 - (2.0 * l - 1.0).abs()) * s;
    let hp = h / 60.0;
    let x = c * (1.0 - (hp % 2.0 - 1.0).abs());
    let (r, g, b) = match hp as u32 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    let m = l - c / 2.0;
    let to = |v: f64| ((v + m) * 255.0).round().clamp(0.0, 255.0) as u8;
    [to(r), to(g), to(b)]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(b: &Bitmap, x: u32, y: u32) -> [u8; 4] {
        let i = ((y * b.width + x) * 4) as usize;
        b.rgba[i..i + 4].try_into().unwrap()
    }

    #[test]
    fn absurd_repeats_end_at_once() {
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            // `?` paints nothing, so no pixel check stops the repeat.
            for data in [&b"!18446744073709551615?"[..], b"?!9999999999999?"] {
                let _ = tx.send(decode(b"", data, [0; 3]));
            }
        });
        for _ in 0..2 {
            let r = rx.recv_timeout(std::time::Duration::from_secs(5));
            assert_eq!(r.expect("still looping"), Err(Error::TooLarge));
        }
    }

    #[test]
    fn red_square_with_repeat() {
        // 4x6 red block: define color 1 as 100% red, paint 4 full columns.
        let b = decode(b"0;1;0", b"#1;2;100;0;0#1!4~", [0, 0, 0]).unwrap();
        assert_eq!((b.width, b.height), (4, 6));
        assert_eq!(at(&b, 3, 5), [255, 0, 0, 255]);
    }

    #[test]
    fn bands_carriage_return_and_transparency() {
        // Row 0 only ('@' = bit 0) in two colors overlaid with '$', then a
        // second band.
        let b = decode(b"0;1;0", b"#2;2;0;100;0#2@@$#3;2;0;0;100@-#2?@", [9, 9, 9]).unwrap();
        assert_eq!(
            (b.width, b.height),
            (2, 7),
            "height ends at the last painted row"
        );
        assert_eq!(at(&b, 0, 0), [0, 0, 255, 255], "overpainted in blue");
        assert_eq!(at(&b, 1, 0), [0, 255, 0, 255]);
        assert_eq!(at(&b, 0, 1)[3], 0, "unpainted stays transparent");
        assert_eq!(at(&b, 1, 6), [0, 255, 0, 255]);
        // Opaque background when P2 isn't 1.
        let b = decode(b"", b"\"1;1;3;7#1@", [9, 9, 9]).unwrap();
        assert_eq!(
            (b.width, b.height),
            (3, 7),
            "raster attributes set the size"
        );
        assert_eq!(at(&b, 2, 6), [9, 9, 9, 255]);
    }

    #[test]
    fn wide_band_and_tall_column_cannot_make_a_huge_image() {
        // 1M px wide on row 0, then 3000 bands down at x=0: each pixel is
        // in bounds, the rectangle (1M x 18k) is not.
        let mut data = b"!1000000@".to_vec();
        data.extend(std::iter::repeat_n(b'-', 3000));
        data.push(b'@');
        assert!(matches!(decode(b"", &data, [0; 3]), Err(Error::TooLarge)));
    }

    #[test]
    fn hls_colors_and_errors() {
        assert_eq!(hls(120, 50, 100), [255, 0, 0], "DEC hue 120 is red");
        assert_eq!(hls(0, 50, 100), [0, 0, 255], "hue 0 is blue");
        assert!(decode(b"", b"", [0, 0, 0]).is_err());
        assert!(matches!(
            decode(b"", b"\"1;1;100000;100000", [0, 0, 0]),
            Err(Error::TooLarge)
        ));
    }
}
