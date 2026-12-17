//! `hls::filter` against recorded masters (2026-12-06, secrets scrubbed) and hostile input.

use mica_yt::error::YtError;
use mica_yt::hls::{self, Cap};
use std::path::PathBuf;

fn fx(name: &str) -> String {
    let p = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/yt")
        .join(name);
    std::fs::read_to_string(&p).unwrap_or_else(|e| panic!("{}: {e}", p.display()))
}

fn cap(h: u32, subs: bool) -> Cap {
    Cap {
        keep_subtitles: subs,
        ..Cap::new(h)
    }
}

fn filter(m: &str, c: Cap) -> Result<String, YtError> {
    hls::filter(m, c).map(|f| f.text)
}

const A: &str = "https://manifest.googlevideo.com/a/index.m3u8";
const V: &str = "https://manifest.googlevideo.com/v/index.m3u8";

/// A minimal valid master: one audio group, one 720p30 avc1 variant.
fn tiny(extra_media: &str, variant_uri: &str) -> String {
    format!(
        "#EXTM3U\n#EXT-X-MEDIA:URI=\"{A}\",TYPE=AUDIO,GROUP-ID=\"a\",NAME=\"x\",DEFAULT=YES\n{extra_media}\
         #EXT-X-STREAM-INF:BANDWIDTH=1000,CODECS=\"avc1.4D401F,mp4a.40.2\",RESOLUTION=1280x720,FRAME-RATE=30,AUDIO=\"a\"\n{variant_uri}\n"
    )
}

#[test]
fn filter_keeps_only_avc1_up_to_cap() {
    let m = fx("master_aqz.m3u8");
    assert_eq!(hls::variants(&m).len(), 17);
    let f = filter(
        &m,
        Cap {
            max_fps: None,
            ..cap(1080, false)
        },
    )
    .unwrap();
    let vs = hls::variants(&f);
    assert_eq!(vs.len(), 7);
    assert!(
        vs.iter()
            .all(|v| v.codecs.contains("avc1") && v.height <= 1080)
    );
    // The default keeps the video's own frame rate, so 1080p60 is kept.
    assert!(vs.iter().any(|v| v.height == 1080 && v.fps == Some(60.0)));
    assert!(!f.contains("vp09") && !f.contains("av01"));
    assert!(f.contains("GROUP-ID=\"233\"") && f.contains("GROUP-ID=\"234\""));
    assert!(f.starts_with("#EXTM3U\n"));
}

#[test]
fn default_cap_keeps_60fps() {
    let m = fx("master_aqz.m3u8");
    let vs = hls::variants(&filter(&m, cap(1080, false)).unwrap());
    assert!(
        vs.iter().any(|v| v.height == 1080 && v.fps == Some(60.0)),
        "{vs:?}"
    );
}

#[test]
fn battery_cap_30fps_drops_60fps() {
    let m = fx("master_aqz.m3u8");
    let f = filter(
        &m,
        Cap {
            max_fps: Some(30),
            ..cap(1080, false)
        },
    )
    .unwrap();
    let vs = hls::variants(&f);
    assert!(!vs.is_empty());
    assert!(vs.iter().all(|v| v.fps.unwrap_or(0.0) <= 30.0), "{vs:?}");
}

#[test]
fn filter_respects_lower_cap_and_drops_unreferenced_audio() {
    let m = fx("master_aqz.m3u8");
    let f = filter(&m, cap(720, false)).unwrap();
    assert!(hls::variants(&f).iter().all(|v| v.height <= 720));
    let f = filter(&m, cap(144, false)).unwrap();
    assert_eq!(hls::variants(&f).len(), 1);
    assert!(f.contains("GROUP-ID=\"233\"") && !f.contains("GROUP-ID=\"234\""));
}

#[test]
fn filter_with_nothing_left_is_an_error() {
    let m = fx("master_aqz.m3u8");
    assert_eq!(filter(&m, cap(100, false)), Err(YtError::NoPlayableFormat));
}

