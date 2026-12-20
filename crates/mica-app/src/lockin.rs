//! Lock in, the app's side: the one lock everything asks, the clock that ends it, and the
//! early ways out. The rules (what, how long, counting by real elapsed time, a stored
//! text that survives a restart, waiting a minute always unlocks) are `mica_core::lock`.
//! Locked things are not loaded: the network layer, the page builders and the keys ask
//! [`covers`] before they start, so a locked place has no request, no views and no memory.
//! It is for focus, not secrecy.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock, PoisonError};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use mica_core::lock::{Length, Lock, Wait, What};
use mica_core::settings::{LockAuth, LockIn};

use crate::state;
use crate::ui::{Delegate, Route, SIDE};

/// How long a lock is, as the Settings chips offer it.
pub(crate) const LENGTHS: [(&str, Choice); 5] = [
    ("25 minutes", Choice::Minutes(25)),
    ("1 hour", Choice::Minutes(60)),
    ("3 hours", Choice::Minutes(180)),
    ("Until tomorrow", Choice::Tomorrow),
    ("Until I unlock it", Choice::Manual),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Choice {
    Minutes(u32),
    Tomorrow,
    Manual,
}

/// What the lock is doing now, apart from clocks and settings, so tests can drive it.
#[derive(Default)]
pub(crate) struct Gate {
    lock: Option<Lock>,
    wait: Option<Wait>,
    /// A lock that ended and has not been reported to the screen yet.
    ended: Option<Lock>,
    /// The Touch ID or password prompt is open.
    asking: bool,
    /// The prompt failed, was cancelled or is unavailable: waiting is what is left.
    device_failed: bool,
}

/// What a tick found.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Poll {
    Still,
    Ended,
}

impl Gate {
    pub(crate) fn from_setting(text: &str, now_ms: i64) -> Gate {
        let mut g = Gate {
            lock: Lock::from_setting(text),
            ..Gate::default()
        };
        // Time that passed while Mica was closed counts.
        g.tick(now_ms);
        g
    }

    pub(crate) fn to_setting(&self) -> String {
        self.lock.as_ref().map(Lock::to_setting).unwrap_or_default()
    }

    pub(crate) fn start(&mut self, what: &[What], length: Length, now_ms: i64) -> bool {
        let Some(l) = Lock::new(what, length, now_ms) else {
            return false;
        };
        self.lock = Some(l);
        self.wait = None;
        self.ended = None;
        self.device_failed = false;
        true
    }

    /// Count down by the time that passed; an ended lock is kept in `ended` for the screen.
    pub(crate) fn tick(&mut self, now_ms: i64) -> bool {
        let Some(l) = self.lock.as_mut() else {
            return false;
        };
        if l.tick(now_ms) {
            return true;
        }
        self.ended = self.lock.take();
        self.wait = None;
        false
    }

    pub(crate) fn covers(&mut self, what: What, now_ms: i64) -> bool {
        self.tick(now_ms) && self.lock.as_ref().is_some_and(|l| l.covers(what))
    }

    /// Waiting ended the lock, or the clock did; report it once.
    pub(crate) fn poll(&mut self, now_ms: i64, mono_ms: u64) -> Poll {
        self.tick(now_ms);
        if self.wait.is_some_and(|w| w.ready(mono_ms)) {
            self.unlock();
        }
        if self.ended.is_some() {
            Poll::Ended
        } else {
            Poll::Still
        }
    }

    pub(crate) fn unlock(&mut self) {
        self.ended = self.lock.take().or(self.ended.take());
        self.wait = None;
    }

    pub(crate) fn begin_wait(&mut self, mono_ms: u64) {
        if self.lock.is_some() && self.wait.is_none() {
            self.wait = Some(Wait::start(mono_ms));
        }
    }

    pub(crate) fn cancel_wait(&mut self) {
        self.wait = None;
    }

    pub(crate) fn wait_left(&self, mono_ms: u64) -> Option<u64> {
        self.wait.map(|w| w.seconds_left(mono_ms))
    }
}

