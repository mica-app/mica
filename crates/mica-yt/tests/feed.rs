//! Feed parsers against WEB responses recorded on 2026-12-06 and scrubbed with
//! `fixtures/yt/scrub.py` (no visitor ids, tracking data, signed URLs or real tokens).

use mica_yt::YtError;
use mica_yt::feed::{
    Feed, MAX_DEPTH, parse_channel, parse_comments, parse_feed, parse_feed_bytes, parse_watch,
};
use serde_json::{Value, json};
use std::path::PathBuf;

fn json(name: &str) -> Value {
    let p = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/yt")
        .join(name);
    let s = std::fs::read_to_string(&p).unwrap_or_else(|e| panic!("{}: {e}", p.display()));
    serde_json::from_str(&s).unwrap()
}

fn assert_valid_id(id: &str) {
    assert!(
        id.len() == 11
            && id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_'),
        "{id}"
    );
}

#[test]
fn topic_channel_feed_has_video_renderers() {
    let f = parse_feed(&json("browse_topic_news.json"));
    assert!(f.videos.len() >= 8, "{}", f.videos.len());
    for v in &f.videos {
        assert_valid_id(&v.id);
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
        assert_valid_id(&v.id);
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
    // Every related video gets a thumbnail on the image host, even when the response only
    // lists 4:3 images (the parser then falls back to the 16:9 `mqdefault`).
    for v in &w.related {
        let t = v.thumbnail.as_deref().unwrap_or_default();
        assert!(t.starts_with("https://i.ytimg.com/vi/"), "{v:?}");
    }
}

#[test]
fn shorts_lockups_are_parsed() {
    let f = parse_feed(&json("search_shorts.json"));
    assert!(!f.shorts.is_empty());
    for s in &f.shorts {
        assert_valid_id(&s.id);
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

fn renderer(id: &str) -> Value {
    json!({"videoRenderer": {"videoId": id, "title": {"simpleText": id}}})
}

#[test]
fn hostile_input_yields_empty_results_not_panics() {
    for v in [
        json!({}),
        json!([]),
        json!(null),
        json!([{}, {"videoRenderer": {}}, {"lockupViewModel": {}}]),
    ] {
        assert_eq!(parse_feed(&v), Feed::default());
        assert!(parse_comments(&v).comments.is_empty());
        let _ = parse_watch("aaaaaaaaaaa", &v);
        let _ = parse_channel("UCaaaaaaaaaaaaaaaaaaaaaa", &v);
    }
}

#[test]
fn hostile_sizes_and_ids_are_rejected() {
    let v = json!([
        {"videoRenderer": {"videoId": "a/../b?c=d", "title": {"simpleText": "x"}}},
        {"videoRenderer": {"videoId": "aaaaaaaaaaa", "title": {"simpleText": "ok"},
            "thumbnail": {"thumbnails": [
                {"url": "https://i.ytimg.com/vi/aaaaaaaaaaa/x.jpg", "width": u64::MAX, "height": u64::MAX}]}}},
    ]);
    let f = parse_feed(&v);
    assert_eq!(f.videos.len(), 1);
    assert_eq!(
        f.videos[0].thumbnail.as_deref(),
        Some("https://i.ytimg.com/vi/aaaaaaaaaaa/mqdefault.jpg")
    );
}

#[test]
fn duplicates_across_the_tree_keep_the_first() {
    let v = json!({"a": [renderer("aaaaaaaaaaa")], "b": [renderer("bbbbbbbbbbb"), renderer("aaaaaaaaaaa")]});
    let ids: Vec<String> = parse_feed(&v).videos.into_iter().map(|v| v.id).collect();
    assert_eq!(ids, ["aaaaaaaaaaa", "bbbbbbbbbbb"]);
}

#[test]
fn next_page_token_is_the_last_item_of_the_list() {
    let cont = |t: &str| json!({"continuationItemRenderer": {"continuationEndpoint": {"continuationCommand": {"token": t}}}});
    let v = json!({"z": [renderer("aaaaaaaaaaa"), cont("TOKEN_real")], "a": {"inner": [cont("TOKEN_inner"), renderer("bbbbbbbbbbb")]}});
    assert_eq!(parse_feed(&v).continuation.as_deref(), Some("TOKEN_real"));
}

#[test]
fn comments_keep_thread_order() {
    let thread = |id: &str| json!({"commentThreadRenderer": {"commentViewModel": {"commentViewModel": {"commentId": id}}}});
    let payload =
        |id: &str| json!({"payload": {"commentEntityPayload": {"properties": {"commentId": id}}}});
    let v = json!({
        "contents": [thread("b"), thread("a")],
        "frameworkUpdates": {"entityBatchUpdate": {"mutations": [payload("a"), payload("b")]}},
    });
    let ids: Vec<String> = parse_comments(&v)
        .comments
        .into_iter()
        .map(|c| c.id)
        .collect();
    assert_eq!(ids, ["b", "a"]);
}

/// serde_json refuses documents nested deeper than 128 levels, which bounds the recursion
/// of every parser here. The parsers must handle the deepest value it accepts.
#[test]
fn nesting_limit_of_serde_json_bounds_the_parsers() {
    let nest = |n: usize| format!("{}{}", "[".repeat(n), "]".repeat(n));
    let deep: Value = serde_json::from_str(&nest(127)).unwrap();
    assert_eq!(parse_feed(&deep), Feed::default());
    assert!(parse_comments(&deep).comments.is_empty());
    assert!(serde_json::from_str::<Value>(&nest(129)).is_err());
}

fn bytes(name: &str) -> Vec<u8> {
    let p = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/yt")
        .join(name);
    std::fs::read(&p).unwrap_or_else(|e| panic!("{}: {e}", p.display()))
}

/// The streaming parser finds what the tree parser finds, in the same order.
#[test]
fn streamed_feed_matches_the_tree_parser() {
    for name in [
        "browse_topic_news.json",
        "browse_topic_gaming.json",
        "browse_channel_videos.json",
        "search_web.json",
        "search_web_full.json",
        "search_shorts.json",
        "next_watch.json",
    ] {
        let streamed = parse_feed_bytes(&bytes(name)).unwrap();
        assert_eq!(streamed, parse_feed(&json(name)), "{name}");
    }
    let cont = |t: &str| json!({"continuationItemRenderer": {"continuationEndpoint": {"continuationCommand": {"token": t}}}});
    for v in [
        json!({}),
        json!([]),
        json!(null),
        json!([{}, {"videoRenderer": {}}, {"lockupViewModel": {}}]),
        json!({"a": [renderer("aaaaaaaaaaa")], "b": [renderer("bbbbbbbbbbb"), renderer("aaaaaaaaaaa")]}),
        json!({"a": {"inner": [cont("TOKEN_inner"), renderer("bbbbbbbbbbb")]}, "z": [renderer("aaaaaaaaaaa"), cont("TOKEN_real")]}),
        json!({"z": [renderer("aaaaaaaaaaa"), cont("TOKEN_real")], "a": [[renderer("bbbbbbbbbbb"), cont("TOKEN_inner")]]}),
    ] {
        let streamed = parse_feed_bytes(v.to_string().as_bytes()).unwrap();
        assert_eq!(streamed, parse_feed(&v), "{v}");
    }
}

#[test]
fn streamed_feed_rejects_bad_json_and_deep_nesting() {
    let nest = |n: usize| format!("{}{}", "[".repeat(n), "]".repeat(n));
    assert_eq!(
        parse_feed_bytes(nest(MAX_DEPTH).as_bytes()),
        Ok(Feed::default())
    );
    assert_eq!(
        parse_feed_bytes(nest(MAX_DEPTH + 1).as_bytes()),
        Err(YtError::TooDeep)
    );
    assert_eq!(
        parse_feed_bytes(nest(127).as_bytes()),
        Err(YtError::TooDeep)
    );
    // Inside an item renderer too, where the item is built as a tree.
    let deep_item = format!(
        r#"{{"videoRenderer": {{"videoId": "aaaaaaaaaaa", "x": {}1{}}}}}"#,
        "[".repeat(100),
        "]".repeat(100)
    );
    assert_eq!(
        parse_feed_bytes(deep_item.as_bytes()),
        Err(YtError::TooDeep)
    );
    assert!(parse_feed_bytes(b"{\"contents\": [").is_err());
    assert!(parse_feed_bytes(b"").is_err());
}

/// The app parses on tokio blocking threads with 256 KiB stacks (plan §3), in debug
/// builds too: the deepest accepted body fits, and deeper ones are refused, not overflowed.
#[test]
fn streamed_feed_handles_the_deepest_body_on_a_small_stack() {
    let deep = |n: usize| format!("{}1{}", "{\"a\":".repeat(n), "}".repeat(n));
    let item = |n: usize| {
        format!(
            r#"{{"videoRenderer": {{"videoId": "aaaaaaaaaaa", "x": {}1{}}}}}"#,
            "[".repeat(n),
            "]".repeat(n)
        )
    };
    std::thread::Builder::new()
        .stack_size(256 * 1024)
        .spawn(move || {
            assert!(parse_feed_bytes(deep(MAX_DEPTH).as_bytes()).is_ok());
            assert!(parse_feed_bytes(item(MAX_DEPTH - 2).as_bytes()).is_ok());
            for body in [
                deep(127),
                format!("{}{}", "[".repeat(127), "]".repeat(127)),
                item(120),
            ] {
                assert_eq!(parse_feed_bytes(body.as_bytes()), Err(YtError::TooDeep));
            }
        })
        .unwrap()
        .join()
        .unwrap();
}

/// Topic channels such as Gaming list `videoCardRenderer` cards: views and age share one
/// "89M views · 1 month ago" line, and the thumbnails are small crops.
#[test]
fn gaming_topic_video_cards() {
    let f = parse_feed(&json("browse_topic_gaming.json"));
    assert!(f.videos.len() >= 8, "{}", f.videos.len());
    for v in &f.videos {
        assert_eq!(v.id.len(), 11, "{v:?}");
        assert!(!v.title.is_empty() && !v.channel.is_empty(), "{v:?}");
        assert!(
            v.channel_id.as_deref().is_some_and(|c| c.starts_with("UC")),
            "{v:?}"
        );
        assert!(
            v.views.as_deref().is_some_and(|s| s.ends_with(" views")),
            "{v:?}"
        );
        assert!(
            v.published.as_deref().is_some_and(|s| s.ends_with(" ago")),
            "{v:?}"
        );
        let t = v.thumbnail.as_deref().unwrap_or("");
        assert!(
            t.starts_with(&format!("https://i.ytimg.com/vi/{}/", v.id)),
            "{t}"
        );
    }
    assert!(f.videos.iter().any(|v| v.length.is_some()));
}

/// Raw bodies are not key-sorted: the next-page token is that of the list read last in
/// the document, and items keep document order.
#[test]
fn streamed_feed_follows_document_order() {
    let body = br#"{"z": [{"videoRenderer": {"videoId": "zzzzzzzzzzz"}},
        {"continuationItemRenderer": {"continuationEndpoint": {"continuationCommand": {"token": "TOKEN_z"}}}}],
      "a": [{"videoRenderer": {"videoId": "aaaaaaaaaaa"}},
        {"continuationItemRenderer": {"continuationEndpoint": {"continuationCommand": {"token": "TOKEN_a"}}}}]}"#;
    let f = parse_feed_bytes(body).unwrap();
    let ids: Vec<&str> = f.videos.iter().map(|v| v.id.as_str()).collect();
    assert_eq!(ids, ["zzzzzzzzzzz", "aaaaaaaaaaa"]);
    assert_eq!(f.continuation.as_deref(), Some("TOKEN_a"));
}
