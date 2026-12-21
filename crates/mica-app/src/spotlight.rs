//! Spotlight: the videos of the active profile (last 500 watched, Watch later, downloads)
//! in macOS's search index, when the person turned "Show my Mica history in Spotlight" on.
//!
//! One item per video, id = the video id. Only the active profile is ever indexed: a
//! switch, a launch and the setting itself call [`replace`], which empties the index and
//! fills it again. Everything else is incremental: [`changed`] (any store write, a
//! download change, Incognito) schedules a re-read five seconds later and only the
//! difference reaches Spotlight. Incognito and the setting off delete at once.
//!
//! CoreSpotlight is loaded the first time it is needed, so it costs nothing while the
//! setting is off. Test copies (`test-hooks`) log what they would index instead.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use mica_core::settings::{PrivateSession, SpotlightHistory};
use mica_store::{HistoryRow, Store, StoreError, VideoRow};
use objc2_foundation::NSUserActivity;

/// Videos taken from History.
const HISTORY_VIDEOS: usize = 500;
/// More rows than videos: a video watched twice is two rows.
const HISTORY_ROWS: i64 = 1500;
const DEBOUNCE: Duration = Duration::from_secs(5);
/// The activity type of a Spotlight result opened in an app.
const ACTION_TYPE: &str = "com.apple.corespotlightitem";
const ID_KEY: &str = "kCSSearchableItemActivityIdentifier";

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Kind {
    Watched,
    WatchLater,
    Downloaded,
}

#[derive(Clone, PartialEq, Eq, Debug)]
struct Entry {
    id: String,
    title: String,
    channel: String,
    kinds: Vec<Kind>,
}

impl Entry {
    /// "Channel · Watch later · Downloaded".
    fn description(&self) -> String {
        let mut parts = Vec::new();
        if !self.channel.is_empty() {
            parts.push(self.channel.as_str());
        }
        for k in &self.kinds {
            parts.push(match k {
                Kind::Watched => "Watched in Mica",
                Kind::WatchLater => "Watch later",
                Kind::Downloaded => "Downloaded",
            });
        }
        parts.join(" · ")
    }
}

/// What should be in the index: history (newest first, one entry per video, at most 500),
/// then Watch later, then downloads, merged by video id.
fn merge(history: &[HistoryRow], later: &[VideoRow], downloads: &[VideoRow]) -> Vec<Entry> {
    let mut out: Vec<Entry> = Vec::new();
    let mut at: HashMap<String, usize> = HashMap::new();
    let mut add = |id: &str, title: &str, channel: &str, kind: Kind| {
        if !crate::links::valid_id(id) || title.trim().is_empty() {
            return;
        }
        if let Some(&i) = at.get(id) {
            if !out[i].kinds.contains(&kind) {
                out[i].kinds.push(kind);
            }
            if out[i].channel.is_empty() {
                out[i].channel = channel.to_owned();
            }
            return;
        }
        at.insert(id.to_owned(), out.len());
        out.push(Entry {
            id: id.to_owned(),
            title: title.to_owned(),
            channel: channel.to_owned(),
            kinds: vec![kind],
        });
    };
    let mut seen = HashSet::new();
    for h in history {
        if seen.len() == HISTORY_VIDEOS {
            break;
        }
        if seen.insert(h.video_id.as_str()) {
            add(&h.video_id, &h.title, &h.channel, Kind::Watched);
        }
    }
    for (rows, kind) in [(later, Kind::WatchLater), (downloads, Kind::Downloaded)] {
        for v in rows {
            add(
                &v.id,
                &v.title,
                v.channel_title.as_deref().unwrap_or(""),
                kind,
            );
        }
    }
    out
}

/// What to index and what to delete to turn `have` into `want`.
fn diff(want: &[Entry], have: &HashMap<String, Entry>) -> (Vec<Entry>, Vec<String>) {
    let add = want
        .iter()
        .filter(|e| have.get(&e.id) != Some(e))
        .cloned()
        .collect();
    let keep: HashSet<&str> = want.iter().map(|e| e.id.as_str()).collect();
    let mut remove: Vec<String> = have
        .keys()
        .filter(|id| !keep.contains(id.as_str()))
        .cloned()
        .collect();
    remove.sort();
    (add, remove)
}

fn read(store: &Store) -> Result<Vec<Entry>, StoreError> {
    let history = store.history(HISTORY_ROWS)?;
    let later: Vec<VideoRow> = store
        .playlist_items(mica_store::WATCH_LATER)?
        .into_iter()
        .map(|(v, _)| v)
        .collect();
    let done = mica_core::downloads::DownloadState::Done.as_str();
    let downloads: Vec<VideoRow> = store
        .list_downloads_with_videos()?
        .into_iter()
        .filter(|(d, _)| d.state == done)
        .filter_map(|(_, v)| v)
        .collect();
    Ok(merge(&history, &later, &downloads))
}