static GATE: Mutex<Gate> = Mutex::new(Gate {
    lock: None,
    wait: None,
    ended: None,
    asking: false,
    device_failed: false,
});

fn gate<R>(f: impl FnOnce(&mut Gate) -> R) -> R {
    f(&mut GATE.lock().unwrap_or_else(PoisonError::into_inner))
}

pub(crate) fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
}

fn mono_ms() -> u64 {
    static START: OnceLock<Instant> = OnceLock::new();
    u64::try_from(START.get_or_init(Instant::now).elapsed().as_millis()).unwrap_or(u64::MAX)
}

/// Whether `what` is locked now. Any thread; counts down by the real time that passed.
pub(crate) fn covers(what: What) -> bool {
    gate(|g| g.covers(what, now_ms()))
}

pub(crate) fn app_locked() -> bool {
    covers(What::App)
}

/// The refusal the network layer gives for a locked thing: no request was made.
pub(crate) fn refusal() -> mica_yt::YtError {
    mica_yt::YtError::InvalidInput("locked")
}

/// Which lock keeps `route` from opening, if any. `covers` is the lock's answer.
pub(crate) fn route_lock(route: &Route, covers: &dyn Fn(What) -> bool) -> Option<What> {
    if covers(What::App) {
        return Some(What::App);
    }
    match route {
        Route::Shorts(_) if covers(What::Shorts) => Some(What::Shorts),
        Route::Page(i) if SIDE[*i] == "Shorts" && covers(What::Shorts) => Some(What::Shorts),
        Route::Home if covers(What::Rows) => Some(What::Rows),
        Route::Page(i) if SIDE[*i] == "Home" && covers(What::Rows) => Some(What::Rows),
        _ => None,
    }
}

/// Take a locked part out of a page that arrived: Up next rows, or the way to comments.
pub(crate) fn strip_page(page: &mut mica_yt::feed::WatchPage) {
    if covers(What::Next) {
        page.related = Vec::new();
    }
    if covers(What::Comments) {
        page.comments_token = None;
    }
}

pub(crate) fn blocked(route: &Route) -> Option<What> {
    route_lock(route, &covers)
}

/// A snapshot for the screens: what is locked and for how long.
pub(crate) struct Info {
    pub what: Vec<What>,
    pub left_ms: Option<u64>,
    pub ends_ms: Option<i64>,
}

pub(crate) fn info() -> Option<Info> {
    gate(|g| {
        let now = now_ms();
        g.tick(now);
        g.lock.as_ref().map(|l| Info {
            what: l.what().to_vec(),
            left_ms: l.left_ms(),
            ends_ms: l.left_ms().map(|m| now + i64::try_from(m).unwrap_or(0)),
        })
    })
}

pub(crate) fn active() -> bool {
    info().is_some()
}

/// A profile switch: the lock belongs to the profile left; `load` reads the new one's.
pub(crate) fn reset() {
    gate(|g| *g = Gate::default());
}

/// Read the stored lock when Mica starts; time that passed while it was closed counts.
pub(crate) fn load(d: &Delegate) {
    #[cfg(any(debug_assertions, feature = "test-hooks"))]
    if let Ok(spec) = std::env::var("MICA_TEST_LOCK") {
        // `shorts+comments+the whole app`: lock these (by the start of their names) for 25 minutes.
        let what: Vec<What> = mica_core::lock::ALL
            .iter()
            .filter(|(_, n)| spec.split('+').any(|t| n.to_lowercase().starts_with(t)))
            .map(|(w, _)| *w)
            .collect();
        let mins = std::env::var("MICA_TEST_LOCK_MIN")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(25);
        start(d, &what, Choice::Minutes(mins), false);
        if let Some(secs) = std::env::var("MICA_TEST_UNLOCK_AT")
            .ok()
            .and_then(|v| v.parse().ok())
        {
            crate::runtime().spawn(async move {
                tokio::time::sleep(std::time::Duration::from_secs(secs)).await;
                crate::on_main(|_| eprintln!("test: pressed Unlock: {}", test_press()));
            });
        }
        return;
    }
    let g = Gate::from_setting(&state::get::<LockIn>(), now_ms());
    let on = g.lock.is_some();
    gate(|x| *x = g);
    if on {
        ensure_ticker();
        crate::lockpage::applied(d);
    } else {
        // A lock that ended while Mica was closed leaves nothing stored.
        state::settings().set::<LockIn>(String::new());
        gate(|g| g.ended = None);
    }
}

