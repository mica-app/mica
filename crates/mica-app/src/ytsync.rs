//! One-way sync from the person's YouTube account into Mica. YouTube flows in; Mica never
//! writes to YouTube. Off until the person ticks the line on the import's last screen.
//!
//! The sign-in (a few Google and YouTube cookies, nothing else, never a password) lives in
//! the macOS Keychain, one item per profile. A run seeds a hidden, windowless web view with
//! it, loads `robots.txt` (a page with no scripts or pictures, so WebKit stays small), reads
//! what is new with the import script in sync mode, saves it, and tears the web view down.

use std::cell::{Cell, RefCell};
#[cfg(any(test, feature = "test-hooks", not(target_os = "macos")))]
use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// Where the hidden web view lands before the script runs: tiny, and on youtube.com so the
/// script's requests are same-origin.
const SYNC_PAGE: &str = "https://www.youtube.com/robots.txt";
#[cfg(all(target_os = "macos", not(test)))]
const KEYCHAIN_SERVICE: &str = "Mica YouTube sync";
const FIRST_RUN_DELAY_S: f64 = 60.0;
const EVERY_S: f64 = 6.0 * 3600.0;
const RUN_LIMIT_S: f64 = 300.0;
/// How many recent history ids the script gets, to know where "new" starts.
const KNOWN_MAX: i64 = 300;
const COOKIES_MAX: usize = 40;

/// The cookies that carry the sign-in; every other cookie is dropped before saving.
const KEEP: &[&str] = &[
    "SID",
    "HSID",
    "SSID",
    "APISID",
    "SAPISID",
    "__Secure-1PSID",
    "__Secure-3PSID",
    "__Secure-1PAPISID",
    "__Secure-3PAPISID",
    "__Secure-1PSIDTS",
    "__Secure-3PSIDTS",
    "SIDCC",
    "__Secure-1PSIDCC",
    "__Secure-3PSIDCC",
    "LOGIN_INFO",
];

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Cookie {
    pub name: String,
    pub value: String,
    pub domain: String,
    pub path: String,
    /// Seconds since 1970; `None` for a session cookie.
    pub expires: Option<f64>,
    pub secure: bool,
}

/// `.youtube.com` and `.google.com` only: the hosts the sign-in is for.
fn domain_ok(domain: &str) -> bool {
    let d = domain.trim_start_matches('.').to_ascii_lowercase();
    ["youtube.com", "google.com"]
        .iter()
        .any(|h| d == *h || d.ends_with(&format!(".{h}")))
}

fn cookie_ok(c: &Cookie) -> bool {
    let plain = |s: &str| !s.bytes().any(|b| b < 0x20 || b == 0x7f);
    KEEP.contains(&c.name.as_str())
        && domain_ok(&c.domain)
        && c.path.starts_with('/')
        && !c.value.is_empty()
        && c.value.len() < 4096
        && plain(&c.value)
        && plain(&c.path)
}

fn has_login(cookies: &[Cookie]) -> bool {
    cookies
        .iter()
        .any(|c| c.name == "SAPISID" || c.name == "__Secure-3PAPISID")
}

/// The saved form of a session: only the wanted cookies of the allowed hosts, or `None`
/// when they hold no sign-in.
pub fn pack(cookies: Vec<Cookie>) -> Option<String> {
    let kept: Vec<Cookie> = cookies
        .into_iter()
        .filter(cookie_ok)
        .take(COOKIES_MAX)
        .collect();
    has_login(&kept).then(|| serde_json::to_string(&kept).ok())?
}

/// What [`pack`] made, checked again: a changed item can never send a cookie anywhere
/// else.
pub fn unpack(saved: &str) -> Vec<Cookie> {
    let all: Vec<Cookie> = serde_json::from_str(saved).unwrap_or_default();
    let kept: Vec<Cookie> = all
        .into_iter()
        .filter(cookie_ok)
        .take(COOKIES_MAX)
        .collect();
    if has_login(&kept) { kept } else { Vec::new() }
}

// ---- Where the session is kept ----

/// Where a profile's session is kept. The real one is the Keychain; tests and test copies
/// use a plain file so they never reach the real Keychain or cause a prompt.
pub trait SessionStore {
    fn put(&self, profile: &str, data: &str) -> Result<(), String>;
    fn get(&self, profile: &str) -> Result<Option<String>, String>;
    fn delete(&self, profile: &str) -> Result<(), String>;
}

fn account(profile: &str) -> String {
    format!("profile-{profile}")
}

#[cfg(all(target_os = "macos", not(test)))]
pub struct Keychain;

#[cfg(all(target_os = "macos", not(test)))]
impl SessionStore for Keychain {
    fn put(&self, profile: &str, data: &str) -> Result<(), String> {
        security_framework::passwords::set_generic_password(
            KEYCHAIN_SERVICE,
            &account(profile),
            data.as_bytes(),
        )
        .map_err(|e| format!("Keychain error {}", e.code()))
    }
    fn get(&self, profile: &str) -> Result<Option<String>, String> {
        match security_framework::passwords::get_generic_password(
            KEYCHAIN_SERVICE,
            &account(profile),
        ) {
            Ok(b) => Ok(String::from_utf8(b).ok()),
            Err(e) if e.code() == ERR_SEC_ITEM_NOT_FOUND => Ok(None),
            Err(e) => Err(format!("Keychain error {}", e.code())),
        }
    }
    fn delete(&self, profile: &str) -> Result<(), String> {
        match security_framework::passwords::delete_generic_password(
            KEYCHAIN_SERVICE,
            &account(profile),
        ) {
            Ok(()) => Ok(()),
            Err(e) if e.code() == ERR_SEC_ITEM_NOT_FOUND => Ok(()),
            Err(e) => Err(format!("Keychain error {}", e.code())),
        }
    }
}

#[cfg(all(target_os = "macos", not(test)))]
const ERR_SEC_ITEM_NOT_FOUND: i32 = -25300;

/// A file in a folder: the stand-in for tests and test copies.
#[cfg(any(test, feature = "test-hooks", not(target_os = "macos")))]
pub struct FileStore(pub PathBuf);

