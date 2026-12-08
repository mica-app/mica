//! Parsers for WEB `browse`, `search` and `next` responses: video lists, the watch page,
//! comments and channel pages. YouTube mixes old renderers (`videoRenderer`) and new view
//! models (`lockupViewModel`, `shortsLockupViewModel`, comment entity payloads) in the same
//! responses, so every list is collected by walking the tree for any known item shape.

use serde::Serialize;
use serde_json::Value;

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
    pub continuation: Option<String>,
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

/// `simpleText`, `runs` or view-model `content` text.
fn text(p: &Value) -> Option<String> {
    if let Some(s) = p["simpleText"].as_str().or_else(|| p["content"].as_str()) {
        return Some(s.into());
    }
    let runs = p["runs"].as_array()?;
    let s: String = runs.iter().filter_map(|x| x["text"].as_str()).collect();
    (!s.is_empty()).then_some(s)
}

/// The best image of a `thumbnails` / `sources` list: the smallest at least 640 wide,
/// else the largest. Thumbnails are shown at most ~400 px wide (2x on Retina).
fn best_image(list: &Value) -> Option<String> {
    let a = list.as_array()?;
    let w = |t: &Value| t["width"].as_u64().unwrap_or(0);
    a.iter()
        .filter(|t| w(t) >= 640)
        .min_by_key(|t| w(t))
        .or_else(|| a.iter().max_by_key(|t| w(t)))
        .and_then(|t| t["url"].as_str())
        .map(absolute)
}

/// Avatars come as `//yt3.ggpht.com/...` in some renderers.
fn absolute(u: &str) -> String {
    match u.strip_prefix("//") {
        Some(r) => format!("https://{r}"),
        None => u.into(),
    }
}

fn smallest_image(list: &Value) -> Option<String> {
    list.as_array()?
        .iter()
        .filter(|t| t["url"].is_string())
        .find(|t| t["width"].as_u64().unwrap_or(88) >= 68)
        .or_else(|| list.as_array()?.first())
        .and_then(|t| t["url"].as_str())
        .map(absolute)
}

/// First value of `key` anywhere under `v` (depth-first, document order).
fn find<'a>(v: &'a Value, key: &str) -> Option<&'a Value> {
    match v {
        Value::Object(m) => m.get(key).or_else(|| m.values().find_map(|x| find(x, key))),
        Value::Array(a) => a.iter().find_map(|x| find(x, key)),
        _ => None,
    }
}

/// First channel id (`UC…`) of a `browseEndpoint` under `v`.
fn channel_id_in(v: &Value) -> Option<String> {
    match v {
        Value::Object(m) => m
            .get("browseEndpoint")
            .and_then(|b| b["browseId"].as_str())
            .filter(|id| id.starts_with("UC"))
            .map(Into::into)
            .or_else(|| m.values().find_map(channel_id_in)),
        Value::Array(a) => a.iter().find_map(channel_id_in),
        _ => None,
    }
}

fn is_views(s: &str) -> bool {
    s.contains("view") || s.contains("watching") || s == "No views"
}

fn is_age(s: &str) -> bool {
    s.contains(" ago") || s.starts_with("Streamed") || s.starts_with("Premiere")
}

fn video_renderer(r: &Value, id: &str) -> VideoItem {
    let live = r["badges"].as_array().is_some_and(|a| {
        a.iter()
            .any(|b| b["metadataBadgeRenderer"]["style"] == "BADGE_STYLE_TYPE_LIVE_NOW")
    }) || r["thumbnailOverlays"].as_array().is_some_and(|a| {
        a.iter()
            .any(|o| o["thumbnailOverlayTimeStatusRenderer"]["style"] == "LIVE")
    });
    let byline = ["longBylineText", "ownerText", "shortBylineText"]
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
    let short = r["navigationEndpoint"]["reelWatchEndpoint"].is_object()
        || r["thumbnailOverlays"].as_array().is_some_and(|a| {
            a.iter()
                .any(|o| o["thumbnailOverlayTimeStatusRenderer"]["style"] == "SHORTS")
        });
    VideoItem {
        id: id.into(),
        title: text(&r["title"]).unwrap_or_default(),
        channel: text(byline).unwrap_or_default(),
        channel_id: channel_id_in(byline),
        avatar: smallest_image(
            &r["channelThumbnailSupportedRenderers"]["channelThumbnailWithLinkRenderer"]
                ["thumbnail"]["thumbnails"],
        )
        .or_else(|| smallest_image(&r["channelThumbnail"]["thumbnails"])),
        length: if live || short { None } else { length },
        views: text(&r["shortViewCountText"]).or_else(|| text(&r["viewCountText"])),
        published: text(&r["publishedTimeText"]),
        thumbnail: best_image(&r["thumbnail"]["thumbnails"]),
        live,
        short,
    }
}

