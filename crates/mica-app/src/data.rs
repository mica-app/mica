//! YouTube data for the screens, fetched on the tokio runtime through `mica-yt`.
//! shortcut: no SQLite cache yet (plan §5 `http_cache`, review W-6); swap in the store's
//! cached browse when mica-store lands.

use mica_yt::feed::{
    ChannelPage, CommentPage, Feed, VideoItem, WatchPage, parse_channel, parse_comments,
    parse_feed, parse_watch,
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

fn client() -> Result<&'static mica_yt::Extractor, YtError> {
    crate::yt().ok_or(YtError::InvalidInput("network client did not start"))
}

pub async fn topic(channel_id: &str) -> Result<Feed, YtError> {
    let v = client()?
        .yt
        .web_json(Endpoint::Browse, json!({ "browseId": channel_id }))
        .await?;
    Ok(parse_feed(&v))
}

pub async fn search(q: &str) -> Result<Feed, YtError> {
    search_with(q, None).await
}

/// `params` is one of YouTube's search filter codes ([`crate::ui::SEARCH_FILTERS`]).
pub async fn search_with(q: &str, params: Option<&str>) -> Result<Feed, YtError> {
    let body = match params {
        Some(p) => json!({ "query": q, "params": p }),
        None => json!({ "query": q }),
    };
    let v = client()?.yt.web_json(Endpoint::Search, body).await?;
    Ok(parse_feed(&v))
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

pub async fn comments(token: &str) -> Result<CommentPage, YtError> {
    let v = client()?
        .yt
        .web_json(Endpoint::Next, json!({ "continuation": token }))
        .await?;
    Ok(parse_comments(&v))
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
    fn interleave_alternates_and_drops_repeats() {
        let out = interleave(vec![vec![v("a"), v("b"), v("c")], vec![v("x"), v("a")]]);
        let ids: Vec<_> = out.iter().map(|v| v.id.as_str()).collect();
        assert_eq!(ids, ["a", "x", "b", "c"]);
    }
}