/// Test builds: `MICA_TEST_UNLOCK_AT=<s>` sends the action of the Unlock button on screen.
#[cfg(any(debug_assertions, feature = "test-hooks"))]
fn test_press() -> bool {
    use objc2::Message;
    use objc2_app_kit::{NSApplication, NSButton, NSView};
    fn find(v: &NSView) -> Option<objc2::rc::Retained<NSButton>> {
        if v.isHidden() {
            return None;
        }
        for s in v.subviews().iter() {
            if let Some(b) = s.downcast_ref::<NSButton>()
                && !b.isHidden()
                && b.attributedTitle().string().to_string() == "Unlock"
            {
                return Some(b.retain());
            }
            if let Some(b) = find(&s) {
                return Some(b);
            }
        }
        None
    }
    let Some(mtm) = objc2::MainThreadMarker::new() else {
        return false;
    };
    for w in NSApplication::sharedApplication(mtm).windows().iter() {
        if let Some(b) = w.contentView().and_then(|v| find(&v)) {
            // SAFETY: the button's own action on its own target.
            return unsafe { b.sendAction_to(b.action(), b.target().as_deref()) };
        }
    }
    false
}

pub(crate) fn length_for(c: Choice) -> Length {
    match c {
        Choice::Minutes(m) => Length::Minutes(m),
        Choice::Manual => Length::Manual,
        Choice::Tomorrow => Length::Tomorrow(mica_core::lock::until_local_midnight(
            now_ms(),
            tz_offset_min(),
        )),
    }
}

pub(crate) fn tz_offset_min() -> i32 {
    i32::try_from(objc2_foundation::NSTimeZone::localTimeZone().secondsFromGMT() / 60).unwrap_or(0)
}

/// Lock now. False when nothing was chosen.
pub(crate) fn start(d: &Delegate, what: &[What], choice: Choice, device: bool) -> bool {
    let ok = gate(|g| g.start(what, length_for(choice), now_ms()));
    if !ok {
        return false;
    }
    state::settings().set::<LockAuth>(device);
    state::settings().set::<LockIn>(gate(|g| g.to_setting()));
    ensure_ticker();
    crate::lockpage::applied(d);
    true
}

/// The early ways out, as the Settings chips offer them: true is Touch ID or password.
pub(crate) fn via_device() -> bool {
    state::get::<LockAuth>()
}

pub(crate) fn wait_left() -> Option<u64> {
    gate(|g| g.wait_left(mono_ms()))
}

pub(crate) fn asking() -> bool {
    gate(|g| g.asking)
}

pub(crate) fn device_failed() -> bool {
    gate(|g| g.device_failed)
}

/// The Unlock button: cancel a wait in progress, else ask the device or start waiting.
pub(crate) fn press_unlock() {
    if wait_left().is_some() {
        gate(Gate::cancel_wait);
        return;
    }
    if via_device() && !gate(|g| g.asking) {
        gate(|g| g.asking = true);
        ask_device("Unlock what you locked in Mica", device_result);
    } else {
        gate(|g| g.begin_wait(mono_ms()));
    }
}

fn device_result(ok: bool) {
    gate(|g| {
        g.asking = false;
        if ok {
            g.unlock();
        } else {
            // Unavailable, failed or cancelled: waiting a minute still works.
            g.device_failed = true;
            g.begin_wait(mono_ms());
        }
    });
    crate::on_main(tick);
}

