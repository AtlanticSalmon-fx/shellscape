//! The kitty graphics protocol: `ESC _ G <key=value,…> ; <base64> ESC \`.
//!
//! Supported: transmit (`a=t`), transmit and display (`a=T`), display a
//! stored image (`a=p`), delete (`a=d`), query (`a=q`); formats PNG
//! (`f=100`), RGB (`f=24`) and RGBA (`f=32`), optionally zlib-compressed
//! (`o=z`); data sent directly (`t=d`, in chunks with `m=1`), or as a file
//! path (`t=f`, `t=t`). Animation and shared memory are not supported and
//! get an error reply.

use std::io::Read;
use std::path::Path;

use base64::Engine;

use crate::{Bitmap, Error, MAX_PIXELS, decode};

/// One command with all of its chunks joined.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Command {
    /// `a`: t, T, p, d, q (default t).
    pub action: char,
    /// `i`: image id (0 = none).
    pub id: u32,
    /// `I`: image number (client picks, terminal assigns an id).
    pub number: u32,
    /// `p`: placement id.
    pub placement: u32,
    /// `f`: 24, 32 or 100.
    pub format: u32,
    /// `t`: d (direct), f (file), t (temp file), s (shared memory).
    pub medium: char,
    /// `o`: Some('z') for zlib.
    pub compression: Option<char>,
    /// `s`, `v`: pixel size for raw formats.
    pub px_width: u32,
    pub px_height: u32,
    /// `c`, `r`: display size in cells (0 = from the image).
    pub cols: u32,
    pub rows: u32,
    /// `C=1`: don't move the cursor after displaying.
    pub no_cursor_move: bool,
    /// `q`: 1 = no OK replies, 2 = no replies at all.
    pub quiet: u8,
    /// `d`: what to delete (a/A all, i/I by id, …).
    pub delete: char,
    /// `z`: z-index (negative = under text).
    pub z: i32,
    /// Decoded payload (all chunks).
    pub payload: Vec<u8>,
}

/// Joins chunked transmissions (`m=1` … `m=0`).
#[derive(Debug, Default)]
pub struct Assembler {
    pending: Option<Command>,
    /// Raw base64 of the pending command, decoded at the end (chunks may
    /// split base64 quads only at multiples of 4, but be lenient).
    b64: Vec<u8>,
}

/// Biggest payload we keep while assembling chunks.
const MAX_PAYLOAD: usize = 128 * 1024 * 1024;

impl Assembler {
    /// Feed one APC body (without `ESC _` and `ESC \`). Returns the
    /// finished command once its last chunk arrived; `None` for non-kitty
    /// APCs and intermediate chunks.
    pub fn feed(&mut self, apc: &[u8]) -> Option<Result<Command, Error>> {
        let body = apc.strip_prefix(b"G")?;
        let (ctrl, data) = match body.iter().position(|&b| b == b';') {
            Some(i) => (&body[..i], &body[i + 1..]),
            None => (body, &[][..]),
        };
        let ctrl = std::str::from_utf8(ctrl).ok()?;
        let mut more = false;
        let mut cmd = match self.pending.take() {
            // A continuation chunk only carries `m` (and maybe `q`).
            Some(p) => p,
            None => {
                self.b64.clear();
                Command {
                    action: 't',
                    format: 32,
                    medium: 'd',
                    delete: 'a',
                    ..Default::default()
                }
            }
        };
        for kv in ctrl.split(',') {
            let Some((k, v)) = kv.split_once('=') else {
                continue;
            };
            let num = || v.parse::<u32>().unwrap_or(0);
            let ch = || v.chars().next().unwrap_or('\0');
            match k {
                "a" => cmd.action = ch(),
                "i" => cmd.id = num(),
                "I" => cmd.number = num(),
                "p" => cmd.placement = num(),
                "f" => cmd.format = num(),
                "t" => cmd.medium = ch(),
                "o" => cmd.compression = Some(ch()),
                "s" => cmd.px_width = num(),
                "v" => cmd.px_height = num(),
                "c" => cmd.cols = num(),
                "r" => cmd.rows = num(),
                "C" => cmd.no_cursor_move = v == "1",
                "q" => cmd.quiet = num().min(2) as u8,
                "d" => cmd.delete = ch(),
                "z" => cmd.z = v.parse().unwrap_or(0),
                "m" => more = v == "1",
                _ => {}
            }
        }
        if self.b64.len() + data.len() > MAX_PAYLOAD {
            self.b64.clear();
            return Some(Err(Error::TooLarge));
        }
        self.b64
            .extend(data.iter().copied().filter(|b| !b.is_ascii_whitespace()));
        if more {
            self.pending = Some(cmd);
            return None;
        }
        let b64 = std::mem::take(&mut self.b64);
        if !b64.is_empty() {
            match base64::engine::general_purpose::STANDARD
                .decode(&b64)
                .or_else(|_| base64::engine::general_purpose::STANDARD_NO_PAD.decode(&b64))
            {
                Ok(p) => cmd.payload = p,
                Err(e) => return Some(Err(Error::Invalid(format!("base64: {e}")))),
            }
        }
        Some(Ok(cmd))
    }
}

