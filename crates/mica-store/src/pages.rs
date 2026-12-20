//! Stored pages and the RSS-fed subscriptions list.

use rusqlite::{OptionalExtension, params};

use crate::data::{VIDEO_COLS, collect, upsert_video, video_from};
use crate::now_ms as now_ms_pub;
use crate::{Result, Store, VideoRow};

/// Most items kept per page, most routes kept, and how long a page stays.
const PAGE_ITEMS: usize = 40;
const PAGE_ROUTES: i64 = 40;
const PAGE_DAYS: i64 = 7;
/// The most the database accepts for the spaces row.
const SPACES_MAX: usize = 65536;
const DAY_MS: i64 = 24 * 3600 * 1000;
/// Feed items older than this are dropped.
const FEED_DAYS: i64 = 90;
/// A channel is asked again after this long when all is well.
const RSS_EVERY_MS: i64 = 30 * 60 * 1000;
const RSS_BACKOFF_MAX_MS: i64 = 24 * 3600 * 1000;

/// One card of a stored page: just what a card shows, as text, so reading a page back
/// parses nothing from YouTube.
#[derive(Debug, Clone, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub struct PageItem {
    pub id: String,
    pub title: String,
    pub channel: String,
    pub channel_id: Option<String>,
    pub avatar: Option<String>,
    pub length: Option<String>,
    pub views: Option<String>,
    pub published: Option<String>,
    pub thumbnail: Option<String>,
    pub live: bool,
    pub short: bool,
}

/// A page as it was last stored.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredPage {
    pub items: Vec<PageItem>,
    /// Unix milliseconds.
    pub stored_at: i64,
}

/// A subscribed channel whose RSS file is due.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DueFeed {
    pub channel_id: String,
    pub etag: Option<String>,
    pub last_modified: Option<String>,
}

impl Store {
    /// Keep `items` (the first 40) as the stored page for `route`. Callers check
    /// `may_remember` first. Pages older than 7 days and all but the newest 40 routes go.
    pub fn page_put(&self, route: &str, items: &[PageItem]) -> Result<()> {
        if route.is_empty() || route.len() > 200 {
            return Err(crate::StoreError::InvalidInput("page route"));
        }
        let json = serde_json::to_string(&items[..items.len().min(PAGE_ITEMS)])
            .map_err(|_| crate::StoreError::InvalidInput("page items"))?;
        let route = route.to_owned();
        self.write(move |c| {
            let now = now_ms_pub();
            c.execute(
                "INSERT INTO page_store (route, items, stored_at) VALUES (?1, ?2, ?3)
                 ON CONFLICT(route) DO UPDATE SET items = excluded.items, stored_at = excluded.stored_at",
                params![route, json, now],
            )?;
            c.execute("DELETE FROM page_store WHERE stored_at < ?1", [now - PAGE_DAYS * DAY_MS])?;
            c.execute(
                "DELETE FROM page_store WHERE route NOT IN
                 (SELECT route FROM page_store ORDER BY stored_at DESC LIMIT ?1)",
                [PAGE_ROUTES],
            )?;
            Ok(())
        })
    }

