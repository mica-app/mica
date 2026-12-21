//! Caption translation on this Mac, with Apple's Translation framework (macOS 26 and later:
//! its `TranslationSession` can be made without SwiftUI from that version on). Text never
//! leaves the Mac, and Mica never starts a language download: a pair that is not installed
//! only gets an alert that says Apple has to download it.
//!
//! The lines on screen go through [`shown`], which swaps in the translation when it is
//! known. [`ahead`] translates the lines a little ahead of the playhead, a batch at a
//! time; a line nobody translated yet (a track the stream itself carries) is asked for
//! alone and shows in its own language until the answer comes. Answers are kept per video.
//! Without the Swift library (an older SDK, as on CI) or on an older macOS, `supported()` is
//! false and the menu item is not there.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::ffi::{CStr, CString};
#[cfg(mica_translate)]
use std::ffi::{c_char, c_void};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use mica_yt::timedtext::Cue;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::*;
use objc2_foundation::*;

/// Lines asked for in one go.
const BATCH: usize = 16;
/// How far ahead of the playhead lines are translated.
const AHEAD_MS: u32 = 45_000;
/// Videos whose translations are kept.
const KEEP: usize = 4;
const TR_TAG: isize = 9_100;

// MARK: the Swift library

// Without the Swift library only `Unsupported` is ever made.
#[cfg_attr(not(mica_translate), allow(dead_code))]
#[derive(Clone, Copy, PartialEq, Debug)]
enum Status {
    Ready,
    NeedsDownload,
    Unsupported,
}

#[cfg(mica_translate)]
mod ffi {
    use std::ffi::{c_char, c_void};
    pub type OnText = extern "C" fn(*mut c_void, i32, *const c_char);
    unsafe extern "C" {
        pub fn mica_translate_supported() -> i32;
        pub fn mica_translate_status(from: *const c_char, to: *const c_char) -> i32;
        pub fn mica_translate_open(from: *const c_char, to: *const c_char) -> *mut c_void;
        pub fn mica_translate_batch(
            h: *mut c_void,
            n: i32,
            texts: *const *const c_char,
            cb: OnText,
            ctx: *mut c_void,
        ) -> i32;
        pub fn mica_translate_close(h: *mut c_void);
    }
}

pub(crate) fn supported() -> bool {
    #[cfg(mica_translate)]
    {
        use std::sync::OnceLock;
        static YES: OnceLock<bool> = OnceLock::new();
        // SAFETY: plain call, no arguments.
        *YES.get_or_init(|| unsafe { ffi::mica_translate_supported() == 1 })
    }
    #[cfg(not(mica_translate))]
    false
}

/// Blocking: ask the system whether `from` to `to` is installed.
fn status(from: &str, to: &str) -> Status {
    #[cfg(mica_translate)]
    {
        let (Ok(a), Ok(b)) = (CString::new(from), CString::new(to)) else {
            return Status::Unsupported;
        };
        // SAFETY: both are C strings.
        match unsafe { ffi::mica_translate_status(a.as_ptr(), b.as_ptr()) } {
            0 => Status::Ready,
            1 => Status::NeedsDownload,
            _ => Status::Unsupported,
        }
    }
    #[cfg(not(mica_translate))]
    {
        let _: (&str, &str, &CStr) = (from, to, c"");
        let _ = CString::new("");
        Status::Unsupported
    }
}

/// An open session for an installed pair. One batch at a time.
struct Session {
    #[cfg(mica_translate)]
    h: *mut c_void,
    busy: Mutex<()>,
}

// SAFETY: the Swift side takes calls from any thread; `busy` lets one batch run at a time.
unsafe impl Send for Session {}
unsafe impl Sync for Session {}

#[cfg(mica_translate)]
extern "C" fn collect(ctx: *mut c_void, i: i32, text: *const c_char) {
    if ctx.is_null() || text.is_null() || i < 0 {
        return;
    }
    // SAFETY: `ctx` is the `Vec` of `Session::translate`, alive for the whole call; Swift
    // passes a NUL-terminated string valid for the call.
    let (out, text) = unsafe {
        (
            &mut *ctx.cast::<Vec<(usize, String)>>(),
            CStr::from_ptr(text),
        )
    };
    out.push((i as usize, text.to_string_lossy().into_owned()));
}

