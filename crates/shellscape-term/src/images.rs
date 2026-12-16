//! Inline images: turns the encoded sequences the scanner collects into
//! decoded images and what to do with them.
//!
//! Decoding runs on the reader thread before the emulator is locked, so a
//! big PNG never holds up drawing. Placing the result (which needs the
//! cursor and the cell size) happens under the lock, in the session.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use shellscape_core::Image;
use shellscape_graphics::{Bitmap, Dim, Error, iterm, kitty, sixel};

use crate::osc133::Graphic;

static NEXT_IMAGE: AtomicU64 = AtomicU64::new(1);

/// Kitty images a program may keep around for later `a=p` commands.
const MAX_STORED: usize = 64;
/// And how much pixel data they may hold together.
const MAX_STORED_BYTES: usize = 256 * 1024 * 1024;

fn image(b: Bitmap) -> Arc<Image> {
    Arc::new(Image {
        id: NEXT_IMAGE.fetch_add(1, Ordering::Relaxed),
        width: b.width,
        height: b.height,
        rgba: b.rgba,
    })
}

/// Where the cursor goes once the image is placed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Advance {
    /// Column 0 of the line below the image (iTerm2, sixel).
    NextLine,
    /// Right of the image's last column, on its last row (kitty).
    Right,
    /// Nowhere (kitty `C=1`).
    Stay,
}

#[derive(Debug)]
pub struct Place {
    pub image: Arc<Image>,
    pub size: (Dim, Dim),
    pub keep_aspect: bool,
    pub advance: Advance,
    /// Kitty image id (0 for the other protocols), for deletes.
    pub kitty_id: u32,
}

#[derive(Debug)]
pub enum Op {
    Place(Place),
    /// Remove the placements of this kitty image id; `None` = all.
    Delete(Option<u32>),
}

/// Per-session decoder state: kitty chunks in flight and stored images.
pub struct Graphics {
    assembler: kitty::Assembler,
    stored: HashMap<u32, Arc<Image>>,
    next_id: u32,
    /// Allow kitty's file mediums (local sessions only).
    allow_files: bool,
}

impl Graphics {
    pub fn new(allow_files: bool) -> Self {
        Self {
            assembler: kitty::Assembler::default(),
            stored: HashMap::new(),
            next_id: 1 << 31,
            allow_files,
        }
    }

    /// Decode one sequence. Returns what to do, and a reply to send back
    /// to the program (kitty only). `background` fills sixel pixels that
    /// aren't painted when the image asks for an opaque background.
    pub fn process(&mut self, g: Graphic, background: [u8; 3]) -> (Option<Op>, Option<Vec<u8>>) {
        match g {
            Graphic::Iterm(body) => match iterm::parse(&body) {
                // Without inline=1 iTerm2 would save the file; we don't.
                Ok(img) if img.inline => (
                    Some(Op::Place(Place {
                        image: image(img.bitmap),
                        size: (img.width, img.height),
                        keep_aspect: img.keep_aspect,
                        advance: Advance::NextLine,
                        kitty_id: 0,
                    })),
                    None,
                ),
                Ok(_) => (None, None),
                Err(e) => {
                    log::debug!("iTerm2 image: {e}");
                    (None, None)
                }
            },
            Graphic::Sixel { params, data } => match sixel::decode(&params, &data, background) {
                Ok(b) => {
                    let size = (Dim::Pixels(b.width), Dim::Pixels(b.height));
                    (
                        Some(Op::Place(Place {
                            image: image(b),
                            size,
                            keep_aspect: false,
                            advance: Advance::NextLine,
                            kitty_id: 0,
                        })),
                        None,
                    )
                }
                Err(e) => {
                    log::debug!("sixel: {e}");
                    (None, None)
                }
            },
            Graphic::Kitty(body) => match self.assembler.feed(&body) {
                None => (None, None),
                Some(Err(e)) => {
                    log::debug!("kitty graphics: {e}");
                    (None, None)
                }
                Some(Ok(cmd)) => self.kitty(cmd),
            },
        }
    }

    /// Forget the oldest stored images until both limits hold.
    fn evict(&mut self) {
        let bytes = |s: &HashMap<u32, Arc<Image>>| s.values().map(|i| i.rgba.len()).sum::<usize>();
        while self.stored.len() > MAX_STORED || bytes(&self.stored) > MAX_STORED_BYTES {
            let Some(&old) = self.stored.iter().min_by_key(|(_, i)| i.id).map(|(k, _)| k) else {
                break;
            };
            self.stored.remove(&old);
        }
    }

