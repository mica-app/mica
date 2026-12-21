//! mica-store (technical plan §5): one SQLite file in WAL mode with foreign keys on,
//! schema versioned by `user_version`, migrations embedded from `migrations/*.sql`.
//! Writes go through one writer thread fed by a bounded channel; reads use their own
//! read-only connection. Blocking `Store` methods belong on the runtime's blocking pool,
//! never the main thread; `StoreSettings` queues its saves without waiting. The blocking
//! pool is small and shared, so keep each call to one short query or transaction.

mod data;
mod downloads;
pub mod export;
pub mod import;
mod pages;
mod watchtime;

pub use data::{
    CachedBody, ChannelRow, ERROR_LOG_MAX, ErrorEntry, HTTP_CACHE_MAX_BYTES, HistoryRow,
    PlaylistRow, ProfileRow, SEARCH_HISTORY_MAX, StoreSettings, VideoRow, WATCH_LATER,
};
pub use downloads::DownloadRow;
pub use pages::{DueFeed, PageItem, StoredPage};
pub use watchtime::DayTotal;

use rusqlite::Connection;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum StoreError {
    #[error("database ({kind:?}): {message}")]
    Sql { kind: SqlKind, message: String },
    #[error("file: {0}")]
    Io(String),
    /// The file was written by a newer Mica; it is left untouched (§5 downgrade policy).
    #[error("this data is from a newer Mica (schema {found}, this version knows {known})")]
    NewerVersion { found: u32, known: u32 },
    #[error("the database writer has stopped")]
    WriterGone,
    /// A database job panicked; it was rolled back, logged, and the writer kept going.
    #[error("a database job failed unexpectedly: {0}")]
    JobPanicked(String),
    #[error("invalid {0}")]
    InvalidInput(&'static str),
    #[error("import: {0}")]
    Import(String),
}

/// Coarse SQLite failure class, so callers need not parse messages.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SqlKind {
    Busy,
    Constraint,
    Corrupt,
    Full,
    ReadOnly,
    Other,
}

impl From<rusqlite::Error> for StoreError {
    fn from(e: rusqlite::Error) -> Self {
        use rusqlite::ErrorCode as C;
        let kind = match e.sqlite_error_code() {
            Some(C::DatabaseBusy | C::DatabaseLocked) => SqlKind::Busy,
            Some(C::ConstraintViolation) => SqlKind::Constraint,
            Some(C::DatabaseCorrupt | C::NotADatabase) => SqlKind::Corrupt,
            Some(C::DiskFull) => SqlKind::Full,
            Some(C::ReadOnly) => SqlKind::ReadOnly,
            _ => SqlKind::Other,
        };
        StoreError::Sql {
            kind,
            message: e.to_string(),
        }
    }
}

fn io(what: &str, e: std::io::Error) -> StoreError {
    StoreError::Io(format!("{what}: {e}"))
}

pub type Result<T> = std::result::Result<T, StoreError>;

/// `(name, SQL)` in order; migration N sets `user_version = N`.
const MIGRATIONS: &[(&str, &str)] = &[
    ("0001_init", include_str!("../migrations/0001_init.sql")),
    ("0002_pages", include_str!("../migrations/0002_pages.sql")),
    ("0003_spaces", include_str!("../migrations/0003_spaces.sql")),
    (
        "0004_downloads",
        include_str!("../migrations/0004_downloads.sql"),
    ),
    (
        "0005_watch_time",
        include_str!("../migrations/0005_watch_time.sql"),
    ),
];

/// The schema version this build writes.
pub const SCHEMA_VERSION: u32 = MIGRATIONS.len() as u32;

/// Queued writes before `write_detached` starts dropping (and counting) them.
const WRITE_QUEUE: usize = 64;

type Job = Box<dyn FnOnce(&mut Connection) + Send>;

pub struct Store {
    tx: Option<mpsc::SyncSender<Job>>,
    writer: Option<JoinHandle<()>>,
    read: Mutex<Connection>,
    dropped: Arc<AtomicU64>,
}

/// The data directory is 0700 and the database files 0600: history and subscriptions are
/// private to this user.
fn private_file(path: &Path) -> Result<()> {
    if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)
            .map_err(|e| io("create data folder", e))?;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))
            .map_err(|e| io("data folder permissions", e))?;
    }
    // SQLite creates -wal and -shm with the database file's mode.
    std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .open(path)
        .map_err(|e| io("create database", e))?;
    for suffix in ["", "-wal", "-shm"] {
        let mut p = path.as_os_str().to_owned();
        p.push(suffix);
        match std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o600)) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                return Err(io("database permissions", e));
            }
            _ => {}
        }
    }
    Ok(())
}