impl Session {
    fn open(from: &str, to: &str) -> Option<Session> {
        #[cfg(mica_translate)]
        {
            let (a, b) = (CString::new(from).ok()?, CString::new(to).ok()?);
            // SAFETY: both are C strings. Swift checks again that the pair is installed.
            let h = unsafe { ffi::mica_translate_open(a.as_ptr(), b.as_ptr()) };
            (!h.is_null()).then_some(Session {
                h,
                busy: Mutex::new(()),
            })
        }
        #[cfg(not(mica_translate))]
        {
            let _ = (from, to);
            None
        }
    }

    /// Blocking: (index, translation) for the texts that came back.
    fn translate(&self, texts: &[String]) -> Vec<(usize, String)> {
        #[cfg(mica_translate)]
        {
            let c: Vec<CString> = texts
                .iter()
                .map(|t| CString::new(t.replace('\0', " ")).unwrap_or_default())
                .collect();
            let ptrs: Vec<*const c_char> = c.iter().map(|s| s.as_ptr()).collect();
            let mut out: Vec<(usize, String)> = Vec::new();
            let n = i32::try_from(ptrs.len()).unwrap_or(0);
            let _one = self
                .busy
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            // SAFETY: `ptrs` holds `n` valid C strings and `out` outlives the call.
            unsafe {
                ffi::mica_translate_batch(
                    self.h,
                    n,
                    ptrs.as_ptr(),
                    collect,
                    (&raw mut out).cast::<c_void>(),
                );
            }
            out
        }
        #[cfg(not(mica_translate))]
        {
            let _ = (texts, &self.busy);
            Vec::new()
        }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        #[cfg(mica_translate)]
        // SAFETY: closed once, here.
        unsafe {
            ffi::mica_translate_close(self.h);
        }
    }
}

// MARK: state

struct Run {
    id: String,
    to: String,
    session: Arc<Session>,
}

struct Kept {
    id: String,
    to: String,
    lines: HashMap<String, String>,
}

thread_local! {
    static RUN: RefCell<Option<Run>> = const { RefCell::new(None) };
    static KEPT: RefCell<Vec<Kept>> = const { RefCell::new(Vec::new()) };
    /// Lines being translated right now.
    static PENDING: RefCell<HashSet<String>> = RefCell::new(HashSet::new());
    /// The line last given to `shown`, to draw again when its translation arrives.
    static LAST: RefCell<String> = const { RefCell::new(String::new()) };
    static BATCH_BUSY: Cell<bool> = const { Cell::new(false) };
    static LAST_BATCH: Cell<Option<Instant>> = const { Cell::new(None) };
    /// Bumped on every start and stop, so a late answer is dropped.
    static EPOCH: Cell<u32> = const { Cell::new(0) };
    static TARGET: RefCell<Option<Retained<TrTarget>>> = const { RefCell::new(None) };
}

pub(crate) fn active() -> bool {
    RUN.with_borrow(Option::is_some)
}

/// "en-US" and "en_US" are "en"; "zh-Hans-CN" is "zh-Hans" (language and script).
fn language_id(id: &str) -> String {
    let mut parts = id.split(['-', '_']);
    let mut out = parts.next().unwrap_or("").to_lowercase();
    if let Some(script) = parts.next().filter(|s| s.len() == 4) {
        out.push('-');
        out.push_str(&script[..1].to_uppercase());
        out.push_str(&script[1..].to_lowercase());
    }
    out
}

fn base(id: &str) -> String {
    language_id(id).split('-').next().unwrap_or("").to_owned()
}

/// The person's own language: the first of the system's preferred languages.
fn target_language() -> String {
    #[cfg(feature = "test-hooks")]
    if let Ok(l) = std::env::var("MICA_TEST_TR_TO") {
        return l;
    }
    NSLocale::preferredLanguages()
        .iter()
        .next()
        .map_or_else(|| "en".to_owned(), |l| language_id(&l.to_string()))
}

fn language_name(id: &str) -> String {
    let n = NSLocale::currentLocale()
        .localizedStringForLocaleIdentifier(&NSString::from_str(id))
        .to_string();
    n.split(" (").next().unwrap_or(&n).to_owned()
}

// MARK: translating

fn cache_of<R>(id: &str, to: &str, f: impl FnOnce(&mut HashMap<String, String>) -> R) -> R {
    KEPT.with_borrow_mut(|k| {
        let i = match k.iter().position(|e| e.id == id && e.to == to) {
            Some(i) => i,
            None => {
                if k.len() >= KEEP {
                    k.remove(0);
                }
                k.push(Kept {
                    id: id.to_owned(),
                    to: to.to_owned(),
                    lines: HashMap::new(),
                });
                k.len() - 1
            }
        };
        f(&mut k[i].lines)
    })
}