fn lockup(l: &Value) -> Option<VideoItem> {
    if l["contentType"] != "LOCKUP_CONTENT_TYPE_VIDEO" {
        return None;
    }
    let id = l["contentId"].as_str()?;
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
            } else if label.contains("watching") {
                format!("{t} watching")
            } else if label.contains("view") {
                format!("{t} views")
            } else {
                t
            })
        })
        .collect();
    let badge = find(&l["contentImage"], "thumbnailBadgeViewModel")
        .and_then(|b| b["text"].as_str())
        .map(String::from);
    let live = badge.as_deref() == Some("LIVE") || parts.iter().any(|p| p.contains("watching"));
    let avatar =
        find(&md["image"], "avatarViewModel").and_then(|a| smallest_image(&a["image"]["sources"]));
    Some(VideoItem {
        id: id.into(),
        title: text(&md["title"]).unwrap_or_default(),
        channel: parts
            .iter()
            .find(|p| !is_views(p) && !is_age(p))
            .cloned()
            .unwrap_or_default(),
        channel_id: channel_id_in(&md["metadata"]).or_else(|| channel_id_in(&md["image"])),
        avatar,
        length: badge.filter(|b| b.contains(':')),
        views: parts.iter().find(|p| is_views(p)).cloned(),
        published: parts.iter().find(|p| is_age(p)).cloned(),
        thumbnail: best_image(&l["contentImage"]["thumbnailViewModel"]["image"]["sources"]),
        live,
        short: false,
    })
}

fn short_lockup(s: &Value) -> Option<VideoItem> {
    let id = find(s, "reelWatchEndpoint")
        .and_then(|r| r["videoId"].as_str())
        .or_else(|| s["entityId"].as_str()?.rsplit('-').next())?;
    Some(VideoItem {
        id: id.into(),
        title: text(&s["overlayMetadata"]["primaryText"]).unwrap_or_default(),
        views: text(&s["overlayMetadata"]["secondaryText"]),
        thumbnail: best_image(&s["thumbnail"]["sources"]).or_else(|| {
            best_image(&s["thumbnailViewModel"]["thumbnailViewModel"]["image"]["sources"])
        }),
        short: true,
        ..VideoItem::default()
    })
}

fn reel_item(r: &Value) -> Option<VideoItem> {
    Some(VideoItem {
        id: r["videoId"].as_str()?.into(),
        title: text(&r["headline"]).unwrap_or_default(),
        views: text(&r["viewCountText"]),
        thumbnail: best_image(&r["thumbnail"]["thumbnails"]),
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
        id: r["channelId"].as_str()?.into(),
        title: text(&r["title"]).unwrap_or_default(),
        avatar: best_image(&r["thumbnail"]["thumbnails"]),
        handle,
        subscribers,
        description: text(&r["descriptionSnippet"]),
    })
}

fn token_of(c: &Value) -> Option<String> {
    find(c, "continuationCommand")
        .and_then(|c| c["token"].as_str())
        .or_else(|| c["continuationEndpoint"]["continuationCommand"]["token"].as_str())
        .map(Into::into)
}

/// Collect every known item under `v` into a feed. Comment threads and end screens are
/// skipped: their continuations are not the list's next page.
pub fn parse_feed(v: &Value) -> Feed {
    let mut f = Feed::default();
    collect(v, &mut f);
    let mut seen = std::collections::HashSet::new();
    f.videos.retain(|x| seen.insert(x.id.clone()));
    f.shorts.retain(|x| seen.insert(x.id.clone()));
    f
}

