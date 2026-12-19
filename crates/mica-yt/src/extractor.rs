//! `Extractor::player` route chain (technical plan §6, order updated 2026-12-06).

use crate::error::YtError;
use crate::hls;
use crate::innertube::{
    CaptionTrack, Format, Innertube, PlayerResponse, SearchItem, StreamingData, VideoDetails,
    media_url_allowed, url_host,
};
use std::fmt;
use std::time::SystemTime;

/// Maximum `sidx` byte range we will fetch for a single adaptive track.
const SIDX_CAP: usize = 512 * 1024;

/// Virtual URIs referenced inside synthesized local HLS master playlists.
pub use crate::hls::{LOCAL_AUDIO_URI, LOCAL_VIDEO_URI};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RouteKind {
    /// Use `streamingData.hlsManifestUrl`.
    Hls,
    /// HLS manifest when present (live), otherwise synthesize HLS from DASH formats.
    DashSynth,
}

#[derive(Debug, Clone)]
pub struct Route {
    pub client: String,
    pub kind: RouteKind,
}

impl Route {
    fn new(client: &str, kind: RouteKind) -> Route {
        Route {
            client: client.into(),
            kind,
        }
    }
}

/// Where the HLS master comes from.
#[derive(Clone)]
pub enum Master {
    /// YouTube's master (not yet filtered), already fetched: a route only counts as
    /// working once its master downloads, so a 403 on it falls through to the next route.
    Remote { url: String, text: String },
    /// HLS master and VOD media playlists synthesized locally from DASH `sidx` byte ranges.
    Local {
        master: String,
        video_playlist: String,
        audio_playlist: String,
    },
}

impl Master {
    /// The master playlist text regardless of whether it is remote or locally synthesized.
    pub fn text(&self) -> &str {
        match self {
            Master::Remote { text, .. } => text,
            Master::Local { master, .. } => master,
        }
    }
}

impl fmt::Debug for Master {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Master::Remote { url, text } => f
                .debug_struct("Remote")
                .field("host", &url_host(url))
                .field("bytes", &text.len())
                .finish(),
            Master::Local {
                master,
                video_playlist,
                audio_playlist,
            } => f
                .debug_struct("Local")
                .field("master_bytes", &master.len())
                .field("video_bytes", &video_playlist.len())
                .field("audio_bytes", &audio_playlist.len())
                .finish(),
        }
    }
}

/// Resolved direct download stream for offline saving.
#[derive(Debug, Clone)]
pub struct DownloadSource {
    pub url: String,
    pub content_length: Option<u64>,
    pub ext: &'static str,
    pub quality: String,
    pub title: String,
}

/// What the player needs: the HLS master plus metadata.
#[derive(Clone)]
pub struct Playable {
    pub route: String,
    pub master: Master,
    /// When the player response was fetched; with `expires_in_seconds` this says when
    /// the stream URLs stop working.
    pub fetched_at: SystemTime,
    pub expires_in_seconds: Option<u64>,
    pub captions: Vec<CaptionTrack>,
    pub details: Option<VideoDetails>,
    pub storyboard: Option<String>,
}

/// No signed URLs or master text in logs.
impl fmt::Debug for Playable {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Playable")
            .field("route", &self.route)
            .field("master", &self.master)
            .field("fetched_at", &self.fetched_at)
            .field("expires_in_seconds", &self.expires_in_seconds)
            .field("captions", &self.captions)
            .field("details", &self.details)
            .finish()
    }
}

#[derive(Debug, Clone)]
pub struct Attempt {
    pub client: String,
    pub result: Result<(), YtError>,
}

pub struct Extractor {
    pub yt: Innertube,
    pub routes: Vec<Route>,
}

impl Extractor {
    /// Working order on 2026-12-06: visionos HLS, then android_vr. web_safari, tv and
    /// tv_samsung are not in the default chain: unauthenticated they answer "The page needs
    /// to be reloaded" or serve no formats (docs/spikes/spike3.md).
    pub fn new() -> Result<Extractor, YtError> {
        Ok(Extractor {
            yt: Innertube::new()?,
            routes: vec![
                Route::new("visionos", RouteKind::Hls),
                Route::new("android_vr", RouteKind::DashSynth),
            ],
        })
    }