/// What Spotlight holds now, as this run put it there.
static HAVE: Mutex<Option<HashMap<String, Entry>>> = Mutex::new(None);
static SCHEDULED: AtomicBool = AtomicBool::new(false);

fn have() -> MutexGuard<'static, Option<HashMap<String, Entry>>> {
    HAVE.lock().unwrap_or_else(PoisonError::into_inner)
}

fn enabled() -> bool {
    crate::state::get::<SpotlightHistory>() && !crate::state::get::<PrivateSession>()
}

/// A file in the top data folder while the index may hold items, so a later run (another
/// profile, the setting off) knows to empty it.
fn marker() -> Option<PathBuf> {
    crate::startup::top_folder().map(|d| d.join("spotlight-index"))
}

fn mark(on: bool) {
    let Some(m) = marker() else { return };
    let r = if on {
        std::fs::write(&m, b"")
    } else {
        std::fs::remove_file(&m).or_else(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                Ok(())
            } else {
                Err(e)
            }
        })
    };
    if let Err(e) = r {
        eprintln!("mica: spotlight marker: {e}");
    }
}

fn domain() -> String {
    format!("mica.{}", crate::profiles::active_id())
}

/// Empty the index (setting off, Incognito, switch). The marker stays only while items may exist.
fn empty(have: &mut Option<HashMap<String, Entry>>) {
    if have.is_some() || marker().is_some_and(|m| m.exists()) {
        backend::delete_everything();
        mark(false);
    }
    *have = None;
}

fn sync() {
    let mut guard = have();
    if !enabled() {
        empty(&mut guard);
        return;
    }
    let Some(store) = crate::startup::store() else {
        return;
    };
    let want = match read(&store) {
        Ok(w) => w,
        Err(e) => {
            eprintln!("mica: spotlight: could not read the store: {e}");
            return;
        }
    };
    let held = guard.get_or_insert_with(|| {
        mark(true);
        HashMap::new()
    });
    let (add, remove) = diff(&want, held);
    if !remove.is_empty() {
        backend::delete_ids(&remove);
    }
    if !add.is_empty() {
        backend::index_items(&add, &domain());
    }
    for id in &remove {
        held.remove(id);
    }
    for e in add {
        held.insert(e.id.clone(), e);
    }
}

fn run_soon(delay: Duration) {
    if SCHEDULED.swap(true, Ordering::AcqRel) {
        return;
    }
    crate::runtime().spawn(async move {
        tokio::time::sleep(delay).await;
        SCHEDULED.store(false, Ordering::Release);
        let _ = tokio::task::spawn_blocking(sync).await;
    });
}

/// Something that may be in the index changed (history, a list, a download, Incognito).
/// Any thread. Turning the index off is immediate; filling it follows in five seconds.
pub(crate) fn changed() {
    if enabled() {
        run_soon(DEBOUNCE);
    } else if have().is_some() {
        crate::runtime().spawn_blocking(|| empty(&mut have()));
    }
}

/// The profile, the launch or the setting changed: empty the index and fill it from the
/// active profile (or leave it empty when it is off).
pub(crate) fn replace() {
    crate::runtime().spawn_blocking(|| {
        {
            let mut g = have();
            empty(&mut g);
        }
        sync();
    });
}

/// History was cleared: what it put in the index goes now; Watch later and downloads come
/// back with the next sync.
pub(crate) fn forget() {
    crate::runtime().spawn_blocking(|| {
        {
            let mut g = have();
            if g.is_some() {
                backend::delete_everything();
                *g = Some(HashMap::new());
            }
        }
        changed();
    });
}

/// A profile was removed (it is never the active one, so nothing of it should be indexed;
/// this makes sure).
pub(crate) fn profile_removed(id: &str) {
    if marker().is_some_and(|m| m.exists()) {
        backend::delete_in_domain(&format!("mica.{id}"));
    }
}

/// The `mica://` link for a Spotlight result opened in Mica.
pub(crate) fn opened_link(a: &NSUserActivity) -> Option<String> {
    use objc2_foundation::NSString;
    if a.activityType().to_string() != ACTION_TYPE {
        return None;
    }
    let info = a.userInfo()?;
    let key = NSString::from_str(ID_KEY);
    let id = info.objectForKey(&key)?.downcast::<NSString>().ok()?;
    let id = id.to_string();
    crate::links::valid_id(&id).then(|| format!("mica://watch?v={id}"))
}

