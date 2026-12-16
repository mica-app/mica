//! Offline tests against responses recorded from YouTube on 2026-12-06 (secrets scrubbed).
//! Fixtures that could not be triggered are listed in docs/spikes/spike3.md.

use mica_yt::error::YtError;
use mica_yt::innertube::{PlayerResponse, parse_search};
use serde_json::Value;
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

fn status_of(name: &str) -> Option<YtError> {
    let pr = PlayerResponse::parse("t", fx(name).as_bytes()).unwrap();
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
    let pr = PlayerResponse::parse("visionos", fx("player_visionos_ok.json").as_bytes()).unwrap();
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
    let pr =
        PlayerResponse::parse("android_vr", fx("player_android_vr_ok.json").as_bytes()).unwrap();
    let sd = pr.into_playable().unwrap().streaming.unwrap();
    assert!(sd.hls_manifest_url.is_none());
    assert_eq!(sd.formats.len(), 1);
    assert!(
        sd.adaptive_formats
            .iter()
            .any(|f| f.is_audio() && f.codecs() == "mp4a.40.2")
    );

    let pr =
        PlayerResponse::parse("visionos", fx("player_visionos_captions.json").as_bytes()).unwrap();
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

#[test]
fn search_live_needs_a_live_badge() {
    // Item 0 carries BADGE_STYLE_TYPE_LIVE_NOW (as recorded 2026-12-06); without it a
    // missing length (shorts, premieres, odd renderers) must not mean live.
    let mut v = json("search_web.json");
    let items = &mut v["contents"]["twoColumnSearchResultsRenderer"]["primaryContents"]["sectionListRenderer"]
        ["contents"][0]["itemSectionRenderer"]["contents"];
    items[0]["videoRenderer"]
        .as_object_mut()
        .unwrap()
        .remove("badges");
    let items = parse_search(&v);
    assert!(!items[0].live && items[0].length.is_none());
}

#[test]
fn malformed_adaptive_formats_are_skipped_and_counted() {
    let mut v = json("player_visionos_ok.json");
    let n = v["streamingData"]["adaptiveFormats"]
        .as_array()
        .unwrap()
        .len();
    v["streamingData"]["adaptiveFormats"][0]["itag"] = serde_json::json!("not a number");
    v["streamingData"]["adaptiveFormats"][1] = serde_json::json!(42);
    let pr = PlayerResponse::parse("visionos", v.to_string().as_bytes()).unwrap();
    let sd = pr.streaming.unwrap();
    assert_eq!(sd.adaptive_formats.len(), n - 2);
    assert_eq!(sd.skipped_formats, 2);
}

#[test]
fn parse_errors_carry_no_raw_values() {
    let body = br#"{"playabilityStatus": {"status": 12345678, "reason": "SECRET-VALUE"}}"#;
    let e = PlayerResponse::parse("t", body).unwrap_err();
    let msg = e.to_string();
    assert!(matches!(e, YtError::Parse(_)), "{msg}");
    assert!(
        !msg.contains("12345678") && !msg.contains("SECRET"),
        "{msg}"
    );
    let e = PlayerResponse::parse("t", b"{not json").unwrap_err();
    assert!(!e.to_string().contains("not json"));
}

#[test]
fn debug_output_redacts_signed_urls() {
    let pr =
        PlayerResponse::parse("visionos", fx("player_visionos_captions.json").as_bytes()).unwrap();
    let f = &pr.streaming.as_ref().unwrap().adaptive_formats[0];
    let d = format!("{f:?}");
    assert!(f.url.is_some() && !d.contains("googlevideo"), "{d}");
    let c = format!("{:?}", pr.captions[0]);
    assert!(!c.contains("http"), "{c}");
    let p = mica_yt::Playable {
        route: "visionos".into(),
        master: mica_yt::Master::Remote {
            url: "https://manifest.googlevideo.com/api/manifest/hls_variant/sig/SECRET".into(),
            text: "#EXTM3U\nhttps://x.googlevideo.com/SECRET".into(),
        },
        fetched_at: std::time::SystemTime::now(),
        expires_in_seconds: Some(1),
        captions: pr.captions.clone(),
        details: None,
        storyboard: None,
    };
    let d = format!("{p:?}");
    assert!(
        !d.contains("SECRET") && d.contains("manifest.googlevideo.com"),
        "{d}"
    );
}

#[test]
fn unrecognised_wording_is_unknown_and_retryable() {
    let p = |status: &str, reason: &str| mica_yt::innertube::Playability {
        status: status.into(),
        reason: Some(reason.into()),
        subreason: None,
    };
    for (s, r) in [
        ("UNPLAYABLE", "Something new went wrong"),
        ("ERROR", "Oops"),
        ("LOGIN_REQUIRED", "Do the new thing"),
    ] {
        let e = YtError::from_playability(&p(s, r)).unwrap();
        assert!(matches!(e, YtError::Unknown(..)), "{s} {r} -> {e:?}");
        assert!(e.try_next_route());
    }
    assert!(YtError::Http(403).try_next_route());
    assert!(!YtError::Http(500).try_next_route());
}
