//! Cinema: the film alone on black, in the window's own full screen. The picture only: no
//! seats, no curtains. Controls and pointer fade away, and at the end the lights come up
//! on the video page.
//!
//! `playback.rs` calls `attach`, `layout`, `controls_shown`, `idle_ticks`,
//! `fade_secs`, `lights_up`, `left` and `leave`; the mouse monitor calls `moved`.
//! Sound belongs to someone else: `sound_on` marks the place where it would be switched on.

use std::cell::{Cell, RefCell};
use std::ptr::NonNull;

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{MainThreadMarker, MainThreadOnly, Message, define_class, msg_send, sel};
use objc2_app_kit::{NSAutoresizingMaskOptions as Resize, NSButton, NSView};
use objc2_foundation::{NSObject, NSObjectProtocol, NSTimer};

use crate::theme::*;
use crate::ui::{flip, rect};

/// The dark moment before the film, and the time the picture takes to come up out of it.
const DARK: f64 = 0.35;
const COME_UP: f64 = 0.8;
/// Controls hide after 4 player ticks of half a second.
const IDLE_TICKS: u32 = 4;
/// First hide after entering is slow; later ones are brisk.
const FIRST_FADE: f64 = 2.0;
const LATER_FADE: f64 = 0.8;

#[derive(Default)]
struct St {
    active: bool,
    /// The way out has begun; further presses wait.
    leaving: bool,
    /// The plain leave is running: let it through.
    finishing: bool,
    first_fade: bool,
    hidden: bool,
    /// Counts entries and cancellations, so a late timer knows it is stale.
    epoch: u32,
    shield: Option<Retained<NSView>>,
    button: Option<Retained<NSButton>>,
    target: Option<Retained<Target>>,
}

thread_local! {
    static ST: RefCell<St> = RefCell::new(St::default());
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "MicaCinemaTarget"]
    struct Target;

    unsafe impl NSObjectProtocol for Target {}

    impl Target {
        #[unsafe(method(toggleCinema:))]
        fn toggle_cinema(&self, _s: Option<&AnyObject>) {
            crate::guard(toggle);
        }
    }
);

const ICON: &str =
    r#"<rect x="2.5" y="5" width="19" height="14" rx="2"/><path d="M10.5 9v6l4.5-3z"/>"#;

pub(crate) fn active() -> bool {
    ST.with_borrow(|s| s.active)
}

/// The player's strip is being built: add the Cinema button to the video area.
pub(crate) fn attach(mtm: MainThreadMarker, host: &NSView) {
    // SAFETY: `init` on a freshly allocated object of this class.
    let target: Retained<Target> = unsafe { msg_send![Target::alloc(mtm), init] };
    let b = crate::playicons::button(
        mtm,
        ICON,
        "Cinema",
        Some(&target),
        sel!(toggleCinema:),
        BADGE_INK,
    );
    host.addSubview(&b);
    ST.with_borrow_mut(|s| {
        s.button = Some(b);
        s.target = Some(target);
    });
}

/// Where the button sits: the slot left of the wide-video button.
pub(crate) fn layout(w: f64, row: f64, left: f64, hide: bool) {
    ST.with_borrow(|s| {
        if let Some(b) = &s.button {
            b.setFrame(rect(w - 44.0 - left, row, 36.0, 36.0));
            b.setHidden(hide);
        }
    });
}

/// The button, key and palette all land here.
pub(crate) fn toggle() {
    let (on, epoch) = ST.with_borrow(|s| (s.active, s.epoch));
    if !on {
        enter();
    } else if crate::playback::is_full_screen() {
        crate::playback::toggle_full_screen();
    } else {
        // Still in the dark moment: change of mind.
        ST.with_borrow_mut(|s| {
            s.active = false;
            s.epoch = epoch + 1;
        });
    }
}

fn root() -> Option<Retained<NSView>> {
    crate::with_app_ref(|d| {
        let v: &NSView = &d.views().root;
        v.retain()
    })
}

fn after(secs: f64, f: impl FnOnce() + 'static) {
    let f = Cell::new(Some(f));
    let block = block2::RcBlock::new(move |_t: NonNull<NSTimer>| {
        if let Some(f) = f.take() {
            crate::guard(f);
        }
    });
    // SAFETY: the block only touches main-thread state.
    unsafe { NSTimer::scheduledTimerWithTimeInterval_repeats_block(secs, false, &block) };
}

/// A black view over the whole window, at `from`, on top of everything.
fn cover(mtm: MainThreadMarker, root: &NSView, from: f32) -> Retained<NSView> {
    let c = flip(mtm, Some(0x000000), 0.0);
    c.setFrame(root.bounds());
    c.setAutoresizingMask(Resize::ViewWidthSizable | Resize::ViewHeightSizable);
    if let Some(l) = c.layer() {
        l.setOpacity(from);
    }
    root.addSubview(&c);
    let v: &NSView = &c;
    v.retain()
}

fn fade_cover(c: &NSView, to: f32, secs: f64) {
    if let Some(l) = c.layer() {
        crate::keyhud::fade_layer(&l, to, secs);
    }
}

/// Take the cover away after it has faded to nothing.
fn fade_out_and_remove(c: Retained<NSView>, secs: f64) {
    fade_cover(&c, 0.0, secs);
    after(secs + 0.05, move || c.removeFromSuperview());
}