/// What to show for `text` out of `known`: the whole text if it was translated, else its
/// lines when every one was. `None` while something is missing.
fn lookup(text: &str, known: &HashMap<String, String>) -> Option<String> {
    if let Some(t) = known.get(text) {
        return Some(t.clone());
    }
    let lines: Vec<&str> = text.lines().collect();
    if lines.len() < 2 {
        return None;
    }
    let parts: Option<Vec<&str>> = lines
        .iter()
        .map(|l| known.get(*l).map(String::as_str))
        .collect();
    parts.map(|p| p.join("\n"))
}

/// The lines of `cues` that start within [`AHEAD_MS`] after `t_ms` (and a second before it)
/// and are not known or on their way, at most `max`.
fn wanted(cues: &[Cue], t_ms: u32, max: usize, skip: impl Fn(&str) -> bool) -> Vec<String> {
    let from = cues.partition_point(|c| c.start_ms < t_ms.saturating_sub(1_000));
    let mut out: Vec<String> = Vec::new();
    for c in &cues[from..] {
        if c.start_ms > t_ms.saturating_add(AHEAD_MS) || out.len() >= max {
            break;
        }
        if !c.text.trim().is_empty() && !skip(&c.text) && !out.contains(&c.text) {
            out.push(c.text.clone());
        }
    }
    out
}

/// The text to draw for `text`: its translation when translating is on and it is known,
/// else `text` itself (and, with translating on, a request for it).
pub(crate) fn shown(text: String) -> String {
    if text.is_empty() || !active() {
        return text;
    }
    LAST.set(text.clone());
    let Some((id, to)) = RUN.with_borrow(|r| r.as_ref().map(|r| (r.id.clone(), r.to.clone())))
    else {
        return text;
    };
    match cache_of(&id, &to, |k| lookup(&text, k)) {
        Some(t) => t,
        None => {
            request(vec![text.clone()]);
            text
        }
    }
}

fn request(texts: Vec<String>) {
    let Some((id, to, session)) = RUN.with_borrow(|r| {
        r.as_ref()
            .map(|r| (r.id.clone(), r.to.clone(), r.session.clone()))
    }) else {
        return;
    };
    let texts: Vec<String> = PENDING.with_borrow_mut(|p| {
        texts
            .into_iter()
            .filter(|t| p.insert(t.clone()))
            .collect::<Vec<_>>()
    });
    if texts.is_empty() {
        return;
    }
    let epoch = EPOCH.get();
    let batch = texts.len() > 1;
    if batch {
        BATCH_BUSY.set(true);
    }
    crate::runtime().spawn_blocking(move || {
        let asked: Vec<String> = texts.iter().map(|t| t.replace('\n', " ")).collect();
        #[cfg(feature = "test-hooks")]
        let t0 = Instant::now();
        let got = session.translate(&asked);
        #[cfg(feature = "test-hooks")]
        eprintln!(
            "translate: {} lines in {} ms",
            asked.len(),
            t0.elapsed().as_millis()
        );
        crate::on_main(move |_| done(epoch, &id, &to, &texts, got, batch));
    });
}

fn done(epoch: u32, id: &str, to: &str, asked: &[String], got: Vec<(usize, String)>, batch: bool) {
    if batch {
        BATCH_BUSY.set(false);
    }
    PENDING.with_borrow_mut(|p| asked.iter().for_each(|t| _ = p.remove(t)));
    if EPOCH.get() != epoch {
        return;
    }
    let failed = got.is_empty();
    cache_of(id, to, |k| {
        let mut back: HashMap<usize, String> = got.into_iter().collect();
        for (i, t) in asked.iter().enumerate() {
            // A line that did not come back stays as it is; it is not asked for again.
            k.insert(t.clone(), back.remove(&i).unwrap_or_else(|| t.clone()));
        }
    });
    if failed {
        stop();
        crate::captions_yt::notice("Mica could not translate these captions");
        return;
    }
    let last = LAST.with_borrow(Clone::clone);
    if !last.is_empty() {
        crate::captions::set_text(last);
    }
}