#[cfg(any(test, feature = "test-hooks", not(target_os = "macos")))]
impl FileStore {
    fn file(&self, profile: &str) -> PathBuf {
        self.0.join(format!("session-{profile}.json"))
    }
}

#[cfg(any(test, feature = "test-hooks", not(target_os = "macos")))]
impl SessionStore for FileStore {
    fn put(&self, profile: &str, data: &str) -> Result<(), String> {
        std::fs::create_dir_all(&self.0).map_err(|e| e.to_string())?;
        std::fs::write(self.file(profile), data).map_err(|e| e.to_string())
    }
    fn get(&self, profile: &str) -> Result<Option<String>, String> {
        match std::fs::read_to_string(self.file(profile)) {
            Ok(s) => Ok(Some(s)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e.to_string()),
        }
    }
    fn delete(&self, profile: &str) -> Result<(), String> {
        match std::fs::remove_file(self.file(profile)) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e.to_string()),
        }
    }
}

/// True in a hidden test copy (test-hooks build run with `MICA_TEST_WINDOW`).
fn test_copy() -> bool {
    cfg!(feature = "test-hooks") && std::env::var_os("MICA_TEST_WINDOW").is_some()
}

/// The store this run uses: the Keychain, or in a test copy a file in its data folder.
fn session_store() -> Box<dyn SessionStore> {
    #[cfg(test)]
    return Box::new(FileStore(
        std::env::temp_dir().join("mica-unit-test-keychain"),
    ));
    #[cfg(not(test))]
    session_store_real()
}

#[cfg(not(test))]
fn session_store_real() -> Box<dyn SessionStore> {
    #[cfg(feature = "test-hooks")]
    if test_copy() {
        let dir = crate::startup::data_folder().unwrap_or_default();
        return Box::new(FileStore(dir.join("test-keychain")));
    }
    #[cfg(target_os = "macos")]
    return Box::new(Keychain);
    #[cfg(not(target_os = "macos"))]
    Box::new(FileStore(std::env::temp_dir().join("mica-test-keychain")))
}

/// Delete a profile's saved session (its Keychain item). Off the main thread.
pub fn delete_for_profile(profile: &str) {
    let profile = profile.to_owned();
    std::thread::spawn(move || {
        if let Err(e) = session_store().delete(&profile) {
            eprintln!("mica: could not delete the saved YouTube sign-in: {e}");
        }
    });
}

// ---- Pure decisions ----

/// What decides whether a sync may start now.
#[derive(Debug, Clone, Copy, Default)]
pub struct Gates {
    pub enabled: bool,
    pub expired: bool,
    pub incognito: bool,
    pub locked: bool,
    pub running: bool,
    pub import_open: bool,
    pub test_copy_blocked: bool,
}

/// Why a sync must not start, or `None` when it may. A manual "Sync now" ignores
/// `expired` only to say so; the person has to sign in again either way.
pub fn blocked_by(g: Gates) -> Option<&'static str> {
    if !g.enabled {
        Some("off")
    } else if g.test_copy_blocked {
        Some("test copy")
    } else if g.incognito {
        Some("Incognito is on")
    } else if g.locked {
        Some("Lock in is on")
    } else if g.running || g.import_open {
        Some("busy")
    } else if g.expired {
        Some("signed out")
    } else {
        None
    }
}

/// The script's sync mode input: recent history ids and the newest saved time.
pub fn script_args(recent: &[(String, i64)], home_only: bool) -> Value {
    let newest = recent.iter().map(|(_, t)| *t).max().unwrap_or(0);
    json!({
        "known": recent.iter().map(|(id, _)| id).collect::<Vec<_>>(),
        "newest_ms": newest,
        "had_history": !recent.is_empty(),
        "home_only": home_only,
    })
}

/// "just now", "5 minutes ago", "2 hours ago", "3 days ago".
pub fn ago(now_ms: i64, then_ms: u64) -> String {
    let secs = (now_ms.max(0) as u64).saturating_sub(then_ms) / 1000;
    let plural = |n: u64, unit: &str| format!("{n} {unit}{} ago", if n == 1 { "" } else { "s" });
    match secs {
        0..=59 => "just now".to_owned(),
        60..=3599 => plural(secs / 60, "minute"),
        3600..=86399 => plural(secs / 3600, "hour"),
        _ => plural(secs / 86400, "day"),
    }
}

/// What one message from the script means.
#[derive(Debug, PartialEq)]
pub enum Event {
    SignedOut,
    Failed(String),
    Batch {
        last: bool,
    },
    /// A line for the log (counts only, never what was read).
    Log(String),
    Other,
}

pub fn classify(msg: &Value) -> Event {
    if msg.get("signed_out").and_then(Value::as_bool) == Some(true) {
        return Event::SignedOut;
    }
    if let Some(e) = msg.get("error").and_then(Value::as_str) {
        return Event::Failed(e.to_owned());
    }
    if let Some(l) = msg.get("log").and_then(Value::as_str) {
        return Event::Log(l.chars().take(200).collect());
    }
    if msg.get("batch").and_then(Value::as_bool) == Some(true) {
        return Event::Batch {
            last: msg.get("last").and_then(Value::as_bool) == Some(true),
        };
    }
    Event::Other
}

/// What one saved part added.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Saved {
    pub subs: usize,
    pub history: usize,
    pub watch_later: usize,
    pub home: usize,
    /// Videos in YouTube's live home feed and its topic rows.
    pub live: usize,
}

impl Saved {
    pub fn total(&self) -> usize {
        self.subs + self.history + self.watch_later + self.home + self.live
    }
}

/// YouTube's own home feed for this account, as the last sync read it.
pub const LIVE_HOME: &str = "account:live";
/// The labels of the personal topic chips above that feed, in YouTube's order.
pub const LIVE_CHIPS: &str = "account:live_chips";

pub fn live_chip_key(i: usize) -> String {
    format!("account:live_chip:{i}")
}

