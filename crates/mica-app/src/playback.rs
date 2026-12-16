//! The Watch screen's player: video view, controls, keys, progress saving and the error
//! row (technical plan §4, §6 error table, §7). One session at a time; everything runs on
//! the main thread.

use std::cell::RefCell;
use std::ptr::NonNull;

use mica_core::settings::{
    Autoplay, BackgroundPlay, DefaultQuality, HistoryPaused, PrivateSession, Quality,
    ResumePlayback, SmartQuality,
};
use mica_yt::YtError;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2::{ClassType, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::*;
use objc2_foundation::*;

use crate::player::{self, Height, Player};
use crate::theme::*;
use crate::ui::{Route, label, pill_button, rect};
use crate::{data, guard, state};

const BAR_H: f64 = 44.0;
const SAVE_EVERY_S: f64 = 5.0;
const QUALITIES: [(&str, Height); 5] = [
    ("Auto", Height::Auto),
    ("1080p", Height::Fixed(1080)),
    ("720p", Height::Fixed(720)),
    ("480p", Height::Fixed(480)),
    ("360p", Height::Fixed(360)),
];

define_class!(
    /// The video area: flipped, and it re-lays-out its controls whenever its size changes
    /// (window resize, full screen).
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[name = "MicaVideoHost"]
    pub struct VideoHost;

    impl VideoHost {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }

        #[unsafe(method(layout))]
        fn layout(&self) {
            // SAFETY: calling the superclass implementation.
            let _: () = unsafe { msg_send![super(self), layout] };
            guard(relayout);
        }
    }
);

define_class!(
    /// Target of the control bar's buttons and sliders.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "MicaPlayTarget"]
    struct PlayTarget;

    unsafe impl NSObjectProtocol for PlayTarget {}

    impl PlayTarget {
        #[unsafe(method(togglePlay:))]
        fn toggle_play(&self, _s: Option<&AnyObject>) {
            guard(toggle)
        }

        #[unsafe(method(seekSlider:))]
        fn seek_slider(&self, s: Option<&NSSlider>) {
            guard(|| {
                if let Some(s) = s {
                    on_seek_slider(s.doubleValue());
                }
            })
        }

        #[unsafe(method(volumeSlider:))]
        fn volume_slider(&self, s: Option<&NSSlider>) {
            guard(|| {
                if let Some(s) = s {
                    with(|x| {
                        if let Some(p) = &x.player {
                            p.set_volume(s.doubleValue() as f32);
                        }
                    });
                }
            })
        }

        #[unsafe(method(qualityMenu:))]
        fn quality_menu(&self, b: Option<&NSPopUpButton>) {
            guard(|| {
                if let Some(b) = b {
                    set_quality(b.indexOfSelectedItem().max(0) as usize);
                }
            })
        }

        #[unsafe(method(fullScreen:))]
        fn full_screen(&self, _s: Option<&AnyObject>) {
            guard(toggle_full_screen)
        }

        #[unsafe(method(retryPlay:))]
        fn retry_play(&self, _s: Option<&AnyObject>) {
            guard(retry)
        }

        #[unsafe(method(openInBrowser:))]
        fn open_in_browser(&self, _s: Option<&AnyObject>) {
            guard(open_browser)
        }
    }
);

struct Controls {
    play: Retained<NSButton>,
    seek: Retained<NSSlider>,
    time: Retained<NSTextField>,
    volume: Retained<NSSlider>,
    quality: Retained<NSPopUpButton>,
    full: Retained<NSButton>,
}

struct Notice {
    line: Retained<NSTextField>,
    buttons: Vec<Retained<NSButton>>,
}

struct Session {
    id: String,
    next: Option<String>,
    host: Retained<VideoHost>,
    target: Retained<PlayTarget>,
    controls: Option<Controls>,
    notice: Option<Notice>,
    player: Option<Player>,
    raw_master: Option<String>,
    height: Height,
    timer: Option<Retained<NSTimer>>,
    ticks: u32,
    dragging: bool,
    saved_at: f64,
    key_monitor: Option<Retained<AnyObject>>,
    hide_obs: Option<Retained<ProtocolObject<dyn NSObjectProtocol>>>,
    ended_handled: bool,
}

