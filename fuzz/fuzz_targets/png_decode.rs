#![no_main]

use std::io::Cursor;
use std::path::Path;

use libfuzzer_sys::fuzz_target;
use sylphira::{MAX_SIDE, decode_png};

// Any bytes may come back as an error, never a panic, and a picture that
// decodes must be within MAX_SIDE and exactly as big as its size says.
fuzz_target!(|data: &[u8]| {
    if let Ok(frame) = decode_png(Cursor::new(data), Path::new("fuzz.png")) {
        assert!(frame.width <= MAX_SIDE && frame.height <= MAX_SIDE);
        assert_eq!(
            frame.pixels.len(),
            frame.width as usize * frame.height as usize * 4
        );
    }
});
