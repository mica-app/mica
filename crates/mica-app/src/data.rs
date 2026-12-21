//! YouTube data for the screens, fetched on the tokio runtime through `mica-yt`.
//! shortcut: no SQLite cache yet (plan §5 `http_cache`, review W-6); swap in the store's
//! cached browse when mica-store lands.

use mica_core::lock::What;
use mica_yt::feed::{
    ChannelPage, CommentPage, Feed, VideoItem, WatchPage, parse_channel, parse_comments,
    parse_watch,
};
use mica_yt::{Endpoint, YtError};
use serde_json::json;

/// Home without subscriptions: YouTube's topic channels (plan §6, review W-6).
pub const TOPICS: [(&str, &str); 5] = [
    ("Music", "UC-9-kyTW8ZkZNDHQJ6FgpwQ"),
    ("Gaming", "UCOpNcN46UbXVtpKMrmU4Abg"),
    ("News", "UCYfdidRxbB8Qhf0Nx7ioOYw"),
    ("Sports", "UCEgdi0XIXXZ-qJOFPf4JSKw"),
    ("Live", "UC4R8DWoMoI7CAwX8_LjQHig"),
];

/// The channel page's Videos tab.
const VIDEOS_TAB: &str = "EgZ2aWRlb3PyBgQKAjoA";

/// The error's kind only: messages can carry response text or URLs (security review).
pub fn err_kind(e: &YtError) -> &'static str {
    match e {
        YtError::Offline => "offline",
        YtError::Timeout => "timeout",
        YtError::Network(_) => "network",
        YtError::RateLimited => "rate limited",
        YtError::Http(_) => "http status",
        YtError::BotCheck(_) => "bot check",
        YtError::StreamForbidden => "stream forbidden",
        YtError::TooLarge => "response too large",
        YtError::UntrustedUrl => "untrusted url",
        YtError::Parse(_) => "parse",
        YtError::InvalidInput(_) => "invalid input",
        _ => "unavailable",
    }
}

/// Locked things make no request: the refusal comes before the client is touched.
fn allowed(what: What) -> Result<(), YtError> {
    if crate::lockin::covers(what) {
        return Err(crate::lockin::refusal());
    }
    Ok(())
}

fn client() -> Result<&'static mica_yt::Extractor, YtError> {
    allowed(What::App)?;
    crate::yt().ok_or(YtError::InvalidInput("network client did not start"))
}

/// Drop the in-memory YouTube visitor id when entering or leaving Incognito mode.
pub fn clear_visitor() {
    if let Some(ext) = crate::yt() {
        ext.yt.clear_visitor();
    }
}

pub async fn topic(channel_id: &str) -> Result<Feed, YtError> {
    client()?
        .yt
        .web_feed(Endpoint::Browse, json!({ "browseId": channel_id }))
        .await
}

pub async fn search(q: &str) -> Result<Feed, YtError> {
    search_with(q, None).await
}

/// `params` is one of YouTube's search filter codes ([`crate::ui::SEARCH_FILTERS`]).
pub async fn search_with(q: &str, params: Option<&str>) -> Result<Feed, YtError> {
    if q.ends_with("#shorts") {
        allowed(What::Shorts)?;
    }
    let body = match params {
        Some(p) => json!({
            "query": q,
            "params": p,
            "contentCheckOk": true,
            "racyCheckOk": true,
        }),
        None => json!({
            "query": q,
            "contentCheckOk": true,
            "racyCheckOk": true,
        }),
    };
    client()?.yt.web_feed(Endpoint::Search, body).await
}

/// The next page of a search or topic list from its continuation token.
pub async fn more(search: bool, token: &str) -> Result<Feed, YtError> {
    let endpoint = if search {
        Endpoint::Search
    } else {
        Endpoint::Browse
    };
    client()?
        .yt
        .web_feed(endpoint, json!({ "continuation": token }))
        .await
}

pub async fn channel(id: &str) -> Result<ChannelPage, YtError> {
    let yt = &client()?.yt;
    let v = yt
        .web_json(
            Endpoint::Browse,
            json!({ "browseId": id, "params": VIDEOS_TAB }),
        )
        .await?;
    let page = parse_channel(id, &v);
    if page.feed.videos.is_empty() {
        let v = yt
            .web_json(Endpoint::Browse, json!({ "browseId": id }))
            .await?;
        return Ok(parse_channel(id, &v));
    }
    Ok(page)
}