/// Parse one part from the script and save it (blocking; run it off the main thread).
pub fn save_part(s: &mica_store::Store, json: &str) -> Result<Saved, String> {
    let plan = mica_store::import::parse_account_import_json(json).map_err(|e| e.to_string())?;
    let (subs, history, watch_later) = s
        .import_account_all(&plan.channels, &plan.history, &plan.watch_later)
        .map_err(|e| e.to_string())?;
    let items: Vec<mica_store::PageItem> = plan
        .home_videos
        .iter()
        .map(|v| {
            let mut item = crate::pages::item_from_row(v);
            item.avatar = plan.home_avatars.get(&v.id).cloned();
            crate::pages::page_from_item(&item)
        })
        .collect();
    if !items.is_empty() {
        s.page_put("account:for_you", &items)
            .map_err(|e| e.to_string())?;
    }
    if !plan.home_topics.is_empty() {
        s.page_put(
            "account:topics",
            &crate::pages::topics_page(&plan.home_topics),
        )
        .map_err(|e| e.to_string())?;
    }
    let live_items = |v: &[mica_store::VideoRow]| -> Vec<mica_store::PageItem> {
        v.iter()
            .map(|v| {
                let mut item = crate::pages::item_from_row(v);
                item.avatar = plan.home_avatars.get(&v.id).cloned();
                crate::pages::page_from_item(&item)
            })
            .collect()
    };
    let mut live = 0;
    if !plan.live_home.is_empty() {
        let rows = live_items(&plan.live_home);
        live += rows.len();
        s.page_put(LIVE_HOME, &rows).map_err(|e| e.to_string())?;
    }
    if !plan.live_chips.is_empty() {
        let labels: Vec<String> = plan.live_chips.iter().map(|c| c.0.clone()).collect();
        s.page_put(LIVE_CHIPS, &crate::pages::topics_page(&labels))
            .map_err(|e| e.to_string())?;
        for (i, (_, videos)) in plan.live_chips.iter().enumerate() {
            let rows = live_items(videos);
            live += rows.len();
            s.page_put(&live_chip_key(i), &rows)
                .map_err(|e| e.to_string())?;
        }
    }
    Ok(Saved {
        subs,
        history,
        watch_later,
        home: items.len(),
        live,
    })
}

/// The recent history the script compares against.
fn recent_history(s: &mica_store::Store) -> Vec<(String, i64)> {
    s.history(KNOWN_MAX)
        .map(|rows| {
            rows.into_iter()
                .map(|r| (r.video_id, r.watched_at))
                .collect()
        })
        .unwrap_or_default()
}

// ---- State on the main thread ----

#[derive(Default)]
struct Run {
    manual: bool,
    home_only: bool,
    pending_saves: usize,
    last_seen: bool,
    saved: Saved,
    failed: bool,
}

thread_local! {
    static RUN: RefCell<Option<Run>> = const { RefCell::new(None) };
    static RUNNING: Cell<bool> = const { Cell::new(false) };
    static TIMERS: RefCell<Vec<Box<dyn std::any::Any>>> = const { RefCell::new(Vec::new()) };
    /// Counts profile switches, so a run's answer that arrives after one is dropped.
    static EPOCH: Cell<u32> = const { Cell::new(0) };
}

/// A profile switch: end the run and the schedule of the profile left. `begin` starts the
/// new profile's.
pub fn reset() {
    EPOCH.with(|e| e.set(e.get().wrapping_add(1)));
    #[cfg(target_os = "macos")]
    TIMERS.with_borrow_mut(|t| {
        for b in t.drain(..) {
            if let Ok(timer) = b.downcast::<objc2::rc::Retained<objc2_foundation::NSTimer>>() {
                timer.invalidate();
            }
        }
    });
    RUNNING.with(|r| r.set(false));
    RUN.with(|r| *r.borrow_mut() = None);
    #[cfg(target_os = "macos")]
    mac::teardown();
}

fn epoch() -> u32 {
    EPOCH.with(Cell::get)
}

fn now_ms() -> i64 {
    crate::lockin::now_ms()
}

fn gates() -> Gates {
    use mica_core::settings::{PrivateSession, SyncExpired, SyncYoutube};
    Gates {
        enabled: crate::state::get::<SyncYoutube>(),
        expired: crate::state::get::<SyncExpired>(),
        incognito: crate::state::get::<PrivateSession>(),
        locked: crate::lockin::app_locked(),
        running: RUNNING.with(Cell::get),
        import_open: import_window_open(),
        test_copy_blocked: test_copy() && std::env::var_os("MICA_TEST_SYNC").is_none(),
    }
}

#[cfg(target_os = "macos")]
fn import_window_open() -> bool {
    crate::google_import::is_open()
}
#[cfg(not(target_os = "macos"))]
fn import_window_open() -> bool {
    false
}

/// The line Settings shows under "Sync now".
pub fn status_line() -> String {
    use mica_core::settings::{SyncExpired, SyncLast, SyncYoutube};
    if crate::state::get::<SyncExpired>() {
        return "Sign in to YouTube again to keep Mica up to date.".to_owned();
    }
    if RUNNING.with(Cell::get) {
        return "Syncing now.".to_owned();
    }
    if !crate::state::get::<SyncYoutube>() {
        return "Syncing is off.".to_owned();
    }
    match crate::state::get::<SyncLast>() {
        0 => "Not synced yet.".to_owned(),
        t => format!("Last synced: {}.", ago(now_ms(), t)),
    }
}

fn toast(text: &str) {
    crate::with_app(|d| d.toast(text));
}

/// "Sync now" and ⌘K. Says why when it cannot run.
pub fn sync_now_manual() {
    if !crate::state::get::<mica_core::settings::SyncYoutube>() {
        toast("Turn on Keep Mica up to date with YouTube in Settings, then sign in");
        return;
    }
    if crate::state::get::<mica_core::settings::SyncExpired>() {
        toast("Sign in to YouTube again to keep Mica up to date");
        return;
    }
    match blocked_by(gates()) {
        None => start(true, false),
        Some("Incognito is on") => toast("Syncing waits while Incognito is on"),
        Some("Lock in is on") => toast("Syncing waits while Lock in is on"),
        Some("busy") => toast("Already syncing"),
        Some(_) => {}
    }
}

