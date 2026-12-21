//! Parsers for WEB `browse`, `search` and `next` responses: video lists, the watch page,
//! comments and channel pages. YouTube mixes old renderers (`videoRenderer`) and new view
//! models (`lockupViewModel`, `shortsLockupViewModel`, comment entity payloads) in the same
//! responses, so item lists are collected by walking the tree for any known item shape;
//! continuation tokens are read by position (the last item of a list).

use crate::innertube::image_url_allowed;
use reqwest::Url;
use serde::Serialize;
use serde_json::Value;
use std::collections::{HashMap, HashSet};

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct VideoItem {
    pub id: String,
    pub title: String,
    pub channel: String,
    pub channel_id: Option<String>,
    pub avatar: Option<String>,
    /// "3:54"; `None` for live streams and Shorts.
    pub length: Option<String>,
    /// "1.2M views" or "7.6K watching".
    pub views: Option<String>,
    /// "3 days ago".
    pub published: Option<String>,
    pub thumbnail: Option<String>,
    pub live: bool,
    pub short: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct ChannelItem {
    pub id: String,
    pub title: String,
    pub avatar: Option<String>,
    pub handle: Option<String>,
    pub subscribers: Option<String>,
    pub description: Option<String>,
}

/// A list of results plus the token for the next page.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Feed {
    pub videos: Vec<VideoItem>,
    pub shorts: Vec<VideoItem>,
    pub channels: Vec<ChannelItem>,
    /// Playlists found by a search for them, one card each: the first video's id, the
    /// playlist's title and "683 videos" in `views`.
    pub playlists: Vec<VideoItem>,
    pub continuation: Option<String>,
    pub notice: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Chapter {
    pub start: u64,
    pub title: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct WatchPage {
    pub id: String,
    pub title: String,
    pub views: Option<String>,
    /// "17 years ago".
    pub published: Option<String>,
    /// "Oct 25, 2009".
    pub date: Option<String>,
    pub channel: String,
    pub channel_id: Option<String>,
    pub avatar: Option<String>,
    pub subscribers: Option<String>,
    pub likes: Option<String>,
    pub description: String,
    pub chapters: Vec<Chapter>,
    pub related: Vec<VideoItem>,
    pub related_continuation: Option<String>,
    pub comments_token: Option<String>,
    /// Live chat, or the chat replay of a finished stream.
    pub chat: Option<crate::chat::ChatRef>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Comment {
    pub id: String,
    pub author: String,
    pub author_id: Option<String>,
    pub avatar: Option<String>,
    pub text: String,
    pub published: String,
    pub likes: Option<String>,
    pub reply_count: Option<String>,
    pub replies_token: Option<String>,
    pub hearted: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct CommentPage {
    /// "2,463,137 Comments"; only on the first page.
    pub count: Option<String>,
    pub comments: Vec<Comment>,
    pub continuation: Option<String>,
    /// Tokens for the "Top" and "Newest" sort orders; only on the first page.
    pub sort_top: Option<String>,
    pub sort_newest: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ChannelTab {
    pub title: String,
    pub params: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct ChannelPage {
    pub id: String,
    pub title: String,
    pub handle: Option<String>,
    pub avatar: Option<String>,
    pub banner: Option<String>,
    pub subscribers: Option<String>,
    pub video_count: Option<String>,
    pub description: String,
    pub tabs: Vec<ChannelTab>,
    pub feed: Feed,
}

/// A YouTube video id: exactly 11 characters of `[A-Za-z0-9_-]`. Ids end up in URLs.
fn video_id(s: &str) -> Option<&str> {
    (s.len() == 11 && s.bytes().all(is_id_byte)).then_some(s)
}

/// A channel id: `UC` plus 22 id characters.
fn channel_id(s: &str) -> Option<&str> {
    (s.len() == 24 && s.starts_with("UC") && s.bytes().all(is_id_byte)).then_some(s)
}

fn is_id_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'-'
}

const TITLE_MAX: usize = 300;
const NAME_MAX: usize = 100;
const COMMENT_MAX: usize = 5000;
const DESCRIPTION_MAX: usize = 10_000;

/// Untrusted text made safe for the UI: no control characters, no bidi overrides or
/// invisible spacers (zero-width joiners stay: emoji sequences and Persian need them),
/// at most `max` characters. `multiline` keeps newlines; otherwise all whitespace runs
/// collapse to one space.
pub(crate) fn clean(s: &str, max: usize, multiline: bool) -> String {
    let mut out = String::new();
    let (mut n, mut gap) = (0, false);
    for c in s.chars() {
        if n >= max {
            break;
        }
        if c == '\n' && multiline {
            out.push('\n');
            n += 1;
            gap = false;
        } else if c.is_whitespace() {
            gap = gap || out.chars().next_back().is_some_and(|l| l != '\n');
        } else if !c.is_control()
            && !matches!(c, '\u{200B}' | '\u{200E}' | '\u{200F}' | '\u{061C}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}' | '\u{FEFF}')
        {
            if n + usize::from(gap) >= max {
                break;
            }
            if gap {
                out.push(' ');
                n += 1;
                gap = false;
            }
            out.push(c);
            n += 1;
        }
    }
    out
}

/// `simpleText`, `runs` or view-model `content`, before cleaning.
fn raw_text(p: &Value) -> Option<String> {
    if let Some(s) = p["simpleText"].as_str().or_else(|| p["content"].as_str()) {
        return Some(s.into());
    }
    let runs = p["runs"].as_array()?;
    let s: String = runs.iter().filter_map(|x| x["text"].as_str()).collect();
    (!s.is_empty()).then_some(s)
}

/// One-line text of at most `max` characters.
fn text_max(p: &Value, max: usize) -> Option<String> {
    Some(clean(&raw_text(p)?, max, false)).filter(|s| !s.is_empty())
}

/// One-line text, title length.
fn text(p: &Value) -> Option<String> {
    text_max(p, TITLE_MAX)
}

/// Multi-line text (descriptions).
fn block(p: &Value, max: usize) -> Option<String> {
    Some(clean(&raw_text(p)?, max, true)).filter(|s| !s.is_empty())
}

// Wanted image widths in device pixels: the display width from DESIGN.md × 2 (Retina).
/// Home, channel and search grid cell, about 360 px.
pub const GRID_THUMB_W: u64 = 720;
/// Up next list on the watch page, 168 px.
pub const UP_NEXT_THUMB_W: u64 = 336;
/// Shorts row cell, about 230 px.
const SHORT_THUMB_W: u64 = 460;
/// Avatar next to a card title, 36 px.
const CARD_AVATAR_W: u64 = 72;
/// Channel row on the watch page and comment authors, 40 px.
const ROW_AVATAR_W: u64 = 80;
/// Channel header, 128 px; channel search result, 136 px.
const BIG_AVATAR_W: u64 = 272;
/// Channel banner, up to the content width.
const BANNER_W: u64 = 2048;

/// Pick from a `thumbnails` / `sources` list: the smallest image at least `want` px wide,
/// else the largest. With `wide`, only 16:9 images count (4:3 `hqdefault`/`sddefault`
/// carry letterbox bars).
fn pick_image(list: &Value, want: u64, wide: bool) -> Option<String> {
    // One pass: the smallest image that covers `want`, and the largest as the fallback.
    let mut covering: Option<(u64, String)> = None;
    let mut largest: Option<(u64, String)> = None;
    for t in list.as_array()? {
        let w = t["width"].as_u64().unwrap_or(0);
        let h = t["height"].as_u64().unwrap_or(0);
        let sixteen_nine =
            w > 0 && (u128::from(w) * 9).abs_diff(u128::from(h) * 16) <= u128::from(w / 2);
        if wide && !sixteen_nine {
            continue;
        }
        let Some(url) = t["url"].as_str().and_then(absolute) else {
            continue;
        };
        if w >= want && covering.as_ref().is_none_or(|(cw, _)| w < *cw) {
            covering = Some((w, url.clone()));
        }
        if largest.as_ref().is_none_or(|(lw, _)| w > *lw) {
            largest = Some((w, url));
        }
    }
    covering.or(largest).map(|(_, url)| url)
}

/// A 16:9 card thumbnail for a cell `want` px wide. Cells up to 320 px get `mqdefault`
/// (320×180, always present); larger cells the smallest 16:9 source that covers them,
/// falling back to `mqdefault` when the list has no 16:9 image at least that wide
/// (only 4:3 images, or small 168–196 px card crops).
fn card_thumb(list: &Value, id: &str, want: u64) -> Option<String> {
    let mq = || Some(format!("https://i.ytimg.com/vi/{id}/mqdefault.jpg"));
    let wide_enough = list.as_array().is_some_and(|a| {
        a.iter().any(|t| {
            let (w, h) = (
                t["width"].as_u64().unwrap_or(0),
                t["height"].as_u64().unwrap_or(0),
            );
            w >= 320 && (u128::from(w) * 9).abs_diff(u128::from(h) * 16) <= u128::from(w / 2)
        })
    });
    if want <= 320 || !wide_enough {
        return mq();
    }
    pick_image(list, want, true).or_else(mq)
}

/// An image URL on an image host, else `None`. Avatars come as `//yt3.ggpht.com/...` in
/// some renderers.
fn absolute(u: &str) -> Option<String> {
    let u = match u.strip_prefix("//") {
        Some(r) => format!("https://{r}"),
        None => u.into(),
    };
    image_url_allowed(&Url::parse(&u).ok()?).then_some(u)
}

/// First value of `key` anywhere under `v`: depth-first, array elements in order, object
/// keys alphabetically (`serde_json` maps are sorted, so this is deterministic but not the
/// order of the response text).
fn find<'a>(v: &'a Value, key: &str) -> Option<&'a Value> {
    match v {
        Value::Object(m) => m.get(key).or_else(|| m.values().find_map(|x| find(x, key))),
        Value::Array(a) => a.iter().find_map(|x| find(x, key)),
        _ => None,
    }
}

/// First channel id (`UC…`) of a `browseEndpoint` under `v`, in the order of [`find`].
fn channel_id_in(v: &Value) -> Option<String> {
    match v {
        Value::Object(m) => m
            .get("browseEndpoint")
            .and_then(|b| b["browseId"].as_str())
            .and_then(channel_id)
            .map(Into::into)
            .or_else(|| m.values().find_map(channel_id_in)),
        Value::Array(a) => a.iter().find_map(channel_id_in),
        _ => None,
    }
}

/// "1.6B views", "1 view", "12 watching" or "No views": a count, then the unit.
fn is_views(s: &str) -> bool {
    s == "No views"
        || (s.starts_with(|c: char| c.is_ascii_digit())
            && (s.ends_with(" views") || s.ends_with(" view") || is_watching(s)))
}

fn is_watching(s: &str) -> bool {
    s.starts_with(|c: char| c.is_ascii_digit()) && s.ends_with(" watching")
}

fn is_age(s: &str) -> bool {
    s.ends_with(" ago") || s.starts_with("Streamed") || s.starts_with("Premiere")
}

fn video_renderer(r: &Value, id: &str, want: u64) -> VideoItem {
    let live = r["badges"].as_array().is_some_and(|a| {
        a.iter()
            .any(|b| b["metadataBadgeRenderer"]["style"] == "BADGE_STYLE_TYPE_LIVE_NOW")
    }) || r["thumbnailOverlays"].as_array().is_some_and(|a| {
        a.iter()
            .any(|o| o["thumbnailOverlayTimeStatusRenderer"]["style"] == "LIVE")
    });
    let byline = [
        "longBylineText",
        "ownerText",
        "shortBylineText",
        "bylineText",
    ]
    .iter()
    .find(|k| r[**k].is_object())
    .map(|k| &r[*k])
    .unwrap_or(&Value::Null);
    let length = text(&r["lengthText"]).or_else(|| {
        r["thumbnailOverlays"].as_array()?.iter().find_map(|o| {
            let t = &o["thumbnailOverlayTimeStatusRenderer"];
            (t["style"] == "DEFAULT")
                .then(|| text(&t["text"]))
                .flatten()
        })
    });
    // `videoCardRenderer` (topic channels such as Gaming) puts views and age in one line:
    // "89M views · 1 month ago".
    let meta: Vec<String> = text(&r["metadataText"])
        .map(|m| m.split(" · ").map(|p| p.trim().to_owned()).collect())
        .unwrap_or_default();
    let short = r["navigationEndpoint"]["reelWatchEndpoint"].is_object()
        || r["thumbnailOverlays"].as_array().is_some_and(|a| {
            a.iter()
                .any(|o| o["thumbnailOverlayTimeStatusRenderer"]["style"] == "SHORTS")
        });
    VideoItem {
        id: id.into(),
        title: text(&r["title"]).unwrap_or_default(),
        channel: text_max(byline, NAME_MAX).unwrap_or_default(),
        channel_id: channel_id_in(byline),
        avatar: pick_image(
            &r["channelThumbnailSupportedRenderers"]["channelThumbnailWithLinkRenderer"]
                ["thumbnail"]["thumbnails"],
            CARD_AVATAR_W,
            false,
        )
        .or_else(|| pick_image(&r["channelThumbnail"]["thumbnails"], CARD_AVATAR_W, false)),
        length: if live || short { None } else { length },
        views: text(&r["shortViewCountText"])
            .or_else(|| text(&r["viewCountText"]))
            .or_else(|| meta.iter().find(|p| is_views(p)).cloned()),
        published: text(&r["publishedTimeText"]).or_else(|| meta.iter().find(|p| is_age(p)).cloned()),
        thumbnail: if short {
            pick_image(&r["thumbnail"]["thumbnails"], SHORT_THUMB_W, false)
        } else {
            card_thumb(&r["thumbnail"]["thumbnails"], id, want)
        },
        live,
        short,
    }
}

fn lockup(l: &Value, want: u64) -> Option<VideoItem> {
    if l["contentType"] != "LOCKUP_CONTENT_TYPE_VIDEO" {
        return None;
    }
    let id = video_id(l["contentId"].as_str()?)?;
    let md = &l["metadata"]["lockupMetadataViewModel"];
    let parts: Vec<String> = md["metadata"]["contentMetadataViewModel"]["metadataRows"]
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|r| r["metadataParts"].as_array().into_iter().flatten())
        .filter_map(|p| {
            let t = text(&p["text"])?;
            // Compact cards (2026-12) show "1.6B" with an eye icon; only the accessibility
            // label ("1.6 billion views") says what the number counts.
            let label = p["accessibilityLabel"].as_str().unwrap_or("");
            Some(if is_views(&t) {
                t
            } else if label.ends_with(" watching") {
                format!("{t} watching")
            } else if label.ends_with(" views") || label.ends_with(" view") {
                format!("{t} views")
            } else {
                t
            })
        })
        .collect();
    let badge = find(&l["contentImage"], "thumbnailBadgeViewModel")
        .and_then(|b| b["text"].as_str())
        .map(|b| clean(b, NAME_MAX, false));
    let live = badge.as_deref() == Some("LIVE") || parts.iter().any(|p| is_watching(p));
    let avatar = find(&md["image"], "avatarViewModel")
        .and_then(|a| pick_image(&a["image"]["sources"], CARD_AVATAR_W, false));
    Some(VideoItem {
        id: id.into(),
        title: text(&md["title"]).unwrap_or_default(),
        channel: parts
            .iter()
            .find(|p| !is_views(p) && !is_age(p))
            .map(|p| clean(p, NAME_MAX, false))
            .unwrap_or_default(),
        channel_id: channel_id_in(&md["metadata"]).or_else(|| channel_id_in(&md["image"])),
        avatar,
        length: badge.filter(|b| b.contains(':')),
        views: parts.iter().find(|p| is_views(p)).cloned(),
        published: parts.iter().find(|p| is_age(p)).cloned(),
        thumbnail: card_thumb(
            &l["contentImage"]["thumbnailViewModel"]["image"]["sources"],
            id,
            want,
        ),
        live,
        short: false,
    })
}

fn playlist_lockup(l: &Value, want: u64) -> Option<VideoItem> {
    if l["contentType"] != "LOCKUP_CONTENT_TYPE_PLAYLIST" {
        return None;
    }
    let id = video_id(find(l, "watchEndpoint")?["videoId"].as_str()?)?;
    let md = &l["metadata"]["lockupMetadataViewModel"];
    let rows = md["metadata"]["contentMetadataViewModel"]["metadataRows"]
        .as_array()
        .into_iter()
        .flatten();
    let parts: Vec<String> = rows
        .flat_map(|r| r["metadataParts"].as_array().into_iter().flatten())
        .filter_map(|p| text(&p["text"]))
        .collect();
    let thumbs = &l["contentImage"]["collectionThumbnailViewModel"]["primaryThumbnail"]["thumbnailViewModel"];
    Some(VideoItem {
        id: id.into(),
        title: text(&md["title"]).unwrap_or_default(),
        channel: parts
            .first()
            .map(|p| clean(p, NAME_MAX, false))
            .unwrap_or_default(),
        channel_id: channel_id_in(&md["metadata"]),
        views: find(thumbs, "thumbnailBadgeViewModel")
            .and_then(|b| b["text"].as_str())
            .map(|b| clean(b, NAME_MAX, false)),
        published: parts.iter().find(|p| p.starts_with("Updated")).cloned(),
        thumbnail: card_thumb(&thumbs["image"]["sources"], id, want),
        ..VideoItem::default()
    })
}

fn short_lockup(s: &Value) -> Option<VideoItem> {
    let id = find(s, "reelWatchEndpoint")
        .and_then(|r| r["videoId"].as_str())
        .or_else(|| {
            // The entity id ends with the video id, which may itself contain '-'.
            let e = s["entityId"].as_str()?;
            e.get(e.len().checked_sub(11)?..)
        })?;
    let id = video_id(id)?;
    Some(VideoItem {
        id: id.into(),
        title: text(&s["overlayMetadata"]["primaryText"]).unwrap_or_default(),
        views: text(&s["overlayMetadata"]["secondaryText"]),
        thumbnail: pick_image(&s["thumbnail"]["sources"], SHORT_THUMB_W, false).or_else(|| {
            pick_image(
                &s["thumbnailViewModel"]["thumbnailViewModel"]["image"]["sources"],
                SHORT_THUMB_W,
                false,
            )
        }),
        short: true,
        ..VideoItem::default()
    })
}

fn reel_item(r: &Value) -> Option<VideoItem> {
    Some(VideoItem {
        id: video_id(r["videoId"].as_str()?)?.into(),
        title: text(&r["headline"]).unwrap_or_default(),
        views: text(&r["viewCountText"]),
        thumbnail: pick_image(&r["thumbnail"]["thumbnails"], SHORT_THUMB_W, false),
        short: true,
        ..VideoItem::default()
    })
}

fn channel_renderer(r: &Value) -> Option<ChannelItem> {
    // Since 2024 `subscriberCountText` holds the handle and `videoCountText` the
    // subscriber count; accept either layout.
    let a = text(&r["subscriberCountText"]);
    let b = text(&r["videoCountText"]);
    let (handle, subscribers) = match (a, b) {
        (Some(h), s) if h.starts_with('@') => (Some(h), s),
        (s, _) => (None, s),
    };
    Some(ChannelItem {
        id: channel_id(r["channelId"].as_str()?)?.into(),
        title: text(&r["title"]).unwrap_or_default(),
        avatar: pick_image(&r["thumbnail"]["thumbnails"], BIG_AVATAR_W, false),
        handle,
        subscribers,
        description: block(&r["descriptionSnippet"], DESCRIPTION_MAX),
    })
}

fn promo_notice(r: &Value) -> Option<String> {
    let title = text(&r["title"]).unwrap_or_default();
    let body = text(&r["bodyText"]).unwrap_or_default();
    // Whole words only, so "page" and "message" are not "age".
    let words: Vec<String> = format!("{title} {body}")
        .to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(str::to_owned)
        .collect();
    let combined = format!(" {} ", words.join(" "));
    let has = |w: &str| combined.contains(&format!(" {w} "));
    if has("confirm your age") || (has("age") && has("inappropriate")) {
        Some("YouTube requires sign-in to confirm your age for this search.".into())
    } else if !title.is_empty() && has("sign in") {
        Some("YouTube requires sign-in to view results for this search.".into())
    } else {
        None
    }
}

fn token_of(c: &Value) -> Option<String> {
    find(c, "continuationCommand")
        .and_then(|c| c["token"].as_str())
        .or_else(|| c["continuationEndpoint"]["continuationCommand"]["token"].as_str())
        .map(Into::into)
}

/// The next-page token of a list: its last item, when that is a `continuationItemRenderer`.
/// Selecting by position (not by object key order) keeps nested lists from clobbering it.
fn list_continuation(a: &[Value]) -> Option<String> {
    token_of(a.last()?.get("continuationItemRenderer")?)
}

/// Collect every known item under `v` into a feed. Comment threads and end screens are
/// skipped: their continuations are not the list's next page.
pub fn parse_feed(v: &Value) -> Feed {
    parse_feed_for(v, GRID_THUMB_W)
}

/// [`parse_feed`] with video thumbnails chosen for cells `thumb_w` device px wide.
pub fn parse_feed_for(v: &Value, thumb_w: u64) -> Feed {
    let mut f = Feed::default();
    collect(v, &mut f, thumb_w);
    dedupe(f)
}

/// [`parse_feed`] straight from a response body, without building a `Value` tree for it
/// (review O-4): only one item renderer at a time is materialised, so parsing a 2 MB body
/// leaves no freed tree nodes scattered between the kept items.
pub fn parse_feed_bytes(body: &[u8]) -> Result<Feed, crate::YtError> {
    stream_feed(body)
        .map(|(f, _)| f)
        .map_err(|e| feed_error(&e))
}

/// Deepest nesting the tree-free parsers accept. Real WEB responses nested 36-41 levels
/// (browse, next, search on 2026-12-08). An unoptimised build fits 56 levels in the
/// runtime's 256 KiB stacks and serde_json's own limit is 128, so 48 leaves room on both
/// sides.
pub const MAX_DEPTH: usize = 48;
const TOO_DEEP: &str = "nested too deeply";

fn too_deep<E: serde::de::Error>(depth: usize) -> Result<(), E> {
    if depth >= MAX_DEPTH {
        Err(E::custom(TOO_DEEP))
    } else {
        Ok(())
    }
}

/// `TooDeep` for the depth cap, else the error category (serde messages can quote input).
pub(crate) fn feed_error(e: &serde_json::Error) -> crate::YtError {
    if e.is_data() && e.to_string().starts_with(TOO_DEEP) {
        crate::YtError::TooDeep
    } else {
        crate::YtError::Parse(format!("feed: {}", crate::innertube::category(e)))
    }
}

/// The feed and `responseContext.visitorData` of a body. Keys are visited in document
/// order, where [`collect`] visits them sorted; item lists are arrays, so their order is
/// the same.
pub(crate) fn stream_feed(body: &[u8]) -> Result<(Feed, Option<String>), serde_json::Error> {
    let mut st = Stream {
        feed: Feed::default(),
        visitor: None,
    };
    let mut de = serde_json::Deserializer::from_slice(body);
    serde::de::DeserializeSeed::deserialize(
        Node {
            st: &mut st,
            top: true,
            depth: 0,
        },
        &mut de,
    )?;
    de.end()?;
    Ok((dedupe(st.feed), st.visitor))
}

/// Keys no parser here reads: tracking, logging, screen-reader (`accessibility`, not the
/// `accessibilityLabel` that `lockup` reads) and top-bar data. None of them holds an item, a token or an id.
const UNREAD_KEYS: [&str; 11] = [
    "trackingParams",
    "clickTrackingParams",
    "loggingDirectives",
    "loggingContext",
    "commandMetadata",
    "serviceTrackingParams",
    "mainAppWebResponseContext",
    "webResponseContextExtensionData",
    "accessibility",
    "accessibilityContext",
    "topbar",
];

/// A body as a `Value` tree without the [`UNREAD_KEYS`] subtrees: fewer small
/// allocations to scatter freed pages over (review O-4) for the parsers that need a tree.
pub fn parse_pruned(body: &[u8]) -> Result<Value, serde_json::Error> {
    let mut de = serde_json::Deserializer::from_slice(body);
    let v = serde::de::DeserializeSeed::deserialize(Pruned { depth: 0 }, &mut de)?;
    de.end()?;
    Ok(v)
}

/// A `Value` without [`UNREAD_KEYS`], refused past [`MAX_DEPTH`] levels from the body's
/// root (`depth` is this value's level).
struct Pruned {
    depth: usize,
}

impl<'de> serde::de::DeserializeSeed<'de> for Pruned {
    type Value = Value;
    fn deserialize<D: serde::Deserializer<'de>>(self, d: D) -> Result<Value, D::Error> {
        d.deserialize_any(self)
    }
}

impl<'de> serde::de::Visitor<'de> for Pruned {
    type Value = Value;

    fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("JSON")
    }

    fn visit_map<A: serde::de::MapAccess<'de>>(self, mut m: A) -> Result<Value, A::Error> {
        too_deep(self.depth)?;
        let child = Pruned {
            depth: self.depth + 1,
        };
        let mut out = serde_json::Map::new();
        while let Some(k) = m.next_key::<String>()? {
            if UNREAD_KEYS.contains(&k.as_str()) {
                m.next_value::<serde::de::IgnoredAny>()?;
            } else {
                out.insert(k, m.next_value_seed(Pruned { ..child })?);
            }
        }
        Ok(Value::Object(out))
    }

    fn visit_seq<A: serde::de::SeqAccess<'de>>(self, mut s: A) -> Result<Value, A::Error> {
        too_deep(self.depth)?;
        let mut out = Vec::with_capacity(s.size_hint().unwrap_or(0));
        while let Some(v) = s.next_element_seed(Pruned {
            depth: self.depth + 1,
        })? {
            out.push(v);
        }
        Ok(Value::Array(out))
    }

    fn visit_bool<E>(self, b: bool) -> Result<Value, E> {
        Ok(Value::Bool(b))
    }
    fn visit_i64<E>(self, n: i64) -> Result<Value, E> {
        Ok(n.into())
    }
    fn visit_u64<E>(self, n: u64) -> Result<Value, E> {
        Ok(n.into())
    }
    fn visit_f64<E>(self, n: f64) -> Result<Value, E> {
        Ok(n.into())
    }
    fn visit_str<E>(self, s: &str) -> Result<Value, E> {
        Ok(s.into())
    }
    fn visit_string<E>(self, s: String) -> Result<Value, E> {
        Ok(s.into())
    }
    fn visit_unit<E>(self) -> Result<Value, E> {
        Ok(Value::Null)
    }
}