fn enter() {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let Some(root) = root() else { return };
    if !crate::playback::has_player() {
        return;
    }
    let epoch = ST.with_borrow_mut(|s| {
        s.active = true;
        s.leaving = false;
        s.first_fade = true;
        s.epoch += 1;
        s.epoch
    });
    if crate::startup::reduce_motion() || crate::playback::is_full_screen() {
        begin(mtm, epoch, None);
        return;
    }
    let c = cover(mtm, &root, 0.0);
    fade_cover(&c, 1.0, DARK);
    after(DARK, move || begin(mtm, epoch, Some(c)));
}

/// The dark moment is over: fill the screen and bring the picture up out of the dark.
fn begin(mtm: MainThreadMarker, epoch: u32, cover_view: Option<Retained<NSView>>) {
    let stale = ST.with_borrow(|s| s.epoch != epoch || !s.active);
    if stale {
        if let Some(c) = cover_view {
            fade_out_and_remove(c, 0.2);
        }
        return;
    }
    if !crate::playback::is_full_screen() {
        crate::playback::toggle_full_screen();
    }
    if !crate::playback::is_full_screen() {
        ST.with_borrow_mut(|s| s.active = false);
        if let Some(c) = cover_view {
            fade_out_and_remove(c, 0.2);
        }
        return;
    }
    sound_on();
    let _ = mtm;
    if let Some(c) = cover_view {
        // The video area went on top of the cover when it moved.
        if let Some(r) = root() {
            c.removeFromSuperview();
            r.addSubview(&c);
        }
        fade_out_and_remove(c, COME_UP);
    }
    // The controls go next, slowly.
    crate::playback::nudge(IDLE_TICKS);
}

/// The sound's one place: called when the dark moment ends and the film is on screen.
fn sound_on() {}

pub(crate) fn idle_ticks() -> u32 {
    if active() { IDLE_TICKS } else { 5 }
}

/// How long the controls take to fade in or out. In Cinema the first fade is the slow one.
pub(crate) fn fade_secs(show: bool) -> f64 {
    if !active() {
        return 0.26;
    }
    ST.with_borrow_mut(|s| {
        if show {
            0.2
        } else if std::mem::take(&mut s.first_fade) {
            FIRST_FADE
        } else {
            LATER_FADE
        }
    })
}

/// The controls showed or hid: hidden controls take no clicks (a clear view in front
/// passes them to the video area, where a click plays or pauses).
pub(crate) fn controls_shown(host: &NSView, show: bool, secs: f64) {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    ST.with_borrow_mut(|s| {
        if !s.active {
            return;
        }
        s.hidden = !show;
        if let Some(b) = &s.button {
            crate::keyhud::set_opacity_in(b, if show { 1.0 } else { 0.0 }, secs);
        }
        if show {
            if let Some(v) = s.shield.take() {
                v.removeFromSuperview();
            }
        } else if s.shield.is_none() {
            let v = NSView::initWithFrame(NSView::alloc(mtm), host.bounds());
            v.setAutoresizingMask(Resize::ViewWidthSizable | Resize::ViewHeightSizable);
            host.addSubview(&v);
            s.shield = Some(v);
        }
    });
}

/// The pointer moved while the controls are away: bring them back now, not at the next tick.
pub(crate) fn moved() {
    if ST.with_borrow(|s| s.active && s.hidden) {
        crate::playback::nudge(0);
    }
}

pub(crate) fn leave() -> bool {
    exit(0.3, 0.5)
}

/// The film ended: lights up slowly on the video page, and no autoplay. True in Cinema.
pub(crate) fn lights_up() -> bool {
    if !active() {
        return false;
    }
    if !exit(0.4, 2.0) {
        crate::playback::toggle_full_screen();
    }
    true
}

fn exit(dark: f64, light: f64) -> bool {
    let busy = ST.with_borrow_mut(|s| {
        if !s.active || s.finishing {
            return Some(false);
        }
        if s.leaving {
            return Some(true);
        }
        if crate::startup::reduce_motion() {
            return Some(false);
        }
        s.leaving = true;
        None
    });
    if let Some(answer) = busy {
        return answer;
    }
    let (Some(mtm), Some(window)) = (MainThreadMarker::new(), root()) else {
        ST.with_borrow_mut(|s| s.leaving = false);
        return false;
    };
    let c = cover(mtm, &window, 0.0);
    fade_cover(&c, 1.0, dark);
    after(dark, move || {
        ST.with_borrow_mut(|s| s.finishing = true);
        crate::playback::toggle_full_screen();
        ST.with_borrow_mut(|s| s.finishing = false);
        // The page is back under the cover; the cover goes to the top again.
        if let Some(r) = root() {
            c.removeFromSuperview();
            r.addSubview(&c);
        }
        fade_out_and_remove(c, light);
    });
    true
}

/// Full screen ended, by any way: put everything back.
pub(crate) fn left() {
    let (shield, button) = ST.with_borrow_mut(|s| {
        s.active = false;
        s.leaving = false;
        s.hidden = false;
        s.epoch += 1;
        (s.shield.take(), s.button.clone())
    });
    if let Some(v) = shield {
        v.removeFromSuperview();
    }
    if let Some(b) = button {
        crate::keyhud::set_opacity_in(&b, 1.0, 0.0);
    }
}
