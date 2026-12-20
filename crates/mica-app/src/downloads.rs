//! Background chunked video/audio downloads saved into the active profile's folder.

use std::cell::RefCell;
use std::collections::HashMap;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

use mica_core::downloads::{
    CHUNK_BYTES, DownloadState, check_storage_limit, iso639_2_lang, iso8601_date,
    max_height_for_quality, next_range, safe_file_name, verify_part_size,
};
use mica_core::settings::{
    DownloadAudioOnly, DownloadQuality, EmbedChapters, EmbedMetadata, EmbedSubtitles, Quality,
    Storage, StorageLimit,
};
use mica_media::mux::{Chapter as MuxChapter, Container, Cue as MuxCue, Meta as MuxMeta, Mux};
use mica_store::{DownloadRow, VideoRow};
use mica_yt::YtError;
use mica_yt::feed::WatchPage;
use mica_yt::innertube::{CaptionTrack, Format, StreamingData, VideoDetails, media_url_allowed};
use objc2::DefinedClass;

use crate::ui::Delegate;

const STORAGE_LIMIT_ERR: &str = "storage_limit";
const STORAGE_LIMIT_TOAST: &str =
    "Storage limit reached. Remove a download or raise the limit in Settings.";
/// Largest download whose length the server did not tell us; it streams to disk.
const MAX_UNKNOWN_LENGTH_BYTES: u64 = 16 * 1024 * 1024 * 1024;
const ARTWORK_MAX_BYTES: usize = 2 * 1024 * 1024;

#[derive(Clone, Copy)]
struct DownloadPrefs {
    audio_only: bool,
    quality: Quality,
    embed_metadata: bool,
    embed_chapters: bool,
    embed_subtitles: bool,
    limit: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct StreamTrack {
    url: String,
    content_length: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum DownloadPlan {
    Dash {
        video: StreamTrack,
        audio: StreamTrack,
        quality: String,
    },
    Single {
        track: StreamTrack,
        ext: &'static str,
        quality: String,
        audio_only: bool,
    },
}

impl DownloadPlan {
    fn ext(&self) -> &'static str {
        match self {
            DownloadPlan::Dash { .. } => "mp4",
            DownloadPlan::Single { ext, .. } => ext,
        }
    }

    fn quality(&self) -> &str {
        match self {
            DownloadPlan::Dash { quality, .. } | DownloadPlan::Single { quality, .. } => quality,
        }
    }

    fn is_preferred(&self, want_audio_only: bool) -> bool {
        if want_audio_only {
            matches!(self, DownloadPlan::Single { ext: "m4a", .. })
        } else {
            matches!(self, DownloadPlan::Dash { .. })
        }
    }

    fn total_bytes(&self) -> Option<u64> {
        match self {
            DownloadPlan::Dash { video, audio, .. } => {
                Some(video.content_length?.saturating_add(audio.content_length?))
            }
            DownloadPlan::Single { track, .. } => track.content_length,
        }
    }

    fn known_bytes(&self) -> u64 {
        match self {
            DownloadPlan::Dash { video, audio, .. } => video
                .content_length
                .unwrap_or(0)
                .saturating_add(audio.content_length.unwrap_or(0)),
            DownloadPlan::Single { track, .. } => track.content_length.unwrap_or(0),
        }
    }
}

struct ResolvedDownload {
    plan: DownloadPlan,
    details: Option<VideoDetails>,
    captions: Vec<CaptionTrack>,
}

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

struct AbortFlagGuard(Arc<AtomicBool>);

impl AbortFlagGuard {
    fn new() -> (Self, Arc<AtomicBool>) {
        let flag = Arc::new(AtomicBool::new(false));
        (Self(flag.clone()), flag)
    }

    fn disarm(self) {
        std::mem::forget(self);
    }
}

impl Drop for AbortFlagGuard {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release);
    }
}

