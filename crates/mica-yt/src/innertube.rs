//! Mica's own Innertube client: client table, `player` and `search`.
//!
//! Client definitions (names, versions, user agents, ids) follow yt-dlp 2026.11.23,
//! `yt_dlp/extractor/youtube/_base.py` (INNERTUBE_CLIENTS: web_safari l.111, android_vr l.231,
//! visionos l.313, tv l.361, tv_samsung l.384). Request shape follows `_call_api` (l.865),
//! `generate_api_headers` (l.997) and `_extract_player_response` (_video.py l.2925).
//! yt-dlp is Unlicense; no code is copied, only the public client constants.

use crate::error::YtError;
use percent_encoding::percent_decode_str;
use serde::{Deserialize, Deserializer};
use serde_json::{Value, json};
use std::sync::Mutex;
use std::time::Duration;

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
        let m = c.as_object_mut().unwrap();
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
        json!({ "client": c })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Playability {
    pub status: String,
    pub reason: Option<String>,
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

#[derive(Debug, Clone, Default, Deserialize)]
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

/// YouTube sends many integers as JSON strings.
fn opt_num<'de, D: Deserializer<'de>>(d: D) -> Result<Option<u64>, D::Error> {
    Ok(match Option::<Value>::deserialize(d)? {
        Some(Value::String(s)) => s.parse().ok(),
        Some(Value::Number(n)) => n.as_u64(),
        _ => None,
    })
}

#[derive(Debug, Clone, Default)]
pub struct StreamingData {
    pub hls_manifest_url: Option<String>,
    pub expires_in_seconds: Option<u64>,
    /// Muxed formats (itag 18 etc.).
    pub formats: Vec<Format>,
    pub adaptive_formats: Vec<Format>,
    /// Only a SABR URL is present: AVPlayer cannot use it.
    pub sabr_only: bool,
}

#[derive(Debug, Clone)]
pub struct CaptionTrack {
    pub base_url: String,
    pub language_code: String,
    pub name: String,
    pub auto: bool,
}

#[derive(Debug, Clone)]
pub struct PlayerResponse {
    pub client: String,
    pub playability: Playability,
    pub details: Option<VideoDetails>,
    pub streaming: Option<StreamingData>,
    pub captions: Vec<CaptionTrack>,
}

impl PlayerResponse {
    /// Parse a raw `/youtubei/v1/player` response body.
    pub fn parse(client: &str, v: &Value) -> Result<PlayerResponse, YtError> {
        let ps = v
            .get("playabilityStatus")
            .ok_or_else(|| YtError::Parse("no playabilityStatus".into()))?;
        let status = ps["status"].as_str().unwrap_or("").to_string();
        if status.is_empty() {
            return Err(YtError::Parse("empty playability status".into()));
        }
        let runs = |p: &Value| -> Option<String> {
            let r = p.get("runs")?.as_array()?;
            Some(r.iter().filter_map(|x| x["text"].as_str()).collect())
        };
        let pemr = &ps["errorScreen"]["playerErrorMessageRenderer"];
        let playability = Playability {
            status,
            reason: ps["reason"].as_str().map(Into::into),
            subreason: runs(&pemr["subreason"])
                .or_else(|| pemr["subreason"]["simpleText"].as_str().map(Into::into)),
        };

        let details = v.get("videoDetails").map(|d| VideoDetails {
            title: d["title"].as_str().unwrap_or("").into(),
            author: d["author"].as_str().unwrap_or("").into(),
            length_seconds: d["lengthSeconds"]
                .as_str()
                .and_then(|s| s.parse().ok())
                .unwrap_or(0),
            is_live: d["isLive"].as_bool().unwrap_or(false),
            is_upcoming: d["isUpcoming"].as_bool().unwrap_or(false),
        });

        let streaming = match v.get("streamingData") {
            None | Some(Value::Null) => None,
            Some(sd) => {
                let list = |k: &str| -> Result<Vec<Format>, YtError> {
                    match sd.get(k) {
                        None => Ok(vec![]),
                        Some(a) => serde_json::from_value(a.clone())
                            .map_err(|e| YtError::Parse(format!("{k}: {e}"))),
                    }
                };
                let formats = list("formats")?;
                let adaptive_formats = list("adaptiveFormats")?;
                let hls = sd["hlsManifestUrl"].as_str().map(String::from);
                Some(StreamingData {
                    sabr_only: sd.get("serverAbrStreamingUrl").is_some()
                        && hls.is_none()
                        && formats.is_empty()
                        && adaptive_formats.is_empty(),
                    hls_manifest_url: hls,
                    expires_in_seconds: sd["expiresInSeconds"]
                        .as_str()
                        .and_then(|s| s.parse().ok()),
                    formats,
                    adaptive_formats,
                })
            }
        };

        let captions = v["captions"]["playerCaptionsTracklistRenderer"]["captionTracks"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|t| {
                        Some(CaptionTrack {
                            base_url: t["baseUrl"].as_str()?.into(),
                            language_code: t["languageCode"].as_str()?.into(),
                            name: runs(&t["name"])
                                .or_else(|| t["name"]["simpleText"].as_str().map(Into::into))
                                .unwrap_or_default(),
                            auto: t["kind"].as_str() == Some("asr"),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();

        Ok(PlayerResponse {
            client: client.into(),
            playability,
            details,
            streaming,
            captions,
        })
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
    /// "3:54"; `None` for live streams.
    pub length: Option<String>,
    /// "1.2M views" or "7,679 watching".
    pub views: Option<String>,
    pub thumbnail: Option<String>,
    pub live: bool,
}

/// Pull `videoRenderer` items out of a `/search` response.
pub fn parse_search(v: &Value) -> Vec<SearchItem> {
    fn walk(o: &Value, out: &mut Vec<SearchItem>) {
        match o {
            Value::Object(m) => {
                if let Some(r) = m.get("videoRenderer").filter(|r| r["videoId"].is_string()) {
                    let text = |p: &Value| -> Option<String> {
                        if let Some(s) = p["simpleText"].as_str() {
                            return Some(s.into());
                        }
                        let runs = p["runs"].as_array()?;
                        Some(runs.iter().filter_map(|x| x["text"].as_str()).collect())
                    };
                    let length = text(&r["lengthText"]);
                    out.push(SearchItem {
                        video_id: r["videoId"].as_str().unwrap().into(),
                        title: text(&r["title"]).unwrap_or_default(),
                        channel: text(&r["longBylineText"])
                            .or_else(|| text(&r["ownerText"]))
                            .unwrap_or_default(),
                        live: length.is_none(),
                        length,
                        views: text(&r["viewCountText"]),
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

pub struct Innertube {
    http: reqwest::Client,
    base: String,
    clients: Vec<ClientDef>,
    visitor: Mutex<Option<String>>,
}

impl Innertube {
    pub fn new() -> Result<Innertube, YtError> {
        Self::with(ClientDef::defaults(), "https://www.youtube.com".into())
    }

    /// Custom client table and base URL (tests point `base` at a local server).
    pub fn with(clients: Vec<ClientDef>, base: String) -> Result<Innertube, YtError> {
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(15))
            .build()
            .map_err(YtError::from_reqwest)?;
        Ok(Innertube {
            http,
            base,
            clients,
            visitor: Mutex::new(None),
        })
    }

    /// Plain GET of a manifest or playlist.
    pub async fn get_text(&self, url: &str) -> Result<String, YtError> {
        let resp = self
            .http
            .get(url)
            .send()
            .await
            .map_err(YtError::from_reqwest)?;
        match resp.status().as_u16() {
            200..=299 => resp.text().await.map_err(YtError::from_reqwest),
            429 => Err(YtError::RateLimited),
            403 => Err(YtError::StreamForbidden),
            s => Err(YtError::Http(s)),
        }
    }

    pub fn client(&self, key: &str) -> Option<&ClientDef> {
        self.clients.iter().find(|c| c.key == key)
    }

    pub fn visitor_data(&self) -> Option<String> {
        self.visitor.lock().unwrap().clone()
    }

    /// POST an endpoint with the given client. Visitor data is learned from the first
    /// response's `responseContext.visitorData` and sent from then on: without it every
    /// player request is answered "Sign in to confirm you're not a bot" (verified 2026-12-06).
    async fn call(&self, ep: &str, key: &str, mut body: Value) -> Result<Value, YtError> {
        let c = self
            .client(key)
            .ok_or_else(|| YtError::Parse(format!("unknown client {key}")))?;
        let visitor = self.visitor_data();
        body["context"] = c.context(visitor.as_deref());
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
        if let Some(v) = &visitor {
            req = req.header("X-Goog-Visitor-Id", v);
        }
        let resp = req.send().await.map_err(YtError::from_reqwest)?;
        match resp.status().as_u16() {
            200..=299 => {}
            429 => return Err(YtError::RateLimited),
            403 => return Err(YtError::StreamForbidden),
            s => return Err(YtError::Http(s)),
        }
        let v: Value = resp.json().await.map_err(YtError::from_reqwest)?;
        // Learn the visitor id once; never cache an empty value (it would be sent forever).
        let learned = v["responseContext"]["visitorData"]
            .as_str()
            .filter(|_| visitor.is_none())
            .map(|vd| percent_decode_str(vd).decode_utf8_lossy().trim().to_owned())
            .filter(|vd| !vd.is_empty());
        if let Some(vd) = learned {
            self.visitor.lock().unwrap().get_or_insert(vd);
        }
        Ok(v)
    }

    /// Raw player response for one client. Never turns playability into `Err`; use
    /// [`PlayerResponse::into_playable`] for that. Retries once when the first call only
    /// served to learn the visitor id.
    pub async fn player(&self, video_id: &str, client: &str) -> Result<PlayerResponse, YtError> {
        let body = json!({
            "videoId": video_id,
            "playbackContext": {"contentPlaybackContext": {"html5Preference": "HTML5_PREF_WANTS"}},
            "contentCheckOk": true,
            "racyCheckOk": true,
        });
        let had_visitor = self.visitor_data().is_some();
        let raw = self.call("player", client, body.clone()).await?;
        let pr = PlayerResponse::parse(client, &raw)?;
        if !matches!(
            YtError::from_playability(&pr.playability),
            Some(YtError::BotCheck(_))
        ) {
            return Ok(pr);
        }
        if had_visitor {
            // A cached visitor id can go stale: drop it and learn a fresh one.
            *self.visitor.lock().unwrap() = None;
            let raw = self.call("player", client, body.clone()).await?;
            let pr = PlayerResponse::parse(client, &raw)?;
            if !matches!(
                YtError::from_playability(&pr.playability),
                Some(YtError::BotCheck(_))
            ) {
                return Ok(pr);
            }
        }
        if self.visitor_data().is_some() {
            let raw = self.call("player", client, body).await?;
            return PlayerResponse::parse(client, &raw);
        }
        Ok(pr)
    }

    /// Search through the plain WEB client (no PO token needed, verified 2026-12-06; the
    /// visionos and android_vr search responses carry no `videoRenderer` items).
    pub async fn search(&self, query: &str) -> Result<Vec<SearchItem>, YtError> {
        // First call may only establish visitor data; search works without it.
        let v = self
            .call("search", "web", json!({ "query": query }))
            .await?;
        let items = parse_search(&v);
        if items.is_empty() && v.get("contents").is_none() {
            return Err(YtError::Parse("search: no contents".into()));
        }
        Ok(items)
    }
}