#[test]
fn filter_subtitle_groups_optional() {
    let m = fx("master_subs.m3u8");
    assert_eq!(m.matches("TYPE=SUBTITLES").count(), 5);
    let off = filter(&m, cap(1080, false)).unwrap();
    assert!(!off.contains("SUBTITLES"));
    assert!(off.contains("TYPE=AUDIO"));
    let on = filter(&m, cap(1080, true)).unwrap();
    assert_eq!(on.matches("TYPE=SUBTITLES").count(), 5);
    assert!(on.contains("SUBTITLES=\"vtt\""));
    for l in off.lines().filter(|l| l.starts_with("#EXT-X-STREAM-INF")) {
        assert!(
            l.contains("AUDIO=\"") && l.ends_with("CLOSED-CAPTIONS=NONE"),
            "{l}"
        );
    }
}

#[test]
fn portrait_variants_are_capped_by_short_side() {
    let m = tiny("", V).replace("1280x720", "1080x1920");
    assert_eq!(
        hls::variants(&filter(&m, cap(1080, false)).unwrap()).len(),
        1
    );
    assert_eq!(filter(&m, cap(720, false)), Err(YtError::NoPlayableFormat));
}

#[test]
fn tiny_master_passes() {
    let f = filter(&tiny("", V), cap(1080, false)).unwrap();
    assert_eq!(hls::variants(&f).len(), 1);
    assert!(f.contains(V) && f.contains(A));
}

#[test]
fn untrusted_variant_uris_are_dropped() {
    for bad in [
        "http://manifest.googlevideo.com/v/index.m3u8",
        "https://evil.example/v/index.m3u8",
        "https://googlevideo.com.evil.example/v.m3u8",
        "file:///etc/passwd",
        "/relative.m3u8",
    ] {
        assert_eq!(
            filter(&tiny("", bad), cap(1080, false)),
            Err(YtError::NoPlayableFormat),
            "{bad}"
        );
    }
}

#[test]
fn untrusted_media_uri_drops_group_and_its_variants() {
    let m = tiny("", V).replace(A, "https://evil.example/a.m3u8");
    assert_eq!(filter(&m, cap(1080, false)), Err(YtError::NoPlayableFormat));
    // A bad subtitle rendition is dropped; the variant keeps playing without it.
    let subs = "#EXT-X-MEDIA:URI=\"https://evil.example/s.m3u8\",TYPE=SUBTITLES,GROUP-ID=\"s\",NAME=\"en\"\n";
    let m = tiny(subs, V).replace("AUDIO=\"a\"", "AUDIO=\"a\",SUBTITLES=\"s\"");
    let f = filter(&m, cap(1080, true)).unwrap();
    assert!(!f.contains("evil") && !f.contains("SUBTITLES"), "{f}");
    assert_eq!(hls::variants(&f).len(), 1);
}

#[test]
fn iframe_and_map_uris_are_checked() {
    let iframe = "#EXT-X-I-FRAME-STREAM-INF:BANDWIDTH=1,CODECS=\"avc1.4D401F\",RESOLUTION=1280x720,URI=\"https://evil.example/i.m3u8\"\n\
                  #EXT-X-MAP:URI=\"https://evil.example/init.mp4\"\n";
    let f = filter(&tiny(iframe, V), cap(1080, false)).unwrap();
    assert!(!f.contains("evil"), "{f}");
}

#[test]
fn key_and_session_lines_are_dropped_and_counted() {
    let keys = "#EXT-X-KEY:METHOD=AES-128,URI=\"https://manifest.googlevideo.com/k\"\n\
                #EXT-X-SESSION-KEY:METHOD=AES-128,URI=\"https://manifest.googlevideo.com/k\"\n\
                #EXT-X-SESSION-DATA:DATA-ID=\"x\",VALUE=\"y\"\n";
    let f = hls::filter(&tiny(keys, V), cap(1080, false)).unwrap();
    assert!(
        !f.text.contains("KEY") && !f.text.contains("SESSION"),
        "{}",
        f.text
    );
    assert_eq!(f.dropped_keys, 3);
}

#[test]
fn variant_uri_found_past_blank_and_comment_lines() {
    let m = tiny("", &format!("\n# a comment\n{V}"));
    let f = filter(&m, cap(1080, false)).unwrap();
    assert_eq!(hls::variants(&f).len(), 1);
    assert!(f.contains(V) && !f.contains("a comment"));
}