/// A file named for this protocol that really is in a temporary folder
/// (`..` and links resolved).
fn is_protocol_temp_file(path: &Path) -> bool {
    let named = path
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.contains("tty-graphics-protocol"));
    let Some(folder) = path.parent().and_then(|p| p.canonicalize().ok()) else {
        return false;
    };
    let temp = [std::env::temp_dir(), "/tmp".into(), "/dev/shm".into()];
    named
        && temp
            .iter()
            .filter_map(|t| t.canonicalize().ok())
            .any(|t| folder.starts_with(t))
}

/// The image data of a transmit command, as a bitmap.
///
/// `allow_files` permits the file mediums (`t=f`, `t=t`); turn it off for
/// sessions whose programs run on another machine, which must not read
/// (or delete) files on this one.
pub fn bitmap(cmd: &Command, allow_files: bool) -> Result<Bitmap, Error> {
    let raw = match cmd.medium {
        'd' => cmd.payload.clone(),
        'f' | 't' if !allow_files => {
            return Err(Error::Unsupported(
                "file transmission over a remote session".into(),
            ));
        }
        'f' | 't' => {
            let path = String::from_utf8(cmd.payload.clone())
                .map_err(|_| Error::Invalid("file name".into()))?;
            // Merely looking at a network path makes Windows send the user's
            // credentials there.
            if cfg!(windows) && path.starts_with(['/', '\\']) {
                return Err(Error::Invalid("file name".into()));
            }
            // Temp files must look like ones made for this protocol, so a
            // program can't make us delete arbitrary files.
            if cmd.medium == 't' && !is_protocol_temp_file(Path::new(&path)) {
                return Err(Error::Invalid("temp file name".into()));
            }
            // Only plain files of a sane size (not /dev/zero, not a FIFO).
            let meta =
                std::fs::metadata(&path).map_err(|e| Error::Invalid(format!("{path}: {e}")))?;
            if !meta.is_file() {
                return Err(Error::Invalid(format!("{path}: not a file")));
            }
            if meta.len() > MAX_PIXELS * 4 {
                return Err(Error::TooLarge);
            }
            let data = std::fs::read(&path).map_err(|e| Error::Invalid(format!("{path}: {e}")))?;
            if cmd.medium == 't' {
                let _ = std::fs::remove_file(&path);
            }
            data
        }
        's' => return Err(Error::Unsupported("shared memory".into())),
        m => return Err(Error::Invalid(format!("medium {m}"))),
    };
    let data = match cmd.compression {
        None => raw,
        Some('z') => {
            let mut out = Vec::new();
            flate2::read::ZlibDecoder::new(&raw[..])
                .take(MAX_PIXELS * 4 + 1)
                .read_to_end(&mut out)
                .map_err(|e| Error::Decode(format!("zlib: {e}")))?;
            out
        }
        Some(c) => return Err(Error::Unsupported(format!("compression {c}"))),
    };
    match cmd.format {
        100 => decode(&data),
        24 | 32 => {
            let (w, h) = (cmd.px_width, cmd.px_height);
            if w == 0 || h == 0 {
                return Err(Error::Invalid("raw image without s/v".into()));
            }
            if w as u64 * h as u64 > MAX_PIXELS {
                return Err(Error::TooLarge);
            }
            let bpp = (cmd.format / 8) as usize;
            let need = w as usize * h as usize * bpp;
            if data.len() < need {
                return Err(Error::Invalid(format!("{} bytes, need {need}", data.len())));
            }
            let rgba = if bpp == 4 {
                data[..need].to_vec()
            } else {
                data[..need]
                    .as_chunks::<3>()
                    .0
                    .iter()
                    .flat_map(|&[r, g, b]| [r, g, b, 255])
                    .collect()
            };
            Ok(Bitmap {
                width: w,
                height: h,
                rgba,
            })
        }
        f => Err(Error::Unsupported(format!("format {f}"))),
    }
}

