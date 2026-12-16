#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    // Parameters up to the first 'q', sixel data after it.
    let (params, data) = match data.iter().position(|&b| b == b'q') {
        Some(i) => (&data[..i], &data[i + 1..]),
        None => (&b""[..], data),
    };
    let _ = shellscape_graphics::sixel::decode(params, data, [0, 0, 0]);
});