    pub async fn search(&self, q: &str) -> Result<Vec<SearchItem>, YtError> {
        self.yt.search(q).await
    }

    pub async fn player(&self, video_id: &str) -> Result<Playable, YtError> {
        self.player_traced(video_id).await.0
    }

    /// Like [`player`](Self::player) but also returns every route attempt.
    pub async fn player_traced(&self, video_id: &str) -> (Result<Playable, YtError>, Vec<Attempt>) {
        let mut attempts = vec![];
        let mut first_err: Option<YtError> = None;
        for r in &self.routes {
            match self.try_route(video_id, r).await {
                Ok(p) => {
                    attempts.push(Attempt {
                        client: r.client.clone(),
                        result: Ok(()),
                    });
                    return (Ok(p), attempts);
                }
                Err(e) => {
                    attempts.push(Attempt {
                        client: r.client.clone(),
                        result: Err(e.clone()),
                    });
                    let stop = !e.try_next_route();
                    first_err.get_or_insert(e.clone());
                    if stop {
                        return (Err(e), attempts);
                    }
                }
            }
        }
        (
            Err(first_err.unwrap_or(YtError::NoPlayableFormat)),
            attempts,
        )
    }

    async fn try_route(&self, video_id: &str, r: &Route) -> Result<Playable, YtError> {
        let fetched_at = SystemTime::now();
        let pr: PlayerResponse = self.yt.player(video_id, &r.client).await?.into_playable()?;
        let sd = pr.streaming.clone().ok_or(YtError::NoPlayableFormat)?;
        let url = match (&sd.hls_manifest_url, r.kind) {
            (Some(u), _) => u.clone(),
            (None, RouteKind::Hls) => return Err(YtError::NoPlayableFormat),
            (None, RouteKind::DashSynth) => {
                let (v, a) = select_dash_formats(&sd)?;
                let v_url = v.url.as_deref().ok_or(YtError::NoPlayableFormat)?;
                let a_url = a.url.as_deref().ok_or(YtError::NoPlayableFormat)?;
                if !media_url_allowed(v_url) || !media_url_allowed(a_url) {
                    return Err(YtError::UntrustedUrl);
                }
                let v_index = v.index_range.as_ref().ok_or(YtError::NoPlayableFormat)?;
                let a_index = a.index_range.as_ref().ok_or(YtError::NoPlayableFormat)?;
                let v_len = v_index.end.saturating_sub(v_index.start).saturating_add(1);
                let a_len = a_index.end.saturating_sub(a_index.start).saturating_add(1);
                if v_len > SIDX_CAP as u64 || a_len > SIDX_CAP as u64 {
                    return Err(YtError::TooLarge);
                }
                let v_sidx_bytes = self
                    .yt
                    .get_media_range(v_url, v_index.start, v_index.end, SIDX_CAP)
                    .await?;
                let a_sidx_bytes = self
                    .yt
                    .get_media_range(a_url, a_index.start, a_index.end, SIDX_CAP)
                    .await?;
                let master = synthesize_dash_master(v, &v_sidx_bytes, a, &a_sidx_bytes)?;
                return Ok(Playable {
                    route: r.client.clone(),
                    master,
                    fetched_at,
                    expires_in_seconds: sd.expires_in_seconds,
                    captions: pr.captions,
                    details: pr.details,
                    storyboard: pr.storyboard,
                });
            }
        };
        if !media_url_allowed(&url) {
            return Err(YtError::UntrustedUrl);
        }
        let master = self.yt.get_text(&url).await?;
        if !master.trim_start().starts_with("#EXTM3U") {
            return Err(YtError::Parse("master is not an HLS playlist".into()));
        }
        Ok(Playable {
            route: r.client.clone(),
            master: Master::Remote { url, text: master },
            fetched_at,
            expires_in_seconds: sd.expires_in_seconds,
            captions: pr.captions,
            details: pr.details,
            storyboard: pr.storyboard,
        })
    }