/// The scheduled runs: quiet, and never when blocked.
fn sync_scheduled() {
    if blocked_by(gates()).is_none() {
        start(false, false);
    }
}

/// Home's Refresh while synced asks YouTube for a fresh feed. True when a run started (it
/// reloads Home itself when it ends); false when Refresh should work as it always did.
pub fn refresh_home() -> bool {
    if blocked_by(gates()).is_some() {
        return false;
    }
    start(false, true);
    true
}

/// Whether Home should show YouTube's live feed instead of the old imported copy.
pub fn live_home_wanted() -> bool {
    use mica_core::settings::{SyncExpired, SyncYoutube};
    crate::state::get::<SyncYoutube>() && !crate::state::get::<SyncExpired>()
}

/// Read the session and the recent history off the main thread, then start the run.
fn start(manual: bool, home_only: bool) {
    RUNNING.with(|r| r.set(true));
    RUN.with(|r| {
        *r.borrow_mut() = Some(Run {
            manual,
            home_only,
            ..Run::default()
        });
    });
    let (profile, store, asked_in) = (
        crate::profiles::active_id(),
        crate::startup::store(),
        epoch(),
    );
    crate::runtime().spawn(async move {
        let loaded = tokio::task::spawn_blocking(move || {
            let saved = session_store().get(&profile);
            let recent = store.map(|s| recent_history(&s)).unwrap_or_default();
            (saved, recent)
        })
        .await;
        crate::on_main(move |_| match loaded {
            _ if asked_in != epoch() => {}
            Ok((Ok(Some(saved)), recent)) => {
                let cookies = unpack(&saved);
                if cookies.is_empty() {
                    mark_expired(manual);
                    end_run(false);
                } else {
                    run_page(cookies, script_args(&recent, home_only));
                }
            }
            Ok((Ok(None), _)) => {
                mark_expired(manual);
                end_run(false);
            }
            _ => {
                eprintln!("mica: could not read the saved YouTube sign-in");
                fail(manual);
                end_run(false);
            }
        });
    });
}

fn fail(manual: bool) {
    if manual {
        toast("Couldn't sync with YouTube. Try again later");
    }
}

fn mark_expired(_manual: bool) {
    use mica_core::settings::SyncExpired;
    let already = crate::state::get::<SyncExpired>();
    crate::state::settings().set::<SyncExpired>(true);
    if !already {
        toast("Sign in to YouTube again to keep Mica up to date");
    }
}

fn end_run(changed: bool) {
    RUNNING.with(|r| r.set(false));
    let home_only = RUN
        .with(|r| r.borrow_mut().take())
        .is_some_and(|r| r.home_only);
    // Not inside the script's own message callback: the web view goes a moment later.
    #[cfg(target_os = "macos")]
    mac::teardown_soon();
    crate::release_free_memory_soon();
    // A Refresh that started a run always shows what came back (or the old feed).
    if changed || home_only {
        crate::with_app(|d| d.refresh_in_place());
    }
}

#[cfg(target_os = "macos")]
fn run_page(cookies: Vec<Cookie>, args: Value) {
    mac::start(cookies, args, std::rc::Rc::new(on_message));
}
#[cfg(not(target_os = "macos"))]
fn run_page(_cookies: Vec<Cookie>, _args: Value) {
    end_run(false);
}

/// One message from the script, on the main thread.
fn on_message(json: String) {
    let Ok(msg) = serde_json::from_str::<Value>(&json) else {
        return;
    };
    let Some(manual) = RUN.with(|r| r.borrow().as_ref().map(|r| r.manual)) else {
        return;
    };
    match classify(&msg) {
        Event::SignedOut => {
            mark_expired(manual);
            end_run(false);
        }
        Event::Failed(e) => {
            eprintln!(
                "mica: sync stopped: {}",
                e.chars().take(200).collect::<String>()
            );
            fail(manual);
            end_run(false);
        }
        Event::Batch { last } => {
            RUN.with(|r| {
                if let Some(r) = r.borrow_mut().as_mut() {
                    r.pending_saves += 1;
                    r.last_seen |= last;
                }
            });
            let (store, asked_in) = (crate::startup::store(), epoch());
            crate::runtime().spawn(async move {
                let saved = tokio::task::spawn_blocking(move || {
                    let s = store.ok_or("no database")?;
                    save_part(&s, &json)
                })
                .await
                .unwrap_or_else(|_| Err("task failed".into()));
                crate::on_main(move |_| {
                    if asked_in == epoch() {
                        part_saved(saved)
                    }
                });
            });
        }
        Event::Log(l) => eprintln!("mica: sync: {l}"),
        Event::Other => {}
    }
}

fn part_saved(result: Result<Saved, String>) {
    let finished = RUN.with(|r| {
        let mut b = r.borrow_mut();
        let run = b.as_mut()?;
        run.pending_saves = run.pending_saves.saturating_sub(1);
        match result {
            Ok(s) => {
                run.saved.subs += s.subs;
                run.saved.history += s.history;
                run.saved.watch_later += s.watch_later;
                run.saved.home += s.home;
                run.saved.live += s.live;
            }
            Err(e) => {
                eprintln!("mica: sync could not save a part: {e}");
                run.failed = true;
            }
        }
        (run.last_seen && run.pending_saves == 0).then_some((run.manual, run.saved, run.failed))
    });
    let Some((manual, saved, failed)) = finished else {
        return;
    };
    if failed {
        fail(manual);
        end_run(saved.total() > 0);
        return;
    }
    let home_only = RUN.with(|r| r.borrow().as_ref().is_some_and(|r| r.home_only));
    if !home_only {
        crate::state::settings().set::<mica_core::settings::SyncLast>(now_ms().max(0) as u64);
    }
    if manual {
        toast(&if saved.total() == 0 {
            "Mica is already up to date with YouTube".to_owned()
        } else {
            format!(
                "Synced {} new from YouTube",
                saved.history + saved.subs + saved.watch_later
            )
        });
    }
    end_run(saved.total() > 0);
}

// ---- Opt-in, forget, scheduling ----

