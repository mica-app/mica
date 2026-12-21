//! Mica — the AppKit binary. See docs/technical-plan.md §3–4.

mod airplay;
mod appicon;
mod background;
mod captions;
mod captions_yt;
mod channel;
mod chat;
mod cinema;
mod corner;
mod customize;
mod data;
mod dearrow;
mod downloads;
mod feedsync;
mod fonts;
mod frametext;
mod gallery;
mod google_import;
mod handoff;
mod hires;
mod history;
mod home;
mod hover;
mod icons;
mod images;
#[allow(dead_code, unused_imports)] // test hooks are used only by the examples
mod intro;
mod keyhud;
mod keys;
mod launch;
mod links;
mod lockin;
mod lockpage;
mod macsub;
mod menus;
mod mousemon;
mod navprobe;
mod netwatch;
mod notify;
mod pages;
mod palette;
mod palette_logic;
mod picstore;
mod picture;
mod playback;
mod player;
mod playicons;
mod playlists;
mod preview;
mod profiles;
mod richtext;
mod searchfilter;
mod settings;
mod shorts;
#[allow(dead_code)] // the in-memory stub is for tests and examples
mod sink;
mod sleep;
mod soundtrack;
mod spaces;
mod speech;
mod sponsor;
mod spotlight;
mod startup;
mod state;
mod stats;
mod statsview;
mod stats_overlay;
mod system;
mod theme;
mod themestore;
mod transcript;
mod translate;
mod ui;
mod updater;
mod watch;
mod watched;
mod watchside;
mod webkit;
mod ytsync;
mod zoom;

use std::cell::OnceCell;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use dispatch2::DispatchQueue;
use mica_yt::Extractor;
use objc2::MainThreadMarker;
use objc2::rc::{Retained, autoreleasepool};
use objc2::runtime::ProtocolObject;
use objc2_app_kit::NSApplication;

/// Plan §3: two workers, two blocking threads, 256 KiB stacks.
fn runtime() -> &'static tokio::runtime::Runtime {
    static RT: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
    RT.get_or_init(|| {
        mica_core::runtime::build()
            .unwrap_or_else(|e| fatal(&format!("tokio runtime: {}", e.kind())))
    })
}

/// The one YouTube client; `None` if it could not be built (logged once).
fn yt() -> Option<&'static Extractor> {
    static YT: OnceLock<Option<Extractor>> = OnceLock::new();
    YT.get_or_init(|| {
        Extractor::new()
            .inspect_err(|e| {
                eprintln!(
                    "mica: YouTube client failed to start: {}",
                    data::err_kind(e)
                )
            })
            .ok()
    })
    .as_ref()
}

/// Plan §6: at most 6 image requests in flight.
fn thumb_permits() -> &'static tokio::sync::Semaphore {
    static SEM: OnceLock<tokio::sync::Semaphore> = OnceLock::new();
    SEM.get_or_init(|| tokio::sync::Semaphore::new(images::MAX_CONCURRENT))
}

fn fatal(msg: &str) -> ! {
    eprintln!("mica: fatal: {msg}");
    std::process::abort()
}

/// Run an Objective-C callback body. A panic must not unwind into AppKit frames (review
/// E-7): it is logged by file and line only, and the process aborts.
#[cfg_attr(feature = "test-hooks", track_caller)]
pub fn guard<R>(f: impl FnOnce() -> R) -> R {
    #[cfg(feature = "test-hooks")]
    let _slow = SlowCallback::start();
    // A macOS (Objective-C) exception cannot unwind through Rust: catch it here, write its
    // name and reason to the crash log, then stop as for a panic.
    match objc2::exception::catch(AssertUnwindSafe(|| catch_unwind(AssertUnwindSafe(f)))) {
        Ok(Ok(r)) => r,
        Ok(Err(_)) => fatal("panic in a callback"),
        Err(e) => {
            let what = e.map_or_else(|| "unknown".to_owned(), |e| format!("{e:?}"));
            let what: String = what.chars().take(400).collect();
            let at = std::panic::Location::caller();
            note_crash(&format!(
                "{}:{} macOS exception {what}",
                at.file(),
                at.line()
            ));
            fatal("macOS exception in a callback")
        }
    }
}

/// Test builds only: logs an outermost callback that held the main thread for more than
/// 12 ms, with the file and line of its `guard`.
#[cfg(feature = "test-hooks")]
struct SlowCallback(Option<(std::time::Instant, &'static std::panic::Location<'static>)>);

