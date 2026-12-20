//! Startup wiring: settings over the store, then the launch animation, or the intro on the
//! first launch.
//!
//! Test flags: `--data-dir=PATH` (use another data folder), `--force-first-launch` (play the
//! intro again; only honoured together with `--data-dir`, so real data is never reset by
//! accident), plus the flags of [`launch::Flags`].
use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, PoisonError, RwLock};

use mica_core::Settings;
use mica_core::settings::MemoryBackend;
use mica_store::{Store, StoreSettings};
use objc2::MainThreadMarker;
use objc2_app_kit::NSWindow;
use objc2_foundation::NSRect;
use serde_json::Value;

use crate::sink::SettingsSink;
use crate::{intro, launch};

/// `--data-dir=PATH` or `--data-dir PATH`; `Err` for the flag without a value.
fn data_dir_flag(args: &[String]) -> Result<Option<&str>, ()> {
    for (i, a) in args.iter().enumerate() {
        if let Some(dir) = a.strip_prefix("--data-dir=") {
            return Ok(Some(dir));
        }
        if a == "--data-dir" {
            return args.get(i + 1).map(|d| Some(d.as_str())).ok_or(());
        }
    }
    Ok(None)
}

fn data_dir(args: &[String]) -> Option<PathBuf> {
    match data_dir_flag(args) {
        Ok(Some(dir)) => return Some(PathBuf::from(dir)),
        Ok(None) => {}
        Err(()) => {
            eprintln!("mica: --data-dir needs a folder");
            std::process::exit(2);
        }
    }
    let home = std::env::var_os("HOME")?;
    Some(PathBuf::from(home).join("Library/Application Support/Mica"))
}

/// The top data folder (the throwaway one with `--data-dir`): the first profile's data,
/// the profile list and the other profiles' folders.
pub fn top_folder() -> Option<PathBuf> {
    data_dir(&std::env::args().collect::<Vec<_>>())
}

/// The folder of the profile this run uses: its database and its pictures.
pub fn data_folder() -> Option<PathBuf> {
    crate::profiles::active().map(|a| a.dir.clone())
}

/// What a lock holds: poisoning only means another thread panicked, the data is intact.
fn read<T>(l: &RwLock<T>) -> std::sync::RwLockReadGuard<'_, T> {
    l.read().unwrap_or_else(PoisonError::into_inner)
}

fn write<T>(l: &RwLock<T>) -> std::sync::RwLockWriteGuard<'_, T> {
    l.write().unwrap_or_else(PoisonError::into_inner)
}

/// The profile in use's database and settings. Swapped by [`swap_profile`]; callers take an
/// `Arc` clone and never keep it across a switch, so a switch cannot leave one profile's
/// store in the hands of another's code (a task that started before keeps writing to the
/// store it started with, which is the right one).
static STORE: RwLock<Option<Option<Arc<Store>>>> = RwLock::new(None);
static SETTINGS: RwLock<Option<Arc<Settings>>> = RwLock::new(None);

fn open_store() -> Option<Arc<Store>> {
    let dir = data_folder().or_else(|| {
        eprintln!("mica: no data folder (HOME is not set)");
        None
    })?;
    let opened = crate::profiles::make_private_dir(&dir)
        .map_err(|e| e.to_string())
        .and_then(|()| Store::open(&dir.join("mica.db")).map_err(|e| e.to_string()));
    opened
        .map(Arc::new)
        .inspect_err(|e| eprintln!("mica: could not open the database: {e}"))
        .ok()
}

/// The app's database, opened on first use; `None` (logged once) if it cannot be opened,
/// in which case settings stay in memory for this run.
pub fn store() -> Option<Arc<Store>> {
    if let Some(s) = read(&STORE).as_ref() {
        return s.clone();
    }
    write(&STORE).get_or_insert_with(open_store).clone()
}

/// Stores left by a switch that have not finished closing (their writer still runs).
static CLOSING: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// Close a store left by a switch, off the main thread: wait until nothing else holds it
/// (a task that started before the switch), then drop it, which finishes its queued
/// writes. The counter lets [`wait_closed`] hold back opening the same file again, and
/// quitting.
pub fn close_later(store: Arc<Store>) {
    CLOSING.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
    crate::runtime().spawn_blocking(move || {
        let mut store = store;
        for _ in 0..250 {
            match Arc::try_unwrap(store) {
                Ok(s) => {
                    drop(s);
                    break;
                }
                Err(shared) => {
                    store = shared;
                    std::thread::sleep(std::time::Duration::from_millis(20));
                }
            }
        }
        CLOSING.fetch_sub(1, std::sync::atomic::Ordering::AcqRel);
    });
}

