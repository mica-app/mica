//! The Watch screen's player: video view, controls, keys, progress saving and the error
//! row (technical plan §4, §6 error table, §7). One session at a time; everything runs on
//! the main thread.

use std::cell::RefCell;
use std::ptr::NonNull;

use mica_core::settings::{
    Autoplay, BackgroundPlay, CaptionsDefault, DefaultQuality, DefaultSpeed, HoldSpace2x, Quality,
    ResumePlayback, SkipSeconds, SleepDefaultTime, SmartQuality, SpeedPerChannel,
};
use mica_yt::YtError;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2::{ClassType, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::*;
use objc2_foundation::*;

use crate::keys::Act;
use crate::player::{self, Height, Player};
use crate::sleep;
use crate::system::{self, Pip};
use crate::theme::*;
use crate::ui::{Route, label, pill_button, rect, text_button};
use crate::{data, guard, state};

/// The strip under the picture that holds the timeline and buttons.
pub(crate) const STRIP_H: f64 = 82.0;
/// In the corner player the strip shrinks to the line under the picture that seeks.
pub(crate) const SEEK_LINE: f64 = 16.0;

thread_local!(static MINI: std::cell::Cell<bool> = const { std::cell::Cell::new(false) });

/// The corner player shows only a seek line under the picture; its other controls are
/// the hover overlay in `corner.rs`.
pub(crate) fn set_mini(on: bool) {
    MINI.set(on);
}

thread_local! {
    /// Where the video came from while it fills the screen.
    static FULL_FROM: std::cell::RefCell<Option<Retained<NSView>>> =
        const { std::cell::RefCell::new(None) };
    /// Full screen began with the video, so it ends with it.
    static FULL_WINDOW: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// The video fills the screen: a view over the page in the window's own full screen, so
/// swiping between spaces and Mission Control work as in any app.
pub(crate) fn is_full_screen() -> bool {
    FULL_FROM.with_borrow(Option::is_some)
}

/// `hit` is one of the controls (or inside one) while full screen has hidden them.
fn faded_control(host: &NSView, hit: &NSView) -> bool {
    SESSION.with(|c| {
        let Ok(s) = c.try_borrow() else { return false };
        let Some(s) = s.as_ref() else { return false };
        let Some(c) = s.controls.as_ref().filter(|_| s.fs && !s.shown) else {
            return false;
        };
        let mut v = Some(objc2::Message::retain(hit));
        while let Some(x) = v {
            if std::ptr::eq(&*x, host) {
                return false;
            }
            if c.views().iter().any(|k| std::ptr::eq(*k, &*x)) || crate::cinema::is_button(&x) {
                return true;
            }
            // SAFETY: property read on the main thread.
            v = unsafe { x.superview() };
        }
        false
    })
}

fn strip_height(_host: &NSView) -> f64 {
    if is_full_screen() {
        0.0
    } else if MINI.get() {
        SEEK_LINE
    } else {
        STRIP_H
    }
}
const SAVE_EVERY_S: f64 = 5.0;
const QUALITIES: [(&str, Height); 7] = [
    ("Auto", Height::Auto),
    ("2160p", Height::Fixed(2160)),
    ("1440p", Height::Fixed(1440)),
    ("1080p", Height::Fixed(1080)),
    ("720p", Height::Fixed(720)),
    ("480p", Height::Fixed(480)),
    ("360p", Height::Fixed(360)),
];

/// The quality-menu entries above 1080, in menu order (see `hires.rs`).
pub(crate) const TALL_HEIGHTS: [u32; 2] = [2160, 1440];

/// Heights above 1080 the current video's master carries.
pub(crate) fn tall_heights() -> Vec<u32> {
    with(|s| s.raw_master.as_deref().map(mica_yt::hls::tall_vp9_heights))
        .flatten()
        .unwrap_or_default()
}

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

        /// The click that brings Mica to the front does not pause the video. Test windows are
        /// never in front, so they take it.
        #[unsafe(method(acceptsFirstMouse:))]
        fn accepts_first_mouse(&self, _e: Option<&NSEvent>) -> bool {
            std::env::var_os("MICA_TEST_WINDOW").is_some()
        }

        /// Controls that have faded out in full screen give their clicks to the picture.
        #[unsafe(method(hitTest:))]
        fn hit_test(&self, p: NSPoint) -> *mut NSView {
            // SAFETY: calling the superclass implementation.
            let hit: *mut NSView = unsafe { msg_send![super(self), hitTest: p] };
            // SAFETY: AppKit gives a live view or nil.
            match unsafe { hit.as_ref() } {
                Some(v) if !std::ptr::eq(v, &**self) && faded_control(self, v) => {
                    (&**self as *const NSView).cast_mut()
                }
                _ => hit,
            }
        }

        /// A trackpad pinch on the picture zooms it (zoom.rs).
        #[unsafe(method(magnifyWithEvent:))]
        fn magnify(&self, e: &NSEvent) {
            guard(|| {
                let at = self.convertPoint_fromView(e.locationInWindow(), None);
                if MINI.get() || !has_player() || at.y > pic_rect(self).size.height {
                    // SAFETY: calling the superclass implementation.
                    let _: () = unsafe { msg_send![super(self), magnifyWithEvent: e] };
                    return;
                }
                let pic = pic_rect(self);
                let from_middle = NSPoint::new(
                    at.x - pic.size.width / 2.0,
                    at.y - pic.size.height / 2.0,
                );
                let ended = e.phase().contains(NSEventPhase::Ended)
                    || e.phase().contains(NSEventPhase::Cancelled);
                crate::zoom::pinch(e.magnification(), from_middle, ended);
                relayout();
            })
        }

        /// Two fingers on a zoomed picture move it; otherwise the page scrolls.
        #[unsafe(method(scrollWheel:))]
        fn scroll_wheel(&self, e: &NSEvent) {
            guard(|| {
                let at = self.convertPoint_fromView(e.locationInWindow(), None);
                let over = !MINI.get() && has_player() && at.y <= pic_rect(self).size.height;
                if over
                    && e.hasPreciseScrollingDeltas()
                    && crate::zoom::pan(e.scrollingDeltaX(), e.scrollingDeltaY())
                {
                    relayout();
                    return;
                }
                // SAFETY: calling the superclass implementation.
                let _: () = unsafe { msg_send![super(self), scrollWheel: e] };
            })
        }

        /// A click on the picture plays or pauses; the second click of a double click undoes
        /// that and changes full screen, as on YouTube.
        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, e: &NSEvent) {
            guard(|| {
                let at = self.convertPoint_fromView(e.locationInWindow(), None);
                let on_picture = at.y < pic_rect(self).size.height;
                if MINI.get() || !on_picture || !has_player() {
                    // SAFETY: calling the superclass implementation.
                    let _: () = unsafe { msg_send![super(self), mouseDown: e] };
                    return;
                }
                match e.clickCount() {
                    1 => act(Act::PlayPause),
                    2 if e.modifierFlags().contains(NSEventModifierFlags::Option) => {
                        toggle();
                        act(Act::ZoomFill);
                    }
                    2 => {
                        toggle();
                        toggle_full_screen();
                    }
                    _ => {}
                }
            })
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
                            // Turning it up means the person wants to hear it.
                            if p.muted() && s.doubleValue() > 0.0 && !kept_silent() {
                                p.set_muted(false);
                            }
                        }
                    });
                    refresh();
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

        #[unsafe(method(cycleSpeed:))]
        fn cycle_speed(&self, s: Option<&NSButton>) {
            guard(|| {
                if let Some(b) = s {
                    speed_menu(b)
                }
            })
        }

        #[unsafe(method(goLive:))]
        fn go_live(&self, _s: Option<&AnyObject>) {
            guard(go_live)
        }

        #[unsafe(method(nextVideo:))]
        fn next_video(&self, _s: Option<&AnyObject>) {
            guard(|| {
                if let Some(m) = MainThreadMarker::new() {
                    run_act(m, Act::NextVideo)
                }
            })
        }

        #[unsafe(method(toggleMute:))]
        fn toggle_mute(&self, _s: Option<&AnyObject>) {
            guard(|| {
                if let Some(m) = MainThreadMarker::new() {
                    run_act(m, Act::Mute)
                }
            })
        }

        #[unsafe(method(theatre:))]
        fn theatre(&self, _s: Option<&AnyObject>) {
            guard(|| act(Act::Theatre))
        }

        #[unsafe(method(fullScreen:))]
        fn full_screen(&self, _s: Option<&AnyObject>) {
            guard(toggle_full_screen)
        }

        #[unsafe(method(retryPlay:))]
        fn retry_play(&self, _s: Option<&AnyObject>) {
            guard(retry)
        }

        #[unsafe(method(togglePip:))]
        fn toggle_pip_action(&self, _s: Option<&AnyObject>) {
            guard(toggle_pip)
        }

        #[unsafe(method(captionsMenu:))]
        fn captions_menu(&self, b: Option<&NSPopUpButton>) {
            guard(|| {
                if let Some(b) = b {
                    let i = b.indexOfSelectedItem().max(0) as usize;
                    with(|s| {
                        let Some(p) = &s.player else { return };
                        if i > p.captions().len() + crate::captions_yt::count() {
                            return;
                        }
                        set_caption(p, i.checked_sub(1));
                        s.caption_choice = Some(i.checked_sub(1));
                        if i > 0 {
                            s.last_caption = i - 1;
                        }
                    });
                }
            })
        }

        #[unsafe(method(openInBrowser:))]
        fn open_in_browser(&self, _s: Option<&AnyObject>) {
            guard(open_browser)
        }
    }
);

struct Controls {
    play: Retained<NSButton>,
    next: Retained<NSButton>,
    mute: Retained<NSButton>,
    seek: Retained<NSSlider>,
    time: Retained<NSTextField>,
    volume: Retained<NSSlider>,
    quality: Retained<NSPopUpButton>,
    captions: Retained<NSPopUpButton>,
    pip: Retained<NSButton>,
    /// AirPlay; the system's own picker, hidden (so asleep) while the controls are away.
    air: Retained<objc2_av_kit::AVRoutePickerView>,
    full: Retained<NSButton>,
    wide: Retained<NSButton>,
    speed: Retained<NSButton>,
    /// Live streams: jump to the live edge.
    go_live: Retained<NSButton>,
    chapter: Retained<NSTextField>,
    /// Gaps drawn over the timeline at each chapter start.
    gaps: std::cell::RefCell<Vec<Retained<objc2_quartz_core::CALayer>>>,
    /// Click-through view over the timeline that carries the gaps: the slider redraws its
    /// own layers on every value change and took foreign ones with it.
    gap_view: Retained<NSView>,
    /// Full screen: darkens the picture under the controls, so they show on a bright video.
    shade: Retained<objc2_quartz_core::CAGradientLayer>,
    /// The whole timeline, light behind the part that has played, so it shows on any picture.
    rail: Retained<NSView>,
    /// The part of the rail that has played.
    played: Retained<objc2_quartz_core::CALayer>,
}

struct Notice {
    line: Retained<NSTextField>,
    buttons: Vec<Retained<NSButton>>,
    /// Failed for want of a connection: tried again by itself when it is back.
    offline: bool,
}

struct Session {
    id: String,
    next: Option<String>,
    host: Retained<VideoHost>,
    /// The dark rounded backdrop of the picture; the strip under it stays clear.
    pic: Retained<objc2_quartz_core::CALayer>,
    target: Retained<PlayTarget>,
    controls: Option<Controls>,
    notice: Option<Notice>,
    player: Option<Player>,
    raw_master: Option<String>,
    /// Route 2 synthesized local HLS video/audio playlists (`mica-hls://local/{video,audio}.m3u8`).
    local_playlists: Option<(String, String)>,
    /// Completed local download on disk when playing offline.
    local_path: Option<std::path::PathBuf>,
    /// The storyboard answer that came with `raw_master`, and when both were fetched.
    spec: Option<String>,
    stream_at: std::time::Instant,
    /// A live stream: no resume position, the timeline is the part that can be rewound.
    live: bool,
    height: Height,
    /// The network proved too slow for Auto without its lowest sizes.
    low_ok: bool,
    timer: Option<Retained<NSTimer>>,
    rate: f64,
    ticks: u32,
    dragging: bool,
    saved_at: f64,
    key_monitor: Option<Retained<AnyObject>>,
    hide_obs: Option<Retained<ProtocolObject<dyn NSObjectProtocol>>>,
    ended_handled: bool,
    /// The channel of this video, once the page knows it (per-channel speed).
    channel: Option<String>,
    /// The person chose a speed for this video: the default or the channel's no longer applies.
    speed_touched: bool,
    /// Space or a click before the stream was ready: start paused.
    hold: bool,
    /// Held from a place part way in: it plays until its first picture, then pauses, so
    /// the picture is the frame at that second and not the segment's start.
    pause_after_first: bool,
    pip: Option<Pip>,
    captions_checked: bool,
    last_caption: usize,
    /// The user's pick (`Some(None)` is off); kept across quality changes.
    caption_choice: Option<Option<usize>>,
    chapters: Vec<(u64, String)>,
    gap_for: (f64, f64),
    /// Full screen as of the last layout, and ticks since the pointer last moved there.
    fs: bool,
    idle: u32,
    shown: bool,
    mouse: (f64, f64),
}