/// The person ticked the line on the import's last screen: keep this session.
pub fn opt_in(cookies: Vec<Cookie>) {
    let Some(packed) = pack(cookies) else {
        toast("Mica couldn't find a YouTube sign-in to keep");
        return;
    };
    crate::runtime().spawn(async move {
        let saved = tokio::task::spawn_blocking(move || {
            session_store().put(&crate::profiles::active_id(), &packed)
        })
        .await
        .unwrap_or_else(|_| Err("task failed".into()));
        crate::on_main(move |_| match saved {
            Ok(()) => {
                use mica_core::settings::{SyncExpired, SyncLast, SyncYoutube};
                let s = crate::state::settings();
                s.set::<SyncExpired>(false);
                s.set::<SyncYoutube>(true);
                // The import that just ended counts as the first sync.
                s.set::<SyncLast>(now_ms().max(0) as u64);
                toast("Mica will keep up to date with this YouTube account");
            }
            Err(e) => {
                eprintln!("mica: could not save the YouTube sign-in: {e}");
                toast("Couldn't keep the sign-in in the Keychain");
            }
        });
    });
}

/// The person unticked the line again before closing the import.
pub fn opt_out() {
    forget();
}

/// "Sign out and forget": the Keychain item goes and syncing stops at once.
pub fn forget() {
    use mica_core::settings::{SyncExpired, SyncLast, SyncYoutube};
    let s = crate::state::settings();
    s.set::<SyncYoutube>(false);
    s.set::<SyncExpired>(false);
    s.set::<SyncLast>(0);
    RUN.with(|r| r.borrow_mut().take());
    RUNNING.with(|r| r.set(false));
    #[cfg(target_os = "macos")]
    mac::teardown();
    delete_for_profile(&crate::profiles::active_id());
}

/// The switch in Settings: turning it off pauses nothing half-way, it forgets; turning it
/// on needs a sign-in, so it opens the import window, whose last screen asks.
pub fn switch_changed(on: bool) {
    if !on {
        forget();
        return;
    }
    toast("Sign in, then tick Keep Mica up to date on the last screen");
    crate::with_app(|d| {
        let _: () = unsafe {
            objc2::msg_send![d, performSelector: objc2::sel!(importGoogleAccount:), withObject: Option::<&objc2::runtime::AnyObject>::None]
        };
    });
    // The switch stays off until they agree there.
    crate::state::settings().set::<mica_core::settings::SyncYoutube>(false);
}

/// Start the schedule: once about a minute after launch, then every six hours.
#[cfg(target_os = "macos")]
pub fn begin() {
    use block2::RcBlock;
    use objc2_foundation::NSTimer;
    use std::ptr::NonNull;

    #[cfg(feature = "test-hooks")]
    let first = test_setup().unwrap_or(FIRST_RUN_DELAY_S);
    #[cfg(not(feature = "test-hooks"))]
    let first = FIRST_RUN_DELAY_S;

    let once = RcBlock::new(|_t: NonNull<NSTimer>| sync_scheduled());
    let every = RcBlock::new(|_t: NonNull<NSTimer>| sync_scheduled());
    // SAFETY: the blocks only touch main-thread state.
    let timers = unsafe {
        (
            NSTimer::scheduledTimerWithTimeInterval_repeats_block(first, false, &once),
            NSTimer::scheduledTimerWithTimeInterval_repeats_block(EVERY_S, true, &every),
        )
    };
    TIMERS.with(|t| {
        t.borrow_mut()
            .extend([Box::new(timers.0) as _, Box::new(timers.1) as _])
    });
}

/// A test copy that asks for sync (`MICA_TEST_SYNC=seconds`) gets a made-up sign-in in its
/// own data folder, never in the Keychain, and runs after that many seconds.
#[cfg(feature = "test-hooks")]
fn test_setup() -> Option<f64> {
    let secs: f64 = std::env::var("MICA_TEST_SYNC").ok()?.parse().ok()?;
    if !test_copy() {
        return None;
    }
    let far = 4_102_444_800.0;
    let c = |name: &str| Cookie {
        name: name.into(),
        value: "test-value-not-a-real-session".into(),
        domain: ".youtube.com".into(),
        path: "/".into(),
        expires: Some(far),
        secure: true,
    };
    let packed = pack(vec![c("SAPISID"), c("__Secure-3PAPISID"), c("SID")])?;
    session_store()
        .put(&crate::profiles::active_id(), &packed)
        .ok()?;
    use mica_core::settings::SyncYoutube;
    crate::state::settings().set::<SyncYoutube>(true);
    Some(secs)
}

#[cfg(feature = "test-hooks")]
fn sync_page() -> String {
    std::env::var("MICA_TEST_SYNC_PAGE").unwrap_or_else(|_| SYNC_PAGE.to_owned())
}
#[cfg(not(feature = "test-hooks"))]
fn sync_page() -> String {
    SYNC_PAGE.to_owned()
}

// ---- The hidden web view ----

#[cfg(target_os = "macos")]
pub use mac::cookies_of;

#[cfg(target_os = "macos")]
mod mac {
    use super::*;
    use std::ptr::NonNull;
    use std::rc::Rc;

    use block2::{DynBlock, RcBlock};
    use objc2::rc::Retained;
    use objc2::runtime::{AnyObject, ProtocolObject};
    use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
    use objc2_core_foundation::{CGPoint, CGRect, CGSize};
    use objc2_foundation::{
        NSArray, NSDate, NSDictionary, NSError, NSHTTPCookie, NSObject, NSObjectProtocol, NSString,
        NSTimer, NSURL, NSURLRequest,
    };
    use objc2_web_kit::{
        WKHTTPCookieStore, WKInactiveSchedulingPolicy, WKNavigation, WKNavigationAction,
        WKNavigationActionPolicy, WKNavigationDelegate, WKScriptMessage, WKScriptMessageHandler,
        WKUserContentController, WKWebView, WKWebViewConfiguration, WKWebsiteDataStore,
    };

    const HANDLER: &str = "micaGoogleImport";

    struct Ivars {
        script: String,
        on_message: Rc<dyn Fn(String)>,
        ran: std::cell::Cell<bool>,
    }