pub async fn watch(id: &str) -> Result<WatchPage, YtError> {
    let v = client()?
        .yt
        .web_json(Endpoint::Next, json!({ "videoId": id }))
        .await?;
    Ok(parse_watch(id, &v))
}

fn split_master(master: mica_yt::Master) -> (String, Option<(String, String)>) {
    match master {
        mica_yt::Master::Remote { text, .. } => (text, None),
        mica_yt::Master::Local {
            master,
            video_playlist,
            audio_playlist,
        } => (master, Some((video_playlist, audio_playlist))),
    }
}

/// The unfiltered HLS master for `id` (route chain: plan §6).
pub async fn playable_master(id: &str) -> Result<String, YtError> {
    let p = client()?.player(id).await?;
    Ok(split_master(p.master).0)
}

/// What `playable_full` answers with.
pub struct Full {
    pub master: String,
    pub local_playlists: Option<(String, String)>,
    pub storyboard: Option<String>,
    pub live: bool,
    pub captions: Vec<mica_yt::innertube::CaptionTrack>,
}

/// No stream text in logs.
impl std::fmt::Debug for Full {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Full")
            .field("live", &self.live)
            .field("captions", &self.captions.len())
            .field(
                "local_playlists",
                &self
                    .local_playlists
                    .as_ref()
                    .map(|(video, audio)| (video.len(), audio.len())),
            )
            .finish()
    }
}

/// The master, the storyboard spec, whether it is a live stream, and YouTube's caption tracks.
pub async fn playable_full(id: &str) -> Result<Full, YtError> {
    let p = client()?.player(id).await?;
    let live = p.details.as_ref().is_some_and(|d| d.is_live);
    let (master, local_playlists) = split_master(p.master);
    Ok(Full {
        master,
        local_playlists,
        storyboard: p.storyboard,
        live,
        captions: p.captions,
    })
}

/// The timed lines of one YouTube caption track (fetched only when the person picks it).
pub async fn caption_cues(
    track: &mica_yt::innertube::CaptionTrack,
) -> Result<Vec<mica_yt::timedtext::Cue>, YtError> {
    client()?.yt.caption_cues(track).await
}

/// A small picture (thumbnail or storyboard sheet) from an image host.
pub async fn image_bytes(url: &str) -> Result<Vec<u8>, YtError> {
    client()?.yt.get_image(url).await
}

/// Resolve a direct MP4/M4A download source for `id`.
pub async fn download_source(
    id: &str,
    audio_only: bool,
) -> Result<mica_yt::DownloadSource, YtError> {
    client()?.download_source(id, audio_only).await
}

/// Fetch one inclusive byte range (`bytes=start-end`) from an allowlisted media host.
pub async fn fetch_range(url: &str, start: u64, end: u64, cap: usize) -> Result<Vec<u8>, YtError> {
    client()?.fetch_range(url, start, end, cap).await
}

/// Stream an entire media file into `sink` (nothing buffered), at most `cap` bytes.
pub async fn fetch_media_into(
    url: &str,
    cap: u64,
    sink: &mut (dyn FnMut(&[u8]) -> std::io::Result<()> + Send),
) -> Result<u64, YtError> {
    client()?.fetch_media_into(url, cap, sink).await
}

pub async fn comments(token: &str) -> Result<CommentPage, YtError> {
    allowed(What::Comments)?;
    let v = client()?
        .yt
        .web_json(Endpoint::Next, json!({ "continuation": token }))
        .await?;
    Ok(parse_comments(&v))
}

/// One request of a video's chat. A replay is asked with the video time it is at.
pub async fn chat(
    token: &str,
    replay: bool,
    offset_ms: u64,
) -> Result<mica_yt::chat::ChatPage, YtError> {
    allowed(What::Comments)?;
    let (ep, body) = if replay {
        (
            Endpoint::LiveChatReplay,
            json!({"continuation": token, "currentPlayerState": {"playerOffsetMs": offset_ms.to_string()}}),
        )
    } else {
        (Endpoint::LiveChat, json!({ "continuation": token }))
    };
    let v = client()?.yt.web_json(ep, body).await?;
    Ok(mica_yt::chat::parse_chat(&v))
}

/// YouTube's suggestions for `q` (only reachable while the user has them switched on:
/// the host policy follows the setting). Empty on any failure.
pub async fn online_suggestions(q: &str) -> Vec<String> {
    let Some(http) = crate::state::http() else {
        return Vec::new();
    };
    let url = format!(
        "https://suggestqueries-clients6.youtube.com/complete/search?client=youtube&hl=en&ds=yt&xhr=t&q={}",
        percent_encode(q)
    );
    match http.get(&url, mica_core::Body::Addon).await {
        Ok(body) => parse_suggestions(&body),
        Err(_) => {
            eprintln!("mica: online suggestions failed");
            Vec::new()
        }
    }
}