/// Called with the lines on screen about every 100 ms: translate the next ones, a batch at
/// a time, no faster than once a second.
pub(crate) fn ahead(cues: &[Cue], t_ms: u32) {
    if !active()
        || BATCH_BUSY.get()
        || LAST_BATCH
            .get()
            .is_some_and(|t| t.elapsed() < Duration::from_secs(1))
    {
        return;
    }
    let Some((id, to)) = RUN.with_borrow(|r| r.as_ref().map(|r| (r.id.clone(), r.to.clone())))
    else {
        return;
    };
    let pending = PENDING.with_borrow(Clone::clone);
    let texts = cache_of(&id, &to, |k| {
        wanted(cues, t_ms, BATCH, |t| {
            k.contains_key(t) || pending.contains(t)
        })
    });
    if texts.len() > 1 {
        LAST_BATCH.set(Some(Instant::now()));
        request(texts);
    } else if let Some(t) = texts.into_iter().next() {
        // One line left: asked for alone it is not a batch, so the next tick may ask again.
        request(vec![t]);
    }
}

// MARK: start and stop

/// Translating off; the lines on screen go back to their own language.
pub(crate) fn stop() {
    EPOCH.set(EPOCH.get().wrapping_add(1));
    BATCH_BUSY.set(false);
    PENDING.take();
    LAST_BATCH.take();
    if RUN.take().is_some() {
        let last = LAST.take();
        crate::captions::set_text(last);
        crate::playback::show_captions();
    }
}

/// Leaving the video (the translations stay for a few videos).
pub(crate) fn clear() {
    stop();
    LAST.take();
}

/// The menu item: on, or off again.
pub(crate) fn toggle() {
    if active() {
        stop();
    } else {
        start();
    }
}

fn start() {
    let Some(id) = crate::playback::video_id() else {
        return;
    };
    let Some(from) = crate::captions_yt::shown_language()
        .or_else(crate::playback::caption_language)
        .map(|l| language_id(&l))
    else {
        crate::captions_yt::notice("Turn captions on first, then translate them");
        return;
    };
    let to = target_language();
    if base(&from) == base(&to) {
        crate::captions_yt::notice(&format!(
            "The captions are already in {}",
            language_name(&to)
        ));
        return;
    }
    let epoch = EPOCH.get().wrapping_add(1);
    EPOCH.set(epoch);
    crate::runtime().spawn_blocking(move || {
        let st = status(&from, &to);
        let session = (st == Status::Ready)
            .then(|| Session::open(&from, &to))
            .flatten();
        crate::on_main(move |d| {
            if EPOCH.get() != epoch || crate::playback::video_id().as_deref() != Some(&id) {
                return;
            }
            match (st, session) {
                (Status::Ready, Some(s)) => {
                    RUN.set(Some(Run {
                        id,
                        to,
                        session: Arc::new(s),
                    }));
                    crate::playback::show_captions();
                    let last = LAST.with_borrow(Clone::clone);
                    crate::captions::set_text(last);
                }
                (Status::NeedsDownload, _) => tell_download(d.mtm(), &from, &to),
                _ => crate::captions_yt::notice(&format!(
                    "This Mac cannot translate {} to {}",
                    language_name(&from),
                    language_name(&to)
                )),
            }
        });
    });
}

/// Say that Apple has to download the languages. There is nothing to press that starts the
/// download: Mica never does that. In test copies nothing is shown.
fn tell_download(mtm: MainThreadMarker, from: &str, to: &str) {
    let (a, b) = (language_name(from), language_name(to));
    #[cfg(feature = "test-hooks")]
    if std::env::var_os("MICA_TEST_TR_ASK").is_some() {
        eprintln!("mica: translation {a} to {b} needs a download from Apple");
        return;
    }
    let alert = NSAlert::new(mtm);
    alert.setMessageText(&NSString::from_str(&format!(
        "Translating {a} to {b} needs a download from Apple"
    )));
    alert.setInformativeText(&NSString::from_str(
        "Translation runs on this Mac with language files that macOS downloads and keeps. Mica never starts that download. To add them, open System Settings, General, Language & Region, Translation Languages, then choose Translate again.",
    ));
    alert.addButtonWithTitle(&NSString::from_str("OK"));
    crate::settings::profiles_card::run_alert(&alert);
}

// MARK: the menu

define_class!(
    /// Target of "Translate to <language>".
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "MicaTranslateCaptions"]
    struct TrTarget;

    unsafe impl NSObjectProtocol for TrTarget {}

    impl TrTarget {
        #[unsafe(method(translateCaptions:))]
        fn translate_captions(&self, _item: Option<&AnyObject>) {
            crate::guard(|| {
                toggle();
                crate::playback::show_captions();
            })
        }
    }
);

fn item_title() -> String {
    format!("Translate to {}", language_name(&target_language()))
}