    /// Download one media segment (at most `cap` bytes).
    pub async fn fetch_segment(&self, url: &str, cap: usize) -> Result<Vec<u8>, YtError> {
        self.yt.get_media(url, cap).await
    }

    /// Download a whole media file into `sink` piece by piece (at most `cap` bytes).
    pub async fn fetch_media_into(
        &self,
        url: &str,
        cap: u64,
        sink: &mut (dyn FnMut(&[u8]) -> std::io::Result<()> + Send),
    ) -> Result<u64, YtError> {
        self.yt.get_media_into(url, cap, sink).await
    }

    /// Download a master playlist (for `hls::filter`).
    pub async fn fetch_master(&self, url: &str) -> Result<String, YtError> {
        self.yt.get_text(url).await
    }

    /// Fetch a byte range (`bytes=start-end`) from an allowlisted media host.
    pub async fn fetch_range(
        &self,
        url: &str,
        start: u64,
        end: u64,
        cap: usize,
    ) -> Result<Vec<u8>, YtError> {
        self.yt.get_media_range(url, start, end, cap).await
    }

    /// Resolve a direct MP4 or M4A download source for `video_id` across the route chain.
    pub async fn download_source(
        &self,
        video_id: &str,
        audio_only: bool,
    ) -> Result<DownloadSource, YtError> {
        let mut first_err: Option<YtError> = None;
        for r in &self.routes {
            match self
                .try_download_route(video_id, &r.client, audio_only)
                .await
            {
                Ok(src) => return Ok(src),
                Err(e) => {
                    let stop = !e.try_next_route();
                    first_err.get_or_insert(e.clone());
                    if stop {
                        return Err(e);
                    }
                }
            }
        }
        Err(first_err.unwrap_or(YtError::NoPlayableFormat))
    }

    async fn try_download_route(
        &self,
        video_id: &str,
        client: &str,
        audio_only: bool,
    ) -> Result<DownloadSource, YtError> {
        let pr: PlayerResponse = self.yt.player(video_id, client).await?.into_playable()?;
        let sd = pr.streaming.as_ref().ok_or(YtError::NoPlayableFormat)?;
        let title = pr
            .details
            .as_ref()
            .map(|d| d.title.clone())
            .unwrap_or_default();
        let pick_audio = || {
            sd.adaptive_formats
                .iter()
                .filter(|f| {
                    f.is_audio()
                        && f.codecs().starts_with("mp4a")
                        && f.url.as_deref().is_some_and(media_url_allowed)
                })
                .max_by_key(|f| f.bitrate)
                .and_then(|f| {
                    Some(DownloadSource {
                        url: f.url.clone()?,
                        content_length: f.content_length,
                        ext: "m4a",
                        quality: "audio".into(),
                        title: title.clone(),
                    })
                })
        };
        if audio_only {
            return pick_audio().ok_or(YtError::NoPlayableFormat);
        }
        let pick_video = sd
            .formats
            .iter()
            .filter(|f| {
                f.mime_type.starts_with("video/mp4")
                    && f.url.as_deref().is_some_and(media_url_allowed)
            })
            .max_by_key(|f| (f.height.unwrap_or(0), f.bitrate))
            .and_then(|f| {
                Some(DownloadSource {
                    url: f.url.clone()?,
                    content_length: f.content_length,
                    ext: "mp4",
                    quality: format!("{}p", f.height.unwrap_or(360)),
                    title: title.clone(),
                })
            });
        pick_video
            .or_else(pick_audio)
            .ok_or(YtError::NoPlayableFormat)
    }
}

fn has_valid_dash_ranges(f: &Format) -> bool {
    f.init_range.as_ref().is_some_and(|r| r.end >= r.start)
        && f.index_range.as_ref().is_some_and(|r| r.end >= r.start)
}