fn connect(path: &Path) -> Result<Connection> {
    let c = Connection::open(path)?;
    c.pragma_update(None, "journal_mode", "WAL")?;
    c.pragma_update(None, "foreign_keys", "ON")?;
    c.pragma_update(None, "synchronous", "NORMAL")?;
    // About 1 MB of page cache per connection instead of SQLite's 2 MB, and no mapped file.
    c.pragma_update(None, "cache_size", -1024)?;
    c.pragma_update(None, "mmap_size", 0)?;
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

fn remove_if_present(p: &Path) -> Result<()> {
    match std::fs::remove_file(p) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(io("remove old backup", e)),
        _ => Ok(()),
    }
}

/// Copy the database to `<db>.bak-v<version>`: written to a temporary file, checked
/// (integrity and version), made 0600, then renamed into place.
fn backup(c: &Connection, db: &Path, version: u32) -> Result<PathBuf> {
    let bak = backup_path(db, version);
    let mut tmp = bak.as_os_str().to_owned();
    tmp.push(".tmp");
    let tmp = PathBuf::from(tmp);
    remove_if_present(&tmp)?;
    let tmp_str = tmp
        .to_str()
        .ok_or(StoreError::InvalidInput("database path (not UTF-8)"))?;
    let r = (|| {
        c.execute("VACUUM INTO ?1", [tmp_str])?;
        std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600))
            .map_err(|e| io("backup permissions", e))?;
        let check = Connection::open(&tmp)?;
        let ok: String = check.query_row("PRAGMA quick_check", [], |r| r.get(0))?;
        if ok != "ok" || user_version(&check)? != version {
            return Err(StoreError::Io("the backup did not verify".into()));
        }
        drop(check);
        std::fs::rename(&tmp, &bak).map_err(|e| io("store backup", e))
    })();
    if r.is_err() {
        // Never leave a stray copy of the user's data behind.
        let _ = std::fs::remove_file(&tmp);
    }
    r.map(|()| bak)
}

/// Bring `c` up to `migrations.len()`. A non-empty database is first backed up to
/// `<db>.bak-v<old>`; older backups are removed only after every migration committed.
fn migrate(c: &mut Connection, db: Option<&Path>, migrations: &[(&str, &str)]) -> Result<()> {
    let v = user_version(c)?;
    let known = migrations.len() as u32;
    if v > known {
        return Err(StoreError::NewerVersion { found: v, known });
    }
    if v == known {
        return Ok(());
    }
    let db = db.filter(|_| v > 0);
    if let Some(db) = db {
        backup(c, db, v)?;
    }
    for (i, (_, sql)) in migrations.iter().enumerate().skip(v as usize) {
        let t = c.transaction()?;
        t.execute_batch(sql)?;
        t.pragma_update(None, "user_version", i as u32 + 1)?;
        t.commit()?;
    }
    if let Some(db) = db {
        for old in 1..v {
            // The migration already succeeded; a leftover old backup is not worth failing
            // the launch over.
            if let Err(e) = remove_if_present(&backup_path(db, old)) {
                eprintln!("mica-store: {e}");
            }
        }
    }
    Ok(())
}

/// Record a failed or panicked job in `error_log` on the writer's own connection; if even
/// that fails, stderr is the last place left.
fn log_job_failure(c: &Connection, kind: &str, detail: &str) {
    let r = c.execute(
        "INSERT INTO error_log (at, kind, detail) VALUES (?1, ?2, ?3)",
        rusqlite::params![now_ms(), kind, detail],
    );
    if let Err(e) = r {
        eprintln!("mica-store: {kind}: {detail} (and the error log failed: {e})");
    }
}

fn panic_message(p: &(dyn std::any::Any + Send)) -> String {
    p.downcast_ref::<&str>()
        .map(|s| s.to_string())
        .or_else(|| p.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "panic".into())
}

impl Store {
    /// Open (creating if needed) and migrate. Fails with `NewerVersion` without touching a
    /// file from a newer Mica.
    pub fn open(path: &Path) -> Result<Store> {
        private_file(path)?;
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
        read.pragma_update(None, "query_only", "ON")?;
        private_file(path)?;
        let (tx, rx) = mpsc::sync_channel::<Job>(WRITE_QUEUE);
        let writer = std::thread::Builder::new()
            .name("mica-sqlite-writer".into())
            .stack_size(256 * 1024)
            .spawn(move || {
                for job in rx {
                    // Jobs catch their own panics (`run_job`); this catches one from the
                    // failure logging itself.
                    if catch_unwind(AssertUnwindSafe(|| job(&mut w))).is_err() {
                        eprintln!("mica-store: a database job panicked while logging a failure");
                    }
                }
            })
            .map_err(|e| io("start database writer", e))?;
        Ok(Store {
            tx: Some(tx),
            writer: Some(writer),
            read: Mutex::new(read),
            dropped: Arc::default(),
        })
    }

