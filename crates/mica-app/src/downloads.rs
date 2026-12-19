//! Background chunked video/audio downloads saved into the active profile's folder.

use std::cell::RefCell;
use std::collections::HashMap;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use mica_core::downloads::{
    CHUNK_BYTES, DownloadState, check_storage_limit, next_range, safe_file_name, verify_part_size,
};
use mica_core::settings::{DownloadAudioOnly, Storage, StorageLimit};
use mica_store::{DownloadRow, VideoRow};
use objc2::DefinedClass;

use crate::ui::Delegate;

const STORAGE_LIMIT_ERR: &str = "storage_limit";
const STORAGE_LIMIT_TOAST: &str =
    "Storage limit reached. Remove a download or raise the limit in Settings.";

#[derive(Clone)]
struct Entry {
    dl_id: Option<String>,
    state: DownloadState,
    bytes_done: i64,
    bytes_total: i64,
    path: Option<PathBuf>,
    active: bool,
}

thread_local! {
    static STATUS: RefCell<HashMap<String, Entry>> = RefCell::new(HashMap::new());
    static TASKS: RefCell<HashMap<String, tokio::task::AbortHandle>> = RefCell::new(HashMap::new());
}

struct PartCleanup(Option<PathBuf>);

impl PartCleanup {
    fn disarm(&mut self) {
        self.0 = None;
    }
}

impl Drop for PartCleanup {
    fn drop(&mut self) {
        if let Some(p) = self.0.take() {
            let _ = fs::remove_file(p);
        }
    }
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}

fn downloads_dir() -> Option<PathBuf> {
    let dir = crate::startup::data_folder()?.join("downloads");
    fs::create_dir_all(&dir).ok()?;
    Some(dir)
}

fn part_path(dest: &Path) -> PathBuf {
    let mut part_os = dest.as_os_str().to_os_string();
    part_os.push(".part");
    PathBuf::from(part_os)
}

fn storage_limit_bytes(limit: StorageLimit) -> Option<u64> {
    const GIB: u64 = 1024 * 1024 * 1024;
    match limit {
        StorageLimit::Gb10 => Some(10 * GIB),
        StorageLimit::Gb20 => Some(20 * GIB),
        StorageLimit::Gb50 => Some(50 * GIB),
        StorageLimit::Unlimited => None,
    }
}

fn matches_dl(video_id: &str, dl_id: &str) -> bool {
    STATUS.with_borrow(|map| {
        map.get(video_id)
            .and_then(|e| e.dl_id.as_deref())
            .is_some_and(|id| id == dl_id)
    })
}

/// Populate the in-memory download status cache from the store at launch.
pub(crate) fn load_cache() {
    crate::state::with_store(
        |s| s.list_downloads(),
        |d, rows| {
            let Some(rows) = rows else { return };
            STATUS.with_borrow_mut(|map| {
                for r in rows {
                    let state = DownloadState::parse(&r.state).unwrap_or(DownloadState::Failed);
                    let path = r.part_paths.map(PathBuf::from);
                    let ready =
                        state == DownloadState::Done && path.as_ref().is_some_and(|p| p.is_file());
                    let replace = match map.get(&r.video_id) {
                        None => true,
                        Some(cur) => {
                            let cur_ready = cur.state == DownloadState::Done
                                && cur.path.as_ref().is_some_and(|p| p.is_file());
                            !cur.active && !cur_ready && ready
                        }
                    };
                    if replace {
                        map.insert(
                            r.video_id,
                            Entry {
                                dl_id: Some(r.id),
                                state,
                                bytes_done: r.bytes_done,
                                bytes_total: r.bytes_total,
                                path,
                                active: false,
                            },
                        );
                    }
                }
            });
            let current = d.ivars().watch.borrow().as_ref().map(|w| w.page.id.clone());
            if let Some(vid) = current {
                d.sync_download_pill(&vid);
            }
        },
    );
}

/// Current cached download state for a video, if any.
pub(crate) fn status(video_id: &str) -> Option<(DownloadState, i64, i64, Option<PathBuf>)> {
    STATUS.with_borrow(|map| {
        map.get(video_id)
            .map(|e| (e.state, e.bytes_done, e.bytes_total, e.path.clone()))
    })
}