struct Stream {
    feed: Feed,
    visitor: Option<String>,
}

/// One JSON value of the walk. Yields the next-page token when the value is an object
/// holding a `continuationItemRenderer`, so an array can keep its last item's token.
struct Node<'s> {
    st: &'s mut Stream,
    /// The document root: only its `responseContext` carries the visitor id.
    top: bool,
    depth: usize,
}

/// The keys [`collect`] treats specially, read without allocating.
enum Key {
    Video,
    Lockup,
    ShortLockup,
    Reel,
    Channel,
    Promo,
    Continuation,
    Skip,
    ResponseContext,
    Other,
}

struct KeySeed;

impl<'de> serde::de::DeserializeSeed<'de> for KeySeed {
    type Value = Key;
    fn deserialize<D: serde::Deserializer<'de>>(self, d: D) -> Result<Key, D::Error> {
        d.deserialize_str(self)
    }
}

impl serde::de::Visitor<'_> for KeySeed {
    type Value = Key;
    fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("an object key")
    }
    fn visit_str<E>(self, k: &str) -> Result<Key, E> {
        Ok(match k {
            "videoRenderer"
            | "compactVideoRenderer"
            | "gridVideoRenderer"
            | "playlistVideoRenderer"
            | "videoCardRenderer" => Key::Video,
            "lockupViewModel" => Key::Lockup,
            "shortsLockupViewModel" => Key::ShortLockup,
            "reelItemRenderer" => Key::Reel,
            "channelRenderer" => Key::Channel,
            "backgroundPromoRenderer" => Key::Promo,
            "continuationItemRenderer" => Key::Continuation,
            "commentThreadRenderer"
            | "endScreenVideoRenderer"
            | "playerOverlays"
            | "frameworkUpdates"
            | "topbar" => Key::Skip,
            "responseContext" => Key::ResponseContext,
            _ => Key::Other,
        })
    }
}