async fn run_mux_join(
    video: Option<PathBuf>,
    audio: PathBuf,
    mux_meta: MuxMeta,
) -> Result<(), String> {
    let dest = mux_meta.output.clone();
    let (abort_guard, aborted) = AbortFlagGuard::new();
    let mut dest_cleanup = PartCleanup(Some(dest));
    tokio::task::spawn_blocking(move || {
        if aborted.load(Ordering::Acquire) {
            return Err("cancelled".to_owned());
        }
        let saved = Mux::join(video.as_deref(), &audio, &mux_meta).map_err(|e| e.to_string())?;
        if aborted.load(Ordering::Acquire) {
            let _ = fs::remove_file(&saved.path);
            return Err("cancelled".to_owned());
        }
        Ok(())
    })
    .await
    .map_err(|e| e.to_string())??;
    abort_guard.disarm();
    dest_cleanup.disarm();
    Ok(())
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

fn part_path_with_tag(dest: &Path, dl_id: &str, tag: &str) -> PathBuf {
    let mut part_os = dest.as_os_str().to_os_string();
    if tag.is_empty() {
        part_os.push(format!(".{dl_id}.part"));
    } else {
        part_os.push(format!(".{dl_id}.{tag}"));
    }
    PathBuf::from(part_os)
}

/// Tag of a track's part file. The expected length is in the name, so bytes of another
/// format (another length) are never resumed into.
fn track_tag(prefix: &str, len: Option<u64>, ext: &str) -> String {
    let len = len.filter(|&n| n > 0).map(|n| n.to_string());
    [Some(prefix), len.as_deref(), Some("part"), Some(ext)]
        .into_iter()
        .flatten()
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(".")
}

fn part_path(dest: &Path, dl_id: &str, len: Option<u64>) -> PathBuf {
    let ext = dest
        .extension()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("mp4");
    part_path_with_tag(dest, dl_id, &track_tag("", len, ext))
}

/// Bytes of a part file that can be kept: its length, or 0 (file removed) if it is longer
/// than the whole track.
fn resume_len(part: &Path, total: u64) -> u64 {
    match fs::metadata(part).map(|m| m.len()) {
        Ok(n) if n <= total => n,
        Ok(_) => {
            let _ = fs::remove_file(part);
            0
        }
        Err(_) => 0,
    }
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

/// Check that `needed` bytes (the whole download `dl_id`, parts already on disk included)
/// fit next to every other download, and reserve them. Returns what the others use.
fn reserve_quota(
    store: &mica_store::Store,
    dl_id: &str,
    needed: u64,
    limit: Option<u64>,
) -> Result<u64, String> {
    let mut map = reserved_map()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let db_all = u64::try_from(store.total_download_bytes().unwrap_or(0)).unwrap_or(0);
    let db_others =
        u64::try_from(store.total_download_bytes_excluding(dl_id).unwrap_or(0)).unwrap_or(0);
    let other_pending: u64 = map
        .iter()
        .filter(|(k, _)| k.as_str() != dl_id)
        .map(|(_, &(total, done))| total.saturating_sub(done))
        .fold(0u64, u64::saturating_add);
    let effective_used = db_others.saturating_add(other_pending);
    check_storage_limit(effective_used, needed, limit).map_err(|_| STORAGE_LIMIT_ERR.to_owned())?;
    if needed > 0 && !dl_id.is_empty() {
        map.insert(dl_id.to_owned(), (needed, db_all.saturating_sub(db_others)));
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

/// Bytes of the parts of row `dl_id` on disk (the artwork temp file is not part of the video).
fn part_bytes_on_disk(dest: &Path, dl_id: &str) -> u64 {
    files_with_prefix(dest, dl_id)
        .filter(|p| !p.to_string_lossy().ends_with(".art.jpg"))
        .filter_map(|p| fs::metadata(p).ok())
        .map(|m| m.len())
        .sum()
}

fn files_with_prefix(dest: &Path, dl_id: &str) -> impl Iterator<Item = PathBuf> {
    let prefix = dest
        .file_name()
        .and_then(|n| n.to_str())
        .map(|n| format!("{n}.{dl_id}."));
    let entries = dest.parent().and_then(|d| fs::read_dir(d).ok());
    entries
        .into_iter()
        .flatten()
        .flatten()
        .filter(move |e| {
            let name = e.file_name();
            prefix
                .as_deref()
                .zip(name.to_str())
                .is_some_and(|(p, n)| n.starts_with(p))
        })
        .map(|e| e.path())
}

/// Delete the files in `dir` that belong to no finished download and no row that can still
/// resume: leftovers of a crash or quit, such as hidden `.mica-part` join files.
fn sweep_orphans(dir: &Path, rows: &[DownloadRow]) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let name_of = |r: &DownloadRow| {
        r.part_paths
            .as_deref()
            .and_then(|p| Path::new(p).file_name())
            .and_then(|n| n.to_str())
            .map(str::to_owned)
    };
    let keep_names: Vec<String> = rows
        .iter()
        .filter(|r| r.state == DownloadState::Done.as_str())
        .filter_map(name_of)
        .collect();
    let keep_prefixes: Vec<String> = rows
        .iter()
        .filter(|r| r.state != DownloadState::Done.as_str())
        .filter_map(|r| name_of(r).map(|n| format!("{n}.{}.", r.id)))
        .collect();
    for e in entries.flatten() {
        let name = e.file_name();
        let Some(name) = name.to_str() else { continue };
        let kept = keep_names.iter().any(|n| n == name)
            || keep_prefixes.iter().any(|p| name.starts_with(p.as_str()));
        if !kept && e.file_type().is_ok_and(|t| t.is_file()) {
            let _ = fs::remove_file(e.path());
        }
    }
}

/// At launch: a row left mid-download by a quit or crash becomes `Paused` with the bytes
/// its parts hold; its files are kept so it resumes. Files of no row are swept.
fn recover_rows_on_launch(
    store: &mica_store::Store,
    dir: Option<&Path>,
) -> mica_store::Result<Vec<(DownloadRow, Option<VideoRow>)>> {
    for r in store.list_downloads()? {
        if matches!(
            DownloadState::parse(&r.state),
            Some(DownloadState::Queued | DownloadState::Fetching | DownloadState::Joining)
        ) {
            let have = r
                .part_paths
                .as_deref()
                .map_or(0, |p| part_bytes_on_disk(Path::new(p), &r.id));
            let _ = store.update_download_progress(
                &r.id,
                i64::try_from(have).unwrap_or(i64::MAX),
                r.bytes_total,
            );
            let _ = store.set_download_state(&r.id, DownloadState::Paused.as_str(), None, None);
        }
    }
    let rows = store.list_downloads_with_videos()?;
    if let Some(dir) = dir {
        let plain: Vec<DownloadRow> = rows.iter().map(|(r, _)| r.clone()).collect();
        sweep_orphans(dir, &plain);
    }
    Ok(rows)
}

/// A profile switch: running downloads stop where they are (their rows stay in the profile's
/// database as they are, and come back paused when it is entered again, as after a quit),
/// and the status cache and reserved space are emptied.
pub(crate) fn reset() {
    TASKS.with_borrow_mut(|t| {
        for (_, h) in t.drain() {
            h.abort();
        }
    });
    STATUS.with_borrow_mut(HashMap::clear);
    reserved_map()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clear();
}

#[cfg(test)]
pub(crate) fn test_fill() {
    STATUS.with_borrow_mut(|m| {
        m.insert(
            "a".into(),
            Entry {
                dl_id: None,
                state: DownloadState::Paused,
                bytes_done: 0,
                bytes_total: 0,
                path: None,
                active: false,
            },
        );
    });
}

#[cfg(test)]
pub(crate) fn test_holds() -> bool {
    STATUS.with_borrow(|m| !m.is_empty())
}

/// Populate the in-memory download status cache from the store at launch.
pub(crate) fn load_cache() {
    let dir = crate::startup::data_folder().map(|d| d.join("downloads"));
    crate::state::with_store(
        move |s| recover_rows_on_launch(s, dir.as_deref()),
        |d, rows| {
            let Some(rows) = rows else { return };
            let paused: Vec<VideoRow> = rows
                .iter()
                .filter(|(r, _)| r.state == DownloadState::Paused.as_str())
                .map(|(r, v)| {
                    v.clone().unwrap_or_else(|| VideoRow {
                        id: r.video_id.clone(),
                        ..Default::default()
                    })
                })
                .collect();
            STATUS.with_borrow_mut(|map| {
                for (r, _) in rows {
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
            for video in &paused {
                start(d, video);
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

fn remove_files_for_row(path: &Path, dl_id: &str, include_saved: bool) {
    for p in files_with_prefix(path, dl_id) {
        let _ = fs::remove_file(p);
    }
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
    let Some(store) = crate::startup::store() else {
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
    let Some(store) = crate::startup::store() else {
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

    let Some(store) = crate::startup::store() else {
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

    if !crate::state::may_remember() {
        d.toast("Downloads are off in Incognito: they would be kept on this Mac.");
        return;
    }
    let Some(dir) = downloads_dir() else {
        d.toast("Could not prepare downloads folder.");
        return;
    };
    let Some(store) = crate::startup::store() else {
        d.toast("Downloads are unavailable right now.");
        return;
    };

    let prefs = DownloadPrefs {
        audio_only: crate::state::get::<DownloadAudioOnly>(),
        quality: crate::state::get::<DownloadQuality>(),
        embed_metadata: crate::state::get::<EmbedMetadata>(),
        embed_chapters: crate::state::get::<EmbedChapters>(),
        embed_subtitles: crate::state::get::<EmbedSubtitles>(),
        limit: storage_limit_bytes(crate::state::get::<Storage>()),
    };
    if reserve_quota(&store, "", 0, prefs.limit).is_err() {
        d.toast(STORAGE_LIMIT_TOAST);
        return;
    }

    let created_at = now_ms();
    let resumed = take_resumable(&store, &row.id);
    let dl_id = resumed.as_ref().map_or_else(
        || {
            let seq = DL_SEQ.fetch_add(1, Ordering::Relaxed);
            format!("dl-{}-{created_at}-{seq}", row.id)
        },
        |r| r.id.clone(),
    );
    let resume_dest = resumed
        .as_ref()
        .and_then(|r| r.part_paths.as_deref())
        .map(PathBuf::from);
    let (have_done, have_total) = resumed
        .as_ref()
        .map_or((0, 0), |r| (r.bytes_done, r.bytes_total));
    let vid = row.id.clone();
    let title_fallback = row.title.clone();
    let vrow = row.clone();
    let dl_row = DownloadRow {
        id: dl_id.clone(),
        video_id: vid.clone(),
        playlist_id: None,
        state: DownloadState::Queued.as_str().into(),
        quality: if prefs.audio_only {
            "audio".into()
        } else {
            format!("{}p", max_height_for_quality(prefs.quality))
        },
        audio_only: prefs.audio_only,
        bytes_total: 0,
        bytes_done: 0,
        part_paths: None,
        file_bookmark: None,
        error: None,
        created_at,
        finished_at: None,
    };

    let queued = if resumed.is_some() {
        store.set_download_state(&dl_id, DownloadState::Queued.as_str(), None, None)
    } else {
        store.enqueue_video_download(&vrow, &dl_row)
    };
    if let Err(e) = queued {
        eprintln!("mica: enqueue download: {e}");
        d.toast("Couldn't start download.");
        return;
    }

    set_entry(
        &vid,
        Entry {
            dl_id: Some(dl_id.clone()),
            state: DownloadState::Queued,
            bytes_done: have_done,
            bytes_total: have_total,
            path: resume_dest.clone(),
            active: true,
        },
    );
    d.sync_download_pill(&vid);
    d.toast(if resume_dest.is_some() {
        "Resuming download…"
    } else {
        "Downloading…"
    });
    d.refresh_if_downloads();

    let vid_task = vid.clone();
    let handle = crate::runtime().spawn(async move {
        let outcome = run_download(
            &store,
            &dl_id,
            &vid,
            &title_fallback,
            prefs,
            dir,
            resume_dest,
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
                cancel_download_by_id(&store, &dl_id, None);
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

/// The row a new download of `video_id` continues: the newest unfinished one, whose parts
/// stay. Its other unfinished rows and finished ones whose file is gone are removed, so
/// the Downloads page shows one row per video.
fn take_resumable(store: &mica_store::Store, video_id: &str) -> Option<DownloadRow> {
    let mut keep = None;
    for r in store.list_downloads().ok()? {
        if r.video_id != video_id {
            continue;
        }
        let finished = r.state == DownloadState::Done.as_str();
        let file_ok = r
            .part_paths
            .as_deref()
            .is_some_and(|p| Path::new(p).is_file());
        if finished && file_ok {
            continue;
        }
        if !finished && keep.is_none() {
            keep = Some(r);
            continue;
        }
        if let Some(p) = r.part_paths.as_deref() {
            remove_files_for_row(Path::new(p), &r.id, false);
        }
        let _ = store.remove_download(&r.id);
    }
    keep
}

/// A downloaded file that will not play: delete it and mark the row failed, so the video
/// streams and Download starts it again.
pub(crate) fn mark_unplayable(video_id: &str) {
    let Some(e) = STATUS.with_borrow_mut(|m| m.remove(video_id)) else {
        return;
    };
    if let Some(p) = &e.path {
        let _ = fs::remove_file(p);
    }
    let (Some(dl_id), Some(store)) = (e.dl_id, crate::startup::store()) else {
        return;
    };
    let _ = store.update_download_progress(&dl_id, 0, 0);
    let _ = store.set_download_state(
        &dl_id,
        DownloadState::Failed.as_str(),
        Some("damaged file"),
        None,
    );
    crate::with_app(|d| d.refresh_if_downloads());
}

fn select_avc1_video(formats: &[Format], max_height: u32) -> Option<&Format> {
    let candidates: Vec<&Format> = formats
        .iter()
        .filter(|f| {
            f.is_video()
                && f.mime_type.starts_with("video/mp4")
                && f.codecs().starts_with("avc1")
                && f.url.as_deref().is_some_and(media_url_allowed)
        })
        .collect();
    candidates
        .iter()
        .copied()
        .filter(|f| f.height.unwrap_or(0) <= max_height)
        .max_by_key(|f| (f.height.unwrap_or(0), f.fps.unwrap_or(0), f.bitrate))
        .or_else(|| {
            candidates
                .into_iter()
                .min_by_key(|f| (f.height.unwrap_or(u32::MAX), std::cmp::Reverse(f.bitrate)))
        })
}

fn select_aac_audio(formats: &[Format]) -> Option<&Format> {
    formats
        .iter()
        .filter(|f| {
            f.is_audio()
                && f.mime_type.starts_with("audio/mp4")
                && f.codecs().starts_with("mp4a")
                && f.url.as_deref().is_some_and(media_url_allowed)
        })
        .max_by_key(|f| (f.codecs().starts_with("mp4a.40.2"), f.bitrate))
}

fn select_muxed_mp4(formats: &[Format], max_height: u32) -> Option<&Format> {
    let candidates: Vec<&Format> = formats
        .iter()
        .filter(|f| {
            f.mime_type.starts_with("video/mp4") && f.url.as_deref().is_some_and(media_url_allowed)
        })
        .collect();
    candidates
        .iter()
        .copied()
        .filter(|f| f.height.unwrap_or(0) <= max_height)
        .max_by_key(|f| (f.height.unwrap_or(0), f.bitrate))
        .or_else(|| {
            candidates
                .into_iter()
                .min_by_key(|f| (f.height.unwrap_or(u32::MAX), std::cmp::Reverse(f.bitrate)))
        })
}

fn stream_track(f: &Format) -> Option<StreamTrack> {
    Some(StreamTrack {
        url: f.url.clone()?,
        content_length: f.content_length,
    })
}

fn select_from_streaming(
    sd: &StreamingData,
    max_height: u32,
    audio_only: bool,
) -> Option<DownloadPlan> {
    if audio_only {
        if let Some(a) = select_aac_audio(&sd.adaptive_formats).and_then(stream_track) {
            return Some(DownloadPlan::Single {
                track: a,
                ext: "m4a",
                quality: "audio".into(),
                audio_only: true,
            });
        }
        return select_muxed_mp4(&sd.formats, max_height)
            .and_then(stream_track)
            .map(|track| DownloadPlan::Single {
                track,
                ext: "m4a",
                quality: "audio".into(),
                audio_only: true,
            });
    }

    if let (Some(v), Some(a)) = (
        select_avc1_video(&sd.adaptive_formats, max_height),
        select_aac_audio(&sd.adaptive_formats),
    ) && let (Some(vt), Some(at)) = (stream_track(v), stream_track(a))
    {
        return Some(DownloadPlan::Dash {
            video: vt,
            audio: at,
            quality: format!("{}p", v.height.unwrap_or(max_height)),
        });
    }

    if let Some(m) = select_muxed_mp4(&sd.formats, max_height)
        && let Some(track) = stream_track(m)
    {
        return Some(DownloadPlan::Single {
            track,
            ext: "mp4",
            quality: format!("{}p", m.height.unwrap_or(360)),
            audio_only: false,
        });
    }

    select_aac_audio(&sd.adaptive_formats)
        .and_then(stream_track)
        .map(|track| DownloadPlan::Single {
            track,
            ext: "m4a",
            quality: "audio".into(),
            audio_only: true,
        })
}

/// Does the server give out the last byte of every track? Some routes' links are cut off
/// partway through a big file (HTTP 403 past about 25 MB), so those plans are passed over.
async fn plan_reachable(plan: &DownloadPlan) -> bool {
    let tracks: Vec<&StreamTrack> = match plan {
        DownloadPlan::Dash { video, audio, .. } => vec![video, audio],
        DownloadPlan::Single { track, .. } => vec![track],
    };
    for t in tracks {
        if let Some(last) = t.content_length.filter(|&n| n > 0).map(|n| n - 1)
            && matches!(
                crate::data::fetch_range(&t.url, last, last, 1024).await,
                Err(YtError::StreamForbidden)
            )
        {
            return false;
        }
    }
    true
}

async fn resolve_download(vid: &str, prefs: DownloadPrefs) -> Result<ResolvedDownload, String> {
    if crate::lockin::covers(mica_core::lock::What::App) {
        return Err("locked".to_owned());
    }
    let ext = crate::yt().ok_or_else(|| "unavailable".to_owned())?;
    let max_h = max_height_for_quality(prefs.quality);
    let mut first_err: Option<YtError> = None;
    let mut fallback: Option<ResolvedDownload> = None;

    for r in &ext.routes {
        match ext.yt.player(vid, &r.client).await {
            Ok(raw_pr) => match raw_pr.into_playable() {
                Ok(pr) => {
                    if let Some(sd) = pr.streaming.as_ref()
                        && let Some(plan) = select_from_streaming(sd, max_h, prefs.audio_only)
                        && plan_reachable(&plan).await
                    {
                        let resolved = ResolvedDownload {
                            plan,
                            details: pr.details,
                            captions: pr.captions,
                        };
                        if resolved.plan.is_preferred(prefs.audio_only) {
                            return Ok(resolved);
                        }
                        if fallback.is_none() {
                            fallback = Some(resolved);
                        }
                    } else {
                        first_err.get_or_insert(YtError::NoPlayableFormat);
                    }
                }
                Err(e) => {
                    let stop = !e.try_next_route();
                    first_err.get_or_insert(e.clone());
                    if stop && fallback.is_none() {
                        return Err(crate::data::err_kind(&e).to_owned());
                    }
                }
            },
            Err(e) => {
                let stop = !e.try_next_route();
                first_err.get_or_insert(e.clone());
                if stop && fallback.is_none() {
                    return Err(crate::data::err_kind(&e).to_owned());
                }
            }
        }
    }

    if let Some(fb) = fallback {
        return Ok(fb);
    }
    if let Ok(src) = crate::data::download_source(vid, prefs.audio_only).await {
        let is_audio = prefs.audio_only || src.ext == "m4a";
        let ext_str: &'static str = if is_audio { "m4a" } else { "mp4" };
        return Ok(ResolvedDownload {
            plan: DownloadPlan::Single {
                track: StreamTrack {
                    url: src.url,
                    content_length: src.content_length,
                },
                ext: ext_str,
                quality: src.quality,
                audio_only: is_audio,
            },
            details: Some(VideoDetails {
                title: src.title,
                ..Default::default()
            }),
            captions: Vec::new(),
        });
    }
    Err(crate::data::err_kind(&first_err.unwrap_or(YtError::NoPlayableFormat)).to_owned())
}

fn pick_caption_track(tracks: &[CaptionTrack]) -> Option<&CaptionTrack> {
    let is_en = |t: &&CaptionTrack| {
        t.language_code
            .split(['-', '_'])
            .next()
            .is_some_and(|c| c.eq_ignore_ascii_case("en"))
    };
    tracks
        .iter()
        .find(|t| !t.auto && is_en(t))
        .or_else(|| tracks.iter().find(|t| !t.auto))
        .or_else(|| tracks.iter().find(|t| is_en(t)))
        .or_else(|| tracks.first())
}

fn map_chapters(watch: Option<&WatchPage>) -> Vec<MuxChapter> {
    watch
        .map(|w| {
            w.chapters
                .iter()
                .map(|c| MuxChapter {
                    start: c.start as f64,
                    title: c.title.clone(),
                })
                .collect()
        })
        .unwrap_or_default()
}

fn map_subtitles(cues: &[mica_yt::timedtext::Cue]) -> Vec<MuxCue> {
    cues.iter()
        .filter(|c| c.end_ms > c.start_ms && !c.text.trim().is_empty())
        .map(|c| MuxCue {
            start: f64::from(c.start_ms) / 1000.0,
            end: f64::from(c.end_ms) / 1000.0,
            text: c.text.clone(),
        })
        .collect()
}

async fn fetch_cover_jpeg(vid: &str, art_path: &Path) -> Option<PathBuf> {
    for name in ["hq720", "hqdefault", "mqdefault"] {
        let Some(url) = crate::images::thumb_url_named(vid, name) else {
            continue;
        };
        let Ok(bytes) = crate::data::image_bytes(&url).await else {
            continue;
        };
        if bytes.len() <= ARTWORK_MAX_BYTES && bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
            let p = art_path.to_path_buf();
            let wrote = tokio::task::spawn_blocking(move || fs::write(&p, &bytes))
                .await
                .ok()
                .and_then(Result::ok)
                .is_some();
            if wrote {
                return Some(art_path.to_path_buf());
            }
        }
    }
    None
}

#[allow(clippy::too_many_arguments)]
async fn build_mux_meta(
    vid: &str,
    dest: &Path,
    dl_id: &str,
    title: &str,
    details: Option<&VideoDetails>,
    captions: &[CaptionTrack],
    prefs: DownloadPrefs,
    audio_only: bool,
) -> (MuxMeta, PartCleanup) {
    let watch = if prefs.embed_metadata || prefs.embed_chapters {
        crate::data::watch(vid).await.ok()
    } else {
        None
    };

    let art_tmp = part_path_with_tag(dest, dl_id, "art.jpg");
    let artwork_jpeg = if prefs.embed_metadata {
        fetch_cover_jpeg(vid, &art_tmp).await
    } else {
        None
    };
    let art_guard = PartCleanup(artwork_jpeg.clone());

    let chapters = if prefs.embed_chapters {
        map_chapters(watch.as_ref())
    } else {
        Vec::new()
    };

    let (subtitles, subtitle_lang) = if prefs.embed_subtitles && !audio_only {
        if let Some(track) = pick_caption_track(captions) {
            let cues = crate::data::caption_cues(track).await.unwrap_or_default();
            let mapped = map_subtitles(&cues);
            let lang = iso639_2_lang(&track.language_code).to_owned();
            (mapped, lang)
        } else {
            (Vec::new(), "eng".to_owned())
        }
    } else {
        (Vec::new(), "eng".to_owned())
    };

    let meta = if prefs.embed_metadata {
        let artist = watch
            .as_ref()
            .map(|w| w.channel.trim())
            .filter(|s| !s.is_empty())
            .or_else(|| details.map(|d| d.author.trim()).filter(|s| !s.is_empty()))
            .unwrap_or_default()
            .to_owned();
        let description = watch
            .as_ref()
            .map(|w| w.description.clone())
            .unwrap_or_default();
        let created = watch
            .as_ref()
            .and_then(|w| w.date.as_deref())
            .and_then(iso8601_date);
        MuxMeta {
            output: dest.to_path_buf(),
            container: Container::Mp4,
            title: title.to_owned(),
            artist,
            description,
            created,
            url: Some(format!("https://www.youtube.com/watch?v={vid}")),
            artwork_jpeg,
            chapters,
            subtitles,
            subtitle_lang,
        }
    } else {
        MuxMeta {
            output: dest.to_path_buf(),
            container: Container::Mp4,
            title: String::new(),
            artist: String::new(),
            description: String::new(),
            created: None,
            url: None,
            artwork_jpeg: None,
            chapters,
            subtitles,
            subtitle_lang,
        }
    };

    (meta, art_guard)
}

fn report_progress(
    store: &mica_store::Store,
    dl_id: &str,
    vid: &str,
    agg_done: u64,
    display_total: i64,
) {
    update_reserved_done(dl_id, agg_done);
    let done_i64 = i64::try_from(agg_done).unwrap_or(display_total);
    let _ = store.update_download_progress(dl_id, done_i64, display_total);
    let vid_ui = vid.to_owned();
    let dl_ui = dl_id.to_owned();
    crate::on_main(move |d| {
        update_entry(
            &vid_ui,
            &dl_ui,
            DownloadState::Fetching,
            done_i64,
            display_total,
            None,
            true,
        );
        d.sync_download_pill(&vid_ui);
    });
}

/// Fetch one track into `part`. With a known length the part is continued from the bytes
/// it already holds (HTTP `Range`); without one it is streamed from the start.
#[allow(clippy::too_many_arguments)]
async fn download_track_to_part(
    store: &mica_store::Store,
    dl_id: &str,
    vid: &str,
    track: &StreamTrack,
    part: &Path,
    base_done: u64,
    combined_total: u64,
    effective_used: u64,
    limit: Option<u64>,
) -> Result<u64, String> {
    if let Some(total) = track.content_length.filter(|&n| n > 0) {
        let mut done = resume_len(part, total);
        let display_total =
            i64::try_from(combined_total.max(base_done + total)).unwrap_or(i64::MAX);
        if done > 0 {
            report_progress(
                store,
                dl_id,
                vid,
                base_done.saturating_add(done),
                display_total,
            );
        }
        while let Some((start, end)) = next_range(done, total) {
            let chunk =
                crate::data::fetch_range(&track.url, start, end, (CHUNK_BYTES as usize) + 1024)
                    .await
                    .map_err(|e| crate::data::err_kind(&e).to_owned())?;
            verify_part_size(chunk.len() as u64, end - start + 1).map_err(|e| e.to_string())?;
            let part_write = part.to_path_buf();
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
            report_progress(
                store,
                dl_id,
                vid,
                base_done.saturating_add(done),
                display_total,
            );
        }
        Ok(total)
    } else {
        let _ = fs::remove_file(part);
        let already_used = effective_used.saturating_add(base_done);
        let remaining_cap = limit
            .map_or(MAX_UNKNOWN_LENGTH_BYTES, |l| l.saturating_sub(already_used))
            .min(MAX_UNKNOWN_LENGTH_BYTES);
        if remaining_cap == 0 {
            return Err(STORAGE_LIMIT_ERR.to_owned());
        }
        let mut file = fs::File::create(part).map_err(|e| e.to_string())?;
        let mut sink = |b: &[u8]| file.write_all(b);
        let len = match crate::data::fetch_media_into(&track.url, remaining_cap, &mut sink).await {
            Ok(n) => n,
            Err(e) => {
                let _ = fs::remove_file(part);
                return Err(match e {
                    YtError::TooLarge
                        if limit.is_some() && remaining_cap < MAX_UNKNOWN_LENGTH_BYTES =>
                    {
                        STORAGE_LIMIT_ERR.to_owned()
                    }
                    e => crate::data::err_kind(&e).to_owned(),
                });
            }
        };
        let agg_done = base_done.saturating_add(len);
        reserve_quota(store, dl_id, agg_done, limit)?;
        let done_i64 = i64::try_from(agg_done).unwrap_or(i64::MAX);
        let total_i64 = i64::try_from(combined_total.max(agg_done)).unwrap_or(done_i64);
        let _ = store.update_download_progress(dl_id, done_i64, total_i64);
        update_reserved_done(dl_id, agg_done);
        Ok(len)
    }
}

async fn run_download(
    store: &mica_store::Store,
    dl_id: &str,
    vid: &str,
    title_fallback: &str,
    prefs: DownloadPrefs,
    dir: PathBuf,
    resume_dest: Option<PathBuf>,
) -> Result<(PathBuf, i64), String> {
    let _reserve_guard = ReserveGuard(dl_id.to_owned());
    let resolved = resolve_download(vid, prefs).await?;

    let effective_used = reserve_quota(store, dl_id, resolved.plan.known_bytes(), prefs.limit)?;

    let raw_title = resolved
        .details
        .as_ref()
        .map(|d| d.title.as_str())
        .filter(|t| !t.trim().is_empty())
        .unwrap_or(title_fallback);
    let title = if raw_title.trim().is_empty() {
        vid
    } else {
        raw_title
    };
    // A resumed download keeps its file name, so its parts are found again; parts under
    // another name or container are of no use.
    let dest = match resume_dest {
        Some(old)
            if old.parent() == Some(dir.as_path())
                && old.extension().and_then(|e| e.to_str()) == Some(resolved.plan.ext()) =>
        {
            old
        }
        old => {
            if let Some(old) = old {
                remove_files_for_row(&old, dl_id, false);
            }
            dir.join(saved_file_name(title, vid, resolved.plan.ext()))
        }
    };

    let dest_str = dest.to_string_lossy().into_owned();
    let _ = store.set_download_path(dl_id, resolved.plan.quality(), &dest_str);
    let _ = store.set_download_state(dl_id, DownloadState::Fetching.as_str(), None, None);
    let combined_total = resolved.plan.total_bytes().unwrap_or(0);
    {
        let vid_ui = vid.to_owned();
        let dl_ui = dl_id.to_owned();
        let dest_ui = dest.clone();
        let total_i64 = i64::try_from(combined_total).unwrap_or(0);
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

    match &resolved.plan {
        DownloadPlan::Dash { video, audio, .. } => {
            let v_part =
                part_path_with_tag(&dest, dl_id, &track_tag("v", video.content_length, "mp4"));
            let a_part =
                part_path_with_tag(&dest, dl_id, &track_tag("a", audio.content_length, "m4a"));

            let v_done = download_track_to_part(
                store,
                dl_id,
                vid,
                video,
                &v_part,
                0,
                combined_total,
                effective_used,
                prefs.limit,
            )
            .await?;
            let a_done = download_track_to_part(
                store,
                dl_id,
                vid,
                audio,
                &a_part,
                v_done,
                combined_total,
                effective_used,
                prefs.limit,
            )
            .await?;

            let (mux_meta, _art_cleanup) = build_mux_meta(
                vid,
                &dest,
                dl_id,
                title,
                resolved.details.as_ref(),
                &resolved.captions,
                prefs,
                false,
            )
            .await;

            set_joining_state(store, dl_id, vid, v_done.saturating_add(a_done));
            run_mux_join(Some(v_part), a_part, mux_meta).await?;
        }
        DownloadPlan::Single {
            track, audio_only, ..
        } => {
            let part = part_path(&dest, dl_id, track.content_length);
            let done = download_track_to_part(
                store,
                dl_id,
                vid,
                track,
                &part,
                0,
                combined_total,
                effective_used,
                prefs.limit,
            )
            .await?;

            let needs_mux = *audio_only
                || prefs.embed_metadata
                || prefs.embed_chapters
                || prefs.embed_subtitles;
            if needs_mux {
                let (mux_meta, _art_cleanup) = build_mux_meta(
                    vid,
                    &dest,
                    dl_id,
                    title,
                    resolved.details.as_ref(),
                    &resolved.captions,
                    prefs,
                    *audio_only,
                )
                .await;
                let video = (!*audio_only).then(|| part.clone());
                set_joining_state(store, dl_id, vid, done);
                run_mux_join(video, part, mux_meta).await?;
            } else {
                let (p2, d2) = (part.clone(), dest.clone());
                let (abort_guard, aborted) = AbortFlagGuard::new();
                let mut dest_cleanup = PartCleanup(Some(dest.clone()));
                tokio::task::spawn_blocking(move || {
                    if aborted.load(Ordering::Acquire) {
                        return Err("cancelled".to_owned());
                    }
                    fs::rename(&p2, &d2).map_err(|e| e.to_string())?;
                    if aborted.load(Ordering::Acquire) {
                        let _ = fs::remove_file(&d2);
                        return Err("cancelled".to_owned());
                    }
                    Ok(())
                })
                .await
                .map_err(|e| e.to_string())??;
                abort_guard.disarm();
                dest_cleanup.disarm();
            }
        }
    }
    remove_files_for_row(&dest, dl_id, false);

    let final_bytes = fs::metadata(&dest)
        .map(|m| i64::try_from(m.len()).unwrap_or(i64::MAX))
        .unwrap_or_else(|_| i64::try_from(combined_total).unwrap_or(0));
    let _ = store.update_download_progress(dl_id, final_bytes, final_bytes);
    Ok((dest, final_bytes))
}

fn set_joining_state(store: &mica_store::Store, dl_id: &str, vid: &str, done: u64) {
    let _ = store.set_download_state(dl_id, DownloadState::Joining.as_str(), None, None);
    let done_i64 = i64::try_from(done).unwrap_or(i64::MAX);
    let vid_ui = vid.to_owned();
    let dl_ui = dl_id.to_owned();
    crate::on_main(move |d| {
        update_entry(
            &vid_ui,
            &dl_ui,
            DownloadState::Joining,
            done_i64,
            done_i64,
            None,
            true,
        );
        d.sync_download_pill(&vid_ui);
    });
}

#[cfg(test)]
mod tests {
    /// Tests that reserve storage share one global ledger: one at a time.
    static QUOTA_TURN: std::sync::Mutex<()> = std::sync::Mutex::new(());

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

    fn fmt(
        mime: &str,
        height: Option<u32>,
        fps: Option<u32>,
        bitrate: u64,
        len: Option<u64>,
        url: &str,
    ) -> Format {
        Format {
            itag: 0,
            mime_type: mime.into(),
            bitrate,
            width: None,
            height,
            fps,
            url: Some(url.into()),
            signature_cipher: None,
            content_length: len,
            init_range: None,
            index_range: None,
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
            part_path(Path::new("/tmp/video.mp4"), "dl-1", None),
            PathBuf::from("/tmp/video.mp4.dl-1.part.mp4")
        );
        assert_eq!(
            part_path(Path::new("/tmp/audio.m4a"), "dl-1", None),
            PathBuf::from("/tmp/audio.m4a.dl-1.part.m4a")
        );
        assert_eq!(
            part_path_with_tag(Path::new("/tmp/video.mp4"), "dl-1", "v.part.mp4"),
            PathBuf::from("/tmp/video.mp4.dl-1.v.part.mp4")
        );
    }

    #[test]
    fn select_from_streaming_picks_adaptive_quality_and_falls_back_to_muxed() {
        let sd = StreamingData {
            formats: vec![fmt(
                "video/mp4; codecs=\"avc1.42001E, mp4a.40.2\"",
                Some(360),
                Some(30),
                500_000,
                Some(5_000),
                "https://r1.googlevideo.com/muxed360",
            )],
            adaptive_formats: vec![
                fmt(
                    "video/mp4; codecs=\"avc1.640028\"",
                    Some(1080),
                    Some(60),
                    4_000_000,
                    Some(40_000),
                    "https://r1.googlevideo.com/v1080",
                ),
                fmt(
                    "video/mp4; codecs=\"avc1.4d401f\"",
                    Some(720),
                    Some(30),
                    2_000_000,
                    Some(20_000),
                    "https://r1.googlevideo.com/v720",
                ),
                fmt(
                    "video/mp4; codecs=\"avc1.4d401e\"",
                    Some(480),
                    Some(30),
                    1_000_000,
                    Some(10_000),
                    "https://r1.googlevideo.com/v480",
                ),
                fmt(
                    "video/webm; codecs=\"vp9\"",
                    Some(2160),
                    Some(60),
                    8_000_000,
                    Some(80_000),
                    "https://r1.googlevideo.com/vp9",
                ),
                fmt(
                    "audio/mp4; codecs=\"mp4a.40.2\"",
                    None,
                    None,
                    128_000,
                    Some(2_000),
                    "https://r1.googlevideo.com/a128",
                ),
            ],
            ..Default::default()
        };

        assert_eq!(
            select_from_streaming(&sd, 1080, false),
            Some(DownloadPlan::Dash {
                video: StreamTrack {
                    url: "https://r1.googlevideo.com/v1080".into(),
                    content_length: Some(40_000),
                },
                audio: StreamTrack {
                    url: "https://r1.googlevideo.com/a128".into(),
                    content_length: Some(2_000),
                },
                quality: "1080p".into(),
            })
        );
        assert_eq!(
            select_from_streaming(&sd, 720, false),
            Some(DownloadPlan::Dash {
                video: StreamTrack {
                    url: "https://r1.googlevideo.com/v720".into(),
                    content_length: Some(20_000),
                },
                audio: StreamTrack {
                    url: "https://r1.googlevideo.com/a128".into(),
                    content_length: Some(2_000),
                },
                quality: "720p".into(),
            })
        );
        assert_eq!(
            select_from_streaming(&sd, 480, false),
            Some(DownloadPlan::Dash {
                video: StreamTrack {
                    url: "https://r1.googlevideo.com/v480".into(),
                    content_length: Some(10_000),
                },
                audio: StreamTrack {
                    url: "https://r1.googlevideo.com/a128".into(),
                    content_length: Some(2_000),
                },
                quality: "480p".into(),
            })
        );
        assert_eq!(
            select_from_streaming(&sd, 1080, true),
            Some(DownloadPlan::Single {
                track: StreamTrack {
                    url: "https://r1.googlevideo.com/a128".into(),
                    content_length: Some(2_000),
                },
                ext: "m4a",
                quality: "audio".into(),
                audio_only: true,
            })
        );

        let muxed_only = StreamingData {
            formats: sd.formats.clone(),
            adaptive_formats: vec![],
            ..Default::default()
        };
        assert_eq!(
            select_from_streaming(&muxed_only, 1080, false),
            Some(DownloadPlan::Single {
                track: StreamTrack {
                    url: "https://r1.googlevideo.com/muxed360".into(),
                    content_length: Some(5_000),
                },
                ext: "mp4",
                quality: "360p".into(),
                audio_only: false,
            })
        );
    }

    #[test]
    fn caption_selection_and_chapter_subtitle_mapping() {
        let tracks = vec![
            CaptionTrack {
                base_url: "https://www.youtube.com/api/timedtext?1".into(),
                language_code: "en".into(),
                name: "English (auto)".into(),
                auto: true,
            },
            CaptionTrack {
                base_url: "https://www.youtube.com/api/timedtext?2".into(),
                language_code: "fr".into(),
                name: "French".into(),
                auto: false,
            },
            CaptionTrack {
                base_url: "https://www.youtube.com/api/timedtext?3".into(),
                language_code: "en-US".into(),
                name: "English".into(),
                auto: false,
            },
        ];
        assert_eq!(
            pick_caption_track(&tracks).map(|t| t.name.as_str()),
            Some("English")
        );
        assert_eq!(
            pick_caption_track(&tracks[..2]).map(|t| t.name.as_str()),
            Some("French")
        );

        let page = WatchPage {
            chapters: vec![mica_yt::feed::Chapter {
                start: 15,
                title: "Main topic".into(),
            }],
            ..Default::default()
        };
        let chaps = map_chapters(Some(&page));
        assert_eq!(chaps.len(), 1);
        assert!((chaps[0].start - 15.0).abs() < 1e-9);
        assert_eq!(chaps[0].title, "Main topic");

        let cues = vec![
            mica_yt::timedtext::Cue {
                start_ms: 1500,
                end_ms: 3250,
                text: "Hello".into(),
            },
            mica_yt::timedtext::Cue {
                start_ms: 4000,
                end_ms: 4000,
                text: "Zero len".into(),
            },
            mica_yt::timedtext::Cue {
                start_ms: 5000,
                end_ms: 6000,
                text: "   ".into(),
            },
        ];
        let mapped = map_subtitles(&cues);
        assert_eq!(mapped.len(), 1);
        assert!((mapped[0].start - 1.5).abs() < 1e-9);
        assert!((mapped[0].end - 3.25).abs() < 1e-9);
        assert_eq!(mapped[0].text, "Hello");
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
        let _turn = QUOTA_TURN
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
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
    fn cancel_by_id_keeps_newer_row_and_launch_keeps_parts_of_interrupted_row() {
        let tmp = TempDir::new("cleanup");
        let store = mica_store::Store::open(&tmp.0.join("mica.db")).unwrap();

        let video = VideoRow {
            id: "vid12345678".into(),
            title: "Test video".into(),
            ..Default::default()
        };
        let saved = tmp.0.join("Test video [vid12345678].mp4");
        let part_old = part_path(&saved, "dl-old", None);
        let part_new = part_path(&saved, "dl-new", None);
        let part_new_v = part_path_with_tag(&saved, "dl-new", "v.part.mp4");
        let part_new_a = part_path_with_tag(&saved, "dl-new", "a.part.m4a");
        let part_new_art = part_path_with_tag(&saved, "dl-new", "art.jpg");
        fs::write(&part_old, b"old").unwrap();
        for p in [&part_new, &part_new_v, &part_new_a, &part_new_art] {
            fs::write(p, b"new").unwrap();
        }
        let hidden_join = tmp.0.join(".Test video [vid12345678].mp4.abcd.mica-part");
        fs::write(&hidden_join, b"half a join").unwrap();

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

        // Startup keeps the parts of an interrupted row and marks it paused with the bytes held.
        let cleaned = recover_rows_on_launch(&store, Some(&tmp.0)).unwrap();
        assert_eq!(cleaned.len(), 1);
        assert_eq!(cleaned[0].0.state, "paused");
        assert_eq!(cleaned[0].0.bytes_done, 3 * 3);
        for p in [&part_new, &part_new_v, &part_new_a] {
            assert!(p.exists(), "{} should be kept", p.display());
        }
        assert_eq!(store.total_download_bytes().unwrap(), 9);
        assert!(!hidden_join.exists(), "a join file of no row is swept");
        assert!(part_new_art.exists(), "the row's own temp files stay");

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

    #[test]
    fn part_path_is_mux_joinable_and_abort_removes_orphaned_output() {
        let tmp = TempDir::new("part-mux");
        let dest = tmp.0.join("Sample [vid12345678].m4a");
        let part = part_path(&dest, "dl-mux", None);
        let ok = std::process::Command::new("say")
            .args(["-o", part.to_str().unwrap(), "--data-format=aac", "hello"])
            .status()
            .unwrap()
            .success();
        assert!(ok, "say should produce AAC .part.m4a input");

        let meta = MuxMeta {
            output: dest.clone(),
            container: Container::Mp4,
            title: "Sample".into(),
            artist: "Channel".into(),
            description: String::new(),
            created: Some("2020-01-01".into()),
            url: None,
            artwork_jpeg: None,
            chapters: Vec::new(),
            subtitles: Vec::new(),
            subtitle_lang: "eng".into(),
        };
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(run_mux_join(None, part.clone(), meta.clone()))
            .expect("Mux::join must accept part_path ending in .part.m4a");
        assert!(fs::metadata(&dest).unwrap().len() > 1000);
        fs::remove_file(&dest).unwrap();

        // Aborting run_mux_join mid-flight removes any output written by Mux::join.
        let handle = rt.spawn(run_mux_join(None, part.clone(), meta));
        let finished_first = rt.block_on(async {
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            handle.abort();
            handle.await.is_ok()
        });
        drop(rt);
        // On a busy machine the join can finish before the abort lands; then the file is real.
        if !finished_first {
            assert!(!dest.exists(), "aborted Mux::join must not leave output");
        }
    }

    #[test]
    fn quota_no_content_length_does_not_double_count_base_done() {
        let _turn = QUOTA_TURN
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let tmp = TempDir::new("quota-nocl");
        let store = mica_store::Store::open(&tmp.0.join("mica.db")).unwrap();
        let video = VideoRow {
            id: "vidnocl0001".into(),
            title: "No CL".into(),
            ..Default::default()
        };
        let dl_row = DownloadRow {
            id: "dl-nocl".into(),
            video_id: video.id.clone(),
            playlist_id: None,
            state: DownloadState::Fetching.as_str().into(),
            quality: "1080p".into(),
            audio_only: false,
            bytes_total: 60,
            bytes_done: 0,
            part_paths: None,
            file_bookmark: None,
            error: None,
            created_at: 1000,
            finished_at: None,
        };
        store.enqueue_video_download(&video, &dl_row).unwrap();
        let _guard = ReserveGuard("dl-nocl".into());
        assert!(reserve_quota(&store, "dl-nocl", 60, Some(100)).is_ok());
        store.update_download_progress("dl-nocl", 60, 60).unwrap();
        update_reserved_done("dl-nocl", 60);

        // The whole download is `needed`: 60 on disk (counted once) plus 40 more fits in 100.
        assert!(reserve_quota(&store, "dl-nocl", 100, Some(100)).is_ok());
        assert_eq!(
            reserve_quota(&store, "dl-nocl", 101, Some(100)),
            Err(STORAGE_LIMIT_ERR.to_owned())
        );
    }

    #[test]
    fn resumed_download_does_not_count_its_own_bytes_twice() {
        let _turn = QUOTA_TURN
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let tmp = TempDir::new("quota-resume");
        let store = mica_store::Store::open(&tmp.0.join("mica.db")).unwrap();
        let video = VideoRow {
            id: "vidresume01".into(),
            ..Default::default()
        };
        let mut row = take_row("dl-resume", &video.id, DownloadState::Paused);
        row.bytes_done = 600;
        row.bytes_total = 1000;
        store.enqueue_video_download(&video, &row).unwrap();
        let _guard = ReserveGuard("dl-resume".into());
        // 600 of 1000 are on disk and in the database; the whole 1000 fits in a limit of 1000.
        assert_eq!(reserve_quota(&store, "dl-resume", 1000, Some(1000)), Ok(0));
    }

    fn take_row(id: &str, video_id: &str, state: DownloadState) -> DownloadRow {
        DownloadRow {
            id: id.into(),
            video_id: video_id.into(),
            playlist_id: None,
            state: state.as_str().into(),
            quality: "1080p".into(),
            audio_only: false,
            bytes_total: 0,
            bytes_done: 0,
            part_paths: None,
            file_bookmark: None,
            error: None,
            created_at: 1,
            finished_at: None,
        }
    }

    #[test]
    fn a_new_download_reuses_the_unfinished_row_and_drops_duplicates() {
        let tmp = TempDir::new("reuse");
        let store = mica_store::Store::open(&tmp.0.join("mica.db")).unwrap();
        let video = VideoRow {
            id: "vidreuse001".into(),
            ..Default::default()
        };
        let dest = tmp.0.join("A [vidreuse001].mp4");
        let mut rows = Vec::new();
        for (i, st) in [
            DownloadState::Failed,
            DownloadState::Failed,
            DownloadState::Done,
        ]
        .into_iter()
        .enumerate()
        {
            let mut r = take_row(&format!("dl-{i}"), &video.id, st);
            r.created_at = i as i64 + 1;
            r.part_paths = Some(dest.to_string_lossy().into_owned());
            store.enqueue_video_download(&video, &r).unwrap();
            rows.push(r);
        }
        let other = take_row("dl-other", "vidother001", DownloadState::Failed);
        store.enqueue_download(&other).unwrap();
        let old_part = part_path(&dest, "dl-0", Some(10));
        let kept_part = part_path(&dest, "dl-1", Some(10));
        fs::write(&old_part, b"x").unwrap();
        fs::write(&kept_part, b"yy").unwrap();

        // The file of the Done row is missing, so that row is stale too.
        let kept = take_resumable(&store, &video.id).unwrap();
        assert_eq!(kept.id, "dl-1", "the newest unfinished row is continued");
        assert!(kept_part.exists());
        assert!(!old_part.exists());
        let ids: Vec<String> = store
            .list_downloads()
            .unwrap()
            .into_iter()
            .map(|r| r.id)
            .collect();
        assert_eq!(ids, vec!["dl-1", "dl-other"]);

        // A finished download with its file on disk is left alone and nothing is resumable.
        store.remove_download("dl-1").unwrap();
        fs::write(&dest, b"video").unwrap();
        let mut done = take_row("dl-done", &video.id, DownloadState::Done);
        done.part_paths = Some(dest.to_string_lossy().into_owned());
        store.enqueue_download(&done).unwrap();
        assert!(take_resumable(&store, &video.id).is_none());
        assert!(dest.exists());
    }

    #[test]
    fn resume_len_keeps_a_shorter_part_and_drops_a_longer_one() {
        let tmp = TempDir::new("resume-len");
        let part = tmp.0.join("p.part");
        assert_eq!(resume_len(&part, 10), 0);
        fs::write(&part, b"abcd").unwrap();
        assert_eq!(resume_len(&part, 10), 4);
        assert_eq!(resume_len(&part, 4), 4);
        assert_eq!(resume_len(&part, 3), 0);
        assert!(!part.exists());
    }

    #[test]
    fn part_names_carry_the_track_length() {
        assert_eq!(track_tag("v", Some(42), "mp4"), "v.42.part.mp4");
        assert_eq!(track_tag("", Some(42), "m4a"), "42.part.m4a");
        assert_eq!(track_tag("a", None, "m4a"), "a.part.m4a");
        assert_eq!(track_tag("", Some(0), "mp4"), "part.mp4");
    }

    #[test]
    fn sweep_keeps_finished_files_and_resumable_parts_only() {
        let tmp = TempDir::new("sweep");
        let done = tmp.0.join("Done [vidsweep001].mp4");
        let failed_dest = tmp.0.join("Fail [vidsweep002].mp4");
        let mut r1 = take_row("dl-a", "vidsweep001", DownloadState::Done);
        r1.part_paths = Some(done.to_string_lossy().into_owned());
        let mut r2 = take_row("dl-b", "vidsweep002", DownloadState::Failed);
        r2.part_paths = Some(failed_dest.to_string_lossy().into_owned());
        let resumable = part_path(&failed_dest, "dl-b", Some(9));
        let old_attempt = part_path(&failed_dest, "dl-gone", Some(9));
        let join_temp = tmp.0.join(".Done [vidsweep001].mp4.0123abcd.mica-part");
        let partial_out = failed_dest.clone();
        for f in [&done, &resumable, &old_attempt, &join_temp, &partial_out] {
            fs::write(f, b"x").unwrap();
        }
        sweep_orphans(&tmp.0, &[r1, r2]);
        assert!(done.exists());
        assert!(resumable.exists());
        assert!(!old_attempt.exists());
        assert!(!join_temp.exists());
        assert!(
            !partial_out.exists(),
            "half-written output of an unfinished row"
        );
    }
}
