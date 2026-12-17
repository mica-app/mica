//! Settings > Privacy > "Bring your YouTube data": what to download from Google Takeout, a
//! button that opens it, a button to choose the file, and then (before anything is written) a
//! summary with a tick for each part. Mica never signs in to Google. Reading, counting and
//! writing run off the main thread, with progress and Cancel; the card shows them while it is
//! on screen and a toast says how it ended when it is not.

use std::cell::RefCell;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use mica_store::takeout::{self, Added, Parts, Summary};
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::*;
use objc2_foundation::*;

use crate::guard;
use crate::state;
use crate::theme::pal;
use crate::ui::{FlipView, flip, label, pill_button, rect, wrapping};

const PAD: f64 = 24.0;
const TAKEOUT_URL: &str = "https://takeout.google.com/";

const INTRO: &str = "Mica never signs in to Google. You download your own data from Google and give Mica the file. It is read on this Mac and stays on this Mac.";
const STEPS: &str = "1. Open Google Takeout and sign in.\n2. Tick only YouTube and YouTube Music, and keep history, subscriptions and playlists.\n3. Make the export as a .zip file and download it when Google says it is ready.\n4. Choose that file here. Mica shows what is in it before it adds anything.";

#[derive(Clone, Default)]
struct Status {
    text: String,
    /// 0 to 1 while writing; `None` while only reading.
    fraction: Option<f64>,
    busy: bool,
}

struct Widgets {
    status: Retained<objc2_app_kit::NSTextField>,
    track: Retained<FlipView>,
    fill: Retained<FlipView>,
    cancel: Retained<NSButton>,
    choose: Retained<NSButton>,
    width: f64,
}

thread_local! {
    static TARGET: RefCell<Option<Retained<Target>>> = const { RefCell::new(None) };
    static STATUS: RefCell<Status> = RefCell::new(Status::default());
    static WIDGETS: RefCell<Option<Widgets>> = const { RefCell::new(None) };
}

static CANCEL: AtomicBool = AtomicBool::new(false);

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "MicaImportTarget"]
    pub struct Target;

    impl Target {
        #[unsafe(method(openTakeout:))]
        fn open_takeout(&self, _s: Option<&AnyObject>) {
            guard(|| {
                let ok = NSURL::URLWithString(&NSString::from_str(TAKEOUT_URL))
                    .is_some_and(|u| NSWorkspace::sharedWorkspace().openURL(&u));
                if !ok {
                    crate::with_app(|d| d.toast("Couldn't open the browser."));
                }
            })
        }

        #[unsafe(method(chooseTakeout:))]
        fn choose_takeout(&self, _s: Option<&AnyObject>) {
            guard(|| choose(self.mtm()))
        }

        #[unsafe(method(cancelImport:))]
        fn cancel_import(&self, _s: Option<&AnyObject>) {
            guard(|| {
                CANCEL.store(true, Ordering::Relaxed);
                set_status("Stopping…", None, true);
            })
        }
    }
);

fn target(mtm: MainThreadMarker) -> Retained<Target> {
    TARGET.with_borrow_mut(|t| {
        t.get_or_insert_with(|| {
            // SAFETY: `init` on a freshly allocated object of this class.
            unsafe { msg_send![Target::alloc(mtm), init] }
        })
        .clone()
    })
}