    fn kitty(&mut self, cmd: kitty::Command) -> (Option<Op>, Option<Vec<u8>>) {
        let mut id = cmd.id;
        if id == 0 && cmd.number != 0 && matches!(cmd.action, 't' | 'T') {
            id = self.next_id;
            self.next_id = self.next_id.wrapping_add(1).max(1 << 31);
        }
        let place = |image: Arc<Image>| {
            let dim = |cells: u32, px: u32| {
                if cells > 0 {
                    Dim::Cells(cells)
                } else {
                    Dim::Pixels(px)
                }
            };
            Op::Place(Place {
                size: (dim(cmd.cols, image.width), dim(cmd.rows, image.height)),
                // Both c and r given: stretch; one of them: keep the shape.
                keep_aspect: cmd.cols == 0 || cmd.rows == 0,
                advance: if cmd.no_cursor_move {
                    Advance::Stay
                } else {
                    Advance::Right
                },
                kitty_id: id,
                image,
            })
        };
        match cmd.action {
            'q' => {
                let r = kitty::bitmap(&cmd, self.allow_files).map(|_| ());
                (None, kitty::reply(&cmd, id, &r))
            }
            't' | 'T' => match kitty::bitmap(&cmd, self.allow_files) {
                Ok(b) => {
                    let img = image(b);
                    if id != 0 {
                        self.stored.insert(id, img.clone());
                        self.evict();
                    }
                    let op = (cmd.action == 'T').then(|| place(img));
                    (op, kitty::reply(&cmd, id, &Ok(())))
                }
                Err(e) => {
                    log::debug!("kitty graphics: {e}");
                    let r = Err(e);
                    (None, kitty::reply(&cmd, id, &r))
                }
            },
            'p' => match self.stored.get(&id).cloned() {
                Some(img) => (Some(place(img)), kitty::reply(&cmd, id, &Ok(()))),
                None => {
                    let r = Err(Error::Invalid("no such image".into()));
                    (None, kitty::reply(&cmd, id, &r))
                }
            },
            'd' => {
                // Upper-case targets free the image data too.
                let target = match cmd.delete {
                    'i' | 'I' => Some(cmd.id),
                    _ => None,
                };
                if cmd.delete.is_ascii_uppercase() {
                    match target {
                        Some(i) => {
                            self.stored.remove(&i);
                        }
                        None => self.stored.clear(),
                    }
                }
                (Some(Op::Delete(target)), None)
            }
            a => {
                let r = Err(Error::Unsupported(format!("action {a}")));
                (None, kitty::reply(&cmd, id, &r))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn b64(d: &[u8]) -> String {
        use base64::Engine;
        base64::engine::general_purpose::STANDARD.encode(d)
    }

    fn rgba(w: u32, h: u32) -> Vec<u8> {
        vec![200; (w * h * 4) as usize]
    }

    #[test]
    fn kitty_transmit_put_delete() {
        let mut g = Graphics::new(false);
        let body = format!("Ga=t,f=32,s=2,v=3,i=7;{}", b64(&rgba(2, 3)));
        let (op, reply) = g.process(Graphic::Kitty(body.into_bytes()), [0; 3]);
        assert!(op.is_none(), "a=t only stores");
        assert_eq!(reply.unwrap(), b"\x1b_Gi=7;OK\x1b\\");
        let (op, _) = g.process(Graphic::Kitty(b"Ga=p,i=7,c=4,q=1".to_vec()), [0; 3]);
        let Some(Op::Place(p)) = op else { panic!() };
        assert_eq!(
            (p.image.width, p.size.0, p.keep_aspect),
            (2, Dim::Cells(4), true)
        );
        assert_eq!(p.advance, Advance::Right);
        let (op, reply) = g.process(Graphic::Kitty(b"Ga=p,i=8".to_vec()), [0; 3]);
        assert!(op.is_none());
        assert!(
            String::from_utf8(reply.unwrap())
                .unwrap()
                .contains("EINVAL")
        );
        let (op, _) = g.process(Graphic::Kitty(b"Ga=d,d=I,i=7".to_vec()), [0; 3]);
        assert!(matches!(op, Some(Op::Delete(Some(7)))));
        let (op, _) = g.process(Graphic::Kitty(b"Ga=p,i=7".to_vec()), [0; 3]);
        assert!(op.is_none(), "freed by d=I");
    }

    #[test]
    fn kitty_query_and_file_medium_on_remote() {
        let mut g = Graphics::new(false);
        let body = format!("Ga=q,i=31,f=32,s=1,v=1;{}", b64(&rgba(1, 1)));
        let (op, reply) = g.process(Graphic::Kitty(body.into_bytes()), [0; 3]);
        assert!(op.is_none());
        assert_eq!(reply.unwrap(), b"\x1b_Gi=31;OK\x1b\\");
        let body = format!("Ga=T,i=2,t=f;{}", b64(b"/etc/hosts"));
        let (op, reply) = g.process(Graphic::Kitty(body.into_bytes()), [0; 3]);
        assert!(op.is_none());
        assert!(
            String::from_utf8(reply.unwrap())
                .unwrap()
                .contains("ENOTSUP")
        );
    }

    #[test]
    fn sixel_and_iterm() {
        let mut g = Graphics::new(true);
        let (op, _) = g.process(
            Graphic::Sixel {
                params: b"0;1".to_vec(),
                data: b"#1~~~".to_vec(),
            },
            [0; 3],
        );
        let Some(Op::Place(p)) = op else { panic!() };
        assert_eq!(p.size, (Dim::Pixels(3), Dim::Pixels(6)));
        // Not inline: ignored.
        let (op, _) = g.process(Graphic::Iterm(b"1337;File=name=eA==:AAAA".to_vec()), [0; 3]);
        assert!(op.is_none());
    }
}
