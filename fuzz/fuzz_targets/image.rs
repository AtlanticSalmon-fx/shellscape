//! Image file decoding plus sizing.
#![no_main]

use libfuzzer_sys::fuzz_target;
use shellscape_graphics::{Dim, cells_for, decode};

fuzz_target!(|data: &[u8]| {
    if let Ok(b) = decode(data) {
        assert_eq!(b.rgba.len(), b.width as usize * b.height as usize * 4);
        let _ = cells_for(
            (b.width, b.height),
            (Dim::Percent(500), Dim::Auto),
            true,
            (0, 0),
            (0, 0),
        );
    }
});