/// Completed local file on disk for `video_id`, if any.
pub(crate) fn local_file(video_id: &str) -> Option<PathBuf> {
    STATUS.with_borrow(|map| {
        map.get(video_id)
            .filter(|e| e.state == DownloadState::Done)
            .and_then(|e| e.path.as_ref())
            .filter(|p| p.is_file())
            .cloned()
    })
}

fn set_entry(video_id: &str, entry: Entry) {
    STATUS.with_borrow_mut(|map| {
        map.insert(video_id.to_owned(), entry);
    });
}

fn update_entry(
    video_id: &str,
    dl_id: &str,
    state: DownloadState,
    done: i64,
    total: i64,
    path: Option<PathBuf>,
    active: bool,
) {
    STATUS.with_borrow_mut(|map| {
        if let Some(e) = map.get_mut(video_id) {
            if e.dl_id.as_deref() != Some(dl_id) {
                return;
            }
            e.state = state;
            e.bytes_done = done;
            e.bytes_total = total;
            if path.is_some() {
                e.path = path;
            }
            e.active = active;
        }
    });
}

fn remove_files_for_path(path: &Path, include_saved: bool) {
    let _ = fs::remove_file(part_path(path));
    if include_saved {
        let _ = fs::remove_file(path);
    }
}

fn remove_video_downloads(
    store: &mica_store::Store,
    video_id: &str,
    cached_path: Option<PathBuf>,
    include_saved: bool,
) {
    if let Some(p) = cached_path.as_deref() {
        remove_files_for_path(p, include_saved);
    }
    if let Ok(rows) = store.list_downloads() {
        for r in rows {
            if r.video_id != video_id {
                continue;
            }
            if let Some(p) = r.part_paths.as_deref() {
                let path = Path::new(p);
                let del_saved = include_saved || r.state != DownloadState::Done.as_str();
                remove_files_for_path(path, del_saved);
            }
            let _ = store.remove_download(&r.id);
        }
    }
}

/// Cancel an active or queued download for `video_id`, removing its `.part` file and DB row.
pub(crate) fn cancel(video_id: &str) {
    let aborted = TASKS
        .with_borrow_mut(|t| t.remove(video_id))
        .map(|h| h.abort())
        .is_some();
    let entry = STATUS.with_borrow_mut(|m| m.remove(video_id));
    if !aborted && entry.is_none() {
        return;
    }
    let cached_path = entry.and_then(|e| e.path);
    crate::with_app(|d| d.sync_download_pill(video_id));

    let vid = video_id.to_owned();
    let Some(store) = crate::startup::store().cloned() else {
        if let Some(p) = cached_path.as_deref() {
            remove_files_for_path(p, false);
        }
        crate::with_app(|d| {
            d.toast("Download cancelled.");
            d.refresh_if_downloads();
        });
        return;
    };

    crate::runtime().spawn(async move {
        let vid_db = vid.clone();
        let _ = tokio::task::spawn_blocking(move || {
            remove_video_downloads(&store, &vid_db, cached_path, false);
        })
        .await;
        crate::on_main(move |d| {
            d.sync_download_pill(&vid);
            d.toast("Download cancelled.");
            d.refresh_if_downloads();
        });
    });
}

/// Delete a download for `video_id`, removing any `.part`/saved file, SQLite row, and UI entry.
pub(crate) fn remove(video_id: &str) {
    if let Some(h) = TASKS.with_borrow_mut(|t| t.remove(video_id)) {
        h.abort();
    }
    let entry = STATUS.with_borrow_mut(|m| m.remove(video_id));
    let cached_path = entry.and_then(|e| e.path);
    crate::with_app(|d| d.sync_download_pill(video_id));

    let vid = video_id.to_owned();
    let Some(store) = crate::startup::store().cloned() else {
        if let Some(p) = cached_path.as_deref() {
            remove_files_for_path(p, true);
        }
        crate::with_app(|d| {
            d.toast("Download removed.");
            d.refresh_if_downloads();
        });
        return;
    };

    crate::runtime().spawn(async move {
        let vid_db = vid.clone();
        let _ = tokio::task::spawn_blocking(move || {
            remove_video_downloads(&store, &vid_db, cached_path, true);
        })
        .await;
        crate::on_main(move |d| {
            d.sync_download_pill(&vid);
            d.toast("Download removed.");
            d.refresh_if_downloads();
        });
    });
}