impl<'de> serde::de::DeserializeSeed<'de> for Node<'_> {
    type Value = Option<String>;
    fn deserialize<D: serde::Deserializer<'de>>(self, d: D) -> Result<Option<String>, D::Error> {
        d.deserialize_any(self)
    }
}

impl<'de> serde::de::Visitor<'de> for Node<'_> {
    type Value = Option<String>;

    fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("JSON")
    }

    fn visit_map<A: serde::de::MapAccess<'de>>(self, mut m: A) -> Result<Self::Value, A::Error> {
        use serde::de::IgnoredAny;
        too_deep(self.depth)?;
        let item = Pruned {
            depth: self.depth + 1,
        };
        let mut token = None;
        while let Some(k) = m.next_key_seed(KeySeed)? {
            match k {
                Key::Video => {
                    let x = m.next_value_seed(Pruned { ..item })?;
                    if let Some(id) = x["videoId"].as_str().and_then(video_id) {
                        let item = video_renderer(&x, id, GRID_THUMB_W);
                        if item.short {
                            self.st.feed.shorts.push(item);
                        } else {
                            self.st.feed.videos.push(item);
                        }
                    }
                }
                Key::Lockup => {
                    let l = m.next_value_seed(Pruned { ..item })?;
                    self.st.feed.videos.extend(lockup(&l, GRID_THUMB_W));
                    self.st
                        .feed
                        .playlists
                        .extend(playlist_lockup(&l, GRID_THUMB_W));
                }
                Key::ShortLockup => self
                    .st
                    .feed
                    .shorts
                    .extend(short_lockup(&m.next_value_seed(Pruned { ..item })?)),
                Key::Reel => self
                    .st
                    .feed
                    .shorts
                    .extend(reel_item(&m.next_value_seed(Pruned { ..item })?)),
                Key::Channel => self
                    .st
                    .feed
                    .channels
                    .extend(channel_renderer(&m.next_value_seed(Pruned { ..item })?)),
                Key::Promo => {
                    let v = m.next_value_seed(Pruned { ..item })?;
                    if self.st.feed.notice.is_none() {
                        self.st.feed.notice = promo_notice(&v);
                    }
                }
                Key::Continuation => token = token_of(&m.next_value_seed(Pruned { ..item })?),
                Key::ResponseContext if self.top => {
                    let rc = m.next_value_seed(Pruned { ..item })?;
                    if let Some(vd) = rc["visitorData"].as_str() {
                        self.st.visitor = Some(vd.into());
                    }
                }
                Key::Skip => {
                    m.next_value::<IgnoredAny>()?;
                }
                Key::ResponseContext | Key::Other => {
                    m.next_value_seed(Node {
                        st: &mut *self.st,
                        top: false,
                        depth: self.depth + 1,
                    })?;
                }
            }
        }
        Ok(token)
    }

    /// As [`list_continuation`]: only the last item's token is the list's next page, and
    /// it replaces any token from a nested list.
    fn visit_seq<A: serde::de::SeqAccess<'de>>(self, mut s: A) -> Result<Self::Value, A::Error> {
        too_deep(self.depth)?;
        let mut last = None;
        while let Some(t) = s.next_element_seed(Node {
            st: &mut *self.st,
            top: false,
            depth: self.depth + 1,
        })? {
            last = t;
        }
        if last.is_some() {
            self.st.feed.continuation = last;
        }
        Ok(None)
    }

    fn visit_bool<E>(self, _: bool) -> Result<Self::Value, E> {
        Ok(None)
    }
    fn visit_i64<E>(self, _: i64) -> Result<Self::Value, E> {
        Ok(None)
    }
    fn visit_u64<E>(self, _: u64) -> Result<Self::Value, E> {
        Ok(None)
    }
    fn visit_f64<E>(self, _: f64) -> Result<Self::Value, E> {
        Ok(None)
    }
    fn visit_str<E>(self, _: &str) -> Result<Self::Value, E> {
        Ok(None)
    }
    fn visit_unit<E>(self) -> Result<Self::Value, E> {
        Ok(None)
    }
}

