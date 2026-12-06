//! `hls::filter` on arbitrary masters: never panics, and every URI it keeps is trusted.
#![no_main]
use libfuzzer_sys::fuzz_target;
use mica_yt::hls::{self, Cap};

fuzz_target!(|data: &[u8]| {
    let Ok(m) = std::str::from_utf8(data) else {
        return;
    };
    let caps = [
        Cap::new(1080),
        Cap { max_fps: None, keep_subtitles: true, ..Cap::new(720) },
        Cap { audio_only: true, ..Cap::new(1080) },
    ];
    for c in caps {
        if let Ok(f) = hls::filter(m, c) {
            for l in f.text.lines().filter(|l| !l.starts_with('#')) {
                assert!(mica_yt::innertube::media_url_allowed(l), "kept untrusted URI");
            }
            let _ = hls::variants(&f.text);
        }
    }
});