thread_local! {
    /// Where to resume when the PiP window's return button reopens the Watch page.
    static RESUME_AT: RefCell<Option<(String, f64)>> = const { RefCell::new(None) };
    /// Videos played in the current autoplay chain; a manual open starts a new chain.
    static CHAIN: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
    static AUTOPLAYED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static AUDIO_ONLY: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// A profile switch: nothing carries over from the old profile's playing (the chain of
/// autoplayed videos, where to resume, what a space kept).
pub(crate) fn reset_profile() {
    RESUME_AT.with_borrow_mut(|r| *r = None);
    CHAIN.with_borrow_mut(Vec::clear);
    AUTOPLAYED.set(false);
    SPACE_START.with_borrow_mut(|r| *r = None);
    STREAM_OFFER.with_borrow_mut(|r| *r = None);
}

#[cfg(test)]
pub(crate) fn test_fill() {
    RESUME_AT.with_borrow_mut(|r| *r = Some(("a".into(), 3.0)));
    CHAIN.with_borrow_mut(|c| c.push("a".into()));
}

#[cfg(test)]
pub(crate) fn test_holds() -> bool {
    RESUME_AT.with_borrow(Option::is_some) || CHAIN.with_borrow(|c| !c.is_empty())
}

/// Whether audio-only playback mode is active.
pub(crate) fn is_audio_only() -> bool {
    AUDIO_ONLY.get()
}

/// The next video to autoplay, unless it was already played in this chain (Up next of
/// two videos can point at each other).
fn pick_autoplay(next: Option<&str>, chain: &[String]) -> Option<String> {
    next.filter(|n| !chain.iter().any(|c| c == n))
        .map(str::to_owned)
}

thread_local! {
    /// Focus got to a control by Tab: then Space presses it. A mouse click clears this,
    /// and Space plays or pauses again.
    static KEYBOARD_NAV: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

thread_local! {
    /// Set by a space swap: the next `start` of this video begins at the second, paused or not.
    static SPACE_START: RefCell<Option<(String, f64, bool)>> = const { RefCell::new(None) };
    /// The stream answer a space kept for its video, used instead of asking again.
    static STREAM_OFFER: RefCell<Option<crate::spaces::Stream>> = const { RefCell::new(None) };
}

thread_local!(static SESSION: RefCell<Option<Session>> = const { RefCell::new(None) });

fn with<R>(f: impl FnOnce(&mut Session) -> R) -> Option<R> {
    SESSION.with_borrow_mut(|s| s.as_mut().map(f))
}

/// A new video view for the Watch screen; playback starts when the master arrives.
/// `next` is the first Up next video, for autoplay.
pub(crate) fn start(mtm: MainThreadMarker, id: &str, next: Option<String>) -> Retained<VideoHost> {
    stop();
    end_held(id);
    if !AUTOPLAYED.replace(false) {
        CHAIN.with_borrow_mut(Vec::clear);
        if sleep::get() == sleep::Timer::Off {
            sleep::set(sleep::from_default(state::get::<SleepDefaultTime>()));
        }
    }
    CHAIN.with_borrow_mut(|c| c.push(id.to_owned()));
    // SAFETY: `init` on a freshly allocated view.
    let host: Retained<VideoHost> = unsafe { msg_send![VideoHost::alloc(mtm), init] };
    host.setWantsLayer(true);
    // A plain layer, not a view: AppKit puts view layers above foreign sublayers, so a
    // backdrop view would end up over the video.
    let pic = objc2_quartz_core::CALayer::layer();
    pic.setBackgroundColor(Some(&color(0x0D0D0D).CGColor()));
    pic.setCornerRadius(CARD_RADIUS);
    if let Some(root) = host.layer() {
        root.insertSublayer_atIndex(&pic, 0);
    }
    // SAFETY: `init` on a freshly allocated object.
    let target: Retained<PlayTarget> = unsafe { msg_send![PlayTarget::alloc(mtm), init] };
    SESSION.with_borrow_mut(|s| {
        *s = Some(Session {
            id: id.to_owned(),
            next,
            host: host.clone(),
            pic,
            target,
            controls: None,
            notice: None,
            player: None,
            raw_master: None,
            local_playlists: None,
            local_path: None,
            spec: None,
            stream_at: std::time::Instant::now(),
            live: false,
            height: height_setting(),
            low_ok: false,
            timer: None,
            rate: 0.5,
            ticks: 0,
            dragging: false,
            saved_at: 0.0,
            key_monitor: None,
            hide_obs: None,
            ended_handled: false,
            channel: None,
            speed_touched: false,
            hold: false,
            pause_after_first: false,
            pip: None,
            captions_checked: false,
            last_caption: 0,
            caption_choice: None,
            chapters: Vec::new(),
            gap_for: (0.0, 0.0),
            fs: false,
            idle: 0,
            shown: true,
            mouse: (0.0, 0.0),
        });
    });
    if let Some((sid, pos, playing)) = SPACE_START.take()
        && sid == id
    {
        if pos > 1.0 {
            RESUME_AT.set(Some((sid, pos)));
        }
        if !playing {
            with(|s| s.hold = true);
        }
    }
    #[cfg(feature = "test-hooks")]
    if std::env::var_os("MICA_NO_PLAY").is_some() {
        return host;
    }
    // Keys work from the first frame of the page, while the stream is still loading.
    install_runtime(mtm);
    let local = playable_local(id);
    if local.is_none() {
        crate::sponsor::begin(id);
    }
    fetch(id.to_owned(), local);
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

struct ReadyStream {
    raw: String,
    local_playlists: Option<(String, String)>,
    live: bool,
}

fn fetch(id: String, local: Option<std::path::PathBuf>) {
    if let Some(path) = local {
        crate::on_main(move |d| {
            if with(|s| s.id == id).unwrap_or(false) {
                with(|s| s.local_path = Some(path));
                if let Err(e) = launch(d.mtm(), None) {
                    show_error(d.mtm(), &e);
                }
            }
        });
        return;
    }
    if let Some(st) = STREAM_OFFER.take().filter(|st| st.id == id && st.fresh()) {
        crate::on_main(move |d| {
            crate::preview::set_storyboard(&st.id, st.spec.as_deref());
            with(|s| {
                s.spec = st.spec.clone();
                s.stream_at = st.at;
            });
            begin(
                d.mtm(),
                &st.id,
                Ok(ReadyStream {
                    raw: st.raw,
                    local_playlists: None,
                    live: false,
                }),
            );
        });
        return;
    }
    crate::runtime().spawn(async move {
        let r = data::playable_full(&id).await;
        let (r, spec, tracks) = match r {
            Ok(f) => (
                Ok(ReadyStream {
                    raw: f.master,
                    local_playlists: f.local_playlists,
                    live: f.live,
                }),
                f.storyboard,
                f.captions,
            ),
            Err(e) => (Err(e), None, Vec::new()),
        };
        crate::on_main(move |d| {
            let mtm = d.mtm();
            crate::captions_yt::offer(&id, tracks);
            crate::preview::set_storyboard(&id, spec.as_deref());
            with(|s| {
                if s.id == id {
                    s.spec = spec;
                    s.stream_at = std::time::Instant::now();
                }
            });
            begin(mtm, &id, r);
        });
    });
}

fn begin(mtm: MainThreadMarker, id: &str, r: Result<ReadyStream, YtError>) {
    if with(|s| s.id != id).unwrap_or(true) {
        return;
    }
    match r {
        Ok(stream) => {
            with(|s| {
                s.raw_master = Some(stream.raw);
                s.local_playlists = stream.local_playlists;
                s.live = stream.live;
            });
            if let Err(e) = launch(mtm, None) {
                show_error(mtm, &e);
            }
        }
        Err(e) => show_error(mtm, &e),
    }
}

/// Build the player for the current height at `at` (or the saved position).
fn launch(mtm: MainThreadMarker, at: Option<f64>) -> Result<(), YtError> {
    let Some((id, raw, local_playlists, local_path, height, host, live)) = with(|s| {
        (
            s.id.clone(),
            s.raw_master.clone(),
            s.local_playlists.clone(),
            s.local_path.clone(),
            s.height,
            s.host.clone(),
            s.live,
        )
    }) else {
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
    let is_local = local_path.as_ref().is_some_and(|p| p.is_file());
    let returned = RESUME_AT
        .with_borrow_mut(Option::take)
        .filter(|(rid, _)| *rid == id)
        .map(|(_, t)| t);
    // A live stream starts at its live edge, whatever was saved or asked for.
    let live = live && !is_local;
    let start = at.or(returned).filter(|_| !live).unwrap_or_else(|| {
        if state::get::<ResumePlayback>() && !live {
            state::read_now(|s| s.resume_position(&id))
                .flatten()
                .unwrap_or(0.0)
        } else {
            0.0
        }
    });
    #[cfg(feature = "test-hooks")]
    eprintln!("test: player starts at {start:.1}");
    let p = if let Some(path) = local_path.as_ref().filter(|p| p.is_file()) {
        crate::timed("Player::new_local", || Player::new_local(mtm, path, start))
    } else {
        let raw = raw.ok_or(YtError::NoPlayableFormat)?;
        let low_ok = with(|s| s.low_ok).unwrap_or(false);
        let audio_only = is_audio_only();
        let master = match crate::timed("prepare master", || {
            player::prepare_with(&raw, height, low_ok, audio_only)
        }) {
            Ok(m) => m,
            Err(YtError::NoPlayableFormat) if audio_only => {
                AUDIO_ONLY.set(false);
                crate::timed("prepare master", || {
                    player::prepare_with(&raw, height, low_ok, false)
                })?
            }
            Err(e) => return Err(e),
        };
        #[cfg(feature = "test-hooks")]
        if std::env::var_os("MICA_TEST_QUALITY").is_some() {
            let show = |t: &str| {
                mica_yt::hls::variants(t)
                    .iter()
                    .map(|v| {
                        format!(
                            "{}x{}@{} {}k {}",
                            v.width,
                            v.height,
                            v.fps.unwrap_or(0.0),
                            v.bandwidth / 1000,
                            v.codecs.split(',').next().unwrap_or("")
                        )
                    })
                    .collect::<Vec<_>>()
                    .join(" | ")
            };
            eprintln!(
                "route: {} asks={height:?} raw=[{}] given=[{}]",
                if local_playlists.is_some() {
                    "dash-synth"
                } else {
                    "hls"
                },
                show(&raw),
                show(&master)
            );
        }
        let backing = host.window().map_or(2.0, |w| w.backingScaleFactor());
        let lines = match height {
            Height::Fixed(h) => h,
            Height::Auto if state::get::<SmartQuality>() => {
                ((host.bounds().size.height * backing).ceil() as u32).clamp(360, 1080)
            }
            Height::Auto => 1080,
        };
        NSURLCache::sharedURLCache().setMemoryCapacity(0);
        crate::timed("Player::new", || {
            Player::new_with_playlists(mtm, master, local_playlists, start, lines)
        })
    };
    p.set_live(live);
    if with(|s| std::mem::take(&mut s.hold)).unwrap_or(false) {
        if start > 1.0 {
            with(|s| s.pause_after_first = true);
        } else {
            p.toggle();
        }
    }
    if let Some(root) = host.layer() {
        // SAFETY: nil clears the thumbnail.
        unsafe { root.setContents(None) };
        crate::zoom::attach(&root, p.layer());
    }
    // Nothing of the player shows before it has a picture: the page's poster stays.
    p.layer().setOpacity(0.0);
    with(|s| {
        if let Some(pip) = s.pip.take()
            && pip.active()
        {
            pip.stop();
        }
        s.player = Some(p);
        s.ended_handled = false;
        s.captions_checked = false;
    });
    start_speed();
    crate::cinema::sound_resume();
    crate::timed("first frame hook", await_first_frame);
    crate::timed("system install", system::install);
    // The controls come a turn later, so building the player and the strip do not add up
    // to one long block.
    crate::on_main(move |d| {
        if with(|s| s.id == id).unwrap_or(false) {
            crate::timed("controls", || build_controls(d.mtm()));
            crate::timed("runtime", || install_runtime(d.mtm()));
            crate::timed("relayout", relayout);
        }
    });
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
    let ink = BADGE_INK;
    let icon = |svg: &str, name: &str, action| {
        crate::playicons::button(mtm, svg, name, Some(t), action, BADGE_INK)
    };
    let play = icon(crate::playicons::PAUSE, "Pause", sel!(togglePlay:));
    play.setIdentifier(Some(ns_string!("pause")));
    let next = icon(crate::playicons::NEXT, "Next video", sel!(nextVideo:));
    let mute = icon(crate::playicons::speaker(3), "Mute", sel!(toggleMute:));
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
    let time = label(mtm, "0:00 / 0:00", 13.0, true, ink);
    let quality = NSPopUpButton::initWithFrame_pullsDown(
        NSPopUpButton::alloc(mtm),
        rect(0.0, 0.0, 90.0, 26.0),
        false,
    );
    for (name, _) in QUALITIES {
        quality.addItemWithTitle(&NSString::from_str(name));
    }
    quality.setAccessibilityLabel(Some(&NSString::from_str("Quality")));
    crate::hires::watch(mtm, &quality, "Uses more memory");
    // SAFETY: as above.
    unsafe {
        quality.setTarget(Some(t));
        quality.setAction(Some(sel!(qualityMenu:)));
    }
    let speed = text_button(mtm, "1x", Some(t), sel!(cycleSpeed:));
    speed.setAttributedTitle(&crate::ui::attributed("1x", 14.0, true, BADGE_INK));
    speed.setToolTip(Some(&NSString::from_str("Playback speed")));
    speed.setAccessibilityLabel(Some(&NSString::from_str("Playback speed")));
    let chapter = label(mtm, "", 13.0, false, 0xB8C0C4);
    let go_live = text_button(mtm, "Go live", Some(t), sel!(goLive:));
    go_live.setAttributedTitle(&crate::ui::attributed("Go live", 13.0, true, BADGE_INK));
    go_live.setWantsLayer(true);
    if let Some(l) = go_live.layer() {
        l.setCornerRadius(13.0);
        l.setBackgroundColor(Some(&color_a(0xFFFFFF, 0.18).CGColor()));
    }
    go_live.setHidden(true);
    let full = icon(crate::playicons::FULL, "Full screen", sel!(fullScreen:));
    let wide = icon(crate::playicons::WIDE, "Theatre mode", sel!(theatre:));
    let pip = icon(
        crate::playicons::PIP,
        "Picture in picture",
        sel!(togglePip:),
    );
    let air = crate::airplay::picker(
        mtm,
        with(|s| s.player.as_ref().map(|p| p.av().clone())).flatten(),
    );
    let captions = NSPopUpButton::initWithFrame_pullsDown(
        NSPopUpButton::alloc(mtm),
        rect(0.0, 0.0, 100.0, 26.0),
        false,
    );
    captions.addItemWithTitle(ns_string!("No captions"));
    captions.setEnabled(false);
    captions.setAccessibilityLabel(Some(&NSString::from_str("Captions")));
    // SAFETY: as above.
    unsafe {
        captions.setTarget(Some(t));
        captions.setAction(Some(sel!(captionsMenu:)));
    }
    let gap_view = crate::ui::skeleton::shape(mtm, 0.0);
    if let Some(l) = gap_view.layer() {
        l.setBackgroundColor(None);
    }
    for v in [
        &*play as &NSView,
        &next,
        &mute,
        &seek,
        &gap_view,
        &time,
        &volume,
        &quality,
        &captions,
        &pip,
        &air,
        &full,
        &wide,
        &speed,
        &go_live,
        &chapter,
    ] {
        host.addSubview(v);
    }
    crate::cinema::attach(mtm, &host);
    let rail = crate::ui::skeleton::shape(mtm, 3.0);
    if let Some(l) = rail.layer() {
        l.setBackgroundColor(Some(&color_a(0xFFFFFF, 0.30).CGColor()));
        l.setShadowColor(Some(&color(0x000000).CGColor()));
        l.setShadowOpacity(0.7);
        l.setShadowRadius(4.0);
        l.setShadowOffset(objc2_core_foundation::CGSize::new(0.0, 0.0));
    }
    let played = objc2_quartz_core::CALayer::new();
    played.setBackgroundColor(Some(&color(0xFFFFFF).CGColor()));
    played.setCornerRadius(3.0);
    if let Some(l) = rail.layer() {
        l.addSublayer(&played);
    }
    host.addSubview_positioned_relativeTo(&rail, NSWindowOrderingMode::Below, Some(&seek));
    let shade = objc2_quartz_core::CAGradientLayer::new();
    let (top, bottom) = (
        color_a(0x000000, 0.0).CGColor(),
        color_a(0x000000, 0.92).CGColor(),
    );
    let middle = color_a(0x000000, 0.55).CGColor();
    // SAFETY: CGColor objects are what the layer expects.
    unsafe {
        let as_obj =
            |c: &Retained<objc2_core_graphics::CGColor>| &*(&**c as *const _ as *const AnyObject);
        shade.setColors(Some(&objc2_foundation::NSArray::from_slice(&[
            as_obj(&top),
            as_obj(&middle),
            as_obj(&bottom),
        ])));
    }
    shade.setHidden(true);
    if let Some(root) = host.layer() {
        root.addSublayer(&shade);
    }
    if with(|s| s.local_path.is_some()).unwrap_or(false) {
        quality.setEnabled(false);
        quality.setToolTip(Some(&NSString::from_str("Playing offline download")));
    } else if let Some(i) = with(|s| QUALITIES.iter().position(|q| q.1 == s.height)).flatten() {
        quality.selectItemAtIndex(i as isize);
    }
    with(|s| {
        s.controls = Some(Controls {
            play,
            next,
            mute,
            seek,
            time,
            volume,
            quality,
            captions,
            pip,
            air,
            full,
            wide,
            speed,
            go_live,
            chapter,
            gaps: std::cell::RefCell::new(Vec::new()),
            gap_view,
            shade,
            rail,
            played,
        })
    });
}

fn make_timer(secs: f64) -> Retained<NSTimer> {
    let block = block2::RcBlock::new(|_t: NonNull<NSTimer>| guard(tick));
    // SAFETY: the block lives as long as the timer; it only touches main-thread state.
    unsafe { NSTimer::scheduledTimerWithTimeInterval_repeats_block(secs, true, &block) }
}

thread_local!(static WINDOW_HIDDEN: std::cell::Cell<bool> = const { std::cell::Cell::new(false) });

/// Is the app going on with the window closed: Background play is on and something plays.
pub(crate) fn keeps_playing() -> bool {
    state::get::<BackgroundPlay>()
        && (with(|s| s.player.as_ref().is_some_and(Player::is_playing)).unwrap_or(false)
            || crate::shorts::any_playing())
}

/// The window was closed (hidden) or came back. While hidden no picture is decoded: the
/// layer lets go of the player and the stream drops to 360p; both return with the window.
pub(crate) fn window_hidden(hidden: bool) {
    WINDOW_HIDDEN.set(hidden);
    crate::picture::hidden(hidden);
    with(|s| {
        if let Some(p) = &s.player {
            p.set_visible(!hidden);
        }
    });
}

/// Timer, key monitor and background-play observer, installed once per session.
fn install_runtime(mtm: MainThreadMarker) {
    let _ = mtm;
    if with(|s| s.timer.is_some()).unwrap_or(true) {
        return;
    }
    let timer = make_timer(0.5);
    let keys = block2::RcBlock::new(|e: NonNull<NSEvent>| -> *mut NSEvent {
        // SAFETY: AppKit passes a valid event for the call.
        let ev = unsafe { e.as_ref() };
        if ev.r#type() == NSEventType::LeftMouseDown {
            KEYBOARD_NAV.set(false);
            return e.as_ptr();
        }
        let taken = if ev.r#type() == NSEventType::KeyUp {
            ev.keyCode() == 49
                && SPACE.get().is_some()
                && MainThreadMarker::new().is_some_and(|m| guard(|| space_up(m)))
        } else {
            guard(|| on_key(ev))
        };
        if taken {
            std::ptr::null_mut()
        } else {
            e.as_ptr()
        }
    });
    // SAFETY: the handler returns the event or null to swallow it.
    let monitor = unsafe {
        NSEvent::addLocalMonitorForEventsMatchingMask_handler(
            NSEventMask::KeyDown | NSEventMask::KeyUp | NSEventMask::LeftMouseDown,
            &keys,
        )
    };
    let hide = block2::RcBlock::new(|_n: NonNull<NSNotification>| {
        guard(|| {
            if !state::get::<BackgroundPlay>() && !pip_on() {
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

/// The key's name as `keys::act` spells it: special keys by code, others by character.
fn key_name(ev: &NSEvent) -> Option<String> {
    let named = match ev.keyCode() {
        49 => "space",
        123 => "left",
        124 => "right",
        125 => "down",
        126 => "up",
        115 => "home",
        119 => "end",
        53 => "esc",
        43 => ",",
        47 => ".",
        44 => "/",
        _ => "",
    };
    if !named.is_empty() {
        return Some(named.to_owned());
    }
    let c = ev.charactersIgnoringModifiers()?.to_string().to_lowercase();
    (c.chars().count() == 1).then_some(c)
}

/// A text box someone can see and type in has the keyboard. The description and comments
/// are text views too (for selecting and copying), and a search box may keep the focus
/// after its page went away: neither may take the player's keys.
fn typing_in(r: &NSResponder) -> bool {
    r.downcast_ref::<NSText>()
        .is_some_and(|t| t.isEditable() && !t.isHiddenOrHasHiddenAncestor())
}

/// YouTube's keys while the video page or the corner player has a player and no text
/// field is being edited, whatever was clicked last.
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
    let responder = win.as_ref().and_then(|w| w.firstResponder());
    if ev.keyCode() == 48 {
        // Ctrl-Tab swaps space; it is not focus moving to a control.
        if !busy {
            KEYBOARD_NAV.set(true);
        }
        return false;
    }
    // In full screen the key window can be one of the window's own helpers, or none.
    let ours = with(|s| {
        let host = s.host.window();
        s.player.is_some()
            && (host == win
                || win
                    .as_ref()
                    .is_none_or(|w| w.parentWindow().is_some_and(|p| Some(p) == host)))
    })
    .unwrap_or(false);
    let editing = responder.as_ref().is_some_and(|r| typing_in(r));
    if busy || editing || !ours {
        return false;
    }
    // The page under the corner player owns Space, the arrows, Home and End.
    if MINI.get()
        && matches!(ev.keyCode(), 49 | 115 | 119 | 123..=126)
        && !crate::corner::pointer_over()
    {
        return false;
    }
    let on_button = responder
        .as_ref()
        .is_some_and(|r| r.isKindOfClass(NSButton::class()));
    if KEYBOARD_NAV.get() && on_button && matches!(ev.keyCode(), 49 | 36) {
        // Space on a button reached with the keyboard presses that button.
        if let Some(b) = responder
            .as_ref()
            .and_then(|r| r.downcast_ref::<NSButton>())
        {
            // Send its action directly: performClick runs a highlight loop that can stall
            // in a window that is not key.
            // SAFETY: the button's own target and action, on the main thread.
            unsafe {
                if let Some(a) = b.action() {
                    NSApplication::sharedApplication(mtm).sendAction_to_from(
                        a,
                        b.target().as_deref(),
                        Some(b),
                    );
                }
            }
            return true;
        }
        return false;
    }
    let Some(name) = key_name(ev) else {
        return false;
    };
    let shift = ev.modifierFlags().contains(NSEventModifierFlags::Shift);
    let keymap = crate::state::keymap();
    let rebound = |id: &str| {
        mica_core::commands::find(id)
            .filter(|c| keymap.is_changed(c.id))
            .map(|c| keymap.keys(c))
    };
    let Some(a) = crate::keys::act(&name, shift, &rebound) else {
        return false;
    };
    if a == Act::Leave && crate::zoom::active() {
        crate::zoom::reset();
        relayout();
        return true;
    }
    if a == Act::Leave && !is_full_screen() && !crate::keyhud::help_open() {
        return false;
    }
    if a == Act::PlayPause && name == "space" && state::get::<HoldSpace2x>() {
        space_down(ev.isARepeat());
        return true;
    }
    run_act(mtm, a);
    true
}

/// The picture's rectangle inside the video area (everything above the strip).
fn pic_rect(host: &NSView) -> NSRect {
    let b = host.bounds();
    let strip = strip_height(host);
    rect(0.0, 0.0, b.size.width, (b.size.height - strip).max(0.0))
}

fn say(mtm: MainThreadMarker, text: &str) {
    if let Some(host) = with(|s| s.host.clone()) {
        crate::keyhud::flash(mtm, &host, text, pic_rect(&host));
    }
}

/// Pointer moved or the knob is being dragged: show or hide the timeline picture.
pub(crate) fn preview_at(loc_in_window: Option<NSPoint>, dragged_to: Option<f64>) {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let info = with(|s| {
        let c = s.controls.as_ref()?;
        let p = s.player.as_ref().filter(|p| !p.is_live())?;
        let frac = match (dragged_to, loc_in_window) {
            (Some(f), _) => f,
            (None, Some(loc)) => {
                let q = c.seek.convertPoint_fromView(loc, None);
                let b = c.seek.bounds();
                if q.x < 0.0
                    || q.x > b.size.width
                    || q.y < -6.0
                    || q.y > b.size.height + 6.0
                    || c.seek.isHidden()
                {
                    return None;
                }
                ((q.x - 8.0) / (b.size.width - 16.0)).clamp(0.0, 1.0)
            }
            _ => return None,
        };
        let at = frac * p.duration();
        Some((
            s.host.clone(),
            c.seek.frame(),
            frac,
            p.duration(),
            chapter_at(&s.chapters, at).map(str::to_owned),
        ))
    })
    .flatten();
    match info {
        Some((host, seek, frac, dur, ch)) => {
            crate::preview::show(&host, seek, frac, dur, ch.as_deref(), mtm)
        }
        None => crate::preview::hide(),
    }
}

/// Run an action from outside the player (the corner player's buttons).
pub(crate) fn act(a: Act) {
    if let Some(m) = MainThreadMarker::new() {
        run_act(m, a);
    }
}

fn run_act(mtm: MainThreadMarker, a: Act) {
    if a != Act::Help {
        crate::keyhud::close_help();
    }
    let said: Option<String> = match a {
        Act::PlayPause => {
            if with(|s| {
                if s.player.is_none() {
                    s.hold = !s.hold;
                }
                s.player.is_none()
            })
            .unwrap_or(false)
            {
                return;
            }
            let was = with(|s| s.player.as_ref().is_some_and(Player::is_playing)).unwrap_or(false);
            toggle();
            if let Some(host) = with(|s| s.player.is_some().then(|| s.host.clone())).flatten() {
                let sign = if was {
                    crate::playicons::PAUSE
                } else {
                    crate::playicons::PLAY
                };
                crate::keyhud::pulse(&host, sign, pic_rect(&host));
            }
            None
        }
        Act::Seek(d) => {
            let d = crate::keys::skip_len(d, state::get::<SkipSeconds>());
            seek_by(f64::from(d));
            if let Some(host) = with(|s| s.player.is_some().then(|| s.host.clone())).flatten() {
                crate::keyhud::skipped(&host, f64::from(d), pic_rect(&host));
            }
            None
        }
        Act::Volume(d) => with(|s| {
            let p = s.player.as_ref()?;
            let v = (p.volume() + d as f32 / 100.0).clamp(0.0, 1.0);
            p.set_volume(v);
            if let Some(c) = &s.controls {
                c.volume.setDoubleValue(f64::from(v));
            }
            Some(format!("Volume {}%", (v * 100.0).round()))
        })
        .flatten(),
        Act::Mute => with(|s| {
            let p = s.player.as_ref()?;
            let to = !p.muted() || kept_silent();
            p.set_muted(to);
            Some(if to { "Muted" } else { "Sound on" }.to_owned())
        })
        .flatten(),
        Act::Speed(d) => with(|s| {
            let p = s.player.as_ref()?;
            let r = crate::keys::step_speed(p.speed().max(0.25), d);
            p.set_speed(r as f32);
            Some(r)
        })
        .flatten()
        .map(|r| {
            speed_chosen(r);
            format!("Speed {r}x")
        }),
        Act::Percent(n) => with(|s| {
            let p = s.player.as_ref()?;
            if p.is_live() {
                let (a, b) = p.seekable()?;
                p.seek_to(a + crate::keys::percent_position(n, b - a));
            } else {
                p.seek_near(crate::keys::percent_position(n, p.duration()));
            }
            Some(format!("{}%", u32::from(n) * 10))
        })
        .flatten(),
        Act::Start | Act::End => {
            with(|s| {
                let Some(p) = &s.player else { return };
                if p.is_live() {
                    // Start is the first second that can be rewound to, End is live.
                    match (a == Act::Start, p.seekable()) {
                        (true, Some((from, _))) => p.seek_to(from),
                        (false, _) => p.go_live(),
                        _ => {}
                    }
                } else {
                    p.seek_to(if a == Act::Start { 0.0 } else { p.duration() });
                }
            });
            refresh();
            Some(if a == Act::Start { "Start" } else { "End" }.into())
        }
        Act::Frame(d) => with(|s| {
            let p = s.player.as_ref().filter(|p| !p.is_playing())?;
            p.step_frame(d);
            Some(
                if d < 0 {
                    "Back one frame"
                } else {
                    "Forward one frame"
                }
                .to_owned(),
            )
        })
        .flatten(),
        Act::AudioOnly => {
            toggle_audio_only();
            None
        }
        Act::Captions => {
            toggle_captions();
            None
        }
        Act::Pip => {
            toggle_pip();
            None
        }
        Act::Full => {
            toggle_full_screen();
            None
        }
        Act::Cinema => {
            crate::cinema::toggle();
            None
        }
        Act::ZoomFill => {
            if !has_player() {
                return;
            }
            if !crate::zoom::toggle_fill() {
                relayout();
                say(mtm, "Whole picture");
                return;
            }
            relayout();
            // The bars drawn into the picture itself are found on the frame on screen.
            crate::frametext::when_ready(Some(crate::cinema::LOOK_SIZE), move |frame| {
                if let Some(c) = frame.and_then(|f| crate::cinema::crop_of_frame(&f)) {
                    crate::zoom::set_bars(c.rows, c.cols);
                }
                relayout();
                say(
                    mtm,
                    if crate::zoom::active_zoom() {
                        "Zoomed to fill"
                    } else {
                        "Already fills the screen"
                    },
                );
            });
            None
        }
        Act::Stats => {
            if !has_player() {
                return;
            }
            crate::stats_overlay::toggle();
            None
        }
        Act::CopyText => {
            crate::frametext::copy_from_frame();
            None
        }
        Act::Fill => {
            let on = with(|s| {
                let p = s.player.as_ref()?;
                Some(crate::cinema::toggle_fill(s.host.bounds().size, p.shape()?))
            })
            .flatten();
            relayout();
            on.map(|on| {
                if on {
                    "Fills the screen"
                } else {
                    "Whole picture"
                }
                .to_owned()
            })
        }
        Act::Leave => {
            if crate::keyhud::help_open() {
                crate::keyhud::close_help();
            } else {
                toggle_full_screen();
            }
            None
        }
        Act::Theatre => {
            let wide = crate::watch::toggle_wide();
            Some(if wide { "Wide video" } else { "Normal width" }.into())
        }
        Act::Mini => {
            toggle_mini();
            None
        }
        Act::NextVideo => {
            if crate::lockin::covers(mica_core::lock::What::Next) {
                Some("Up next is locked".into())
            } else if let Some(n) = with(|s| s.next.clone()).flatten() {
                crate::with_app(|d| d.navigate(Route::Watch(n)));
                None
            } else {
                Some("No next video".into())
            }
        }
        Act::PrevVideo => {
            let prev = CHAIN.with_borrow(|c| c.len().checked_sub(2).map(|i| c[i].clone()));
            if let Some(p) = prev {
                CHAIN.with_borrow_mut(|c| {
                    c.pop();
                });
                AUTOPLAYED.set(true);
                crate::with_app(|d| d.navigate(Route::Watch(p)));
                None
            } else {
                Some("No previous video".into())
            }
        }
        Act::Search => {
            crate::palette::toggle(mtm);
            None
        }
        Act::Help => {
            if let Some(host) = with(|s| s.host.clone()) {
                crate::keyhud::toggle_help(mtm, &host, pic_rect(&host));
            }
            None
        }
    };
    if matches!(a, Act::Volume(_) | Act::Mute) {
        refresh();
    }
    if let Some(t) = said {
        say(mtm, &t);
    }
}

/// Test runs stay silent whatever is pressed.
fn kept_silent() -> bool {
    std::env::var_os("MICA_TEST_WINDOW").is_some() || std::env::var_os("MICA_TEST_MUTE").is_some()
}

/// The first Up next video, for autoplay, once the page has told us.
pub(crate) fn set_next(id: &str, next: Option<String>) {
    with(|s| {
        if s.id == id {
            s.next = next;
        }
    });
    // The controls may already be laid out, without a Next button.
    relayout();
}

thread_local!(static SHAPE: std::cell::Cell<f64> = const { std::cell::Cell::new(16.0 / 9.0) });
const USUAL_SHAPE: f64 = 16.0 / 9.0;

/// Width over height of the playing video once it is known. Tall videos keep the usual box.
pub(crate) fn shape() -> f64 {
    with(|s| s.player.as_ref().and_then(Player::shape))
        .flatten()
        .filter(|r| (*r - USUAL_SHAPE).abs() > 0.03)
        .map_or(USUAL_SHAPE, |r| r.clamp(4.0 / 3.0, 2.4))
}

/// The dark backdrop goes clear so the card's picture under the video shows.
pub(crate) fn clear_backdrop() {
    with(|s| s.pic.setBackgroundColor(None));
}

/// Poll (every 30 ms, cheap) until the layer has a frame (or audio-only item is ready),
/// then fade the video in over the poster and tell the page.
fn await_first_frame() {
    let block = block2::RcBlock::new(|t: NonNull<NSTimer>| {
        // SAFETY: the timer passed to its own block.
        let t = unsafe { t.as_ref() };
        if with(|s| s.player.as_ref().is_some_and(Player::is_failed)).unwrap_or(false) {
            t.invalidate();
            item_failed();
            return;
        }
        let state = with(|s| {
            let p = s.player.as_ref()?;
            let local_audio = s.local_path.as_ref().is_some_and(|path| {
                path.extension()
                    .and_then(|e| e.to_str())
                    .is_some_and(|e| e.eq_ignore_ascii_case("m4a"))
            });
            let audio_only = is_audio_only() || local_audio || (p.is_ready() && !p.has_video());
            let done = if audio_only {
                p.is_ready()
            } else {
                p.ready_for_display()
            };
            Some((done, audio_only))
        })
        .flatten();
        match state {
            None => t.invalidate(),
            Some((true, audio_only)) => {
                t.invalidate();
                with(|s| {
                    if let Some(p) = &s.player {
                        if std::mem::take(&mut s.pause_after_first) {
                            p.pause();
                        }
                        let l = p.layer();
                        if audio_only {
                            l.setOpacity(0.0);
                        } else {
                            l.setOpacity(1.0);
                            crate::ui::motion::animate(
                                l,
                                "opacity",
                                0.0,
                                1.0,
                                crate::ui::motion::POINT_SECS,
                            );
                        }
                    }
                });
                crate::navprobe::mark("first_frame");
                crate::spaces::report("video picture, playing");
                if !audio_only {
                    crate::with_app(|d| d.watch_first_frame());
                }
            }
            Some((false, _)) => {}
        }
    });
    // SAFETY: the block only touches main-thread state.
    unsafe { NSTimer::scheduledTimerWithTimeInterval_repeats_block(0.03, true, &block) };
}

/// Has the picture of the playing video been drawn (navigation timing in test builds).
#[cfg(feature = "test-hooks")]
pub(crate) fn first_frame_ready() -> bool {
    with(|s| s.player.as_ref().is_some_and(Player::ready_for_display)).unwrap_or(false)
}

/// The chapters of the video on the page: names by the time, gaps in the timeline.
pub(crate) fn set_chapters(chapters: Vec<(u64, String)>) {
    with(|s| {
        s.chapters = chapters;
        s.gap_for = (0.0, 0.0);
    });
}

/// The chapter that `pos` falls in.
pub(crate) fn chapter_at(chapters: &[(u64, String)], pos: f64) -> Option<&str> {
    chapters
        .iter()
        .rev()
        .find(|(start, _)| *start as f64 <= pos)
        .map(|(_, t)| t.as_str())
}

/// Where the gaps go on a timeline `width` wide: the chapter starts as fractions.
pub(crate) fn gap_fractions(chapters: &[(u64, String)], duration: f64) -> Vec<f64> {
    if duration <= 0.0 {
        return Vec::new();
    }
    chapters
        .iter()
        .map(|(s, _)| *s as f64 / duration)
        .filter(|f| *f > 0.001 && *f < 0.999)
        .collect()
}

/// "Normal", "0.5x": the speed's name in the menu.
fn speed_name(r: f64) -> String {
    if (r - 1.0).abs() < 0.01 {
        "Normal".into()
    } else {
        format!("{r}x")
    }
}

/// The speed button opens a small menu of 0.25 to 2 with a tick on the current one.
fn speed_menu(b: &NSButton) {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let Some(cur) = with(|s| s.player.as_ref().map(|p| p.speed())).flatten() else {
        return;
    };
    let list: Vec<_> = crate::keys::SPEEDS
        .iter()
        .enumerate()
        .map(|(i, r)| {
            let on = (r - cur).abs() < 0.01;
            crate::ui::Entry::item(speed_name(*r), on, move || pick_speed(mtm, i as isize))
        })
        .collect();
    // No session borrow is held while the menu tracks.
    crate::ui::popup(mtm, &list, b, NSPoint::new(0.0, 0.0));
}

fn pick_speed(mtm: MainThreadMarker, i: isize) {
    let Some(&r) = usize::try_from(i)
        .ok()
        .and_then(|i| crate::keys::SPEEDS.get(i))
    else {
        return;
    };
    let ok = with(|s| s.player.as_ref().map(|p| p.set_speed(r as f32))).flatten();
    if ok.is_some() {
        speed_chosen(r);
        refresh();
        say(mtm, &format!("Speed {r}x"));
    }
}

fn go_live() {
    with(|s| s.player.as_ref().map(Player::go_live));
    refresh();
    sync_now_playing();
}

/// Switch between the video page and the corner player (key I).
fn toggle_mini() {
    match crate::corner::active() {
        Some(id) => crate::with_app(|d| d.navigate(Route::Watch(id))),
        None => crate::with_app(|d| d.navigate(Route::Home)),
    }
}

/// Leaving the video page while playing: keep the player in the corner. False if there
/// is nothing playing (the caller frees the player).
pub(crate) fn minimize(mtm: MainThreadMarker, root: &NSView, title: &str, channel: &str) -> bool {
    let Some((host, id)) = with(|s| {
        let live = s.player.as_ref().is_some_and(Player::is_playing) && s.pip.is_none();
        live.then(|| (s.host.clone(), s.id.clone()))
    })
    .flatten() else {
        return false;
    };
    leave_full(&host, true);
    crate::corner::show(mtm, root, &host, &id, title, channel);
    true
}

/// The video page for the video already playing in the corner takes the player back.
pub(crate) fn adopt(id: &str) -> Option<Retained<VideoHost>> {
    if crate::corner::active().as_deref() != Some(id) {
        return None;
    }
    crate::corner::take()?;
    with(|s| s.host.clone())
}

fn toggle() {
    with(|s| {
        if let Some(p) = &s.player {
            // Space on a video that has ended plays it again.
            if p.ended() {
                p.seek_to(0.0);
                s.ended_handled = false;
            }
            p.toggle();
        }
    });
    refresh();
    sync_now_playing();
}

fn pip_on() -> bool {
    with(|s| s.pip.as_ref().is_some_and(Pip::active)).unwrap_or(false) || system::pip_active()
}

pub(crate) fn has_player() -> bool {
    with(|s| s.player.is_some()).unwrap_or(false)
}

/// Run `f` on the player that is playing: the Watch page's, or the one in PiP.
pub(crate) fn with_player<R>(f: impl FnOnce(&Player) -> R) -> Option<R> {
    let mut f = Some(f);
    SESSION
        .with_borrow(|s| {
            s.as_ref()
                .and_then(|s| s.player.as_ref())
                .and_then(|p| f.take().map(|f| f(p)))
        })
        .or_else(|| system::with_held(|h| f.take().map(|f| f(&h.player))).flatten())
}

/// Test hooks for stats, zoom and copy text; the state goes to stderr.
#[cfg(feature = "test-hooks")]
pub(crate) fn test_feature(step: &str) {
    use crate::keys::Act;
    let pic = with(|s| pic_rect(&s.host)).unwrap_or_default();
    let at = NSPoint::new(0.0, 0.0);
    match step {
        "stats" => act(Act::Stats),
        "zoomfill" => act(Act::ZoomFill),
        "copytext" => act(Act::CopyText),
        "zoomreset" => {
            crate::zoom::reset();
            relayout();
        }
        s if s.starts_with("pinch:") => {
            let f = s[6..].parse::<f64>().unwrap_or(1.0);
            crate::zoom::pinch(f - 1.0, at, true);
            relayout();
        }
        s if s.starts_with("pan:") => {
            let (dx, dy) = s[4..].split_once(';').unwrap_or(("0", "0"));
            crate::zoom::pan(dx.parse().unwrap_or(0.0), dy.parse().unwrap_or(0.0));
            relayout();
        }
        _ => {}
    }
    eprintln!(
        "feature {step}: {} area={:.0}x{:.0} stats={}",
        crate::zoom::describe(),
        pic.size.width,
        pic.size.height,
        crate::stats_overlay::shown()
    );
}

/// The video area, for panels that sit over the picture.
pub(crate) fn picture_host() -> Option<Retained<NSView>> {
    with(|s| {
        s.player
            .is_some()
            .then(|| Retained::into_super(s.host.clone()))
    })
    .flatten()
}

/// Which way this video reached the player, for the stats overlay.
pub(crate) fn route_name() -> String {
    with(|s| {
        if s.local_path.is_some() {
            "Offline download"
        } else if s.local_playlists.is_some() {
            "Route 2, HLS built from DASH"
        } else {
            "Route 1, YouTube HLS"
        }
    })
    .unwrap_or("-")
    .to_owned()
}

pub(crate) fn sync_now_playing() {
    with_player(system::publish);
}

/// Next from Up next (media key); false when there is none.
pub(crate) fn play_next() -> bool {
    if crate::lockin::covers(mica_core::lock::What::Next) {
        return false;
    }
    let next = with(|s| s.next.clone())
        .flatten()
        .or_else(|| system::with_held(|h| h.next.clone()).flatten());
    let Some(n) = next else { return false };
    AUTOPLAYED.set(true);
    crate::with_app(|d| d.navigate(Route::Watch(n)));
    true
}

/// What a space keeps of its video when it is left.
pub(crate) struct Left {
    pub pos: f64,
    pub playing: bool,
    pub stream: Option<crate::spaces::Stream>,
}

/// Leaving a space whose page shows video `id`: pause where it is and hand over where it
/// was, whether it was playing, and the stream answer (live streams have none to keep).
pub(crate) fn space_leave(id: &str) -> Option<Left> {
    with(|s| {
        if s.id != id {
            return None;
        }
        let (pos, playing) = match &s.player {
            Some(p) => {
                let playing = p.is_playing();
                p.pause();
                (p.position(), playing)
            }
            None => (0.0, !s.hold),
        };
        let stream = match (&s.raw_master, s.live, &s.local_playlists) {
            (Some(raw), false, None) => Some(crate::spaces::Stream {
                id: s.id.clone(),
                raw: raw.clone(),
                spec: s.spec.clone(),
                at: s.stream_at,
            }),
            _ => None,
        };
        Some(Left {
            pos,
            playing,
            stream,
        })
    })
    .flatten()
}

/// Arriving in a space whose page shows video `id`: the video starts at `pos`, paused or
/// not, from `stream` if it is still good.
pub(crate) fn space_arrive(
    id: &str,
    pos: f64,
    playing: bool,
    stream: Option<crate::spaces::Stream>,
) {
    KEYBOARD_NAV.set(false);
    #[cfg(feature = "test-hooks")]
    eprintln!(
        "test: space arrive pos={pos:.1} playing={playing} stream={}",
        stream.is_some()
    );
    SPACE_START.set(Some((id.to_owned(), pos, playing)));
    STREAM_OFFER.set(stream);
}

pub(crate) fn save_progress(id: &str, p: &Player) {
    // A live stream has no place to come back to.
    if !state::may_remember() || p.is_live() {
        return;
    }
    let (id, pos, dur) = (id.to_owned(), p.position(), p.duration());
    if pos > 1.0 {
        state::write(move |st| st.save_progress(&id, pos, dur));
    }
}

/// Start or stop picture in picture on the Watch page's video.
pub(crate) fn toggle_pip() {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let said = with(|s| {
        let Some(p) = &s.player else {
            return Some("Picture in picture starts once the video is playing");
        };
        if s.pip.is_none() {
            s.pip = Pip::new(mtm, p.layer());
        }
        match &s.pip {
            None => Some("Picture in picture isn't available on this Mac"),
            Some(pip) if pip.active() => {
                pip.stop();
                None
            }
            Some(pip) if pip.possible() => {
                // The picture leaves the window: the ordinary sound goes with it.
                if let Some(p) = &s.player {
                    p.sound_stop();
                }
                pip.start();
                None
            }
            Some(_) => Some("Picture in picture can't start yet. Try again in a moment"),
        }
    })
    .flatten();
    if let Some(t) = said {
        eprintln!("mica: {t}");
        say(mtm, t);
    }
}

/// The PiP window's return button: reopen the Watch page at the same position.
pub(crate) fn pip_restore() {
    let Some((id, pos)) = system::with_held(|h| {
        h.player.pause();
        (h.id.clone(), h.player.position())
    }) else {
        return;
    };
    RESUME_AT.with_borrow_mut(|r| *r = Some((id.clone(), pos)));
    crate::with_app(|d| d.navigate(Route::Watch(id)));
}

/// Opening another video ends a PiP left over from the last one; the same video is left
/// to the restore that is already under way.
fn end_held(id: &str) {
    if RESUME_AT.with_borrow(|r| r.as_ref().is_some_and(|(rid, _)| rid == id)) {
        return;
    }
    end_held_now();
}

/// End a PiP left over from an earlier video (opening a Short does this too).
pub(crate) fn end_held_now() {
    if let Some(h) = system::take_held() {
        save_progress(&h.id, &h.player);
        if h.pip.active() {
            h.pip.stop();
        }
        drop(h);
        crate::sponsor::end();
        system::teardown();
    }
}

/// Captions on, or off again (the last track chosen, else the first).
pub(crate) fn toggle_captions() {
    with(|s| {
        let Some(p) = &s.player else { return };
        if p.captions().len() + crate::captions_yt::count() == 0 {
            crate::macsub::toggle();
            return;
        }
        let pick = if caption_selected(p).is_some() || crate::macsub::active() {
            None
        } else {
            Some(s.last_caption)
        };
        set_caption(p, pick);
        s.caption_choice = Some(pick);
    });
    show_captions();
}

/// Fill the captions menu once the stream is ready, and apply "Captions on by default".
fn captions_tick() {
    with(|s| {
        let (Some(p), Some(c)) = (&s.player, &s.controls) else {
            return;
        };
        if s.captions_checked || !p.is_ready() {
            return;
        }
        s.captions_checked = true;
        let mut names = p.captions();
        let n_stream = names.len();
        names.extend(crate::captions_yt::menu_for(&s.id, n_stream > 0));
        c.captions.removeAllItems();
        if names.is_empty() && !crate::macsub::supported() {
            c.captions.addItemWithTitle(ns_string!("No captions"));
            c.captions.setEnabled(false);
            set_caption(p, None);
            s.caption_choice = Some(None);
            return;
        }
        c.captions.addItemWithTitle(ns_string!("Captions off"));
        for n in &names {
            c.captions.addItemWithTitle(&NSString::from_str(n));
        }
        c.captions.setEnabled(true);
        if let Some(mtm) = MainThreadMarker::new() {
            crate::macsub::extend_menu(&c.captions, mtm);
            crate::translate::extend_menu(&c.captions, mtm);
            crate::captions::extend_menu(&c.captions, mtm);
        }
        // The stream marks a default track that AVPlayer shows on its own; the setting decides.
        let pick = s
            .caption_choice
            .unwrap_or_else(|| state::get::<CaptionsDefault>().then_some(0));
        set_caption(p, pick.filter(|&i| i < names.len()));
    });
    show_captions();
}

/// Entry `i` of the captions menu: the stream's own tracks first, then YouTube's.
fn set_caption(p: &Player, i: Option<usize>) {
    crate::macsub::stop();
    let n = p.captions().len();
    match i {
        Some(i) if i >= n => {
            p.set_caption(None);
            crate::captions_yt::pick(Some(i - n));
        }
        _ => {
            crate::captions_yt::pick(None);
            p.set_caption(i);
        }
    }
}

fn caption_selected(p: &Player) -> Option<usize> {
    p.caption_selected()
        .or_else(|| crate::captions_yt::selected().map(|i| p.captions().len() + i))
}

/// What `macsub` needs to make captions for the video on screen.
pub(crate) struct MacInput {
    pub id: String,
    pub master: String,
    pub pos: f64,
    pub live: bool,
}

pub(crate) fn mac_input() -> Option<MacInput> {
    with(|s| {
        s.player.as_ref().map(|p| MacInput {
            id: s.id.clone(),
            master: p.master_text().to_owned(),
            pos: p.position(),
            live: p.is_live(),
        })
    })
    .flatten()
}

/// Test step `capnth:<i>`: show entry `i` of the captions menu (the stream's tracks, then
/// YouTube's) and list the entries.
#[cfg(feature = "test-hooks")]
pub(crate) fn test_pick_caption(i: usize) {
    with(|s| {
        let Some(p) = &s.player else { return };
        let mut names = p.captions();
        names.extend(crate::captions_yt::menu_for(&s.id, !names.is_empty()));
        eprintln!("captions menu: {names:?}");
        set_caption(p, Some(i));
    });
    show_captions();
}

/// The id of the video on screen.
pub(crate) fn video_id() -> Option<String> {
    with(|s| s.player.as_ref().map(|_| s.id.clone())).flatten()
}

/// The language of the stream's own caption track on screen.
pub(crate) fn caption_language() -> Option<String> {
    with(|s| s.player.as_ref().and_then(Player::caption_language)).flatten()
}

/// Where the video is, in seconds (for the captions of our own).
pub(crate) fn position() -> Option<f64> {
    with(|s| s.player.as_ref().map(Player::position)).flatten()
}

pub(crate) fn show_captions() {
    with(|s| {
        if let (Some(p), Some(c)) = (&s.player, &s.controls)
            && c.captions.isEnabled()
        {
            crate::macsub::sync_item(&c.captions);
            crate::translate::sync_item(&c.captions);
            if !crate::macsub::active() {
                c.captions
                    .selectItemAtIndex(caption_selected(p).map_or(0, |i| i as isize + 1));
            }
        }
    });
}

/// The channel's own speed, if the person ever chose one for it.
fn channel_speed(channel: &str) -> Option<f64> {
    let key = format!("speed.{channel}");
    state::read_now(|s| s.setting_rows())?
        .into_iter()
        .find(|r| r.0 == key)
        .and_then(|r| r.1.parse::<f64>().ok())
        .map(|r| r.clamp(0.25, 2.0))
}

/// What a video starts at: its channel's speed (when remembered), else the default speed.
fn wanted_speed(channel: Option<&str>) -> f64 {
    channel
        .filter(|_| state::get::<SpeedPerChannel>())
        .and_then(channel_speed)
        .unwrap_or_else(|| f64::from(state::get::<DefaultSpeed>().rate()))
}

/// Put a new video at its start speed, unless the person already chose one for it.
fn start_speed() {
    let Some((channel, touched)) = with(|s| (s.channel.clone(), s.speed_touched)) else {
        return;
    };
    if touched {
        return;
    }
    let want = wanted_speed(channel.as_deref());
    let changed = with(|s| {
        s.player
            .as_ref()
            .filter(|p| (p.speed() - want).abs() > 0.01)
            .map(|p| p.set_speed(want as f32))
            .is_some()
    })
    .unwrap_or(false);
    if changed {
        refresh();
    }
}

/// The watch page knows the channel of video `id`.
pub(crate) fn set_channel(id: &str, channel: Option<String>) {
    with(|s| {
        if s.id == id && channel.is_some() {
            s.channel = channel;
        }
    });
    start_speed();
}

/// The person picked a speed: it stays for this video and, if asked, for its channel.
fn speed_chosen(r: f64) {
    let channel = with(|s| {
        s.speed_touched = true;
        s.channel.clone()
    })
    .flatten();
    if let Some(c) = channel
        && state::get::<SpeedPerChannel>()
        && state::may_remember()
    {
        let (key, value) = (format!("speed.{c}"), r.to_string());
        state::write(move |s| s.put_setting(&key, &value));
    }
}

thread_local! {
    /// Space is down: when the 2x hold began (if it did) and the speed to go back to.
    static SPACE: std::cell::Cell<Option<SpaceHold>> = const { std::cell::Cell::new(None) };
    static SPACE_PRESS: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

#[derive(Clone, Copy)]
struct SpaceHold {
    /// The speed before the hold, once it speeds up.
    prior: Option<f32>,
    /// The last key repeat seen; some means repeats arrive, so a lost key-up can be told.
    repeat: Option<std::time::Instant>,
}

const HOLD_AFTER: f64 = 0.4;

/// Space went down (or repeated) with Hold Space for 2x on: a tap pauses on release, a
/// hold plays at 2x until release.
fn space_down(repeat: bool) {
    if let Some(mut h) = SPACE.get() {
        if repeat {
            h.repeat = Some(std::time::Instant::now());
            SPACE.set(Some(h));
        }
        return;
    }
    SPACE.set(Some(SpaceHold {
        prior: None,
        repeat: None,
    }));
    let press = SPACE_PRESS.get().wrapping_add(1);
    SPACE_PRESS.set(press);
    let go = block2::RcBlock::new(move |_t: NonNull<NSTimer>| {
        guard(|| {
            if SPACE_PRESS.get() != press {
                return;
            }
            let Some(mut h) = SPACE.get().filter(|h| h.prior.is_none()) else {
                return;
            };
            let before = with(|s| {
                let p = s.player.as_ref().filter(|p| p.is_playing())?;
                let r = p.speed() as f32;
                p.set_speed(2.0);
                Some(r)
            })
            .flatten();
            if before.is_some() {
                h.prior = before;
                SPACE.set(Some(h));
                if let Some(m) = MainThreadMarker::new() {
                    say(m, "2×");
                }
            }
        })
    });
    // SAFETY: the block only touches main-thread state.
    unsafe { NSTimer::scheduledTimerWithTimeInterval_repeats_block(HOLD_AFTER, false, &go) };
}

/// Space came up. True if a press of ours ends: a tap pauses or plays, a hold goes back.
fn space_up(mtm: MainThreadMarker) -> bool {
    let Some(h) = SPACE.take() else { return false };
    SPACE_PRESS.set(SPACE_PRESS.get().wrapping_add(1));
    match h.prior {
        Some(r) => {
            with(|s| s.player.as_ref().map(|p| p.set_speed(r)));
            crate::keyhud::dismiss();
            refresh();
        }
        None => run_act(mtm, Act::PlayPause),
    }
    true
}

/// While the hold lasts: keep the pill up, and give up when the key repeats stopped
/// (the key-up went to another window).
fn space_hold_tick(mtm: MainThreadMarker) {
    let Some(h) = SPACE.get().filter(|h| h.prior.is_some()) else {
        return;
    };
    if h.repeat
        .is_some_and(|t| t.elapsed() > std::time::Duration::from_millis(1500))
    {
        space_up(mtm);
    } else {
        say(mtm, "2×");
    }
}

thread_local!(static SLEEP_FADE: RefCell<Option<Retained<NSTimer>>> = const { RefCell::new(None) });

/// The person picked a sleep timer (or off).
pub(crate) fn set_sleep(mtm: MainThreadMarker, t: sleep::Timer, said: &str) {
    sleep::set(t);
    end_sleep_fade();
    say(mtm, said);
}

fn end_sleep_fade() {
    if let Some(t) = SLEEP_FADE.with_borrow_mut(Option::take) {
        t.invalidate();
    }
    with(|s| s.player.as_ref().map(|p| p.set_fade(1.0)));
}

/// Called every tick and every 100 ms while fading: fade the sound over the last five
/// seconds, then pause.
fn sleep_step() {
    let timer = sleep::get();
    let Some(left) = with(|s| {
        let p = s.player.as_ref()?;
        let video_left = if p.is_live() || p.duration() <= 0.0 {
            f64::MAX
        } else {
            (p.duration() - p.position()) / p.speed().max(0.25)
        };
        sleep::left(timer, std::time::Instant::now(), video_left)
    })
    .flatten() else {
        if timer == sleep::Timer::Off && SLEEP_FADE.with_borrow(Option::is_some) {
            end_sleep_fade();
        }
        return;
    };
    if left > sleep::FADE_SECS {
        if SLEEP_FADE.with_borrow(Option::is_some) {
            end_sleep_fade();
        }
        return;
    }
    with(|s| {
        s.player
            .as_ref()
            .map(|p| p.set_fade(sleep::fade_gain(left)))
    });
    if SLEEP_FADE.with_borrow(Option::is_none) {
        let block = block2::RcBlock::new(|_t: NonNull<NSTimer>| guard(sleep_step));
        // SAFETY: the block only touches main-thread state; `end_sleep_fade` stops it.
        let t = unsafe { NSTimer::scheduledTimerWithTimeInterval_repeats_block(0.1, true, &block) };
        SLEEP_FADE.set(Some(t));
    }
    // The end of a video is `tick`'s to handle (it stops the next one from starting).
    if left <= 0.0 && matches!(timer, sleep::Timer::At(_)) {
        with(|s| s.player.as_ref().map(Player::pause));
        sleep::set(sleep::Timer::Off);
        end_sleep_fade();
        refresh();
        if let Some(m) = MainThreadMarker::new() {
            say(m, "Paused by the sleep timer");
        }
    }
}

fn seek_by(d: f64) {
    with(|s| {
        if let Some(p) = &s.player {
            p.seek_by(d);
        }
    });
    refresh();
    sync_now_playing();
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
    if dragging {
        preview_at(None, Some(v));
    } else {
        crate::preview::hide();
    }
    with(|s| {
        s.dragging = dragging;
        if let Some(c) = &s.controls {
            c.paint_played();
        }
        if !dragging && let Some(p) = &s.player {
            match p.seekable().filter(|_| p.is_live()) {
                Some((a, b)) => p.seek_to(a + v * (b - a)),
                None if p.is_live() => {}
                None => p.seek_near(v * p.duration()),
            }
        }
    });
    if !dragging {
        sync_now_playing();
    }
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

#[cfg(feature = "test-hooks")]
pub(crate) fn set_quality_for_test(i: usize) {
    set_quality(i);
}

fn set_quality(i: usize) {
    if with(|s| s.local_path.is_some()).unwrap_or(false) {
        return;
    }
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let Some(&(_, h)) = QUALITIES.get(i) else {
        return;
    };
    let (at, was_paused) = with(|s| {
        s.height = h;
        s.player
            .take()
            .map(|p| ((!p.is_live()).then(|| p.position()), !p.is_playing()))
    })
    .flatten()
    .unzip();
    let at = at.flatten();
    if let Err(e) = launch(mtm, at) {
        show_error(mtm, &e);
    } else if was_paused == Some(true) {
        with(|s| s.player.as_ref().map(Player::pause));
    }
}

/// Toggle audio-only playback mode and reload the active stream if needed.
pub(crate) fn toggle_audio_only() {
    let next = !is_audio_only();
    AUDIO_ONLY.set(next);
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let is_local = with(|s| s.local_path.is_some()).unwrap_or(false);
    if is_local {
        with(|s| {
            if let Some(p) = &s.player {
                p.layer().setOpacity(if next { 0.0 } else { 1.0 });
            }
        });
        say(mtm, if next { "Audio only" } else { "Video on" });
        return;
    }
    let has_master = with(|s| s.raw_master.is_some()).unwrap_or(false);
    if !has_master {
        say(mtm, if next { "Audio only" } else { "Video on" });
        return;
    }
    let (at, was_paused) = with(|s| {
        s.player
            .take()
            .map(|p| ((!p.is_live()).then(|| p.position()), !p.is_playing()))
    })
    .flatten()
    .unzip();
    let at = at.flatten();
    match launch(mtm, at) {
        Ok(()) => {
            if was_paused == Some(true) {
                with(|s| s.player.as_ref().map(Player::pause));
            }
            say(mtm, if next { "Audio only" } else { "Video on" });
        }
        Err(YtError::NoPlayableFormat) if next => {
            AUDIO_ONLY.set(false);
            if let Err(e) = launch(mtm, at) {
                show_error(mtm, &e);
            } else if was_paused == Some(true) {
                with(|s| s.player.as_ref().map(Player::pause));
            }
            say(mtm, "Audio only isn't available for this video");
        }
        Err(e) => show_error(mtm, &e),
    }
}

pub(crate) fn toggle_full_screen() {
    let Some(host) = with(|s| s.host.clone()) else {
        return;
    };
    if is_full_screen() {
        if crate::cinema::leave() {
            return;
        }
        leave_full(&host, true);
        return;
    }
    let (Some(win), Some(root)) = (
        host.window(),
        crate::with_app_ref(|d| d.views().root.clone()),
    ) else {
        return;
    };
    // SAFETY: property read on the main thread.
    let Some(from) = (unsafe { host.superview() }) else {
        return;
    };
    FULL_FROM.set(Some(from));
    host.removeFromSuperview();
    root.addSubview(&host);
    // The row of spaces goes, so the video can have the whole window.
    crate::with_app(|d| d.spaces_layout());
    host.setFrame(root.bounds());
    if let Some(l) = host.layer() {
        l.setBackgroundColor(Some(&color(0x000000).CGColor()));
    }
    let window_full = win.styleMask().contains(NSWindowStyleMask::FullScreen);
    FULL_WINDOW.set(!window_full);
    if !window_full {
        switch_window(&win);
    }
    relayout();
}

/// Anything that needs the whole window (the Cmd-K bar, dialogs) takes the video out of
/// full screen first.
pub(crate) fn leave_full_screen() {
    if is_full_screen()
        && let Some(host) = with(|s| s.host.clone())
    {
        leave_full(&host, true);
    }
}

/// A hidden test window never takes the screen.
fn switch_window(win: &NSWindow) {
    if std::env::var_os("MICA_TEST_WINDOW").is_none() {
        win.toggleFullScreen(None);
    }
}

/// Put the video back where it was; `window`: end the window's full screen if it began
/// with the video.
fn leave_full(host: &NSView, window: bool) {
    let Some(from) = FULL_FROM.take() else { return };
    let win = host.window();
    host.removeFromSuperview();
    from.addSubview(host);
    if let Some(l) = host.layer() {
        l.setBackgroundColor(None);
    }
    if FULL_WINDOW.replace(false)
        && window
        && let Some(w) = win
        && w.styleMask().contains(NSWindowStyleMask::FullScreen)
    {
        switch_window(&w);
    }
    crate::cinema::left();
    crate::watchside::host_back(host);
    crate::with_app(|d| d.relayout());
    crate::with_app(|d| d.layout_watch());
    relayout();
}

/// The window changed size: the video goes on filling it.
pub(crate) fn full_resized() {
    if is_full_screen()
        && let Some(host) = with(|s| s.host.clone())
        // SAFETY: property read on the main thread.
        && let Some(root) = unsafe { host.superview() }
    {
        host.setFrame(root.bounds());
    }
}

/// The window leaves full screen some other way (the green button, a menu).
pub(crate) fn window_left_full() {
    if let Some(host) = with(|s| s.host.clone()) {
        leave_full(&host, false);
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
    fetch(id.clone(), playable_local(&id));
}

/// Whether the video on the Watch page is a live stream that is still live.
pub(crate) fn is_live() -> bool {
    with(|s| s.live).unwrap_or(false)
}

/// The downloaded file to play instead of the stream: one with a picture, or a sound-only
/// file when the player is in audio-only mode or the Mac is offline. Otherwise the stream
/// plays, so a sound-only or small download never takes over the Watch page.
fn playable_local(id: &str) -> Option<std::path::PathBuf> {
    let file = crate::downloads::local_file(id)?;
    let sound_only = file
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("m4a"));
    (!sound_only || is_audio_only() || !crate::netwatch::online()).then_some(file)
}

/// The network is back: a video that failed for want of it starts again.
pub(crate) fn retry_if_offline() {
    if with(|s| s.notice.as_ref().is_some_and(|n| n.offline)).unwrap_or(false) {
        retry();
    }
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
        YtError::Offline => (
            "You're offline. Mica tries again when you're back.",
            true,
            false,
        ),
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
            "This video needs a signed-in YouTube account. Open it in your browser.",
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

/// The reason YouTube gave for a stream that has not started, if it is short plain text.
fn starts_line(reason: &str) -> Option<String> {
    let t: String = reason.chars().filter(|c| !c.is_control()).collect();
    let t = t.trim();
    (!t.is_empty() && t.chars().count() <= 90).then(|| t.to_owned())
}

/// YouTube's own words, when it gave a short plain reason: when a stream starts, or why a
/// video (an ended live stream with no recording, say) can't be played.
fn reason_line(e: &YtError) -> Option<String> {
    match e {
        YtError::LiveUpcoming(t)
        | YtError::Premiere(t)
        | YtError::ClientUnavailable(t)
        | YtError::Unknown(_, t) => starts_line(t),
        _ => None,
    }
}

/// The player gave up on its item. A downloaded file that will not play is dropped and the
/// stream offered; anything else gets the normal error.
fn item_failed() {
    let local = with(|s| s.local_path.take().map(|_| s.id.clone())).flatten();
    crate::with_app(|d| match local {
        Some(id) => {
            eprintln!("mica: playback: downloaded file failed");
            crate::downloads::mark_unplayable(&id);
            show_notice(
                d.mtm(),
                "This download is damaged. Mica can stream it instead.",
                (true, false, false),
                "Stream instead",
            );
        }
        None => show_error(d.mtm(), &YtError::NoPlayableFormat),
    });
}

fn show_error(mtm: MainThreadMarker, e: &YtError) {
    eprintln!("mica: playback: {}", data::err_kind(e));
    let (line, retry, browser) = error_line(e);
    // When it starts is in the text YouTube sent ("Premieres in 2 hours").
    let line = reason_line(e).unwrap_or_else(|| line.to_owned());
    let offline = matches!(e, YtError::Offline | YtError::Timeout | YtError::Network(_));
    show_notice(mtm, &line, (retry, browser, offline), "Try again");
}

fn show_notice(
    mtm: MainThreadMarker,
    line: &str,
    (retry, browser, offline): (bool, bool, bool),
    retry_title: &str,
) {
    // The notice must not sit under the card's picture.
    crate::with_app(|d| d.watch_first_frame());
    with(|s| {
        s.player = None;
        let t: &AnyObject = &s.target;
        let l = label(mtm, line, 15.0, true, BADGE_INK);
        l.setAlignment(NSTextAlignment::Center);
        l.setAccessibilityRole(Some(unsafe { NSAccessibilityStaticTextRole }));
        s.host.addSubview(&l);
        let mut buttons = Vec::new();
        for (show, title, action) in [
            (retry, retry_title, sel!(retryPlay:)),
            (browser, "Open in browser", sel!(openInBrowser:)),
        ] {
            if show {
                let b = pill_button(mtm, title, Some(t), action, false);
                s.host.addSubview(&b);
                buttons.push(b);
            }
        }
        s.notice = Some(Notice {
            line: l,
            buttons,
            offline,
        });
    });
    relayout();
}

/// "Live", or "Live · 45 s behind" once the picture is more than a few seconds back.
fn live_text(behind: f64) -> String {
    if behind < 10.0 {
        "Live".into()
    } else if behind < 60.0 {
        format!("Live · {} s behind", behind.round() as u64)
    } else {
        format!("Live · {} behind", fmt_time(behind))
    }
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
    // The video's own shape is known a moment after it starts: a wide film gets a wide box,
    // without bands above and below it.
    let now = shape();
    if (SHAPE.replace(now) - now).abs() > 0.01 {
        crate::timed("tick layout", || crate::with_app(|d| d.layout_watch()));
    }
    retime_or_quit();
    crate::timed("tick refresh", refresh);
    with(|s| picture_sync(s));
    auto_hide();
    crate::timed("tick captions", captions_tick);
    with(|s| {
        if let Some(p) = &s.player {
            crate::timed("tick system sync", || system::sync(p));
        }
    });
    #[cfg(feature = "test-hooks")]
    test_hooks();
    let mut autoplay = None;
    let mut ended = false;
    let mut save = None;
    with(|s| {
        s.ticks += 1;
        // The page and comments leave freed heap behind; give it back once they are in.
        // (A release every 5 s while playing was measured useless and is gone.)
        if s.ticks == 8 {
            crate::release_free_memory_soon();
        }
        let Some(p) = &s.player else { return };
        if s.ticks.is_multiple_of(2) && crate::timed("tick player", || p.tick()) {
            eprintln!("mica: playback nudged after a freeze");
        }
        crate::stats::watching(&s.id, p.is_playing());
        let (pos, dur) = (p.position(), p.duration());
        crate::handoff::tick(&s.id, pos, p.is_playing(), p.is_live());
        if let Some(to) = crate::timed("tick sponsor", || crate::sponsor::tick(&s.host, pos, dur)) {
            p.seek_to(to);
        }
        if (pos - s.saved_at).abs() >= SAVE_EVERY_S && pos > 1.0 && !p.is_live() {
            s.saved_at = pos;
            save = Some((s.id.clone(), pos, dur));
        }
        if p.ended() && !s.ended_handled {
            s.ended_handled = true;
            ended = true;
            save = Some((s.id.clone(), dur, dur));
            autoplay = CHAIN.with_borrow(|c| pick_autoplay(s.next.as_deref(), c));
            if sleep::get() == sleep::Timer::EndOfVideo {
                autoplay = None;
                sleep::set(sleep::Timer::Off);
                p.set_fade(1.0);
            }
        }
    });
    sleep_step();
    if let Some(m) = MainThreadMarker::new() {
        space_hold_tick(m);
    }
    let too_slow = with(|s| {
        let slow = s.height == Height::Auto
            && !s.low_ok
            && s.local_path.is_none()
            && !is_audio_only()
            && s.player
                .as_ref()
                .is_some_and(|p| p.stalls() >= player::STALLS_FOR_LOW);
        s.low_ok |= slow;
        slow
    });
    if too_slow == Some(true) {
        eprintln!("mica: slow network, the lowest picture sizes are allowed for this video");
        // Auto again, at the same place, with every size.
        if let Some(i) = QUALITIES.iter().position(|q| q.1 == Height::Auto) {
            set_quality(i);
        }
        return;
    }
    if ended && crate::cinema::lights_up() {
        autoplay = None;
    }
    if let Some((id, pos, dur)) = save
        && state::may_remember()
    {
        state::write(move |s| s.save_progress(&id, pos, dur));
    }
    if let Some(next) = autoplay
        .filter(|_| state::get::<Autoplay>() && !crate::lockin::covers(mica_core::lock::What::Next))
    {
        AUTOPLAYED.set(true);
        crate::with_app(|d| d.navigate(Route::Watch(next)));
    }
}

/// Slow the timer down when paused or hidden (fewer wakeups), and quit when the window
/// was closed to keep sound going and nothing plays any more.
fn retime_or_quit() {
    let hidden = WINDOW_HIDDEN.get();
    let playing = with(|s| s.player.as_ref().is_some_and(Player::is_playing)).unwrap_or(false);
    if hidden && !playing && !crate::shorts::any_playing() {
        if let Some(m) = MainThreadMarker::new() {
            NSApplication::sharedApplication(m).terminate(None);
        }
        return;
    }
    let want = if !playing {
        2.0
    } else if hidden {
        1.0
    } else {
        0.5
    };
    with(|s| {
        if (s.rate - want).abs() > 0.01 {
            if let Some(t) = s.timer.take() {
                t.invalidate();
            }
            s.timer = Some(make_timer(want));
            s.rate = want;
        }
    });
}

/// What the quality menu shows: its name, or the real height when the picture is another one.
fn quality_title(name: &str, asked: Height, shown: u32) -> String {
    match asked {
        Height::Auto if shown > 0 => format!("Auto {shown}p"),
        Height::Fixed(n) if shown > 0 && shown + n / 20 < n => format!("{n}p\u{2192}{shown}p"),
        _ => name.to_owned(),
    }
}

fn refresh() {
    with(|s| {
        let (Some(p), Some(c)) = (&s.player, &s.controls) else {
            return;
        };
        let (pos, dur) = (p.position(), p.duration());
        let (want, name, svg) = if p.is_playing() {
            ("pause", "Pause", crate::playicons::PAUSE)
        } else {
            ("play", "Play", crate::playicons::PLAY)
        };
        if c.play.identifier().is_none_or(|i| i.to_string() != want)
            && let Some(m) = MainThreadMarker::new()
        {
            c.play.setIdentifier(Some(&NSString::from_str(want)));
            c.play.setToolTip(Some(&NSString::from_str(name)));
            c.play
                .setAccessibilityLabel(Some(&NSString::from_str(name)));
            crate::playicons::set_icon(m, &c.play, svg, BADGE_INK);
        }
        let speed = format!("{}x", p.speed().max(0.25));
        if c.speed.attributedTitle().string().to_string() != speed {
            c.speed
                .setAttributedTitle(&crate::ui::attributed(&speed, 14.0, true, BADGE_INK));
        }
        if s.local_path.is_none()
            && let Some(i) = QUALITIES.iter().position(|q| q.1 == s.height)
        {
            let shown = p.shown_lines();
            for (k, (name, _)) in QUALITIES.iter().enumerate() {
                let want = if k == i {
                    quality_title(name, s.height, shown)
                } else {
                    (*name).to_owned()
                };
                if let Some(item) = c.quality.itemAtIndex(k as isize)
                    && item.title().to_string() != want
                {
                    item.setTitle(&NSString::from_str(&want));
                }
            }
        }
        let name = chapter_at(&s.chapters, pos).unwrap_or("");
        if c.chapter.stringValue().to_string() != name {
            c.chapter.setStringValue(&NSString::from_str(name));
        }
        if s.gap_for != (dur, c.seek.frame().size.width) {
            s.gap_for = (dur, c.seek.frame().size.width);
            layout_gaps(c, &s.chapters, dur);
        }
        let muted = p.muted();
        let bars = crate::playicons::bars(p.volume(), muted);
        let want = format!("{bars} {muted}");
        if c.mute.identifier().is_none_or(|i| i.to_string() != want)
            && let Some(m) = MainThreadMarker::new()
        {
            c.mute.setIdentifier(Some(&NSString::from_str(&want)));
            let name = if muted { "Sound on" } else { "Mute" };
            c.mute.setToolTip(Some(&NSString::from_str(name)));
            c.mute
                .setAccessibilityLabel(Some(&NSString::from_str(name)));
            crate::playicons::set_icon(m, &c.mute, crate::playicons::speaker(bars), BADGE_INK);
        }
        let live = p.is_live();
        let time = if live {
            live_text(p.behind())
        } else {
            format!("{} / {}", fmt_time(pos), fmt_time(dur))
        };
        c.time.setStringValue(&NSString::from_str(&time));
        crate::corner::tick(p.is_playing(), &time);
        if live {
            c.go_live.setHidden(MINI.get());
            c.go_live.setEnabled(p.behind() > 5.0);
            c.go_live
                .setAlphaValue(if p.behind() > 5.0 { 1.0 } else { 0.55 });
        }
        if !s.dragging {
            if live {
                // The timeline is the part that can still be rewound.
                if let Some((a, b)) = p.seekable() {
                    c.seek.setDoubleValue(((pos - a) / (b - a)).clamp(0.0, 1.0));
                    c.paint_played();
                }
            } else if dur > 0.0 {
                c.seek.setDoubleValue(pos / dur);
                c.paint_played();
            }
        }
    });
}

impl Controls {
    /// Solid white up to the knob, which travels inside the slider's own ends.
    fn paint_played(&self) {
        let w = self.rail.frame().size.width;
        let to = 6.0 + self.seek.doubleValue().clamp(0.0, 1.0) * (w - 12.0);
        objc2_quartz_core::CATransaction::begin();
        objc2_quartz_core::CATransaction::setDisableActions(true);
        self.played.setFrame(rect(0.0, 0.0, to.max(0.0), 6.0));
        objc2_quartz_core::CATransaction::commit();
    }

    fn views(&self) -> [&NSView; 17] {
        [
            &self.rail,
            &self.gap_view,
            &self.play,
            &self.next,
            &self.mute,
            &self.seek,
            &self.time,
            &self.volume,
            &self.quality,
            &self.captions,
            &self.pip,
            &self.air,
            &self.full,
            &self.wide,
            &self.speed,
            &self.go_live,
            &self.chapter,
        ]
    }
}

/// Cinema: pretend the pointer rested for `idle` ticks, and look at the controls now.
pub(crate) fn nudge(idle: u32) {
    with(|s| s.idle = idle);
    auto_hide();
}

/// Full screen only: the controls fade out when the pointer has rested for 2.5 s and
/// come back when it moves.
fn auto_hide() {
    with(|s| {
        let Some(c) = &s.controls else { return };
        if !s.fs {
            return;
        }
        let m = NSEvent::mouseLocation();
        let moved = (m.x - s.mouse.0).abs() + (m.y - s.mouse.1).abs() > 1.0;
        s.mouse = (m.x, m.y);
        s.idle = if moved { 0 } else { s.idle + 1 };
        let want = s.idle < crate::cinema::idle_ticks()
            || s.player.as_ref().is_some_and(|p| !p.is_playing());
        if want != s.shown {
            s.shown = want;
            let secs = crate::cinema::fade_secs(want);
            for v in c.views() {
                crate::keyhud::set_opacity_in(v, if want { 1.0 } else { 0.0 }, secs);
            }
            c.air.setHidden(!want);
            crate::keyhud::fade_layer(&c.shade, if want { 1.0 } else { 0.0 }, secs);
            crate::cinema::controls_shown(&s.host, want, secs);
            crate::captions::lift(want);
            if !want {
                NSCursor::setHiddenUntilMouseMoves(true);
            }
        }
    });
}

fn layout_gaps(c: &Controls, chapters: &[(u64, String)], dur: f64) {
    let fr = gap_fractions(chapters, dur);
    let Some(root) = c.gap_view.layer() else {
        return;
    };
    c.gap_view.setFrame(c.seek.frame());
    let mut gaps = c.gaps.borrow_mut();
    for g in gaps.drain(..) {
        g.removeFromSuperlayer();
    }
    let w = c.seek.frame().size.width;
    let h = c.seek.frame().size.height;
    objc2_quartz_core::CATransaction::begin();
    objc2_quartz_core::CATransaction::setDisableActions(true);
    for f in fr {
        let g = objc2_quartz_core::CALayer::layer();
        g.setBackgroundColor(Some(&color(0x0D0D0D).CGColor()));
        // The knob's half width keeps the track clear of the ends.
        g.setFrame(rect(8.0 + f * (w - 16.0) - 1.5, 0.0, 3.0, h));
        root.addSublayer(&g);
        gaps.push(g);
    }
    objc2_quartz_core::CATransaction::commit();
}

/// Fit the video to the view and put the controls along the bottom.
/// Sharpen / Smooth motion follow the player, its size and the settings (picture.rs).
fn picture_sync(s: &Session) {
    if let Some(p) = &s.player
        && !is_audio_only()
    {
        let scale = s.host.window().map_or(2.0, |w| w.backingScaleFactor());
        crate::picture::sync(&s.host, p.item(), p.layer(), scale, p.master_text());
    } else {
        crate::picture::stop();
    }
}

pub(crate) fn relayout() {
    with(|s| {
        let b = s.host.bounds();
        let (w, h) = (b.size.width, b.size.height);
        let full = is_full_screen();
        let pic = pic_rect(&s.host);
        objc2_quartz_core::CATransaction::begin();
        objc2_quartz_core::CATransaction::setDisableActions(true);
        s.pic.setFrame(b);
        s.pic.setCornerRadius(if full { 0.0 } else { CARD_RADIUS });
        objc2_quartz_core::CATransaction::commit();
        let mut filled = false;
        if let Some(p) = &s.player {
            if s.height == Height::Auto && s.local_path.is_none() && !is_audio_only() {
                // Full screen and Smart quality off ask for the most; the limit of the
                // picture applies again as soon as it is neither.
                let lines = if full || !state::get::<SmartQuality>() {
                    1080
                } else {
                    let backing = s.host.window().map_or(2.0, |w| w.backingScaleFactor());
                    ((pic.size.height * backing).ceil() as u32).clamp(360, 1080)
                };
                p.fit_lines(lines);
            }
            objc2_quartz_core::CATransaction::begin();
            objc2_quartz_core::CATransaction::setDisableActions(true);
            // A frame is only well defined while the layer is not scaled.
            p.layer()
                .setTransform(objc2_quartz_core::CATransform3D::new_scale(1.0, 1.0, 1.0));
            crate::zoom::place(p.layer(), pic, if full { 0.0 } else { CARD_RADIUS });
            filled = crate::cinema::fit(p.layer(), pic, p.shape(), full);
            filled |= crate::zoom::apply(p.layer(), pic, p.video_rect());
            p.layer()
                .setCornerRadius(if full { 0.0 } else { CARD_RADIUS });
            p.layer().setMasksToBounds(true);
            objc2_quartz_core::CATransaction::commit();
        }
        let mode = if MINI.get() {
            crate::captions::Mode::Corner
        } else if full {
            crate::captions::Mode::Full
        } else {
            crate::captions::Mode::Window
        };
        let vr = s.player.as_ref().map(Player::video_rect);
        let shown = match vr {
            Some(v) if !filled && v.size.width > 40.0 && v.size.height > 40.0 => rect(
                pic.origin.x + v.origin.x,
                pic.origin.y + v.origin.y,
                v.size.width.min(pic.size.width),
                v.size.height.min(pic.size.height),
            ),
            _ => pic,
        };
        picture_sync(s);
        crate::captions::layout(&s.host, shown, mode, s.shown);
        if full != s.fs {
            s.fs = full;
            s.idle = 0;
            s.shown = true;
            if let Some(c) = &s.controls {
                crate::keyhud::fade_layer(&c.shade, 1.0, 0.0);
                for v in c.views() {
                    crate::keyhud::set_opacity(v, 1.0);
                }
            }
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
            let mini = MINI.get();
            let y = h - if mini { SEEK_LINE } else { STRIP_H };
            // Docked at the top of the right column the strip keeps only play, next,
            // time and the timeline.
            let time_x = if s.next.is_none() { 46.0 } else { 84.0 };
            let time_w = if s.live { 172.0 } else { 110.0 };
            // The time must end before the speed button begins: the volume slider goes
            // first, then everything but the basics.
            let left = if full { 40.0 } else { 80.0 };
            // The AirPlay button sits next to Picture in picture; the rest moves over for it.
            let air_x = w - 84.0 - left - 40.0;
            let left = left + 40.0;
            let speed_x = w - 348.0 - left;
            let slim = time_x + 130.0 + time_w + 8.0 > speed_x;
            let compact = w < 600.0 || time_x + 40.0 + time_w + 8.0 > speed_x;
            for v in [&c.play as &NSView, &c.time, &c.chapter] {
                v.setHidden(mini);
            }
            c.go_live.setHidden(mini || !s.live);
            c.next.setHidden(mini || s.next.is_none());
            for v in [
                &c.volume as &NSView,
                &c.quality,
                &c.captions,
                &c.pip,
                &c.full,
                &c.mute,
                &c.speed,
            ] {
                v.setHidden(compact || mini);
            }
            c.wide.setHidden(compact || mini || full);
            c.air.setHidden(compact || mini || (full && !s.shown));
            objc2_quartz_core::CATransaction::begin();
            objc2_quartz_core::CATransaction::setDisableActions(true);
            c.shade.setHidden(!full);
            c.shade.setFrame(rect(0.0, h - 210.0, w, 210.0));
            objc2_quartz_core::CATransaction::commit();
            if mini {
                c.seek
                    .setFrame(rect(8.0, y, (w - 16.0).max(40.0), SEEK_LINE));
            } else {
                // The timeline has a line of its own across the strip; the buttons sit
                // under it.
                // Go live sits at the right end of the timeline's line.
                let room = if s.live { 88.0 } else { 0.0 };
                c.seek
                    .setFrame(rect(16.0, y + 10.0, (w - 32.0 - room).max(40.0), 22.0));
                c.go_live
                    .setFrame(rect(w - 16.0 - 76.0, y + 11.0, 76.0, 24.0));
            }
            let sf = c.seek.frame();
            c.gap_view.setFrame(sf);
            c.rail.setFrame(rect(
                sf.origin.x + 2.0,
                sf.origin.y + (sf.size.height - 6.0) / 2.0,
                (sf.size.width - 4.0).max(0.0),
                6.0,
            ));
            c.paint_played();
            let row = y + 38.0;
            c.play.setFrame(rect(8.0, row, 36.0, 36.0));
            c.next.setFrame(rect(46.0, row, 36.0, 36.0));
            // Without a Next button the time moves left to close the gap.
            let mut x = time_x;
            if !compact {
                c.mute.setFrame(rect(x, row, 36.0, 36.0));
                c.volume.setFrame(rect(x + 38.0, row + 8.0, 84.0, 20.0));
                c.volume.setHidden(slim || mini);
                x += if slim { 40.0 } else { 130.0 };
            }
            let tw = if s.live { 172.0 } else { 110.0 };
            c.time.setFrame(rect(x, row + 9.0, tw, 18.0));
            c.chapter.setFrame(rect(
                x + tw + 4.0,
                row + 9.0,
                (speed_x - x - tw - 12.0).max(0.0),
                18.0,
            ));
            // A few letters and dots say nothing: the name shows only where it has room.
            c.chapter
                .setHidden(mini || compact || s.live || speed_x - x - tw < 90.0);
            c.full.setFrame(rect(w - 44.0, row, 36.0, 36.0));
            c.wide.setFrame(rect(w - 84.0, row, 36.0, 36.0));
            crate::cinema::layout(w, row, left - 40.0, compact || mini);
            c.pip
                .setFrame(rect(w - 84.0 - (left - 40.0), row, 36.0, 36.0));
            c.air.setFrame(rect(air_x, row, 36.0, 36.0));
            c.quality
                .setFrame(rect(w - 184.0 - left, row + 5.0, 92.0, 26.0));
            c.captions
                .setFrame(rect(w - 296.0 - left, row + 5.0, 104.0, 26.0));
            c.speed
                .setFrame(rect(w - 348.0 - left, row + 3.0, 48.0, 30.0));
            if s.gap_for.1 != c.seek.frame().size.width {
                s.gap_for = (0.0, 0.0);
            }
            crate::sponsor::layout(c.seek.frame(), y);
        }
    });
}

/// Leaving the Watch screen: stop the player, drop the layer, remove timer and monitors
/// (plan §7 "Releasing memory").
pub(crate) fn stop() {
    // Audio-only is for the video it was chosen on, not every video after it.
    AUDIO_ONLY.set(false);
    crate::picture::stop();
    crate::zoom::reset();
    crate::stats_overlay::hide();
    crate::cinema::forget_fill();
    crate::keyhud::clear();
    crate::captions::clear();
    crate::preview::clear();
    crate::corner::clear();
    crate::handoff::stop();
    let Some(mut s) = SESSION.with_borrow_mut(Option::take) else {
        return;
    };
    if let Some(p) = &s.player {
        save_progress(&s.id, p);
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
    leave_full(&s.host, true);
    if !system::pip_held() {
        crate::sponsor::end();
    }
    // Leaving Watch with PiP open keeps the video going in its window.
    let held = crate::timed("player drop", || match (s.player.take(), s.pip.take()) {
        (Some(player), Some(pip)) if pip.active() => {
            system::hold(system::Held {
                player,
                pip,
                id: s.id.clone(),
                next: s.next.clone(),
            });
            true
        }
        _ => false,
    });
    if held {
        crate::sponsor::detach();
    } else {
        system::teardown();
    }
    #[cfg(feature = "test-hooks")]
    if std::env::var_os("MICA_SYS_TEST").is_some() {
        eprintln!(
            "systest after leaving (held={held}): {}",
            system::describe()
        );
    }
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
/// second; `MICA_PLAY_LEAVE_AFTER=<s>` pauses and goes Home after that many seconds of playback
/// (`MICA_PLAY_LEAVE_KEEP=1`: without pausing, so the video moves to the corner).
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
    if std::env::var_os("MICA_SYS_TEST").is_some() {
        sys_test(n);
    }
    // MICA_TEST_REAL="focus:page;space;focus:button;space;...": real NSEvents through
    // NSApplication.sendEvent, one step per tick from tick 24 (see `real_step`).
    if let Ok(spec) = std::env::var("MICA_TEST_REAL")
        && n >= 24
        && let Some(step) = spec.split(';').nth((n - 24) as usize)
        && let Some(mtm) = MainThreadMarker::new()
    {
        real_step(mtm, step);
    }
    // MICA_TEST_KEYS="space,j,shift+.,9": one key per tick from tick 24, through the
    // same table and actions as a real key press (not the NSEvent decoding).
    if let Ok(keys) = std::env::var("MICA_TEST_KEYS")
        && n >= 24
        && let Some(k) = keys.split(',').nth((n - 24) as usize)
        && let Some(mtm) = MainThreadMarker::new()
    {
        let (shift, name) = k.strip_prefix("shift+").map_or((false, k), |r| (true, r));
        let a = crate::keys::act(name, shift, &|_| None);
        eprintln!("key {k} -> {a:?}");
        if let Some(a) = a {
            run_act(mtm, a);
        }
        let st = with(|s| {
            s.player.as_ref().map(|p| {
                format!(
                    "pos={:.1} dur={:.0} live={} behind={:.0} vol={:.2} muted={} speed={} playing={}",
                    p.position(),
                    p.duration(),
                    p.is_live(),
                    p.behind(),
                    p.volume(),
                    p.muted(),
                    p.speed(),
                    p.is_playing()
                )
            })
        })
        .flatten();
        eprintln!("key state {}", st.unwrap_or_default());
    }
    if n.is_multiple_of(10)
        && n >= 20
        && std::env::var_os("MICA_TEST_PROBE").is_some()
        && let Some(l) = with(|s| s.player.as_ref().map(Player::frame_probe)).flatten()
    {
        let order = with(|s| {
            // SAFETY: property read on the main thread.
            let subs = s.host.layer().and_then(|l| unsafe { l.sublayers() })?;
            let pl = s.player.as_ref()?.layer();
            let at = |t: &objc2_quartz_core::CALayer| {
                subs.iter()
                    .position(|x| std::ptr::eq(&*x, t))
                    .map_or(-1, |i| i as isize)
            };
            let pic = s.pic.clone();
            Some(format!(
                "sublayers={} player_layer_at={} backdrop_at={} player_frame_h={:.0}",
                subs.len(),
                at(p_as_calayer(pl)),
                at(&pic),
                pl.frame().size.height
            ))
        })
        .flatten();
        let gaps = with(|s| {
            s.controls.as_ref().map(|c| {
                // SAFETY: property read on the main thread.
                c.gap_view
                    .layer()
                    .and_then(|l| unsafe { l.sublayers() })
                    .map_or(0, |a| a.len())
            })
        })
        .flatten();
        eprintln!(
            "probe {l} {} gap_layers={gaps:?}",
            order.unwrap_or_default()
        );
    }
    if n == 24
        && let Some(y) = std::env::var("MICA_TEST_SCROLL")
            .ok()
            .and_then(|v| v.parse::<f64>().ok())
    {
        crate::with_app(|d| d.test_scroll(y));
    }
    // MICA_TEST_CLOSE=<tick>: close the window as the red button does; MICA_TEST_REOPEN=<tick>
    // brings it back behind the desktop (never in front); MICA_TEST_PAUSE=<tick> pauses.
    let at = |k: &str| std::env::var(k).ok().and_then(|v| v.parse::<u32>().ok());
    if at("MICA_TEST_CLOSE") == Some(n) {
        eprintln!("test: closing the window");
        if let Some(w) = with(|s| s.host.window()).flatten() {
            w.close();
        }
    }
    if at("MICA_TEST_REOPEN") == Some(n) {
        eprintln!("test: reopening the window");
        if let Some(w) = with(|s| s.host.window()).flatten() {
            w.orderBack(None);
        }
        window_hidden(false);
    }
    if at("MICA_TEST_PAUSE") == Some(n) {
        eprintln!("test: pausing");
        with(|s| s.player.as_ref().map(Player::pause));
    }
    if n.is_multiple_of(4) && std::env::var_os("MICA_TEST_CLOSE").is_some() {
        let st = with(|s| {
            s.player.as_ref().map(|p| {
                format!(
                    "attached={} playing={} pos={:.1} timer={}",
                    // SAFETY: property read on the main thread.
                    MainThreadMarker::new()
                        .is_some_and(|m| unsafe { p.layer().player(m) }.is_some()),
                    p.is_playing(),
                    p.position(),
                    s.rate
                )
            })
        })
        .flatten();
        eprintln!(
            "test: n={n} hidden={} {}",
            WINDOW_HIDDEN.get(),
            st.unwrap_or_default()
        );
    }
    if n == 24
        && let Some(f) = std::env::var("MICA_TEST_PREVIEW")
            .ok()
            .and_then(|v| v.parse::<f64>().ok())
    {
        preview_at(None, Some(f));
    }
    if n == 24
        && std::env::var_os("MICA_TEST_FLICK").is_some()
        && let Some((host, id)) = with(|s| (s.host.clone(), s.id.clone()))
    {
        crate::preview::rest_on(&host, &id);
    }
    let leave = std::env::var("MICA_PLAY_LEAVE_AFTER")
        .ok()
        .and_then(|v| v.parse::<u32>().ok());
    // Pause one tick before leaving, as a person does: reading the position in the
    // same breath as a pause blocks for tens of milliseconds and would hide real timings.
    if leave.is_some_and(|l| n == l * 2) && std::env::var_os("MICA_PLAY_LEAVE_KEEP").is_none() {
        with(|s| s.player.as_ref().map(Player::pause));
    }
    if leave.is_some_and(|l| n == l * 2 + 1) {
        eprintln!("play leaving");
        crate::with_app(|d| d.navigate(Route::Home));
    }
}

/// `MICA_SYS_TEST=1`: exercises Now Playing, the media key handlers, captions and the
/// PiP controller (created, never started: its window would pop up) at fixed ticks.
#[cfg(feature = "test-hooks")]
fn sys_test(n: u32) {
    let say = |what: &str| eprintln!("systest {what}: {}", system::describe());
    match n {
        20 => {
            say("initial");
            let (names, sel) = with(|s| {
                s.player
                    .as_ref()
                    .map(|p| (p.captions(), p.caption_selected()))
            })
            .flatten()
            .unwrap_or_default();
            eprintln!("systest captions: {names:?} selected={sel:?}");
            let pip = with(|s| {
                let p = s.player.as_ref()?;
                s.pip = Pip::new(MainThreadMarker::new()?, p.layer());
                s.pip.as_ref().map(|x| (x.possible(), x.active()))
            })
            .flatten();
            eprintln!("systest pip controller (possible, active): {pip:?}");
        }
        22 => {
            system::test_remote("pause");
            say("after remote pause");
        }
        24 => {
            system::test_remote("play");
            say("after remote play");
        }
        26 => {
            system::test_remote("skip+");
            say("after remote skip +10");
        }
        28 => {
            toggle_captions();
            let sel = with(|s| s.player.as_ref().map(Player::caption_selected)).flatten();
            eprintln!("systest captions after C: {sel:?}");
            toggle_captions();
            let sel = with(|s| s.player.as_ref().map(Player::caption_selected)).flatten();
            eprintln!("systest captions after C again: {sel:?}");
        }
        30 => {
            let ok = system::test_remote("next");
            eprintln!("systest remote next handled: {ok}");
        }
        _ => {}
    }
}

#[cfg(feature = "test-hooks")]
fn p_as_calayer(l: &objc2_av_foundation::AVPlayerLayer) -> &objc2_quartz_core::CALayer {
    l
}

/// ANSI key codes for the keys the player answers to.
#[cfg(feature = "test-hooks")]
pub(crate) fn test_key_code(name: &str) -> Option<u16> {
    key_code(name)
}

#[cfg(feature = "test-hooks")]
fn key_code(name: &str) -> Option<u16> {
    Some(match name {
        "a" => 0,
        "c" => 8,
        "f" => 3,
        "g" => 5,
        "z" => 6,
        "r" => 15,
        "i" => 34,
        "j" => 38,
        "k" => 40,
        "l" => 37,
        "m" => 46,
        "n" => 45,
        "p" => 35,
        "t" => 17,
        "w" => 13,
        "return" => 36,
        "0" => 29,
        "1" => 18,
        "5" => 23,
        "9" => 25,
        "," => 43,
        "." => 47,
        "/" => 44,
        "space" => 49,
        "tab" => 48,
        "left" => 123,
        "right" => 124,
        "down" => 125,
        "up" => 126,
        "home" => 115,
        "end" => 119,
        "esc" => 53,
        _ => return None,
    })
}

/// One step of a real-event run: `focus:page`, `focus:play`, `focus:speed`, `focus:field`,
/// `click:speed` (focus plus a mouse click, so keyboard navigation is off), `tab`, or a key
/// (`space`, `shift+n`). Keys are built as NSEvents and sent through the application, so
/// the local monitor and AppKit's own key handling both run.
#[cfg(feature = "test-hooks")]
fn real_step(mtm: MainThreadMarker, step: &str) {
    let Some(host) = with(|s| s.host.clone()) else {
        eprintln!("real {step}: no player");
        return;
    };
    let Some(win) = host.window() else { return };
    let button = |s: &Session, which: &str| {
        s.controls.as_ref().map(|c| match which {
            "play" => c.play.clone(),
            "speed" => c.speed.clone(),
            _ => c.next.clone(),
        })
    };
    if let Some(what) = step.strip_prefix("focus:") {
        match what {
            "page" => {
                if let Some(cv) = win.contentView() {
                    let r: &NSResponder = &cv;
                    win.makeFirstResponder(Some(r));
                }
            }
            "field" => {
                let f = NSTextField::textFieldWithString(&NSString::from_str(""), mtm);
                if let Some(cv) = win.contentView() {
                    cv.addSubview(&f);
                }
                let r: &NSResponder = &f;
                win.makeFirstResponder(Some(r));
                eprintln!("real focus:field editing={}", f.currentEditor().is_some());
            }
            // The description: text that can be selected, not typed in.
            "text" => {
                fn find(v: &NSView) -> Option<Retained<NSText>> {
                    v.subviews().iter().find_map(|s| {
                        match Retained::downcast::<NSText>(s.clone()) {
                            Ok(t) if !t.isEditable() => Some(t),
                            _ => find(&s),
                        }
                    })
                }
                let t = win.contentView().and_then(|c| find(&c));
                let ok = t.is_some_and(|t| win.makeFirstResponder(Some(&t)));
                eprintln!("real focus:text taken={ok}");
            }
            // A search box that went out of sight with the focus still in it.
            "gone" => {
                let f = NSTextField::textFieldWithString(&NSString::from_str(""), mtm);
                let holder = NSView::new(mtm);
                holder.addSubview(&f);
                if let Some(cv) = win.contentView() {
                    cv.addSubview(&holder);
                }
                win.makeFirstResponder(Some(&f));
                let editor = win.firstResponder();
                holder.setHidden(true);
                if let Some(e) = editor {
                    win.makeFirstResponder(Some(&e));
                }
            }
            b => {
                if let Some(b) = with(|s| button(s, b)).flatten() {
                    let r: &NSResponder = &b;
                    win.makeFirstResponder(Some(r));
                }
            }
        }
        eprintln!("real {step} ok");
        return;
    }
    if let Some(v) = step
        .strip_prefix("volume:")
        .and_then(|v| v.parse::<f64>().ok())
    {
        if let Some((sl, t)) = with(|s| {
            s.controls
                .as_ref()
                .map(|c| (c.volume.clone(), s.target.clone()))
        })
        .flatten()
        {
            sl.setDoubleValue(v);
            // SAFETY: the slider's own action on its own target.
            let _: () = unsafe { msg_send![&*t, volumeSlider: &*sl] };
            with(|s| s.player.as_ref().map(|p| p.set_muted(false)));
            refresh();
            with(|s| s.player.as_ref().map(|p| p.set_muted(true)));
            let icon = with(|s| {
                s.controls
                    .as_ref()
                    .and_then(|c| c.mute.identifier())
                    .map(|i| i.to_string())
            });
            eprintln!("real volume:{v} icon={icon:?}");
        }
        return;
    }
    // `dip:0.3` as if the network gave 0.3 Mbit/s; `dip:0` ends it. `hide`, `show`: the window.
    if let Some(v) = step
        .strip_prefix("dip:")
        .and_then(|v| v.parse::<f64>().ok())
    {
        with(|s| s.player.as_ref().map(|p| p.test_dip(v * 1e6)));
        eprintln!("real {step}");
        return;
    }
    // `slow`: the connection stalled as often as it takes for the lowest sizes.
    if step == "slow" {
        with(|s| s.player.as_ref().map(Player::test_stalls));
        eprintln!("real {step}");
        return;
    }
    if step == "zoomlog" {
        eprintln!("real {}", crate::zoom::describe());
        return;
    }
    if step == "hide" || step == "show" {
        window_hidden(step == "hide");
        eprintln!("real {step}");
        return;
    }
    if step == "click:picture" {
        let pic = pic_rect(&host);
        let at = host.convertPoint_toView(
            NSPoint::new(pic.size.width / 3.0, pic.size.height / 3.0),
            None,
        );
        let hit = win
            .contentView()
            .and_then(|c| c.hitTest(at))
            .is_some_and(|v| std::ptr::eq(&*v as *const NSView, &**host as *const NSView));
        for kind in [NSEventType::LeftMouseDown, NSEventType::LeftMouseUp] {
            if let Some(e) = NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(
                kind, at, NSEventModifierFlags::empty(), 0.0, win.windowNumber(), None, 0, 1, 1.0,
            ) {
                win.sendEvent(&e);
            }
        }
        let playing = with(|s| s.player.as_ref().map(Player::is_playing)).flatten();
        eprintln!("real click:picture hit_video={hit} playing={playing:?}");
        return;
    }
    if let Some(which) = step.strip_prefix("click:") {
        if let Some(b) = with(|s| button(s, which)).flatten() {
            let r: &NSResponder = &b;
            win.makeFirstResponder(Some(r));
        }
        KEYBOARD_NAV.set(false);
        eprintln!("real {step} ok (mouse click state)");
        return;
    }
    // `sleep:20` arms the timer for 20 seconds, `sleep:end` for the end of the video.
    if let Some(v) = step.strip_prefix("sleep:") {
        let t = match v.parse::<u64>() {
            Ok(n) => {
                sleep::Timer::At(std::time::Instant::now() + std::time::Duration::from_secs(n))
            }
            Err(_) if v == "end" => sleep::Timer::EndOfVideo,
            Err(_) => sleep::Timer::Off,
        };
        set_sleep(mtm, t, "Sleep timer");
        eprintln!("real {step}");
        return;
    }
    // `holddown:space` and `holdup:space`: only the press or only the release.
    let (down, up, step) = match (step.strip_prefix("holddown:"), step.strip_prefix("holdup:")) {
        (Some(k), _) => (true, false, k),
        (_, Some(k)) => (false, true, k),
        _ => (true, true, step),
    };
    let (shift, name) = step
        .strip_prefix("shift+")
        .map_or((false, step), |r| (true, r));
    let Some(code) = key_code(name) else {
        eprintln!("real {step}: unknown key");
        return;
    };
    let chars = match name {
        "space" => " ".to_owned(),
        "tab" => "\t".to_owned(),
        "left" | "right" | "up" | "down" | "home" | "end" | "esc" => String::new(),
        c if shift => match c {
            "," => "<".into(),
            "." => ">".into(),
            "/" => "?".into(),
            other => other.to_uppercase(),
        },
        c => c.to_owned(),
    };
    let flags = if shift {
        NSEventModifierFlags::Shift
    } else {
        NSEventModifierFlags::empty()
    };
    for (kind, wanted) in [(NSEventType::KeyDown, down), (NSEventType::KeyUp, up)] {
        if !wanted {
            continue;
        }
        let ev = NSEvent::keyEventWithType_location_modifierFlags_timestamp_windowNumber_context_characters_charactersIgnoringModifiers_isARepeat_keyCode(
            kind,
            NSPoint::new(0.0, 0.0),
            flags,
            0.0,
            win.windowNumber(),
            None,
            &NSString::from_str(&chars),
            &NSString::from_str(&chars.to_lowercase()),
            false,
            code,
        );
        if let Some(ev) = ev {
            NSApplication::sharedApplication(mtm).sendEvent(&ev);
        }
    }
    let st = with(|s| {
        s.player.as_ref().map(|p| {
            format!(
                "pos={:.1} vol={:.2} muted={} speed={} playing={} fs={} help={} corner={}",
                p.position(),
                p.volume(),
                p.muted(),
                p.speed(),
                p.is_playing(),
                is_full_screen(),
                crate::keyhud::help_open(),
                crate::corner::active().is_some()
            )
        })
    })
    .flatten();
    let resp = win
        .firstResponder()
        .map(|r| r.class().name().to_string_lossy().into_owned())
        .unwrap_or_default();
    eprintln!("real {step} -> {} responder={resp}", st.unwrap_or_default());
}

#[cfg(test)]
mod tests {
    #[test]
    fn quality_menu_names_the_real_height() {
        use super::{Height, quality_title};
        assert_eq!(quality_title("1080p", Height::Fixed(1080), 1080), "1080p");
        assert_eq!(quality_title("1080p", Height::Fixed(1080), 1078), "1080p");
        assert_eq!(
            quality_title("1080p", Height::Fixed(1080), 480),
            "1080p\u{2192}480p"
        );
        assert_eq!(quality_title("1080p", Height::Fixed(1080), 0), "1080p");
        assert_eq!(quality_title("Auto", Height::Auto, 720), "Auto 720p");
        assert_eq!(quality_title("Auto", Height::Auto, 0), "Auto");
    }

    #[test]
    fn the_chapter_name_follows_the_position_and_gaps_skip_the_ends() {
        let ch = vec![
            (0, "Intro".to_owned()),
            (60, "Verse".to_owned()),
            (150, "End".to_owned()),
        ];
        assert_eq!(super::chapter_at(&ch, 0.0), Some("Intro"));
        assert_eq!(super::chapter_at(&ch, 59.9), Some("Intro"));
        assert_eq!(super::chapter_at(&ch, 60.0), Some("Verse"));
        assert_eq!(super::chapter_at(&ch, 500.0), Some("End"));
        assert_eq!(super::gap_fractions(&ch, 200.0), vec![0.3, 0.75]);
        assert!(super::gap_fractions(&ch, 0.0).is_empty());
    }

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

    #[test]
    fn messages_name_only_what_mica_has() {
        let all = [
            YtError::Offline,
            YtError::AgeRestricted,
            YtError::LiveUpcoming("x".into()),
            YtError::Premiere("x".into()),
        ];
        for e in all {
            let line = error_line(&e).0;
            assert!(
                !line.contains("Downloads") && !line.contains("1.1"),
                "{line}"
            );
        }
    }

    #[test]
    fn a_stream_that_has_not_started_says_when() {
        assert_eq!(
            starts_line("Premieres in 2 hours").as_deref(),
            Some("Premieres in 2 hours")
        );
        assert_eq!(starts_line("  \n "), None);
        assert_eq!(starts_line(&"x".repeat(200)), None);
    }

    #[test]
    fn an_unplayable_video_says_why_in_youtubes_words() {
        let ended =
            YtError::ClientUnavailable("This live stream recording is not available.".into());
        assert_eq!(
            reason_line(&ended).as_deref(),
            Some("This live stream recording is not available.")
        );
        assert!(error_line(&ended).2, "Open in browser stays");
        assert_eq!(
            reason_line(&YtError::ClientUnavailable(String::new())),
            None
        );
        assert_eq!(reason_line(&YtError::Private), None);
    }

    #[test]
    fn live_time_says_how_far_behind() {
        assert_eq!(live_text(3.0), "Live");
        assert_eq!(live_text(45.0), "Live · 45 s behind");
        assert_eq!(live_text(125.0), "Live · 2:05 behind");
    }

    #[test]
    fn the_speed_menu_covers_quarter_to_double() {
        let s = &crate::keys::SPEEDS;
        assert_eq!((s[0], s[s.len() - 1]), (0.25, 2.0));
        assert_eq!(speed_name(1.0), "Normal");
        assert_eq!(speed_name(0.75), "0.75x");
    }

    #[test]
    fn audio_only_toggles_cleanly() {
        AUDIO_ONLY.set(false);
        assert!(!is_audio_only());
        toggle_audio_only();
        assert!(is_audio_only());
        toggle_audio_only();
        assert!(!is_audio_only());
    }
}
