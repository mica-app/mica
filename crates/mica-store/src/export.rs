//! `mica-export` version 1 (technical plan §5, `docs/export-format.md`): one JSON file with
//! every user-owned record. Records carry `updated_at` and `deleted`, and importing merges
//! by `updated_at` (newer wins), so the same records can feed 1.1 sync. The visitor id is
//! never exported.

use crate::data::upsert_video;
use crate::{Result, Store, StoreError, VideoRow, WATCH_LATER, now_ms};
use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

pub const FORMAT: &str = "mica-export";
pub const VERSION: u32 = 1;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ExportV1 {
    pub format: String,
    pub version: u32,
    pub exported_at: i64,
    pub app_version: String,
    #[serde(default)]
    pub subscriptions: Vec<SubscriptionRec>,
    /// Every playlist except Watch later.
    #[serde(default)]
    pub playlists: Vec<PlaylistRec>,
    #[serde(default)]
    pub watch_later: Vec<ItemRec>,
    #[serde(default)]
    pub history: Vec<HistoryRec>,
    #[serde(default)]
    pub progress: Vec<ProgressRec>,
    #[serde(default)]
    pub blocked_channels: Vec<BlockedRec>,
    #[serde(default)]
    pub hidden_videos: Vec<HiddenRec>,
    /// Setting key to its JSON value.
    #[serde(default)]
    pub settings: BTreeMap<String, Value>,
    /// Command id to its rebound keys.
    #[serde(default)]
    pub shortcuts: BTreeMap<String, Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SubscriptionRec {
    pub channel_id: String,
    pub title: String,
    pub handle: Option<String>,
    pub avatar_url: Option<String>,
    pub added_at: i64,
    pub source: String,
    pub updated_at: i64,
    pub deleted: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PlaylistRec {
    pub id: String,
    pub title: String,
    pub created_at: i64,
    pub updated_at: i64,
    pub deleted: bool,
    pub items: Vec<ItemRec>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ItemRec {
    pub video_id: String,
    pub title: String,
    pub channel_id: Option<String>,
    pub channel_title: Option<String>,
    pub position: f64,
    pub added_at: i64,
    pub updated_at: i64,
    pub deleted: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HistoryRec {
    pub video_id: String,
    pub title: String,
    pub channel: String,
    pub watched_at: i64,
    pub seconds_watched: f64,
    pub updated_at: i64,
    pub deleted: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProgressRec {
    pub video_id: String,
    pub position_s: f64,
    pub duration_s: Option<f64>,
    pub finished: bool,
    pub updated_at: i64,
    pub deleted: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BlockedRec {
    pub channel_id: String,
    pub title: String,
    pub added_at: i64,
    pub updated_at: i64,
    pub deleted: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HiddenRec {
    pub video_id: String,
    pub reason: String,
    pub added_at: i64,
    pub updated_at: i64,
    pub deleted: bool,
}

/// How many records an import added or changed, per kind.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ImportCounts {
    pub subscriptions: usize,
    pub playlists: usize,
    pub playlist_items: usize,
    pub history: usize,
    pub progress: usize,
    pub blocked_channels: usize,
    pub hidden_videos: usize,
    pub settings: usize,
}

/// Parse an export, refusing other formats and newer versions with a plain message.
pub fn parse(bytes: &[u8]) -> Result<ExportV1> {
    #[derive(Deserialize)]
    struct Head {
        format: String,
        version: u32,
    }
    let h: Head = serde_json::from_slice(bytes)
        .map_err(|_| StoreError::Import("this is not a Mica export file".into()))?;
    if h.format != FORMAT {
        return Err(StoreError::Import("this is not a Mica export file".into()));
    }
    if h.version > VERSION {
        return Err(StoreError::Import(format!(
            "this file is from a newer Mica (export version {}); update Mica to import it",
            h.version
        )));
    }
    serde_json::from_slice(bytes)
        .map_err(|e| StoreError::Import(format!("the file is damaged ({})", damage(&e))))
}

/// The error category only: serde messages can quote the file's contents.
fn damage(e: &serde_json::Error) -> &'static str {
    use serde_json::error::Category;
    match e.classify() {
        Category::Io => "read error",
        Category::Syntax => "syntax",
        Category::Data => "unexpected data",
        Category::Eof => "cut short",
    }
}

fn items(c: &Connection, playlist: &str) -> rusqlite::Result<Vec<ItemRec>> {
    let mut s = c.prepare(
        "SELECT i.video_id, coalesce(v.title, ''), v.channel_id, v.channel_title, i.position,
                i.added_at, i.updated_at, i.deleted
         FROM playlist_item i LEFT JOIN video v ON v.id = i.video_id
         WHERE i.playlist_id = ?1 ORDER BY i.position",
    )?;
    s.query_map([playlist], |r| {
        Ok(ItemRec {
            video_id: r.get(0)?,
            title: r.get(1)?,
            channel_id: r.get(2)?,
            channel_title: r.get(3)?,
            position: r.get(4)?,
            added_at: r.get(5)?,
            updated_at: r.get(6)?,
            deleted: r.get(7)?,
        })
    })?
    .collect()
}

fn rows<T>(
    c: &Connection,
    sql: &str,
    f: impl FnMut(&rusqlite::Row) -> rusqlite::Result<T>,
) -> rusqlite::Result<Vec<T>> {
    c.prepare(sql)?.query_map([], f)?.collect()
}

fn json_map(c: &Connection, sql: &str) -> rusqlite::Result<BTreeMap<String, Value>> {
    let pairs: Vec<(String, String)> = rows(c, sql, |r| Ok((r.get(0)?, r.get(1)?)))?;
    Ok(pairs
        .into_iter()
        .filter_map(|(k, v)| Some((k, serde_json::from_str(&v).ok()?)))
        .collect())
}

impl Store {
    /// Everything the user owns, tombstones included.
    pub fn export_v1(&self, app_version: &str) -> Result<ExportV1> {
        let app_version = app_version.to_owned();
        self.read(|c| {
            let subscriptions = rows(
                c,
                "SELECT s.channel_id, ch.title, ch.handle, ch.avatar_url, s.added_at, s.source,
                        s.updated_at, s.deleted
                 FROM subscription s JOIN channel ch ON ch.id = s.channel_id ORDER BY s.added_at",
                |r| {
                    Ok(SubscriptionRec {
                        channel_id: r.get(0)?,
                        title: r.get(1)?,
                        handle: r.get(2)?,
                        avatar_url: r.get(3)?,
                        added_at: r.get(4)?,
                        source: r.get(5)?,
                        updated_at: r.get(6)?,
                        deleted: r.get(7)?,
                    })
                },
            )?;
            let mut playlists = rows(
                c,
                "SELECT id, title, created_at, updated_at, deleted FROM playlist
                 WHERE kind = 'local' ORDER BY created_at",
                |r| {
                    Ok(PlaylistRec {
                        id: r.get(0)?,
                        title: r.get(1)?,
                        created_at: r.get(2)?,
                        updated_at: r.get(3)?,
                        deleted: r.get(4)?,
                        items: vec![],
                    })
                },
            )?;
            for p in &mut playlists {
                p.items = items(c, &p.id)?;
            }
            Ok(ExportV1 {
                format: FORMAT.into(),
                version: VERSION,
                exported_at: now_ms(),
                app_version,
                subscriptions,
                playlists,
                watch_later: items(c, WATCH_LATER)?,
                history: rows(
                    c,
                    "SELECT video_id, title, channel, watched_at, seconds_watched, updated_at, deleted
                     FROM history ORDER BY watched_at",
                    |r| {
                        Ok(HistoryRec {
                            video_id: r.get(0)?,
                            title: r.get(1)?,
                            channel: r.get(2)?,
                            watched_at: r.get(3)?,
                            seconds_watched: r.get(4)?,
                            updated_at: r.get(5)?,
                            deleted: r.get(6)?,
                        })
                    },
                )?,
                progress: rows(
                    c,
                    "SELECT video_id, position_s, duration_s, finished, updated_at, deleted FROM progress",
                    |r| {
                        Ok(ProgressRec {
                            video_id: r.get(0)?,
                            position_s: r.get(1)?,
                            duration_s: r.get(2)?,
                            finished: r.get(3)?,
                            updated_at: r.get(4)?,
                            deleted: r.get(5)?,
                        })
                    },
                )?,
                blocked_channels: rows(
                    c,
                    "SELECT channel_id, title, added_at, updated_at, deleted FROM blocked_channel",
                    |r| {
                        Ok(BlockedRec {
                            channel_id: r.get(0)?,
                            title: r.get(1)?,
                            added_at: r.get(2)?,
                            updated_at: r.get(3)?,
                            deleted: r.get(4)?,
                        })
                    },
                )?,
                hidden_videos: rows(
                    c,
                    "SELECT video_id, reason, added_at, updated_at, deleted FROM hidden_video",
                    |r| {
                        Ok(HiddenRec {
                            video_id: r.get(0)?,
                            reason: r.get(1)?,
                            added_at: r.get(2)?,
                            updated_at: r.get(3)?,
                            deleted: r.get(4)?,
                        })
                    },
                )?,
                settings: json_map(
                    c,
                    "SELECT key, value FROM setting WHERE key != 'visitor_data' ORDER BY key",
                )?,
                shortcuts: json_map(c, "SELECT command_id, keys FROM shortcut ORDER BY command_id")?,
            })
        })
    }

    /// Merge an export into this database in one transaction: a record replaces the
    /// local one only if its `updated_at` is newer.
    pub fn import_v1(&self, e: ExportV1) -> Result<ImportCounts> {
        if e.format != FORMAT || e.version > VERSION {
            return Err(StoreError::Import("unsupported export".into()));
        }
        self.write(move |c| {
            let t = c.transaction()?;
            let n = merge(&t, &e)?;
            t.commit()?;
            Ok(n)
        })
    }
}

fn merge(t: &Connection, e: &ExportV1) -> rusqlite::Result<ImportCounts> {
    let mut n = ImportCounts::default();
    let now = now_ms();
    for s in &e.subscriptions {
        t.execute(
            "INSERT INTO channel (id, title, handle, avatar_url, fetched_at) VALUES (?1, ?2, ?3, ?4, 0)
             ON CONFLICT(id) DO NOTHING",
            params![s.channel_id, s.title, s.handle, s.avatar_url],
        )?;
        n.subscriptions += t.execute(
            "INSERT INTO subscription (channel_id, added_at, source, updated_at, deleted)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(channel_id) DO UPDATE SET deleted = excluded.deleted,
                 updated_at = excluded.updated_at WHERE excluded.updated_at > updated_at",
            params![s.channel_id, s.added_at, s.source, s.updated_at, s.deleted],
        )?;
    }
    let item = |pl: &str, i: &ItemRec| -> rusqlite::Result<usize> {
        upsert_video(
            t,
            &VideoRow {
                id: i.video_id.clone(),
                title: i.title.clone(),
                channel_id: i.channel_id.clone(),
                channel_title: i.channel_title.clone(),
                ..VideoRow::default()
            },
            now,
        )?;
        t.execute(
            "INSERT INTO playlist_item (playlist_id, video_id, position, added_at, updated_at, deleted)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(playlist_id, video_id) DO UPDATE SET position = excluded.position,
                 deleted = excluded.deleted, updated_at = excluded.updated_at
                 WHERE excluded.updated_at > updated_at",
            params![pl, i.video_id, i.position, i.added_at, i.updated_at, i.deleted],
        )
    };
    for p in &e.playlists {
        n.playlists += t.execute(
            "INSERT INTO playlist (id, kind, title, created_at, updated_at, deleted)
             VALUES (?1, 'local', ?2, ?3, ?4, ?5)
             ON CONFLICT(id) DO UPDATE SET title = excluded.title, deleted = excluded.deleted,
                 updated_at = excluded.updated_at WHERE excluded.updated_at > updated_at",
            params![p.id, p.title, p.created_at, p.updated_at, p.deleted],
        )?;
        for i in &p.items {
            n.playlist_items += item(&p.id, i)?;
        }
    }
    for i in &e.watch_later {
        n.playlist_items += item(WATCH_LATER, i)?;
    }
    for h in &e.history {
        // History rows have local ids; (video, time) identifies an entry across devices.
        let updated = t.execute(
            "UPDATE history SET deleted = ?3, updated_at = ?4
             WHERE video_id = ?1 AND watched_at = ?2 AND updated_at < ?4",
            params![h.video_id, h.watched_at, h.deleted, h.updated_at],
        )?;
        let exists: bool = t.query_row(
            "SELECT count(*) > 0 FROM history WHERE video_id = ?1 AND watched_at = ?2",
            params![h.video_id, h.watched_at],
            |r| r.get(0),
        )?;
        n.history += if exists {
            updated
        } else {
            t.execute(
                "INSERT INTO history (video_id, title, channel, watched_at, seconds_watched, updated_at, deleted)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![h.video_id, h.title, h.channel, h.watched_at, h.seconds_watched, h.updated_at, h.deleted],
            )?
        };
    }
    for p in &e.progress {
        n.progress += t.execute(
            "INSERT INTO progress (video_id, position_s, duration_s, finished, updated_at, deleted)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(video_id) DO UPDATE SET position_s = excluded.position_s,
                 duration_s = excluded.duration_s, finished = excluded.finished,
                 deleted = excluded.deleted, updated_at = excluded.updated_at
                 WHERE excluded.updated_at > updated_at",
            params![
                p.video_id,
                p.position_s,
                p.duration_s,
                p.finished,
                p.updated_at,
                p.deleted
            ],
        )?;
    }
    for b in &e.blocked_channels {
        n.blocked_channels += t.execute(
            "INSERT INTO blocked_channel (channel_id, title, added_at, updated_at, deleted)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(channel_id) DO UPDATE SET deleted = excluded.deleted,
                 updated_at = excluded.updated_at WHERE excluded.updated_at > updated_at",
            params![b.channel_id, b.title, b.added_at, b.updated_at, b.deleted],
        )?;
    }
    for h in &e.hidden_videos {
        n.hidden_videos += t.execute(
            "INSERT INTO hidden_video (video_id, reason, added_at, updated_at, deleted)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(video_id) DO UPDATE SET deleted = excluded.deleted,
                 updated_at = excluded.updated_at WHERE excluded.updated_at > updated_at",
            params![h.video_id, h.reason, h.added_at, h.updated_at, h.deleted],
        )?;
    }
    // Settings and shortcuts carry no per-key time in the file: the export's own time
    // stands in, so a newer local change is kept.
    for (k, v) in e
        .settings
        .iter()
        .filter(|(k, _)| k.as_str() != "visitor_data")
    {
        n.settings += t.execute(
            "INSERT INTO setting (key, value, updated_at) VALUES (?1, ?2, ?3)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at
                 WHERE excluded.updated_at > updated_at",
            params![k, v.to_string(), e.exported_at],
        )?;
    }
    for (k, v) in &e.shortcuts {
        t.execute(
            "INSERT INTO shortcut (command_id, keys, updated_at) VALUES (?1, ?2, ?3)
             ON CONFLICT(command_id) DO UPDATE SET keys = excluded.keys, updated_at = excluded.updated_at
                 WHERE excluded.updated_at > updated_at",
            params![k, v.to_string(), e.exported_at],
        )?;
    }
    Ok(n)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::TempDb;
    use crate::{ChannelRow, ErrorEntry};

    fn v(id: &str) -> VideoRow {
        VideoRow {
            id: id.into(),
            title: format!("Video {id}"),
            channel_id: Some("UCa".into()),
            channel_title: Some("A".into()),
            ..VideoRow::default()
        }
    }

    #[test]
    fn export_then_import_into_an_empty_store() {
        let (ta, tb) = (TempDb::new("exp-a"), TempDb::new("exp-b"));
        let a = Store::open(&ta.path()).unwrap();
        let ch = ChannelRow {
            id: "UCa".into(),
            title: "A".into(),
            handle: Some("@a".into()),
            avatar_url: None,
        };
        a.subscribe(&ch, "manual").unwrap();
        a.subscribe(
            &ChannelRow {
                id: "UCgone".into(),
                title: "Gone".into(),
                handle: None,
                avatar_url: None,
            },
            "manual",
        )
        .unwrap();
        a.unsubscribe("UCgone").unwrap();
        let pl = a.create_playlist("Mix").unwrap();
        a.add_to_playlist(&pl, &v("v1")).unwrap();
        a.add_to_playlist(WATCH_LATER, &v("v2")).unwrap();
        a.add_history(&v("v3"), 12.0).unwrap();
        a.block_channel(
            &ChannelRow {
                id: "UCx".into(),
                title: "X".into(),
                handle: None,
                avatar_url: None,
            },
            true,
        )
        .unwrap();
        a.hide_video("v9", true).unwrap();
        a.put_setting("theme", "\"paper\"").unwrap();
        a.set_visitor_data("CgtSECRETish").unwrap();
        a.log_error(ErrorEntry {
            at: 1,
            kind: "k".into(),
            route: None,
            video_id: None,
            detail: None,
        })
        .unwrap();

        let e = a.export_v1("0.1.0").unwrap();
        let json = serde_json::to_vec(&e).unwrap();
        assert!(
            !String::from_utf8_lossy(&json).contains("CgtSECRETish"),
            "visitor id leaked"
        );
        assert_eq!(e.subscriptions.len(), 2, "tombstones are exported");

        let b = Store::open(&tb.path()).unwrap();
        let n = b.import_v1(parse(&json).unwrap()).unwrap();
        assert_eq!(n.subscriptions, 2);
        assert_eq!(b.subscriptions().unwrap(), vec![ch]);
        assert_eq!(b.playlists().unwrap().len(), 2);
        assert_eq!(b.playlist_items(&pl).unwrap()[0].0.title, "Video v1");
        assert_eq!(b.playlist_items(WATCH_LATER).unwrap()[0].0.id, "v2");
        assert_eq!(b.history(5).unwrap()[0].video_id, "v3");
        assert_eq!(b.blocked_channels().unwrap()[0].id, "UCx");
        assert_eq!(b.hidden_videos().unwrap(), ["v9"]);
        assert_eq!(
            b.setting_rows().unwrap(),
            [("theme".into(), "\"paper\"".into())]
        );
        assert_eq!(b.visitor_data().unwrap(), None);
        assert!(
            b.errors().unwrap().is_empty(),
            "the error log is not exported"
        );

        // Importing the same file again changes nothing.
        let again = b.import_v1(parse(&json).unwrap()).unwrap();
        assert_eq!(again, ImportCounts::default());
    }

    #[test]
    fn newer_local_records_win() {
        let t = TempDb::new("exp-merge");
        let s = Store::open(&t.path()).unwrap();
        let ch = ChannelRow {
            id: "UCa".into(),
            title: "A".into(),
            handle: None,
            avatar_url: None,
        };
        s.subscribe(&ch, "manual").unwrap();
        let mut e = s.export_v1("0.1.0").unwrap();
        // An older file says "unsubscribed"; the local, newer subscription stays.
        e.subscriptions[0].deleted = true;
        e.subscriptions[0].updated_at -= 1000;
        s.import_v1(e.clone()).unwrap();
        assert!(s.is_subscribed("UCa").unwrap());
        // A newer one wins.
        e.subscriptions[0].updated_at += 10_000;
        s.import_v1(e).unwrap();
        assert!(!s.is_subscribed("UCa").unwrap());
    }

    #[test]
    fn parse_refuses_other_files_and_newer_versions() {
        assert!(matches!(parse(b"{}"), Err(StoreError::Import(_))));
        assert!(matches!(parse(b"not json"), Err(StoreError::Import(_))));
        let other = br#"{"format":"freetube","version":1}"#;
        assert!(parse(other).is_err());
        let newer = br#"{"format":"mica-export","version":2,"exported_at":0,"app_version":"9"}"#;
        let Err(StoreError::Import(m)) = parse(newer) else {
            panic!()
        };
        assert!(m.contains("newer Mica"));
        let minimal =
            br#"{"format":"mica-export","version":1,"exported_at":0,"app_version":"0.1.0"}"#;
        assert!(parse(minimal).unwrap().subscriptions.is_empty());
    }
}