/// Wait (at most `max`) for the stores left by switches to finish closing.
pub fn wait_closed(max: std::time::Duration) {
    let start = std::time::Instant::now();
    while CLOSING.load(std::sync::atomic::Ordering::Acquire) > 0 && start.elapsed() < max {
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

/// Stored settings that change at launch, before anything reads them: a private session
/// ends when Mica quits, and once per install, at the first launch of the version where
/// SponsorBlock became opt-in, people who already had Mica (intro done, key never written)
/// keep it on. The marker is set on that launch whatever happens, so a later close of the
/// intro window can never be taken for an old install.
fn launch_fixups(rows: &[(String, String)]) -> Vec<(&'static str, &'static str)> {
    let get = |k: &str| rows.iter().find(|(r, _)| r == k).map(|(_, v)| v.as_str());
    let mut writes = Vec::new();
    if get("private_session") == Some("true") {
        writes.push(("private_session", "false"));
    }
    if get("sponsorblock_migrated").is_none() {
        if get("intro_done") == Some("true") && get("addon_sponsorblock").is_none() {
            writes.push(("addon_sponsorblock", "true"));
        }
        writes.push(("sponsorblock_migrated", "true"));
    }
    writes
}

/// The settings over `store`, with the launch fixups applied.
fn open_settings(store: Option<&Arc<Store>>) -> Arc<Settings> {
    let s = match store {
        Some(s) => {
            if let Ok(rows) = s.setting_rows() {
                for (k, v) in launch_fixups(&rows) {
                    if s.put_setting(k, v).is_err() {
                        eprintln!("mica: could not update setting {k} at launch");
                    }
                }
            }
            Settings::new(StoreSettings(s.clone()))
        }
        None => Settings::new(MemoryBackend::default()),
    };
    let existing = s.get_raw(intro::KEY_INTRO_DONE) == Some(Value::Bool(true));
    mica_core::themes::switch_to_stone_once(&s, existing);
    Arc::new(s)
}

pub fn settings() -> Arc<Settings> {
    if let Some(s) = read(&SETTINGS).as_ref() {
        return s.clone();
    }
    let store = store();
    write(&SETTINGS)
        .get_or_insert_with(|| open_settings(store.as_ref()))
        .clone()
}

/// Put an opened profile's database and its settings in place of the ones in use; the old
/// ones are returned so the caller closes them off the main thread (dropping a store waits
/// for its writer).
pub fn swap_profile(store: Arc<Store>) -> (Option<Arc<Store>>, Option<Arc<Settings>>) {
    let settings = open_settings(Some(&store));
    let old_store = write(&STORE).replace(Some(store)).flatten();
    let old_settings = write(&SETTINGS).replace(settings);
    (old_store, old_settings)
}

/// The string-keyed view of the real settings that the launch animation and the intro use.
/// Values are the JSON the setting stores, with plain strings unquoted.
struct CoreSink(Arc<Settings>);

impl SettingsSink for CoreSink {
    fn get(&self, key: &str) -> Option<String> {
        match self.0.get_raw(key)? {
            Value::String(s) => Some(s),
            other => Some(other.to_string()),
        }
    }

    /// Text first, then parsed JSON, so "true" reaches boolean settings and "teal" a choice.
    fn set(&self, key: &str, value: &str) {
        // A look is several settings at once.
        let look = match key {
            "look_surface" => Some(mica_core::surface::apply_surface(&self.0, value)),
            "look_colour" => Some(mica_core::surface::apply_colour(&self.0, value)),
            _ => None,
        };
        if let Some(ok) = look {
            if !ok {
                eprintln!("mica: setting {key} rejected the value {value:?}");
            }
            return;
        }
        let as_text = Value::String(value.to_owned());
        let stored = self.0.set_raw(key, as_text)
            || serde_json::from_str(value).is_ok_and(|v| self.0.set_raw(key, v));
        if !stored {
            eprintln!("mica: setting {key} rejected the value {value:?}");
        }
    }
}

thread_local! {
    static READY: RefCell<Option<Sender<()>>> = const { RefCell::new(None) };
    /// Home finished loading before the animation started; `begin` then signals at once.
    static READY_EARLY: Cell<bool> = const { Cell::new(false) };
}

/// Home's first cards (or its first error) are on screen: let the launch animation end.
pub fn home_ready() {
    READY.with(|r| match r.borrow_mut().take() {
        Some(tx) => {
            let _ = tx.send(());
        }
        None => READY_EARLY.with(|e| e.set(true)),
    });
}

/// The Mac's Reduce Motion, or Mica's own Motion setting set to Reduced.
pub fn reduce_motion() -> bool {
    launch::reduce_motion_enabled()
        || settings().get::<mica_core::settings::Motion>()
            == mica_core::settings::FollowSystem::Reduced
}

/// Called once the window is built: the intro on the first launch, else the launch animation.
pub fn begin(mtm: MainThreadMarker, window: &NSWindow) {
    let args: Vec<String> = std::env::args().collect();
    let flags = launch::Flags::parse(&args);
    let sink = sink();
    let reduce = flags.reduce_motion || reduce_motion();

    if args.iter().any(|a| a == "--force-first-launch") {
        if matches!(data_dir_flag(&args), Ok(Some(_))) {
            sink.set(intro::KEY_INTRO_DONE, "false");
        } else {
            eprintln!("mica: --force-first-launch is ignored without --data-dir");
        }
    }
    // If the intro cannot open it stays unfinished and retries next launch; the app starts
    // normally meanwhile (no animation, because the intro is not done).
    if intro::is_first_launch(&*sink) && open_intro(mtm, sink.clone(), reduce, Some(window.frame()))
    {
        return;
    }

    crate::updater::check_in_background();

    let mode = launch::resolve_mode(&*sink, flags);
    let Some(content) = window.contentView() else {
        eprintln!("mica: the window has no content view; no launch animation");
        return;
    };
    let (tx, rx) = channel();
    if READY_EARLY.with(|e| e.get()) {
        let _ = tx.send(());
    }
    if launch::show(mtm, &content, mode, reduce, rx) {
        READY.with(|r| *r.borrow_mut() = Some(tx));
    }
}

fn sink() -> Rc<dyn SettingsSink> {
    Rc::new(CoreSink(settings()))
}

/// Help → Replay the intro (command `help.intro`).
pub fn replay_intro(mtm: MainThreadMarker) {
    let frame = objc2_app_kit::NSApplication::sharedApplication(mtm)
        .mainWindow()
        .map(|w| w.frame());
    open_intro(mtm, sink(), reduce_motion(), frame);
}

/// Add subscriptions, watch history or search history from the file chosen in the intro.
fn import_from_intro(path: String) {
    crate::runtime().spawn(async move {
        let added = tokio::task::spawn_blocking(move || {
            use mica_store::import::DetectedImport;
            let detected = mica_store::import::import_any_file(Path::new(&path))?;
            let Some(s) = store() else {
                return Err(mica_store::StoreError::Import(
                    "Mica can't save imported data right now.".into(),
                ));
            };
            match detected {
                DetectedImport::Subscriptions(plan) => {
                    if plan.channels.is_empty() {
                        return Err(mica_store::StoreError::Import(
                            "There are no channels in that file.".into(),
                        ));
                    }
                    let n = s.subscribe_all(&plan.channels, plan.source)?;
                    Ok((
                        format!("{n} {} added.", if n == 1 { "channel" } else { "channels" }),
                        true,
                    ))
                }
                DetectedImport::History(plan) => {
                    if plan.entries.is_empty() {
                        return Err(mica_store::StoreError::Import(
                            "There are no watched videos in that file.".into(),
                        ));
                    }
                    let n = s.import_history_all(&plan.entries)?;
                    Ok((
                        format!(
                            "{n} watched {} imported.",
                            if n == 1 { "video" } else { "videos" }
                        ),
                        false,
                    ))
                }
                DetectedImport::Searches(plan) => {
                    if plan.queries.is_empty() {
                        return Err(mica_store::StoreError::Import(
                            "There are no searches in that file.".into(),
                        ));
                    }
                    let n = s.import_searches_all(&plan.queries)?;
                    Ok((
                        format!(
                            "{n} {} imported.",
                            if n == 1 { "search" } else { "searches" }
                        ),
                        false,
                    ))
                }
            }
        })
        .await;
        crate::on_main(move |d| match &added {
            Ok(Ok((summary, sync_feeds))) => {
                intro::picked(Ok(summary.clone()));
                if *sync_feeds {
                    crate::feedsync::refresh(|d, _| d.refresh_in_place());
                }
                d.reload_page();
            }
            Ok(Err(mica_store::StoreError::Import(why))) => {
                intro::picked(Err(why.as_str()));
            }
            _ => {
                intro::picked(Err("That file couldn't be imported. Try another one."));
            }
        });
    });
}

/// Open the one-time Google account importer from the intro and rebuild Home behind it.
fn google_import_from_intro(mtm: MainThreadMarker) {
    crate::google_import::show(
        mtm,
        Rc::new(move |json: String| {
            let quiet = json.contains("\"batch\":true") && !json.contains("\"announce\":true");
            let reload = !quiet || json.contains("\"last\":true");
            crate::runtime().spawn(async move {
                let saved = tokio::task::spawn_blocking(move || {
                    let plan = mica_store::import::parse_account_import_json(&json)?;
                    let Some(s) = store() else {
                        return Err(mica_store::StoreError::Import(
                            "Mica can't save imported data right now.".into(),
                        ));
                    };
                    let (subs, hist, wl) =
                        s.import_account_all(&plan.channels, &plan.history, &plan.watch_later)?;
                    let page_items: Vec<mica_store::PageItem> = plan
                        .home_videos
                        .iter()
                        .map(|v| {
                            let mut item = crate::pages::item_from_row(v);
                            item.avatar = plan.home_avatars.get(&v.id).cloned();
                            crate::pages::page_from_item(&item)
                        })
                        .collect();
                    let home_n = page_items.len();
                    if !page_items.is_empty() {
                        s.page_put("account:for_you", &page_items)?;
                    }
                    if !plan.home_topics.is_empty() {
                        s.page_put(
                            "account:topics",
                            &crate::pages::topics_page(&plan.home_topics),
                        )?;
                    }
                    let mut parts = Vec::new();
                    if subs > 0 {
                        parts.push(format!("{subs} channels"));
                    }
                    if hist > 0 {
                        parts.push(format!("{hist} history"));
                    }
                    if wl > 0 {
                        parts.push(format!("{wl} Watch later"));
                    }
                    if home_n > 0 {
                        parts.push(format!("{home_n} Home picks"));
                    }
                    Ok(if parts.is_empty() {
                        "Everything from this account is already in Mica.".to_owned()
                    } else {
                        format!("Imported {}", parts.join(", "))
                    })
                })
                .await;
                crate::on_main(move |d| match &saved {
                    Ok(Ok(_)) if quiet => {
                        // Only the last part reloads Home; the ones in between are silent.
                        if reload {
                            crate::feedsync::refresh(|d, _| d.refresh_in_place());
                        }
                    }
                    Ok(Ok(summary)) => {
                        intro::google_imported(Ok(summary.clone()));
                        crate::feedsync::refresh(|d, _| d.refresh_in_place());
                        d.refresh_in_place();
                    }
                    Ok(Err(e)) => {
                        let msg = e.to_string();
                        intro::google_imported(Err(msg.as_str()));
                    }
                    Err(_) => {
                        intro::google_imported(Err("Couldn't read the imported account data."));
                    }
                });
            });
        }),
    );
}

/// False (after logging) if the intro could not open.
fn open_intro(
    mtm: MainThreadMarker,
    sink: Rc<dyn SettingsSink>,
    reduce_motion: bool,
    frame: Option<NSRect>,
) -> bool {
    #[allow(unused_mut)]
    let mut options = intro::Options {
        reduce_motion,
        frame,
        ..Default::default()
    };
    #[cfg(any(debug_assertions, feature = "test-hooks"))]
    {
        options.hidden_test_window = std::env::var_os("MICA_TEST_WINDOW").is_some();
        options.mute = std::env::var_os("MICA_TEST_MUTE").is_some();
    }
    intro::show(
        mtm,
        sink,
        Rc::new(import_from_intro),
        Rc::new(move || google_import_from_intro(mtm)),
        options,
    )
    .inspect_err(|e| eprintln!("mica: could not show the intro: {e}"))
    .is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sink() -> CoreSink {
        CoreSink(Arc::new(Settings::new(MemoryBackend::default())))
    }

    #[test]
    fn reads_defaults_as_plain_strings() {
        let s = sink();
        assert_eq!(s.get("launch_animation").as_deref(), Some("quick"));
        assert_eq!(s.get("intro_done").as_deref(), Some("false"));
        assert_eq!(s.get("nope"), None);
    }

    #[test]
    fn writes_strings_and_booleans_and_refuses_bad_values() {
        let s = sink();
        s.set("accent", "teal");
        s.set("addon_dislikes", "true");
        s.set("theme", "neon");
        s.set("look_surface", "ice");
        s.set("look_colour", "ocean");
        s.set("look_surface", "lava");
        assert_eq!(s.get("accent").as_deref(), Some("teal"));
        assert_eq!(s.get("addon_dislikes").as_deref(), Some("true"));
        assert_eq!(s.get("theme").as_deref(), Some("cinema"));
        assert_eq!(s.get("look_surface").as_deref(), Some("ice"));
        assert_eq!(s.get("look_colour").as_deref(), Some("ocean"));
    }

    #[test]
    fn every_intro_setting_is_accepted_by_the_real_settings() {
        let json = r#"{"type":"finish","surface":"dunes","colour":"gold","sponsorblock":true,"suggestions":false}"#;
        let Ok(intro::Message::Finish(pairs)) = intro::parse_message(json) else {
            panic!("not a finish message");
        };
        let s = sink();
        for (k, v) in &pairs {
            s.set(k, v);
            assert_eq!(s.get(k).as_deref(), Some(v.as_str()), "{k}");
        }
        assert!(!intro::is_first_launch(&s));
    }

    fn rows(r: &[(&str, &str)]) -> Vec<(String, String)> {
        r.iter().map(|(k, v)| ((*k).into(), (*v).into())).collect()
    }

    #[test]
    fn a_private_session_does_not_survive_a_restart() {
        let w = launch_fixups(&rows(&[("private_session", "true")]));
        assert!(w.contains(&("private_session", "false")));
        let w = launch_fixups(&rows(&[("private_session", "false")]));
        assert!(!w.iter().any(|(k, _)| *k == "private_session"));
    }

    /// Apply the fixups the way `settings()` does, to a pretend store.
    fn launch(rows: &mut Vec<(String, String)>) {
        for (k, v) in launch_fixups(rows) {
            rows.retain(|(r, _)| r != k);
            rows.push((k.into(), v.into()));
        }
    }

    fn value<'a>(rows: &'a [(String, String)], k: &str) -> Option<&'a str> {
        rows.iter().find(|(r, _)| r == k).map(|(_, v)| v.as_str())
    }

    #[test]
    fn existing_users_keep_sponsorblock_once() {
        let mut rows = rows(&[("intro_done", "true")]);
        launch(&mut rows);
        assert_eq!(value(&rows, "addon_sponsorblock"), Some("true"));
        // They turn it off; the next launch leaves it alone.
        rows.retain(|(k, _)| k != "addon_sponsorblock");
        rows.push(("addon_sponsorblock".into(), "false".into()));
        launch(&mut rows);
        assert_eq!(value(&rows, "addon_sponsorblock"), Some("false"));
    }

    #[test]
    fn closing_the_intro_unanswered_leaves_sponsorblock_off() {
        // First launch of this version on a new install: only the marker is written.
        let mut rows: Vec<(String, String)> = Vec::new();
        launch(&mut rows);
        assert_eq!(value(&rows, "addon_sponsorblock"), None);
        // The window is closed with the red button: only intro_done is written.
        rows.push(("intro_done".into(), "true".into()));
        launch(&mut rows);
        assert_eq!(value(&rows, "addon_sponsorblock"), None, "still off");
        assert!(launch_fixups(&rows).is_empty());
    }

    #[test]
    fn data_dir_accepts_both_forms() {
        let v = |a: &[&str]| a.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        assert_eq!(data_dir_flag(&v(&["--data-dir", "/x y"])), Ok(Some("/x y")));
        assert_eq!(data_dir_flag(&v(&["--data-dir=/x"])), Ok(Some("/x")));
        assert_eq!(data_dir_flag(&v(&["--data-dir"])), Err(()));
        assert_eq!(data_dir_flag(&v(&["-x"])), Ok(None));
    }

    #[test]
    fn data_dir_flag_wins() {
        let args = vec!["--data-dir=/x/y".to_owned()];
        assert_eq!(data_dir(&args), Some(PathBuf::from("/x/y")));
    }
}