/// Remove every download (cancelling active ones, deleting files and database rows).
pub(crate) fn remove_all() {
    TASKS.with_borrow_mut(|t| {
        for (_, h) in t.drain() {
            h.abort();
        }
    });
    let cached_paths: Vec<PathBuf> =
        STATUS.with_borrow_mut(|m| m.drain().filter_map(|(_, e)| e.path).collect());
    crate::with_app(|d| {
        let current = d.ivars().watch.borrow().as_ref().map(|w| w.page.id.clone());
        if let Some(vid) = current {
            d.sync_download_pill(&vid);
        }
    });

    let Some(store) = crate::startup::store().cloned() else {
        for p in &cached_paths {
            remove_files_for_path(p, true);
        }
        crate::with_app(|d| {
            d.toast("Downloads removed.");
            d.refresh_if_downloads();
        });
        return;
    };

    crate::runtime().spawn(async move {
        let _ = tokio::task::spawn_blocking(move || {
            for p in &cached_paths {
                remove_files_for_path(p, true);
            }
            if let Ok(rows) = store.list_downloads() {
                for r in rows {
                    if let Some(p) = r.part_paths.as_deref() {
                        remove_files_for_path(Path::new(p), true);
                    }
                    let _ = store.remove_download(&r.id);
                }
            }
        })
        .await;
        crate::on_main(|d| {
            let current = d.ivars().watch.borrow().as_ref().map(|w| w.page.id.clone());
            if let Some(vid) = current {
                d.sync_download_pill(&vid);
            }
            d.toast("Downloads removed.");
            d.refresh_if_downloads();
        });
    });
}

