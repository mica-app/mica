//! Writing imported rows, a batch per transaction. A watch is told apart by video and time, so
//! a second import of the same file adds nothing, and a deleted History entry stays deleted.

use rusqlite::params;

use crate::data::SEARCH_HISTORY_MAX;
use crate::{Result, Store, StoreError, now_ms};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Watch {
    pub video_id: String,
    pub title: String,
    pub channel: String,
    pub at: i64,
}

/// What the taste profile reads, newest first, from the History and the music kept apart.
#[derive(Debug, Clone, PartialEq)]
pub struct TasteWatch {
    pub video_id: String,
    pub title: String,
    pub channel: String,
    pub at: i64,
    pub seconds_watched: f64,
    pub duration_s: Option<f64>,
    pub music: bool,
}

impl Store {
    /// New History entries from an import; returns how many were new.
    pub fn import_watches(&self, rows: Vec<Watch>) -> Result<usize> {
        self.write(move |c| {
            let t = c.transaction()?;
            let now = now_ms();
            let mut n = 0;
            {
                let mut s = t.prepare_cached(
                    "INSERT INTO history (video_id, title, channel, watched_at, seconds_watched, updated_at)
                     SELECT ?1, ?2, ?3, ?4, 0, ?5
                     WHERE NOT EXISTS (SELECT 1 FROM history WHERE video_id = ?1 AND watched_at = ?4)",
                )?;
                for w in &rows {
                    n += s.execute(params![w.video_id, w.title, w.channel, w.at, now])?;
                }
            }
            t.commit()?;
            Ok(n)
        })
    }

    /// YouTube Music watches: kept for taste only.
    pub fn import_music(&self, rows: Vec<Watch>) -> Result<usize> {
        self.write(move |c| {
            let t = c.transaction()?;
            let mut n = 0;
            {
                let mut s = t.prepare_cached(
                    "INSERT OR IGNORE INTO music_watch (video_id, watched_at, title, channel)
                     VALUES (?1, ?2, ?3, ?4)",
                )?;
                for w in &rows {
                    n += s.execute(params![w.video_id, w.at, w.title, w.channel])?;
                }
            }
            t.commit()?;
            Ok(n)
        })
    }

    /// Imported searches, newest first. All feed taste; the newest ones also go to the
    /// suggestion list (which holds 200).
    pub fn import_searches(
        &self,
        rows: Vec<(String, i64)>,
        suggest: bool,
        learn: bool,
    ) -> Result<usize> {
        self.write(move |c| {
            let t = c.transaction()?;
            let mut n = 0;
            {
                let mut s =
                    t.prepare_cached("INSERT OR IGNORE INTO import_search (query, at) VALUES (?1, ?2)")?;
                let mut sug = t.prepare_cached(
                    "INSERT OR IGNORE INTO search_history (query, last_used_at, count) VALUES (?1, ?2, 1)",
                )?;
                for (q, at) in rows.iter().filter(|_| learn) {
                    n += s.execute(params![q, at])?;
                }
                if suggest {
                    for (q, at) in rows.iter().take(SEARCH_HISTORY_MAX as usize) {
                        let added = sug.execute(params![q, at])?;
                        if !learn {
                            n += added;
                        }
                    }
                }
            }
            t.commit()?;
            Ok(n)
        })
    }

    /// One imported playlist: added to the playlist of the same name when there is one.
    /// Videos only have their ids; a title already known from History is used.
    pub fn import_playlist(&self, title: &str, videos: Vec<(String, i64)>) -> Result<usize> {
        let title = title.trim().to_owned();
        if title.is_empty() {
            return Err(StoreError::InvalidInput("playlist title"));
        }
        self.write(move |c| {
            let t = c.transaction()?;
            let now = now_ms();
            let found: Option<String> = if title.eq_ignore_ascii_case("watch later") {
                Some(crate::WATCH_LATER.to_owned())
            } else {
                rusqlite::OptionalExtension::optional(t.query_row(
                    "SELECT id FROM playlist WHERE kind = 'local' AND deleted = 0
                     AND lower(title) = lower(?1) LIMIT 1",
                    [&title],
                    |r| r.get(0),
                ))?
            };
            let pl = match found {
                Some(id) => id,
                None => {
                    let id = uuid::Uuid::now_v7().to_string();
                    t.execute(
                        "INSERT INTO playlist (id, kind, title, created_at, updated_at)
                         VALUES (?1, 'local', ?2, ?3, ?3)",
                        params![id, title, now],
                    )?;
                    id
                }
            };
            let mut next: f64 = t.query_row(
                "SELECT coalesce(max(position), 0) FROM playlist_item WHERE playlist_id = ?1",
                [&pl],
                |r| r.get(0),
            )?;
            let mut n = 0;
            {
                let mut v = t.prepare_cached(
                    "INSERT OR IGNORE INTO video (id, title, fetched_at)
                     VALUES (?1, coalesce((SELECT title FROM history WHERE video_id = ?1 AND title <> '' LIMIT 1), ?1), ?2)",
                )?;
                let mut i = t.prepare_cached(
                    "INSERT OR IGNORE INTO playlist_item (playlist_id, video_id, position, added_at, updated_at)
                     VALUES (?1, ?2, ?3, ?4, ?4)",
                )?;
                for (vid, at) in &videos {
                    v.execute(params![vid, now])?;
                    next += 1.0;
                    n += i.execute(params![pl, vid, next, (*at).clamp(0, now)])?;
                }
            }
            if n > 0 {
                t.execute("UPDATE playlist SET updated_at = ?2 WHERE id = ?1", params![pl, now])?;
            }
            t.commit()?;
            Ok(n)
        })
    }

