//! Mica's own Innertube client: client table, `player` and `search`.
//!
//! Client definitions (names, versions, user agents, ids) follow yt-dlp 2026.11.23,
//! `yt_dlp/extractor/youtube/_base.py` (INNERTUBE_CLIENTS: web_safari l.111, android_vr l.231,
//! visionos l.313, tv l.361, tv_samsung l.384). Request shape follows `_call_api` (l.865),
//! `generate_api_headers` (l.997) and `_extract_player_response` (_video.py l.2925).
//! yt-dlp is Unlicense; no code is copied, only the public client constants.

use crate::error::YtError;
use crate::feed::{Feed, parse_pruned, stream_feed};
use percent_encoding::percent_decode_str;
use reqwest::Url;
use serde::{Deserialize, Deserializer};
use serde_json::value::RawValue;
use serde_json::{Value, json};
use std::fmt;
use std::net::IpAddr;
use std::sync::Mutex;
use std::time::Duration;

static REGION: Mutex<Option<String>> = Mutex::new(None);

/// The `gl` country code sent with every request (`None` lets YouTube decide).
pub fn set_region(gl: Option<String>) {
    let gl = gl
        .filter(|g| g.len() == 2 && g.bytes().all(|b| b.is_ascii_alphabetic()))
        .map(|g| g.to_ascii_uppercase());
    if let Ok(mut r) = REGION.lock() {
        *r = gl;
    }
}

/// One Innertube client identity. Owned strings so a signed rules file can replace the table.
#[derive(Debug, Clone, Deserialize)]
pub struct ClientDef {
    pub key: String,
    pub client_name: String,
    pub client_version: String,
    /// Value of `X-YouTube-Client-Name`.
    pub client_id: u32,
    pub user_agent: Option<String>,
    pub device_make: Option<String>,
    pub device_model: Option<String>,
    pub os_name: Option<String>,
    pub os_version: Option<String>,
    pub android_sdk_version: Option<u32>,
}

impl ClientDef {
    fn new(key: &str, name: &str, ver: &str, id: u32, ua: Option<&str>) -> Self {
        ClientDef {
            key: key.into(),
            client_name: name.into(),
            client_version: ver.into(),
            client_id: id,
            user_agent: ua.map(Into::into),
            device_make: None,
            device_model: None,
            os_name: None,
            os_version: None,
            android_sdk_version: None,
        }
    }

    /// The default table. Order is irrelevant; routes pick by key.
    pub fn defaults() -> Vec<ClientDef> {
        let mut visionos = ClientDef::new(
            "visionos",
            "VISIONOS",
            "1.02",
            101,
            Some(
                "Mozilla/5.0 (Macintosh; Intel Mac OS X 15_7_3) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/26.0 Safari/605.1.15",
            ),
        );
        visionos.device_make = Some("Apple".into());
        visionos.device_model = Some("RealityDevice17,1".into());
        visionos.os_name = Some("visionOS".into());
        visionos.os_version = Some("26.5.23O471".into());

        let mut vr = ClientDef::new(
            "android_vr",
            "ANDROID_VR",
            "1.65.10",
            28,
            Some(
                "com.google.android.apps.youtube.vr.oculus/1.65.10 (Linux; U; Android 12L; eureka-user Build/SQ3A.220605.009.A1) gzip",
            ),
        );
        vr.device_make = Some("Oculus".into());
        vr.device_model = Some("Quest 3".into());
        vr.os_name = Some("Android".into());
        vr.os_version = Some("12L".into());
        vr.android_sdk_version = Some(32);

        let safari_ua = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/15.5 Safari/605.1.15,gzip(gfe)";
        let web_safari =
            ClientDef::new("web_safari", "WEB", "2.20260708.00.00", 1, Some(safari_ua));
        // Plain WEB, no user agent override: used for search, which needs no token.
        let web = ClientDef::new("web", "WEB", "2.20260708.00.00", 1, None);

        let tv = ClientDef::new(
            "tv",
            "TVHTML5",
            "7.20260707.07.00",
            7,
            Some(
                "Mozilla/5.0 (ChromiumStylePlatform) Cobalt/25.lts.30.1034943-gold (unlike Gecko), Unknown_TV_Unknown_0/Unknown (Unknown, Unknown)",
            ),
        );
        let mut tv_samsung = ClientDef::new(
            "tv_samsung",
            "TVHTML5",
            "5.20260707",
            7,
            Some(
                "Mozilla/5.0 (SMART-TV; Linux; Tizen 2.4.0) AppleWebKit/538.1 (KHTML, like Gecko) Version/2.4.0 TV Safari/538.1",
            ),
        );
        tv_samsung.device_make = Some("Samsung".into());
        tv_samsung.device_model = Some("UKS9800".into());
        tv_samsung.os_name = Some("Tizen".into());
        tv_samsung.os_version = Some("2.4.0".into());

        vec![visionos, vr, web_safari, tv, tv_samsung, web]
    }