/// Under the caption tracks: "Translate to <language>". Only on a Mac that can do it.
pub(crate) fn extend_menu(pop: &NSPopUpButton, mtm: MainThreadMarker) {
    if !supported() {
        return;
    }
    let Some(menu) = pop.menu() else { return };
    let target = TARGET.with_borrow_mut(|t| {
        t.get_or_insert_with(|| {
            // SAFETY: `init` on a freshly allocated object.
            unsafe { msg_send![TrTarget::alloc(mtm), init] }
        })
        .clone()
    });
    menu.addItem(&NSMenuItem::separatorItem(mtm));
    // SAFETY: the target is kept in TARGET; the selector exists on it.
    let it = unsafe {
        NSMenuItem::initWithTitle_action_keyEquivalent(
            NSMenuItem::alloc(mtm),
            &NSString::from_str(&item_title()),
            Some(sel!(translateCaptions:)),
            ns_string!(""),
        )
    };
    // SAFETY: as above.
    unsafe { it.setTarget(Some(&target)) };
    it.setTag(TR_TAG);
    it.setToolTip(Some(&NSString::from_str(
        "Translated on this Mac, with Apple's languages. Nothing is sent anywhere.",
    )));
    it.setState(if active() {
        NSControlStateValueOn
    } else {
        NSControlStateValueOff
    });
    menu.addItem(&it);
}

/// The item's check mark follows the state.
pub(crate) fn sync_item(pop: &NSPopUpButton) {
    if let Some(it) = pop.menu().and_then(|m| m.itemWithTag(TR_TAG)) {
        it.setState(if active() {
            NSControlStateValueOn
        } else {
            NSControlStateValueOff
        });
    }
}

/// Test-window steps: `trtoggle` (the menu item) and `trstate`.
#[cfg(feature = "test-hooks")]
pub(crate) fn test_step(step: &str) {
    if step == "trtoggle" {
        toggle();
    } else if step == "trstate" {
        eprintln!(
            "translate: active={} supported={} kept={}",
            active(),
            supported(),
            KEPT.with_borrow(|k| k.iter().map(|e| e.lines.len()).sum::<usize>())
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cue(start_ms: u32, text: &str) -> Cue {
        Cue {
            start_ms,
            end_ms: start_ms + 2_000,
            text: text.into(),
        }
    }

    #[test]
    fn languages_keep_their_script_but_lose_their_region() {
        assert_eq!(language_id("en-US"), "en");
        assert_eq!(language_id("en_GB"), "en");
        assert_eq!(language_id("zh-Hans-CN"), "zh-Hans");
        assert_eq!(language_id("ZH_hant"), "zh-Hant");
        assert_eq!(base("zh-Hans"), "zh");
        assert_eq!(base("ja"), "ja");
    }

    #[test]
    fn only_lines_in_the_window_that_are_not_known_are_asked_for() {
        let cues: Vec<Cue> = (0..100)
            .map(|i| cue(i * 3_000, &format!("line {i}")))
            .collect();
        // At 30 s: from 29 s to 75 s, lines 10 to 25.
        let w = wanted(&cues, 30_000, 100, |_| false);
        assert_eq!(w.first().map(String::as_str), Some("line 10"));
        assert_eq!(w.last().map(String::as_str), Some("line 25"));
        let w = wanted(&cues, 30_000, 3, |t| t == "line 11");
        assert_eq!(w, ["line 10", "line 12", "line 13"]);
        assert!(wanted(&cues, 30_000, 100, |_| true).is_empty());
    }

    #[test]
    fn a_repeated_line_is_asked_for_once_and_blank_ones_not_at_all() {
        let cues = [cue(0, "Hi"), cue(500, "  "), cue(1_000, "Hi")];
        assert_eq!(wanted(&cues, 0, 10, |_| false), ["Hi"]);
    }

    #[test]
    fn two_lines_show_translated_when_each_is_known() {
        let mut k = HashMap::new();
        k.insert("a\nb".to_owned(), "AB".to_owned());
        k.insert("c".to_owned(), "C".to_owned());
        k.insert("d".to_owned(), "D".to_owned());
        assert_eq!(lookup("a\nb", &k).as_deref(), Some("AB"));
        assert_eq!(lookup("c\nd", &k).as_deref(), Some("C\nD"));
        assert_eq!(lookup("c\nx", &k), None);
        assert_eq!(lookup("x", &k), None);
    }

    #[test]
    fn nothing_is_shown_translated_when_translating_is_off() {
        assert_eq!(shown("Hello".into()), "Hello");
        assert!(!active());
    }
}
