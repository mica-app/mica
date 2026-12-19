//! `Extractor::player` route chain (technical plan §6, order updated 2026-12-06).

use crate::error::YtError;
use crate::hls;
use crate::innertube::{
    CaptionTrack, Innertube, PlayerResponse, SearchItem, VideoDetails, media_url_allowed, url_host,
};
use std::fmt;
use std::time::SystemTime;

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
    // Phase 2: `Local { text }` for a master synthesized from DASH formats and served
    // by the resource loader.
}

impl fmt::Debug for Master {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Master::Remote { url, text } => f
                .debug_struct("Remote")
                .field("host", &url_host(url))
                .field("bytes", &text.len())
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
                let v = sd
                    .adaptive_formats
                    .iter()
                    .filter(|f| f.is_video() && f.codecs().starts_with("avc1") && f.url.is_some())
                    .max_by_key(|f| f.height.unwrap_or(0));
                let a = sd
                    .adaptive_formats
                    .iter()
                    .filter(|f| f.is_audio() && f.codecs().starts_with("mp4a") && f.url.is_some())
                    .max_by_key(|f| f.bitrate);
                let (Some(v), Some(a)) = (v, a) else {
                    return Err(YtError::NoPlayableFormat);
                };
                // The synthesized master would be served locally; no URL exists yet.
                hls::synthesize(v, a)?;
                return Err(YtError::Unimplemented("hls::synthesize"));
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
