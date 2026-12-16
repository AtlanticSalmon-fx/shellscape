#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let mut body = b"1337;File=".to_vec();
    body.extend_from_slice(data);
    let _ = shellscape_graphics::iterm::parse(&body);
});