#[cfg(not(feature = "test-hooks"))]
mod backend {
    use super::Entry;
    use block2::RcBlock;
    use objc2::msg_send;
    use objc2::rc::{Allocated, Retained};
    use objc2::runtime::{AnyClass, AnyObject};
    use objc2_foundation::{NSArray, NSBundle, NSDate, NSError, NSString, NSURL, ns_string};
    use std::sync::OnceLock;

    /// A year; Spotlight's own default is 30 days. Items come back at every launch.
    const KEEP_SECS: f64 = 365.0 * 86_400.0;

    fn loaded() -> bool {
        static LOADED: OnceLock<bool> = OnceLock::new();
        *LOADED.get_or_init(|| {
            NSBundle::bundleWithPath(ns_string!(
                "/System/Library/Frameworks/CoreSpotlight.framework"
            ))
            // SAFETY: loads a system framework; nothing runs from it until we message its classes.
            .is_some_and(|b| unsafe { b.load() })
        })
    }

    #[cfg(test)]
    pub(super) fn loaded_for_test() -> bool {
        loaded()
            && AnyClass::get(c"CSSearchableIndex").is_some()
            && AnyClass::get(c"CSSearchableItem").is_some()
            && AnyClass::get(c"CSSearchableItemAttributeSet").is_some()
    }

    fn index() -> Option<Retained<AnyObject>> {
        if !loaded() {
            eprintln!("mica: spotlight: CoreSpotlight did not load");
            return None;
        }
        let cls = AnyClass::get(c"CSSearchableIndex")?;
        // SAFETY: class method with no arguments.
        unsafe { msg_send![cls, defaultSearchableIndex] }
    }

    fn done() -> RcBlock<dyn Fn(*mut NSError)> {
        RcBlock::new(|e: *mut NSError| {
            // SAFETY: null, or an error valid for this call.
            if let Some(e) = unsafe { e.as_ref() } {
                eprintln!("mica: spotlight: {}", e.localizedDescription());
            }
        })
    }

    fn strings(v: &[String]) -> Retained<NSArray<NSString>> {
        let v: Vec<Retained<NSString>> = v.iter().map(|s| NSString::from_str(s)).collect();
        NSArray::from_retained_slice(&v)
    }

    fn item(e: &Entry, domain: &str) -> Option<Retained<AnyObject>> {
        let set_cls = AnyClass::get(c"CSSearchableItemAttributeSet")?;
        let item_cls = AnyClass::get(c"CSSearchableItem")?;
        let thumb = NSURL::URLWithString(&NSString::from_str(&format!(
            "https://i.ytimg.com/vi/{}/mqdefault.jpg",
            e.id
        )));
        let describe = NSString::from_str(&e.description());
        // SAFETY: documented CoreSpotlight initialisers and setters with the argument types
        // they declare (NSString, NSURL, NSArray<NSString>, NSDate).
        unsafe {
            let set: Allocated<AnyObject> = msg_send![set_cls, alloc];
            let set: Retained<AnyObject> =
                msg_send![set, initWithItemContentType: ns_string!("public.movie")];
            let _: () = msg_send![&set, setTitle: &*NSString::from_str(&e.title)];
            let _: () = msg_send![&set, setContentDescription: &*describe];
            let _: () = msg_send![&set, setThumbnailURL: thumb.as_deref()];
            if !e.channel.is_empty() {
                let _: () =
                    msg_send![&set, setAuthorNames: &*strings(std::slice::from_ref(&e.channel))];
            }
            let item: Allocated<AnyObject> = msg_send![item_cls, alloc];
            let item: Retained<AnyObject> = msg_send![
                item,
                initWithUniqueIdentifier: &*NSString::from_str(&e.id),
                domainIdentifier: &*NSString::from_str(domain),
                attributeSet: &*set
            ];
            let _: () = msg_send![
                &item,
                setExpirationDate: &*NSDate::dateWithTimeIntervalSinceNow(KEEP_SECS)
            ];
            Some(item)
        }
    }

    pub(super) fn index_items(entries: &[Entry], domain: &str) {
        let Some(idx) = index() else { return };
        for chunk in entries.chunks(100) {
            let items: Vec<Retained<AnyObject>> =
                chunk.iter().filter_map(|e| item(e, domain)).collect();
            let arr: Retained<NSArray<AnyObject>> = NSArray::from_retained_slice(&items);
            let cb = done();
            // SAFETY: `arr` holds CSSearchableItem objects; the block takes an NSError.
            unsafe {
                let _: () = msg_send![&idx, indexSearchableItems: &*arr, completionHandler: &*cb];
            }
        }
    }

    pub(super) fn delete_ids(ids: &[String]) {
        let Some(idx) = index() else { return };
        for chunk in ids.chunks(500) {
            let cb = done();
            // SAFETY: an NSArray of NSString and a block taking an NSError.
            unsafe {
                let _: () = msg_send![
                    &idx,
                    deleteSearchableItemsWithIdentifiers: &*strings(chunk),
                    completionHandler: &*cb
                ];
            }
        }
    }