    /// Run `f` on the writer thread and wait for its result. A panic in `f` is rolled
    /// back, logged and returned as `JobPanicked`; the writer keeps serving.
    pub(crate) fn write<R: Send + 'static>(
        &self,
        f: impl FnOnce(&mut Connection) -> Result<R> + Send + 'static,
    ) -> Result<R> {
        let (rtx, rrx) = mpsc::sync_channel(1);
        self.tx
            .as_ref()
            .ok_or(StoreError::WriterGone)?
            .send(Box::new(move |c| {
                // The caller may have stopped waiting; then nobody needs the result.
                let _ = rtx.send(run_job(c, f));
            }))
            .map_err(|_| StoreError::WriterGone)?;
        rrx.recv().map_err(|_| StoreError::WriterGone)?
    }

    /// Queue `f` without waiting (safe on the main thread). Failures go to `error_log`.
    /// When the queue is full the write is dropped and counted in [`Store::dropped_writes`].
    pub(crate) fn write_detached(
        &self,
        what: &'static str,
        f: impl FnOnce(&mut Connection) -> Result<()> + Send + 'static,
    ) {
        let dropped = self.dropped.clone();
        let job: Job = Box::new(move |c| {
            // Writes dropped while the queue was full are recorded once it drains.
            let n = dropped.swap(0, Ordering::Relaxed);
            if n > 0 {
                log_job_failure(
                    c,
                    "writes_dropped",
                    &format!("{n} queued writes were dropped"),
                );
            }
            if let Err(e) = run_job(c, f) {
                log_job_failure(c, what, &e.to_string());
            }
        });
        let sent = self.tx.as_ref().is_some_and(|tx| tx.try_send(job).is_ok());
        if !sent {
            self.dropped.fetch_add(1, Ordering::Relaxed);
            eprintln!("mica-store: {what} dropped (write queue full or closed)");
        }
    }

    /// Wait until every write queued so far (detached ones included) is done. The queue
    /// runs in order, so an empty job behind them finishes last. Call before quitting.
    pub fn flush(&self) -> Result<()> {
        self.write(|_| Ok(()))
    }

    /// Detached writes dropped because the queue was full or closed.
    pub fn dropped_writes(&self) -> u64 {
        self.dropped.load(Ordering::Relaxed)
    }

    /// Run `f` on the read-only connection.
    pub(crate) fn read<R>(&self, f: impl FnOnce(&Connection) -> Result<R>) -> Result<R> {
        let c = self.read.lock().unwrap_or_else(|p| p.into_inner());
        f(&c)
    }
}

