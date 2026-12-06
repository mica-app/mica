//! Offline tests against responses recorded from YouTube on 2026-12-06 (secrets scrubbed).
//! Fixtures that could not be triggered are listed in docs/spikes/spike3.md.

use mica_yt::error::YtError;
use mica_yt::hls::{self, Cap};
use mica_yt::innertube::{ClientDef, Innertube, PlayerResponse, parse_search};
use serde_json::Value;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::PathBuf;

fn fx(name: &str) -> String {
    let p = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/yt")
        .join(name);
    std::fs::read_to_string(&p).unwrap_or_else(|e| panic!("{}: {e}", p.display()))
}

fn json(name: &str) -> Value {
    serde_json::from_str(&fx(name)).unwrap()
}

fn cap(h: u32, subs: bool) -> Cap {
    Cap {
        max_height: h,
        keep_subtitles: subs,
    }
}

#[test]
fn filter_keeps_only_avc1_up_to_cap() {
    let m = fx("master_aqz.m3u8");
    assert_eq!(hls::variants(&m).len(), 17);
    let f = hls::filter(&m, cap(1080, false)).unwrap();
    let vs = hls::variants(&f);
    assert_eq!(vs.len(), 7);
    assert!(
        vs.iter()
            .all(|v| v.codecs.contains("avc1") && v.height <= 1080)
    );
    assert!(vs.iter().any(|v| v.height == 1080 && v.fps == Some(60.0)));
    assert!(!f.contains("vp09") && !f.contains("av01"));
    // Both AAC groups are referenced by kept variants.
    assert!(f.contains("GROUP-ID=\"233\"") && f.contains("GROUP-ID=\"234\""));
    assert!(f.starts_with("#EXTM3U\n"));
}

#[test]
fn filter_respects_lower_cap_and_drops_unreferenced_audio() {
    let m = fx("master_aqz.m3u8");
    let f = hls::filter(&m, cap(720, false)).unwrap();
    assert!(hls::variants(&f).iter().all(|v| v.height <= 720));
    // At 144p only the HE-AAC (233) variant remains, so group 234 must go.
    let f = hls::filter(&m, cap(144, false)).unwrap();
    assert_eq!(hls::variants(&f).len(), 1);
    assert!(f.contains("GROUP-ID=\"233\"") && !f.contains("GROUP-ID=\"234\""));
}

#[test]
fn filter_with_nothing_left_is_an_error() {
    let m = fx("master_aqz.m3u8");
    assert_eq!(
        hls::filter(&m, cap(100, false)),
        Err(YtError::NoPlayableFormat)
    );
}

#[test]
fn filter_subtitle_groups_optional() {
    let m = fx("master_subs.m3u8");
    assert_eq!(m.matches("TYPE=SUBTITLES").count(), 5);
    let off = hls::filter(&m, cap(1080, false)).unwrap();
    assert!(!off.contains("SUBTITLES"));
    assert!(off.contains("TYPE=AUDIO"));
    let on = hls::filter(&m, cap(1080, true)).unwrap();
    assert_eq!(on.matches("TYPE=SUBTITLES").count(), 5);
    assert!(on.contains("SUBTITLES=\"vtt\""));
    // Stream-inf lines stay intact when the attribute is stripped.
    for l in off.lines().filter(|l| l.starts_with("#EXT-X-STREAM-INF")) {
        assert!(
            l.contains("AUDIO=\"") && l.ends_with("CLOSED-CAPTIONS=NONE"),
            "{l}"
        );
    }
}

fn status_of(name: &str) -> Option<YtError> {
    let pr = PlayerResponse::parse("t", &json(name)).unwrap();
    YtError::from_playability(&pr.playability)
}

#[test]
fn playability_fixtures_map_to_taxonomy() {
    assert!(matches!(
        status_of("playability_botcheck.json"),
        Some(YtError::BotCheck(_))
    ));
    assert_eq!(
        status_of("playability_age.json"),
        Some(YtError::AgeRestricted)
    );
    assert_eq!(
        status_of("playability_private.json"),
        Some(YtError::Private)
    );
    assert!(matches!(
        status_of("playability_removed.json"),
        Some(YtError::Removed(_))
    ));
    assert!(matches!(
        status_of("playability_unavailable.json"),
        Some(YtError::Removed(_))
    ));
    assert!(matches!(
        status_of("playability_kids_client_unavailable.json"),
        Some(YtError::ClientUnavailable(_))
    ));
    assert_eq!(
        status_of("playability_client_rejected.json"),
        Some(YtError::ClientRejected)
    );
    assert!(matches!(
        status_of("playability_live_upcoming.json"),
        Some(YtError::LiveUpcoming(_))
    ));
}

#[test]
fn synthetic_playability_for_unrecorded_classes() {
    // NOT recorded from YouTube (could not be triggered): wording follows yt-dlp's handling.
    let p = |status: &str, reason: &str| mica_yt::innertube::Playability {
        status: status.into(),
        reason: Some(reason.into()),
        subreason: None,
    };
    let g = YtError::from_playability(&p(
        "UNPLAYABLE",
        "The uploader has not made this video available in your country",
    ));
    assert_eq!(g, Some(YtError::GeoBlocked));
    let m = YtError::from_playability(&p(
        "UNPLAYABLE",
        "Join this channel to get access to members-only content",
    ));
    assert_eq!(m, Some(YtError::MembersOnly));
    assert!(matches!(
        YtError::from_playability(&p("LIVE_STREAM_OFFLINE", "Premieres in 2 hours")),
        Some(YtError::Premiere(_))
    ));
}