fn select_dash_formats(sd: &StreamingData) -> Result<(&Format, &Format), YtError> {
    let v = sd
        .adaptive_formats
        .iter()
        .filter(|f| {
            f.is_video()
                && f.codecs().starts_with("avc1")
                && f.url.is_some()
                && has_valid_dash_ranges(f)
        })
        .max_by_key(|f| (f.height.unwrap_or(0), f.bitrate));
    let a = sd
        .adaptive_formats
        .iter()
        .filter(|f| {
            f.is_audio()
                && f.codecs().starts_with("mp4a")
                && f.url.is_some()
                && has_valid_dash_ranges(f)
        })
        .max_by_key(|f| f.bitrate);
    match (v, a) {
        (Some(v), Some(a)) => Ok((v, a)),
        _ => Err(YtError::NoPlayableFormat),
    }
}

fn synthesize_dash_master(
    video: &Format,
    video_sidx_bytes: &[u8],
    audio: &Format,
    audio_sidx_bytes: &[u8],
) -> Result<Master, YtError> {
    let video_sidx = crate::sidx::parse_sidx(video_sidx_bytes)?;
    let audio_sidx = crate::sidx::parse_sidx(audio_sidx_bytes)?;
    let hls = hls::synthesize_from_sidx(
        video,
        &video_sidx,
        audio,
        &audio_sidx,
        LOCAL_VIDEO_URI,
        LOCAL_AUDIO_URI,
    )?;
    Ok(Master::Local {
        master: hls.master,
        video_playlist: hls.video_playlist,
        audio_playlist: hls.audio_playlist,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::innertube::{ClientDef, Range};
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::path::PathBuf;

    fn fixture(name: &str) -> String {
        let p = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../fixtures/yt")
            .join(name);
        std::fs::read_to_string(&p).unwrap_or_else(|e| panic!("{}: {e}", p.display()))
    }

    fn build_sidx(version: u8, timescale: u32, first_offset: u64, refs: &[(u32, u32)]) -> Vec<u8> {
        let mut payload = vec![version, 0, 0, 0];
        payload.extend_from_slice(&1u32.to_be_bytes());
        payload.extend_from_slice(&timescale.to_be_bytes());
        if version == 0 {
            payload.extend_from_slice(&0u32.to_be_bytes());
            payload.extend_from_slice(&(first_offset as u32).to_be_bytes());
        } else {
            payload.extend_from_slice(&0u64.to_be_bytes());
            payload.extend_from_slice(&first_offset.to_be_bytes());
        }
        payload.extend_from_slice(&0u16.to_be_bytes());
        payload.extend_from_slice(&(refs.len() as u16).to_be_bytes());
        for &(size, dur) in refs {
            payload.extend_from_slice(&(size & 0x7FFF_FFFF).to_be_bytes());
            payload.extend_from_slice(&dur.to_be_bytes());
            payload.extend_from_slice(&0u32.to_be_bytes());
        }
        let mut out = Vec::with_capacity(8 + payload.len());
        out.extend_from_slice(&((8 + payload.len()) as u32).to_be_bytes());
        out.extend_from_slice(b"sidx");
        out.extend_from_slice(&payload);
        out
    }

    fn serve_once(
        n: usize,
        handler: impl Fn(&str) -> (u16, Vec<u8>) + Send + 'static,
    ) -> (String, std::thread::JoinHandle<Vec<String>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let handle = std::thread::spawn(move || {
            let mut reqs = Vec::new();
            for _ in 0..n {
                let Ok((mut stream, _)) = listener.accept() else {
                    break;
                };
                let mut buf = vec![0u8; 65536];
                let mut got = 0;
                loop {
                    let k = stream.read(&mut buf[got..]).unwrap_or(0);
                    got += k;
                    if k == 0 || got >= buf.len() {
                        break;
                    }
                    let text = String::from_utf8_lossy(&buf[..got]).to_lowercase();
                    if let Some(i) = text.find("\r\n\r\n") {
                        let len: usize = text
                            .lines()
                            .find_map(|l| l.strip_prefix("content-length: "))
                            .and_then(|v| v.trim().parse().ok())
                            .unwrap_or(0);
                        if got >= i + 4 + len {
                            break;
                        }
                    }
                }
                let req = String::from_utf8_lossy(&buf[..got]).to_lowercase();
                let (status, body) = handler(&req);
                reqs.push(req);
                let head = format!(
                    "HTTP/1.1 {status} OK\r\ncontent-type: application/octet-stream\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all(head.as_bytes());
                let _ = stream.write_all(&body);
            }
            reqs
        });
        (base, handle)
    }

    fn sample_dash_formats() -> (Format, Format) {
        let video = Format {
            itag: 137,
            mime_type: "video/mp4; codecs=\"avc1.640028\"".into(),
            bitrate: 2_500_000,
            width: Some(1920),
            height: Some(1080),
            fps: Some(30),
            url: Some("https://rr1---sn-test.googlevideo.com/videoplayback?v=1&sig=SECRET".into()),
            init_range: Some(Range { start: 0, end: 739 }),
            index_range: Some(Range {
                start: 740,
                end: 1000,
            }),
            ..Default::default()
        };
        let audio = Format {
            itag: 140,
            mime_type: "audio/mp4; codecs=\"mp4a.40.2\"".into(),
            bitrate: 128_000,
            url: Some("https://rr1---sn-test.googlevideo.com/videoplayback?a=1&sig=SECRET".into()),
            init_range: Some(Range { start: 0, end: 639 }),
            index_range: Some(Range {
                start: 640,
                end: 800,
            }),
            ..Default::default()
        };
        (video, audio)
    }

    #[test]
    fn dash_select_picks_best_avc1_and_mp4a_from_android_vr_fixture() {
        let pr = PlayerResponse::parse(
            "android_vr",
            fixture("player_android_vr_ok.json").as_bytes(),
        )
        .unwrap()
        .into_playable()
        .unwrap();
        let sd = pr.streaming.unwrap();
        assert!(sd.hls_manifest_url.is_none());
        let (v, a) = select_dash_formats(&sd).unwrap();
        assert_eq!(v.itag, 299);
        assert_eq!(v.height, Some(1080));
        assert!(v.codecs().starts_with("avc1"));
        assert!(v.init_range.is_some() && v.index_range.is_some());
        assert_eq!(a.itag, 258);
        assert!(a.codecs().starts_with("mp4a"));
        assert!(a.init_range.is_some() && a.index_range.is_some());
    }

    #[test]
    fn dash_select_requires_valid_ranges_and_matching_codecs() {
        let (mut v, mut a) = sample_dash_formats();
        v.index_range = None;
        let sd = StreamingData {
            adaptive_formats: vec![v.clone(), a.clone()],
            ..Default::default()
        };
        assert_eq!(
            select_dash_formats(&sd).unwrap_err(),
            YtError::NoPlayableFormat
        );

        v.index_range = Some(Range {
            start: 1000,
            end: 500,
        });
        let sd = StreamingData {
            adaptive_formats: vec![v.clone(), a.clone()],
            ..Default::default()
        };
        assert_eq!(
            select_dash_formats(&sd).unwrap_err(),
            YtError::NoPlayableFormat
        );

        v.index_range = Some(Range {
            start: 740,
            end: 1000,
        });
        let mut vp9 = v.clone();
        vp9.mime_type = "video/webm; codecs=\"vp09.00.41.08\"".into();
        vp9.height = Some(2160);
        let mut opus = a.clone();
        opus.mime_type = "audio/webm; codecs=\"opus\"".into();
        opus.bitrate = 256_000;
        let sd = StreamingData {
            adaptive_formats: vec![vp9, v, opus, a.clone()],
            ..Default::default()
        };
        let (picked_v, picked_a) = select_dash_formats(&sd).unwrap();
        assert_eq!(picked_v.itag, 137);
        assert_eq!(picked_a.itag, 140);

        a.init_range = None;
        let sd = StreamingData {
            adaptive_formats: vec![picked_v.clone(), a],
            ..Default::default()
        };
        assert_eq!(
            select_dash_formats(&sd).unwrap_err(),
            YtError::NoPlayableFormat
        );
    }

    #[test]
    fn synthesize_dash_master_builds_local_playlists_and_redacts_debug() {
        let (v, a) = sample_dash_formats();
        let v_sidx = build_sidx(0, 1000, 0, &[(5000, 4000), (6000, 3500)]);
        let a_sidx = build_sidx(1, 48000, 12, &[(2000, 240_000)]);

        let master = synthesize_dash_master(&v, &v_sidx, &a, &a_sidx).unwrap();
        let debug = format!("{master:?}");
        assert!(
            !debug.contains("SECRET") && !debug.contains("googlevideo"),
            "{debug}"
        );
        assert!(debug.contains("Local"), "{debug}");

        assert!(master.text().contains(LOCAL_VIDEO_URI));
        assert!(master.text().contains(LOCAL_AUDIO_URI));

        let Master::Local {
            master: m,
            video_playlist,
            audio_playlist,
        } = master
        else {
            panic!("expected Master::Local");
        };
        assert!(m.starts_with("#EXTM3U\n"));
        assert!(m.contains("RESOLUTION=1920x1080"));
        assert!(m.contains("CODECS=\"avc1.640028,mp4a.40.2\""));
        assert!(video_playlist.contains("BYTERANGE=\"740@0\""));
        assert!(video_playlist.contains("#EXT-X-BYTERANGE:5000@1001"));
        assert!(video_playlist.contains("#EXT-X-BYTERANGE:6000@6001"));
        assert!(video_playlist.ends_with("#EXT-X-ENDLIST\n"));
        assert!(audio_playlist.contains("BYTERANGE=\"640@0\""));
        assert!(audio_playlist.contains("#EXT-X-BYTERANGE:2000@813"));
        assert!(audio_playlist.ends_with("#EXT-X-ENDLIST\n"));
    }

    #[test]
    fn synthesize_dash_master_rejects_bad_sidx_or_untrusted_url() {
        let (mut v, a) = sample_dash_formats();
        let v_sidx = build_sidx(0, 1000, 0, &[(5000, 4000)]);
        let a_sidx = build_sidx(0, 1000, 0, &[(2000, 4000)]);

        assert!(matches!(
            synthesize_dash_master(&v, b"bad-box", &a, &a_sidx),
            Err(YtError::Parse(_))
        ));

        v.url = Some("https://evil.example/video".into());
        assert_eq!(
            synthesize_dash_master(&v, &v_sidx, &a, &a_sidx).unwrap_err(),
            YtError::UntrustedUrl
        );
    }

    #[tokio::test]
    async fn dash_synth_route_rejects_untrusted_urls_and_oversized_sidx_without_network() {
        let mut pr_json: serde_json::Value =
            serde_json::from_str(&fixture("player_android_vr_ok.json")).unwrap();
        for f in pr_json["streamingData"]["adaptiveFormats"]
            .as_array_mut()
            .unwrap()
        {
            f["url"] = serde_json::json!("https://evil.example/videoplayback");
        }
        let body = pr_json.to_string();
        let (base, server) = serve_once(1, move |_| (200, body.as_bytes().to_vec()));
        let ex = Extractor {
            yt: Innertube::with(ClientDef::defaults(), base).unwrap(),
            routes: vec![Route::new("android_vr", RouteKind::DashSynth)],
        };
        let err = ex.player("aqz-KE-bpKQ").await.unwrap_err();
        assert_eq!(err, YtError::UntrustedUrl);
        assert_eq!(server.join().unwrap().len(), 1);

        let mut pr_json: serde_json::Value =
            serde_json::from_str(&fixture("player_android_vr_ok.json")).unwrap();
        for f in pr_json["streamingData"]["adaptiveFormats"]
            .as_array_mut()
            .unwrap()
        {
            f["url"] = serde_json::json!("https://rr1---sn-test.googlevideo.com/videoplayback");
            f["indexRange"] = serde_json::json!({ "start": "0", "end": "2000000" });
        }
        let body = pr_json.to_string();
        let (base, server) = serve_once(1, move |_| (200, body.as_bytes().to_vec()));
        let ex = Extractor {
            yt: Innertube::with(ClientDef::defaults(), base).unwrap(),
            routes: vec![Route::new("android_vr", RouteKind::DashSynth)],
        };
        let err = ex.player("aqz-KE-bpKQ").await.unwrap_err();
        assert_eq!(err, YtError::TooLarge);
        assert_eq!(server.join().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn dash_synth_fetches_sidx_ranges_and_synthesizes_local_master() {
        let v_sidx = build_sidx(0, 1000, 0, &[(5000, 4000)]);
        let a_sidx = build_sidx(0, 1000, 0, &[(2000, 5000)]);
        let v_sidx_reply = v_sidx.clone();
        let a_sidx_reply = a_sidx.clone();
        let (base, server) = serve_once(2, move |req| {
            if req.contains("/video") {
                (206, v_sidx_reply.clone())
            } else {
                (206, a_sidx_reply.clone())
            }
        });
        let ex = Extractor {
            yt: Innertube::with(ClientDef::defaults(), base.clone()).unwrap(),
            routes: vec![Route::new("android_vr", RouteKind::DashSynth)],
        };
        let (v, a) = sample_dash_formats();
        let v_idx = v.index_range.as_ref().unwrap();
        let a_idx = a.index_range.as_ref().unwrap();
        let v_url = format!("{base}/video");
        let a_url = format!("{base}/audio");
        let got_v = ex
            .fetch_range(&v_url, v_idx.start, v_idx.end, SIDX_CAP)
            .await
            .unwrap();
        let got_a = ex
            .fetch_range(&a_url, a_idx.start, a_idx.end, SIDX_CAP)
            .await
            .unwrap();
        let reqs = server.join().unwrap();
        assert!(reqs.iter().any(|r| r.contains("range: bytes=740-1000")));
        assert!(reqs.iter().any(|r| r.contains("range: bytes=640-800")));

        let master = synthesize_dash_master(&v, &got_v, &a, &got_a).unwrap();
        assert!(matches!(master, Master::Local { .. }));
        assert!(master.text().contains("#EXTM3U"));
    }

    #[tokio::test]
    async fn hls_route_missing_manifest_falls_through_to_dash_synth() {
        let no_hls = fixture("player_android_vr_ok.json");
        let mut empty_dash: serde_json::Value = serde_json::from_str(&no_hls).unwrap();
        empty_dash["streamingData"]["adaptiveFormats"] = serde_json::json!([]);
        let empty_dash_body = empty_dash.to_string();

        let (base, server) = serve_once(2, move |req| {
            if req.contains("visionos") {
                (200, no_hls.as_bytes().to_vec())
            } else {
                (200, empty_dash_body.as_bytes().to_vec())
            }
        });
        let ex = Extractor {
            yt: Innertube::with(ClientDef::defaults(), base).unwrap(),
            routes: vec![
                Route::new("visionos", RouteKind::Hls),
                Route::new("android_vr", RouteKind::DashSynth),
            ],
        };
        let (res, attempts) = ex.player_traced("aqz-KE-bpKQ").await;
        assert_eq!(res.unwrap_err(), YtError::NoPlayableFormat);
        assert_eq!(attempts.len(), 2);
        assert_eq!(attempts[0].client, "visionos");
        assert_eq!(attempts[0].result, Err(YtError::NoPlayableFormat));
        assert_eq!(attempts[1].client, "android_vr");
        assert_eq!(attempts[1].result, Err(YtError::NoPlayableFormat));
        assert_eq!(server.join().unwrap().len(), 2);
    }

    #[tokio::test]
    async fn fetch_media_into_streams_the_body_and_honours_the_cap() {
        let (base, server) = serve_once(2, |_| (200, vec![7u8; 5000]));
        let ex = Extractor {
            yt: Innertube::with(ClientDef::defaults(), base.clone()).unwrap(),
            routes: vec![],
        };
        let mut got = Vec::new();
        let n = ex
            .fetch_media_into(&format!("{base}/v"), 8000, &mut |b| {
                got.extend_from_slice(b);
                Ok(())
            })
            .await
            .unwrap();
        assert_eq!((n, got.len()), (5000, 5000));
        let mut sunk = 0;
        let err = ex
            .fetch_media_into(&format!("{base}/v"), 4000, &mut |b| {
                sunk += b.len();
                Ok(())
            })
            .await
            .unwrap_err();
        assert_eq!(err, YtError::TooLarge);
        assert_eq!(
            sunk, 0,
            "a body over the cap is refused before any byte is written"
        );
        server.join().unwrap();
    }
}
