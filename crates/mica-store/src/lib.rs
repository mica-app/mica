//! mica-store (technical plan §5): one SQLite file in WAL mode with foreign keys on,
//! schema versioned by `user_version`, migrations embedded from `migrations/*.sql`.
//! Writes go through one writer thread fed by a channel; reads use their own connection.
//! Call `Store` methods from the runtime's blocking pool, never from the main thread.

mod data;
pub mod export;

pub use data::*;

use rusqlite::Connection;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::mpsc;
use std::thread::JoinHandle;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum StoreError {
    #[error("database: {0}")]
    Sql(String),
    #[error("file: {0}")]
    Io(String),
    /// The file was written by a newer Mica; it is left untouched (§5 downgrade policy).
    #[error("this data is from a newer Mica (schema {found}, this version knows {known})")]
    NewerVersion { found: u32, known: u32 },
    #[error("the database writer has stopped")]
    WriterGone,
    #[error("invalid {0}")]
    InvalidInput(&'static str),
    #[error("import: {0}")]
    Import(String),
}

impl From<rusqlite::Error> for StoreError {
    fn from(e: rusqlite::Error) -> Self {
        StoreError::Sql(e.to_string())
    }
}

pub type Result<T> = std::result::Result<T, StoreError>;

/// `(name, SQL)` in order; migration N sets `user_version = N`.
const MIGRATIONS: &[(&str, &str)] = &[("0001_init", include_str!("../migrations/0001_init.sql"))];

/// The schema version this build writes.
pub const SCHEMA_VERSION: u32 = MIGRATIONS.len() as u32;

type Job = Box<dyn FnOnce(&mut Connection) + Send>;

pub struct Store {
    tx: Option<mpsc::Sender<Job>>,
    writer: Option<JoinHandle<()>>,
    read: Mutex<Connection>,
}

fn connect(path: &Path) -> Result<Connection> {
    let c = Connection::open(path)?;
    c.pragma_update(None, "journal_mode", "WAL")?;
    c.pragma_update(None, "foreign_keys", "ON")?;
    c.pragma_update(None, "synchronous", "NORMAL")?;
    c.busy_timeout(std::time::Duration::from_secs(5))?;
    Ok(c)
}

fn user_version(c: &Connection) -> Result<u32> {
    Ok(c.pragma_query_value(None, "user_version", |r| r.get(0))?)
}

fn backup_path(db: &Path, version: u32) -> PathBuf {
    let mut s = db.as_os_str().to_owned();
    s.push(format!(".bak-v{version}"));
    PathBuf::from(s)
}

/// Bring `c` up to `migrations.len()`. Before migrating a non-empty database, copy it to
/// `<db>.bak-v<old>` and remove older backups (one version is kept).
fn migrate(c: &mut Connection, db: Option<&Path>, migrations: &[(&str, &str)]) -> Result<()> {
    let v = user_version(c)?;
    let known = migrations.len() as u32;
    if v > known {
        return Err(StoreError::NewerVersion { found: v, known });
    }
    if v == known {
        return Ok(());
    }
    if let (Some(db), true) = (db, v > 0) {
        let bak = backup_path(db, v);
        let _ = std::fs::remove_file(&bak);
        c.execute("VACUUM INTO ?1", [bak.to_string_lossy()])?;
        for old in 1..v {
            // Missing older backups are the normal case.
            let _ = std::fs::remove_file(backup_path(db, old));
        }
    }
    for (i, (_, sql)) in migrations.iter().enumerate().skip(v as usize) {
        let t = c.transaction()?;
        t.execute_batch(sql)?;
        t.pragma_update(None, "user_version", i as u32 + 1)?;
        t.commit()?;
    }
    Ok(())
}

impl Store {
    /// Open (creating if needed) and migrate. Fails with `NewerVersion` without touching a
    /// file from a newer Mica.
    pub fn open(path: &Path) -> Result<Store> {
        // Check before `connect`, which switches the file to WAL.
        let found = user_version(&Connection::open(path)?)?;
        if found > SCHEMA_VERSION {
            return Err(StoreError::NewerVersion {
                found,
                known: SCHEMA_VERSION,
            });
        }
        let mut w = connect(path)?;
        migrate(&mut w, Some(path), MIGRATIONS)?;
        let read = connect(path)?;
        let (tx, rx) = mpsc::channel::<Job>();
        let writer = std::thread::Builder::new()
            .name("mica-sqlite-writer".into())
            .stack_size(256 * 1024)
            .spawn(move || {
                for job in rx {
                    job(&mut w);
                }
            })
            .map_err(|e| StoreError::Io(e.to_string()))?;
        Ok(Store {
            tx: Some(tx),
            writer: Some(writer),
            read: Mutex::new(read),
        })
    }

    /// Run `f` on the writer thread and wait for its result.
    pub fn write<R: Send + 'static>(
        &self,
        f: impl FnOnce(&mut Connection) -> Result<R> + Send + 'static,
    ) -> Result<R> {
        let (rtx, rrx) = mpsc::sync_channel(1);
        self.tx
            .as_ref()
            .ok_or(StoreError::WriterGone)?
            .send(Box::new(move |c| {
                let _ = rtx.send(f(c));
            }))
            .map_err(|_| StoreError::WriterGone)?;
        rrx.recv().map_err(|_| StoreError::WriterGone)?
    }

    /// Run `f` on the read connection.
    pub fn read<R>(&self, f: impl FnOnce(&Connection) -> Result<R>) -> Result<R> {
        let c = self.read.lock().unwrap_or_else(|p| p.into_inner());
        f(&c)
    }
}