#[cfg(feature = "test-hooks")]
thread_local!(static GUARD_DEPTH: std::cell::Cell<u32> = const { std::cell::Cell::new(0) });

#[cfg(feature = "test-hooks")]
impl SlowCallback {
    #[track_caller]
    fn start() -> Self {
        Self::at(std::panic::Location::caller())
    }

    fn at(at: &'static std::panic::Location<'static>) -> Self {
        let depth = GUARD_DEPTH.replace(GUARD_DEPTH.get() + 1);
        Self((depth == 0).then(|| (std::time::Instant::now(), at)))
    }
}

#[cfg(feature = "test-hooks")]
impl Drop for SlowCallback {
    fn drop(&mut self) {
        GUARD_DEPTH.set(GUARD_DEPTH.get() - 1);
        if let Some((t, at)) = self.0 {
            let ms = t.elapsed().as_secs_f64() * 1e3;
            if ms > 12.0 {
                eprintln!(
                    "mica: slow callback {ms:.1}ms at {}:{}",
                    at.file(),
                    at.line()
                );
            }
        }
    }
}

/// Test windows sit under the wallpaper, which macOS 27 draws at the desktop level minus
/// one, where they used to be: one of them showed on the owner's desktop.
pub(crate) const TEST_LEVEL: isize = -2_147_483_640;

/// A test copy nobody ends must not stay: it quits by itself after five minutes, or after
/// `MICA_TEST_LIFE` seconds.
pub(crate) fn end_test_copy_in_time() {
    let secs = std::env::var("MICA_TEST_LIFE")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(300);
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_secs(secs));
        eprintln!("mica: test copy ended after {secs} s");
        std::process::exit(0);
    });
}

/// Test builds log a step that takes over 4 ms (to find what a slow callback spends it on).
#[cfg(feature = "test-hooks")]
pub fn timed<R>(what: &str, f: impl FnOnce() -> R) -> R {
    let t = std::time::Instant::now();
    let r = f();
    let ms = t.elapsed().as_secs_f64() * 1e3;
    if ms > 4.0 {
        eprintln!("mica:   step {what} {ms:.1}ms");
    }
    r
}

#[cfg(not(feature = "test-hooks"))]
#[inline(always)]
pub fn timed<R>(_what: &str, f: impl FnOnce() -> R) -> R {
    f()
}

/// Panic messages can carry response text; log only the file and line.
fn quiet_panics() {
    std::panic::set_hook(Box::new(|info| {
        let at = info.location().map_or_else(
            || "unknown place".to_owned(),
            |l| format!("{}:{}", l.file(), l.line()),
        );
        // A macOS (Objective-C) exception names itself; other panic text may carry response
        // data, so only the place is kept for those.
        let msg = info
            .payload()
            .downcast_ref::<String>()
            .map(String::as_str)
            .or_else(|| info.payload().downcast_ref::<&str>().copied())
            .unwrap_or("");
        let at = if msg.contains("exception") {
            format!("{at}: {}", msg.chars().take(300).collect::<String>())
        } else {
            at
        };
        eprintln!("mica: panic at {at}");
        note_crash(&at);
    }));
}

/// Keep the place of a crash (file and line only, never what was on screen) in
/// ~/Library/Logs/Mica/crashes.log, so a crash on someone's Mac can be found afterwards.
fn note_crash(at: &str) {
    use std::io::Write;
    // The self-test that panics on purpose must not write into the real log.
    if cfg!(test) || std::env::var_os("MICA_GUARD_CHILD").is_some() {
        return;
    }
    let Some(home) = std::env::var_os("HOME") else {
        return;
    };
    let dir = std::path::Path::new(&home).join("Library/Logs/Mica");
    let _ = std::fs::create_dir_all(&dir);
    let path = dir.join("crashes.log");
    // Keep it small: start over past 64 KB.
    if std::fs::metadata(&path).is_ok_and(|m| m.len() > 64 * 1024) {
        let _ = std::fs::remove_file(&path);
    }
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
    {
        let _ = writeln!(f, "{secs} Mica {} panic at {at}", env!("CARGO_PKG_VERSION"));
    }
}

thread_local! {
    static APP: OnceCell<Retained<ui::Delegate>> = const { OnceCell::new() };
}