/// The reply a program waits for, or `None` when it asked for quiet (or
/// gave no id/number to reply to).
///
/// It arrives as if typed, possibly at a shell prompt, so it only ever holds
/// numbers and fixed words, never text taken from the command.
pub fn reply(cmd: &Command, id: u32, result: &Result<(), Error>) -> Option<Vec<u8>> {
    if cmd.id == 0 && cmd.number == 0 {
        return None;
    }
    let msg = match result {
        Ok(()) if cmd.quiet >= 1 => return None,
        Ok(()) => "OK",
        Err(_) if cmd.quiet >= 2 => return None,
        Err(Error::Unsupported(_)) => "ENOTSUP:not supported",
        Err(Error::TooLarge) => "EFBIG:image too large",
        Err(Error::Decode(_)) => "EBADF:cannot decode the image",
        Err(Error::Invalid(_)) => "EINVAL:invalid command or file",
    };
    let mut keys = format!("i={id}");
    if cmd.number != 0 {
        keys.push_str(&format!(",I={}", cmd.number));
    }
    if cmd.placement != 0 {
        keys.push_str(&format!(",p={}", cmd.placement));
    }
    Some(format!("\x1b_G{keys};{msg}\x1b\\").into_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::png;

    fn b64(d: &[u8]) -> String {
        base64::engine::general_purpose::STANDARD.encode(d)
    }

    #[test]
    fn single_chunk_png() {
        let mut a = Assembler::default();
        let apc = format!("Ga=T,f=100,i=7,c=10,r=3;{}", b64(&png(5, 4)));
        let cmd = a.feed(apc.as_bytes()).unwrap().unwrap();
        assert_eq!((cmd.action, cmd.id, cmd.cols, cmd.rows), ('T', 7, 10, 3));
        let bm = bitmap(&cmd, true).unwrap();
        assert_eq!((bm.width, bm.height), (5, 4));
        assert_eq!(reply(&cmd, 7, &Ok(())).unwrap(), b"\x1b_Gi=7;OK\x1b\\");
    }

    #[test]
    fn replies_hold_nothing_from_the_command() {
        let mut a = Assembler::default();
        for keys in ["a=q,i=1,t=f", "a=T,i=1,t=t", "a=q,i=1,t=\r", "a=q,i=1,o=\r"] {
            let apc = format!("G{keys};{}", b64(b"/no/such\rmarker\n"));
            let cmd = a.feed(apc.as_bytes()).unwrap().unwrap();
            let r = bitmap(&cmd, true).map(|_| ());
            assert!(r.is_err(), "{keys:?}");
            let text = String::from_utf8(reply(&cmd, 1, &r).unwrap()).unwrap();
            let text = text.strip_prefix("\x1b_Gi=1;").unwrap();
            let text = text.strip_suffix("\x1b\\").unwrap();
            assert!(!text.contains(char::is_control), "{text:?}");
            assert!(!text.contains("marker"), "{text:?}");
        }
    }

    #[test]
    fn only_protocol_temp_files_are_deleted() {
        let dir = std::env::temp_dir().join(format!("ss-kitty-{}", std::process::id()));
        let trap = dir.join("tty-graphics-protocol");
        std::fs::create_dir_all(&trap).unwrap();
        let sent = dir.join("tty-graphics-protocol-1.png");
        let other = dir.join("precious.png");
        for f in [&sent, &other] {
            std::fs::write(f, png(1, 1)).unwrap();
        }
        let load = |p: &Path| {
            let path = b64(p.to_str().unwrap().as_bytes());
            let apc = format!("Ga=T,f=100,t=t;{path}");
            let cmd = Assembler::default().feed(apc.as_bytes()).unwrap().unwrap();
            bitmap(&cmd, true)
        };
        assert!(load(&trap.join("../precious.png")).is_err());
        assert!(other.exists());
        assert!(load(&sent).is_ok());
        assert!(!sent.exists());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn chunked_raw_rgb_zlib() {
        use std::io::Write;
        let pixels: Vec<u8> = (0..2 * 2 * 3).map(|i| i as u8).collect();
        let mut z = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
        z.write_all(&pixels).unwrap();
        let data = b64(&z.finish().unwrap());
        let (first, rest) = data.split_at(8);
        let mut a = Assembler::default();
        assert!(
            a.feed(format!("Ga=T,f=24,s=2,v=2,o=z,q=2,m=1;{first}").as_bytes())
                .is_none()
        );
        let cmd = a.feed(format!("Gm=0;{rest}").as_bytes()).unwrap().unwrap();
        assert_eq!(cmd.format, 24);
        let bm = bitmap(&cmd, true).unwrap();
        assert_eq!(&bm.rgba[..8], &[0, 1, 2, 255, 3, 4, 5, 255]);
        assert!(reply(&cmd, 1, &Ok(())).is_none(), "no id: no reply");
    }

    #[test]
    fn errors_and_quiet() {
        let mut a = Assembler::default();
        assert!(a.feed(b"_not kitty").is_none());
        let cmd = a.feed(b"Ga=T,f=32,i=3").unwrap().unwrap();
        let err = bitmap(&cmd, true).unwrap_err();
        assert_eq!(err, Error::Invalid("raw image without s/v".into()));
        let r = reply(&cmd, 3, &Err(err)).unwrap();
        assert!(
            String::from_utf8(r)
                .unwrap()
                .starts_with("\x1b_Gi=3;EINVAL:")
        );
        let cmd = a.feed(b"Ga=T,t=s,i=4,q=1;AAAA").unwrap().unwrap();
        let err = bitmap(&cmd, true).unwrap_err();
        assert!(matches!(err, Error::Unsupported(_)));
        assert!(reply(&cmd, 4, &Ok(())).is_none(), "q=1 hides OK");
        assert!(reply(&cmd, 4, &Err(err)).is_some(), "but not errors");
        let cmd = a.feed(b"Ga=d,d=i,i=9").unwrap().unwrap();
        assert_eq!((cmd.action, cmd.delete, cmd.id), ('d', 'i', 9));
    }

    #[test]
    fn file_medium() {
        let dir = std::env::temp_dir().join("shellscape-graphics-test");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("tty-graphics-protocol-x.png");
        std::fs::write(&path, png(2, 2)).unwrap();
        let mut a = Assembler::default();
        let apc = format!("Ga=T,f=100,t=t;{}", b64(path.to_str().unwrap().as_bytes()));
        let cmd = a.feed(apc.as_bytes()).unwrap().unwrap();
        assert_eq!(bitmap(&cmd, true).unwrap().width, 2);
        assert!(!path.exists(), "temp files are removed");
        let apc = format!("Ga=T,f=100,t=t;{}", b64(b"/etc/passwd"));
        let cmd = a.feed(apc.as_bytes()).unwrap().unwrap();
        assert!(bitmap(&cmd, true).is_err());
        let apc = format!("Ga=T,f=100,t=f;{}", b64(b"/dev/zero"));
        let cmd = a.feed(apc.as_bytes()).unwrap().unwrap();
        assert!(bitmap(&cmd, true).is_err(), "not a plain file");
        let p2 = dir.join("x.png");
        std::fs::write(&p2, png(2, 2)).unwrap();
        let apc = format!("Ga=T,f=100,t=f;{}", b64(p2.to_str().unwrap().as_bytes()));
        let cmd = a.feed(apc.as_bytes()).unwrap().unwrap();
        assert!(bitmap(&cmd, true).is_ok());
        assert!(
            matches!(bitmap(&cmd, false), Err(Error::Unsupported(_))),
            "remote sessions"
        );
    }
}