impl Drop for Store {
    /// Close the channel so the writer finishes queued jobs, then wait for it.
    fn drop(&mut self) {
        self.tx.take();
        if let Some(w) = self.writer.take() {
            let _ = w.join();
        }
    }
}

pub(crate) fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}

#[cfg(test)]
pub(crate) mod testing {
    use super::*;

    /// A fresh database file in a per-test temp directory, removed on drop.
    pub struct TempDb {
        pub dir: PathBuf,
    }

    impl TempDb {
        pub fn new(name: &str) -> TempDb {
            let dir = std::env::temp_dir().join(format!(
                "mica-store-test-{name}-{}-{}",
                std::process::id(),
                now_ms()
            ));
            std::fs::create_dir_all(&dir).unwrap();
            TempDb { dir }
        }
        pub fn path(&self) -> PathBuf {
            self.dir.join("mica.sqlite")
        }
    }

    impl Drop for TempDb {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::testing::TempDb;
    use super::*;

    fn tables(c: &Connection) -> Vec<String> {
        let mut s = c
            .prepare("SELECT name FROM sqlite_master WHERE type IN ('table','view') ORDER BY name")
            .unwrap();
        s.query_map([], |r| r.get(0))
            .unwrap()
            .collect::<std::result::Result<_, _>>()
            .unwrap()
    }