    define_class!(
        #[unsafe(super(NSObject))]
        #[thread_kind = MainThreadOnly]
        #[name = "MicaYouTubeSyncDelegate"]
        #[ivars = Ivars]
        struct Delegate;

        unsafe impl NSObjectProtocol for Delegate {}

        unsafe impl WKScriptMessageHandler for Delegate {
            #[unsafe(method(userContentController:didReceiveScriptMessage:))]
            fn did_receive(&self, _c: &WKUserContentController, message: &WKScriptMessage) {
                // Only the main frame of the one tiny page, and only during a run.
                if !unsafe { message.frameInfo().isMainFrame() } {
                    return;
                }
                let body = unsafe { message.body() };
                if let Some(json) = body.downcast_ref::<NSString>() {
                    (self.ivars().on_message)(json.to_string());
                }
            }
        }

        unsafe impl WKNavigationDelegate for Delegate {
            #[unsafe(method(webView:decidePolicyForNavigationAction:decisionHandler:))]
            fn decide(
                &self,
                _web_view: &WKWebView,
                action: &WKNavigationAction,
                handler: &DynBlock<dyn Fn(WKNavigationActionPolicy)>,
            ) {
                // Only the one tiny page, in the main frame: no redirects elsewhere, no frames.
                let is_main = unsafe { action.targetFrame() }
                    .as_ref()
                    .is_some_and(|f| unsafe { f.isMainFrame() });
                let url = unsafe { action.request() }
                    .URL()
                    .and_then(|u| u.absoluteString())
                    .map(|s| s.to_string())
                    .unwrap_or_default();
                let ok = is_main
                    && crate::google_import::is_youtube_page(&url)
                    && crate::google_import::google_import_url_allowed(&url);
                handler.call((if ok {
                    WKNavigationActionPolicy::Allow
                } else {
                    WKNavigationActionPolicy::Cancel
                },));
            }

            #[unsafe(method(webView:didFinishNavigation:))]
            fn did_finish(&self, web_view: &WKWebView, _n: Option<&WKNavigation>) {
                if self.ivars().ran.replace(true) {
                    return;
                }
                let js = NSString::from_str(&self.ivars().script);
                unsafe { web_view.evaluateJavaScript_completionHandler(&js, None) };
            }

            #[unsafe(method(webView:didFailProvisionalNavigation:withError:))]
            fn did_fail_provisional(
                &self,
                _w: &WKWebView,
                _n: Option<&WKNavigation>,
                error: &NSError,
            ) {
                self.failed(error);
            }

            #[unsafe(method(webView:didFailNavigation:withError:))]
            fn did_fail(&self, _w: &WKWebView, _n: Option<&WKNavigation>, error: &NSError) {
                self.failed(error);
            }
        }
    );

    impl Delegate {
        fn failed(&self, error: &NSError) {
            if error.code() == -999 || self.ivars().ran.replace(true) {
                return;
            }
            let msg = json!({ "error": format!("YouTube did not load: {}", error.localizedDescription()) });
            (self.ivars().on_message)(msg.to_string());
        }
    }

    struct Live {
        delegate: Retained<Delegate>,
        web: Retained<WKWebView>,
        timeout: Retained<NSTimer>,
    }

    thread_local! {
        static LIVE: RefCell<Option<Live>> = const { RefCell::new(None) };
        static GENERATION: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
    }

    /// Tear the web view down in a moment, unless a newer run has started by then.
    pub fn teardown_soon() {
        let generation = GENERATION.with(std::cell::Cell::get);
        let block = RcBlock::new(move |_t: NonNull<NSTimer>| {
            if GENERATION.with(std::cell::Cell::get) == generation {
                teardown();
            }
        });
        unsafe { NSTimer::scheduledTimerWithTimeInterval_repeats_block(0.05, false, &block) };
    }

    fn ns(s: &str) -> Retained<NSString> {
        NSString::from_str(s)
    }

    fn http_cookie(c: &Cookie) -> Option<Retained<NSHTTPCookie>> {
        use objc2_foundation::{
            NSHTTPCookieDomain, NSHTTPCookieExpires, NSHTTPCookieName, NSHTTPCookiePath,
            NSHTTPCookieSecure, NSHTTPCookieValue,
        };
        let any = |s: Retained<NSString>| -> Retained<AnyObject> {
            // SAFETY: an NSString is an Objective-C object.
            unsafe { Retained::cast_unchecked(s) }
        };
        let mut keys: Vec<&NSString> = Vec::new();
        let mut vals: Vec<Retained<AnyObject>> = Vec::new();
        // SAFETY: these are constant property keys.
        unsafe {
            keys.push(NSHTTPCookieName);
            vals.push(any(ns(&c.name)));
            keys.push(NSHTTPCookieValue);
            vals.push(any(ns(&c.value)));
            keys.push(NSHTTPCookieDomain);
            vals.push(any(ns(&c.domain)));
            keys.push(NSHTTPCookiePath);
            vals.push(any(ns(&c.path)));
            if c.secure {
                keys.push(NSHTTPCookieSecure);
                vals.push(any(ns("TRUE")));
            }
            if let Some(t) = c.expires {
                keys.push(NSHTTPCookieExpires);
                vals.push(Retained::cast_unchecked(
                    NSDate::dateWithTimeIntervalSince1970(t),
                ));
            }
        }
        let props: Retained<NSDictionary<NSString, AnyObject>> =
            NSDictionary::from_retained_objects(&keys, &vals);
        // SAFETY: the dictionary holds the documented property types.
        unsafe { NSHTTPCookie::cookieWithProperties(&props) }
    }

    /// Read the cookies a web view holds (only the wanted ones of the allowed hosts are kept
    /// later, by [`pack`]). `done` runs on the main thread.
    pub fn cookies_of(store: &WKHTTPCookieStore, done: impl FnOnce(Vec<Cookie>) + 'static) {
        let done = std::cell::Cell::new(Some(done));
        let block = RcBlock::new(move |list: NonNull<NSArray<NSHTTPCookie>>| {
            // SAFETY: WebKit passes a valid array for the duration of the call.
            let list = unsafe { list.as_ref() };
            let out: Vec<Cookie> = list
                .iter()
                .map(|c| Cookie {
                    name: c.name().to_string(),
                    value: c.value().to_string(),
                    domain: c.domain().to_string(),
                    path: c.path().to_string(),
                    expires: c.expiresDate().map(|d| d.timeIntervalSince1970()),
                    secure: c.isSecure(),
                })
                .filter(cookie_ok)
                .collect();
            if let Some(f) = done.take() {
                f(out);
            }
        });
        unsafe { store.getAllCookies(&block) };
    }