/// The card and its height.
pub(crate) fn build(mtm: MainThreadMarker, w: f64) -> (Retained<FlipView>, f64) {
    let p = pal();
    let t = target(mtm);
    let me: Option<&AnyObject> = Some(t.as_ref());
    let card = flip(mtm, None, 0.0);
    crate::ui::searchbar::glass_layer(&card, 22.0);
    let title = label(mtm, "Bring your YouTube data", 20.0, true, p.ink);
    title.setFrame(rect(PAD, 22.0, w - 2.0 * PAD, 26.0));
    card.addSubview(&title);
    let mut y = 58.0;
    for (text, ink) in [(INTRO, p.mute), (STEPS, p.ink)] {
        let l = wrapping(mtm, text, 14.0, false, ink, 0);
        l.setPreferredMaxLayoutWidth(w - 2.0 * PAD);
        let h = l.intrinsicContentSize().height.ceil().max(20.0);
        l.setFrame(rect(PAD, y, w - 2.0 * PAD, h));
        card.addSubview(&l);
        y += h + 14.0;
    }
    let open = pill_button(mtm, "Open Google Takeout", me, sel!(openTakeout:), false);
    open.setFrame(rect(PAD, y, 190.0, 36.0));
    open.setAccessibilityLabel(Some(ns_string!("Open Google Takeout in the browser")));
    card.addSubview(&open);
    let choose = pill_button(mtm, "Choose the file…", me, sel!(chooseTakeout:), true);
    choose.setFrame(rect(PAD + 202.0, y, 170.0, 36.0));
    card.addSubview(&choose);
    y += 36.0 + 14.0;
    let status = label(mtm, "", 13.0, false, p.mute);
    status.setFrame(rect(PAD, y, w - 2.0 * PAD - 90.0, 18.0));
    card.addSubview(&status);
    let cancel = crate::ui::text_button(mtm, "Cancel", me, sel!(cancelImport:));
    cancel.setFrame(rect(w - PAD - 80.0, y - 4.0, 80.0, 26.0));
    cancel.setAttributedTitle(&crate::ui::attributed("Cancel", 14.0, true, p.ink));
    card.addSubview(&cancel);
    y += 26.0;
    let track = flip(mtm, Some(p.soft), 3.0);
    track.setFrame(rect(PAD, y, w - 2.0 * PAD, 6.0));
    let fill = flip(mtm, Some(p.ink), 3.0);
    fill.setFrame(rect(0.0, 0.0, 0.0, 6.0));
    track.addSubview(&fill);
    card.addSubview(&track);
    y += 6.0 + 22.0;
    WIDGETS.with_borrow_mut(|wd| {
        *wd = Some(Widgets {
            status,
            track,
            fill,
            cancel,
            choose,
            width: w - 2.0 * PAD,
        })
    });
    paint();
    (card, y)
}

fn set_status(text: &str, fraction: Option<f64>, busy: bool) {
    STATUS.with_borrow_mut(|s| {
        *s = Status {
            text: text.to_owned(),
            fraction,
            busy,
        };
    });
    paint();
}

fn paint() {
    let s = STATUS.with_borrow(Clone::clone);
    WIDGETS.with_borrow(|w| {
        let Some(w) = w else { return };
        w.status.setStringValue(&NSString::from_str(&s.text));
        w.cancel.setHidden(!s.busy);
        w.choose.setAlphaValue(if s.busy { 0.5 } else { 1.0 });
        w.track.setHidden(!s.busy || s.fraction.is_none());
        let f = s.fraction.unwrap_or(0.0).clamp(0.0, 1.0);
        w.fill.setFrame(rect(0.0, 0.0, (w.width * f).round(), 6.0));
    });
}

fn plural(n: usize, one: &str, many: &str) -> String {
    let digits = n.to_string();
    let mut grouped = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            grouped.push(',');
        }
        grouped.push(c);
    }
    format!("{grouped} {}", if n == 1 { one } else { many })
}

/// "41,203 videos watched, 1,120 searches, 212 channels, 9 playlists".
fn lines(s: &Summary) -> Vec<(&'static str, String)> {
    let mut v = Vec::new();
    if s.watched > 0 {
        v.push((
            "history",
            plural(s.watched, "video watched", "videos watched"),
        ));
    }
    if s.searches > 0 {
        v.push(("searches", plural(s.searches, "search", "searches")));
    }
    if s.channels > 0 {
        v.push(("subscriptions", plural(s.channels, "channel", "channels")));
    }
    if s.playlists > 0 {
        v.push(("playlists", plural(s.playlists, "playlist", "playlists")));
    }
    v
}