    /// Migration 0001 from an empty (version 0) file: every table of UI build 1 exists,
    /// WAL and foreign keys are on, and Watch later is seeded.
    #[test]
    fn migration_0001_from_empty() {
        let t = TempDb::new("m1");
        let s = Store::open(&t.path()).unwrap();
        s.read(|c| {
            assert_eq!(user_version(c)?, 1);
            let names = tables(c);
            for want in [
                "setting",
                "shortcut",
                "channel",
                "subscription",
                "video",
                "feed_item",
                "progress",
                "history",
                "history_fts",
                "playlist",
                "playlist_item",
                "queue_item",
                "blocked_channel",
                "hidden_video",
                "search_history",
                "http_cache",
                "error_log",
            ] {
                assert!(names.iter().any(|n| n == want), "missing {want}");
            }
            let mode: String = c.pragma_query_value(None, "journal_mode", |r| r.get(0))?;
            assert_eq!(mode, "wal");
            let fk: i64 = c.pragma_query_value(None, "foreign_keys", |r| r.get(0))?;
            assert_eq!(fk, 1);
            let wl: String = c.query_row(
                "SELECT kind FROM playlist WHERE id='watch_later'",
                [],
                |r| r.get(0),
            )?;
            assert_eq!(wl, "watch_later");
            Ok(())
        })
        .unwrap();
        // A foreign key violation is refused.
        let r = s.write(|c| {
            c.execute(
                "INSERT INTO subscription (channel_id, added_at, source, updated_at) VALUES ('UCx', 0, 'manual', 0)",
                [],
            )?;
            Ok(())
        });
        assert!(matches!(r, Err(StoreError::Sql(_))));
        drop(s);
        // Reopening at the current version does not migrate or back up again.
        Store::open(&t.path()).unwrap();
        assert!(!backup_path(&t.path(), 1).exists());
    }

    #[test]
    fn later_migration_backs_up_first_and_keeps_one_backup() {
        let t = TempDb::new("bak");
        let p = t.path();
        let m1 = [("a", "CREATE TABLE a(x); INSERT INTO a VALUES (1);")];
        let m2 = [m1[0], ("b", "CREATE TABLE b(y);")];
        let m3 = [m1[0], m2[1], ("c", "CREATE TABLE c(z);")];
        let mut c = connect(&p).unwrap();
        migrate(&mut c, Some(&p), &m1).unwrap();
        assert!(
            !backup_path(&p, 0).exists(),
            "empty files are not backed up"
        );
        migrate(&mut c, Some(&p), &m2).unwrap();
        assert_eq!(user_version(&c).unwrap(), 2);
        let bak = Connection::open(backup_path(&p, 1)).unwrap();
        assert_eq!(user_version(&bak).unwrap(), 1);
        let x: i64 = bak.query_row("SELECT x FROM a", [], |r| r.get(0)).unwrap();
        assert_eq!(x, 1);
        drop(bak);
        migrate(&mut c, Some(&p), &m3).unwrap();
        assert!(backup_path(&p, 2).exists());
        assert!(
            !backup_path(&p, 1).exists(),
            "only the newest backup is kept"
        );
    }

    #[test]
    fn newer_file_is_refused_and_untouched() {
        let t = TempDb::new("newer");
        let c = Connection::open(t.path()).unwrap();
        c.pragma_update(None, "user_version", 99).unwrap();
        drop(c);
        let before = std::fs::read(t.path()).unwrap();
        assert!(matches!(
            Store::open(&t.path()),
            Err(StoreError::NewerVersion {
                found: 99,
                known: 1
            })
        ));
        assert_eq!(std::fs::read(t.path()).unwrap(), before);
    }

    #[test]
    fn a_failing_migration_rolls_back() {
        let t = TempDb::new("rollback");
        let p = t.path();
        let mut c = connect(&p).unwrap();
        let bad = [("bad", "CREATE TABLE ok(x); CREATE TABLE ok(x);")];
        assert!(migrate(&mut c, Some(&p), &bad).is_err());
        assert_eq!(user_version(&c).unwrap(), 0);
        assert!(tables(&c).is_empty());
    }

    #[test]
    fn writer_runs_jobs_in_order() {
        let t = TempDb::new("writer");
        let s = Store::open(&t.path()).unwrap();
        for i in 0..20 {
            s.write(move |c| {
                c.execute(
                    "INSERT INTO search_history (query, last_used_at) VALUES (?1, ?2)",
                    (format!("q{i}"), i),
                )?;
                Ok(())
            })
            .unwrap();
        }
        let n: i64 = s
            .read(|c| Ok(c.query_row("SELECT count(*) FROM search_history", [], |r| r.get(0))?))
            .unwrap();
        assert_eq!(n, 20);
    }
}
