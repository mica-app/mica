//! Pictures kept on disk: card and hero images by their address, so the next visit shows
//! them from the first moments without a request. 7 days, 300 MB at most, oldest first
//! out, written only when remembering is allowed, cleared by one function. The files are
//! public thumbnails named by a hash of the address; the folder is the owner's only.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

pub const MAX_AGE: Duration = Duration::from_secs(7 * 24 * 3600);
pub const MAX_BYTES: u64 = 300 * 1024 * 1024;
/// How many writes pass between clean-ups.
const PRUNE_EVERY: u32 = 40;

pub struct Store {
    dir: PathBuf,
    writes: std::sync::atomic::AtomicU32,
}

fn name(url: &str) -> String {
    // FNV-1a, 64 bit: only used to name files.
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in url.bytes() {
        h = (h ^ u64::from(b)).wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{h:016x}")
}

impl Store {
    pub fn new(dir: PathBuf) -> Store {
        Store {
            dir,
            writes: std::sync::atomic::AtomicU32::new(PRUNE_EVERY - 1),
        }
    }

    /// The saved picture for `url`, if there is one younger than 7 days.
    pub fn get(&self, url: &str) -> Option<Vec<u8>> {
        let path = self.dir.join(name(url));
        let age = fs::metadata(&path)
            .ok()?
            .modified()
            .ok()
            .and_then(|m| SystemTime::now().duration_since(m).ok())?;
        if age > MAX_AGE {
            let _ = fs::remove_file(&path);
            return None;
        }
        fs::read(path).ok().filter(|b| !b.is_empty())
    }

    /// Save a picture. `allowed` is `may_remember()`: false writes nothing.
    pub fn put(&self, url: &str, bytes: &[u8], allowed: bool) {
        if !allowed || bytes.is_empty() {
            return;
        }
        if create_private_dir(&self.dir).is_err() {
            return;
        }
        let (tmp, path) = (
            self.dir.join(format!("{}.tmp", name(url))),
            self.dir.join(name(url)),
        );
        let ok = fs::File::create(&tmp)
            .and_then(|mut f| f.write_all(bytes))
            .and_then(|()| fs::rename(&tmp, &path))
            .is_ok();
        if !ok {
            let _ = fs::remove_file(&tmp);
            return;
        }
        let n = self
            .writes
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            + 1;
        if n >= PRUNE_EVERY {
            self.writes.store(0, std::sync::atomic::Ordering::Relaxed);
            self.prune(MAX_AGE, MAX_BYTES);
        }
    }

    /// Delete pictures older than `max_age`, then the oldest until the total is within
    /// `max_bytes`.
    pub fn prune(&self, max_age: Duration, max_bytes: u64) {
        let now = SystemTime::now();
        let mut files: Vec<(SystemTime, u64, PathBuf)> = fs::read_dir(&self.dir)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| {
                let m = e.metadata().ok()?;
                m.is_file()
                    .then(|| (m.modified().unwrap_or(now), m.len(), e.path()))
            })
            .collect();
        files.retain(|(t, _, p)| {
            let old = now.duration_since(*t).is_ok_and(|a| a > max_age);
            if old {
                let _ = fs::remove_file(p);
            }
            !old
        });
        files.sort_by_key(|f| f.0);
        let mut total: u64 = files.iter().map(|f| f.1).sum();
        for (_, len, p) in files {
            if total <= max_bytes {
                break;
            }
            if fs::remove_file(p).is_ok() {
                total -= len;
            }
        }
    }

    /// Delete every saved picture (Clear history and the Advanced button call this).
    pub fn clear(&self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn create_private_dir(dir: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)
}

/// The picture store of the profile in use (under its data folder); `None` without a data
/// folder. Follows a profile switch: the store is made again when the folder changes.
pub fn store() -> Option<std::sync::Arc<Store>> {
    static STORE: std::sync::Mutex<Option<(PathBuf, std::sync::Arc<Store>)>> =
        std::sync::Mutex::new(None);
    let dir = crate::startup::data_folder()?.join("pictures");
    let mut cur = STORE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some((d, s)) = cur.as_ref()
        && *d == dir
    {
        return Some(s.clone());
    }
    let s = std::sync::Arc::new(Store::new(dir.clone()));
    *cur = Some((dir, s.clone()));
    Some(s)
}

/// Clear the saved pictures: the one function for Clear history and the cache button.
pub fn clear() {
    if let Some(s) = store() {
        s.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("mica-picstore-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        d
    }

    fn age(dir: &Path, url: &str, secs: u64) {
        let f = fs::File::options()
            .write(true)
            .open(dir.join(name(url)))
            .expect("file");
        f.set_modified(SystemTime::now() - Duration::from_secs(secs))
            .expect("mtime");
    }

    #[test]
    fn saves_and_reads_back_only_when_allowed() {
        let d = tmp("rw");
        let s = Store::new(d.clone());
        s.put("https://x/a.jpg", b"abc", false);
        assert!(
            s.get("https://x/a.jpg").is_none(),
            "private: nothing written"
        );
        assert!(!d.exists());
        s.put("https://x/a.jpg", b"abc", true);
        assert_eq!(s.get("https://x/a.jpg").as_deref(), Some(&b"abc"[..]));
        s.clear();
        assert!(s.get("https://x/a.jpg").is_none());
    }

    #[test]
    fn week_old_pictures_are_gone_and_the_oldest_go_first_over_budget() {
        let d = tmp("prune");
        let s = Store::new(d.clone());
        for (u, secs) in [("a", 10), ("b", 20), ("c", 30)] {
            s.put(u, &[0u8; 100], true);
            age(&d, u, secs);
        }
        s.put("old", &[0u8; 100], true);
        age(&d, "old", MAX_AGE.as_secs() + 60);
        assert!(s.get("old").is_none(), "older than 7 days reads as missing");
        s.prune(MAX_AGE, 250);
        assert!(
            s.get("a").is_some() && s.get("b").is_some(),
            "newest two kept"
        );
        assert!(s.get("c").is_none(), "the oldest went first");
        s.clear();
    }
}