/// Start downloading `row` (cancels if already downloading, or reveals in Finder if done).
pub(crate) fn start(d: &Delegate, row: &VideoRow) {
    let existing = STATUS.with_borrow(|map| map.get(&row.id).cloned());
    if let Some(e) = existing {
        if e.active {
            cancel(&row.id);
            return;
        }
        if e.state == DownloadState::Done
            && let Some(p) = &e.path
            && p.is_file()
        {
            let _ = std::process::Command::new("/usr/bin/open")
                .arg("-R")
                .arg(p)
                .spawn();
            d.toast("Revealed in Finder.");
            return;
        }
    }

    let Some(dir) = downloads_dir() else {
        d.toast("Could not prepare downloads folder.");
        return;
    };
    let Some(store) = crate::startup::store().cloned() else {
        d.toast("Downloads are unavailable right now.");
        return;
    };

    let limit = storage_limit_bytes(crate::state::get::<Storage>());
    let used = u64::try_from(store.total_download_bytes().unwrap_or(0)).unwrap_or(0);
    if check_storage_limit(used, 0, limit).is_err() {
        d.toast(STORAGE_LIMIT_TOAST);
        return;
    }

    let audio_only = crate::state::get::<DownloadAudioOnly>();
    let created_at = now_ms();
    let dl_id = format!("dl-{}-{created_at}", row.id);
    let vid = row.id.clone();
    let title_fallback = row.title.clone();
    let vrow = row.clone();
    let dl_row = DownloadRow {
        id: dl_id.clone(),
        video_id: vid.clone(),
        playlist_id: None,
        state: DownloadState::Queued.as_str().into(),
        quality: if audio_only {
            "audio".into()
        } else {
            "auto".into()
        },
        audio_only,
        bytes_total: 0,
        bytes_done: 0,
        part_paths: None,
        file_bookmark: None,
        error: None,
        created_at,
        finished_at: None,
    };

    if let Err(e) = store.enqueue_video_download(&vrow, &dl_row) {
        eprintln!("mica: enqueue download: {e}");
        d.toast("Couldn't start download.");
        return;
    }

    set_entry(
        &vid,
        Entry {
            dl_id: Some(dl_id.clone()),
            state: DownloadState::Queued,
            bytes_done: 0,
            bytes_total: 0,
            path: None,
            active: true,
        },
    );
    d.sync_download_pill(&vid);
    d.toast("Downloading…");
    d.refresh_if_downloads();

    let vid_task = vid.clone();
    let handle = crate::runtime().spawn(async move {
        let outcome = run_download(
            &store,
            &dl_id,
            &vid,
            &title_fallback,
            audio_only,
            dir,
            limit,
        )
        .await;
        match outcome {
            Ok((dest, total)) => {
                let _ = store.set_download_state(
                    &dl_id,
                    DownloadState::Done.as_str(),
                    None,
                    Some(now_ms()),
                );
                let vid_ui = vid.clone();
                let dl_ui = dl_id.clone();
                crate::on_main(move |d| {
                    if !matches_dl(&vid_ui, &dl_ui) {
                        return;
                    }
                    TASKS.with_borrow_mut(|t| {
                        t.remove(&vid_ui);
                    });
                    update_entry(
                        &vid_ui,
                        &dl_ui,
                        DownloadState::Done,
                        total,
                        total,
                        Some(dest),
                        false,
                    );
                    d.sync_download_pill(&vid_ui);
                    d.toast("Downloaded");
                    d.refresh_if_downloads();
                });
            }
            Err(err) if err == STORAGE_LIMIT_ERR => {
                let _ = store.remove_download(&dl_id);
                let vid_ui = vid.clone();
                let dl_ui = dl_id.clone();
                crate::on_main(move |d| {
                    if !matches_dl(&vid_ui, &dl_ui) {
                        return;
                    }
                    TASKS.with_borrow_mut(|t| {
                        t.remove(&vid_ui);
                    });
                    STATUS.with_borrow_mut(|m| {
                        m.remove(&vid_ui);
                    });
                    d.sync_download_pill(&vid_ui);
                    d.toast(STORAGE_LIMIT_TOAST);
                    d.refresh_if_downloads();
                });
            }
            Err(err) => {
                let _ = store.set_download_state(
                    &dl_id,
                    DownloadState::Failed.as_str(),
                    Some(&err),
                    None,
                );
                let vid_ui = vid.clone();
                let dl_ui = dl_id.clone();
                crate::on_main(move |d| {
                    if !matches_dl(&vid_ui, &dl_ui) {
                        return;
                    }
                    TASKS.with_borrow_mut(|t| {
                        t.remove(&vid_ui);
                    });
                    update_entry(&vid_ui, &dl_ui, DownloadState::Failed, 0, 0, None, false);
                    d.sync_download_pill(&vid_ui);
                    d.toast("Download failed.");
                    d.refresh_if_downloads();
                });
            }
        }
    });
    TASKS.with_borrow_mut(|t| {
        if let Some(prev) = t.insert(vid_task, handle.abort_handle()) {
            prev.abort();
        }
    });
}