/// First occurrence wins, across videos then shorts.
fn dedupe(mut f: Feed) -> Feed {
    let mut seen = HashSet::new();
    let keep: Vec<bool> = f
        .videos
        .iter()
        .chain(&f.shorts)
        .map(|x| seen.insert(x.id.as_str()))
        .collect();
    let mut keep = keep.into_iter();
    f.videos.retain(|_| keep.next().unwrap_or(false));
    f.shorts.retain(|_| keep.next().unwrap_or(false));
    f
}

fn collect(v: &Value, f: &mut Feed, want: u64) {
    match v {
        Value::Object(m) => {
            for (k, x) in m {
                match k.as_str() {
                    "videoRenderer"
                    | "compactVideoRenderer"
                    | "gridVideoRenderer"
                    | "playlistVideoRenderer"
                    | "videoCardRenderer" => {
                        if let Some(id) = x["videoId"].as_str().and_then(video_id) {
                            let item = video_renderer(x, id, want);
                            if item.short {
                                f.shorts.push(item);
                            } else {
                                f.videos.push(item);
                            }
                        }
                    }
                    "lockupViewModel" => {
                        f.videos.extend(lockup(x, want));
                        f.playlists.extend(playlist_lockup(x, want));
                    }
                    "shortsLockupViewModel" => f.shorts.extend(short_lockup(x)),
                    "reelItemRenderer" => f.shorts.extend(reel_item(x)),
                    "channelRenderer" => f.channels.extend(channel_renderer(x)),
                    "backgroundPromoRenderer" => {
                        if f.notice.is_none() {
                            f.notice = promo_notice(x);
                        }
                    }
                    "commentThreadRenderer"
                    | "continuationItemRenderer"
                    | "endScreenVideoRenderer"
                    | "playerOverlays"
                    | "frameworkUpdates"
                    | "topbar" => {}
                    _ => collect(x, f, want),
                }
            }
        }
        Value::Array(a) => {
            a.iter().for_each(|x| collect(x, f, want));
            if let Some(t) = list_continuation(a) {
                f.continuation = Some(t);
            }
        }
        _ => {}
    }
}