/// One small function asks the system; tests and hidden runs never reach the real prompt.
/// `MICA_TEST_AUTH=yes` answers yes in test builds, anything else no.
fn ask_device(reason: &str, done: fn(bool)) {
    #[cfg(any(test, feature = "test-hooks"))]
    {
        let _ = reason;
        done(std::env::var("MICA_TEST_AUTH").is_ok_and(|v| v == "yes"));
    }
    #[cfg(not(any(test, feature = "test-hooks")))]
    device::ask(reason, done);
}

#[cfg(not(any(test, feature = "test-hooks")))]
mod device {
    //! LocalAuthentication: Touch ID with the Mac password as the fallback. Mica never sees
    //! either; the system says only yes or no.
    use block2::RcBlock;
    use objc2::msg_send;
    use objc2::rc::Retained;
    use objc2::runtime::{AnyClass, AnyObject, Bool};
    use objc2_foundation::{NSError, NSString};

    #[link(name = "LocalAuthentication", kind = "framework")]
    unsafe extern "C" {}

    /// `LAPolicyDeviceOwnerAuthentication`: biometrics, then the account password.
    const POLICY: isize = 2;

    pub(super) fn ask(reason: &str, done: fn(bool)) {
        let Some(cls) = AnyClass::get(c"LAContext") else {
            crate::on_main(move |_| done(false));
            return;
        };
        // SAFETY: `new` on a class that exists.
        let ctx: Retained<AnyObject> = unsafe { msg_send![cls, new] };
        // SAFETY: documented selector with an error out-parameter.
        let can: Result<(), Retained<NSError>> =
            unsafe { msg_send![&ctx, canEvaluatePolicy: POLICY, error: _] };
        if can.is_err() {
            crate::on_main(move |_| done(false));
            return;
        }
        let keep = ctx.clone();
        let reply = RcBlock::new(move |ok: Bool, _e: *mut NSError| {
            let _alive = &keep;
            let ok = ok.as_bool();
            crate::on_main(move |_| done(ok));
        });
        // SAFETY: documented selector; the block is copied by the framework.
        unsafe {
            let _: () = msg_send![
                &ctx,
                evaluatePolicy: POLICY,
                localizedReason: &*NSString::from_str(reason),
                reply: &*reply
            ];
        }
    }
}

// ---- The clock ----

static TICKING: AtomicBool = AtomicBool::new(false);

/// One tick a second while a lock is on, on the main thread.
fn ensure_ticker() {
    if TICKING.swap(true, Ordering::SeqCst) {
        return;
    }
    crate::runtime().spawn(async {
        loop {
            tokio::time::sleep(std::time::Duration::from_secs(1)).await;
            crate::on_main(tick);
            if !active() {
                TICKING.store(false, Ordering::SeqCst);
                // A lock started in between needs its own ticker.
                if active() && !TICKING.swap(true, Ordering::SeqCst) {
                    continue;
                }
                break;
            }
        }
    });
}