    fn context(&self, visitor: Option<&str>) -> Value {
        let mut c = json!({
            "clientName": self.client_name,
            "clientVersion": self.client_version,
            "hl": "en", "timeZone": "UTC", "utcOffsetMinutes": 0,
        });
        // Infallible: `c` is the object literal built just above.
        let m = c.as_object_mut().expect("json! object literal");
        if let Some(gl) = REGION.lock().ok().and_then(|r| r.clone()) {
            m.insert("gl".into(), json!(gl));
        }
        for (k, v) in [
            ("userAgent", &self.user_agent),
            ("deviceMake", &self.device_make),
            ("deviceModel", &self.device_model),
            ("osName", &self.os_name),
            ("osVersion", &self.os_version),
        ] {
            if let Some(v) = v {
                m.insert(k.into(), json!(v));
            }
        }
        if let Some(s) = self.android_sdk_version {
            m.insert("androidSdkVersion".into(), json!(s));
        }
        if let Some(v) = visitor {
            m.insert("visitorData".into(), json!(v));
        }
        json!({
            "client": c,
            "user": { "lockedSafetyMode": false }
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Playability {
    pub status: String,
    pub reason: Option<String>,
    /// The error screen's subreason, or failing that the joined `messages`.
    pub subreason: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct VideoDetails {
    pub title: String,
    pub author: String,
    pub length_seconds: u64,
    pub is_live: bool,
    pub is_upcoming: bool,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Range {
    #[serde(deserialize_with = "num")]
    pub start: u64,
    #[serde(deserialize_with = "num")]
    pub end: u64,
}

#[derive(Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Format {
    pub itag: u32,
    pub mime_type: String,
    #[serde(default)]
    pub bitrate: u64,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub fps: Option<u32>,
    pub url: Option<String>,
    pub signature_cipher: Option<String>,
    #[serde(default, deserialize_with = "opt_num")]
    pub content_length: Option<u64>,
    pub init_range: Option<Range>,
    pub index_range: Option<Range>,
}

/// Signed URLs never reach logs: `url` and `signature_cipher` print as presence only.
impl fmt::Debug for Format {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Format")
            .field("itag", &self.itag)
            .field("mime_type", &self.mime_type)
            .field("bitrate", &self.bitrate)
            .field("width", &self.width)
            .field("height", &self.height)
            .field("fps", &self.fps)
            .field("url", &self.url.as_ref().map(|_| "<redacted>"))
            .field(
                "signature_cipher",
                &self.signature_cipher.as_ref().map(|_| "<redacted>"),
            )
            .field("content_length", &self.content_length)
            .field("init_range", &self.init_range)
            .field("index_range", &self.index_range)
            .finish()
    }
}

impl Format {
    /// `avc1.64002A,mp4a.40.2` out of `video/mp4; codecs="avc1.64002A"`.
    pub fn codecs(&self) -> &str {
        self.mime_type
            .split("codecs=\"")
            .nth(1)
            .and_then(|s| s.split('"').next())
            .unwrap_or("")
    }
    pub fn is_video(&self) -> bool {
        self.mime_type.starts_with("video/")
    }
    pub fn is_audio(&self) -> bool {
        self.mime_type.starts_with("audio/")
    }
}

fn num<'de, D: Deserializer<'de>>(d: D) -> Result<u64, D::Error> {
    opt_num(d)?.ok_or_else(|| serde::de::Error::custom("missing number"))
}

/// `null` reads as the default: YouTube sends `"isLive": null` and similar.
fn nd<'de, D: Deserializer<'de>, T: Deserialize<'de> + Default>(d: D) -> Result<T, D::Error> {
    Ok(Option::<T>::deserialize(d)?.unwrap_or_default())
}

/// YouTube sends many integers as JSON strings.
fn opt_num<'de, D: Deserializer<'de>>(d: D) -> Result<Option<u64>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum N<'a> {
        U(u64),
        S(&'a str),
        Owned(String),
        Other(serde::de::IgnoredAny),
    }
    Ok(match Option::<N>::deserialize(d)? {
        Some(N::U(n)) => Some(n),
        Some(N::S(s)) => s.parse().ok(),
        Some(N::Owned(s)) => s.parse().ok(),
        _ => None,
    })
}

#[derive(Clone, Default)]
pub struct StreamingData {
    pub hls_manifest_url: Option<String>,
    pub expires_in_seconds: Option<u64>,
    /// Muxed formats (itag 18 etc.).
    pub formats: Vec<Format>,
    pub adaptive_formats: Vec<Format>,
    /// Malformed entries of `formats` / `adaptiveFormats` that were skipped.
    pub skipped_formats: usize,
    /// Only a SABR URL is present: AVPlayer cannot use it.
    pub sabr_only: bool,
}

impl fmt::Debug for StreamingData {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StreamingData")
            .field(
                "hls_manifest_url",
                &self.hls_manifest_url.as_deref().map(url_host),
            )
            .field("expires_in_seconds", &self.expires_in_seconds)
            .field("formats", &self.formats)
            .field("adaptive_formats", &self.adaptive_formats)
            .field("skipped_formats", &self.skipped_formats)
            .field("sabr_only", &self.sabr_only)
            .finish()
    }
}

/// Host part of a URL for logs (`manifest.googlevideo.com`), never path or query.
pub(crate) fn url_host(u: &str) -> &str {
    u.split("://")
        .nth(1)
        .and_then(|r| r.split(['/', '?', '#']).next())
        .unwrap_or("?")
}

#[derive(Clone)]
pub struct CaptionTrack {
    pub base_url: String,
    pub language_code: String,
    pub name: String,
    pub auto: bool,
}

impl fmt::Debug for CaptionTrack {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CaptionTrack")
            .field("base_url", &"<redacted>")
            .field("language_code", &self.language_code)
            .field("name", &self.name)
            .field("auto", &self.auto)
            .finish()
    }
}

#[derive(Debug, Clone)]
pub struct PlayerResponse {
    pub client: String,
    pub playability: Playability,
    pub details: Option<VideoDetails>,
    pub streaming: Option<StreamingData>,
    pub captions: Vec<CaptionTrack>,
    /// The storyboard spec (see `storyboard`), if the video has one.
    pub storyboard: Option<String>,
}