    /// Start a run: a web view with no window and its own empty data store, seeded with the
    /// sign-in, loads the tiny page and then runs the script.
    pub fn start(cookies: Vec<Cookie>, args: Value, on_message: Rc<dyn Fn(String)>) {
        let Some(mtm) = MainThreadMarker::new() else {
            return;
        };
        teardown();
        GENERATION.with(|g| g.set(g.get().wrapping_add(1)));
        let script = format!(
            "window.__micaSync = {args};\n{}",
            crate::google_import::EXTRACT_JS
        );
        let this = mtm.alloc::<Delegate>().set_ivars(Ivars {
            script,
            on_message: on_message.clone(),
            ran: std::cell::Cell::new(false),
        });
        let delegate: Retained<Delegate> = unsafe { msg_send![super(this), init] };

        let config = unsafe { WKWebViewConfiguration::new(mtm) };
        let store = unsafe { WKWebsiteDataStore::nonPersistentDataStore(mtm) };
        unsafe {
            config.setWebsiteDataStore(&store);
            config
                .preferences()
                .setInactiveSchedulingPolicy(WKInactiveSchedulingPolicy::None);
            config
                .userContentController()
                .addScriptMessageHandler_name(ProtocolObject::from_ref(&*delegate), &ns(HANDLER));
        }
        let web = unsafe {
            WKWebView::initWithFrame_configuration(
                mtm.alloc(),
                CGRect::new(CGPoint::ZERO, CGSize::new(1.0, 1.0)),
                &config,
            )
        };
        unsafe {
            web.setCustomUserAgent(Some(&ns(crate::google_import::SAFARI_USER_AGENT)));
            web.setNavigationDelegate(Some(ProtocolObject::from_ref(&*delegate)));
        }

        let seeded: Vec<Retained<NSHTTPCookie>> = cookies.iter().filter_map(http_cookie).collect();
        let list = NSArray::from_retained_slice(&seeded);
        let weak_web = web.clone();
        let load = RcBlock::new(move || {
            let page = sync_page();
            if !crate::google_import::google_import_url_allowed(&page) {
                return;
            }
            if let Some(url) = NSURL::URLWithString(&ns(&page)) {
                unsafe {
                    let _ = weak_web.loadRequest(&NSURLRequest::requestWithURL(&url));
                }
            }
        });
        unsafe {
            store
                .httpCookieStore()
                .setCookies_completionHandler(&list, Some(&load));
        }

        let timeout_cb = on_message;
        let timeout_block = RcBlock::new(move |_t: NonNull<NSTimer>| {
            timeout_cb(json!({ "error": "The sync took too long." }).to_string());
        });
        let timeout = unsafe {
            NSTimer::scheduledTimerWithTimeInterval_repeats_block(
                RUN_LIMIT_S,
                false,
                &timeout_block,
            )
        };
        LIVE.with(|l| {
            *l.borrow_mut() = Some(Live {
                delegate,
                web,
                timeout,
            });
        });
    }

    /// Destroy the web view and WebKit's helper processes for it.
    pub fn teardown() {
        // Take it out first: a callback may arrive while the web view is going away.
        let Some(Live {
            delegate,
            web,
            timeout,
        }) = LIVE.with(|l| l.borrow_mut().take())
        else {
            return;
        };
        timeout.invalidate();
        let config = unsafe { web.configuration() };
        #[allow(deprecated)]
        let pool = unsafe { config.processPool() };
        let store = unsafe { config.websiteDataStore() };
        unsafe {
            web.stopLoading();
            let c = config.userContentController();
            c.removeScriptMessageHandlerForName(&ns(HANDLER));
            c.removeAllUserScripts();
            web.setNavigationDelegate(None);
        }
        drop(delegate);
        let pool_sel = sel!(_terminateAllWebContentProcesses);
        if pool.class().responds_to(pool_sel) {
            let _: () = unsafe { msg_send![&*pool, _terminateAllWebContentProcesses] };
        }
        let net_sel = sel!(_terminateNetworkProcess);
        if store.class().responds_to(net_sel) {
            let _: () = unsafe { msg_send![&*store, _terminateNetworkProcess] };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cookie(name: &str, domain: &str) -> Cookie {
        Cookie {
            name: name.into(),
            value: "v".into(),
            domain: domain.into(),
            path: "/".into(),
            expires: None,
            secure: true,
        }
    }

    #[test]
    fn only_sign_in_cookies_of_google_and_youtube_are_kept() {
        let packed = pack(vec![
            cookie("SAPISID", ".youtube.com"),
            cookie("__Secure-3PAPISID", ".google.com"),
            cookie("SID", "accounts.google.com"),
            cookie("PREF", ".youtube.com"),
            cookie("SAPISID", ".evil.com"),
            cookie("SAPISID", "youtube.com.evil.com"),
            cookie("SID", "notgoogle.com"),
        ])
        .expect("has a sign-in");
        let kept = unpack(&packed);
        let names: Vec<_> = kept
            .iter()
            .map(|c| (c.name.as_str(), c.domain.as_str()))
            .collect();
        assert_eq!(
            names,
            [
                ("SAPISID", ".youtube.com"),
                ("__Secure-3PAPISID", ".google.com"),
                ("SID", "accounts.google.com")
            ]
        );
    }

    #[test]
    fn no_sign_in_means_nothing_is_saved() {
        assert!(pack(vec![cookie("SID", ".youtube.com")]).is_none());
        assert!(pack(vec![]).is_none());
        assert!(unpack("not json").is_empty());
    }

    #[test]
    fn a_changed_item_cannot_send_cookies_elsewhere() {
        let tampered = serde_json::to_string(&[
            cookie("SAPISID", ".youtube.com"),
            cookie("SAPISID", ".attacker.io"),
        ])
        .expect("json");
        let kept = unpack(&tampered);
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].domain, ".youtube.com");
    }

