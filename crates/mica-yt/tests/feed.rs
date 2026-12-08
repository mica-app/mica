//! Feed parsers against WEB responses recorded on 2026-12-06 and scrubbed with
//! `fixtures/yt/scrub.py` (no visitor ids, tracking data, signed URLs or real tokens).

use mica_yt::feed::{parse_channel, parse_comments, parse_feed, parse_watch};
use serde_json::Value;
use std::path::PathBuf;

fn json(name: &str) -> Value {
    let p = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/yt")
        .join(name);
    let s = std::fs::read_to_string(&p).unwrap_or_else(|e| panic!("{}: {e}", p.display()));
    serde_json::from_str(&s).unwrap()
}

#[test]
fn topic_channel_feed_has_video_renderers() {
    let f = parse_feed(&json("browse_topic_news.json"));
    assert!(f.videos.len() >= 8, "{}", f.videos.len());
    for v in &f.videos {
        assert_eq!(v.id.len(), 11, "{v:?}");
        assert!(!v.title.is_empty(), "{v:?}");
        assert!(!v.channel.is_empty(), "{v:?}");
        assert!(
            v.channel_id.as_deref().is_some_and(|c| c.starts_with("UC")),
            "{v:?}"
        );
        assert!(
            v.thumbnail
                .as_deref()
                .is_some_and(|t| t.starts_with("https://i.ytimg.com/"))
        );
        assert!(!v.short);
    }
    assert!(f.videos.iter().any(|v| v.published.is_some()));
    assert!(f.videos.iter().any(|v| v.length.is_some() || v.live));
}

#[test]
fn search_has_videos_and_a_channel() {
    let f = parse_feed(&json("search_web_full.json"));
    assert!(f.videos.len() >= 10);
    let c = &f.channels[0];
    assert!(c.id.starts_with("UC"));
    assert_eq!(c.title, "Fireship");
    assert!(
        c.handle.as_deref().is_some_and(|h| h.starts_with('@')),
        "{c:?}"
    );
    assert!(
        c.subscribers
            .as_deref()
            .is_some_and(|s| s.contains("subscriber")),
        "{c:?}"
    );
    assert!(
        f.continuation
            .as_deref()
            .is_some_and(|t| t.starts_with("TOKEN_"))
    );
    let v = &f.videos[0];
    assert!(
        v.views.as_deref().is_some_and(|s| s.contains("view")),
        "{v:?}"
    );
    assert!(v.length.is_some(), "{v:?}");
}

#[test]
fn watch_page_from_next() {
    let w = parse_watch("dQw4w9WgXcQ", &json("next_watch.json"));
    assert!(w.title.starts_with("Rick Astley - Never Gonna Give You Up"));
    assert_eq!(w.channel, "Rick Astley");
    assert_eq!(w.channel_id.as_deref(), Some("UCuAXFkgsw1L7xaCfnd5JJOw"));
    assert!(
        w.subscribers
            .as_deref()
            .is_some_and(|s| s.ends_with("subscribers"))
    );
    assert!(
        w.views.as_deref().is_some_and(|s| s.contains("view")),
        "{:?}",
        w.views
    );
    assert!(w.likes.is_some(), "likes");
    assert_eq!(w.date.as_deref(), Some("Oct 25, 2009"));
    assert!(w.description.contains("Never Gonna Give You Up"));
    assert!(
        w.avatar
            .as_deref()
            .is_some_and(|a| a.starts_with("https://yt3."))
    );
    assert!(
        w.comments_token
            .as_deref()
            .is_some_and(|t| t.starts_with("TOKEN_"))
    );
    // Related videos are lockup view models.
    assert!(w.related.len() >= 5, "{}", w.related.len());
    for v in &w.related {
        assert_eq!(v.id.len(), 11);
        assert!(!v.title.is_empty() && !v.channel.is_empty(), "{v:?}");
        assert!(v.views.is_some() || v.live, "{v:?}");
        // Compact cards give a bare "1.6B"; the parser names it from the a11y label.
        assert!(
            v.views
                .as_deref()
                .is_none_or(|s| s.contains("view") || s.contains("watching")),
            "{v:?}"
        );
    }
    assert!(w.related.iter().any(|v| v.length.is_some()));
    // G-5: Up next lists `hqdefault.jpg?sqp=…` at 168×94 and 336×188 (the signed query
    // crops it to 16:9; the fixture keeps only the path). The 336 px one fits a 168 px cell.
    assert!(w.related.iter().all(|v| v.thumbnail.is_some()));
}

#[test]
fn shorts_lockups_are_parsed() {
    let f = parse_feed(&json("search_shorts.json"));
    assert!(!f.shorts.is_empty());
    for s in &f.shorts {
        assert_eq!(s.id.len(), 11, "{s:?}");
        assert!(!s.title.is_empty());
        assert!(s.short);
    }
}

#[test]
fn comments_page() {
    let p = parse_comments(&json("next_comments.json"));
    assert!(p.count.as_deref().is_some_and(|c| c.contains("Comments")));
    assert!(p.comments.len() >= 5);
    let c = &p.comments[0];
    assert!(c.author.starts_with('@'));
    assert!(!c.text.is_empty());
    assert!(c.published.contains("ago"));
    assert!(c.likes.is_some());
    assert!(
        c.reply_count.is_some() && c.replies_token.is_some(),
        "{c:?}"
    );
    assert!(p.continuation.is_some());
    assert!(p.sort_newest.is_some() && p.sort_top.is_some());
}

#[test]
fn channel_videos_tab() {
    let c = parse_channel(
        "UCsBjURrPoezykLs9EqgamOA",
        &json("browse_channel_videos.json"),
    );
    assert_eq!(c.title, "Fireship");
    assert_eq!(c.handle.as_deref(), Some("@Fireship"));
    assert!(
        c.subscribers
            .as_deref()
            .is_some_and(|s| s.contains("subscriber"))
    );
    assert!(c.avatar.is_some());
    assert!(c.tabs.iter().any(|t| t.title == "Videos"));
    assert!(c.feed.videos.len() >= 5);
    assert!(
        c.feed.videos.iter().all(|v| v.published.is_some()),
        "{:?}",
        c.feed.videos
    );
}
