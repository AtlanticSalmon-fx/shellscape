//! iTerm2 inline images: `OSC 1337 ; File = key=value;… : <base64> BEL`.
//!
//! Keys: `name` (base64), `size`, `width`, `height` (`N` cells, `Npx`,
//! `N%`, `auto`), `preserveAspectRatio` (default 1), `inline` (only
//! `inline=1` is shown; otherwise iTerm2 would download the file, which we
//! don't do).

use base64::Engine;

use crate::{Bitmap, Dim, Error, decode};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InlineImage {
    pub name: Option<String>,
    pub width: Dim,
    pub height: Dim,
    pub keep_aspect: bool,
    pub inline: bool,
    pub bitmap: Bitmap,
}

/// Whether an OSC body is an iTerm2 file transfer (cheap check before
/// keeping a large body around).
pub fn is_file(osc_body_start: &[u8]) -> bool {
    osc_body_start.starts_with(b"1337;File=")
}

fn dim(v: &str) -> Dim {
    let v = v.trim();
    if v.eq_ignore_ascii_case("auto") || v.is_empty() {
        Dim::Auto
    } else if let Some(n) = v.strip_suffix("px") {
        n.parse().map(Dim::Pixels).unwrap_or(Dim::Auto)
    } else if let Some(n) = v.strip_suffix('%') {
        n.parse().map(Dim::Percent).unwrap_or(Dim::Auto)
    } else {
        v.parse().map(Dim::Cells).unwrap_or(Dim::Auto)
    }
}

/// Parse a whole OSC body (`1337;File=…:…`) and decode the image.
pub fn parse(body: &[u8]) -> Result<InlineImage, Error> {
    let rest = body
        .strip_prefix(b"1337;File=")
        .ok_or_else(|| Error::Invalid("not an iTerm2 file".into()))?;
    let colon = rest
        .iter()
        .position(|&b| b == b':')
        .ok_or_else(|| Error::Invalid("no ':' before the data".into()))?;
    let args = std::str::from_utf8(&rest[..colon]).map_err(|_| Error::Invalid("args".into()))?;
    let b64 = base64::engine::general_purpose::STANDARD;
    let mut img = InlineImage {
        name: None,
        width: Dim::Auto,
        height: Dim::Auto,
        keep_aspect: true,
        inline: false,
        bitmap: Bitmap {
            width: 0,
            height: 0,
            rgba: Vec::new(),
        },
    };
    for kv in args.split(';') {
        let Some((k, v)) = kv.split_once('=') else {
            continue;
        };
        match k {
            "name" => {
                img.name = b64
                    .decode(v)
                    .ok()
                    .map(|n| String::from_utf8_lossy(&n).into_owned())
            }
            "width" => img.width = dim(v),
            "height" => img.height = dim(v),
            "preserveAspectRatio" => img.keep_aspect = v != "0",
            "inline" => img.inline = v == "1",
            _ => {}
        }
    }
    // Some senders wrap the base64 in newlines; ignore whitespace.
    let data: Vec<u8> = rest[colon + 1..]
        .iter()
        .copied()
        .filter(|b| !b.is_ascii_whitespace())
        .collect();
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(&data)
        .or_else(|_| base64::engine::general_purpose::STANDARD_NO_PAD.decode(&data))
        .map_err(|e| Error::Invalid(format!("base64: {e}")))?;
    img.bitmap = decode(&bytes)?;
    Ok(img)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::png;

    fn body(args: &str, data: &[u8]) -> Vec<u8> {
        let b64 = base64::engine::general_purpose::STANDARD.encode(data);
        format!("1337;File={args}:{b64}").into_bytes()
    }

    #[test]
    fn parses_imgcat() {
        let name = base64::engine::general_purpose::STANDARD.encode("猫.png");
        let b = body(
            &format!("name={name};size=99;width=20;height=50%;inline=1"),
            &png(4, 2),
        );
        assert!(is_file(&b));
        let img = parse(&b).unwrap();
        assert_eq!(img.name.as_deref(), Some("猫.png"));
        assert_eq!(img.width, Dim::Cells(20));
        assert_eq!(img.height, Dim::Percent(50));
        assert!(img.inline && img.keep_aspect);
        assert_eq!((img.bitmap.width, img.bitmap.height), (4, 2));
    }

    #[test]
    fn dims_and_errors() {
        assert_eq!(dim("120px"), Dim::Pixels(120));
        assert_eq!(dim("auto"), Dim::Auto);
        assert_eq!(dim("x"), Dim::Auto);
        assert!(parse(b"1337;File=inline=1").is_err());
        assert!(parse(&body("inline=1", b"garbage")).is_err());
        assert!(parse(b"1337;SetMark").is_err());
        let img = parse(&body("inline=1;preserveAspectRatio=0", &png(1, 1))).unwrap();
        assert!(!img.keep_aspect);
    }
}
