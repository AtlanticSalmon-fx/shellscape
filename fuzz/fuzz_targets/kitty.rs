//! Kitty graphics: APC bodies split on 0xff bytes, fed in order (chunks).
#![no_main]

use libfuzzer_sys::fuzz_target;
use shellscape_graphics::kitty::{Assembler, bitmap, reply};

fuzz_target!(|data: &[u8]| {
    let mut a = Assembler::default();
    for apc in data.split(|&b| b == 0xff) {
        if let Some(Ok(cmd)) = a.feed(apc) {
            // Never touch files while fuzzing.
            let r = bitmap(&cmd, false).map(|_| ());
            let _ = reply(&cmd, cmd.id, &r);
        }
    }
});