async fn run_download(
    store: &mica_store::Store,
    dl_id: &str,
    vid: &str,
    title_fallback: &str,
    audio_only: bool,
    dir: PathBuf,
    limit: Option<u64>,
) -> Result<(PathBuf, i64), String> {
    let src = crate::data::download_source(vid, audio_only)
        .await
        .map_err(|e| crate::data::err_kind(&e).to_owned())?;

    let used = u64::try_from(store.total_download_bytes().unwrap_or(0)).unwrap_or(0);
    let next = src.content_length.unwrap_or(0);
    check_storage_limit(used, next, limit).map_err(|_| STORAGE_LIMIT_ERR.to_owned())?;

    let title = if src.title.trim().is_empty() {
        title_fallback
    } else {
        src.title.as_str()
    };
    let name = safe_file_name(title, src.ext);
    let dest = dir.join(name);
    let part = part_path(&dest);
    let _ = fs::remove_file(&part);
    let mut cleanup = PartCleanup(Some(part.clone()));

    let dest_str = dest.to_string_lossy().into_owned();
    let _ = store.set_download_path(dl_id, &src.quality, &dest_str);
    let _ = store.set_download_state(dl_id, DownloadState::Fetching.as_str(), None, None);
    {
        let vid_ui = vid.to_owned();
        let dl_ui = dl_id.to_owned();
        let dest_ui = dest.clone();
        let total_i64 = src
            .content_length
            .and_then(|n| i64::try_from(n).ok())
            .unwrap_or(0);
        crate::on_main(move |d| {
            update_entry(
                &vid_ui,
                &dl_ui,
                DownloadState::Fetching,
                0,
                total_i64,
                Some(dest_ui),
                true,
            );
            d.sync_download_pill(&vid_ui);
        });
    }

    let total: i64 = if let Some(total) = src.content_length.filter(|&n| n > 0) {
        let total_i64 = i64::try_from(total).unwrap_or(i64::MAX);
        let mut done: u64 = 0;
        while let Some((start, end)) = next_range(done, total) {
            let chunk =
                crate::data::fetch_range(&src.url, start, end, (CHUNK_BYTES as usize) + 1024)
                    .await
                    .map_err(|e| crate::data::err_kind(&e).to_owned())?;
            verify_part_size(chunk.len() as u64, end - start + 1).map_err(|e| e.to_string())?;
            let part_write = part.clone();
            let write_len = chunk.len() as u64;
            tokio::task::spawn_blocking(move || -> Result<(), String> {
                let mut f = OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(&part_write)
                    .map_err(|e| e.to_string())?;
                f.write_all(&chunk).map_err(|e| e.to_string())?;
                Ok(())
            })
            .await
            .map_err(|e| e.to_string())??;
            done += write_len;
            let done_i64 = i64::try_from(done).unwrap_or(total_i64);
            let _ = store.update_download_progress(dl_id, done_i64, total_i64);
            let vid_ui = vid.to_owned();
            let dl_ui = dl_id.to_owned();
            crate::on_main(move |d| {
                update_entry(
                    &vid_ui,
                    &dl_ui,
                    DownloadState::Fetching,
                    done_i64,
                    total_i64,
                    None,
                    true,
                );
                d.sync_download_pill(&vid_ui);
            });
        }
        total_i64
    } else {
        const MAX_DIRECT_BYTES: usize = 250 * 1024 * 1024;
        let bytes = crate::data::fetch_media(&src.url, MAX_DIRECT_BYTES)
            .await
            .map_err(|e| crate::data::err_kind(&e).to_owned())?;
        check_storage_limit(used, bytes.len() as u64, limit)
            .map_err(|_| STORAGE_LIMIT_ERR.to_owned())?;
        let total = i64::try_from(bytes.len()).unwrap_or(i64::MAX);
        let part_write = part.clone();
        tokio::task::spawn_blocking(move || {
            fs::write(&part_write, &bytes).map_err(|e| e.to_string())
        })
        .await
        .map_err(|e| e.to_string())??;
        let _ = store.update_download_progress(dl_id, total, total);
        total
    };

    let (p2, d2) = (part.clone(), dest.clone());
    tokio::task::spawn_blocking(move || fs::rename(&p2, &d2).map_err(|e| e.to_string()))
        .await
        .map_err(|e| e.to_string())??;
    cleanup.disarm();
    Ok((dest, total))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(tag: &str) -> Self {
            static SEQ: AtomicU64 = AtomicU64::new(0);
            let n = SEQ.fetch_add(1, Ordering::Relaxed);
            let dir =
                std::env::temp_dir().join(format!("mica-dl-test-{tag}-{}-{n}", std::process::id()));
            fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn part_path_appends_part_suffix() {
        assert_eq!(
            part_path(Path::new("/tmp/video.mp4")),
            PathBuf::from("/tmp/video.mp4.part")
        );
    }

    #[test]
    fn storage_limit_bytes_maps_choices() {
        const GIB: u64 = 1024 * 1024 * 1024;
        assert_eq!(storage_limit_bytes(StorageLimit::Gb10), Some(10 * GIB));
        assert_eq!(storage_limit_bytes(StorageLimit::Gb20), Some(20 * GIB));
        assert_eq!(storage_limit_bytes(StorageLimit::Gb50), Some(50 * GIB));
        assert_eq!(storage_limit_bytes(StorageLimit::Unlimited), None);
        assert!(
            check_storage_limit(9 * GIB, 2 * GIB, storage_limit_bytes(StorageLimit::Gb10)).is_err()
        );
        assert!(
            check_storage_limit(8 * GIB, 2 * GIB, storage_limit_bytes(StorageLimit::Gb10)).is_ok()
        );
    }

    #[test]
    fn local_file_requires_done_state_and_file_on_disk() {
        let tmp = TempDir::new("local-file");
        let vid = "dltest00001";
        let file = tmp.0.join("sample.mp4");
        fs::write(&file, b"mp4bytes").unwrap();

        set_entry(
            vid,
            Entry {
                dl_id: Some("dl-1".into()),
                state: DownloadState::Fetching,
                bytes_done: 4,
                bytes_total: 8,
                path: Some(file.clone()),
                active: true,
            },
        );
        assert_eq!(local_file(vid), None);

        update_entry(
            vid,
            "dl-1",
            DownloadState::Done,
            8,
            8,
            Some(file.clone()),
            false,
        );
        assert_eq!(local_file(vid), Some(file.clone()));

        fs::remove_file(&file).unwrap();
        assert_eq!(local_file(vid), None);

        STATUS.with_borrow_mut(|m| m.remove(vid));
    }

    #[test]
    fn remove_video_downloads_cleans_files_and_sqlite_rows() {
        let tmp = TempDir::new("cleanup");
        let store = mica_store::Store::open(&tmp.0.join("mica.db")).unwrap();

        let video = VideoRow {
            id: "vid12345678".into(),
            title: "Test video".into(),
            ..Default::default()
        };
        let saved = tmp.0.join("Test video.mp4");
        let part = part_path(&saved);
        fs::write(&saved, b"saved").unwrap();
        fs::write(&part, b"part").unwrap();

        let dl = DownloadRow {
            id: "dl-1".into(),
            video_id: video.id.clone(),
            playlist_id: None,
            state: DownloadState::Done.as_str().into(),
            quality: "1080p".into(),
            audio_only: false,
            bytes_total: 5,
            bytes_done: 5,
            part_paths: Some(saved.to_string_lossy().into_owned()),
            file_bookmark: None,
            error: None,
            created_at: 1000,
            finished_at: Some(2000),
        };
        store.enqueue_video_download(&video, &dl).unwrap();
        assert_eq!(store.list_downloads().unwrap().len(), 1);

        // Cancel-style cleanup keeps a completed file while deleting .part and DB row.
        remove_video_downloads(&store, &video.id, Some(saved.clone()), false);
        assert!(!part.exists());
        assert!(saved.exists());
        assert!(store.list_downloads().unwrap().is_empty());

        // Re-enqueue and perform full remove (deletes saved file, .part, and DB row).
        fs::write(&part, b"part2").unwrap();
        store.enqueue_video_download(&video, &dl).unwrap();
        remove_video_downloads(&store, &video.id, Some(saved.clone()), true);
        assert!(!part.exists());
        assert!(!saved.exists());
        assert!(store.list_downloads().unwrap().is_empty());
        assert_eq!(store.total_download_bytes().unwrap(), 0);
    }

    #[test]
    fn abort_handle_and_part_cleanup_remove_partial_file() {
        let tmp = TempDir::new("abort");
        let part = tmp.0.join("abort.mp4.part");
        fs::write(&part, b"partial").unwrap();

        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let part_in_task = part.clone();
        let handle = rt.spawn(async move {
            let _guard = PartCleanup(Some(part_in_task));
            std::future::pending::<()>().await;
        });
        let vid = "abortvid001";
        TASKS.with_borrow_mut(|t| t.insert(vid.to_owned(), handle.abort_handle()));
        rt.block_on(async {
            tokio::task::yield_now().await;
            TASKS.with_borrow_mut(|t| {
                if let Some(h) = t.remove(vid) {
                    h.abort();
                }
            });
            let _ = handle.await;
            tokio::task::yield_now().await;
        });
        drop(rt);
        assert!(!part.exists());
    }
}
