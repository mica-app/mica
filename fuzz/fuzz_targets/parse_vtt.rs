//! `mux::parse_vtt`: never panics; caps and timestamp rules hold for every cue.
#![no_main]
use libfuzzer_sys::fuzz_target;
use mica_media::mux::{CUE_MAX_CHARS, VTT_MAX_CUES, parse_vtt};

fuzz_target!(|data: &[u8]| {
    let Ok(s) = std::str::from_utf8(data) else {
        return;
    };
    if let Ok(cues) = parse_vtt(s) {
        assert!(cues.len() <= VTT_MAX_CUES);
        for c in cues {
            assert!(c.start.is_finite() && c.start >= 0.0 && c.end >= c.start);
            assert!(c.text.chars().count() <= CUE_MAX_CHARS);
        }
    }
});