/// "1:02:15" or "3:40" to seconds.
pub fn parse_time(s: &str) -> Option<u64> {
    let parts: Vec<&str> = s.split(':').collect();
    if !(2..=3).contains(&parts.len()) || parts.iter().any(|p| p.is_empty() || p.len() > 2) {
        return None;
    }
    parts.iter().enumerate().try_fold(0u64, |acc, (i, p)| {
        let n: u64 = p
            .parse()
            .ok()
            .filter(|_| p.bytes().all(|b| b.is_ascii_digit()))?;
        // Minutes and seconds after the first field stay under 60 ("99:99" is not a time).
        (i == 0 || n < 60).then_some(acc * 60 + n)
    })
}

/// Chapters from description lines that start (or end) with a timestamp, as YouTube does:
/// the first must be at 0:00, at least two, in increasing order. Otherwise none.
pub fn parse_chapters(desc: &str) -> Vec<Chapter> {
    let trim = |s: &str| {
        s.trim_matches(|c: char| c.is_whitespace() || "-–—:|·•()[]".contains(c))
            .to_string()
    };
    let mut out: Vec<Chapter> = vec![];
    for line in desc.lines() {
        let line = line.trim();
        let (first, rest) = line.split_once(char::is_whitespace).unwrap_or((line, ""));
        let (t, title) = match parse_time(first.trim_matches(|c| "()[]".contains(c))) {
            Some(t) => (t, trim(rest)),
            None => {
                let (head, last) = line.rsplit_once(char::is_whitespace).unwrap_or(("", line));
                match parse_time(last.trim_matches(|c| "()[]".contains(c))) {
                    Some(t) => (t, trim(head)),
                    None => continue,
                }
            }
        };
        if title.is_empty() || out.last().is_some_and(|c| t <= c.start) {
            continue;
        }
        out.push(Chapter {
            start: t,
            title: clean(&title, TITLE_MAX, false),
        });
    }
    if out.len() < 2 || out[0].start != 0 {
        return vec![];
    }
    out
}

/// The watch page from a `next` response for `id`.
pub fn parse_watch(id: &str, v: &Value) -> WatchPage {
    let results = &v["contents"]["twoColumnWatchNextResults"];
    let primary = find(&results["results"], "videoPrimaryInfoRenderer").unwrap_or(&Value::Null);
    let secondary = find(&results["results"], "videoSecondaryInfoRenderer").unwrap_or(&Value::Null);
    let owner = &secondary["owner"]["videoOwnerRenderer"];
    let description = block(&secondary["attributedDescription"], DESCRIPTION_MAX)
        .or_else(|| block(&secondary["description"], DESCRIPTION_MAX))
        .unwrap_or_default();
    let likes = find(primary, "likeButtonViewModel")
        .and_then(|l| find(l, "buttonViewModel"))
        .and_then(|b| b["title"].as_str())
        .filter(|t| t.chars().any(|c| c.is_ascii_digit()))
        .map(|l| clean(l, NAME_MAX, false));
    let comments_token = find_section(&results["results"], "comment-item-section")
        .and_then(|s| token_of(&s["contents"][0]["continuationItemRenderer"]));
    let related = parse_feed_for(&results["secondaryResults"], UP_NEXT_THUMB_W);
    let vc = &primary["viewCount"]["videoViewCountRenderer"];
    WatchPage {
        id: id.into(),
        title: text(&primary["title"]).unwrap_or_default(),
        views: text(&vc["viewCount"]).or_else(|| text(&vc["shortViewCount"])),
        published: text(&primary["relativeDateText"]),
        date: text(&primary["dateText"]),
        channel: text_max(&owner["title"], NAME_MAX).unwrap_or_default(),
        channel_id: channel_id_in(&owner["title"]).or_else(|| channel_id_in(owner)),
        avatar: pick_image(&owner["thumbnail"]["thumbnails"], ROW_AVATAR_W, false),
        subscribers: text(&owner["subscriberCountText"]),
        likes,
        chapters: parse_chapters(&description),
        description,
        related: related.videos,
        related_continuation: related.continuation,
        comments_token,
        chat: crate::chat::chat_ref(v),
    }
}

/// First `itemSectionRenderer` with this `sectionIdentifier`, in the order of [`find`].
fn find_section<'a>(v: &'a Value, ident: &str) -> Option<&'a Value> {
    match v {
        Value::Object(m) => {
            if let Some(s) = m.get("itemSectionRenderer")
                && s["sectionIdentifier"] == ident
            {
                return Some(s);
            }
            m.values().find_map(|x| find_section(x, ident))
        }
        Value::Array(a) => a.iter().find_map(|x| find_section(x, ident)),
        _ => None,
    }
}