fn collect(v: &Value, f: &mut Feed) {
    match v {
        Value::Object(m) => {
            for (k, x) in m {
                match k.as_str() {
                    "videoRenderer"
                    | "compactVideoRenderer"
                    | "gridVideoRenderer"
                    | "playlistVideoRenderer" => {
                        if let Some(id) = x["videoId"].as_str() {
                            let item = video_renderer(x, id);
                            if item.short {
                                f.shorts.push(item);
                            } else {
                                f.videos.push(item);
                            }
                        }
                    }
                    "lockupViewModel" => f.videos.extend(lockup(x)),
                    "shortsLockupViewModel" => f.shorts.extend(short_lockup(x)),
                    "reelItemRenderer" => f.shorts.extend(reel_item(x)),
                    "channelRenderer" => f.channels.extend(channel_renderer(x)),
                    "continuationItemRenderer" => {
                        if let Some(t) = token_of(x) {
                            f.continuation = Some(t);
                        }
                    }
                    "commentThreadRenderer"
                    | "endScreenVideoRenderer"
                    | "playerOverlays"
                    | "frameworkUpdates"
                    | "topbar" => {}
                    _ => collect(x, f),
                }
            }
        }
        Value::Array(a) => a.iter().for_each(|x| collect(x, f)),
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
        out.push(Chapter { start: t, title });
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
    let description = text(&secondary["attributedDescription"])
        .or_else(|| text(&secondary["description"]))
        .unwrap_or_default();
    let likes = find(primary, "likeButtonViewModel")
        .and_then(|l| find(l, "buttonViewModel"))
        .and_then(|b| b["title"].as_str())
        .filter(|t| t.chars().any(|c| c.is_ascii_digit()))
        .map(String::from);
    let comments_token = find_section(&results["results"], "comment-item-section")
        .and_then(|s| token_of(&s["contents"][0]["continuationItemRenderer"]));
    let related = parse_feed(&results["secondaryResults"]);
    let vc = &primary["viewCount"]["videoViewCountRenderer"];
    WatchPage {
        id: id.into(),
        title: text(&primary["title"]).unwrap_or_default(),
        views: text(&vc["viewCount"]).or_else(|| text(&vc["shortViewCount"])),
        published: text(&primary["relativeDateText"]),
        date: text(&primary["dateText"]),
        channel: text(&owner["title"]).unwrap_or_default(),
        channel_id: channel_id_in(&owner["title"]).or_else(|| channel_id_in(owner)),
        avatar: smallest_image(&owner["thumbnail"]["thumbnails"]),
        subscribers: text(&owner["subscriberCountText"]),
        likes,
        chapters: parse_chapters(&description),
        description,
        related: related.videos,
        related_continuation: related.continuation,
        comments_token,
    }
}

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

/// One page of comments from a `next` continuation response.
pub fn parse_comments(v: &Value) -> CommentPage {
    let mut page = CommentPage::default();
    // Thread renderers carry the reply tokens; the text lives in entity payloads.
    let mut replies = std::collections::HashMap::new();
    let mut threads = vec![];
    walk_comments(v, &mut threads, &mut page);
    for t in threads {
        let cvm = &t["commentViewModel"]["commentViewModel"];
        if let Some(id) = cvm["commentId"].as_str() {
            replies.insert(
                id.to_string(),
                token_of(&t["replies"]["commentRepliesRenderer"]),
            );
        }
    }
    let muts = v["frameworkUpdates"]["entityBatchUpdate"]["mutations"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    for m in muts {
        let p = &m["payload"]["commentEntityPayload"];
        let Some(id) = p["properties"]["commentId"].as_str() else {
            continue;
        };
        let tb = &p["toolbar"];
        page.comments.push(Comment {
            id: id.into(),
            author: p["author"]["displayName"].as_str().unwrap_or("").into(),
            author_id: p["author"]["channelId"].as_str().map(Into::into),
            avatar: p["author"]["avatarThumbnailUrl"].as_str().map(absolute),
            text: p["properties"]["content"]["content"]
                .as_str()
                .unwrap_or("")
                .into(),
            published: p["properties"]["publishedTime"]
                .as_str()
                .unwrap_or("")
                .into(),
            likes: tb["likeCountNotliked"]
                .as_str()
                .filter(|s| !s.trim().is_empty())
                .map(|s| s.trim().into()),
            reply_count: tb["replyCount"]
                .as_str()
                .filter(|s| !s.is_empty() && *s != "0")
                .map(Into::into),
            replies_token: replies.get(id).cloned().flatten(),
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
                    "continuationItemRenderer" => {
                        if let Some(t) = token_of(x) {
                            page.continuation = Some(t);
                        }
                    }
                    "frameworkUpdates" => {}
                    _ => walk_comments(x, threads, page),
                }
            }
        }
        Value::Array(a) => a.iter().for_each(|x| walk_comments(x, threads, page)),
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
    let tabs = v["contents"]["twoColumnBrowseResultsRenderer"]["tabs"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|t| {
            let r = &t["tabRenderer"];
            Some(ChannelTab {
                title: r["title"].as_str()?.into(),
                params: r["endpoint"]["browseEndpoint"]["params"].as_str()?.into(),
            })
        })
        .collect();
    // Only the selected tab's content: other tabs are empty placeholders.
    let selected = v["contents"]["twoColumnBrowseResultsRenderer"]["tabs"]
        .as_array()
        .and_then(|a| a.iter().find(|t| t["tabRenderer"]["selected"] == true))
        .unwrap_or(&Value::Null);
    let mut feed = parse_feed(selected);
    // Continuation pages arrive as `onResponseReceivedActions`.
    if selected.is_null() {
        feed = parse_feed(&v["onResponseReceivedActions"]);
    }
    ChannelPage {
        id: meta["externalId"].as_str().unwrap_or(id).into(),
        title: meta["title"]
            .as_str()
            .map(Into::into)
            .or_else(|| text(&ph["title"]["dynamicTextViewModel"]["text"]))
            .unwrap_or_default(),
        handle: parts.iter().find(|p| p.starts_with('@')).cloned(),
        avatar: smallest_image(&meta["avatar"]["thumbnails"])
            .or_else(|| smallest_image(&c4["avatar"]["thumbnails"])),
        banner: find(&ph["banner"], "sources")
            .and_then(best_image)
            .or_else(|| best_image(&c4["banner"]["thumbnails"])),
        subscribers: parts
            .iter()
            .find(|p| p.contains("subscriber"))
            .cloned()
            .or_else(|| text(&c4["subscriberCountText"])),
        video_count: parts.iter().find(|p| p.contains("video")).cloned(),
        description: meta["description"].as_str().unwrap_or("").into(),
        tabs,
        feed,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
