//! Garbage in, an error out: nothing here may panic, hang or allocate
//! without bound. Inputs come from fuzzing and from reading the decoders.

use shellscape_graphics::{Dim, Error, cells_for, decode, iterm, kitty, sixel};

#[test]
fn image_files() {
    for bad in [
        &b""[..],
        b"\x89PNG\r\n\x1a\n",
        b"GIF89a\xff\xff\xff\xff",
        b"\xff\xd8\xff\xe0garbage",
        b"BM\x00\x00\x00\x00",
        b"RIFF\x00\x00\x00\x00WEBP",
    ] {
        assert!(decode(bad).is_err(), "{bad:?}");
    }
    // A PNG header claiming 100000 x 100000 px is refused before decoding.
    let mut png = b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR".to_vec();
    png.extend(100_000u32.to_be_bytes());
    png.extend(100_000u32.to_be_bytes());
    png.extend([8, 6, 0, 0, 0, 0, 0, 0, 0]);
    assert!(matches!(
        decode(&png),
        Err(Error::TooLarge | Error::Decode(_))
    ));
}

#[test]
fn kitty_commands() {
    let mut a = kitty::Assembler::default();
    let mut run = |apc: &[u8]| {
        a.feed(apc)
            .map(|r| r.and_then(|c| kitty::bitmap(&c, false)))
    };
    assert!(run(b"Xa=T").is_none(), "not a kitty APC");
    assert!(
        matches!(run(b"Ga=T;!!!!"), Some(Err(Error::Invalid(_)))),
        "bad base64"
    );
    assert!(
        matches!(run(b"Ga=T,f=32;AAAA"), Some(Err(Error::Invalid(_)))),
        "no size"
    );
    assert!(
        matches!(run(b"Ga=T,f=32,s=4,v=4;AAAA"), Some(Err(Error::Invalid(_)))),
        "short data"
    );
    assert!(matches!(
        run(b"Ga=T,f=32,s=100000,v=100000;AAAA"),
        Some(Err(Error::TooLarge))
    ));
    assert!(matches!(
        run(b"Ga=T,f=32,s=4294967295,v=4294967295;AAAA"),
        Some(Err(Error::TooLarge))
    ));
    assert!(
        matches!(
            run(b"Ga=T,f=24,s=1,v=1,o=z;AAAA"),
            Some(Err(Error::Decode(_)))
        ),
        "bad zlib"
    );
    assert!(matches!(
        run(b"Ga=T,f=7;AAAA"),
        Some(Err(Error::Unsupported(_)))
    ));
    assert!(matches!(
        run(b"Ga=T,t=s;AAAA"),
        Some(Err(Error::Unsupported(_)))
    ));
    assert!(matches!(
        run(b"Ga=T,t=x;AAAA"),
        Some(Err(Error::Invalid(_)))
    ));
    // Keys without values, junk keys, a lone separator.
    assert!(run(b"Ga,i,=,==,s=-1,v=x;").is_some());
    assert!(run(b"G;").is_some());
    // An unfinished chunked transfer is dropped by the next new command.
    assert!(run(b"Ga=T,f=32,s=1,v=1,m=1;AAAA").is_none());
    assert!(run(b"Gm=0;AAAA").is_some());
}

#[test]
fn zlib_bomb_is_cut_off() {
    use std::io::Write;
    // 200 MB of zeros compress to ~200 KB.
    let mut z = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::best());
    let zeros = vec![0u8; 1 << 20];
    for _ in 0..200 {
        z.write_all(&zeros).unwrap();
    }
    let data = z.finish().unwrap();
    use base64::Engine;
    let b64 = base64::engine::general_purpose::STANDARD.encode(&data);
    let apc = format!("Ga=T,f=32,s=1,v=1,o=z;{b64}");
    let cmd = kitty::Assembler::default()
        .feed(apc.as_bytes())
        .unwrap()
        .unwrap();
    // Only the needed 4 bytes matter; the rest is never inflated past the cap.
    let bm = kitty::bitmap(&cmd, false).unwrap();
    assert_eq!(bm.rgba.len(), 4);
}

#[test]
fn iterm_files() {
    for bad in [
        &b""[..],
        b"1337;File=",
        b"1337;File=inline=1",
        b"1337;File=inline=1:",
        b"1337;File=inline=1:!!!!",
        b"1337;File=inline=1:AAAA",
        b"1337;File=\xff\xfe:AAAA",
    ] {
        assert!(iterm::parse(bad).is_err(), "{bad:?}");
    }
}

#[test]
fn sixel_data() {
    let bad: &[&[u8]] = &[
        b"",
        b"#",
        b"!",
        b"!~",
        b"\"",
        b"-$-$-",
        b"#99999999999999999999999~",
        b"#1;1;18446744073709551615;50;50~",
        b"#1;2;18446744073709551615;18446744073709551615;9~",
        b"#300;2;100;0;0~",
        b"\"1;1;18446744073709551615;18446744073709551615~",
        b"!18446744073709551615~",
        b"\"1;1;18446744073709551615;0~",
        b"\"1;1;0;18446744073709551615~",
    ];
    for data in bad {
        // Ok or Err, but no panic.
        let _ = sixel::decode(b"0;1;0", data, [0, 0, 0]);
    }
    assert!(matches!(
        sixel::decode(b"", b"!18446744073709551615~", [0; 3]),
        Err(Error::TooLarge)
    ));
    assert!(matches!(
        sixel::decode(b"", b"\"1;1;18446744073709551615;0~", [0; 3]),
        Err(Error::TooLarge)
    ));
    // Parameters that aren't numbers.
    assert!(sixel::decode(b"x;y;z", b"~", [0; 3]).is_ok());
}

#[test]
fn sizing_never_divides_by_zero_or_overflows() {
    for want in [
        (Dim::Cells(u32::MAX), Dim::Cells(u32::MAX)),
        (Dim::Pixels(u32::MAX), Dim::Auto),
        (Dim::Percent(u32::MAX), Dim::Percent(0)),
        (Dim::Auto, Dim::Pixels(0)),
    ] {
        for keep in [true, false] {
            let (c, r) = cells_for((0, u32::MAX), want, keep, (0, 0), (0, 0));
            assert!(c >= 1 && r >= 1);
            let (c, _) = cells_for((u32::MAX, 1), want, keep, (8, 16), (80, 24));
            assert!(c <= 80);
        }
    }
}