/// Run `f` with the app delegate on the main thread (dispatch2 main queue wakes the
/// AppKit run loop; no polling).
#[cfg_attr(feature = "test-hooks", track_caller)]
fn on_main(f: impl FnOnce(&ui::Delegate) + Send + 'static) {
    #[cfg(feature = "test-hooks")]
    let at = std::panic::Location::caller();
    DispatchQueue::main().exec_async(move || {
        #[cfg(feature = "test-hooks")]
        let _slow = SlowCallback::at(at);
        guard(|| {
            autoreleasepool(|_| {
                APP.with(|a| {
                    if let Some(d) = a.get() {
                        f(d)
                    }
                })
            })
        })
    });
}

/// Run `f` in a later pass of the main run loop. `on_main` blocks queued from inside a pass
/// run in that same pass, with no drawing or event handling between them; a timer set a
/// frame ahead does not, so a long job cut into pieces keeps the window responsive.
fn next_turn(f: impl FnOnce(&ui::Delegate) + 'static) {
    let f = std::cell::Cell::new(Some(f));
    let block = block2::RcBlock::new(move |_t: std::ptr::NonNull<objc2_foundation::NSTimer>| {
        if let Some(f) = f.take() {
            guard(|| autoreleasepool(|_| with_app(f)));
        }
    });
    // SAFETY: the block only touches main-thread state and fires once.
    unsafe {
        objc2_foundation::NSTimer::scheduledTimerWithTimeInterval_repeats_block(
            0.016, false, &block,
        );
    }
}

/// Run `f` with the app delegate if we are on the main thread and it exists.
fn with_app(f: impl FnOnce(&ui::Delegate)) {
    APP.with(|a| {
        if let Some(d) = a.get() {
            f(d)
        }
    })
}

/// Like `with_app`, returning what `f` gives (`None` off the main thread or before launch).
fn with_app_ref<R>(f: impl FnOnce(&ui::Delegate) -> R) -> Option<R> {
    APP.with(|a| a.get().map(|d| f(d)))
}

/// Hand freed malloc pages back to the system after a burst of work, at most once per
/// 2 s and off the main thread (plan §9 (d), review G-3).
fn release_free_memory_soon() {
    static PENDING: AtomicBool = AtomicBool::new(false);
    if PENDING.swap(true, Ordering::AcqRel) {
        return;
    }
    runtime().spawn(async {
        tokio::time::sleep(Duration::from_secs(2)).await;
        PENDING.store(false, Ordering::Release);
        let _ = tokio::task::spawn_blocking(|| {
            unsafe extern "C" {
                fn malloc_zone_pressure_relief(zone: *mut std::ffi::c_void, goal: usize) -> usize;
            }
            // SAFETY: a null zone means every zone; goal 0 means as much as possible.
            let freed = unsafe { malloc_zone_pressure_relief(std::ptr::null_mut(), 0) };
            #[cfg(feature = "test-hooks")]
            eprintln!("mica: relief freed {} KB", freed / 1024);
            freed
        })
        .await;
    });
}

fn main() {
    let Some(mtm) = MainThreadMarker::new() else {
        fatal("not started on the main thread")
    };
    quiet_panics();
    let app = autoreleasepool(|_| {
        fonts::register();
        let app = NSApplication::sharedApplication(mtm);
        let delegate = ui::Delegate::new(mtm);
        app.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
        APP.with(|a| {
            let _ = a.set(delegate);
        });
        app
    });
    netwatch::start();
    app.run();
}

#[cfg(test)]
mod tests {
    #[test]
    fn runtime_shape_matches_plan() {
        let rt = super::runtime();
        assert_eq!(rt.metrics().num_workers(), 2);
    }

    /// E-7: a panic inside a callback aborts the process instead of unwinding into
    /// AppKit. Runs itself in a child process, which must die with SIGABRT.
    #[test]
    fn panic_in_callback_aborts() {
        if std::env::var_os("MICA_GUARD_CHILD").is_some() {
            super::quiet_panics();
            super::guard(|| panic!("response text that must not be logged"));
            return;
        }
        let exe = std::env::current_exe().expect("test binary path");
        let out = std::process::Command::new(exe)
            .args(["--exact", "tests::panic_in_callback_aborts", "--nocapture"])
            .env("MICA_GUARD_CHILD", "1")
            .output()
            .expect("child runs");
        use std::os::unix::process::ExitStatusExt;
        assert_eq!(out.status.signal(), Some(6), "{out:?}");
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(err.contains("panic in a callback"), "{err}");
        assert!(err.contains("main.rs:"), "{err}");
        assert!(!err.contains("must not be logged"), "{err}");
    }

    #[test]
    fn thumbnail_cap_is_six() {
        assert_eq!(super::thumb_permits().available_permits(), 6);
    }
}