// Typed view of `/youtubei/v1/player`: only the fields Mica reads, deserialized straight
// from the capped body. Lists are kept raw (borrowed) and parsed per item so one malformed
// entry does not lose the rest.

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Text {
    simple_text: Option<String>,
    #[serde(deserialize_with = "nd")]
    runs: Option<Vec<Run>>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Run {
    #[serde(deserialize_with = "nd")]
    text: String,
}

impl Text {
    fn get(self) -> Option<String> {
        self.runs
            .map(|r| r.into_iter().map(|x| x.text).collect())
            .or(self.simple_text)
    }
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct RawPlayer<'a> {
    playability_status: Option<RawPlayability>,
    video_details: Option<RawDetails>,
    #[serde(borrow)]
    streaming_data: Option<RawStreaming<'a>>,
    #[serde(borrow)]
    captions: Option<RawCaptions<'a>>,
    storyboards: Option<RawStoryboards>,
    #[serde(deserialize_with = "nd")]
    response_context: RespCtx,
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct RawStoryboards {
    player_storyboard_spec_renderer: RawSpec,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct RawSpec {
    spec: Option<String>,
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(crate) struct RespCtx {
    pub(crate) visitor_data: Option<String>,
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct RawPlayability {
    status: Option<String>,
    reason: Option<String>,
    #[serde(deserialize_with = "nd")]
    messages: Vec<Value>,
    #[serde(deserialize_with = "nd")]
    error_screen: ErrorScreen,
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct ErrorScreen {
    #[serde(deserialize_with = "nd")]
    player_error_message_renderer: Pemr,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Pemr {
    subreason: Option<Text>,
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct RawDetails {
    #[serde(deserialize_with = "nd")]
    title: String,
    #[serde(deserialize_with = "nd")]
    author: String,
    #[serde(deserialize_with = "opt_num")]
    length_seconds: Option<u64>,
    #[serde(deserialize_with = "nd")]
    is_live: bool,
    #[serde(deserialize_with = "nd")]
    is_upcoming: bool,
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct RawStreaming<'a> {
    hls_manifest_url: Option<String>,
    #[serde(deserialize_with = "opt_num")]
    expires_in_seconds: Option<u64>,
    #[serde(borrow, deserialize_with = "nd")]
    formats: Vec<&'a RawValue>,
    #[serde(borrow, deserialize_with = "nd")]
    adaptive_formats: Vec<&'a RawValue>,
    server_abr_streaming_url: Option<serde::de::IgnoredAny>,
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct RawCaptions<'a> {
    #[serde(borrow, deserialize_with = "nd")]
    player_captions_tracklist_renderer: RawTracklist<'a>,
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct RawTracklist<'a> {
    #[serde(borrow, deserialize_with = "nd")]
    caption_tracks: Vec<&'a RawValue>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawCaption {
    base_url: String,
    language_code: String,
    #[serde(default)]
    name: Text,
    #[serde(default)]
    kind: Option<String>,
}

/// Category only: serde messages can quote the offending input.
pub(crate) fn category(e: &serde_json::Error) -> &'static str {
    match e.classify() {
        serde_json::error::Category::Io => "io",
        serde_json::error::Category::Syntax => "syntax",
        serde_json::error::Category::Data => "data",
        serde_json::error::Category::Eof => "eof",
    }
}

/// Deserialize each raw item on its own; returns the good ones and how many were skipped.
fn lenient<'a, T: Deserialize<'a>>(items: &[&'a RawValue]) -> (Vec<T>, usize) {
    let mut skipped = 0;
    let out = items
        .iter()
        .filter_map(|r| {
            let v = serde_json::from_str(r.get()).ok();
            skipped += usize::from(v.is_none());
            v
        })
        .collect();
    (out, skipped)
}

impl PlayerResponse {
    /// Parse a raw `/youtubei/v1/player` response body.
    pub fn parse(client: &str, body: &[u8]) -> Result<PlayerResponse, YtError> {
        Self::parse_with_visitor(client, body).map(|(p, _)| p)
    }

    pub(crate) fn parse_with_visitor(
        client: &str,
        body: &[u8],
    ) -> Result<(PlayerResponse, Option<String>), YtError> {
        let raw: RawPlayer = serde_json::from_slice(body)
            .map_err(|e| YtError::Parse(format!("player response: {}", category(&e))))?;
        let ps = raw
            .playability_status
            .ok_or_else(|| YtError::Parse("no playabilityStatus".into()))?;
        let status = ps.status.unwrap_or_default();
        if status.is_empty() {
            return Err(YtError::Parse("empty playability status".into()));
        }
        let messages: Vec<&str> = ps.messages.iter().filter_map(Value::as_str).collect();
        let playability = Playability {
            status,
            reason: ps.reason,
            subreason: ps
                .error_screen
                .player_error_message_renderer
                .subreason
                .and_then(Text::get)
                .or_else(|| (!messages.is_empty()).then(|| messages.join(" "))),
        };

        let details = raw.video_details.map(|d| VideoDetails {
            title: d.title,
            author: d.author,
            length_seconds: d.length_seconds.unwrap_or(0),
            is_live: d.is_live,
            is_upcoming: d.is_upcoming,
        });

        let streaming = raw.streaming_data.map(|sd| {
            let (formats, s1) = lenient::<Format>(&sd.formats);
            let (adaptive_formats, s2) = lenient::<Format>(&sd.adaptive_formats);
            StreamingData {
                sabr_only: sd.server_abr_streaming_url.is_some()
                    && sd.hls_manifest_url.is_none()
                    && formats.is_empty()
                    && adaptive_formats.is_empty(),
                hls_manifest_url: sd.hls_manifest_url,
                expires_in_seconds: sd.expires_in_seconds,
                formats,
                adaptive_formats,
                skipped_formats: s1 + s2,
            }
        });

        let tracks = raw
            .captions
            .map(|c| c.player_captions_tracklist_renderer.caption_tracks)
            .unwrap_or_default();
        let captions = lenient::<RawCaption>(&tracks)
            .0
            .into_iter()
            .map(|t| CaptionTrack {
                base_url: t.base_url,
                language_code: t.language_code,
                name: t.name.get().unwrap_or_default(),
                auto: t.kind.as_deref() == Some("asr"),
            })
            .collect();

        Ok((
            PlayerResponse {
                client: client.into(),
                playability,
                details,
                streaming,
                captions,
                storyboard: raw
                    .storyboards
                    .and_then(|s| s.player_storyboard_spec_renderer.spec),
            },
            raw.response_context.visitor_data,
        ))
    }

    /// `Err` for any non-OK playability, then for a missing/unusable streamingData.
    pub fn into_playable(self) -> Result<PlayerResponse, YtError> {
        if let Some(e) = YtError::from_playability(&self.playability) {
            return Err(e);
        }
        match &self.streaming {
            Some(s) if s.sabr_only => Err(YtError::NoPlayableFormat),
            Some(s)
                if s.hls_manifest_url.is_some()
                    || !s.formats.is_empty()
                    || !s.adaptive_formats.is_empty() =>
            {
                Ok(self)
            }
            _ => Err(YtError::NoPlayableFormat),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchItem {
    pub video_id: String,
    pub title: String,
    pub channel: String,
    /// "3:54"; `None` for live streams and some other renderers.
    pub length: Option<String>,
    /// "1.2M views" or "7,679 watching".
    pub views: Option<String>,
    /// "3 days ago"; `None` for live streams.
    pub published: Option<String>,
    pub thumbnail: Option<String>,
    /// A LIVE badge or LIVE time-status overlay is present.
    pub live: bool,
}

/// Pull `videoRenderer` items out of a `/search` response. The renderer tree is
/// polymorphic, so this walks a borrowed `Value` without cloning it.
pub fn parse_search(v: &Value) -> Vec<SearchItem> {
    fn text(p: &Value) -> Option<String> {
        if let Some(s) = p["simpleText"].as_str() {
            return Some(s.into());
        }
        let runs = p["runs"].as_array()?;
        Some(runs.iter().filter_map(|x| x["text"].as_str()).collect())
    }
    fn is_live(r: &Value) -> bool {
        let badge = r["badges"].as_array().is_some_and(|a| {
            a.iter()
                .any(|b| b["metadataBadgeRenderer"]["style"] == "BADGE_STYLE_TYPE_LIVE_NOW")
        });
        let overlay = r["thumbnailOverlays"].as_array().is_some_and(|a| {
            a.iter()
                .any(|o| o["thumbnailOverlayTimeStatusRenderer"]["style"] == "LIVE")
        });
        badge || overlay
    }
    fn walk(o: &Value, out: &mut Vec<SearchItem>) {
        match o {
            Value::Object(m) => {
                if let Some((r, id)) = m
                    .get("videoRenderer")
                    .and_then(|r| Some((r, r["videoId"].as_str()?)))
                {
                    out.push(SearchItem {
                        video_id: id.into(),
                        title: text(&r["title"]).unwrap_or_default(),
                        channel: text(&r["longBylineText"])
                            .or_else(|| text(&r["ownerText"]))
                            .unwrap_or_default(),
                        live: is_live(r),
                        length: text(&r["lengthText"]),
                        views: text(&r["viewCountText"]),
                        published: text(&r["publishedTimeText"]),
                        thumbnail: r["thumbnail"]["thumbnails"]
                            .as_array()
                            .and_then(|a| a.last())
                            .and_then(|t| t["url"].as_str())
                            .map(Into::into),
                    });
                } else {
                    m.values().for_each(|x| walk(x, out));
                }
            }
            Value::Array(a) => a.iter().for_each(|x| walk(x, out)),
            _ => {}
        }
    }
    let mut out = vec![];
    walk(v, &mut out);
    out
}

/// Player and search JSON bodies.
const JSON_CAP: usize = 2 * 1024 * 1024;
/// HLS master and media playlists.
const PLAYLIST_CAP: usize = 1024 * 1024;
const IMAGE_CAP: usize = 1024 * 1024;
/// One caption file (automatic captions of a four-hour video run to several MB).
const CAPTION_CAP: usize = 16 * 1024 * 1024;
/// WEB `browse` / `next` / `search` bodies: a watch page's `next` is often 1.5–2.5 MB.
const FEED_CAP: usize = 4 * 1024 * 1024;

/// Hosts Mica may talk to (technical plan §3/§11). The app sandbox cannot filter by host,
/// so this is the only enforcement.
pub fn host_allowed(u: &Url) -> bool {
    let host_ok = match u.host_str() {
        Some("www.youtube.com" | "youtubei.googleapis.com" | "i.ytimg.com") => true,
        Some(h) => h
            .strip_suffix(".googlevideo.com")
            .is_some_and(|sub| !sub.is_empty() && sub.split('.').all(|l| !l.is_empty())),
        None => false,
    };
    u.scheme() == "https"
        && u.port().is_none()
        && u.username().is_empty()
        && u.password().is_none()
        && host_ok
}

/// Where the page, API and RSS requests (and their redirects) may go.
pub fn api_url_allowed(u: &Url) -> bool {
    u.scheme() == "https"
        && u.port().is_none()
        && u.username().is_empty()
        && u.password().is_none()
        && matches!(
            u.host_str(),
            Some("www.youtube.com" | "youtubei.googleapis.com")
        )
}

/// The caption path of www.youtube.com, and nothing else on it.
pub fn caption_url_allowed(u: &Url) -> bool {
    api_url_allowed(u) && u.host_str() == Some("www.youtube.com") && u.path() == "/api/timedtext"
}

/// Hosts that serve thumbnails, avatars and channel art.
const IMAGE_HOSTS: [&str; 3] = ["i.ytimg.com", "yt3.ggpht.com", "yt3.googleusercontent.com"];

/// Images come only from [`IMAGE_HOSTS`] over https, with no port or credentials.
pub fn image_url_allowed(u: &Url) -> bool {
    u.scheme() == "https"
        && u.port().is_none()
        && u.username().is_empty()
        && u.password().is_none()
        && u.host_str().is_some_and(|h| IMAGE_HOSTS.contains(&h))
}

/// JPEG, PNG or WebP by magic bytes.
fn is_image(b: &[u8]) -> bool {
    b.starts_with(&[0xFF, 0xD8, 0xFF])
        || b.starts_with(b"\x89PNG\r\n\x1a\n")
        || (b.len() >= 12 && &b[..4] == b"RIFF" && &b[8..12] == b"WEBP")
}

/// HLS playlists and segments come only from `*.googlevideo.com` over https.
pub fn media_url_allowed(u: &str) -> bool {
    Url::parse(u).is_ok_and(|u| {
        host_allowed(&u)
            && u.host_str()
                .is_some_and(|h| h.ends_with(".googlevideo.com"))
    })
}

fn is_loopback(u: &Url) -> bool {
    match u.host_str() {
        Some("localhost") => true,
        Some(h) => h
            .trim_start_matches('[')
            .trim_end_matches(']')
            .parse::<IpAddr>()
            .is_ok_and(|ip| ip.is_loopback()),
        None => false,
    }
}

/// `visitorData` as sent in `X-Goog-Visitor-Id`: non-empty, at most 1024 visible ASCII bytes.
/// (Real values were ~440 bytes on 2026-12-06, so the suggested 256 would reject them.)
const MAX_VISITOR: usize = 1024;

fn valid_visitor(v: &str) -> bool {
    !v.is_empty() && v.len() <= MAX_VISITOR && v.bytes().all(|b| b.is_ascii_graphic())
}

/// Read a body, failing with `TooLarge` past `cap` bytes. Counts bytes after
/// decompression, so a small gzip body cannot expand past the cap.
async fn read_capped(mut resp: reqwest::Response, cap: usize) -> Result<Vec<u8>, YtError> {
    if resp.content_length().is_some_and(|n| n > cap as u64) {
        return Err(YtError::TooLarge);
    }
    let mut out = Vec::with_capacity(
        resp.content_length()
            .map_or(0, |n| usize::try_from(n).unwrap_or(cap))
            .min(cap),
    );
    while let Some(c) = resp.chunk().await.map_err(YtError::from_reqwest)? {
        if out.len() + c.len() > cap {
            return Err(YtError::TooLarge);
        }
        out.extend_from_slice(&c);
    }
    Ok(out)
}

fn is_bot_check(pr: &PlayerResponse) -> bool {
    matches!(
        YtError::from_playability(&pr.playability),
        Some(YtError::BotCheck(_))
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Endpoint {
    Browse,
    Next,
    Search,
    LiveChat,
    LiveChatReplay,
}

impl Endpoint {
    fn path(self) -> &'static str {
        match self {
            Endpoint::Browse => "browse",
            Endpoint::Next => "next",
            Endpoint::Search => "search",
            Endpoint::LiveChat => "live_chat/get_live_chat",
            Endpoint::LiveChatReplay => "live_chat/get_live_chat_replay",
        }
    }
}

/// A client whose redirects may only end on URLs `allow` accepts (never a loopback
/// address, not even in tests), so a wrong redirect host is refused before any connection.
fn build_client(loopback: bool, allow: fn(&Url) -> bool) -> Result<reqwest::Client, YtError> {
    let redirects = reqwest::redirect::Policy::custom(move |a| {
        if a.previous().len() > 3 {
            a.error("too many redirects")
        } else if allow(a.url()) {
            a.follow()
        } else {
            a.error("redirect to an untrusted host")
        }
    });
    reqwest::Client::builder()
        // Limit silence, not total time: a 10 MB download piece on a slow line is still
        // arriving when a 15 s whole-request limit cut it off ("Download failed: timeout").
        .connect_timeout(Duration::from_secs(10))
        .read_timeout(Duration::from_secs(20))
        .https_only(!loopback)
        .redirect(redirects)
        .pool_max_idle_per_host(1)
        .pool_idle_timeout(Duration::from_secs(30))
        .build()
        .map_err(YtError::from_reqwest)
}

/// The answer to a conditional RSS request.
#[derive(Debug)]
pub enum RssFetch {
    NotModified,
    Fresh {
        feed: crate::rss::RssFeed,
        etag: Option<String>,
        last_modified: Option<String>,
    },
}

pub struct Innertube {
    /// Innertube and RSS: redirects only within [`api_url_allowed`].
    http: reqwest::Client,
    /// Playlists: redirects only to googlevideo.com.
    media_http: reqwest::Client,
    /// Pictures: redirects only to the image hosts.
    image_http: reqwest::Client,
    base: String,
    /// Test mode: `base` is a loopback address and may be plain http.
    loopback: bool,
    clients: Vec<ClientDef>,
    visitor: Mutex<Option<String>>,
}

impl Innertube {
    pub fn new() -> Result<Innertube, YtError> {
        Self::with(ClientDef::defaults(), "https://www.youtube.com".into())
    }

    /// Custom client table and base URL. `base` must be an allowlisted https host, or a
    /// loopback address (tests), which may be plain http.
    pub fn with(clients: Vec<ClientDef>, base: String) -> Result<Innertube, YtError> {
        let u = Url::parse(&base).map_err(|_| YtError::UntrustedUrl)?;
        let loopback = is_loopback(&u);
        if !(host_allowed(&u) || loopback) {
            return Err(YtError::UntrustedUrl);
        }
        let http = build_client(loopback, api_url_allowed)?;
        let media_http = build_client(loopback, |u| media_url_allowed(u.as_str()))?;
        let image_http = build_client(loopback, image_url_allowed)?;
        Ok(Innertube {
            http,
            media_http,
            image_http,
            base: base.trim_end_matches('/').to_owned(),
            loopback,
            clients,
            visitor: Mutex::new(None),
        })
    }

    fn url_allowed(&self, u: &Url) -> bool {
        host_allowed(u) || (self.loopback && is_loopback(u))
    }

    /// GET of a manifest or playlist (≤ 1 MB). Only allowlisted https hosts.
    pub async fn get_text(&self, url: &str) -> Result<String, YtError> {
        let u = Url::parse(url).map_err(|_| YtError::UntrustedUrl)?;
        if !self.url_allowed(&u) {
            return Err(YtError::UntrustedUrl);
        }
        let resp = self
            .media_http
            .get(u)
            .send()
            .await
            .map_err(YtError::from_reqwest)?;
        // Redirects may only end on another googlevideo media host, never on a page host.
        if !(self.loopback && is_loopback(resp.url())) && !media_url_allowed(resp.url().as_str()) {
            return Err(YtError::UntrustedUrl);
        }
        match resp.status().as_u16() {
            200..=299 => {}
            429 => return Err(YtError::RateLimited),
            403 => return Err(YtError::StreamForbidden),
            s => return Err(YtError::Http(s)),
        }
        let body = read_capped(resp, PLAYLIST_CAP).await?;
        String::from_utf8(body).map_err(|_| YtError::Parse("playlist: utf8".into()))
    }

    /// GET of one caption file (at most `cap` bytes): only `https://www.youtube.com/api/timedtext`,
    /// also after redirects. No cookies, visitor id or other identifying headers.
    pub async fn get_caption(&self, url: &str, cap: usize) -> Result<Vec<u8>, YtError> {
        let u = Url::parse(url).map_err(|_| YtError::UntrustedUrl)?;
        if !caption_url_allowed(&u) && !(self.loopback && is_loopback(&u)) {
            return Err(YtError::UntrustedUrl);
        }
        let resp = self
            .http
            .get(u)
            .send()
            .await
            .map_err(YtError::from_reqwest)?;
        if !(self.loopback && is_loopback(resp.url())) && !caption_url_allowed(resp.url()) {
            return Err(YtError::UntrustedUrl);
        }
        match resp.status().as_u16() {
            200..=299 => {}
            429 => return Err(YtError::RateLimited),
            s => return Err(YtError::Http(s)),
        }
        read_capped(resp, cap).await
    }

    /// The lines of a caption track, as json3 (word times), at most 2 MB.
    pub async fn caption_cues(
        &self,
        track: &CaptionTrack,
    ) -> Result<Vec<crate::timedtext::Cue>, YtError> {
        let mut u = Url::parse(&track.base_url).map_err(|_| YtError::UntrustedUrl)?;
        let kept: Vec<(String, String)> = u
            .query_pairs()
            .filter(|(k, _)| k != "fmt")
            .map(|(k, v)| (k.into_owned(), v.into_owned()))
            .collect();
        u.query_pairs_mut()
            .clear()
            .extend_pairs(kept)
            .append_pair("fmt", "json3");
        let body = self.get_caption(u.as_str(), CAPTION_CAP).await?;
        let auto = track.auto;
        tokio::task::spawn_blocking(move || crate::timedtext::parse_json3(&body, auto))
            .await
            .map_err(|_| YtError::Parse("captions: parser stopped".into()))?
    }

    /// GET of one media segment (at most `cap` bytes) from googlevideo hosts only, also after
    /// redirects. No cookies or identifying headers: the same client as playlists.
    pub async fn get_media(&self, url: &str, cap: usize) -> Result<Vec<u8>, YtError> {
        self.get_media_inner(url, None, cap).await
    }

    /// Inclusive HTTP `Range` GET (`bytes=start-end`) of a media file (at most `cap` bytes),
    /// checked against the allowlist before and after redirects.
    pub async fn get_media_range(
        &self,
        url: &str,
        start: u64,
        end: u64,
        cap: usize,
    ) -> Result<Vec<u8>, YtError> {
        self.get_media_inner(url, Some((start, end)), cap).await
    }

    async fn get_media_inner(
        &self,
        url: &str,
        range: Option<(u64, u64)>,
        cap: usize,
    ) -> Result<Vec<u8>, YtError> {
        read_capped(self.media_response(url, range).await?, cap).await
    }

    /// GET of a whole media file, handed to `sink` piece by piece so nothing is held in memory. Fails with `TooLarge` past `cap` bytes; returns the bytes sent.
    pub async fn get_media_into(
        &self,
        url: &str,
        cap: u64,
        sink: &mut (dyn FnMut(&[u8]) -> std::io::Result<()> + Send),
    ) -> Result<u64, YtError> {
        let mut resp = self.media_response(url, None).await?;
        if resp.content_length().is_some_and(|n| n > cap) {
            return Err(YtError::TooLarge);
        }
        let mut total = 0u64;
        while let Some(c) = resp.chunk().await.map_err(YtError::from_reqwest)? {
            total += c.len() as u64;
            if total > cap {
                return Err(YtError::TooLarge);
            }
            sink(&c).map_err(|_| YtError::InvalidInput("write failed"))?;
        }
        Ok(total)
    }

    async fn media_response(
        &self,
        url: &str,
        range: Option<(u64, u64)>,
    ) -> Result<reqwest::Response, YtError> {
        let u = Url::parse(url).map_err(|_| YtError::UntrustedUrl)?;
        // Media comes only from googlevideo, checked before any request is sent.
        if !(self.loopback && is_loopback(&u)) && !media_url_allowed(u.as_str()) {
            return Err(YtError::UntrustedUrl);
        }
        let mut req = self.media_http.get(u);
        if let Some((start, end)) = range {
            req = req.header("Range", format!("bytes={start}-{end}"));
        }
        let resp = req.send().await.map_err(YtError::from_reqwest)?;
        if !(self.loopback && is_loopback(resp.url())) && !media_url_allowed(resp.url().as_str()) {
            return Err(YtError::UntrustedUrl);
        }
        match resp.status().as_u16() {
            200..=299 => {}
            429 => return Err(YtError::RateLimited),
            403 => return Err(YtError::StreamForbidden),
            s => return Err(YtError::Http(s)),
        }
        Ok(resp)
    }

    /// GET of a JPEG, PNG or WebP (≤ 1 MB) from the image hosts only, also after redirects.
    pub async fn get_image(&self, url: &str) -> Result<Vec<u8>, YtError> {
        let u = Url::parse(url).map_err(|_| YtError::UntrustedUrl)?;
        if !self.image_url_ok(&u) {
            return Err(YtError::UntrustedUrl);
        }
        let resp = self
            .image_http
            .get(u)
            .send()
            .await
            .map_err(YtError::from_reqwest)?;
        if !self.image_url_ok(resp.url()) {
            return Err(YtError::UntrustedUrl);
        }
        match resp.status().as_u16() {
            200..=299 => {}
            429 => return Err(YtError::RateLimited),
            s => return Err(YtError::Http(s)),
        }
        let body = read_capped(resp, IMAGE_CAP).await?;
        if !is_image(&body) {
            return Err(YtError::Parse("image: not jpeg, png or webp".into()));
        }
        Ok(body)
    }

    fn image_url_ok(&self, u: &Url) -> bool {
        image_url_allowed(u) || (self.loopback && is_loopback(u))
    }

    /// A channel's public RSS file. Sent without the visitor id (or anything else that
    /// ties channels to one viewing session); `etag` and `last_modified` from the last
    /// answer make the request conditional.
    pub async fn get_rss(
        &self,
        channel_id: &str,
        etag: Option<&str>,
        last_modified: Option<&str>,
    ) -> Result<RssFetch, YtError> {
        if !crate::rss::valid_channel_id(channel_id) {
            return Err(YtError::InvalidInput("channel id"));
        }
        let header_ok =
            |v: &&str| v.len() <= 200 && v.bytes().all(|b| b.is_ascii_graphic() || b == b' ');
        let mut req = self.http.get(format!(
            "{}/feeds/videos.xml?channel_id={channel_id}",
            self.base
        ));
        if let Some(e) = etag.filter(header_ok) {
            req = req.header("If-None-Match", e);
        }
        if let Some(m) = last_modified.filter(header_ok) {
            req = req.header("If-Modified-Since", m);
        }
        let resp = req.send().await.map_err(YtError::from_reqwest)?;
        let h = |name: &str| {
            resp.headers()
                .get(name)
                .and_then(|v| v.to_str().ok())
                .filter(header_ok)
                .map(str::to_owned)
        };
        let (new_etag, new_modified) = (h("etag"), h("last-modified"));
        match resp.status().as_u16() {
            304 => return Ok(RssFetch::NotModified),
            200..=299 => {}
            429 => return Err(YtError::RateLimited),
            s => return Err(YtError::Http(s)),
        }
        let body = read_capped(resp, crate::rss::MAX_BYTES).await?;
        let feed = tokio::task::spawn_blocking(move || crate::rss::parse(&body))
            .await
            .map_err(|_| YtError::Parse("rss: parser stopped".into()))??;
        Ok(RssFetch::Fresh {
            feed,
            etag: new_etag,
            last_modified: new_modified,
        })
    }

    pub fn client(&self, key: &str) -> Option<&ClientDef> {
        self.clients.iter().find(|c| c.key == key)
    }

    fn visitor_lock(&self) -> std::sync::MutexGuard<'_, Option<String>> {
        // The guarded value is a plain Option<String>: a panic elsewhere cannot leave it
        // half-written, so a poisoned lock is still safe to use.
        self.visitor.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// The visitor id learned from YouTube. Memory only: never stored, never exported.
    pub fn visitor_data(&self) -> Option<String> {
        self.visitor_lock().clone()
    }

    #[doc(hidden)]
    pub fn learn_visitor_for_test(&self, v: &str) {
        self.learn_visitor(None, Some(v));
    }

    /// Forget the cached visitor id so the next request starts a fresh YouTube session.
    pub fn clear_visitor(&self) {
        *self.visitor_lock() = None;
    }

    /// Forget the cached visitor id only if it is still the one that failed: another
    /// request may already have replaced it.
    fn reset_visitor_if(&self, failed: &str) {
        let mut g = self.visitor_lock();
        if g.as_deref() == Some(failed) {
            *g = None;
        }
    }

    /// Learn the visitor id from a response when none was sent; never cache an empty or
    /// malformed value (it would be sent forever).
    fn learn_visitor(&self, sent: Option<&str>, vd: Option<&str>) {
        if sent.is_some() {
            return;
        }
        let learned = vd
            .map(|vd| percent_decode_str(vd).decode_utf8_lossy().trim().to_owned())
            .filter(|vd| valid_visitor(vd));
        if let Some(vd) = learned {
            self.visitor_lock().get_or_insert(vd);
        }
    }

    /// POST an endpoint with the given client and visitor id; returns the capped body.
    /// Without a visitor id every player request is answered "Sign in to confirm you're
    /// not a bot" (verified 2026-12-06).
    async fn call(
        &self,
        ep: &str,
        key: &str,
        visitor: Option<&str>,
        body: Value,
    ) -> Result<Vec<u8>, YtError> {
        self.call_capped(ep, key, visitor, body, JSON_CAP).await
    }

    async fn call_capped(
        &self,
        ep: &str,
        key: &str,
        visitor: Option<&str>,
        mut body: Value,
        cap: usize,
    ) -> Result<Vec<u8>, YtError> {
        let c = self
            .client(key)
            .ok_or(YtError::InvalidInput("unknown client"))?;
        body["context"] = c.context(visitor);
        let mut req = self
            .http
            .post(format!("{}/youtubei/v1/{ep}?prettyPrint=false", self.base))
            .header("X-YouTube-Client-Name", c.client_id.to_string())
            .header("X-YouTube-Client-Version", &c.client_version)
            .header("Origin", "https://www.youtube.com")
            .json(&body);
        if let Some(ua) = &c.user_agent {
            req = req.header("User-Agent", ua);
        }
        if let Some(v) = visitor {
            req = req.header("X-Goog-Visitor-Id", v);
        }
        let resp = req.send().await.map_err(YtError::from_reqwest)?;
        match resp.status().as_u16() {
            200..=299 => {}
            429 => return Err(YtError::RateLimited),
            // 403 here rejects the client (retryable), it is not a stream 403.
            s => return Err(YtError::Http(s)),
        }
        read_capped(resp, cap).await
    }

    async fn player_once(
        &self,
        video_id: &str,
        client: &str,
        visitor: Option<&str>,
    ) -> Result<PlayerResponse, YtError> {
        let body = json!({
            "videoId": video_id,
            "playbackContext": {"contentPlaybackContext": {"html5Preference": "HTML5_PREF_WANTS"}},
            "contentCheckOk": true,
            "racyCheckOk": true,
        });
        let raw = self.call("player", client, visitor, body).await?;
        let (pr, vd) = PlayerResponse::parse_with_visitor(client, &raw)?;
        self.learn_visitor(visitor, vd.as_deref());
        Ok(pr)
    }

    /// Raw player response for one client. Never turns playability into `Err`; use
    /// [`PlayerResponse::into_playable`] for that. On a bot check: drops a stale visitor
    /// id, and retries once with a freshly learned one.
    pub async fn player(&self, video_id: &str, client: &str) -> Result<PlayerResponse, YtError> {
        let mut sent = self.visitor_data();
        let mut pr = self.player_once(video_id, client, sent.as_deref()).await?;
        if !is_bot_check(&pr) {
            return Ok(pr);
        }
        if let Some(stale) = sent.take() {
            self.reset_visitor_if(&stale);
            sent = self.visitor_data();
            pr = self.player_once(video_id, client, sent.as_deref()).await?;
            if !is_bot_check(&pr) {
                return Ok(pr);
            }
        }
        let now = self.visitor_data();
        if now.is_some() && now != sent {
            return self.player_once(video_id, client, now.as_deref()).await;
        }
        Ok(pr)
    }

    /// POST `browse`, `next` or `search` through the plain WEB client (no PO token needed
    /// for these) and return the parsed body, without the subtrees no parser reads.
    /// Learns the visitor id like `player` does.
    pub async fn web_json(&self, endpoint: Endpoint, body: Value) -> Result<Value, YtError> {
        let visitor = self.visitor_data();
        let v: Value = self
            .web_parsed(endpoint, body, visitor.as_deref(), parse_pruned)
            .await?;
        self.learn_visitor(
            visitor.as_deref(),
            v["responseContext"]["visitorData"].as_str(),
        );
        Ok(v)
    }

    /// [`web_json`](Self::web_json) and [`parse_feed`](crate::feed::parse_feed) in one
    /// pass, without a `Value` tree of the whole body (review O-4). For the large list
    /// responses: Home topics, search, playlists.
    pub async fn web_feed(&self, endpoint: Endpoint, body: Value) -> Result<Feed, YtError> {
        let visitor = self.visitor_data();
        let (feed, vd) = self
            .web_parsed(endpoint, body, visitor.as_deref(), stream_feed)
            .await?;
        self.learn_visitor(visitor.as_deref(), vd.as_deref());
        Ok(feed)
    }

    /// POST through the WEB client and run `parse` on the body off the async workers; the
    /// raw body is freed as soon as `parse` returns.
    async fn web_parsed<T: Send + 'static>(
        &self,
        endpoint: Endpoint,
        body: Value,
        visitor: Option<&str>,
        parse: fn(&[u8]) -> Result<T, serde_json::Error>,
    ) -> Result<T, YtError> {
        let ep = endpoint.path();
        let raw = self.call_capped(ep, "web", visitor, body, FEED_CAP).await?;
        tokio::task::spawn_blocking(move || parse(&raw))
            .await
            .map_err(|e| {
                let what = if e.is_panic() {
                    "panicked"
                } else {
                    "was cancelled"
                };
                YtError::Parse(format!("{ep} response: parser task {what}"))
            })?
            .map_err(|e| match crate::feed::feed_error(&e) {
                YtError::TooDeep => YtError::TooDeep,
                _ => YtError::Parse(format!("{ep} response: {}", category(&e))),
            })
    }

    /// Search through the plain WEB client (no PO token needed, verified 2026-12-06; the
    /// visionos and android_vr search responses carry no `videoRenderer` items).
    pub async fn search(&self, query: &str) -> Result<Vec<SearchItem>, YtError> {
        let visitor = self.visitor_data();
        let raw = self
            .call(
                "search",
                "web",
                visitor.as_deref(),
                json!({
                    "query": query,
                    "contentCheckOk": true,
                    "racyCheckOk": true,
                }),
            )
            .await?;
        let v: Value = serde_json::from_slice(&raw)
            .map_err(|e| YtError::Parse(format!("search response: {}", category(&e))))?;
        self.learn_visitor(
            visitor.as_deref(),
            v["responseContext"]["visitorData"].as_str(),
        );
        let items = parse_search(&v);
        if items.is_empty() && v.get("contents").is_none() {
            return Err(YtError::Parse("search: no contents".into()));
        }
        Ok(items)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_caption_path_is_a_caption_url() {
        let ok = |s: &str| caption_url_allowed(&Url::parse(s).unwrap());
        assert!(ok("https://www.youtube.com/api/timedtext?v=x&lang=en"));
        assert!(!ok("https://www.youtube.com/api/stats/playback"));
        assert!(!ok("https://www.youtube.com/api/timedtext/x"));
        assert!(!ok("https://youtubei.googleapis.com/api/timedtext"));
        assert!(!ok("http://www.youtube.com/api/timedtext"));
        assert!(!ok("https://www.youtube.com:8443/api/timedtext"));
    }

    #[test]
    fn stale_visitor_reset_only_clears_the_failed_value() {
        let yt = Innertube::new().unwrap();
        yt.learn_visitor(None, Some("fresh"));
        // A concurrent request failed with an older id: the fresh one must survive.
        yt.reset_visitor_if("old");
        assert_eq!(yt.visitor_data().as_deref(), Some("fresh"));
        yt.reset_visitor_if("fresh");
        assert_eq!(yt.visitor_data(), None);
    }

    #[test]
    fn clear_visitor_drops_the_cached_id() {
        let yt = Innertube::new().unwrap();
        yt.learn_visitor(None, Some("Cgt%3D"));
        assert!(yt.visitor_data().is_some());
        yt.clear_visitor();
        assert_eq!(yt.visitor_data(), None);
    }

    #[test]
    fn learned_visitor_is_validated() {
        let yt = Innertube::new().unwrap();
        yt.learn_visitor(None, Some("bad%0Avalue"));
        assert_eq!(yt.visitor_data(), None);
        yt.learn_visitor(None, Some("Cgt%3D"));
        assert_eq!(yt.visitor_data().as_deref(), Some("Cgt="));
    }

    #[test]
    fn allowlist() {
        let ok = |s: &str| host_allowed(&Url::parse(s).unwrap());
        assert!(ok("https://www.youtube.com/youtubei/v1/player"));
        assert!(ok("https://rr1---sn-abc.googlevideo.com/videoplayback"));
        assert!(ok(
            "https://manifest.googlevideo.com/api/manifest/hls_variant"
        ));
        assert!(ok("https://i.ytimg.com/vi/x/mqdefault.jpg"));
        assert!(!ok("http://www.youtube.com/"));
        assert!(!ok("https://googlevideo.com/"));
        assert!(!ok("https://x.googlevideo.com.evil.example/"));
        assert!(!ok("https://youtube.com/"));
        assert!(!ok("https://user@www.youtube.com/"));
        assert!(!ok("https://www.youtube.com:444/"));
        assert!(media_url_allowed("https://manifest.googlevideo.com/x"));
        assert!(!media_url_allowed("https://www.youtube.com/x"));
    }

    #[test]
    fn image_hosts() {
        let ok = |s: &str| image_url_allowed(&Url::parse(s).unwrap());
        assert!(ok("https://i.ytimg.com/vi/x/mqdefault.jpg"));
        assert!(ok("https://yt3.ggpht.com/a=s88"));
        assert!(ok("https://yt3.googleusercontent.com/a=s88"));
        assert!(!ok("https://www.youtube.com/x.jpg"));
        assert!(!ok("https://rr1---sn-abc.googlevideo.com/x.jpg"));
        assert!(!ok("https://yt3.ggpht.com.evil.example/a"));
        assert!(!ok("https://evil.example/yt3.ggpht.com"));
        assert!(!ok("http://i.ytimg.com/vi/x/mqdefault.jpg"));
        assert!(!ok("https://i.ytimg.com:8443/x.jpg"));
        assert!(!ok("https://u@i.ytimg.com/x.jpg"));
    }

    #[test]
    fn image_magic_bytes() {
        assert!(is_image(&[0xFF, 0xD8, 0xFF, 0xE0, 0]));
        assert!(is_image(b"\x89PNG\r\n\x1a\nrest"));
        assert!(is_image(b"RIFF\x10\0\0\0WEBPVP8 "));
        assert!(!is_image(b"RIFF\x10\0\0\0WAVEfmt "));
        assert!(!is_image(b"<html>"));
        assert!(!is_image(b"GIF89a"));
        assert!(!is_image(b""));
    }

    #[tokio::test]
    async fn get_image_only_fetches_image_hosts() {
        let yt = Innertube::new().unwrap();
        for u in [
            "https://www.youtube.com/vi/x/mqdefault.jpg",
            "https://rr1---sn-abc.googlevideo.com/x.jpg",
            "http://i.ytimg.com/vi/x/mqdefault.jpg",
            "https://evil.example/yt3.ggpht.com",
        ] {
            assert!(
                matches!(yt.get_image(u).await, Err(YtError::UntrustedUrl)),
                "{u}"
            );
        }
    }

    #[tokio::test]
    async fn get_media_range_rejects_untrusted_urls() {
        let yt = Innertube::new().unwrap();
        for u in [
            "http://rr1---sn-abc.googlevideo.com/videoplayback",
            "https://evil.example/videoplayback",
            "https://www.youtube.com/watch?v=x",
        ] {
            assert!(
                matches!(
                    yt.get_media_range(u, 0, 1023, 2048).await,
                    Err(YtError::UntrustedUrl)
                ),
                "{u}"
            );
        }
    }
}
