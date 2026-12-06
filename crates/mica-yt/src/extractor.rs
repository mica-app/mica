//! `Extractor::player` route chain (technical plan §6, order updated 2026-12-06).

use crate::error::YtError;
use crate::hls;
use crate::innertube::{CaptionTrack, Innertube, PlayerResponse, SearchItem, VideoDetails};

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

/// What the player needs: an HLS master URL (not yet filtered) plus metadata.
#[derive(Debug, Clone)]
pub struct Playable {
    pub route: String,
    pub hls_master_url: String,
    /// The master playlist, already fetched: a route only counts as working once its
    /// master downloads, so a 403 on the playlist falls through to the next route.
    pub master: String,
    pub expires_in_seconds: Option<u64>,
    pub captions: Vec<CaptionTrack>,
    pub details: Option<VideoDetails>,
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
        let master = self.yt.get_text(&url).await?;
        if !master.trim_start().starts_with("#EXTM3U") {
            return Err(YtError::Parse("master is not an HLS playlist".into()));
        }
        Ok(Playable {
            route: r.client.clone(),
            master,
            hls_master_url: url,
            expires_in_seconds: sd.expires_in_seconds,
            captions: pr.captions,
            details: pr.details,
        })
    }

    /// Download a master playlist (for `hls::filter`).
    pub async fn fetch_master(&self, url: &str) -> Result<String, YtError> {
        self.yt.get_text(url).await
    }
}