/// `["query", ["s1", "s2", ...]]` or, from the youtube client, `["query", [["s1", 0, [..]], ...]]`.
fn parse_suggestions(body: &[u8]) -> Vec<String> {
    serde_json::from_slice::<serde_json::Value>(body)
        .ok()
        .and_then(|v| {
            v.get(1)?.as_array().map(|a| {
                a.iter()
                    .filter_map(|s| {
                        s.as_str()
                            .or_else(|| s.get(0).and_then(|x| x.as_str()))
                            .map(String::from)
                    })
                    .collect()
            })
        })
        .unwrap_or_default()
}

/// RFC 3986: everything but unreserved characters as %XX (UTF-8 bytes).
pub fn percent_encode(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                (b as char).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

/// YouTube's video id shape: 11 of `A–Z a–z 0–9 - _`.
pub fn valid_video_id(s: &str) -> bool {
    s.len() == 11
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// A channel id: `UC` and 22 of `A–Z a–z 0–9 - _`.
pub fn valid_channel_id(s: &str) -> bool {
    s.len() == 24
        && s.starts_with("UC")
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// Where Home's videos come from: subscribed channels, else the topic channels.
#[derive(Debug, Clone, PartialEq)]
pub enum HomeSource {
    Topic(&'static str),
    Channel(String),
}

pub async fn home_videos(src: &HomeSource) -> Result<Vec<VideoItem>, YtError> {
    allowed(What::Rows)?;
    match src {
        HomeSource::Topic(id) => Ok(topic(id).await?.videos),
        HomeSource::Channel(id) => {
            let page = channel(id).await?;
            let mut videos = page.feed.videos;
            // A channel's own Videos tab does not repeat the channel on each item.
            for v in videos.iter_mut().filter(|v| v.channel.is_empty()) {
                v.channel = page.title.clone();
                v.channel_id = Some(page.id.clone());
                v.avatar = page.avatar.clone();
            }
            Ok(videos)
        }
    }
}

/// Interleave several feeds so Home mixes topics instead of showing one block each,
/// skipping repeats.
pub fn interleave(feeds: Vec<Vec<VideoItem>>) -> Vec<VideoItem> {
    let mut out = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let longest = feeds.iter().map(Vec::len).max().unwrap_or(0);
    for i in 0..longest {
        for f in &feeds {
            if let Some(v) = f.get(i)
                && seen.insert(v.id.clone())
            {
                out.push(v.clone());
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(id: &str) -> VideoItem {
        VideoItem {
            id: id.into(),
            ..Default::default()
        }
    }

    #[test]
    fn suggestions_parse_and_queries_encode() {
        assert_eq!(
            parse_suggestions(br#"["ru",["rust","ruby"]]"#),
            ["rust", "ruby"]
        );
        assert_eq!(
            parse_suggestions(br#"["fo",[["football",0,[512]],["food",0]]]"#),
            ["football", "food"]
        );
        assert!(parse_suggestions(b"not json").is_empty());
        assert_eq!(percent_encode("a b&c=é"), "a%20b%26c%3D%C3%A9");
    }

    #[test]
    fn interleave_alternates_and_drops_repeats() {
        let out = interleave(vec![vec![v("a"), v("b"), v("c")], vec![v("x"), v("a")]]);
        let ids: Vec<_> = out.iter().map(|v| v.id.as_str()).collect();
        assert_eq!(ids, ["a", "x", "b", "c"]);
    }

    #[test]
    fn split_master_handles_remote_and_local() {
        let remote = mica_yt::Master::Remote {
            url: "https://manifest.googlevideo.com/m.m3u8".into(),
            text: "#EXTM3U\nremote\n".into(),
        };
        assert_eq!(split_master(remote), ("#EXTM3U\nremote\n".into(), None));

        let local = mica_yt::Master::Local {
            master: "#EXTM3U\nlocal\n".into(),
            video_playlist: "#EXTM3U\nvideo\n".into(),
            audio_playlist: "#EXTM3U\naudio\n".into(),
        };
        assert_eq!(
            split_master(local),
            (
                "#EXTM3U\nlocal\n".into(),
                Some(("#EXTM3U\nvideo\n".into(), "#EXTM3U\naudio\n".into()))
            )
        );
    }
}
