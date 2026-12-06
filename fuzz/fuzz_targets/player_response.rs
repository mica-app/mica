//! Player response parsing on arbitrary bytes: never panics, errors carry no input.
#![no_main]
use libfuzzer_sys::fuzz_target;
use mica_yt::innertube::PlayerResponse;

fuzz_target!(|data: &[u8]| {
    match PlayerResponse::parse("fuzz", data) {
        Ok(pr) => {
            let _ = format!("{pr:?}");
            let _ = pr.into_playable();
        }
        Err(e) => assert!(e.to_string().len() < 64, "error message too long"),
    }
});
