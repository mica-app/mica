//! Typed queries for UI build 1. User-owned rows are tombstoned (`deleted = 1`), never
//! removed, so 1.1 sync can merge.

use crate::{Result, Store, StoreError, now_ms};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub const WATCH_LATER: &str = "watch_later";
pub const SEARCH_HISTORY_MAX: i64 = 200;
pub const HTTP_CACHE_MAX_BYTES: i64 = 20 * 1024 * 1024;
pub const ERROR_LOG_MAX: i64 = 500;
/// Never written by Mica (the visitor id stays in memory); kept out of settings rows and exports in case an old build left one.
pub(crate) const VISITOR_KEY: &str = "visitor_data";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChannelRow {
    pub id: String,
    pub title: String,
    pub handle: Option<String>,
    pub avatar_url: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct VideoRow {
    pub id: String,
    pub title: String,
    pub channel_id: Option<String>,
    pub channel_title: Option<String>,
    pub duration_s: Option<i64>,
    pub views: Option<String>,
    pub published_at: Option<i64>,
    pub is_short: bool,
    pub thumb_url: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HistoryRow {
    pub id: i64,
    pub video_id: String,
    pub title: String,
    pub channel: String,
    pub watched_at: i64,
    pub seconds_watched: f64,
}

/// One watched video as Home's personal rows see it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProfileRow {
    pub video_id: String,
    pub title: String,
    pub channel: String,
    pub channel_id: Option<String>,
    pub watched_at: i64,
    pub is_short: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlaylistRow {
    pub id: String,
    pub kind: String,
    pub title: String,
    pub count: i64,
    pub updated_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CachedBody {
    pub body: Vec<u8>,
    pub etag: Option<String>,
    /// Still within its expiry; a stale entry can be revalidated with `etag`.
    pub fresh: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ErrorEntry {
    pub at: i64,
    pub kind: String,
    pub route: Option<String>,
    pub video_id: Option<String>,
    pub detail: Option<String>,
}

fn put_setting_on(c: &Connection, key: &str, json: &str) -> rusqlite::Result<usize> {
    c.execute(
        "INSERT INTO setting (key, value, updated_at) VALUES (?1, ?2, ?3)
         ON CONFLICT(key) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at",
        params![key, json, now_ms()],
    )
}

/// Subscribe to `chs`. With `revive` false, channels the user unsubscribed stay unsubscribed.
fn subscribe_rows(c: &Connection, chs: &[ChannelRow], source: &str, revive: bool) -> Result<usize> {
    let now = now_ms();
    let mut new = 0;
    for ch in chs {
        let was: Option<bool> = c
            .query_row(
                "SELECT deleted FROM subscription WHERE channel_id = ?1",
                [&ch.id],
                |r| r.get(0),
            )
            .optional()?;
        if was == Some(true) && !revive {
            continue;
        }
        upsert_channel(c, ch, now)?;
        if was != Some(false) {
            new += 1;
        }
        c.execute(
            "INSERT INTO subscription (channel_id, added_at, source, updated_at)
             VALUES (?1, ?2, ?3, ?2)
             ON CONFLICT(channel_id) DO UPDATE SET deleted = 0, updated_at = excluded.updated_at
                 WHERE deleted = 1",
            params![ch.id, now, source],
        )?;
    }
    Ok(new)
}

/// Insert history rows, skipping a `(video_id, watched_at)` pair that already exists. Existing
/// richer video rows are not clobbered. Returns how many rows were inserted.
fn import_history_rows(
    c: &Connection,
    entries: &[crate::import::ImportedHistory],
    now: i64,
) -> Result<usize> {
    let mut have: std::collections::HashSet<(String, i64)> = {
        let mut st = c.prepare("SELECT video_id, watched_at FROM history WHERE deleted = 0")?;
        st.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?
    };
    let mut inserted = 0usize;
    for e in entries {
        let ch_title = (!e.channel_title.is_empty()).then_some(e.channel_title.as_str());
        c.execute(
            "INSERT INTO video (id, channel_id, title, channel_title, is_short, is_live, fetched_at)
             VALUES (?1, ?2, ?3, ?4, ?6, 0, ?5)
             ON CONFLICT(id) DO UPDATE SET
                 is_short = video.is_short OR excluded.is_short,
                 channel_id = coalesce(video.channel_id, excluded.channel_id),
                 title = CASE WHEN video.title = '' OR video.title = video.id
                              THEN excluded.title ELSE video.title END,
                 channel_title = coalesce(video.channel_title, excluded.channel_title)",
            params![e.video_id, e.channel_id, e.title, ch_title, now, e.is_short],
        )?;
        // An earlier import may have saved this video's watches without a channel name:
        // fill it in, so a re-import mends them.
        if let Some(ch) = ch_title {
            c.execute(
                "UPDATE history SET channel = ?1 WHERE video_id = ?2 AND channel = ''",
                params![ch, e.video_id],
            )?;
        }
        if !have.insert((e.video_id.clone(), e.watched_at_ms)) {
            continue;
        }
        c.execute(
            "INSERT INTO history (video_id, title, channel, watched_at, seconds_watched, updated_at)
             VALUES (?1, ?2, ?3, ?4, 0, ?5)",
            params![e.video_id, e.title, e.channel_title, e.watched_at_ms, now],
        )?;
        inserted += 1;
    }
    Ok(inserted)
}

/// Add `videos` to the `WATCH_LATER` playlist. Existing non-deleted items keep their place;
/// deleted tombstones are restored at the end. Returns how many items were added or restored.
fn import_watch_later_rows(c: &Connection, videos: &[VideoRow], now: i64) -> Result<usize> {
    c.execute(
        "INSERT OR IGNORE INTO playlist (id, kind, title, created_at, updated_at)
         VALUES (?1, 'watch_later', 'Watch later', 0, 0)",
        [WATCH_LATER],
    )?;
    let mut next: f64 = c.query_row(
        "SELECT coalesce(max(position), 0) FROM playlist_item WHERE playlist_id = ?1",
        [WATCH_LATER],
        |r| r.get(0),
    )?;
    let mut inserted = 0usize;
    for v in videos {
        upsert_video(c, v, now)?;
        let deleted: Option<bool> = c
            .query_row(
                "SELECT deleted FROM playlist_item WHERE playlist_id = ?1 AND video_id = ?2",
                params![WATCH_LATER, v.id],
                |r| r.get(0),
            )
            .optional()?;
        match deleted {
            Some(false) => continue,
            Some(true) => {
                next += 1.0;
                c.execute(
                    "UPDATE playlist_item SET deleted = 0, position = ?3, updated_at = ?4
                     WHERE playlist_id = ?1 AND video_id = ?2",
                    params![WATCH_LATER, v.id, next, now],
                )?;
                inserted += 1;
            }
            None => {
                next += 1.0;
                c.execute(
                    "INSERT INTO playlist_item (playlist_id, video_id, position, added_at, updated_at)
                     VALUES (?1, ?2, ?3, ?4, ?4)",
                    params![WATCH_LATER, v.id, next, now],
                )?;
                inserted += 1;
            }
        }
    }
    if inserted > 0 {
        c.execute(
            "UPDATE playlist SET updated_at = ?2 WHERE id = ?1",
            params![WATCH_LATER, now],
        )?;
    }
    Ok(inserted)
}

fn upsert_channel(c: &Connection, ch: &ChannelRow, now: i64) -> rusqlite::Result<()> {
    c.execute(
        "INSERT INTO channel (id, title, handle, avatar_url, fetched_at) VALUES (?1, ?2, ?3, ?4, ?5)
         ON CONFLICT(id) DO UPDATE SET title = excluded.title,
             handle = coalesce(excluded.handle, handle),
             avatar_url = coalesce(excluded.avatar_url, avatar_url),
             fetched_at = excluded.fetched_at",
        params![ch.id, ch.title, ch.handle, ch.avatar_url, now],
    )?;
    Ok(())
}

pub(crate) fn upsert_video(c: &Connection, v: &VideoRow, now: i64) -> rusqlite::Result<()> {
    c.execute(
        "INSERT INTO video (id, channel_id, title, channel_title, duration_s, published_at, views,
                            is_short, thumb_url, fetched_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
         ON CONFLICT(id) DO UPDATE SET channel_id = coalesce(excluded.channel_id, channel_id),
             title = excluded.title, channel_title = coalesce(excluded.channel_title, channel_title),
             duration_s = coalesce(excluded.duration_s, duration_s),
             published_at = coalesce(excluded.published_at, published_at),
             views = coalesce(excluded.views, views), is_short = excluded.is_short,
             thumb_url = coalesce(excluded.thumb_url, thumb_url), fetched_at = excluded.fetched_at",
        params![
            v.id,
            v.channel_id,
            v.title,
            v.channel_title,
            v.duration_s,
            v.published_at,
            v.views,
            v.is_short,
            v.thumb_url,
            now
        ],
    )?;
    Ok(())
}

pub(crate) fn video_from(r: &rusqlite::Row, i: usize) -> rusqlite::Result<VideoRow> {
    Ok(VideoRow {
        id: r.get(i)?,
        title: r.get(i + 1)?,
        channel_id: r.get(i + 2)?,
        channel_title: r.get(i + 3)?,
        duration_s: r.get(i + 4)?,
        views: r.get(i + 5)?,
        published_at: r.get(i + 6)?,
        is_short: r.get(i + 7)?,
        thumb_url: r.get(i + 8)?,
    })
}

pub(crate) const VIDEO_COLS: &str = "v.id, v.title, v.channel_id, v.channel_title, v.duration_s, v.views, \
                          v.published_at, v.is_short, v.thumb_url";

/// Largest page a list query returns; limits are clamped to `0..=MAX_PAGE`.
const MAX_PAGE: i64 = 1000;

fn page(limit: i64) -> i64 {
    limit.clamp(0, MAX_PAGE)
}

pub(crate) fn collect<T>(it: impl Iterator<Item = rusqlite::Result<T>>) -> Result<Vec<T>> {
    Ok(it.collect::<rusqlite::Result<Vec<T>>>()?)
}

impl Store {
    pub fn setting_rows(&self) -> Result<Vec<(String, String)>> {
        self.read(|c| {
            let mut s = c.prepare("SELECT key, value FROM setting WHERE key != ?1")?;
            collect(s.query_map([VISITOR_KEY], |r| Ok((r.get(0)?, r.get(1)?)))?)
        })
    }

    pub fn put_setting(&self, key: &str, json: &str) -> Result<()> {
        let (k, v) = (key.to_owned(), json.to_owned());
        self.write(move |c| {
            put_setting_on(c, &k, &v)?;
            Ok(())
        })
    }

    pub fn subscribe(&self, ch: &ChannelRow, source: &str) -> Result<()> {
        self.subscribe_all(std::slice::from_ref(ch), source)
            .map(|_| ())
    }

    /// Subscribe to many channels in one transaction; returns how many were new.
    pub fn subscribe_all(&self, chs: &[ChannelRow], source: &str) -> Result<usize> {
        let (chs, source) = (chs.to_vec(), source.to_owned());
        self.write(move |c| {
            let t = c.transaction()?;
            let new = subscribe_rows(&t, &chs, &source, true)?;
            t.commit()?;
            Ok(new)
        })
    }

    /// Google account import in one transaction: subscriptions (channels the user
    /// unsubscribed stay unsubscribed), watch history and Watch later. Returns the three
    /// counts of new rows; on error nothing is saved.
    pub fn import_account_all(
        &self,
        channels: &[ChannelRow],
        history: &[crate::import::ImportedHistory],
        watch_later: &[VideoRow],
    ) -> Result<(usize, usize, usize)> {
        let (channels, history, watch_later) =
            (channels.to_vec(), history.to_vec(), watch_later.to_vec());
        self.write(move |c| {
            let t = c.transaction()?;
            let now = now_ms();
            let subs = subscribe_rows(&t, &channels, "google", false)?;
            let hist = import_history_rows(&t, &history, now)?;
            let wl = import_watch_later_rows(&t, &watch_later, now)?;
            t.commit()?;
            Ok((subs, hist, wl))
        })
    }

    pub fn unsubscribe(&self, channel_id: &str) -> Result<()> {
        let id = channel_id.to_owned();
        self.write(move |c| {
            c.execute(
                "UPDATE subscription SET deleted = 1, updated_at = ?2 WHERE channel_id = ?1",
                params![id, now_ms()],
            )?;
            Ok(())
        })
    }

    pub fn subscriptions(&self) -> Result<Vec<ChannelRow>> {
        self.read(|c| {
            let mut s = c.prepare(
                "SELECT ch.id, ch.title, ch.handle, ch.avatar_url FROM subscription s
                 JOIN channel ch ON ch.id = s.channel_id WHERE s.deleted = 0
                 ORDER BY ch.title COLLATE NOCASE",
            )?;
            collect(s.query_map([], |r| {
                Ok(ChannelRow {
                    id: r.get(0)?,
                    title: r.get(1)?,
                    handle: r.get(2)?,
                    avatar_url: r.get(3)?,
                })
            })?)
        })
    }

    pub fn is_subscribed(&self, channel_id: &str) -> Result<bool> {
        self.read(|c| {
            Ok(c.query_row(
                "SELECT count(*) FROM subscription WHERE channel_id = ?1 AND deleted = 0",
                [channel_id],
                |r| r.get::<_, i64>(0),
            )? > 0)
        })
    }

    /// Store the latest videos of subscribed channels (from a channel refresh).
    /// Returns how many videos were skipped for having no channel id.
    pub fn put_feed(&self, videos: &[VideoRow]) -> Result<usize> {
        let vs = videos.to_vec();
        self.write(move |c| {
            let t = c.transaction()?;
            let now = now_ms();
            let skipped = vs.iter().filter(|v| v.channel_id.is_none()).count();
            for v in vs.iter().filter(|v| v.channel_id.is_some()) {
                upsert_video(&t, v, now)?;
                t.execute(
                    "INSERT INTO feed_item (video_id, channel_id, published_at) VALUES (?1, ?2, ?3)
                     ON CONFLICT(video_id) DO UPDATE SET published_at = excluded.published_at",
                    params![v.id, v.channel_id, v.published_at.unwrap_or(now)],
                )?;
            }
            t.commit()?;
            Ok(skipped)
        })
    }

    /// Newest first, with `seen`, skipping hidden videos and blocked or unsubscribed
    /// channels.
    pub fn feed(&self, limit: i64) -> Result<Vec<(VideoRow, bool)>> {
        self.read(|c| {
            let mut s = c.prepare(&format!(
                "SELECT {VIDEO_COLS}, f.seen FROM feed_item f JOIN video v ON v.id = f.video_id
                 JOIN subscription s ON s.channel_id = f.channel_id AND s.deleted = 0
                 WHERE f.video_id NOT IN (SELECT video_id FROM hidden_video WHERE deleted = 0)
                   AND f.channel_id NOT IN (SELECT channel_id FROM blocked_channel WHERE deleted = 0)
                 ORDER BY f.published_at DESC LIMIT ?1"
            ))?;
            collect(s.query_map([page(limit)], |r| Ok((video_from(r, 0)?, r.get(9)?)))?)
        })
    }

    pub fn mark_feed_seen(&self) -> Result<()> {
        self.write(|c| {
            c.execute("UPDATE feed_item SET seen = 1 WHERE seen = 0", [])?;
            Ok(())
        })
    }

    pub fn add_history(&self, v: &VideoRow, seconds_watched: f64) -> Result<()> {
        let v = v.clone();
        self.write(move |c| {
            let now = now_ms();
            upsert_video(c, &v, now)?;
            c.execute(
                "INSERT INTO history (video_id, title, channel, watched_at, seconds_watched, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?4)",
                params![v.id, v.title, v.channel_title.unwrap_or_default(), now, seconds_watched],
            )?;
            Ok(())
        })
    }

    /// Bulk-import history entries in one transaction. Existing richer video rows are not
    /// clobbered, duplicate `(video_id, watched_at)` rows are skipped, and `history_fts` is
    /// updated automatically by the `history_ai` trigger. Returns how many rows were inserted.
    pub fn import_history_all(&self, entries: &[crate::import::ImportedHistory]) -> Result<usize> {
        let entries = entries.to_vec();
        self.write(move |c| {
            let t = c.transaction()?;
            let inserted = import_history_rows(&t, &entries, now_ms())?;
            t.commit()?;
            Ok(inserted)
        })
    }

    /// Bulk-import `(query, time in ms)` searches in one transaction. Searches keep their own
    /// times (never later than now) and never move an existing search to an older time or
    /// raise its count, so imports sit below the user's newer searches and the
    /// `SEARCH_HISTORY_MAX` trim drops the oldest first. Returns how many new queries were added.
    pub fn import_searches_all(&self, queries: &[(String, i64)]) -> Result<usize> {
        let queries = queries.to_vec();
        self.write(move |c| {
            let t = c.transaction()?;
            let now = now_ms();
            let mut inserted = 0usize;
            for (raw, at) in &queries {
                let q = raw.trim();
                if q.is_empty() {
                    continue;
                }
                let exists: bool = t
                    .query_row(
                        "SELECT 1 FROM search_history WHERE query = ?1 LIMIT 1",
                        [q],
                        |_| Ok(true),
                    )
                    .optional()?
                    .unwrap_or(false);
                t.execute(
                    "INSERT INTO search_history (query, last_used_at) VALUES (?1, ?2)
                     ON CONFLICT(query) DO UPDATE SET
                         last_used_at = max(last_used_at, excluded.last_used_at)",
                    params![q, (*at).clamp(0, now)],
                )?;
                if !exists {
                    inserted += 1;
                }
            }
            t.execute(
                "DELETE FROM search_history WHERE query NOT IN
                    (SELECT query FROM search_history ORDER BY last_used_at DESC LIMIT ?1)",
                [SEARCH_HISTORY_MAX],
            )?;
            t.commit()?;
            Ok(inserted)
        })
    }

    /// Bulk-import videos into the `WATCH_LATER` playlist in one transaction. Existing
    /// non-deleted items keep their place; deleted tombstones are restored at the end.
    /// Returns how many items were newly added or restored.
    pub fn import_watch_later_all(&self, videos: &[VideoRow]) -> Result<usize> {
        let videos = videos.to_vec();
        self.write(move |c| {
            let t = c.transaction()?;
            let inserted = import_watch_later_rows(&t, &videos, now_ms())?;
            t.commit()?;
            Ok(inserted)
        })
    }

    /// Save where playback is. Within 10 s of the end it counts as finished. Also sets
    /// `seconds_watched` on the video's newest history entry.
    pub fn save_progress(&self, id: &str, position_s: f64, duration_s: f64) -> Result<()> {
        let id = id.to_owned();
        self.write(move |c| {
            let now = now_ms();
            let finished = duration_s > 0.0 && position_s >= duration_s - 10.0;
            c.execute(
                "INSERT INTO progress (video_id, position_s, duration_s, finished, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5)
                 ON CONFLICT(video_id) DO UPDATE SET position_s = ?2, duration_s = ?3,
                 finished = ?4, updated_at = ?5, deleted = 0",
                params![id, position_s, duration_s, finished, now],
            )?;
            c.execute(
                "UPDATE history SET seconds_watched = ?2, updated_at = ?3 WHERE id =
                 (SELECT id FROM history WHERE video_id = ?1 AND deleted = 0
                  ORDER BY watched_at DESC, id DESC LIMIT 1)",
                params![id, position_s, now],
            )?;
            Ok(())
        })
    }

    /// The saved position, unless the video was finished or deleted.
    pub fn resume_position(&self, id: &str) -> Result<Option<f64>> {
        self.read(|c| {
            Ok(c.query_row(
                "SELECT position_s FROM progress WHERE video_id = ?1 AND finished = 0 AND deleted = 0",
                params![id],
                |r| r.get(0),
            )
            .optional()?)
        })
    }

    /// Unfinished videos with a saved position, newest first: the video, where it stopped
    /// and how long it is, both in seconds.
    pub fn carry_on(&self, limit: i64) -> Result<Vec<(VideoRow, f64, f64)>> {
        self.read(|c| {
            let mut s = c.prepare(&format!(
                "SELECT {VIDEO_COLS}, p.position_s, p.duration_s FROM progress p
                 JOIN video v ON v.id = p.video_id
                 WHERE p.finished = 0 AND p.deleted = 0 AND p.position_s >= 5
                 ORDER BY p.updated_at DESC LIMIT ?1"
            ))?;
            collect(s.query_map([page(limit)], |r| {
                Ok((video_from(r, 0)?, r.get(9)?, r.get(10)?))
            })?)
        })
    }

    /// The channel id and name Mica knows for each channel name (compared in lowercase), taking
    /// the id that most videos carry. Names with no known id are left out.
    pub fn channel_ids_by_name(&self, names: &[String]) -> Result<Vec<(String, String, String)>> {
        let names = names.to_vec();
        self.read(move |c| {
            let mut out = Vec::new();
            for n in &names {
                let row: Option<(String, String)> = c
                    .query_row(
                        "SELECT channel_id, channel_title FROM video
                         WHERE channel_id IS NOT NULL AND lower(channel_title) = lower(?1)
                         GROUP BY channel_id ORDER BY count(*) DESC LIMIT 1",
                        [n],
                        |r| Ok((r.get(0)?, r.get(1)?)),
                    )
                    .optional()?;
                if let Some((id, title)) = row {
                    out.push((n.to_lowercase(), id, title));
                }
            }
            Ok(out)
        })
    }

    /// What Home learns from: the newest `limit` history entries with their channel id and
    /// whether the video is a Short (from the stored video row, when there is one).
    pub fn history_profile(&self, limit: i64) -> Result<Vec<ProfileRow>> {
        self.read(move |c| {
            let mut s = c.prepare(
                "SELECT h.video_id, h.title, h.channel, v.channel_id, h.watched_at,
                        coalesce(v.is_short, 0)
                 FROM history h LEFT JOIN video v ON v.id = h.video_id
                 WHERE h.deleted = 0 ORDER BY h.watched_at DESC, h.id DESC LIMIT ?1",
            )?;
            collect(s.query_map([limit], |r| {
                Ok(ProfileRow {
                    video_id: r.get(0)?,
                    title: r.get(1)?,
                    channel: r.get(2)?,
                    channel_id: r.get(3)?,
                    watched_at: r.get(4)?,
                    is_short: r.get(5)?,
                })
            })?)
        })
    }

    pub fn history(&self, limit: i64) -> Result<Vec<HistoryRow>> {
        self.history_where("", "", limit)
    }

    /// Full-text search over history titles and channels (FTS5 query syntax is escaped:
    /// each word is matched as a prefix).
    pub fn search_history_entries(&self, query: &str, limit: i64) -> Result<Vec<HistoryRow>> {
        let q: Vec<String> = query
            .split_whitespace()
            .filter(|w| w.chars().any(char::is_alphanumeric))
            .map(|w| format!("\"{}\"*", w.replace('"', "\"\"")))
            .collect();
        if q.is_empty() {
            return self.history(limit);
        }
        self.history_where(
            "AND h.id IN (SELECT rowid FROM history_fts WHERE history_fts MATCH ?2)",
            &q.join(" "),
            limit,
        )
    }

    fn history_where(&self, clause: &str, arg: &str, limit: i64) -> Result<Vec<HistoryRow>> {
        self.read(|c| {
            let mut s = c.prepare(&format!(
                "SELECT h.id, h.video_id, h.title, h.channel, h.watched_at, h.seconds_watched
                 FROM history h WHERE h.deleted = 0 {clause}
                 ORDER BY h.watched_at DESC, h.id DESC LIMIT ?1"
            ))?;
            let map = |r: &rusqlite::Row| {
                Ok(HistoryRow {
                    id: r.get(0)?,
                    video_id: r.get(1)?,
                    title: r.get(2)?,
                    channel: r.get(3)?,
                    watched_at: r.get(4)?,
                    seconds_watched: r.get(5)?,
                })
            };
            if clause.is_empty() {
                collect(s.query_map(params![page(limit)], map)?)
            } else {
                collect(s.query_map(params![page(limit), arg], map)?)
            }
        })
    }

    /// Delete entries watched before `cutoff_ms` (the retention setting), as tombstones.
    pub fn prune_history(&self, cutoff_ms: i64) -> Result<()> {
        self.write(move |c| {
            c.execute(
                "UPDATE history SET deleted = 1, title = '', channel = '', updated_at = ?1
                 WHERE deleted = 0 AND watched_at < ?2",
                params![now_ms(), cutoff_ms],
            )?;
            Ok(())
        })
    }

    /// Delete one entry, or all of them. The row stays as a tombstone for sync, but its
    /// title and channel are blanked, which also removes them from the search index and
    /// from exports.
    pub fn delete_history(&self, id: Option<i64>) -> Result<()> {
        self.write(move |c| {
            c.execute(
                "UPDATE history SET deleted = 1, title = '', channel = '', updated_at = ?1
                 WHERE deleted = 0 AND (?2 IS NULL OR id = ?2)",
                params![now_ms(), id],
            )?;
            if id.is_none() {
                // Clearing all history also clears what was stored about it.
                c.execute("DELETE FROM page_store", [])?;
                c.execute("DELETE FROM space_state", [])?;
                c.execute("DELETE FROM watch_time", [])?;
            }
            Ok(())
        })
    }

    /// Remove every entry of one video from History; returns them, for undo.
    pub fn remove_history_video(&self, video_id: &str) -> Result<Vec<HistoryRow>> {
        let vid = video_id.to_owned();
        self.write(move |c| {
            let t = c.transaction()?;
            let rows: Vec<HistoryRow> = {
                let mut s = t.prepare(
                    "SELECT id, video_id, title, channel, watched_at, seconds_watched
                     FROM history WHERE video_id = ?1 AND deleted = 0",
                )?;
                collect(s.query_map([&vid], |r| {
                    Ok(HistoryRow {
                        id: r.get(0)?,
                        video_id: r.get(1)?,
                        title: r.get(2)?,
                        channel: r.get(3)?,
                        watched_at: r.get(4)?,
                        seconds_watched: r.get(5)?,
                    })
                })?)?
            };
            t.execute(
                "UPDATE history SET deleted = 1, title = '', channel = '', updated_at = ?2
                 WHERE video_id = ?1 AND deleted = 0",
                params![vid, now_ms()],
            )?;
            t.commit()?;
            Ok(rows)
        })
    }

    /// Bring back entries returned by [`Store::remove_history_video`].
    pub fn restore_history(&self, rows: &[HistoryRow]) -> Result<()> {
        let rows = rows.to_vec();
        self.write(move |c| {
            let t = c.transaction()?;
            for h in &rows {
                t.execute(
                    "UPDATE history SET deleted = 0, title = ?2, channel = ?3, updated_at = ?4 WHERE id = ?1",
                    params![h.id, h.title, h.channel, now_ms()],
                )?;
            }
            t.commit()?;
            Ok(())
        })
    }

    pub fn create_playlist(&self, title: &str) -> Result<String> {
        let title = title.trim().to_owned();
        if title.is_empty() {
            return Err(StoreError::InvalidInput("playlist title"));
        }
        let id = uuid::Uuid::now_v7().to_string();
        let ret = id.clone();
        self.write(move |c| {
            let now = now_ms();
            c.execute(
                "INSERT INTO playlist (id, kind, title, created_at, updated_at) VALUES (?1, 'local', ?2, ?3, ?3)",
                params![id, title, now],
            )?;
            Ok(())
        })?;
        Ok(ret)
    }

    pub fn delete_playlist(&self, id: &str) -> Result<()> {
        if id == WATCH_LATER {
            return Err(StoreError::InvalidInput("Watch later cannot be deleted"));
        }
        let id = id.to_owned();
        self.write(move |c| {
            c.execute(
                "UPDATE playlist SET deleted = 1, updated_at = ?2 WHERE id = ?1",
                params![id, now_ms()],
            )?;
            Ok(())
        })
    }

    /// Rename a playlist of the person's own (Watch later keeps its name).
    pub fn rename_playlist(&self, id: &str, title: &str) -> Result<()> {
        let title = title.trim().to_owned();
        if title.is_empty() {
            return Err(StoreError::InvalidInput("playlist title"));
        }
        let id = id.to_owned();
        self.write(move |c| {
            c.execute(
                "UPDATE playlist SET title = ?2, updated_at = ?3 WHERE id = ?1 AND kind = 'local'",
                params![id, title, now_ms()],
            )?;
            Ok(())
        })
    }

    /// The ids of the playlists (Watch later included) that hold this video.
    pub fn playlists_with(&self, video_id: &str) -> Result<Vec<String>> {
        self.read(|c| {
            let mut s = c.prepare(
                "SELECT i.playlist_id FROM playlist_item i JOIN playlist p ON p.id = i.playlist_id
                 WHERE i.video_id = ?1 AND i.deleted = 0 AND p.deleted = 0",
            )?;
            collect(s.query_map([video_id], |r| r.get(0))?)
        })
    }

    /// Put an item back at its old place (undo of a removal).
    pub fn restore_to_playlist(
        &self,
        playlist_id: &str,
        video_id: &str,
        position: f64,
    ) -> Result<()> {
        let (pl, vid) = (playlist_id.to_owned(), video_id.to_owned());
        self.write(move |c| {
            let now = now_ms();
            c.execute(
                "UPDATE playlist_item SET deleted = 0, position = ?3, updated_at = ?4
                 WHERE playlist_id = ?1 AND video_id = ?2",
                params![pl, vid, position, now],
            )?;
            c.execute(
                "UPDATE playlist SET updated_at = ?2 WHERE id = ?1",
                params![pl, now],
            )?;
            Ok(())
        })
    }

    /// Append to a playlist (or bring a removed item back at the end).
    pub fn add_to_playlist(&self, playlist_id: &str, v: &VideoRow) -> Result<()> {
        let (pl, v) = (playlist_id.to_owned(), v.clone());
        self.write(move |c| {
            let t = c.transaction()?;
            let now = now_ms();
            upsert_video(&t, &v, now)?;
            let next: f64 = t.query_row(
                "SELECT coalesce(max(position), 0) + 1 FROM playlist_item WHERE playlist_id = ?1",
                [&pl],
                |r| r.get(0),
            )?;
            t.execute(
                "INSERT INTO playlist_item (playlist_id, video_id, position, added_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?4)
                 ON CONFLICT(playlist_id, video_id) DO UPDATE SET deleted = 0, position = excluded.position,
                     updated_at = excluded.updated_at WHERE deleted = 1",
                params![pl, v.id, next, now],
            )?;
            t.execute("UPDATE playlist SET updated_at = ?2 WHERE id = ?1", params![pl, now])?;
            t.commit()?;
            Ok(())
        })
    }

    pub fn remove_from_playlist(&self, playlist_id: &str, video_id: &str) -> Result<()> {
        let (pl, vid) = (playlist_id.to_owned(), video_id.to_owned());
        self.write(move |c| {
            let now = now_ms();
            c.execute(
                "UPDATE playlist_item SET deleted = 1, updated_at = ?3 WHERE playlist_id = ?1 AND video_id = ?2",
                params![pl, vid, now],
            )?;
            c.execute("UPDATE playlist SET updated_at = ?2 WHERE id = ?1", params![pl, now])?;
            Ok(())
        })
    }

    /// Move an item between two neighbours (fractional position, no renumbering).
    pub fn move_in_playlist(
        &self,
        playlist_id: &str,
        video_id: &str,
        after: Option<f64>,
        before: Option<f64>,
    ) -> Result<()> {
        let pos = match (after, before) {
            (Some(a), Some(b)) => (a + b) / 2.0,
            (Some(a), None) => a + 1.0,
            (None, Some(b)) => b - 1.0,
            (None, None) => 1.0,
        };
        let (pl, vid) = (playlist_id.to_owned(), video_id.to_owned());
        self.write(move |c| {
            c.execute(
                "UPDATE playlist_item SET position = ?3, updated_at = ?4 WHERE playlist_id = ?1 AND video_id = ?2",
                params![pl, vid, pos, now_ms()],
            )?;
            Ok(())
        })
    }

    /// Items in order, with their positions (for reordering).
    pub fn playlist_items(&self, playlist_id: &str) -> Result<Vec<(VideoRow, f64)>> {
        self.read(|c| {
            let mut s = c.prepare(&format!(
                "SELECT {VIDEO_COLS}, i.position FROM playlist_item i JOIN video v ON v.id = i.video_id
                 WHERE i.playlist_id = ?1 AND i.deleted = 0 ORDER BY i.position"
            ))?;
            collect(s.query_map([playlist_id], |r| Ok((video_from(r, 0)?, r.get(9)?)))?)
        })
    }

    /// Watch later first, then the rest by last change.
    pub fn playlists(&self) -> Result<Vec<PlaylistRow>> {
        self.read(|c| {
            let mut s = c.prepare(
                "SELECT p.id, p.kind, p.title, p.updated_at,
                    (SELECT count(*) FROM playlist_item i WHERE i.playlist_id = p.id AND i.deleted = 0)
                 FROM playlist p WHERE p.deleted = 0
                 ORDER BY p.kind = 'watch_later' DESC, p.updated_at DESC",
            )?;
            collect(s.query_map([], |r| {
                Ok(PlaylistRow {
                    id: r.get(0)?,
                    kind: r.get(1)?,
                    title: r.get(2)?,
                    updated_at: r.get(3)?,
                    count: r.get(4)?,
                })
            })?)
        })
    }

    pub fn block_channel(&self, ch: &ChannelRow, blocked: bool) -> Result<()> {
        let ch = ch.clone();
        self.write(move |c| {
            let now = now_ms();
            c.execute(
                "INSERT INTO blocked_channel (channel_id, title, added_at, updated_at, deleted)
                 VALUES (?1, ?2, ?3, ?3, ?4)
                 ON CONFLICT(channel_id) DO UPDATE SET deleted = excluded.deleted, updated_at = excluded.updated_at",
                params![ch.id, ch.title, now, !blocked],
            )?;
            Ok(())
        })
    }

    pub fn blocked_channels(&self) -> Result<Vec<ChannelRow>> {
        self.read(|c| {
            let mut s = c.prepare(
                "SELECT channel_id, title FROM blocked_channel WHERE deleted = 0 ORDER BY title COLLATE NOCASE",
            )?;
            collect(s.query_map([], |r| {
                Ok(ChannelRow {
                    id: r.get(0)?,
                    title: r.get(1)?,
                    handle: None,
                    avatar_url: None,
                })
            })?)
        })
    }

    pub fn hide_video(&self, video_id: &str, hidden: bool) -> Result<()> {
        let id = video_id.to_owned();
        self.write(move |c| {
            let now = now_ms();
            c.execute(
                "INSERT INTO hidden_video (video_id, reason, added_at, updated_at, deleted)
                 VALUES (?1, 'not_interested', ?2, ?2, ?3)
                 ON CONFLICT(video_id) DO UPDATE SET deleted = excluded.deleted, updated_at = excluded.updated_at",
                params![id, now, !hidden],
            )?;
            Ok(())
        })
    }

    /// Videos the person has watched: any in history, and any played to 90% or more.
    pub fn watched_ids(&self) -> Result<Vec<String>> {
        self.read(|c| {
            let mut s = c.prepare(
                "SELECT video_id FROM history WHERE deleted = 0
                 UNION SELECT video_id FROM progress WHERE deleted = 0
                   AND (finished = 1 OR (duration_s > 0 AND position_s >= duration_s * 0.9))",
            )?;
            collect(s.query_map([], |r| r.get(0))?)
        })
    }

    pub fn hidden_videos(&self) -> Result<Vec<String>> {
        self.read(|c| {
            let mut s = c.prepare("SELECT video_id FROM hidden_video WHERE deleted = 0")?;
            collect(s.query_map([], |r| r.get(0))?)
        })
    }

    pub fn record_search(&self, query: &str) -> Result<()> {
        let q = query.trim().to_owned();
        if q.is_empty() {
            return Ok(());
        }
        self.write(move |c| {
            c.execute(
                // Strictly increasing times, so two searches in one millisecond keep their
                // order (recency decides the suggestions and the cap).
                "INSERT INTO search_history (query, last_used_at)
                     VALUES (?1, max(?2, (SELECT coalesce(max(last_used_at), 0) + 1 FROM search_history)))
                 ON CONFLICT(query) DO UPDATE SET last_used_at = excluded.last_used_at, count = count + 1",
                params![q, now_ms()],
            )?;
            c.execute(
                "DELETE FROM search_history WHERE query NOT IN
                    (SELECT query FROM search_history ORDER BY last_used_at DESC LIMIT ?1)",
                [SEARCH_HISTORY_MAX],
            )?;
            Ok(())
        })
    }

    /// Past queries starting with `prefix`, most recent first.
    pub fn recent_searches(&self, prefix: &str, limit: i64) -> Result<Vec<String>> {
        let like = format!(
            "{}%",
            prefix
                .replace('\\', "\\\\")
                .replace('%', "\\%")
                .replace('_', "\\_")
        );
        self.read(|c| {
            let mut s = c.prepare(
                "SELECT query FROM search_history WHERE query LIKE ?1 ESCAPE '\\'
                 ORDER BY last_used_at DESC LIMIT ?2",
            )?;
            collect(s.query_map(params![like, page(limit)], |r| r.get(0))?)
        })
    }

    pub fn remove_search(&self, query: &str) -> Result<()> {
        let q = query.to_owned();
        self.write(move |c| {
            c.execute("DELETE FROM search_history WHERE query = ?1", [q])?;
            Ok(())
        })
    }

    pub fn clear_searches(&self) -> Result<()> {
        self.write(|c| {
            c.execute("DELETE FROM search_history", [])?;
            Ok(())
        })
    }

    pub fn clear_http_cache(&self) -> Result<()> {
        self.write(|c| {
            c.execute("DELETE FROM http_cache", [])?;
            Ok(())
        })
    }

    fn url_hash(url: &str) -> String {
        Sha256::digest(url.as_bytes())
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect()
    }

    /// Store a small response body, then evict the oldest entries past the cap.
    pub fn cache_put(&self, url: &str, body: &[u8], etag: Option<&str>, ttl_ms: i64) -> Result<()> {
        if body.len() as i64 > HTTP_CACHE_MAX_BYTES {
            return Err(StoreError::InvalidInput("cache body over the cache size"));
        }
        let (h, body, etag) = (Self::url_hash(url), body.to_vec(), etag.map(String::from));
        self.write(move |c| {
            let t = c.transaction()?;
            let now = now_ms();
            t.execute("DELETE FROM http_cache WHERE expires_at < ?1", [now])?;
            t.execute(
                "INSERT OR REPLACE INTO http_cache (url_hash, body, etag, expires_at, stored_at)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![h, body, etag, now + ttl_ms, now],
            )?;
            // Running total, oldest first; drop everything after the cap is reached.
            t.execute(
                "DELETE FROM http_cache WHERE url_hash IN (
                    SELECT url_hash FROM (
                        SELECT url_hash, sum(length(body)) OVER (ORDER BY stored_at DESC, rowid DESC) AS total
                        FROM http_cache) WHERE total > ?1)",
                [HTTP_CACHE_MAX_BYTES],
            )?;
            t.commit()?;
            Ok(())
        })
    }

    pub fn cache_get(&self, url: &str) -> Result<Option<CachedBody>> {
        let h = Self::url_hash(url);
        self.read(|c| {
            Ok(c.query_row(
                "SELECT body, etag, expires_at FROM http_cache WHERE url_hash = ?1",
                [h],
                |r| {
                    Ok(CachedBody {
                        body: r.get(0)?,
                        etag: r.get(1)?,
                        fresh: r.get::<_, i64>(2)? > now_ms(),
                    })
                },
            )
            .optional()?)
        })
    }

    /// Bytes held by the HTTP cache (shown in Settings → Advanced).
    pub fn cache_bytes(&self) -> Result<i64> {
        self.read(|c| {
            Ok(c.query_row(
                "SELECT coalesce(sum(length(body)), 0) FROM http_cache",
                [],
                |r| r.get(0),
            )?)
        })
    }

    pub fn log_error(&self, e: ErrorEntry) -> Result<()> {
        self.write(move |c| {
            c.execute(
                "INSERT INTO error_log (at, kind, route, video_id, detail) VALUES (?1, ?2, ?3, ?4, ?5)",
                params![e.at, e.kind, e.route, e.video_id, e.detail],
            )?;
            c.execute(
                "DELETE FROM error_log WHERE id NOT IN (SELECT id FROM error_log ORDER BY id DESC LIMIT ?1)",
                [ERROR_LOG_MAX],
            )?;
            Ok(())
        })
    }

    pub fn errors(&self) -> Result<Vec<ErrorEntry>> {
        self.read(|c| {
            let mut s = c.prepare(
                "SELECT at, kind, route, video_id, detail FROM error_log ORDER BY id DESC",
            )?;
            collect(s.query_map([], |r| {
                Ok(ErrorEntry {
                    at: r.get(0)?,
                    kind: r.get(1)?,
                    route: r.get(2)?,
                    video_id: r.get(3)?,
                    detail: r.get(4)?,
                })
            })?)
        })
    }
}

/// Settings persistence over the `setting` table. Saves are queued without waiting, so
/// `Settings::set` never blocks the main thread. A failed or dropped save is recorded in
/// `error_log`, and that setting reverts on the next launch.
pub struct StoreSettings(pub std::sync::Arc<Store>);

impl mica_core::SettingsBackend for StoreSettings {
    /// Waits for queued saves first, so a reload never reads an older snapshot than the
    /// cache it replaces. A read failure is logged and keeps the current settings.
    fn load(&self) -> Option<Vec<(String, String)>> {
        let r = self
            .0
            .write(|_| Ok(()))
            .and_then(|()| self.0.setting_rows());
        match r {
            Ok(rows) => Some(rows),
            Err(e) => {
                self.0.write_detached("settings_load", move |_| Err(e));
                None
            }
        }
    }

    fn save(&self, key: &str, json: &str) {
        let (k, v) = (key.to_owned(), json.to_owned());
        self.0.write_detached("settings_save", move |c| {
            put_setting_on(c, &k, &v)?;
            Ok(())
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::TempDb;
    use mica_core::settings::{Accent, AccentName};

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

    fn vid(id: &str, ch: &str, published: i64) -> VideoRow {
        VideoRow {
            id: id.into(),
            title: format!("Video {id}"),
            channel_id: Some(ch.into()),
            channel_title: Some(format!("Channel {ch}")),
            published_at: Some(published),
            ..VideoRow::default()
        }
    }

    #[test]
    fn progress_resumes_until_finished_and_updates_history() {
        let (_t, s) = store("progress");
        s.add_history(&vid("aaaaaaaaaaa", "UCa", 1), 0.0).unwrap();
        s.save_progress("aaaaaaaaaaa", 42.0, 600.0).unwrap();
        assert_eq!(s.resume_position("aaaaaaaaaaa").unwrap(), Some(42.0));
        assert_eq!(s.history(10).unwrap()[0].seconds_watched, 42.0);
        s.save_progress("aaaaaaaaaaa", 595.0, 600.0).unwrap();
        assert_eq!(s.resume_position("aaaaaaaaaaa").unwrap(), None);
        assert_eq!(s.resume_position("bbbbbbbbbbb").unwrap(), None);
    }

    #[test]
    fn watched_means_in_history_or_nearly_finished() {
        let (_t, s) = store("watched");
        s.add_history(&vid("aaaaaaaaaaa", "UCa", 1), 0.0).unwrap();
        s.save_progress("bbbbbbbbbbb", 560.0, 600.0).unwrap();
        s.save_progress("ccccccccccc", 300.0, 600.0).unwrap();
        let mut w = s.watched_ids().unwrap();
        w.sort();
        assert_eq!(w, ["aaaaaaaaaaa", "bbbbbbbbbbb"]);
    }

    #[test]
    fn carry_on_lists_unfinished_videos_with_position_and_length() {
        let (_t, s) = store("carry_on");
        s.add_history(&vid("aaaaaaaaaaa", "UCa", 1), 0.0).unwrap();
        s.save_progress("aaaaaaaaaaa", 120.0, 600.0).unwrap();
        let c = s.carry_on(10).unwrap();
        assert_eq!(c.len(), 1);
        assert_eq!((c[0].1, c[0].2), (120.0, 600.0));
        s.save_progress("aaaaaaaaaaa", 595.0, 600.0).unwrap();
        assert!(s.carry_on(10).unwrap().is_empty());
    }

    #[test]
    fn subscriptions_tombstone_and_resubscribe() {
        let (_t, s) = store("subs");
        let n = s
            .subscribe_all(&[ch("UCb", "Beta"), ch("UCa", "alpha")], "takeout")
            .unwrap();
        assert_eq!(n, 2);
        assert_eq!(
            s.subscribe_all(&[ch("UCa", "alpha")], "takeout").unwrap(),
            0
        );
        let titles: Vec<String> = s
            .subscriptions()
            .unwrap()
            .into_iter()
            .map(|c| c.title)
            .collect();
        assert_eq!(titles, ["alpha", "Beta"]);
        s.unsubscribe("UCa").unwrap();
        assert!(!s.is_subscribed("UCa").unwrap());
        assert_eq!(s.subscriptions().unwrap().len(), 1);
        assert_eq!(s.subscribe_all(&[ch("UCa", "alpha")], "manual").unwrap(), 1);
        assert!(s.is_subscribed("UCa").unwrap());
    }

    #[test]
    fn feed_skips_hidden_blocked_and_unsubscribed() {
        let (_t, s) = store("feed");
        s.subscribe_all(&[ch("UCa", "A"), ch("UCb", "B")], "manual")
            .unwrap();
        s.put_feed(&[
            vid("v1", "UCa", 1),
            vid("v2", "UCa", 3),
            vid("v3", "UCb", 2),
        ])
        .unwrap();
        let ids = |s: &Store| -> Vec<String> {
            s.feed(10).unwrap().into_iter().map(|(v, _)| v.id).collect()
        };
        assert_eq!(ids(&s), ["v2", "v3", "v1"]);
        s.hide_video("v2", true).unwrap();
        s.block_channel(&ch("UCb", "B"), true).unwrap();
        assert_eq!(ids(&s), ["v1"]);
        s.block_channel(&ch("UCb", "B"), false).unwrap();
        s.unsubscribe("UCa").unwrap();
        assert_eq!(ids(&s), ["v3"]);
        assert!(!s.feed(10).unwrap()[0].1);
        s.mark_feed_seen().unwrap();
        assert!(s.feed(10).unwrap()[0].1);
    }

    #[test]
    fn history_and_fts_search() {
        let (_t, s) = store("hist");
        let mut a = vid("v1", "UCa", 0);
        a.title = "How SQLite stores a table".into();
        let mut b = vid("v2", "UCb", 0);
        b.title = "Rust ownership".into();
        b.channel_title = Some("Ferrous \"Lab\"".into());
        s.add_history(&a, 30.0).unwrap();
        s.add_history(&b, 10.0).unwrap();
        assert_eq!(s.history(10).unwrap()[0].video_id, "v2");
        let hit = |q: &str| -> Vec<String> {
            s.search_history_entries(q, 10)
                .unwrap()
                .into_iter()
                .map(|h| h.video_id)
                .collect()
        };
        assert_eq!(hit("sqli"), ["v1"]);
        assert_eq!(hit("ferr"), ["v2"]);
        assert_eq!(hit("\"lab\""), ["v2"], "quotes are escaped, not FTS syntax");
        assert_eq!(hit("NEAR(("), Vec::<String>::new());
        let id = s.history(10).unwrap()[1].id;
        s.delete_history(Some(id)).unwrap();
        assert_eq!(hit("sqlite"), Vec::<String>::new());
        s.delete_history(None).unwrap();
        assert!(s.history(10).unwrap().is_empty());
    }

    #[test]
    fn playlists_and_watch_later() {
        let (_t, s) = store("pl");
        let id = s.create_playlist("  Weekend cooking ").unwrap();
        assert!(matches!(
            s.create_playlist(" "),
            Err(StoreError::InvalidInput(_))
        ));
        for v in ["a", "b", "c"] {
            s.add_to_playlist(&id, &vid(v, "UCa", 0)).unwrap();
        }
        s.add_to_playlist(WATCH_LATER, &vid("a", "UCa", 0)).unwrap();
        let order = |s: &Store| -> Vec<String> {
            s.playlist_items(&id)
                .unwrap()
                .into_iter()
                .map(|(v, _)| v.id)
                .collect()
        };
        assert_eq!(order(&s), ["a", "b", "c"]);
        // Move c between a (1) and b (2).
        s.move_in_playlist(&id, "c", Some(1.0), Some(2.0)).unwrap();
        assert_eq!(order(&s), ["a", "c", "b"]);
        s.remove_from_playlist(&id, "a").unwrap();
        assert_eq!(order(&s), ["c", "b"]);
        s.add_to_playlist(&id, &vid("a", "UCa", 0)).unwrap();
        assert_eq!(order(&s), ["c", "b", "a"]);
        let pls = s.playlists().unwrap();
        assert_eq!(pls[0].id, WATCH_LATER);
        assert_eq!(pls[0].count, 1);
        assert_eq!(
            (pls[1].title.as_str(), pls[1].count),
            ("Weekend cooking", 3)
        );
        assert!(s.delete_playlist(WATCH_LATER).is_err());
        s.delete_playlist(&id).unwrap();
        assert_eq!(s.playlists().unwrap().len(), 1);
    }

    #[test]
    fn rename_membership_and_history_undo() {
        let (_t, s) = store("rn");
        let id = s.create_playlist("Old").unwrap();
        s.rename_playlist(&id, " New ").unwrap();
        assert!(s.rename_playlist(&id, " ").is_err());
        s.rename_playlist(WATCH_LATER, "Nope").unwrap();
        let pls = s.playlists().unwrap();
        assert_eq!(pls[0].title, s.playlists().unwrap()[0].title);
        assert!(pls.iter().any(|p| p.title == "New"));
        assert!(!pls.iter().any(|p| p.title == "Nope"));
        s.add_to_playlist(&id, &vid("a", "UCa", 0)).unwrap();
        assert_eq!(s.playlists_with("a").unwrap(), std::slice::from_ref(&id));
        s.remove_from_playlist(&id, "a").unwrap();
        assert!(s.playlists_with("a").unwrap().is_empty());
        s.restore_to_playlist(&id, "a", 1.0).unwrap();
        assert_eq!(s.playlists_with("a").unwrap(), [id]);
        s.add_history(&vid("a", "UCa", 0), 1.0).unwrap();
        s.add_history(&vid("b", "UCa", 0), 1.0).unwrap();
        let gone = s.remove_history_video("a").unwrap();
        assert_eq!(gone.len(), 1);
        assert_eq!(s.history(10).unwrap().len(), 1);
        s.restore_history(&gone).unwrap();
        assert_eq!(s.history(10).unwrap().len(), 2);
    }

    #[test]
    fn search_history_is_capped_and_prefix_matched() {
        let (_t, s) = store("sh");
        for i in 0..(SEARCH_HISTORY_MAX + 5) {
            s.record_search(&format!("q{i:03}")).unwrap();
        }
        s.record_search("50%_off").unwrap();
        s.record_search("   ").unwrap();
        let n: i64 = s
            .read(|c| Ok(c.query_row("SELECT count(*) FROM search_history", [], |r| r.get(0))?))
            .unwrap();
        assert_eq!(n, SEARCH_HISTORY_MAX);
        assert_eq!(s.recent_searches("50%", 5).unwrap(), ["50%_off"]);
        assert_eq!(s.recent_searches("q20", 2).unwrap(), ["q204", "q203"]);
        assert!(
            s.recent_searches("q000", 5).unwrap().is_empty(),
            "oldest evicted"
        );
    }

    #[test]
    fn http_cache_stays_under_20_mb() {
        let (_t, s) = store("cache");
        let mb = vec![7u8; 1024 * 1024];
        for i in 0..25 {
            s.cache_put(&format!("https://www.youtube.com/{i}"), &mb, None, 60_000)
                .unwrap();
        }
        assert!(s.cache_bytes().unwrap() <= HTTP_CACHE_MAX_BYTES);
        assert!(
            s.cache_get("https://www.youtube.com/0").unwrap().is_none(),
            "oldest evicted"
        );
        let hit = s.cache_get("https://www.youtube.com/24").unwrap().unwrap();
        assert!(hit.fresh && hit.body.len() == mb.len());
        s.cache_put("https://www.youtube.com/stale", b"x", Some("e1"), -1)
            .unwrap();
        let stale = s
            .cache_get("https://www.youtube.com/stale")
            .unwrap()
            .unwrap();
        assert_eq!((stale.fresh, stale.etag.as_deref()), (false, Some("e1")));
        assert!(
            s.cache_put("u", &vec![0; 21 * 1024 * 1024], None, 1)
                .is_err()
        );
    }

    #[test]
    fn error_log_is_a_ring_of_500() {
        let (_t, s) = store("err");
        for i in 0..(ERROR_LOG_MAX + 3) {
            s.log_error(ErrorEntry {
                at: i,
                kind: "test".into(),
                route: None,
                video_id: None,
                detail: None,
            })
            .unwrap();
        }
        let e = s.errors().unwrap();
        assert_eq!(e.len() as i64, ERROR_LOG_MAX);
        assert_eq!(e[0].at, ERROR_LOG_MAX + 2);
    }

    #[test]
    fn settings_backend_round_trip() {
        let t = TempDb::new("settings");
        {
            let st = std::sync::Arc::new(Store::open(&t.path()).unwrap());
            let s = mica_core::Settings::new(StoreSettings(st));
            s.set::<Accent>(AccentName::Green);
        }
        let st = std::sync::Arc::new(Store::open(&t.path()).unwrap());
        let s = mica_core::Settings::new(StoreSettings(st));
        assert_eq!(s.get::<Accent>(), AccentName::Green);
    }

    #[test]
    fn feed_reports_videos_without_a_channel() {
        let (_t, s) = store("feed-skip");
        let mut orphan = vid("v0", "UCa", 1);
        orphan.channel_id = None;
        assert_eq!(s.put_feed(&[orphan, vid("v1", "UCa", 1)]).unwrap(), 1);
    }

    #[test]
    fn list_limits_are_clamped() {
        let (_t, s) = store("limits");
        s.record_search("a").unwrap();
        assert!(s.recent_searches("", -5).unwrap().is_empty());
        assert_eq!(s.recent_searches("", i64::MAX).unwrap(), ["a"]);
    }

    #[test]
    fn expired_cache_entries_are_purged_on_put() {
        let (_t, s) = store("cache-purge");
        s.cache_put("https://www.youtube.com/old", b"x", None, -1)
            .unwrap();
        s.cache_put("https://www.youtube.com/new", b"y", None, 60_000)
            .unwrap();
        assert!(
            s.cache_get("https://www.youtube.com/old")
                .unwrap()
                .is_none()
        );
        assert!(
            s.cache_get("https://www.youtube.com/new")
                .unwrap()
                .is_some()
        );
    }

    #[test]
    fn reimport_fills_missing_channel_names() {
        let (_t, s) = store("import-fill-channel");
        let mut e = crate::import::ImportedHistory {
            video_id: "dQw4w9WgXcQ".into(),
            title: "Never Gonna Give You Up".into(),
            channel_id: None,
            channel_title: String::new(),
            watched_at_ms: 1_000,
            is_short: false,
        };
        s.import_history_all(std::slice::from_ref(&e)).unwrap();
        e.channel_title = "Rick Astley".into();
        assert_eq!(s.import_history_all(std::slice::from_ref(&e)).unwrap(), 0);
        let h = s.history(10).unwrap();
        assert_eq!(h.len(), 1);
        assert_eq!(h[0].channel, "Rick Astley");
    }

    #[test]
    fn import_history_all_dedupes_preserves_video_and_indexes_fts() {
        let (_t, s) = store("import-hist");
        // Pre-seed a richer video row to confirm import_history_all doesn't clobber it.
        let mut rich = vid("dQw4w9WgXcQ", "UCuAXFkgsw1L7xaCfnd5JJOw", 100);
        rich.title = "Richer Existing Title".into();
        rich.duration_s = Some(212);
        rich.thumb_url = Some("https://i.ytimg.com/vi/dQw4w9WgXcQ/hqdefault.jpg".into());
        s.write(move |c| {
            upsert_video(c, &rich, 100)?;
            Ok(())
        })
        .unwrap();

        let entries = vec![
            crate::import::ImportedHistory {
                video_id: "dQw4w9WgXcQ".into(),
                title: "Basic Imported Title".into(),
                channel_id: Some("UCuAXFkgsw1L7xaCfnd5JJOw".into()),
                channel_title: "Rick".into(),
                watched_at_ms: 1_700_000_000_000,
                is_short: false,
            },
            crate::import::ImportedHistory {
                video_id: "abcdefghijk".into(),
                title: "SQLite Internals Deep Dive".into(),
                channel_id: Some("UCsBjURrPoezykLs9EqgamOA".into()),
                channel_title: "Fireship".into(),
                watched_at_ms: 1_700_000_001_000,
                is_short: true,
            },
        ];

        assert_eq!(s.import_history_all(&entries).unwrap(), 2);
        // Re-importing the exact same entries inserts nothing.
        assert_eq!(s.import_history_all(&entries).unwrap(), 0);

        // Richer existing video row was preserved.
        let (title, dur, thumb): (String, Option<i64>, Option<String>) = s
            .read(|c| {
                Ok(c.query_row(
                    "SELECT title, duration_s, thumb_url FROM video WHERE id = 'dQw4w9WgXcQ'",
                    [],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )?)
            })
            .unwrap();
        assert_eq!(title, "Richer Existing Title");
        assert_eq!(dur, Some(212));
        assert_eq!(
            thumb.as_deref(),
            Some("https://i.ytimg.com/vi/dQw4w9WgXcQ/hqdefault.jpg")
        );

        // FTS index works via the history_ai trigger.
        let fts_hits: Vec<String> = s
            .search_history_entries("internals", 10)
            .unwrap()
            .into_iter()
            .map(|h| h.video_id)
            .collect();
        assert_eq!(fts_hits, ["abcdefghijk"]);

        // The Short flag is stored and read back with the channel id.
        let prof = s.history_profile(10).unwrap();
        let short = prof.iter().find(|p| p.video_id == "abcdefghijk").unwrap();
        assert!(short.is_short);
        assert_eq!(
            short.channel_id.as_deref(),
            Some("UCsBjURrPoezykLs9EqgamOA")
        );
        assert!(
            !prof
                .iter()
                .find(|p| p.video_id == "dQw4w9WgXcQ")
                .unwrap()
                .is_short
        );
    }

    /// Manual test helper: `MICA_SEED_JSON=account.json MICA_SEED_DIR=folder cargo test -p
    /// mica-store seed_account_json -- --ignored` fills `folder/mica.db` the way the account
    /// import does.
    #[test]
    #[ignore]
    fn seed_account_json() {
        let (Ok(json), Ok(dir)) = (
            std::env::var("MICA_SEED_JSON"),
            std::env::var("MICA_SEED_DIR"),
        ) else {
            return;
        };
        std::fs::create_dir_all(&dir).unwrap();
        let plan =
            crate::import::parse_account_import_json(&std::fs::read_to_string(json).unwrap())
                .unwrap();
        let s = Store::open(&std::path::Path::new(&dir).join("mica.db")).unwrap();
        let n = s
            .import_account_all(&plan.channels, &plan.history, &plan.watch_later)
            .unwrap();
        eprintln!("seeded {n:?}");
    }

    #[test]
    fn import_searches_all_respects_cap_and_dedupes() {
        let (_t, s) = store("import-searches");
        let base = now_ms() - 10_000_000;
        let queries: Vec<(String, i64)> = (0..(SEARCH_HISTORY_MAX + 15))
            .map(|i| (format!("query-{i:03}"), base + i * 1000))
            .collect();
        assert_eq!(
            s.import_searches_all(&queries).unwrap(),
            (SEARCH_HISTORY_MAX + 15) as usize
        );
        let count: i64 = s
            .read(|c| Ok(c.query_row("SELECT count(*) FROM search_history", [], |r| r.get(0))?))
            .unwrap();
        assert_eq!(count, SEARCH_HISTORY_MAX);
        // Re-importing an existing query returns 0 new.
        assert_eq!(
            s.import_searches_all(&[("query-214".to_owned(), base), ("  ".to_owned(), base)])
                .unwrap(),
            0
        );
        // The newest by time are retained, an older re-import does not move them.
        assert_eq!(s.recent_searches("query-214", 1).unwrap(), ["query-214"]);
        assert!(s.recent_searches("query-000", 1).unwrap().is_empty());
    }

    #[test]
    fn imported_searches_never_outrank_or_delete_the_users_own() {
        let (_t, s) = store("import-searches-order");
        s.record_search("my own search").unwrap();
        // Takeout lists newest first.
        let base = now_ms() - 100_000_000;
        let queries: Vec<(String, i64)> = (0..300)
            .map(|i| (format!("old-{i:03}"), base - i * 1000))
            .collect();
        s.import_searches_all(&queries).unwrap();
        assert_eq!(s.recent_searches("my own", 5).unwrap(), ["my own search"]);
        assert_eq!(s.recent_searches("old-000", 5).unwrap(), ["old-000"]);
        assert!(s.recent_searches("old-299", 5).unwrap().is_empty());
        // Importing a query the user already made keeps its time and count.
        s.import_searches_all(&[("my own search".to_owned(), base)])
            .unwrap();
        let (count, at): (i64, i64) = s
            .read(|c| {
                Ok(c.query_row(
                    "SELECT count, last_used_at FROM search_history WHERE query = 'my own search'",
                    [],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )?)
            })
            .unwrap();
        assert_eq!(count, 1);
        assert!(at > base);
    }

    #[test]
    fn account_import_keeps_unsubscribed_channels_unsubscribed() {
        let (_t, s) = store("import-account");
        let ch = |id: &str| ChannelRow {
            id: id.into(),
            title: id.into(),
            handle: None,
            avatar_url: None,
        };
        s.subscribe_all(&[ch("UCaaaaaaaaaaaaaaaaaaaaaa")], "manual")
            .unwrap();
        s.unsubscribe("UCaaaaaaaaaaaaaaaaaaaaaa").unwrap();
        let h = crate::import::ImportedHistory {
            video_id: "dQw4w9WgXcQ".into(),
            title: "t".into(),
            channel_id: None,
            channel_title: String::new(),
            watched_at_ms: 0,
            is_short: false,
        };
        let (subs, hist, wl) = s
            .import_account_all(
                &[
                    ch("UCaaaaaaaaaaaaaaaaaaaaaa"),
                    ch("UCbbbbbbbbbbbbbbbbbbbbbb"),
                ],
                &[h.clone(), h],
                &[],
            )
            .unwrap();
        assert_eq!((subs, hist, wl), (1, 1, 0));
        let ids: Vec<String> = s
            .subscriptions()
            .unwrap()
            .into_iter()
            .map(|c| c.id)
            .collect();
        assert_eq!(ids, ["UCbbbbbbbbbbbbbbbbbbbbbb"]);
    }

    #[test]
    fn import_watch_later_all_adds_skips_existing_and_restores_deleted() {
        let (_t, s) = store("import-wl");
        let v1 = vid("aaaaaaaaaaa", "UCa", 1);
        let v2 = vid("bbbbbbbbbbb", "UCb", 2);
        let v3 = vid("ccccccccccc", "UCc", 3);

        assert_eq!(
            s.import_watch_later_all(&[v1.clone(), v2.clone()]).unwrap(),
            2
        );
        assert_eq!(
            s.import_watch_later_all(&[v1.clone(), v2.clone()]).unwrap(),
            0
        );

        s.remove_from_playlist(WATCH_LATER, &v1.id).unwrap();
        assert_eq!(s.playlist_items(WATCH_LATER).unwrap().len(), 1);

        // Restores deleted v1 and appends v3.
        assert_eq!(
            s.import_watch_later_all(&[v1.clone(), v3.clone()]).unwrap(),
            2
        );
        let ids: Vec<String> = s
            .playlist_items(WATCH_LATER)
            .unwrap()
            .into_iter()
            .map(|(v, _)| v.id)
            .collect();
        assert_eq!(ids, ["bbbbbbbbbbb", "aaaaaaaaaaa", "ccccccccccc"]);
    }
}
