//! Background chunked video/audio downloads saved into the active profile's folder.

use std::cell::RefCell;
use std::collections::HashMap;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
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
const MAX_DIRECT_BYTES: usize = 250 * 1024 * 1024;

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

static DL_SEQ: AtomicU64 = AtomicU64::new(0);
static RESERVED: OnceLock<Mutex<HashMap<String, (u64, u64)>>> = OnceLock::new();

fn reserved_map() -> &'static Mutex<HashMap<String, (u64, u64)>> {
    RESERVED.get_or_init(|| Mutex::new(HashMap::new()))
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

struct ReserveGuard(String);

impl Drop for ReserveGuard {
    fn drop(&mut self) {
        let mut map = reserved_map()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        map.remove(&self.0);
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

fn saved_file_name(title: &str, vid: &str, ext: &str) -> String {
    let trimmed = title.trim();
    if trimmed.is_empty() {
        return safe_file_name(vid, ext);
    }
    const MAX_TITLE_BYTES: usize = 170;
    let short = if trimmed.len() > MAX_TITLE_BYTES {
        let mut end = MAX_TITLE_BYTES;
        while !trimmed.is_char_boundary(end) {
            end -= 1;
        }
        trimmed[..end].trim_end()
    } else {
        trimmed
    };
    safe_file_name(&format!("{short} [{vid}]"), ext)
}

fn part_path(dest: &Path, dl_id: &str) -> PathBuf {
    let mut part_os = dest.as_os_str().to_os_string();
    part_os.push(format!(".{dl_id}.part"));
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

fn reserve_quota(
    store: &mica_store::Store,
    dl_id: &str,
    needed: u64,
    limit: Option<u64>,
) -> Result<u64, String> {
    let mut map = reserved_map()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let db_used = u64::try_from(store.total_download_bytes().unwrap_or(0)).unwrap_or(0);
    let other_pending: u64 = map
        .iter()
        .filter(|(k, _)| k.as_str() != dl_id)
        .map(|(_, &(total, done))| total.saturating_sub(done))
        .fold(0u64, u64::saturating_add);
    let effective_used = db_used.saturating_add(other_pending);
    check_storage_limit(effective_used, needed, limit).map_err(|_| STORAGE_LIMIT_ERR.to_owned())?;
    if needed > 0 && !dl_id.is_empty() {
        map.insert(dl_id.to_owned(), (needed, 0));
    }
    Ok(effective_used)
}

fn update_reserved_done(dl_id: &str, done: u64) {
    let mut map = reserved_map()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(slot) = map.get_mut(dl_id) {
        slot.1 = done;
    }
}

fn matches_dl(video_id: &str, dl_id: &str) -> bool {
    STATUS.with_borrow(|map| {
        map.get(video_id)
            .and_then(|e| e.dl_id.as_deref())
            .is_some_and(|id| id == dl_id)
    })
}

fn cleanup_stale_rows_on_launch(store: &mica_store::Store) -> mica_store::Result<Vec<DownloadRow>> {
    let mut rows = store.list_downloads()?;
    for r in &mut rows {
        if matches!(
            DownloadState::parse(&r.state),
            Some(DownloadState::Queued | DownloadState::Fetching | DownloadState::Joining)
        ) {
            r.state = DownloadState::Failed.as_str().to_owned();
            r.bytes_done = 0;
            r.error = Some("interrupted".to_owned());
            let _ = store.update_download_progress(&r.id, 0, 0);
            let _ = store.set_download_state(
                &r.id,
                DownloadState::Failed.as_str(),
                Some("interrupted"),
                None,
            );
            if let Some(p) = r.part_paths.as_deref() {
                let _ = fs::remove_file(part_path(Path::new(p), &r.id));
            }
        }
    }
    Ok(rows)
}

/// Populate the in-memory download status cache from the store at launch.
pub(crate) fn load_cache() {
    crate::state::with_store(cleanup_stale_rows_on_launch, |d, rows| {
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
    });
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

fn remove_files_for_row(path: &Path, dl_id: &str, include_saved: bool) {
    let _ = fs::remove_file(part_path(path, dl_id));
    if include_saved {
        let _ = fs::remove_file(path);
    }
}

fn cancel_download_by_id(store: &mica_store::Store, dl_id: &str, cached_path: Option<PathBuf>) {
    if let Some(p) = cached_path.as_deref() {
        remove_files_for_row(p, dl_id, false);
    }
    if let Ok(rows) = store.list_downloads()
        && let Some(r) = rows.into_iter().find(|r| r.id == dl_id)
        && let Some(p) = r.part_paths.as_deref()
    {
        remove_files_for_row(Path::new(p), dl_id, false);
    }
    let _ = store.remove_download(dl_id);
}

fn remove_video_downloads(
    store: &mica_store::Store,
    video_id: &str,
    cached_path: Option<PathBuf>,
    cached_dl_id: Option<&str>,
    include_saved: bool,
) {
    if let (Some(p), Some(id)) = (cached_path.as_deref(), cached_dl_id) {
        remove_files_for_row(p, id, include_saved);
    } else if include_saved && let Some(p) = cached_path.as_deref() {
        let _ = fs::remove_file(p);
    }
    if let Ok(rows) = store.list_downloads() {
        for r in rows {
            if r.video_id != video_id {
                continue;
            }
            if let Some(p) = r.part_paths.as_deref() {
                let del_saved = include_saved || r.state != DownloadState::Done.as_str();
                remove_files_for_row(Path::new(p), &r.id, del_saved);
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
    let (dl_id, cached_path) = match entry {
        Some(e) => (e.dl_id, e.path),
        None => (None, None),
    };
    crate::with_app(|d| d.sync_download_pill(video_id));

    let vid = video_id.to_owned();
    let Some(store) = crate::startup::store().cloned() else {
        if let (Some(p), Some(id)) = (cached_path.as_deref(), dl_id.as_deref()) {
            remove_files_for_row(p, id, false);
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
            if let Some(id) = dl_id.as_deref() {
                cancel_download_by_id(&store, id, cached_path);
            } else {
                remove_video_downloads(&store, &vid_db, cached_path, None, false);
            }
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
    let (dl_id, cached_path) = match entry {
        Some(e) => (e.dl_id, e.path),
        None => (None, None),
    };
    crate::with_app(|d| d.sync_download_pill(video_id));

    let vid = video_id.to_owned();
    let Some(store) = crate::startup::store().cloned() else {
        if let Some(p) = cached_path.as_deref() {
            if let Some(id) = dl_id.as_deref() {
                remove_files_for_row(p, id, true);
            } else {
                let _ = fs::remove_file(p);
            }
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
            remove_video_downloads(&store, &vid_db, cached_path, dl_id.as_deref(), true);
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
    let cached: Vec<(Option<String>, PathBuf)> = STATUS.with_borrow_mut(|m| {
        m.drain()
            .filter_map(|(_, e)| e.path.map(|p| (e.dl_id, p)))
            .collect()
    });
    crate::with_app(|d| {
        let current = d.ivars().watch.borrow().as_ref().map(|w| w.page.id.clone());
        if let Some(vid) = current {
            d.sync_download_pill(&vid);
        }
    });

    let Some(store) = crate::startup::store().cloned() else {
        for (id, p) in &cached {
            if let Some(id) = id.as_deref() {
                remove_files_for_row(p, id, true);
            } else {
                let _ = fs::remove_file(p);
            }
        }
        crate::with_app(|d| {
            d.toast("Downloads removed.");
            d.refresh_if_downloads();
        });
        return;
    };

    crate::runtime().spawn(async move {
        let _ = tokio::task::spawn_blocking(move || {
            for (id, p) in &cached {
                if let Some(id) = id.as_deref() {
                    remove_files_for_row(p, id, true);
                } else {
                    let _ = fs::remove_file(p);
                }
            }
            if let Ok(rows) = store.list_downloads() {
                for r in rows {
                    if let Some(p) = r.part_paths.as_deref() {
                        remove_files_for_row(Path::new(p), &r.id, true);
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
    if reserve_quota(&store, "", 0, limit).is_err() {
        d.toast(STORAGE_LIMIT_TOAST);
        return;
    }

    let audio_only = crate::state::get::<DownloadAudioOnly>();
    let created_at = now_ms();
    let seq = DL_SEQ.fetch_add(1, Ordering::Relaxed);
    let dl_id = format!("dl-{}-{created_at}-{seq}", row.id);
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
                let _ = store.update_download_progress(&dl_id, 0, 0);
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
    let _reserve_guard = ReserveGuard(dl_id.to_owned());
    let src = crate::data::download_source(vid, audio_only)
        .await
        .map_err(|e| crate::data::err_kind(&e).to_owned())?;

    let effective_used = reserve_quota(store, dl_id, src.content_length.unwrap_or(0), limit)?;

    let title = if src.title.trim().is_empty() {
        title_fallback
    } else {
        src.title.as_str()
    };
    let name = saved_file_name(title, vid, src.ext);
    let dest = dir.join(name);
    let part = part_path(&dest, dl_id);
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
            update_reserved_done(dl_id, done);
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
        let remaining_cap = limit
            .map(|l| l.saturating_sub(effective_used))
            .unwrap_or(MAX_DIRECT_BYTES as u64)
            .min(MAX_DIRECT_BYTES as u64) as usize;
        if remaining_cap == 0 {
            return Err(STORAGE_LIMIT_ERR.to_owned());
        }
        let bytes = match crate::data::fetch_media(&src.url, remaining_cap).await {
            Ok(b) => b,
            Err(mica_yt::YtError::TooLarge)
                if limit.is_some() && remaining_cap < MAX_DIRECT_BYTES =>
            {
                return Err(STORAGE_LIMIT_ERR.to_owned());
            }
            Err(e) => return Err(crate::data::err_kind(&e).to_owned()),
        };
        reserve_quota(store, dl_id, bytes.len() as u64, limit)?;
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
    fn saved_file_name_includes_video_id_and_part_path_scopes_dl_id() {
        let a = saved_file_name("Same Title", "vidAAAAAAAA", "mp4");
        let b = saved_file_name("Same Title", "vidBBBBBBBB", "mp4");
        assert_ne!(a, b);
        assert_eq!(a, "Same Title [vidAAAAAAAA].mp4");
        assert_eq!(b, "Same Title [vidBBBBBBBB].mp4");

        let long = "x".repeat(250);
        let long_a = saved_file_name(&long, "vidAAAAAAAA", "mp4");
        let long_b = saved_file_name(&long, "vidBBBBBBBB", "mp4");
        assert_ne!(long_a, long_b);
        assert!(long_a.contains("[vidAAAAAAAA].mp4"));

        assert_eq!(
            part_path(Path::new("/tmp/video.mp4"), "dl-1"),
            PathBuf::from("/tmp/video.mp4.dl-1.part")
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
    fn concurrent_reservations_enforce_storage_limit() {
        let tmp = TempDir::new("quota");
        let store = mica_store::Store::open(&tmp.0.join("mica.db")).unwrap();
        let g1 = ReserveGuard("dl-q1".into());
        let g2 = ReserveGuard("dl-q2".into());
        assert!(reserve_quota(&store, "dl-q1", 60, Some(100)).is_ok());
        assert_eq!(
            reserve_quota(&store, "dl-q2", 50, Some(100)),
            Err(STORAGE_LIMIT_ERR.to_owned())
        );
        assert!(reserve_quota(&store, "dl-q2", 40, Some(100)).is_ok());
        drop(g1);
        assert!(reserve_quota(&store, "dl-q2", 90, Some(100)).is_ok());
        drop(g2);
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
    fn cancel_by_id_keeps_newer_row_and_cleanup_marks_stale_failed() {
        let tmp = TempDir::new("cleanup");
        let store = mica_store::Store::open(&tmp.0.join("mica.db")).unwrap();

        let video = VideoRow {
            id: "vid12345678".into(),
            title: "Test video".into(),
            ..Default::default()
        };
        let saved = tmp.0.join("Test video [vid12345678].mp4");
        let part_old = part_path(&saved, "dl-old");
        let part_new = part_path(&saved, "dl-new");
        fs::write(&part_old, b"old").unwrap();
        fs::write(&part_new, b"new").unwrap();

        let dl_old = DownloadRow {
            id: "dl-old".into(),
            video_id: video.id.clone(),
            playlist_id: None,
            state: DownloadState::Fetching.as_str().into(),
            quality: "1080p".into(),
            audio_only: false,
            bytes_total: 100,
            bytes_done: 20,
            part_paths: Some(saved.to_string_lossy().into_owned()),
            file_bookmark: None,
            error: None,
            created_at: 1000,
            finished_at: None,
        };
        let mut dl_new = dl_old.clone();
        dl_new.id = "dl-new".into();
        dl_new.created_at = 2000;

        store.enqueue_video_download(&video, &dl_old).unwrap();
        store.enqueue_video_download(&video, &dl_new).unwrap();

        // Cancelling `dl-old` deletes only `dl-old` and leaves `dl-new` untouched.
        cancel_download_by_id(&store, "dl-old", Some(saved.clone()));
        assert!(!part_old.exists());
        assert!(part_new.exists());
        let rows = store.list_downloads().unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].id, "dl-new");

        // Startup cleanup marks stale interrupted fetching row as failed, zeroes bytes, removes .part.
        let cleaned = cleanup_stale_rows_on_launch(&store).unwrap();
        assert_eq!(cleaned.len(), 1);
        assert_eq!(cleaned[0].state, "failed");
        assert_eq!(cleaned[0].bytes_done, 0);
        assert!(!part_new.exists());
        assert_eq!(store.total_download_bytes().unwrap(), 0);

        // Full remove cleans completed saved file + DB row.
        fs::write(&saved, b"saved").unwrap();
        store
            .set_download_state("dl-new", DownloadState::Done.as_str(), None, Some(3000))
            .unwrap();
        remove_video_downloads(&store, &video.id, Some(saved.clone()), Some("dl-new"), true);
        assert!(!saved.exists());
        assert!(store.list_downloads().unwrap().is_empty());
    }

    #[test]
    fn abort_handle_and_part_cleanup_remove_partial_file() {
        let tmp = TempDir::new("abort");
        let part = tmp.0.join("abort.mp4.dl-1.part");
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
