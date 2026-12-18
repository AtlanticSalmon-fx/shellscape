//! Pictures, sent to the terminal with the kitty graphics protocol and
//! placed fitted to the pane.

use std::sync::atomic::{AtomicU32, Ordering};

/// Kitty image ids used by preview panes.
const ID_BASE: u32 = 0x5350_0000;
static NEXT_ID: AtomicU32 = AtomicU32::new(0);

/// A fresh image id for one pane.
pub fn new_id() -> u32 {
    ID_BASE + NEXT_ID.fetch_add(1, Ordering::Relaxed) % 0xffff
}

/// Pixel size, read from the header.
pub fn dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    image::ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .ok()?
        .into_dimensions()
        .ok()
}

/// Store `data` (PNG, JPEG, GIF, WebP, BMP) as image `id`, in chunks,
/// asking for no replies.
pub fn transmit(id: u32, data: &[u8]) -> String {
    use base64::Engine;
    let b64 = base64::engine::general_purpose::STANDARD.encode(data);
    let chunks: Vec<&[u8]> = b64.as_bytes().chunks(4096).collect();
    let mut out = String::new();
    for (i, c) in chunks.iter().enumerate() {
        let more = u8::from(i + 1 < chunks.len());
        let c = std::str::from_utf8(c).unwrap_or("");
        if i == 0 {
            out.push_str(&format!("\x1b_Ga=t,f=100,i={id},q=2,m={more};{c}\x1b\\"));
        } else {
            out.push_str(&format!("\x1b_Gm={more};{c}\x1b\\"));
        }
    }
    out
}

/// Where the picture goes in a box of `cols`×`rows` cells: (column
/// offset, columns, rows), fitted with its shape kept, centred, and never
/// enlarged past twice its size.
pub fn fit(
    dims: Option<(u32, u32)>,
    (cols, rows): (u16, u16),
    (cell_w, cell_h): (u16, u16),
) -> (u16, u16, u16) {
    let (cols, rows) = (cols.max(1), rows.max(1));
    let Some((w, h)) = dims.filter(|&(w, h)| w > 0 && h > 0) else {
        return (0, cols, rows);
    };
    // Without the cell size, assume the usual 1:2 cell.
    let (cw, ch) = if cell_w > 0 && cell_h > 0 {
        (f64::from(cell_w), f64::from(cell_h))
    } else {
        (8.0, 16.0)
    };
    let box_w = f64::from(cols) * cw;
    let box_h = f64::from(rows) * ch;
    let scale = (box_w / f64::from(w)).min(box_h / f64::from(h)).min(2.0);
    let pw = f64::from(w) * scale;
    let ph = f64::from(h) * scale;
    let c = ((pw / cw).round() as u16).clamp(1, cols);
    let r = ((ph / ch).round() as u16).clamp(1, rows);
    ((cols - c) / 2, c, r)
}

/// Escape sequences that drop the last placement and place the picture
/// at 0-based `(row, col)`, `rows` tall (its width follows its shape).
pub fn place(id: u32, row: u16, col: u16, rows: u16) -> String {
    format!(
        "\x1b_Ga=d,d=i,i={id},q=2\x1b\\\x1b[{};{}H\x1b_Ga=p,i={id},r={rows},C=1,q=2\x1b\\",
        row + 1,
        col + 1
    )
}

/// Forget the picture (on close).
pub fn free(id: u32) -> String {
    format!("\x1b_Ga=d,d=I,i={id},q=2\x1b\\")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fits_inside_and_centres() {
        // 800x400 picture, 8x16 cells, 80x20 box: width-bound, 80 cols x 25 rows
        // would be too tall, so height-bound: 20 rows = 320 px -> 640 px wide = 80 cols.
        assert_eq!(fit(Some((800, 400)), (80, 20), (8, 16)), (0, 80, 20));
        // Tall picture in a wide box: centred.
        let (off, c, r) = fit(Some((100, 400)), (80, 20), (8, 16));
        assert_eq!(r, 20);
        assert_eq!(c, 10);
        assert_eq!(off, 35);
        // Small pictures grow at most 2x.
        assert_eq!(fit(Some((16, 16)), (80, 20), (8, 16)), (38, 4, 2));
        // Unknown size: whole box.
        assert_eq!(fit(None, (10, 5), (0, 0)), (0, 10, 5));
    }

    #[test]
    fn protocol() {
        let t = transmit(7, &vec![1u8; 10_000]);
        assert!(t.starts_with("\x1b_Ga=t,f=100,i=7,q=2,m=1;"));
        assert!(t.ends_with("\x1b\\"));
        assert!(t.contains("\x1b_Gm=0;"));
        let p = place(7, 2, 5, 10);
        assert!(p.contains("\x1b[3;6H"));
        assert!(p.contains("a=p,i=7,r=10,C=1"));
        // A 1x1 PNG.
        let png = base64_png();
        assert_eq!(dimensions(&png), Some((1, 1)));
    }

    fn base64_png() -> Vec<u8> {
        use base64::Engine;
        base64::engine::general_purpose::STANDARD
            .decode("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==")
            .unwrap()
    }
}