fn run_job<R>(c: &mut Connection, f: impl FnOnce(&mut Connection) -> Result<R>) -> Result<R> {
    match catch_unwind(AssertUnwindSafe(|| f(c))) {
        Ok(r) => r,
        Err(p) => {
            let msg = panic_message(p.as_ref());
            // A transaction left open by the panic was rolled back when it dropped.
            log_job_failure(c, "db_job_panicked", &msg);
            Err(StoreError::JobPanicked(msg))
        }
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
            static NEXT: AtomicU64 = AtomicU64::new(0);
            let dir = std::env::temp_dir().join(format!(
                "mica-store-test-{name}-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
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

    /// `flush` returns only after earlier detached writes are on disk.
    #[test]
    fn flush_waits_for_detached_writes() {
        let t = TempDb::new("flush");
        let s = Store::open(&t.path()).unwrap();
        for i in 0..50 {
            s.write_detached("test", move |c| {
                c.execute(
                    "INSERT OR REPLACE INTO setting (key, value, updated_at) VALUES (?1, '1', 0)",
                    [format!("k{i}")],
                )?;
                Ok(())
            });
        }
        s.flush().unwrap();
        let n: i64 = s
            .read(|c| Ok(c.query_row("SELECT count(*) FROM setting", [], |r| r.get(0))?))
            .unwrap();
        assert_eq!(n, 50);
    }

    /// Migration 0001 from an empty (version 0) file: every table of UI build 1 exists,
    /// WAL and foreign keys are on, and Watch later is seeded.
    #[test]
    fn migration_0001_from_empty() {
        let t = TempDb::new("m1");
        let s = Store::open(&t.path()).unwrap();
        s.read(|c| {
            assert_eq!(user_version(c)?, 5);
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
                "page_store",
                "space_state",
                "download",
                "watch_time",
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
        assert!(matches!(
            r,
            Err(StoreError::Sql {
                kind: SqlKind::Constraint,
                ..
            })
        ));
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
                known: SCHEMA_VERSION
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

    fn mode(p: &Path) -> u32 {
        std::fs::metadata(p).unwrap().permissions().mode() & 0o777
    }

    #[test]
    fn data_folder_and_files_are_private() {
        let t = TempDb::new("perms");
        let db = t.dir.join("data/mica.sqlite");
        let s = Store::open(&db).unwrap();
        s.record_search("x").unwrap();
        assert_eq!(mode(&t.dir.join("data")), 0o700);
        for f in ["mica.sqlite", "mica.sqlite-wal", "mica.sqlite-shm"] {
            assert_eq!(mode(&t.dir.join("data").join(f)), 0o600, "{f}");
        }
    }

    #[test]
    fn a_panicking_job_is_reported_and_the_writer_keeps_serving() {
        let t = TempDb::new("panic");
        let s = Store::open(&t.path()).unwrap();
        let r: Result<()> = s.write(|c| {
            let tx = c.transaction()?;
            tx.execute(
                "INSERT INTO search_history (query, last_used_at) VALUES ('lost', 1)",
                [],
            )?;
            panic!("boom");
        });
        assert_eq!(r, Err(StoreError::JobPanicked("boom".into())));
        s.record_search("after").unwrap();
        assert_eq!(
            s.recent_searches("", 5).unwrap(),
            ["after"],
            "the panicked write rolled back"
        );
        let e = s.errors().unwrap();
        assert_eq!(
            (e[0].kind.as_str(), e[0].detail.as_deref()),
            ("db_job_panicked", Some("boom"))
        );
    }

    #[test]
    fn detached_writes_run_and_failures_are_logged() {
        let t = TempDb::new("detached");
        let s = Store::open(&t.path()).unwrap();
        s.write_detached("test_ok", |c| {
            c.execute(
                "INSERT INTO search_history (query, last_used_at) VALUES ('q', 1)",
                [],
            )?;
            Ok(())
        });
        s.write_detached("test_fail", |_| Err(StoreError::InvalidInput("thing")));
        // A blocking write after them waits for the queue to drain (one writer, in order).
        s.write(|_| Ok(())).unwrap();
        assert_eq!(s.recent_searches("", 5).unwrap(), ["q"]);
        assert_eq!(s.errors().unwrap()[0].kind, "test_fail");
        assert_eq!(s.dropped_writes(), 0);
    }

    #[test]
    fn the_read_connection_cannot_write() {
        let t = TempDb::new("ro");
        let s = Store::open(&t.path()).unwrap();
        let r = s.read(|c| {
            c.execute(
                "INSERT INTO search_history (query, last_used_at) VALUES ('q', 1)",
                [],
            )?;
            Ok(())
        });
        assert!(matches!(
            r,
            Err(StoreError::Sql {
                kind: SqlKind::ReadOnly,
                ..
            })
        ));
    }

    #[test]
    fn old_backup_survives_until_the_migration_succeeds() {
        let t = TempDb::new("bak-order");
        let p = t.path();
        let m1 = [("a", "CREATE TABLE a(x);")];
        let m2 = [m1[0], ("b", "CREATE TABLE b(y);")];
        let m3_bad = [m1[0], m2[1], ("c", "CREATE TABLE a(x);")];
        let mut c = connect(&p).unwrap();
        migrate(&mut c, Some(&p), &m1).unwrap();
        migrate(&mut c, Some(&p), &m2).unwrap();
        assert!(migrate(&mut c, Some(&p), &m3_bad).is_err());
        assert_eq!(user_version(&c).unwrap(), 2);
        assert!(backup_path(&p, 1).exists(), "kept: the migration failed");
        assert!(
            backup_path(&p, 2).exists(),
            "the new backup was written first"
        );
        assert_eq!(mode(&backup_path(&p, 2)), 0o600);
    }

    #[test]
    fn writes_dropped_on_a_full_queue_are_recorded_once_it_drains() {
        let t = TempDb::new("full");
        let s = Store::open(&t.path()).unwrap();
        let (hold_tx, hold_rx) = mpsc::channel::<()>();
        let (parked_tx, parked_rx) = mpsc::channel::<()>();
        // Park the writer so detached writes pile up. It must be running first: a job that
        // starts takes the count of dropped writes with it.
        s.write_detached("park", move |_| {
            let _ = parked_tx.send(());
            let _ = hold_rx.recv();
            Ok(())
        });
        parked_rx.recv().unwrap();
        for _ in 0..(WRITE_QUEUE + 10) {
            s.write_detached("filler", |_| Ok(()));
        }
        assert!(s.dropped_writes() > 0);
        hold_tx.send(()).unwrap();
        s.write(|_| Ok(())).unwrap();
        let e = s.errors().unwrap();
        assert!(e.iter().any(|e| e.kind == "writes_dropped"), "{e:?}");
        assert_eq!(s.dropped_writes(), 0);
    }
}