/// One page of comments from a `next` continuation response, in thread order. Payloads
/// that no thread names (reply pages) follow in the order of the mutations.
pub fn parse_comments(v: &Value) -> CommentPage {
    let mut page = CommentPage::default();
    let mut threads = vec![];
    walk_comments(v, &mut threads, &mut page);
    let muts = v["frameworkUpdates"]["entityBatchUpdate"]["mutations"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    let payloads: HashMap<&str, &Value> = muts
        .iter()
        .filter_map(|m| {
            let p = &m["payload"]["commentEntityPayload"];
            Some((p["properties"]["commentId"].as_str()?, p))
        })
        .collect();
    // Thread renderers carry the reply tokens and the order; the text lives in payloads.
    let mut order: Vec<(&str, Option<String>)> = threads
        .iter()
        .filter_map(|t| {
            let id = t["commentViewModel"]["commentViewModel"]["commentId"].as_str()?;
            Some((id, token_of(&t["replies"]["commentRepliesRenderer"])))
        })
        .collect();
    let in_threads: HashSet<&str> = order.iter().map(|(id, _)| *id).collect();
    order.extend(
        muts.iter()
            .filter_map(|m| {
                m["payload"]["commentEntityPayload"]["properties"]["commentId"].as_str()
            })
            .filter(|id| !in_threads.contains(id))
            .map(|id| (id, None)),
    );
    let mut seen = HashSet::new();
    for (id, replies_token) in order {
        let Some(p) = payloads.get(id).filter(|_| seen.insert(id)) else {
            continue;
        };
        let tb = &p["toolbar"];
        page.comments.push(Comment {
            id: id.into(),
            author: clean(
                p["author"]["displayName"].as_str().unwrap_or(""),
                NAME_MAX,
                false,
            ),
            author_id: p["author"]["channelId"]
                .as_str()
                .and_then(channel_id)
                .map(Into::into),
            avatar: p["author"]["avatarThumbnailUrl"]
                .as_str()
                .and_then(absolute),
            text: clean(
                p["properties"]["content"]["content"].as_str().unwrap_or(""),
                COMMENT_MAX,
                true,
            ),
            published: clean(
                p["properties"]["publishedTime"].as_str().unwrap_or(""),
                NAME_MAX,
                false,
            ),
            likes: tb["likeCountNotliked"]
                .as_str()
                .map(|s| clean(s, NAME_MAX, false))
                .filter(|s| !s.is_empty()),
            reply_count: tb["replyCount"]
                .as_str()
                .map(|s| clean(s, NAME_MAX, false))
                .filter(|s| !s.is_empty() && s != "0"),
            replies_token,
            hearted: tb["heartState"] == "TOOLBAR_HEART_STATE_HEARTED",
        });
    }
    page
}

fn walk_comments<'a>(v: &'a Value, threads: &mut Vec<&'a Value>, page: &mut CommentPage) {
    match v {
        Value::Object(m) => {
            for (k, x) in m {
                match k.as_str() {
                    "commentThreadRenderer" => threads.push(x),
                    "commentsHeaderRenderer" => {
                        page.count = text(&x["countText"]);
                        let items = find(x, "subMenuItems").and_then(Value::as_array);
                        for (i, it) in items.into_iter().flatten().enumerate() {
                            let t = token_of(&it["serviceEndpoint"]);
                            if i == 0 {
                                page.sort_top = t;
                            } else if i == 1 {
                                page.sort_newest = t;
                            }
                        }
                    }
                    "continuationItemRenderer" | "frameworkUpdates" => {}
                    _ => walk_comments(x, threads, page),
                }
            }
        }
        Value::Array(a) => {
            a.iter().for_each(|x| walk_comments(x, threads, page));
            if let Some(t) = list_continuation(a) {
                page.continuation = Some(t);
            }
        }
        _ => {}
    }
}