/// The summary, with a tick for each part. `None` when the person says no.
fn ask(mtm: MainThreadMarker, s: &Summary, learn: bool) -> Option<Parts> {
    let rows = lines(s);
    let all = rows
        .iter()
        .map(|r| r.1.as_str())
        .collect::<Vec<_>>()
        .join(", ");
    #[cfg(feature = "test-hooks")]
    if std::env::var_os("MICA_TEST_WINDOW").is_some() {
        eprintln!("test: import summary {all}. Add them? answered yes");
        return Some(parts_of(
            &rows.iter().map(|r| r.0).collect::<Vec<_>>(),
            learn,
        ));
    }
    let a = NSAlert::new(mtm);
    a.setMessageText(&NSString::from_str(&format!("{all}. Add them?")));
    let mut extra = Vec::new();
    if s.music > 0 && learn {
        extra.push(format!(
            "{} of YouTube Music help Home learn what you like and do not show in History.",
            plural(s.music, "play", "plays")
        ));
    }
    if s.skipped > 0 {
        extra.push(format!(
            "{} (ads and removed videos) are left out.",
            plural(s.skipped, "entry", "entries")
        ));
    }
    if s.approx_dates > 0 {
        extra.push(format!(
            "{} had no date Mica could read and keep their place in the list.",
            plural(s.approx_dates, "video", "videos")
        ));
    }
    a.setInformativeText(&NSString::from_str(&extra.join(" ")));
    let boxes: Vec<(&'static str, Retained<NSButton>)> = rows
        .iter()
        .map(|(k, text)| {
            // SAFETY: a plain checkbox with no target.
            let b = unsafe {
                NSButton::checkboxWithTitle_target_action(
                    &NSString::from_str(text),
                    None,
                    None,
                    mtm,
                )
            };
            b.setState(NSControlStateValueOn);
            b.setFrame(rect(0.0, 0.0, 300.0, 22.0));
            (*k, b)
        })
        .collect();
    let view = NSStackView::new(mtm);
    view.setOrientation(NSUserInterfaceLayoutOrientation::Vertical);
    view.setAlignment(NSLayoutAttribute::Leading);
    for (_, b) in &boxes {
        view.addArrangedSubview(b);
    }
    view.setFrame(rect(0.0, 0.0, 320.0, 26.0 * boxes.len() as f64));
    a.setAccessoryView(Some(&view));
    a.addButtonWithTitle(&NSString::from_str("Add them"));
    a.addButtonWithTitle(&NSString::from_str("Cancel"));
    if a.runModal() != NSAlertFirstButtonReturn {
        return None;
    }
    let ticked: Vec<&str> = boxes
        .iter()
        .filter(|(_, b)| b.state() == NSControlStateValueOn)
        .map(|(k, _)| *k)
        .collect();
    Some(parts_of(&ticked, learn))
}

fn parts_of(ticked: &[&str], learn: bool) -> Parts {
    Parts {
        history: ticked.contains(&"history"),
        learn,
        searches: ticked.contains(&"searches"),
        subscriptions: ticked.contains(&"subscriptions"),
        playlists: ticked.contains(&"playlists"),
    }
}

fn tell(mtm: MainThreadMarker, title: &str, text: &str) {
    #[cfg(feature = "test-hooks")]
    if std::env::var_os("MICA_TEST_WINDOW").is_some() {
        eprintln!("test: import dialog {title:?} {text:?}");
        return;
    }
    crate::pages::tell(mtm, title, text);
}

/// Pick the file (a zip, a folder or one file) and import from it.
pub(crate) fn choose(mtm: MainThreadMarker) {
    #[cfg(feature = "test-hooks")]
    if let Some(p) = std::env::var_os("MICA_TEST_IMPORT_FILE")
        .filter(|_| std::env::var_os("MICA_TEST_WINDOW").is_some())
    {
        return start(mtm, PathBuf::from(p), Box::new(|_| {}));
    }
    let p = NSOpenPanel::openPanel(mtm);
    p.setCanChooseFiles(true);
    p.setCanChooseDirectories(true);
    p.setAllowsMultipleSelection(false);
    p.setMessage(Some(&NSString::from_str(
        "Choose the .zip from Google Takeout, the folder it unpacks to, or a file from it.",
    )));
    if p.runModal() != NSModalResponseOK {
        return;
    }
    if let Some(path) = p
        .URL()
        .and_then(|u| u.path())
        .map(|s| PathBuf::from(s.to_string()))
    {
        start(mtm, path, Box::new(|_| {}));
    }
}

/// Read, summarise, ask, write. `done` hears how many were added (`None`: nothing was).
pub(crate) fn start(
    mtm: MainThreadMarker,
    path: PathBuf,
    done: Box<dyn FnOnce(Option<Added>) + Send>,
) {
    if !state::may_remember() {
        tell(
            mtm,
            "Mica isn't remembering right now",
            "A private session or paused history is on, so nothing can be imported. Turn it off, then try again.",
        );
        return done(None);
    }
    if STATUS.with_borrow(|s| s.busy) {
        return done(None);
    }
    CANCEL.store(false, Ordering::Relaxed);
    set_status("Reading the file…", None, true);
    let learn = state::get::<mica_core::settings::HomeFollows>();
    let done = Arc::new(std::sync::Mutex::new(Some(done)));
    crate::runtime().spawn(async move {
        let p = path.clone();
        let scanned = tokio::task::spawn_blocking(move || takeout::scan(&p, &CANCEL)).await;
        crate::on_main(move |d| {
            let mtm = d.mtm();
            let finish = move |a: Option<Added>| {
                if let Some(f) = done.lock().ok().and_then(|mut g| g.take()) {
                    f(a);
                }
            };
            let summary = match scanned {
                Ok(Ok(s)) if !s.is_empty() => s,
                Ok(Ok(_)) => {
                    set_status("", None, false);
                    tell(
                        mtm,
                        "Nothing to add",
                        "That file has no videos, searches, channels or playlists.",
                    );
                    return finish(None);
                }
                Ok(Err(e)) => {
                    set_status("", None, false);
                    if !takeout::is_cancelled(&e) {
                        let msg = match e {
                            mica_store::StoreError::Import(m) => m,
                            _ => "Try another file.".into(),
                        };
                        tell(mtm, "Couldn't read that file", &msg);
                    }
                    return finish(None);
                }
                Err(_) => {
                    set_status("", None, false);
                    tell(mtm, "Couldn't read that file", "Try another file.");
                    return finish(None);
                }
            };
            set_status("", None, false);
            let Some(parts) = ask(mtm, &summary, learn) else {
                return finish(None);
            };
            let total = summary.total(&parts).max(1);
            if total == 1
                && !(parts.history || parts.searches || parts.subscriptions || parts.playlists)
            {
                return finish(None);
            }
            write(path, parts, total, finish);
        });
    });
}

fn write(
    path: PathBuf,
    parts: Parts,
    total: usize,
    finish: impl FnOnce(Option<Added>) + Send + 'static,
) {
    CANCEL.store(false, Ordering::Relaxed);
    set_status("Adding…", Some(0.0), true);
    let Some(store) = crate::startup::store().cloned() else {
        set_status("", None, false);
        return finish(None);
    };
    let finish = Arc::new(std::sync::Mutex::new(Some(finish)));
    let fin = finish;
    crate::runtime().spawn(async move {
        let last = std::sync::atomic::AtomicU64::new(0);
        let r = tokio::task::spawn_blocking(move || {
            takeout::import(&store, &path, parts, &CANCEL, &mut |done| {
                let now = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_or(0, |d| d.as_millis() as u64);
                if now.saturating_sub(last.load(Ordering::Relaxed)) < 100 && done < total {
                    return;
                }
                last.store(now, Ordering::Relaxed);
                let f = done as f64 / total as f64;
                crate::on_main(move |_| {
                    set_status(
                        &format!("Adding… {}%", (f * 100.0).floor() as u32),
                        Some(f),
                        true,
                    )
                });
            })
        })
        .await;
        crate::on_main(move |d| {
            set_status("", None, false);
            let (added, line) = match r {
                Ok(Ok(a)) => {
                    let n = a.watched + a.searches + a.channels + a.playlist_videos;
                    let line = if n == 0 && a.music == 0 {
                        "Nothing new: all of it was already here.".to_owned()
                    } else {
                        format!(
                            "Added {}",
                            [
                                (a.watched, "video watched", "videos watched"),
                                (a.searches, "search", "searches"),
                                (a.channels, "channel", "channels"),
                                (a.playlist_videos, "playlist video", "playlist videos"),
                            ]
                            .iter()
                            .filter(|x| x.0 > 0)
                            .map(|x| plural(x.0, x.1, x.2))
                            .collect::<Vec<_>>()
                            .join(", ")
                        )
                    };
                    (Some(a), line)
                }
                Ok(Err(e)) if takeout::is_cancelled(&e) => {
                    (None, "Stopped. What was added stays.".to_owned())
                }
                Ok(Err(mica_store::StoreError::Import(m))) => (None, m),
                _ => (
                    None,
                    "That file couldn't be imported. Try again.".to_owned(),
                ),
            };
            #[cfg(feature = "test-hooks")]
            eprintln!("test: import finished: {line} {added:?}");
            d.toast(&line);
            // What was added changes what Home knows: learn from it, then show it.
            crate::taste::rebuild(|d| d.home_taste_changed());
            d.reload_page();
            if let Some(f) = fin.lock().ok().and_then(|mut g| g.take()) {
                f(added);
            }
        });
    });
}
