//! Background chunked video/audio downloads saved into the active profile's folder.

use std::cell::RefCell;
use std::collections::HashMap;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use mica_core::downloads::{
    CHUNK_BYTES, DownloadState, next_range, safe_file_name, verify_part_size,
};
use mica_core::settings::DownloadAudioOnly;
use mica_store::{DownloadRow, VideoRow};
use objc2::DefinedClass;

use crate::ui::Delegate;

#[derive(Clone)]
struct Entry {
    state: DownloadState,
    bytes_done: i64,
    bytes_total: i64,
    path: Option<PathBuf>,
    active: bool,
}

thread_local! {
    static STATUS: RefCell<HashMap<String, Entry>> = RefCell::new(HashMap::new());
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

/// Populate the in-memory download status cache from the store at launch.
pub(crate) fn load_cache() {
    crate::state::with_store(
        |s| s.list_downloads(),
        |d, rows| {
            let Some(rows) = rows else { return };
            STATUS.with_borrow_mut(|map| {
                for r in rows {
                    map.entry(r.video_id).or_insert_with(|| Entry {
                        state: DownloadState::parse(&r.state).unwrap_or(DownloadState::Failed),
                        bytes_done: r.bytes_done,
                        bytes_total: r.bytes_total,
                        path: r.part_paths.map(PathBuf::from),
                        active: false,
                    });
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

fn set_entry(video_id: &str, entry: Entry) {
    STATUS.with_borrow_mut(|map| {
        map.insert(video_id.to_owned(), entry);
    });
}

fn update_entry(
    video_id: &str,
    state: DownloadState,
    done: i64,
    total: i64,
    path: Option<PathBuf>,
    active: bool,
) {
    STATUS.with_borrow_mut(|map| {
        if let Some(e) = map.get_mut(video_id) {
            e.state = state;
            e.bytes_done = done;
            e.bytes_total = total;
            if path.is_some() {
                e.path = path;
            }
            e.active = active;
        } else {
            map.insert(
                video_id.to_owned(),
                Entry {
                    state,
                    bytes_done: done,
                    bytes_total: total,
                    path,
                    active,
                },
            );
        }
    });
}

/// Start downloading `row` (or reveal the finished file in Finder if already downloaded).
pub(crate) fn start(d: &Delegate, row: &VideoRow) {
    let existing = STATUS.with_borrow(|map| map.get(&row.id).cloned());
    if let Some(e) = existing {
        if e.active {
            d.toast("Already downloading.");
            return;
        }
        if e.state == DownloadState::Done
            && let Some(p) = &e.path
            && p.exists()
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
            state: DownloadState::Queued,
            bytes_done: 0,
            bytes_total: 0,
            path: None,
            active: true,
        },
    );
    d.sync_download_pill(&vid);
    d.toast("Downloading…");

    crate::runtime().spawn(async move {
        let outcome = run_download(&store, &dl_id, &vid, &title_fallback, audio_only, dir).await;
        match outcome {
            Ok((dest, total)) => {
                let _ = store.set_download_state(
                    &dl_id,
                    DownloadState::Done.as_str(),
                    None,
                    Some(now_ms()),
                );
                let vid_ui = vid.clone();
                crate::on_main(move |d| {
                    update_entry(
                        &vid_ui,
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
            Err(err) => {
                let _ = store.set_download_state(
                    &dl_id,
                    DownloadState::Failed.as_str(),
                    Some(&err),
                    None,
                );
                let vid_ui = vid.clone();
                crate::on_main(move |d| {
                    update_entry(&vid_ui, DownloadState::Failed, 0, 0, None, false);
                    d.sync_download_pill(&vid_ui);
                    d.toast("Download failed.");
                    d.refresh_if_downloads();
                });
            }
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
) -> Result<(PathBuf, i64), String> {
    let src = crate::data::download_source(vid, audio_only)
        .await
        .map_err(|e| crate::data::err_kind(&e).to_owned())?;
    let title = if src.title.trim().is_empty() {
        title_fallback
    } else {
        src.title.as_str()
    };
    let name = safe_file_name(title, src.ext);
    let dest = dir.join(name);
    let mut part_os = dest.as_os_str().to_os_string();
    part_os.push(".part");
    let part = PathBuf::from(part_os);
    let _ = fs::remove_file(&part);

    let dest_str = dest.to_string_lossy().into_owned();
    let _ = store.set_download_path(dl_id, &src.quality, &dest_str);
    let _ = store.set_download_state(dl_id, DownloadState::Fetching.as_str(), None, None);

    let res: Result<i64, String> = async {
        if let Some(total) = src.content_length.filter(|&n| n > 0) {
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
                crate::on_main(move |d| {
                    update_entry(
                        &vid_ui,
                        DownloadState::Fetching,
                        done_i64,
                        total_i64,
                        None,
                        true,
                    );
                    d.sync_download_pill(&vid_ui);
                });
            }
            Ok(total_i64)
        } else {
            const MAX_DIRECT_BYTES: usize = 250 * 1024 * 1024;
            let bytes = crate::data::fetch_media(&src.url, MAX_DIRECT_BYTES)
                .await
                .map_err(|e| crate::data::err_kind(&e).to_owned())?;
            let total = i64::try_from(bytes.len()).unwrap_or(i64::MAX);
            let part_write = part.clone();
            tokio::task::spawn_blocking(move || {
                fs::write(&part_write, &bytes).map_err(|e| e.to_string())
            })
            .await
            .map_err(|e| e.to_string())??;
            let _ = store.update_download_progress(dl_id, total, total);
            Ok(total)
        }
    }
    .await;

    let total = match res {
        Ok(n) => n,
        Err(e) => {
            let _ = fs::remove_file(&part);
            return Err(e);
        }
    };

    let (p2, d2) = (part.clone(), dest.clone());
    tokio::task::spawn_blocking(move || fs::rename(&p2, &d2).map_err(|e| e.to_string()))
        .await
        .map_err(|e| e.to_string())??;
    Ok((dest, total))
}