fn tick(d: &Delegate) {
    let ended = gate(|g| {
        let polled = g.poll(now_ms(), mono_ms());
        (polled == Poll::Ended).then(|| g.ended.take()).flatten()
    });
    match ended {
        Some(l) => {
            state::settings().set::<LockIn>(String::new());
            crate::lockpage::released(d, &l);
        }
        None => crate::lockpage::refresh_all(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const T: i64 = 1_800_000_000_000;

    fn locked(what: &[What], length: Length) -> Gate {
        let mut g = Gate::default();
        assert!(g.start(what, length, T));
        g
    }

    fn all_routes() -> Vec<Route> {
        let mut r = vec![
            Route::Home,
            Route::Search("cats".into()),
            Route::Channel("UCxxxxxxxxxxxxxxxxxxxxxx".into()),
            Route::Watch("dQw4w9WgXcQ".into()),
            Route::Shorts("dQw4w9WgXcQ".into()),
            Route::Playlist("PL1".into()),
            Route::Settings,
        ];
        r.extend((0..SIDE.len()).map(Route::Page));
        r
    }

    #[test]
    fn every_route_to_a_locked_place_is_refused() {
        let shorts = locked(&[What::Shorts], Length::Manual);
        let rows = locked(&[What::Rows], Length::Manual);
        let comments = locked(&[What::Comments, What::Next], Length::Manual);
        let app = locked(&[What::App], Length::Manual);
        let g = [shorts, rows, comments, app].map(std::cell::RefCell::new);
        for r in all_routes() {
            let is_shorts = matches!(&r, Route::Shorts(_))
                || matches!(&r, Route::Page(i) if SIDE[*i] == "Shorts");
            let is_home =
                matches!(&r, Route::Home) || matches!(&r, Route::Page(i) if SIDE[*i] == "Home");
            let got: Vec<_> = g
                .iter()
                .map(|x| route_lock(&r, &|w| x.borrow_mut().covers(w, T)))
                .collect();
            assert_eq!(got[0], is_shorts.then_some(What::Shorts), "{r:?}");
            assert_eq!(got[1], is_home.then_some(What::Rows), "{r:?}");
            assert_eq!(
                got[2], None,
                "comments and Up next are parts of a page: {r:?}"
            );
            assert_eq!(got[3], Some(What::App), "the whole app refuses all: {r:?}");
        }
    }

    #[test]
    fn nothing_is_refused_without_a_lock_or_after_it_ends() {
        let g = std::cell::RefCell::new(Gate::default());
        for r in all_routes() {
            assert_eq!(route_lock(&r, &|w| g.borrow_mut().covers(w, T)), None);
        }
        let mut g = locked(&[What::App], Length::Minutes(25));
        assert!(g.covers(What::Shorts, T + 24 * 60_000));
        assert!(!g.covers(What::Shorts, T + 25 * 60_000), "ends on time");
        assert_eq!(g.poll(T + 25 * 60_000, 0), Poll::Ended);
    }

    #[test]
    fn a_lock_survives_a_restart_and_ends_on_time() {
        let g = locked(&[What::Shorts, What::Comments], Length::Minutes(60));
        let text = g.to_setting();
        // Mica quits and starts again 59 minutes later: still locked, with a minute left.
        let mut back = Gate::from_setting(&text, T + 59 * 60_000);
        assert!(back.covers(What::Comments, T + 59 * 60_000));
        assert!(!back.covers(What::Rows, T + 59 * 60_000));
        assert!(!back.covers(What::Comments, T + 60 * 60_000));
        // Started after the time was up: no lock at all, and nothing left to store.
        let late = Gate::from_setting(&text, T + 61 * 60_000);
        assert_eq!(late.to_setting(), "");
        // Until tomorrow and "until I unlock it" come back as they were.
        let m = locked(&[What::App], Length::Manual);
        let mut m = Gate::from_setting(&m.to_setting(), T + 40 * 86_400_000);
        assert!(m.covers(What::Shorts, T + 40 * 86_400_000));
    }

    #[test]
    fn waiting_a_minute_always_unlocks_and_can_be_cancelled() {
        let mut g = locked(&[What::App], Length::Manual);
        g.begin_wait(1_000);
        assert_eq!(g.wait_left(1_000), Some(60));
        assert_eq!(g.poll(T + 30_000, 31_000), Poll::Still);
        assert!(g.covers(What::App, T + 30_000));
        g.cancel_wait();
        assert_eq!(g.wait_left(31_000), None);
        assert_eq!(
            g.poll(T + 90_000, 91_000),
            Poll::Still,
            "a cancelled wait unlocks nothing"
        );
        g.begin_wait(91_000);
        assert_eq!(g.poll(T + 150_000, 151_000), Poll::Ended);
        assert!(!g.covers(What::App, T + 150_000));
    }

    #[test]
    fn nothing_chosen_does_not_lock() {
        let mut g = Gate::default();
        assert!(!g.start(&[], Length::Manual, T));
        assert!(!g.covers(What::App, T));
    }

    /// The tests below share the one lock of the process.
    static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

    fn run<F: std::future::Future>(f: F) -> F::Output {
        tokio::runtime::Builder::new_current_thread()
            .build()
            .expect("runtime")
            .block_on(f)
    }

    fn with_global(what: &[What], f: impl FnOnce()) {
        let _one = ONE_AT_A_TIME.lock().unwrap_or_else(PoisonError::into_inner);
        gate(|g| {
            *g = Gate::default();
            assert!(g.start(what, Length::Manual, now_ms()));
        });
        f();
        gate(|g| *g = Gate::default());
    }

    fn locked_err<T: std::fmt::Debug>(r: Result<T, mica_yt::YtError>) -> bool {
        matches!(r, Err(mica_yt::YtError::InvalidInput("locked")))
    }

    #[test]
    fn each_lock_stops_its_requests() {
        use crate::data;
        with_global(&[What::Comments], || {
            assert!(locked_err(run(data::comments("t"))));
            assert!(!covers(What::Shorts) && !covers(What::App), "only comments");
        });
        with_global(&[What::Shorts], || {
            assert!(locked_err(run(data::search("#shorts"))));
            assert!(locked_err(run(data::search_with("#shorts", Some("x")))));
            assert!(!covers(What::Comments) && !covers(What::App), "only Shorts");
        });
        with_global(&[What::Rows], || {
            let src = data::HomeSource::Topic("UC-9-kyTW8ZkZNDHQJ6FgpwQ");
            assert!(locked_err(run(data::home_videos(&src))));
            assert!(
                !covers(What::Shorts) && !covers(What::App),
                "only suggestions"
            );
        });
        with_global(&[What::App], || {
            let src = data::HomeSource::Topic("UC-9-kyTW8ZkZNDHQJ6FgpwQ");
            assert!(locked_err(run(data::home_videos(&src))));
            assert!(locked_err(run(data::search("cats"))));
            assert!(locked_err(run(data::comments("t"))));
            assert!(locked_err(run(data::watch("dQw4w9WgXcQ"))));
            assert!(locked_err(run(data::channel("UC-9-kyTW8ZkZNDHQJ6FgpwQ"))));
            assert!(locked_err(run(data::topic("UC-9-kyTW8ZkZNDHQJ6FgpwQ"))));
            assert!(locked_err(run(data::image_bytes(
                "https://i.ytimg.com/x.jpg"
            ))));
            assert!(locked_err(run(data::playable_full("dQw4w9WgXcQ"))));
            assert!(state::http().is_none());
        });
    }

    #[test]
    fn up_next_and_comments_are_stripped_from_a_page() {
        let mut page = mica_yt::feed::WatchPage {
            related: vec![mica_yt::feed::VideoItem::default()],
            comments_token: Some("t".into()),
            ..Default::default()
        };
        with_global(&[What::Next], || {
            strip_page(&mut page);
            assert!(page.related.is_empty());
            assert!(page.comments_token.is_some());
        });
        with_global(&[What::Comments], || {
            strip_page(&mut page);
            assert!(page.comments_token.is_none());
        });
    }

    #[test]
    fn the_device_prompt_never_runs_in_tests_and_failing_leaves_waiting() {
        let _one = ONE_AT_A_TIME.lock().unwrap_or_else(PoisonError::into_inner);
        gate(|g| {
            *g = Gate::default();
            g.start(&[What::App], Length::Manual, now_ms());
        });
        // A test build answers no (MICA_TEST_AUTH unset): the wait starts.
        device_result(false);
        assert!(device_failed());
        assert!(wait_left().is_some());
        gate(|g| *g = Gate::default());
    }

    #[test]
    fn a_profile_switch_drops_the_lock_of_the_profile_left() {
        with_global(&[What::Shorts], || {
            assert!(info().is_some());
            reset();
            assert!(info().is_none());
        });
    }
}