    /// The stored taste profile, if one was built.
    pub fn taste_load(&self) -> Result<Option<String>> {
        self.read(|c| {
            Ok(rusqlite::OptionalExtension::optional(c.query_row(
                "SELECT json FROM taste WHERE id = 1",
                [],
                |r| r.get(0),
            ))?)
        })
    }

    pub fn taste_save(&self, json: &str) -> Result<()> {
        let json = json.to_owned();
        self.write(move |c| {
            c.execute(
                "INSERT INTO taste (id, json, built_at) VALUES (1, ?1, ?2)
                 ON CONFLICT(id) DO UPDATE SET json = excluded.json, built_at = excluded.built_at",
                params![json, now_ms()],
            )?;
            Ok(())
        })
    }

    pub fn taste_clear(&self) -> Result<()> {
        self.write(|c| {
            c.execute("DELETE FROM taste", [])?;
            Ok(())
        })
    }

    /// Everything the profile is built from, in chunks of 5,000 so other reads can
    /// go between them: the newest `limit` watches (History and music), and all searches.
    /// `f` gets each watch; return false to stop.
    pub fn taste_inputs(
        &self,
        limit: usize,
        mut watch: impl FnMut(TasteWatch) -> bool,
        mut search: impl FnMut(String, i64),
    ) -> Result<()> {
        let mut cursor = i64::MAX;
        let mut left = limit;
        'h: while left > 0 {
            let chunk = left.min(5000) as i64;
            let rows: Vec<(i64, TasteWatch)> = self.read(|c| {
                let mut s = c.prepare_cached(
                    "SELECT h.id, h.title, h.channel, h.watched_at, h.seconds_watched, v.duration_s, h.video_id
                     FROM history h LEFT JOIN video v ON v.id = h.video_id
                     WHERE h.deleted = 0 AND h.id < ?1 AND h.title <> '' ORDER BY h.id DESC LIMIT ?2",
                )?;
                let r = s.query_map(params![cursor, chunk], |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        TasteWatch {
                            title: r.get(1)?,
                            channel: r.get(2)?,
                            at: r.get(3)?,
                            seconds_watched: r.get(4)?,
                            duration_s: r.get::<_, Option<f64>>(5)?,
                            video_id: r.get(6)?,
                            music: false,
                        },
                    ))
                })?;
                crate::data::collect(r)
            })?;
            if rows.is_empty() {
                break;
            }
            left = left.saturating_sub(rows.len());
            for (id, w) in rows {
                cursor = id;
                if !watch(w) {
                    break 'h;
                }
            }
        }
        let mut rowid = i64::MAX;
        let mut left = limit;
        while left > 0 {
            let chunk = left.min(5000) as i64;
            let rows: Vec<(i64, TasteWatch)> = self.read(|c| {
                let mut s = c.prepare_cached(
                    "SELECT rowid, title, channel, watched_at, video_id FROM music_watch
                     WHERE rowid < ?1 ORDER BY rowid DESC LIMIT ?2",
                )?;
                let r = s.query_map(params![rowid, chunk], |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        TasteWatch {
                            title: r.get(1)?,
                            channel: r.get(2)?,
                            at: r.get(3)?,
                            seconds_watched: 0.0,
                            duration_s: None,
                            video_id: r.get(4)?,
                            music: true,
                        },
                    ))
                })?;
                crate::data::collect(r)
            })?;
            if rows.is_empty() {
                break;
            }
            left = left.saturating_sub(rows.len());
            for (id, w) in rows {
                rowid = id;
                if !watch(w) {
                    return Ok(());
                }
            }
        }
        let searches: Vec<(String, i64)> = self.read(|c| {
            let mut s =
                c.prepare("SELECT query, at FROM import_search ORDER BY at DESC LIMIT 100000")?;
            crate::data::collect(s.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?)
        })?;
        let mut seen: std::collections::HashSet<(String, i64)> = std::collections::HashSet::new();
        for (q, at) in searches {
            seen.insert((q.clone(), at));
            search(q, at);
        }
        let live: Vec<(String, i64)> = self.read(|c| {
            let mut s = c.prepare("SELECT query, last_used_at FROM search_history")?;
            crate::data::collect(s.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?)
        })?;
        for (q, at) in live {
            if !seen.contains(&(q.clone(), at)) {
                search(q, at);
            }
        }
        Ok(())
    }
}