    pub(super) fn delete_everything() {
        let Some(idx) = index() else { return };
        let cb = done();
        // SAFETY: a block taking an NSError.
        unsafe {
            let _: () = msg_send![&idx, deleteAllSearchableItemsWithCompletionHandler: &*cb];
        }
    }

    pub(super) fn delete_in_domain(domain: &str) {
        let Some(idx) = index() else { return };
        let cb = done();
        // SAFETY: an NSArray of NSString and a block taking an NSError.
        unsafe {
            let _: () = msg_send![
                &idx,
                deleteSearchableItemsWithDomainIdentifiers: &*strings(&[domain.to_owned()]),
                completionHandler: &*cb
            ];
        }
    }
}

/// Test copies never touch the real index: they say what they would do.
#[cfg(feature = "test-hooks")]
mod backend {
    use super::Entry;

    pub(super) fn index_items(entries: &[Entry], domain: &str) {
        for e in entries {
            eprintln!(
                "spotlight: index {} in {domain}: {} | {}",
                e.id,
                e.title,
                e.description()
            );
        }
    }

    pub(super) fn delete_ids(ids: &[String]) {
        eprintln!("spotlight: delete {}", ids.join(" "));
    }

    pub(super) fn delete_everything() {
        eprintln!("spotlight: delete everything");
    }

    pub(super) fn delete_in_domain(domain: &str) {
        eprintln!("spotlight: delete domain {domain}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn h(video: &str, title: &str) -> HistoryRow {
        HistoryRow {
            id: 0,
            video_id: video.into(),
            title: title.into(),
            channel: "Chan".into(),
            watched_at: 0,
            seconds_watched: 1.0,
        }
    }

    fn v(id: &str, title: &str) -> VideoRow {
        VideoRow {
            id: id.into(),
            title: title.into(),
            channel_title: Some("Other".into()),
            ..Default::default()
        }
    }

    const A: &str = "aaaaaaaaaaa";
    const B: &str = "bbbbbbbbbbb";
    const C: &str = "ccccccccccc";

    #[test]
    fn merges_one_entry_per_video_with_every_reason() {
        let w = merge(
            &[h(A, "One"), h(A, "One"), h(B, "Two")],
            &[v(A, "One")],
            &[v(C, "Three"), v(A, "One")],
        );
        let ids: Vec<&str> = w.iter().map(|e| e.id.as_str()).collect();
        assert_eq!(ids, [A, B, C]);
        assert_eq!(
            w[0].kinds,
            [Kind::Watched, Kind::WatchLater, Kind::Downloaded]
        );
        assert_eq!(w[0].channel, "Chan");
        assert_eq!(
            w[0].description(),
            "Chan · Watched in Mica · Watch later · Downloaded"
        );
        assert_eq!(w[2].description(), "Other · Downloaded");
    }

    #[test]
    fn skips_blank_titles_and_bad_ids() {
        let w = merge(&[h(A, ""), h("short", "x"), h(B, "  ")], &[], &[]);
        assert!(w.is_empty());
    }

    #[test]
    fn history_stops_at_500_videos() {
        let rows: Vec<HistoryRow> = (0..600).map(|i| h(&format!("{i:011}"), "t")).collect();
        let w = merge(&rows, &[v(A, "later")], &[]);
        assert_eq!(w.len(), 501, "500 watched plus the Watch later one");
        assert_eq!(w[0].id, format!("{:011}", 0));
    }

    #[test]
    fn diff_sends_only_the_difference() {
        let one = merge(&[h(A, "One"), h(B, "Two")], &[], &[]);
        let have: HashMap<String, Entry> = one.iter().map(|e| (e.id.clone(), e.clone())).collect();
        let (add, remove) = diff(&one, &have);
        assert!(add.is_empty() && remove.is_empty());

        // B leaves, C arrives, A gets a second reason.
        let next = merge(&[h(A, "One"), h(C, "Three")], &[v(A, "One")], &[]);
        let (add, remove) = diff(&next, &have);
        let added: Vec<&str> = add.iter().map(|e| e.id.as_str()).collect();
        assert_eq!(added, [A, C]);
        assert_eq!(remove, [B]);

        let (add, remove) = diff(&[], &have);
        assert!(add.is_empty());
        assert_eq!(remove, [A, B]);
    }

    /// Loading the system framework and finding its classes touches no index.
    #[test]
    #[cfg(not(feature = "test-hooks"))]
    fn core_spotlight_loads_lazily() {
        assert!(backend::loaded_for_test());
    }
}