/// A channel page (header plus the selected tab's items) from a `browse` response.
pub fn parse_channel(id: &str, v: &Value) -> ChannelPage {
    let meta = &v["metadata"]["channelMetadataRenderer"];
    let ph = find(&v["header"], "pageHeaderViewModel").unwrap_or(&Value::Null);
    let parts: Vec<String> = ph["metadata"]["contentMetadataViewModel"]["metadataRows"]
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|r| r["metadataParts"].as_array().into_iter().flatten())
        .filter_map(|p| text(&p["text"]))
        .collect();
    let c4 = &v["header"]["c4TabbedHeaderRenderer"];
    let tab_list = v["contents"]["twoColumnBrowseResultsRenderer"]["tabs"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    let tabs = tab_list
        .iter()
        .filter_map(|t| {
            let r = &t["tabRenderer"];
            Some(ChannelTab {
                title: clean(r["title"].as_str()?, NAME_MAX, false),
                params: r["endpoint"]["browseEndpoint"]["params"].as_str()?.into(),
            })
        })
        .collect();
    // Only the selected tab's content: other tabs are empty placeholders.
    let feed = match tab_list
        .iter()
        .find(|t| t["tabRenderer"]["selected"] == true)
    {
        Some(selected) => parse_feed(selected),
        // Continuation pages arrive as `onResponseReceivedActions`.
        None => parse_feed(&v["onResponseReceivedActions"]),
    };
    ChannelPage {
        id: meta["externalId"]
            .as_str()
            .and_then(channel_id)
            .unwrap_or(id)
            .into(),
        title: meta["title"]
            .as_str()
            .map(|t| clean(t, NAME_MAX, false))
            .or_else(|| text_max(&ph["title"]["dynamicTextViewModel"]["text"], NAME_MAX))
            .unwrap_or_default(),
        handle: parts
            .iter()
            .find(|p| p.starts_with('@'))
            .map(|h| clean(h, NAME_MAX, false)),
        avatar: pick_image(&meta["avatar"]["thumbnails"], BIG_AVATAR_W, false)
            .or_else(|| pick_image(&c4["avatar"]["thumbnails"], BIG_AVATAR_W, false)),
        banner: find(&ph["banner"], "sources")
            .and_then(|s| pick_image(s, BANNER_W, false))
            .or_else(|| pick_image(&c4["banner"]["thumbnails"], BANNER_W, false)),
        subscribers: parts
            .iter()
            .find(|p| p.contains("subscriber"))
            .cloned()
            .or_else(|| text(&c4["subscriberCountText"])),
        video_count: parts.iter().find(|p| p.contains("video")).cloned(),
        description: clean(
            meta["description"].as_str().unwrap_or(""),
            DESCRIPTION_MAX,
            true,
        ),
        tabs,
        feed,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn promo_notice_matches_whole_words_only() {
        let promo = |t: &str, b: &str| {
            promo_notice(
                &serde_json::json!({"title": {"simpleText": t}, "bodyText": {"simpleText": b}}),
            )
        };
        assert!(promo("Confirm your age", "").is_some());
        assert!(promo("Inappropriate for some", "Verify your age").is_some());
        assert!(promo("No results on this page", "Check the message inappropriate").is_none());
        assert!(promo("Sign in", "to see more").is_some());
        assert!(promo("Designing", "signing in the page").is_none());
    }

    #[test]
    fn ids_are_validated() {
        assert_eq!(video_id("abc-_12345A"), Some("abc-_12345A"));
        assert_eq!(video_id("abcdefghij"), None);
        assert_eq!(video_id("x/../y?z"), None);
        assert_eq!(video_id("abcdefghi\u{e9}k"), None);
        assert!(channel_id("UCuAXFkgsw1L7xaCfnd5JJOw").is_some());
        assert_eq!(channel_id("UCshort"), None);
        assert_eq!(channel_id("XXuAXFkgsw1L7xaCfnd5JJOw"), None);
    }

    #[test]
    fn items_with_invalid_ids_are_dropped() {
        let bad = "x/../y?z";
        let v = serde_json::json!([
            {"videoRenderer": {"videoId": bad, "title": {"simpleText": "t"}}},
            {"videoRenderer": {"videoId": "ab-_cdefgh1", "title": {"simpleText": "ok"}}},
            {"lockupViewModel": {"contentType": "LOCKUP_CONTENT_TYPE_VIDEO", "contentId": "short"}},
            {"shortsLockupViewModel": {"entityId": format!("shorts-shelf-item-{bad}")}},
            {"reelItemRenderer": {"videoId": bad}},
            {"channelRenderer": {"channelId": "UC/x"}},
        ]);
        let f = parse_feed(&v);
        assert_eq!(f.videos.len(), 1);
        assert_eq!(f.videos[0].id, "ab-_cdefgh1");
        assert!(f.shorts.is_empty() && f.channels.is_empty());
    }

    #[test]
    fn huge_image_sizes_do_not_overflow() {
        let l = src(&[(
            "https://i.ytimg.com/vi/abcdefghijk/a.jpg",
            u64::MAX,
            u64::MAX,
        )]);
        assert_eq!(pick_image(&l, 720, true), None);
        assert!(pick_image(&l, 720, false).is_some());
    }

    fn lockup_with(parts: &[(&str, &str)]) -> VideoItem {
        let parts: Vec<Value> = parts
            .iter()
            .map(|(t, l)| serde_json::json!({"text": {"content": t}, "accessibilityLabel": l}))
            .collect();
        let l = serde_json::json!({
            "contentType": "LOCKUP_CONTENT_TYPE_VIDEO",
            "contentId": "abcdefghijk",
            "metadata": {"lockupMetadataViewModel": {
                "title": {"content": "t"},
                "metadata": {"contentMetadataViewModel": {"metadataRows": [{"metadataParts": parts}]}}
            }}
        });
        lockup(&l, GRID_THUMB_W).unwrap()
    }

    #[test]
    fn channel_names_with_view_in_them_are_not_view_counts() {
        for name in ["Interview Club", "Reviews Daily", "Previews"] {
            let v = lockup_with(&[(name, ""), ("1.6B views", ""), ("3 days ago", "")]);
            assert_eq!(v.channel, name);
            assert_eq!(v.views.as_deref(), Some("1.6B views"));
            assert_eq!(v.published.as_deref(), Some("3 days ago"));
        }
        let v = lockup_with(&[
            ("Interview Club", ""),
            ("No views", ""),
            ("Streamed 2 hours ago", ""),
        ]);
        assert_eq!(v.views.as_deref(), Some("No views"));
        assert_eq!(v.published.as_deref(), Some("Streamed 2 hours ago"));
        let v = lockup_with(&[("Chan", ""), ("12 watching", "")]);
        assert_eq!(v.views.as_deref(), Some("12 watching"));
        assert!(v.live);
        // Compact label: a bare count is named from the accessibility label.
        let v = lockup_with(&[("Chan", ""), ("1.6B", "1.6 billion views")]);
        assert_eq!(v.views.as_deref(), Some("1.6B views"));
        // "Watching Party" is a channel, not a live count.
        assert!(!lockup_with(&[("Watching Party", "")]).live);
    }

    #[test]
    fn short_entity_id_keeps_hyphens_in_the_video_id() {
        let s = serde_json::json!({"entityId": "shorts-shelf-item--ab-cd_ef-g"});
        assert_eq!(short_lockup(&s).unwrap().id, "-ab-cd_ef-g");
        let s = serde_json::json!({"entityId": "x-short"});
        assert!(short_lockup(&s).is_none());
    }

    fn cont(t: &str) -> Value {
        serde_json::json!({"continuationItemRenderer": {"continuationEndpoint": {"continuationCommand": {"token": t}}}})
    }

    #[test]
    fn feed_continuation_is_the_last_item_of_the_list() {
        // "a" sorts before "z" in a sorted map: neither key order may decide.
        let v = serde_json::json!({
            "a": [{"x": 1}, cont("TOKEN_next")],
            "z": {"nested": [cont("TOKEN_inner"), {"x": 2}]},
        });
        assert_eq!(parse_feed(&v).continuation.as_deref(), Some("TOKEN_next"));
        let v = serde_json::json!({"z": [cont("TOKEN_z")], "a": [cont("TOKEN_a")]});
        // Two lists in distinct keys: the later list in traversal order wins, deterministically.
        assert_eq!(parse_feed(&v).continuation.as_deref(), Some("TOKEN_z"));
    }

    #[test]
    fn comments_follow_thread_order_not_mutation_order() {
        let thread = |id: &str| serde_json::json!({"commentThreadRenderer": {"commentViewModel": {"commentViewModel": {"commentId": id}}}});
        let mutation = |id: &str, text: &str| {
            serde_json::json!({"payload": {"commentEntityPayload": {
                "properties": {"commentId": id, "content": {"content": text}}}}})
        };
        let v = serde_json::json!({
            "onResponseReceivedEndpoints": [{"reloadContinuationItemsCommand": {"continuationItems": [
                thread("c1"), thread("c2"), thread("c3"), cont("TOKEN_more"),
            ]}}],
            "frameworkUpdates": {"entityBatchUpdate": {"mutations": [
                mutation("c3", "third"), mutation("c1", "first"), mutation("c2", "second"),
                mutation("c3", "dup"), mutation("r1", "reply"),
            ]}},
        });
        let p = parse_comments(&v);
        let got: Vec<(&str, &str)> = p
            .comments
            .iter()
            .map(|c| (c.id.as_str(), c.text.as_str()))
            .collect();
        assert_eq!(
            got,
            [
                ("c1", "first"),
                ("c2", "second"),
                ("c3", "dup"),
                ("r1", "reply")
            ]
        );
        assert_eq!(p.continuation.as_deref(), Some("TOKEN_more"));
    }

    #[test]
    fn images_on_other_hosts_are_dropped() {
        let l = src(&[("https://www.youtube.com/a.jpg", 100, 100)]);
        assert_eq!(pick_image(&l, 72, false), None);
        let l = src(&[
            ("https://i.ytimg.com:99/a.jpg", 100, 100),
            ("//yt3.googleusercontent.com/b", 50, 50),
        ]);
        assert_eq!(
            pick_image(&l, 72, false),
            Some("https://yt3.googleusercontent.com/b".into())
        );
    }

    #[test]
    fn untrusted_text_is_cleaned() {
        // Bidi override and zero-width space are dropped; a joiner emoji and an accent stay.
        assert_eq!(
            clean("a\u{202E}b\u{200B}c\u{FEFF}\u{0007}d", 99, false),
            "abcd"
        );
        assert_eq!(
            clean(
                "Caf\u{e9} \u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467} \u{1F3A5}",
                99,
                false
            ),
            "Caf\u{e9} \u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467} \u{1F3A5}"
        );
        assert_eq!(
            clean("  one\n\ttwo \r\n three  ", 99, false),
            "one two three"
        );
        assert_eq!(clean("a  b\r\n\nc\u{0}", 99, true), "a b\n\nc");
        // Truncated on a character boundary, counting characters not bytes.
        assert_eq!(clean("\u{e9}\u{e9}\u{e9}", 2, false), "\u{e9}\u{e9}");
        assert_eq!(clean("a b c", 3, false), "a b");
        let big = "x".repeat(1_000_000);
        assert_eq!(clean(&big, TITLE_MAX, false).chars().count(), 300);
    }

    #[test]
    fn parsed_fields_are_cleaned_and_capped() {
        let v = serde_json::json!({"videoRenderer": {
            "videoId": "abcdefghijk",
            "title": {"runs": [{"text": "Evil\u{202E}gnp.exe\nline two "}]},
            "ownerText": {"simpleText": "c".repeat(1000)},
        }});
        let f = parse_feed(&v);
        assert_eq!(f.videos[0].title, "Evilgnp.exe line two");
        assert_eq!(f.videos[0].channel.chars().count(), 100);
        let c = serde_json::json!({"frameworkUpdates": {"entityBatchUpdate": {"mutations": [{"payload": {"commentEntityPayload": {
            "properties": {"commentId": "c1", "content": {"content": format!("hi\u{202E}\n{}", "y".repeat(9000))}},
            "author": {"displayName": "@a\u{200B}b\n"},
        }}}]}}});
        let p = parse_comments(&c);
        assert_eq!(p.comments[0].author, "@ab");
        assert!(p.comments[0].text.starts_with("hi\ny"));
        assert_eq!(p.comments[0].text.chars().count(), COMMENT_MAX);
    }

    #[test]
    fn duplicate_ids_keep_the_first_item() {
        let item = |id: &str, t: &str| serde_json::json!({"videoRenderer": {"videoId": id, "title": {"simpleText": t}}});
        let v = serde_json::json!([item("aaaaaaaaaaa", "one"), item("bbbbbbbbbbb", "two"), item("aaaaaaaaaaa", "again"),
            {"reelItemRenderer": {"videoId": "bbbbbbbbbbb"}}, {"reelItemRenderer": {"videoId": "ccccccccccc"}}]);
        let f = parse_feed(&v);
        let ids: Vec<&str> = f.videos.iter().map(|x| x.title.as_str()).collect();
        assert_eq!(ids, ["one", "two"]);
        assert_eq!(f.shorts.len(), 1);
        assert_eq!(f.shorts[0].id, "ccccccccccc");
    }

    #[test]
    fn time_parsing() {
        assert_eq!(parse_time("0:00"), Some(0));
        assert_eq!(parse_time("3:40"), Some(220));
        assert_eq!(parse_time("1:02:15"), Some(3735));
        assert_eq!(parse_time("12"), None);
        assert_eq!(parse_time("a:10"), None);
        assert_eq!(parse_time("1:2:3:4"), None);
    }

    #[test]
    fn chapters_from_description() {
        let d = "Intro text\n0:00 Intro\n3:40 - Files and pages\n(10:12) Pages and cells\nThe write-ahead log 16:30\nnot a chapter 5:00\nsee 99:99";
        let c = parse_chapters(d);
        let got: Vec<(u64, &str)> = c.iter().map(|c| (c.start, c.title.as_str())).collect();
        assert_eq!(
            got,
            vec![
                (0, "Intro"),
                (220, "Files and pages"),
                (612, "Pages and cells"),
                (990, "The write-ahead log")
            ]
        );
        assert!(parse_chapters("3:00 late start\n4:00 more").is_empty());
        assert!(parse_chapters("0:00 only one").is_empty());
    }

    fn src(list: &[(&str, u64, u64)]) -> Value {
        Value::Array(
            list.iter()
                .map(|(u, w, h)| serde_json::json!({"url": u, "width": w, "height": h}))
                .collect(),
        )
    }

    #[test]
    fn card_thumbnails_are_16_9_and_sized_to_the_cell() {
        let l = src(&[
            ("https://i.ytimg.com/vi/abcdefghijk/hqdefault.jpg", 480, 360),
            ("https://i.ytimg.com/vi/abcdefghijk/sddefault.jpg", 640, 480),
            ("https://i.ytimg.com/vi/abcdefghijk/hq720_a.jpg", 360, 202),
            ("https://i.ytimg.com/vi/abcdefghijk/hq720_b.jpg", 720, 404),
            (
                "https://i.ytimg.com/vi/abcdefghijk/maxresdefault.jpg",
                1280,
                720,
            ),
        ]);
        // Only small card crops (videoCardRenderer): mqdefault's 320 px beats them.
        let crops = src(&[
            ("https://i.ytimg.com/vi/abcdefghijk/c168.jpg", 168, 94),
            ("https://i.ytimg.com/vi/abcdefghijk/c196.jpg", 196, 110),
        ]);
        assert!(
            card_thumb(&crops, "abcdefghijk", GRID_THUMB_W)
                .unwrap()
                .ends_with("/mqdefault.jpg")
        );
        let t = |w| card_thumb(&l, "abcdefghijk", w).unwrap();
        // Small cells: the always-present 320×180 image, never a 4:3 one.
        assert!(t(300).ends_with("/mqdefault.jpg"));
        assert!(t(UP_NEXT_THUMB_W).ends_with("/hq720_a.jpg"));
        assert!(t(GRID_THUMB_W).ends_with("/hq720_b.jpg"));
        // maxres only when the cell needs it.
        assert!(t(1000).ends_with("/maxresdefault.jpg"));
        // Only 4:3 images: fall back to mqdefault instead of a letterboxed sddefault.
        let four_three = src(&[("https://i.ytimg.com/vi/abcdefghijk/sddefault.jpg", 640, 480)]);
        assert!(
            card_thumb(&four_three, "abcdefghijk", 720)
                .unwrap()
                .ends_with("/mqdefault.jpg")
        );
    }

    #[test]
    fn avatars_are_the_smallest_at_twice_the_display_size() {
        let l = src(&[
            ("https://yt3.ggpht.com/a=s48", 48, 48),
            ("https://yt3.ggpht.com/a=s88", 88, 88),
            ("https://yt3.ggpht.com/a=s176", 176, 176),
            ("https://yt3.ggpht.com/a=s900", 900, 900),
        ]);
        let a = |w| pick_image(&l, w, false).unwrap();
        assert_eq!(a(CARD_AVATAR_W), "https://yt3.ggpht.com/a=s88");
        assert_eq!(a(ROW_AVATAR_W), "https://yt3.ggpht.com/a=s88");
        assert_eq!(a(BIG_AVATAR_W), "https://yt3.ggpht.com/a=s900");
        // None big enough: the largest there is.
        assert_eq!(a(4000), "https://yt3.ggpht.com/a=s900");
        assert_eq!(
            pick_image(&src(&[("//yt3.ggpht.com/b", 68, 68)]), 72, false).as_deref(),
            Some("https://yt3.ggpht.com/b")
        );
    }

    #[test]
    fn view_model_text() {
        assert_eq!(
            text(&serde_json::json!({"content": "x"})).as_deref(),
            Some("x")
        );
        assert_eq!(
            text(&serde_json::json!({"runs": [{"text": "a"}, {"text": "b"}]})).as_deref(),
            Some("ab")
        );
        assert_eq!(text(&Value::Null), None);
    }

    /// Every parser reads the same from the pruned tree as from the full one.
    #[test]
    fn pruned_tree_parses_the_same() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/yt");
        for name in [
            "browse_topic_news.json",
            "browse_channel_videos.json",
            "search_web_full.json",
            "search_shorts.json",
            "next_watch.json",
            "next_comments.json",
        ] {
            let raw = std::fs::read(dir.join(name)).unwrap();
            let full: Value = serde_json::from_slice(&raw).unwrap();
            let pruned = parse_pruned(&raw).unwrap();
            assert_eq!(parse_feed(&pruned), parse_feed(&full), "{name}");
            assert_eq!(parse_watch("x", &pruned), parse_watch("x", &full), "{name}");
            assert_eq!(parse_comments(&pruned), parse_comments(&full), "{name}");
            assert_eq!(
                parse_channel("x", &pruned),
                parse_channel("x", &full),
                "{name}"
            );
        }
        let v = parse_pruned(
            br#"{"trackingParams":"t","a":[1,-2,0.5,true,null,{"accessibility":{}}]}"#,
        );
        assert_eq!(
            v.unwrap(),
            serde_json::json!({"a": [1, -2, 0.5, true, null, {}]})
        );
        assert!(parse_pruned(b"{} x").is_err());
        assert!(stream_feed(b"{} x").is_err());
    }

    #[test]
    fn age_gated_search_promo_populates_notice() {
        let body = br#"{
            "contents": {
                "twoColumnSearchResultsRenderer": {
                    "primaryContents": {
                        "sectionListRenderer": {
                            "contents": [{
                                "itemSectionRenderer": {
                                    "contents": [{
                                        "backgroundPromoRenderer": {
                                            "title": { "runs": [{ "text": "Confirm your age" }] },
                                            "bodyText": { "runs": [{ "text": "These results may be inappropriate for some users." }] }
                                        }
                                    }]
                                }
                            }]
                        }
                    }
                }
            }
        }"#;
        let streamed = parse_feed_bytes(body).unwrap();
        let val: Value = serde_json::from_slice(body).unwrap();
        let walked = parse_feed(&val);
        assert_eq!(streamed, walked);
        assert!(streamed.videos.is_empty());
        assert_eq!(
            streamed.notice.as_deref(),
            Some("YouTube requires sign-in to confirm your age for this search.")
        );
    }
}