thread_local! {
    /// Videos played in the current autoplay chain; a manual open starts a new chain.
    static CHAIN: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
    static AUTOPLAYED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// The next video to autoplay, unless it was already played in this chain (Up next of
/// two videos can point at each other).
fn pick_autoplay(next: Option<&str>, chain: &[String]) -> Option<String> {
    next.filter(|n| !chain.iter().any(|c| c == n))
        .map(str::to_owned)
}

thread_local!(static SESSION: RefCell<Option<Session>> = const { RefCell::new(None) });

fn with<R>(f: impl FnOnce(&mut Session) -> R) -> Option<R> {
    SESSION.with_borrow_mut(|s| s.as_mut().map(f))
}

/// A new video view for the Watch screen; playback starts when the master arrives.
/// `next` is the first Up next video, for autoplay.
pub(crate) fn start(mtm: MainThreadMarker, id: &str, next: Option<String>) -> Retained<VideoHost> {
    stop();
    if !AUTOPLAYED.replace(false) {
        CHAIN.with_borrow_mut(Vec::clear);
    }
    CHAIN.with_borrow_mut(|c| c.push(id.to_owned()));
    // SAFETY: `init` on a freshly allocated view.
    let host: Retained<VideoHost> = unsafe { msg_send![VideoHost::alloc(mtm), init] };
    host.setWantsLayer(true);
    // SAFETY: `init` on a freshly allocated object.
    let target: Retained<PlayTarget> = unsafe { msg_send![PlayTarget::alloc(mtm), init] };
    SESSION.with_borrow_mut(|s| {
        *s = Some(Session {
            id: id.to_owned(),
            next,
            host: host.clone(),
            target,
            controls: None,
            notice: None,
            player: None,
            raw_master: None,
            height: height_setting(),
            timer: None,
            ticks: 0,
            dragging: false,
            saved_at: 0.0,
            key_monitor: None,
            hide_obs: None,
            ended_handled: false,
        });
    });
    #[cfg(feature = "test-hooks")]
    if std::env::var_os("MICA_NO_PLAY").is_some() {
        return host;
    }
    crate::sponsor::begin(id);
    fetch(id.to_owned());
    host
}

fn height_setting() -> Height {
    #[cfg(feature = "test-hooks")]
    if let Some(h) = std::env::var("MICA_PLAY_QUALITY")
        .ok()
        .and_then(|v| v.parse().ok())
    {
        return Height::Fixed(h);
    }
    match state::get::<DefaultQuality>() {
        Quality::Auto => Height::Auto,
        Quality::P1080 => Height::Fixed(1080),
        Quality::P720 => Height::Fixed(720),
        Quality::P480 => Height::Fixed(480),
    }
}

fn fetch(id: String) {
    crate::runtime().spawn(async move {
        let r = data::playable_master(&id).await;
        crate::on_main(move |d| {
            let mtm = d.mtm();
            begin(mtm, &id, r);
        });
    });
}

fn begin(mtm: MainThreadMarker, id: &str, r: Result<String, YtError>) {
    if with(|s| s.id != id).unwrap_or(true) {
        return;
    }
    match r {
        Ok(raw) => {
            with(|s| s.raw_master = Some(raw));
            if let Err(e) = launch(mtm, None) {
                show_error(mtm, &e);
            }
        }
        Err(e) => show_error(mtm, &e),
    }
}

/// Build the player for the current height at `at` (or the saved position).
fn launch(mtm: MainThreadMarker, at: Option<f64>) -> Result<(), YtError> {
    let Some((id, raw, height, host)) =
        with(|s| (s.id.clone(), s.raw_master.clone(), s.height, s.host.clone()))
    else {
        return Ok(());
    };
    with(|s| {
        if let Some(n) = s.notice.take() {
            n.line.removeFromSuperview();
            for b in n.buttons {
                b.removeFromSuperview();
            }
        }
    });
    let raw = raw.ok_or(YtError::NoPlayableFormat)?;
    let master = player::prepare(&raw, height)?;
    let start = at.unwrap_or_else(|| {
        if state::get::<ResumePlayback>() {
            state::read_now(|s| s.resume_position(&id))
                .flatten()
                .unwrap_or(0.0)
        } else {
            0.0
        }
    });
    let backing = host.window().map_or(2.0, |w| w.backingScaleFactor());
    let lines = match height {
        Height::Fixed(h) => h,
        Height::Auto if state::get::<SmartQuality>() => {
            ((host.bounds().size.height * backing).ceil() as u32).clamp(360, 1080)
        }
        Height::Auto => 1080,
    };
    NSURLCache::sharedURLCache().setMemoryCapacity(0);
    let p = Player::new(mtm, master, start, lines);
    if let Some(root) = host.layer() {
        // SAFETY: nil clears the thumbnail.
        unsafe { root.setContents(None) };
        root.addSublayer(p.layer());
    }
    with(|s| {
        s.player = Some(p);
        s.ended_handled = false;
    });
    build_controls(mtm);
    install_runtime(mtm);
    relayout();
    Ok(())
}

fn build_controls(mtm: MainThreadMarker) {
    let Some((host, target, has)) =
        with(|s| (s.host.clone(), s.target.clone(), s.controls.is_some()))
    else {
        return;
    };
    if has {
        return;
    }
    let t: &AnyObject = &target;
    let btn = |title: &str, action| {
        let b = pill_button(mtm, title, Some(t), action, false);
        b.setAttributedTitle(&crate::ui::attributed(title, 13.0, true, BADGE_INK));
        if let Some(l) = b.layer() {
            l.setBackgroundColor(Some(&color_a(0x000000, 0.0).CGColor()));
        }
        b
    };
    let play = btn("Pause", sel!(togglePlay:));
    play.setAccessibilityLabel(Some(&NSString::from_str("Play or pause")));
    // SAFETY: slider target and action are set once; the target outlives the slider.
    let (seek, volume) = unsafe {
        let seek = NSSlider::sliderWithValue_minValue_maxValue_target_action(
            0.0,
            0.0,
            1.0,
            Some(t),
            Some(sel!(seekSlider:)),
            mtm,
        );
        let volume = NSSlider::sliderWithValue_minValue_maxValue_target_action(
            1.0,
            0.0,
            1.0,
            Some(t),
            Some(sel!(volumeSlider:)),
            mtm,
        );
        (seek, volume)
    };
    seek.setAccessibilityLabel(Some(&NSString::from_str("Seek")));
    volume.setAccessibilityLabel(Some(&NSString::from_str("Volume")));
    let time = label(mtm, "0:00 / 0:00", 13.0, true, BADGE_INK);
    let quality = NSPopUpButton::initWithFrame_pullsDown(
        NSPopUpButton::alloc(mtm),
        rect(0.0, 0.0, 90.0, 26.0),
        false,
    );
    for (name, _) in QUALITIES {
        quality.addItemWithTitle(&NSString::from_str(name));
    }
    quality.setAccessibilityLabel(Some(&NSString::from_str("Quality")));
    // SAFETY: as above.
    unsafe {
        quality.setTarget(Some(t));
        quality.setAction(Some(sel!(qualityMenu:)));
    }
    let full = btn("Full screen", sel!(fullScreen:));
    for v in [&*play as &NSView, &seek, &time, &volume, &quality, &full] {
        host.addSubview(v);
    }
    let idx = with(|s| QUALITIES.iter().position(|q| q.1 == s.height)).flatten();
    if let Some(i) = idx {
        quality.selectItemAtIndex(i as isize);
    }
    with(|s| {
        s.controls = Some(Controls {
            play,
            seek,
            time,
            volume,
            quality,
            full,
        })
    });
}

/// Timer, key monitor and background-play observer, installed once per session.
fn install_runtime(mtm: MainThreadMarker) {
    let _ = mtm;
    if with(|s| s.timer.is_some()).unwrap_or(true) {
        return;
    }
    let block = block2::RcBlock::new(|_t: NonNull<NSTimer>| guard(tick));
    // SAFETY: the block lives as long as the timer; it only touches main-thread state.
    let timer = unsafe { NSTimer::scheduledTimerWithTimeInterval_repeats_block(0.5, true, &block) };
    let keys = block2::RcBlock::new(|e: NonNull<NSEvent>| -> *mut NSEvent {
        // SAFETY: AppKit passes a valid event for the call.
        let ev = unsafe { e.as_ref() };
        if guard(|| on_key(ev)) {
            std::ptr::null_mut()
        } else {
            e.as_ptr()
        }
    });
    // SAFETY: the handler returns the event or null to swallow it.
    let monitor = unsafe {
        NSEvent::addLocalMonitorForEventsMatchingMask_handler(NSEventMask::KeyDown, &keys)
    };
    let hide = block2::RcBlock::new(|_n: NonNull<NSNotification>| {
        guard(|| {
            if !state::get::<BackgroundPlay>() {
                with(|s| {
                    if let Some(p) = &s.player
                        && p.is_playing()
                    {
                        p.toggle();
                    }
                });
            }
        })
    });
    // SAFETY: the block only touches main-thread state; the token is removed in `stop`.
    let host_window = with(|s| s.host.window()).flatten();
    let obs = unsafe {
        NSNotificationCenter::defaultCenter().addObserverForName_object_queue_usingBlock(
            Some(NSWindowDidMiniaturizeNotification),
            host_window.as_deref().map(|w| w as &AnyObject),
            Some(&NSOperationQueue::mainQueue()),
            &hide,
        )
    };
    with(|s| {
        s.timer = Some(timer);
        s.key_monitor = monitor;
        s.hide_obs = Some(obs);
    });
}

/// Space, arrows and F while the Watch screen has a player and no text field has focus.
fn on_key(ev: &NSEvent) -> bool {
    let busy = ev.modifierFlags().intersects(
        NSEventModifierFlags::Command
            | NSEventModifierFlags::Control
            | NSEventModifierFlags::Option,
    );
    let Some(mtm) = MainThreadMarker::new() else {
        return false;
    };
    let win = ev.window(mtm);
    let ours = with(|s| s.host.window() == win && s.player.is_some()).unwrap_or(false);
    // Focused buttons, sliders and text fields keep their own keys.
    let focused = win
        .and_then(|w| w.firstResponder())
        .is_some_and(|r| r.isKindOfClass(NSText::class()) || r.isKindOfClass(NSControl::class()));
    if busy || focused || !ours {
        return false;
    }
    match ev.keyCode() {
        49 => toggle(),
        123 => seek_by(-5.0),
        124 => seek_by(5.0),
        3 => toggle_full_screen(),
        _ => return false,
    }
    true
}

fn toggle() {
    with(|s| {
        if let Some(p) = &s.player {
            p.toggle();
        }
    });
    refresh();
}

fn seek_by(d: f64) {
    with(|s| {
        if let Some(p) = &s.player {
            p.seek_by(d);
        }
    });
    refresh();
}

fn on_seek_slider(v: f64) {
    let dragging = MainThreadMarker::new()
        .and_then(|m| NSApplication::sharedApplication(m).currentEvent())
        .is_some_and(|e| {
            matches!(
                e.r#type(),
                NSEventType::LeftMouseDown | NSEventType::LeftMouseDragged
            )
        });
    with(|s| {
        s.dragging = dragging;
        if !dragging && let Some(p) = &s.player {
            p.seek_to(v * p.duration());
        }
    });
}

/// Seek to an absolute time (the skip notice's Undo).
pub(crate) fn seek_to(t: f64) {
    with(|s| {
        if let Some(p) = &s.player {
            p.seek_to(t);
        }
    });
    refresh();
}

fn set_quality(i: usize) {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let Some(&(_, h)) = QUALITIES.get(i) else {
        return;
    };
    let at = with(|s| {
        s.height = h;
        s.player.take().map(|p| p.position())
    })
    .flatten();
    if let Err(e) = launch(mtm, at) {
        show_error(mtm, &e);
    }
}

fn toggle_full_screen() {
    let Some(host) = with(|s| s.host.clone()) else {
        return;
    };
    if host.isInFullScreenMode() {
        // SAFETY: plain AppKit call, no options.
        unsafe { host.exitFullScreenModeWithOptions(None) };
    } else if let Some(screen) = host.window().and_then(|w| w.screen()) {
        // SAFETY: plain AppKit call, no options.
        let _ = unsafe { host.enterFullScreenMode_withOptions(&screen, None) };
    }
}

fn retry() {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let Some(id) = with(|s| {
        if let Some(n) = s.notice.take() {
            n.line.removeFromSuperview();
            for b in n.buttons {
                b.removeFromSuperview();
            }
        }
        s.id.clone()
    }) else {
        return;
    };
    let _ = mtm;
    fetch(id);
}

fn open_browser() {
    if let Some(id) = with(|s| s.id.clone())
        && let Some(u) = NSURL::URLWithString(&NSString::from_str(&format!(
            "https://www.youtube.com/watch?v={id}"
        )))
    {
        NSWorkspace::sharedWorkspace().openURL(&u);
    }
}

/// The plan's error table (§6): one plain line, and Retry or Open in browser where they help.
pub(crate) fn error_line(e: &YtError) -> (&'static str, bool, bool) {
    // (line, retry, open in browser)
    match e {
        YtError::Offline => ("You're offline. Downloads still play.", true, false),
        YtError::Timeout | YtError::Network(_) => ("YouTube is slow to answer.", true, false),
        YtError::RateLimited => (
            "YouTube asked Mica to slow down. Try again in a few minutes.",
            true,
            false,
        ),
        YtError::BotCheck(_) | YtError::StreamForbidden | YtError::Http(_) => (
            "YouTube wants to check this connection. Try again, or open it in your browser.",
            true,
            true,
        ),
        YtError::AgeRestricted => (
            "Needs a signed-in YouTube account (coming in 1.1).",
            false,
            true,
        ),
        YtError::Private => ("This video is private.", false, false),
        YtError::Removed(_) => ("This video was removed or isn't available.", false, false),
        YtError::MembersOnly => ("This video is for channel members.", false, true),
        YtError::GeoBlocked => ("Not available in your region.", false, false),
        YtError::LiveUpcoming(_) | YtError::Premiere(_) => {
            ("This hasn't started yet. Try again later.", true, false)
        }
        YtError::Parse(_) | YtError::TooDeep | YtError::TooLarge => (
            "YouTube changed something. Mica is checking for a fix.",
            true,
            false,
        ),
        _ => ("This video can't play in Mica yet.", false, true),
    }
}

fn show_error(mtm: MainThreadMarker, e: &YtError) {
    eprintln!("mica: playback: {}", data::err_kind(e));
    let (line, retry, browser) = error_line(e);
    with(|s| {
        s.player = None;
        let t: &AnyObject = &s.target;
        let l = label(mtm, line, 15.0, true, BADGE_INK);
        l.setAlignment(NSTextAlignment::Center);
        l.setAccessibilityRole(Some(unsafe { NSAccessibilityStaticTextRole }));
        s.host.addSubview(&l);
        let mut buttons = Vec::new();
        for (show, title, action) in [
            (retry, "Try again", sel!(retryPlay:)),
            (browser, "Open in browser", sel!(openInBrowser:)),
        ] {
            if show {
                let b = pill_button(mtm, title, Some(t), action, false);
                s.host.addSubview(&b);
                buttons.push(b);
            }
        }
        s.notice = Some(Notice { line: l, buttons });
    });
    relayout();
}

fn fmt_time(s: f64) -> String {
    let s = s as u64;
    let (h, m, s) = (s / 3600, s / 60 % 60, s % 60);
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

/// Every 0.5 s: controls, the stall nudge (each second), progress saving, autoplay.
fn tick() {
    refresh();
    #[cfg(feature = "test-hooks")]
    test_hooks();
    let mut autoplay = None;
    let mut save = None;
    with(|s| {
        s.ticks += 1;
        // The page and comments leave freed heap behind; give it back once they are in.
        if s.ticks == 8 || s.ticks.is_multiple_of(10) {
            crate::release_free_memory_soon();
        }
        let Some(p) = &s.player else { return };
        if s.ticks.is_multiple_of(2) && p.tick() {
            eprintln!("mica: playback nudged after a freeze");
        }
        let (pos, dur) = (p.position(), p.duration());
        if let Some(to) = crate::sponsor::tick(&s.host, pos, dur) {
            p.seek_to(to);
        }
        if (pos - s.saved_at).abs() >= SAVE_EVERY_S && pos > 1.0 {
            s.saved_at = pos;
            save = Some((s.id.clone(), pos, dur));
        }
        if p.ended() && !s.ended_handled {
            s.ended_handled = true;
            save = Some((s.id.clone(), dur, dur));
            autoplay = CHAIN.with_borrow(|c| pick_autoplay(s.next.as_deref(), c));
        }
    });
    if let Some((id, pos, dur)) = save
        && !state::get::<HistoryPaused>()
        && !state::get::<PrivateSession>()
    {
        state::write(move |s| s.save_progress(&id, pos, dur));
    }
    if let Some(next) = autoplay.filter(|_| state::get::<Autoplay>()) {
        AUTOPLAYED.set(true);
        crate::with_app(|d| d.navigate(Route::Watch(next)));
    }
}

fn refresh() {
    with(|s| {
        let (Some(p), Some(c)) = (&s.player, &s.controls) else {
            return;
        };
        let (pos, dur) = (p.position(), p.duration());
        c.play.setAttributedTitle(&crate::ui::attributed(
            if p.is_playing() { "Pause" } else { "Play" },
            13.0,
            true,
            BADGE_INK,
        ));
        c.time.setStringValue(&NSString::from_str(&format!(
            "{} / {}",
            fmt_time(pos),
            fmt_time(dur)
        )));
        if !s.dragging && dur > 0.0 {
            c.seek.setDoubleValue(pos / dur);
        }
    });
}

/// Fit the video to the view and put the controls along the bottom.
pub(crate) fn relayout() {
    with(|s| {
        let b = s.host.bounds();
        let (w, h) = (b.size.width, b.size.height);
        if let Some(p) = &s.player {
            objc2_quartz_core::CATransaction::begin();
            objc2_quartz_core::CATransaction::setDisableActions(true);
            p.layer().setFrame(b);
            objc2_quartz_core::CATransaction::commit();
        }
        if let Some(n) = &s.notice {
            n.line
                .setFrame(rect(20.0, h / 2.0 - 30.0, (w - 40.0).max(0.0), 22.0));
            let mut x = w / 2.0 - 40.0 * n.buttons.len() as f64 - 10.0;
            for btn in &n.buttons {
                let bw = btn.attributedTitle().size().width.ceil() + 32.0;
                btn.setFrame(rect(x, h / 2.0 + 4.0, bw, 36.0));
                x += bw + 8.0;
            }
        }
        if let Some(c) = &s.controls {
            let y = h - BAR_H;
            c.play.setFrame(rect(8.0, y + 6.0, 64.0, 32.0));
            c.full.setFrame(rect(w - 108.0, y + 6.0, 100.0, 32.0));
            c.quality.setFrame(rect(w - 208.0, y + 9.0, 92.0, 26.0));
            c.volume.setFrame(rect(w - 300.0, y + 12.0, 84.0, 20.0));
            c.time.setFrame(rect(76.0, y + 13.0, 110.0, 18.0));
            c.seek
                .setFrame(rect(190.0, y + 12.0, (w - 190.0 - 308.0).max(40.0), 20.0));
            crate::sponsor::layout(c.seek.frame(), y);
        }
    });
}

/// Leaving the Watch screen: stop the player, drop the layer, remove timer and monitors
/// (plan §7 "Releasing memory").
pub(crate) fn stop() {
    let Some(mut s) = SESSION.with_borrow_mut(Option::take) else {
        return;
    };
    if let Some(p) = &s.player
        && !state::get::<HistoryPaused>()
        && !state::get::<PrivateSession>()
    {
        let (id, pos, dur) = (s.id.clone(), p.position(), p.duration());
        if pos > 1.0 {
            state::write(move |st| st.save_progress(&id, pos, dur));
        }
    }
    if let Some(t) = s.timer.take() {
        t.invalidate();
    }
    if let Some(m) = s.key_monitor.take() {
        // SAFETY: `m` came from addLocalMonitor.
        unsafe { NSEvent::removeMonitor(&m) };
    }
    if let Some(o) = s.hide_obs.take() {
        // SAFETY: observer token from addObserverForName.
        unsafe { NSNotificationCenter::defaultCenter().removeObserver(o.as_ref()) };
    }
    if s.host.isInFullScreenMode() {
        // SAFETY: plain AppKit call, no options.
        unsafe { s.host.exitFullScreenModeWithOptions(None) };
    }
    crate::sponsor::end();
    drop(s.player.take());
    s.host.removeFromSuperview();
    // Segment buffers freed by the player leave dirty pages; hand them back now and
    // again once the next screen has loaded.
    crate::release_free_memory_soon();
    crate::runtime().spawn(async {
        tokio::time::sleep(std::time::Duration::from_secs(5)).await;
        crate::release_free_memory_soon();
    });
}

/// Playback gate runs: `MICA_PLAY_LOG=1` prints position, buffer and stalls once a
/// second; `MICA_PLAY_LEAVE_AFTER=<s>` goes Home after that many seconds of playback.
#[cfg(feature = "test-hooks")]
fn test_hooks() {
    thread_local!(static N: std::cell::Cell<u32> = const { std::cell::Cell::new(0) });
    let n = N.with(|n| {
        n.set(n.get() + 1);
        n.get()
    });
    let line = with(|s| {
        s.player.as_ref().map(|p| {
            format!(
                "play t={} pos={:.1} ahead={:.1} stalls={} buffer={} playing={}",
                n / 2,
                p.position(),
                p.buffered_ahead(),
                p.stalls(),
                p.buffer(),
                p.is_playing()
            )
        })
    })
    .flatten();
    if let Some(l) = line
        && n.is_multiple_of(2)
        && std::env::var_os("MICA_PLAY_LOG").is_some()
    {
        eprintln!("{l}");
    }
    let leave = std::env::var("MICA_PLAY_LEAVE_AFTER")
        .ok()
        .and_then(|v| v.parse::<u32>().ok());
    if leave.is_some_and(|l| n == l * 2) {
        eprintln!("play leaving");
        crate::with_app(|d| d.navigate(Route::Home));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn autoplay_skips_videos_already_in_the_chain() {
        let chain = vec!["a".to_owned(), "b".to_owned()];
        assert_eq!(pick_autoplay(Some("a"), &chain), None);
        assert_eq!(pick_autoplay(Some("c"), &chain).as_deref(), Some("c"));
        assert_eq!(pick_autoplay(None, &chain), None);
    }

    #[test]
    fn errors_map_to_the_plan_table() {
        assert!(error_line(&YtError::AgeRestricted).0.contains("signed-in"));
        assert!(!error_line(&YtError::Private).1);
        assert!(error_line(&YtError::NoPlayableFormat).2);
        assert!(error_line(&YtError::Offline).1);
        assert_eq!(fmt_time(3735.0), "1:02:15");
    }
}