    /// The stored page for `route`, if there is a fresh enough one.
    pub fn page_get(&self, route: &str) -> Result<Option<StoredPage>> {
        let route = route.to_owned();
        self.read(move |c| {
            let row: Option<(String, i64)> = c
                .query_row(
                    "SELECT items, stored_at FROM page_store WHERE route = ?1 AND stored_at >= ?2",
                    params![route, now_ms_pub() - PAGE_DAYS * DAY_MS],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()?;
            Ok(row.and_then(|(j, stored_at)| {
                serde_json::from_str(&j)
                    .ok()
                    .map(|items| StoredPage { items, stored_at })
            }))
        })
    }

    /// Store the open spaces (one row). Callers check `may_remember` first.
    pub fn spaces_put(&self, json: &str) -> Result<()> {
        if json.is_empty() || json.len() > SPACES_MAX {
            return Err(crate::StoreError::InvalidInput("spaces"));
        }
        let json = json.to_owned();
        self.write(move |c| {
            c.execute(
                "INSERT INTO space_state (id, json, saved_at) VALUES (1, ?1, ?2)
                 ON CONFLICT(id) DO UPDATE SET json = excluded.json, saved_at = excluded.saved_at",
                params![json, now_ms_pub()],
            )?;
            Ok(())
        })
    }

    pub fn spaces_get(&self) -> Result<Option<String>> {
        self.read(|c| {
            Ok(
                c.query_row("SELECT json FROM space_state WHERE id = 1", [], |r| {
                    r.get(0)
                })
                .optional()?,
            )
        })
    }

    pub fn spaces_clear(&self) -> Result<()> {
        self.write(|c| {
            c.execute("DELETE FROM space_state", [])?;
            Ok(())
        })
    }

    pub fn clear_pages(&self) -> Result<()> {
        self.write(|c| {
            c.execute("DELETE FROM page_store", [])?;
            Ok(())
        })
    }

    /// Subscribed channels whose RSS file is due at `now` (unix ms), oldest first.
    pub fn due_feeds(&self, now: i64, limit: i64) -> Result<Vec<DueFeed>> {
        self.read(move |c| {
            let mut s = c.prepare(
                "SELECT channel_id, etag, last_modified FROM subscription
                 WHERE deleted = 0 AND (next_rss_at IS NULL OR next_rss_at <= ?1)
                 ORDER BY coalesce(last_rss_at, 0) LIMIT ?2",
            )?;
            collect(s.query_map(params![now, limit.clamp(0, 1000)], |r| {
                Ok(DueFeed {
                    channel_id: r.get(0)?,
                    etag: r.get(1)?,
                    last_modified: r.get(2)?,
                })
            })?)
        })
    }

    /// Store one channel's RSS videos (no lengths: RSS has none, and an earlier known
    /// length is kept). New items are unseen, except on a channel's first fetch, where the
    /// whole backlog counts as seen. Returns the ids of the items that were new and unseen.
    pub fn put_rss(
        &self,
        channel_id: &str,
        videos: &[VideoRow],
        etag: Option<&str>,
        last_modified: Option<&str>,
    ) -> Result<Vec<String>> {
        let (ch, vs) = (channel_id.to_owned(), videos.to_vec());
        let (etag, lm) = (etag.map(String::from), last_modified.map(String::from));
        self.write(move |c| {
            let t = c.transaction()?;
            let now = now_ms_pub();
            let first: bool = t
                .query_row(
                    "SELECT last_rss_at IS NULL FROM subscription WHERE channel_id = ?1 AND deleted = 0",
                    [&ch],
                    |r| r.get(0),
                )
                .optional()?
                .unwrap_or(true);
            let mut new = Vec::new();
            for v in vs.iter().filter(|v| v.channel_id.as_deref() == Some(ch.as_str())) {
                upsert_video(&t, v, now)?;
                let known: bool = t.query_row(
                    "SELECT EXISTS (SELECT 1 FROM feed_item WHERE video_id = ?1)",
                    [&v.id],
                    |r| r.get(0),
                )?;
                t.execute(
                    "INSERT INTO feed_item (video_id, channel_id, published_at, seen) VALUES (?1, ?2, ?3, ?4)
                     ON CONFLICT(video_id) DO UPDATE SET published_at = excluded.published_at",
                    params![v.id, ch, v.published_at.unwrap_or(now), first],
                )?;
                if !known && !first {
                    new.push(v.id.clone());
                }
            }
            t.execute(
                "UPDATE subscription SET last_rss_at = ?2, next_rss_at = ?3, fail_count = 0,
                        etag = ?4, last_modified = ?5 WHERE channel_id = ?1",
                params![ch, now, now + RSS_EVERY_MS, etag, lm],
            )?;
            t.execute(
                "DELETE FROM feed_item WHERE published_at < ?1",
                [now - FEED_DAYS * DAY_MS],
            )?;
            t.commit()?;
            Ok(new)
        })
    }

    /// The file has not changed since the stored validators.
    pub fn rss_unchanged(&self, channel_id: &str) -> Result<()> {
        let ch = channel_id.to_owned();
        self.write(move |c| {
            let now = now_ms_pub();
            c.execute(
                "UPDATE subscription SET last_rss_at = ?2, next_rss_at = ?3, fail_count = 0
                 WHERE channel_id = ?1",
                params![ch, now, now + RSS_EVERY_MS],
            )?;
            Ok(())
        })
    }

    /// A failed fetch: the channel waits 30 minutes, then twice as long for each further
    /// failure, up to a day.
    pub fn rss_failed(&self, channel_id: &str) -> Result<()> {
        let ch = channel_id.to_owned();
        self.write(move |c| {
            let now = now_ms_pub();
            let fails: i64 = c
                .query_row("SELECT fail_count FROM subscription WHERE channel_id = ?1", [&ch], |r| r.get(0))
                .optional()?
                .unwrap_or(0);
            let wait = (RSS_EVERY_MS << fails.clamp(0, 10)).min(RSS_BACKOFF_MAX_MS);
            c.execute(
                "UPDATE subscription SET fail_count = fail_count + 1, next_rss_at = ?2 WHERE channel_id = ?1",
                params![ch, now + wait],
            )?;
            Ok(())
        })
    }

    /// Videos not yet seen ("new since last time"), newest first.
    pub fn new_feed_items(&self, limit: i64) -> Result<Vec<VideoRow>> {
        self.read(|c| {
            let mut s = c.prepare(&format!(
                "SELECT {VIDEO_COLS} FROM feed_item f JOIN video v ON v.id = f.video_id
                 JOIN subscription s ON s.channel_id = f.channel_id AND s.deleted = 0
                 WHERE f.seen = 0
                   AND f.video_id NOT IN (SELECT video_id FROM hidden_video WHERE deleted = 0)
                   AND f.channel_id NOT IN (SELECT channel_id FROM blocked_channel WHERE deleted = 0)
                 ORDER BY f.published_at DESC LIMIT ?1"
            ))?;
            collect(s.query_map([limit.clamp(0, 1000)], |r| video_from(r, 0))?)
        })
    }

    pub fn new_feed_count(&self) -> Result<i64> {
        self.read(|c| {
            Ok(c.query_row(
                "SELECT count(*) FROM feed_item f JOIN subscription s
                   ON s.channel_id = f.channel_id AND s.deleted = 0
                 WHERE f.seen = 0",
                [],
                |r| r.get(0),
            )?)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ChannelRow;
    use crate::testing::TempDb;

    fn store(name: &str) -> (TempDb, Store) {
        let t = TempDb::new(name);
        let s = Store::open(&t.path()).unwrap();
        (t, s)
    }

    fn ch(id: &str, title: &str) -> ChannelRow {
        ChannelRow {
            id: id.into(),
            title: title.into(),
            handle: None,
            avatar_url: None,
        }
    }

    #[test]
    fn spaces_row_is_one_checked_json() {
        let (_t, s) = store("spaces");
        assert_eq!(s.spaces_get().unwrap(), None);
        s.spaces_put(r#"{"v":1}"#).unwrap();
        s.spaces_put(r#"{"v":1,"cur":2}"#).unwrap();
        assert_eq!(
            s.spaces_get().unwrap().as_deref(),
            Some(r#"{"v":1,"cur":2}"#)
        );
        assert!(
            s.spaces_put("not json").is_err(),
            "the database checks the JSON"
        );
        assert!(s.spaces_put(&"x".repeat(70_000)).is_err());
        s.spaces_clear().unwrap();
        assert_eq!(s.spaces_get().unwrap(), None);
    }

    /// Recent times, since feed items older than 90 days are dropped.
    fn t(at: i64) -> i64 {
        now_ms_pub() - DAY_MS + at
    }

    fn v(id: &str, chan: &str, at: i64) -> VideoRow {
        VideoRow {
            id: id.into(),
            title: format!("T {id}"),
            channel_id: Some(chan.into()),
            channel_title: Some("C".into()),
            published_at: Some(t(at)),
            ..Default::default()
        }
    }

    fn page_rows(n: usize) -> Vec<PageItem> {
        (0..n)
            .map(|i| PageItem {
                id: format!("video{i:06}"),
                title: "T".into(),
                ..Default::default()
            })
            .collect()
    }

    #[test]
    fn a_stored_page_comes_back_capped_and_replaced() {
        let (_t, s) = store("pages");
        assert_eq!(s.page_get("home").unwrap(), None);
        s.page_put("home", &page_rows(100)).unwrap();
        assert_eq!(s.page_get("home").unwrap().unwrap().items.len(), PAGE_ITEMS);
        s.page_put("home", &page_rows(3)).unwrap();
        assert_eq!(s.page_get("home").unwrap().unwrap().items.len(), 3);
        assert!(s.page_put("", &[]).is_err());
        s.clear_pages().unwrap();
        assert_eq!(s.page_get("home").unwrap(), None);
    }

    #[test]
    fn old_pages_and_extra_routes_go() {
        let (_t, s) = store("pages-old");
        s.page_put("old", &page_rows(1)).unwrap();
        s.write(|c| {
            c.execute(
                "UPDATE page_store SET stored_at = stored_at - ?1",
                [8 * DAY_MS],
            )?;
            Ok(())
        })
        .unwrap();
        assert_eq!(s.page_get("old").unwrap(), None, "older than 7 days");
        for i in 0..(PAGE_ROUTES + 5) {
            s.page_put(&format!("r{i}"), &page_rows(1)).unwrap();
        }
        let n: i64 = s
            .read(|c| Ok(c.query_row("SELECT count(*) FROM page_store", [], |r| r.get(0))?))
            .unwrap();
        assert_eq!(n, PAGE_ROUTES);
    }

    #[test]
    fn clearing_all_history_clears_stored_pages() {
        let (_t, s) = store("pages-hist");
        s.page_put("home", &page_rows(2)).unwrap();
        s.delete_history(Some(1)).unwrap();
        assert!(s.page_get("home").unwrap().is_some());
        s.delete_history(None).unwrap();
        assert_eq!(s.page_get("home").unwrap(), None);
    }

    #[test]
    fn rss_items_are_new_after_the_first_fetch_and_newest_first() {
        let (_t, s) = store("rss");
        s.subscribe_all(&[ch("UCa", "A"), ch("UCb", "B")], "manual")
            .unwrap();
        let due = s.due_feeds(i64::MAX, 10).unwrap();
        assert_eq!(due.len(), 2);
        // First fetch: the backlog is seen, so nothing is "new".
        let n = s
            .put_rss("UCa", &[v("aaaaaaaaaaa", "UCa", 100)], Some("\"e1\""), None)
            .unwrap();
        assert!(n.is_empty());
        assert_eq!(s.new_feed_count().unwrap(), 0);
        let due = s.due_feeds(i64::MAX, 10).unwrap();
        let a = due.iter().find(|d| d.channel_id == "UCa").unwrap();
        assert_eq!(a.etag.as_deref(), Some("\"e1\""));
        // Second fetch: one repeat, one new.
        let n = s
            .put_rss(
                "UCa",
                &[v("aaaaaaaaaaa", "UCa", 100), v("bbbbbbbbbbb", "UCa", 200)],
                None,
                None,
            )
            .unwrap();
        assert_eq!(n.len(), 1);
        s.put_rss("UCb", &[v("ccccccccccc", "UCb", 300)], None, None)
            .unwrap();
        let n = s
            .put_rss(
                "UCb",
                &[v("ccccccccccc", "UCb", 300), v("ddddddddddd", "UCb", 150)],
                None,
                None,
            )
            .unwrap();
        assert_eq!(n.len(), 1);
        let new: Vec<String> = s
            .new_feed_items(10)
            .unwrap()
            .into_iter()
            .map(|v| v.id)
            .collect();
        assert_eq!(new, ["bbbbbbbbbbb", "ddddddddddd"]);
        let all: Vec<String> = s.feed(10).unwrap().into_iter().map(|(v, _)| v.id).collect();
        assert_eq!(
            all,
            ["ccccccccccc", "bbbbbbbbbbb", "ddddddddddd", "aaaaaaaaaaa"]
        );
        s.mark_feed_seen().unwrap();
        assert_eq!(s.new_feed_count().unwrap(), 0);
        // Videos of another channel are never stored under this one.
        s.put_rss("UCa", &[v("eeeeeeeeeee", "UCb", 400)], None, None)
            .unwrap();
        assert!(s.new_feed_items(10).unwrap().is_empty());
    }

    #[test]
    fn a_known_length_survives_a_refresh_without_one() {
        let (_t, s) = store("rss-len");
        s.subscribe_all(&[ch("UCa", "A")], "manual").unwrap();
        let mut with = v("aaaaaaaaaaa", "UCa", 100);
        with.duration_s = Some(90);
        s.put_feed(&[with]).unwrap();
        s.put_rss("UCa", &[v("aaaaaaaaaaa", "UCa", 100)], None, None)
            .unwrap();
        assert_eq!(s.feed(5).unwrap()[0].0.duration_s, Some(90));
    }

    #[test]
    fn failing_channels_back_off_and_recover() {
        let (_t, s) = store("rss-fail");
        s.subscribe_all(&[ch("UCa", "A")], "manual").unwrap();
        let now = now_ms_pub();
        s.rss_failed("UCa").unwrap();
        assert!(
            s.due_feeds(now + RSS_EVERY_MS - 60_000, 10)
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            s.due_feeds(now + RSS_EVERY_MS + 60_000, 10).unwrap().len(),
            1
        );
        s.rss_failed("UCa").unwrap();
        assert!(
            s.due_feeds(now + RSS_EVERY_MS + 60_000, 10)
                .unwrap()
                .is_empty(),
            "twice as long"
        );
        for _ in 0..20 {
            s.rss_failed("UCa").unwrap();
        }
        assert_eq!(
            s.due_feeds(now + RSS_BACKOFF_MAX_MS + 60_000, 10)
                .unwrap()
                .len(),
            1,
            "a day at most"
        );
        s.rss_unchanged("UCa").unwrap();
        assert!(s.due_feeds(now + 60_000, 10).unwrap().is_empty());
    }
}