#[test]
fn retryable_errors_try_next_route_terminal_ones_do_not() {
    assert!(YtError::BotCheck(String::new()).try_next_route());
    assert!(YtError::ClientUnavailable(String::new()).try_next_route());
    assert!(!YtError::Private.try_next_route());
    assert!(!YtError::AgeRestricted.try_next_route());
    assert!(!YtError::RateLimited.try_next_route());
}

#[test]
fn parses_visionos_player_response() {
    let pr = PlayerResponse::parse("visionos", &json("player_visionos_ok.json")).unwrap();
    let pr = pr.into_playable().unwrap();
    let sd = pr.streaming.unwrap();
    assert!(sd.hls_manifest_url.is_some());
    assert_eq!(sd.expires_in_seconds, Some(21540));
    let f = sd.adaptive_formats.iter().find(|f| f.itag == 299).unwrap();
    assert_eq!(
        (f.width, f.height, f.fps),
        (Some(1920), Some(1080), Some(60))
    );
    assert_eq!(f.codecs(), "avc1.64002A");
    assert_eq!(f.content_length, Some(257_619_653));
    assert!(f.url.is_some() && f.signature_cipher.is_none());
    assert!(f.init_range.is_some() && f.index_range.is_some());
    let d = pr.details.unwrap();
    assert!(!d.is_live && d.length_seconds > 600);
}

#[test]
fn parses_android_vr_player_response_and_captions() {
    let pr = PlayerResponse::parse("android_vr", &json("player_android_vr_ok.json")).unwrap();
    let sd = pr.into_playable().unwrap().streaming.unwrap();
    assert!(sd.hls_manifest_url.is_none());
    assert_eq!(sd.formats.len(), 1);
    assert!(
        sd.adaptive_formats
            .iter()
            .any(|f| f.is_audio() && f.codecs() == "mp4a.40.2")
    );

    let pr = PlayerResponse::parse("visionos", &json("player_visionos_captions.json")).unwrap();
    assert!(pr.captions.len() >= 2);
    assert!(
        pr.captions
            .iter()
            .any(|c| c.language_code == "en" && !c.auto)
    );
}

#[test]
fn parses_search_results() {
    let items = parse_search(&json("search_web.json"));
    assert_eq!(items.len(), 3);
    assert!(items[0].live && items[0].length.is_none());
    assert!(items[0].views.as_deref().unwrap().contains("watching"));
    assert_eq!(items[1].length.as_deref(), Some("1:01:14"));
    assert!(items[1].views.as_deref().unwrap().ends_with("views"));
    assert!(!items[1].channel.is_empty() && !items[1].title.is_empty());
    assert!(
        items[1]
            .thumbnail
            .as_deref()
            .unwrap()
            .starts_with("https://i.ytimg.com/")
    );
}

/// Tiny HTTP server: bot-check (with a visitor id) until the request carries that id.
fn mock(ok_body: String, bot_body: String) -> (String, std::thread::JoinHandle<Vec<bool>>) {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", l.local_addr().unwrap());
    let h = std::thread::spawn(move || {
        let mut seen = vec![];
        for _ in 0..2 {
            let (mut s, _) = l.accept().unwrap();
            let mut buf = vec![0u8; 16384];
            let mut n = 0;
            loop {
                let got = s.read(&mut buf[n..]).unwrap();
                if got == 0 || n + got >= buf.len() {
                    n += got;
                    break;
                }
                n += got;
                let t = String::from_utf8_lossy(&buf[..n]).to_lowercase();
                if let Some(i) = t.find("\r\n\r\n") {
                    let len: usize = t
                        .lines()
                        .find_map(|l| l.strip_prefix("content-length: "))
                        .and_then(|v| v.trim().parse().ok())
                        .unwrap_or(0);
                    if n >= i + 4 + len {
                        break;
                    }
                }
            }
            let t = String::from_utf8_lossy(&buf[..n]).to_string();
            // Header must carry the percent-decoded value.
            let has = t
                .to_lowercase()
                .contains("x-goog-visitor-id: visitor=-decoded");
            seen.push(has);
            let body = if has { &ok_body } else { &bot_body };
            let _ = write!(
                s,
                "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            );
        }
        seen
    });
    (base, h)
}

#[tokio::test]
async fn visitor_data_is_learned_decoded_and_player_retried() {
    let mut bot = json("playability_botcheck.json");
    bot["responseContext"] = serde_json::json!({"visitorData": "visitor%3D-decoded"});
    let ok = fx("player_visionos_ok.json");
    let (base, server) = mock(ok, bot.to_string());
    let yt = Innertube::with(ClientDef::defaults(), base).unwrap();
    // The Extractor would now also download the master; this test only covers the
    // visitor-id learn-and-retry inside Innertube::player.
    let pr = yt.player("aqz-KE-bpKQ", "visionos").await.unwrap().into_playable().unwrap();
    let url = pr.streaming.unwrap().hls_manifest_url.unwrap();
    assert!(url.contains("googlevideo.com"));
    assert_eq!(server.join().unwrap(), vec![false, true]);
}