    #[test]
    fn the_file_store_keeps_one_session_per_profile() {
        let dir = std::env::temp_dir().join(format!("mica-ytsync-{}", std::process::id()));
        let s = FileStore(dir.clone());
        assert_eq!(s.get("a").expect("get"), None);
        s.put("a", "one").expect("put");
        s.put("b", "two").expect("put");
        assert_eq!(s.get("a").expect("get").as_deref(), Some("one"));
        s.delete("a").expect("delete");
        s.delete("a").expect("deleting twice is fine");
        assert_eq!(s.get("a").expect("get"), None);
        assert_eq!(s.get("b").expect("get").as_deref(), Some("two"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn the_keychain_account_names_the_profile() {
        assert_eq!(account("p0123456789ab"), "profile-p0123456789ab");
        assert_ne!(account("main"), account("p0123456789ab"));
    }

    #[test]
    fn gates_follow_the_rules() {
        let ok = Gates {
            enabled: true,
            ..Gates::default()
        };
        assert_eq!(blocked_by(ok), None);
        assert!(blocked_by(Gates::default()).is_some());
        for g in [
            Gates {
                incognito: true,
                ..ok
            },
            Gates { locked: true, ..ok },
            Gates {
                running: true,
                ..ok
            },
            Gates {
                import_open: true,
                ..ok
            },
            Gates {
                expired: true,
                ..ok
            },
            Gates {
                test_copy_blocked: true,
                ..ok
            },
        ] {
            assert!(blocked_by(g).is_some(), "{g:?}");
        }
    }

    #[test]
    fn script_args_carry_known_ids_and_the_newest_time() {
        let a = script_args(&[("a".into(), 5), ("b".into(), 9)], false);
        assert_eq!(a["known"], json!(["a", "b"]));
        assert_eq!(a["newest_ms"], 9);
        assert_eq!(a["had_history"], true);
        assert_eq!(script_args(&[], false)["had_history"], false);
        assert_eq!(script_args(&[], true)["home_only"], true);
    }

    #[test]
    fn last_synced_reads_plainly() {
        let now = 10_000_000_000;
        assert_eq!(ago(now, now as u64 - 5_000), "just now");
        assert_eq!(ago(now, now as u64 - 60_000), "1 minute ago");
        assert_eq!(ago(now, now as u64 - 5 * 60_000), "5 minutes ago");
        assert_eq!(ago(now, now as u64 - 7_200_000), "2 hours ago");
        assert_eq!(ago(now, now as u64 - 3 * 86_400_000), "3 days ago");
        assert_eq!(ago(now, now as u64 + 9), "just now");
    }

    #[test]
    fn script_messages_are_told_apart() {
        assert_eq!(classify(&json!({"signed_out": true})), Event::SignedOut);
        assert_eq!(classify(&json!({"error": "x"})), Event::Failed("x".into()));
        assert_eq!(
            classify(&json!({"batch": true})),
            Event::Batch { last: false }
        );
        assert_eq!(
            classify(&json!({"batch": true, "last": true})),
            Event::Batch { last: true }
        );
        assert_eq!(classify(&json!({"progress": "x"})), Event::Other);
    }

    #[test]
    fn a_synced_part_is_saved_and_a_second_copy_adds_nothing() {
        let dir = std::env::temp_dir().join(format!("mica-ytsync-db-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("dir");
        let s = mica_store::Store::open(&dir.join("mica.db")).expect("store");
        let part = json!({
            "batch": true,
            "channels": [{"id": format!("UC{}", "a".repeat(22)), "title": "Chan", "handle": "", "avatar_url": ""}],
            "history": [{"video_id": "abcdefghijk", "title": "A video", "channel_id": "", "channel_title": "Chan",
                         "watched_at_ms": 1_700_000_000_000_i64, "is_short": false}],
            "watch_later": [],
        })
        .to_string();
        let first = save_part(&s, &part).expect("saved");
        assert_eq!((first.subs, first.history), (1, 1));
        let again = save_part(&s, &part).expect("saved");
        assert_eq!(again.total(), 0, "nothing new the second time");
        let recent = recent_history(&s);
        assert_eq!(recent, vec![("abcdefghijk".to_owned(), 1_700_000_000_000)]);
        assert!(save_part(&s, "not json").is_err());
        drop(s);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn the_live_feed_and_its_chips_are_saved_for_home() {
        let dir = std::env::temp_dir().join(format!("mica-ytsync-live-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("dir");
        let s = mica_store::Store::open(&dir.join("mica.db")).expect("store");
        let v = |id: &str| json!({"id": id, "title": "T", "channel_title": "C", "duration_s": 60});
        let part = json!({
            "batch": true,
            "live_home": [v("aaaaaaaaaaa"), v("bbbbbbbbbbb")],
            "live_chips": [{"label": "Minecraft", "videos": [v("ccccccccccc")]}],
        })
        .to_string();
        let saved = save_part(&s, &part).expect("saved");
        assert_eq!(saved.live, 3);
        assert_eq!(
            s.page_get(LIVE_HOME)
                .expect("get")
                .expect("page")
                .items
                .len(),
            2
        );
        let labels = s.page_get(LIVE_CHIPS).expect("get").expect("page");
        assert_eq!(labels.items[0].title, "Minecraft");
        let chip = s.page_get(&live_chip_key(0)).expect("get").expect("page");
        assert_eq!(chip.items.len(), 1);
        drop(s);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn the_script_reads_only_what_is_new() {
        let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/resources/import");
        let Ok(node) = std::process::Command::new("node").arg("--version").output() else {
            eprintln!("node is not installed: skipping the fixture test");
            return;
        };
        assert!(node.status.success());
        let out = std::process::Command::new("node")
            .arg(format!("{dir}/sync_test.js"))
            .arg(format!("{dir}/extract.js"))
            .output()
            .expect("run node");
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
}