#[test]
fn crlf_and_bare_cr_line_endings() {
    for sep in ["\r\n", "\r"] {
        let m = tiny("", V).replace('\n', sep);
        let f = filter(&m, cap(1080, false)).unwrap();
        assert_eq!(hls::variants(&f).len(), 1, "{sep:?}");
        assert!(!f.contains('\r'));
    }
}

#[test]
fn malformed_attribute_lists_are_rejected() {
    for (from, to) in [
        ("BANDWIDTH=1000,", "BANDWIDTH=1000,BANDWIDTH=5,"),
        (
            "CODECS=\"avc1.4D401F,mp4a.40.2\"",
            "CODECS=\"avc1.4D401F,mp4a.40.2",
        ),
        ("FRAME-RATE=30", "FRAME-RATE=30\u{7}"),
    ] {
        let m = tiny("", V).replace(from, to);
        assert_eq!(
            filter(&m, cap(1080, false)),
            Err(YtError::NoPlayableFormat),
            "{to}"
        );
    }
    // Control characters in a URI line drop the variant too.
    let m = tiny("", &format!("{V}\u{1b}[2J"));
    assert_eq!(filter(&m, cap(1080, false)), Err(YtError::NoPlayableFormat));
}

#[test]
fn audio_only_master_has_one_aac_variant() {
    let m = fx("master_aqz.m3u8");
    let f = filter(
        &m,
        Cap {
            audio_only: true,
            ..cap(1080, false)
        },
    )
    .unwrap();
    let infs: Vec<&str> = f
        .lines()
        .filter(|l| l.starts_with("#EXT-X-STREAM-INF"))
        .collect();
    assert_eq!(infs.len(), 1, "{f}");
    assert!(infs[0].contains("CODECS=\"mp4a.40.2\"") && !infs[0].contains("RESOLUTION"));
    // The variant points at the AAC-LC (group 234) rendition playlist.
    let uri = f
        .lines()
        .skip_while(|l| !l.starts_with("#EXT-X-STREAM-INF"))
        .nth(1)
        .unwrap();
    assert!(uri.contains("/itag/234/"), "{uri}");
    assert!(!f.contains("EXT-X-MEDIA") && !f.contains("avc1"));
}

fn tall() -> String {
    let inf = |codec: &str, res: &str, range: &str| {
        format!(
            "#EXT-X-STREAM-INF:BANDWIDTH=1000,CODECS=\"{codec},mp4a.40.2\",RESOLUTION={res},FRAME-RATE=30,VIDEO-RANGE={range},AUDIO=\"a\"\n{V}\n"
        )
    };
    format!(
        "#EXTM3U\n#EXT-X-MEDIA:URI=\"{A}\",TYPE=AUDIO,GROUP-ID=\"a\",NAME=\"x\",DEFAULT=YES\n{}{}{}{}",
        inf("avc1.640028", "1920x1080", "SDR"),
        inf("vp09.00.50.08", "2560x1440", "SDR"),
        inf("vp09.00.51.08", "3840x2160", "SDR"),
        inf("vp09.02.51.10", "3840x2160", "PQ"),
    )
}

#[test]
fn vp9_above_1080_only_when_asked_sdr_only() {
    let m = tall();
    assert_eq!(hls::tall_vp9_heights(&m), vec![1440, 2160]);
    let plain = filter(&m, Cap::new(2160)).unwrap();
    assert_eq!(hls::variants(&plain).len(), 1, "H.264 only by default");
    let on = Cap {
        vp9_above_1080: true,
        ..Cap::new(1440)
    };
    let vs = hls::variants(&filter(&m, on).unwrap());
    let hs: Vec<u32> = vs.iter().map(|v| v.height).collect();
    assert_eq!(hs, vec![1080, 1440]);
    let on = Cap {
        vp9_above_1080: true,
        ..Cap::new(2160)
    };
    let vs = hls::variants(&filter(&m, on).unwrap());
    assert!(vs.iter().all(|v| v.video_range.as_deref() == Some("SDR")));
    assert_eq!(vs.len(), 3);
}
