//! The corner player: leaving a playing video keeps it in a small window over the app,
//! like YouTube's. The same player view moves here (never a second player). The picture
//! shows open, close, back 10 s, play, next and the time while the pointer is over it; a
//! line under it seeks; the title and channel sit below. Drag it to any corner, pull its
//! inner corner to resize it; corner and size are remembered.

use std::cell::{Cell, RefCell};

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::*;
use objc2_foundation::*;

use crate::guard;
use crate::theme::*;
use crate::ui::{FlipView, Route, flip, label, rect};

const MIN_W: f64 = 280.0;
const MAX_W: f64 = 640.0;
const DEFAULT_W: f64 = 360.0;
const MARGIN: f64 = 16.0;
const TEXT_H: f64 = 48.0;
const GRIP: f64 = 22.0;

/// Which corner: right side, bottom edge.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct At {
    pub right: bool,
    pub bottom: bool,
}

impl At {
    fn code(self) -> &'static str {
        match (self.right, self.bottom) {
            (true, true) => "br",
            (false, true) => "bl",
            (true, false) => "tr",
            (false, false) => "tl",
        }
    }

    fn parse(s: &str) -> At {
        At {
            right: s.ends_with('r'),
            bottom: s.starts_with('b'),
        }
    }
}

/// The corner nearest to where a drag ended, given the window's size and the corner
/// view's centre.
pub(crate) fn nearest_corner(win_w: f64, win_h: f64, cx: f64, cy: f64) -> At {
    At {
        right: cx > win_w / 2.0,
        bottom: cy > win_h / 2.0,
    }
}

/// The corner view's origin for `at` in a window of `win` with a view of `size`.
pub(crate) fn origin_for(at: At, win: (f64, f64), size: (f64, f64), left: f64) -> (f64, f64) {
    let x = if at.right {
        win.0 - size.0 - MARGIN
    } else {
        left + MARGIN
    };
    let y = if at.bottom {
        win.1 - size.1 - MARGIN
    } else {
        MARGIN
    };
    (x.max(0.0), y.max(0.0))
}

/// The width after pulling the inner corner to pointer position `px` (view's own x).
pub(crate) fn resized_width(at: At, view_x: f64, view_w: f64, px: f64) -> f64 {
    let w = if at.right {
        view_x + view_w - px
    } else {
        px - view_x
    };
    w.clamp(MIN_W, MAX_W)
}

struct Corner {
    view: Retained<CornerView>,
    host: Retained<NSView>,
    overlay: Retained<FlipView>,
    play: Retained<NSButton>,
    time: Retained<NSTextField>,
    title: Retained<NSTextField>,
    channel: Retained<NSTextField>,
    buttons: [Retained<NSButton>; 4],
    id: String,
    at: At,
    shown: bool,
    _target: Retained<CornerTarget>,
}

#[derive(Clone, Copy, PartialEq)]
enum Grab {
    Move,
    Resize,
}

thread_local! {
    static CORNER: RefCell<Option<Corner>> = const { RefCell::new(None) };
    static GRAB: Cell<(f64, f64)> = const { Cell::new((0.0, 0.0)) };
    static MODE: Cell<Grab> = const { Cell::new(Grab::Move) };
    static WIDTH: Cell<f64> = const { Cell::new(DEFAULT_W) };
}

fn test_run() -> bool {
    std::env::var_os("MICA_TEST_WINDOW").is_some()
}

fn remember(at: At) {
    if test_run() {
        return;
    }
    let d = NSUserDefaults::standardUserDefaults();
    // SAFETY: plain values under plain keys.
    unsafe {
        d.setObject_forKey(
            Some(&NSString::from_str(at.code())),
            &NSString::from_str("mica.corner"),
        );
        d.setDouble_forKey(WIDTH.get(), &NSString::from_str("mica.corner.w"));
    }
}

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[name = "MicaCornerView"]
    struct CornerView;

    impl CornerView {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, e: &NSEvent) {
            guard(|| {
                let Some((x, y)) = self.in_root(e) else { return };
                let f = self.frame();
                let at = CORNER.with_borrow(|c| c.as_ref().map(|c| c.at));
                let Some(at) = at else { return };
                // The inner corner (the one towards the window's middle) resizes.
                let gx = if at.right { x - f.origin.x } else { f.origin.x + f.size.width - x };
                let gy = if at.bottom { y - f.origin.y } else { f.origin.y + f.size.height - y };
                MODE.set(if gx < GRIP && gy < GRIP { Grab::Resize } else { Grab::Move });
                GRAB.set((x - f.origin.x, y - f.origin.y));
            })
        }

        #[unsafe(method(mouseDragged:))]
        fn mouse_dragged(&self, e: &NSEvent) {
            guard(|| {
                let Some((x, y)) = self.in_root(e) else { return };
                if MODE.get() == Grab::Resize {
                    let at = CORNER.with_borrow(|c| c.as_ref().map(|c| c.at));
                    if let Some(at) = at {
                        let f = self.frame();
                        WIDTH.set(resized_width(at, f.origin.x, f.size.width, x));
                        layout_content();
                        relayout();
                    }
                } else {
                    let g = GRAB.get();
                    self.setFrameOrigin(NSPoint::new(x - g.0, y - g.1));
                }
            })
        }

        #[unsafe(method(mouseUp:))]
        fn mouse_up(&self, _e: &NSEvent) {
            guard(|| {
                if MODE.get() == Grab::Move {
                    snap(self);
                } else {
                    remember(CORNER.with_borrow(|c| c.as_ref().map_or(At::parse("br"), |c| c.at)));
                }
            })
        }
    }
);

impl CornerView {
    /// The event's position in the (flipped) root view's coordinates.
    fn in_root(&self, e: &NSEvent) -> Option<(f64, f64)> {
        // SAFETY: property read on the main thread.
        let sup = unsafe { self.superview() }?;
        let p = sup.convertPoint_fromView(e.locationInWindow(), None);
        Some((p.x, p.y))
    }
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "MicaCornerTarget"]
    struct CornerTarget;

    unsafe impl NSObjectProtocol for CornerTarget {}

    impl CornerTarget {
        #[unsafe(method(openPage:))]
        fn open_page(&self, _s: Option<&AnyObject>) {
            guard(|| {
                if let Some(id) = active() {
                    crate::with_app(|d| d.navigate(Route::Watch(id)));
                }
            })
        }

        #[unsafe(method(closeCorner:))]
        fn close_corner(&self, _s: Option<&AnyObject>) {
            guard(crate::playback::stop)
        }

        #[unsafe(method(back10:))]
        fn back10(&self, _s: Option<&AnyObject>) {
            guard(|| crate::playback::act(crate::keys::Act::Seek(-10)))
        }

        #[unsafe(method(playPause:))]
        fn play_pause(&self, _s: Option<&AnyObject>) {
            guard(|| crate::playback::act(crate::keys::Act::PlayPause))
        }

        #[unsafe(method(nextVideo:))]
        fn next_video(&self, _s: Option<&AnyObject>) {
            guard(|| crate::playback::act(crate::keys::Act::NextVideo))
        }
    }
);

fn snap(view: &CornerView) {
    let f = view.frame();
    // SAFETY: property read on the main thread.
    let Some(sup) = (unsafe { view.superview() }) else {
        return;
    };
    let b = sup.bounds().size;
    let at = nearest_corner(
        b.width,
        b.height,
        f.origin.x + f.size.width / 2.0,
        f.origin.y + f.size.height / 2.0,
    );
    CORNER.with_borrow_mut(|c| {
        if let Some(c) = c {
            c.at = at;
        }
    });
    remember(at);
    relayout();
}

pub(crate) fn active() -> Option<String> {
    CORNER.with_borrow(|c| c.as_ref().map(|c| c.id.clone()))
}

/// Move the player's `host` into the corner.
pub(crate) fn show(
    mtm: MainThreadMarker,
    root: &NSView,
    host: &NSView,
    id: &str,
    title: &str,
    channel: &str,
) {
    clear();
    // SAFETY: `init` on freshly allocated objects.
    let view: Retained<CornerView> = unsafe { msg_send![CornerView::alloc(mtm), init] };
    let target: Retained<CornerTarget> = unsafe { msg_send![CornerTarget::alloc(mtm), init] };
    let t: &AnyObject = &target;
    view.setWantsLayer(true);
    if let Some(l) = view.layer() {
        l.setBackgroundColor(Some(&color_a(0x0B0E10, 0.94).CGColor()));
        l.setCornerRadius(14.0);
        l.setMasksToBounds(true);
    }
    if !test_run() {
        let d = NSUserDefaults::standardUserDefaults();
        let w = d.doubleForKey(&NSString::from_str("mica.corner.w"));
        if w >= MIN_W {
            WIDTH.set(w.min(MAX_W));
        }
    }
    crate::playback::set_mini(true);
    host.removeFromSuperview();
    view.addSubview(host);
    let ov = flip(mtm, Some(0x000000), 0.0);
    if let Some(l) = ov.layer() {
        l.setBackgroundColor(Some(&color_a(0x050708, 0.5).CGColor()));
        l.setOpacity(0.0);
    }
    use crate::playicons as pi;
    let mk = |svg, name, action| pi::button(mtm, svg, name, Some(t), action, BADGE_INK);
    let open = mk(pi::OPEN, "Open the video page", sel!(openPage:));
    let close = mk(pi::CLOSE, "Close", sel!(closeCorner:));
    let back = mk(pi::BACK10, "Back 10 seconds", sel!(back10:));
    let play = mk(pi::PAUSE, "Pause", sel!(playPause:));
    let next = mk(pi::NEXT, "Next video", sel!(nextVideo:));
    let time = label(mtm, "0:00 / 0:00", 13.0, true, BADGE_INK);
    for v in [&*open as &NSView, &close, &back, &play, &next, &time] {
        ov.addSubview(v);
    }
    view.addSubview(&ov);
    let title_l = label(mtm, title, 14.0, true, BADGE_INK);
    let chan = label(mtm, channel, 12.5, false, 0xB8C0C4);
    view.addSubview(&title_l);
    view.addSubview(&chan);
    root.addSubview(&view);
    if let Some(w) = root.window() {
        w.setAcceptsMouseMovedEvents(true);
    }
    let at = if test_run() {
        At::parse("br")
    } else {
        NSUserDefaults::standardUserDefaults()
            .stringForKey(&NSString::from_str("mica.corner"))
            .map_or(At::parse("br"), |s| At::parse(&s.to_string()))
    };
    CORNER.with_borrow_mut(|c| {
        *c = Some(Corner {
            view,
            host: Retained::from(host),
            overlay: ov,
            play,
            time,
            title: title_l,
            channel: chan,
            buttons: [open, close, back, next],
            id: id.to_owned(),
            at,
            shown: false,
            _target: target,
        });
    });
    layout_content();
    relayout();
    crate::mousemon::install();
    #[cfg(feature = "test-hooks")]
    if std::env::var_os("MICA_TEST_CORNER_HOVER").is_some() {
        CORNER.with_borrow_mut(|c| {
            if let Some(c) = c {
                c.shown = true;
                if let Some(l) = c.overlay.layer() {
                    l.setOpacity(1.0);
                }
            }
        });
    }
}

/// Lay the content out for the current width.
fn layout_content() {
    CORNER.with_borrow(|c| {
        let Some(c) = c else { return };
        let w = WIDTH.get();
        let pic_h = (w * 9.0 / 16.0).round();
        let host_h = pic_h + crate::playback::SEEK_LINE;
        c.host.setFrame(rect(0.0, 0.0, w, host_h));
        c.overlay.setFrame(rect(0.0, 0.0, w, pic_h));
        let [open, close, back, next] = &c.buttons;
        close.setFrame(rect(w - 44.0, 8.0, 36.0, 36.0));
        open.setFrame(rect(w - 84.0, 8.0, 36.0, 36.0));
        let cy = pic_h / 2.0 - 18.0;
        back.setFrame(rect(w / 2.0 - 72.0, cy, 36.0, 36.0));
        c.play.setFrame(rect(w / 2.0 - 18.0, cy, 36.0, 36.0));
        next.setFrame(rect(w / 2.0 + 36.0, cy, 36.0, 36.0));
        c.time.setFrame(rect(12.0, pic_h - 28.0, w - 24.0, 18.0));
        c.title.setFrame(rect(12.0, host_h + 6.0, w - 24.0, 20.0));
        c.channel
            .setFrame(rect(12.0, host_h + 26.0, w - 24.0, 17.0));
        c.view.setFrameSize(NSSize::new(w, host_h + TEXT_H));
    });
}

/// Put the corner where its setting says, after any resize of the window.
pub(crate) fn relayout() {
    let Some((view, at)) = CORNER.with_borrow(|c| c.as_ref().map(|c| (c.view.clone(), c.at)))
    else {
        return;
    };
    // SAFETY: property read on the main thread.
    let Some(sup) = (unsafe { view.superview() }) else {
        return;
    };
    let b = sup.bounds().size;
    let s = view.frame().size;
    let (x, y) = origin_for(
        at,
        (b.width, b.height),
        (s.width, s.height),
        crate::ui::content_x(),
    );
    view.setFrameOrigin(NSPoint::new(x, y));
}

/// Called about twice a second by the player: play button picture and the time.
pub(crate) fn tick(playing: bool, time: &str) {
    CORNER.with_borrow(|c| {
        let Some(c) = c else { return };
        c.time.setStringValue(&NSString::from_str(time));
        let want = if playing { "pause" } else { "play" };
        if c.play.identifier().is_none_or(|i| i.to_string() != want)
            && let Some(m) = MainThreadMarker::new()
        {
            c.play.setIdentifier(Some(&NSString::from_str(want)));
            let name = if playing { "Pause" } else { "Play" };
            c.play.setToolTip(Some(&NSString::from_str(name)));
            crate::playicons::set_icon(
                m,
                &c.play,
                if playing {
                    crate::playicons::PAUSE
                } else {
                    crate::playicons::PLAY
                },
                BADGE_INK,
            );
        }
    });
}

/// Pointer moved: the overlay shows while it is over the corner player.
pub(crate) fn moved(e: &NSEvent) {
    CORNER.with_borrow_mut(|c| {
        let Some(c) = c else { return };
        // SAFETY: property read on the main thread.
        let Some(sup) = (unsafe { c.view.superview() }) else {
            return;
        };
        let p = sup.convertPoint_fromView(e.locationInWindow(), None);
        let f = c.view.frame();
        let over = p.x >= f.origin.x
            && p.x <= f.origin.x + f.size.width
            && p.y >= f.origin.y
            && p.y <= f.origin.y + f.size.height;
        if over != c.shown {
            c.shown = over;
            crate::captions::lift(over);
            crate::keyhud::set_opacity_in(&c.overlay, if over { 1.0 } else { 0.0 }, 0.14);
        }
    });
}

/// The pointer is over the corner player (Space, arrows, Home and End are its only then).
pub(crate) fn pointer_over() -> bool {
    CORNER.with_borrow(|c| c.as_ref().is_some_and(|c| c.shown))
}

/// The player's host, taken back for the video page.
pub(crate) fn take() -> Option<Retained<NSView>> {
    let c = CORNER.with_borrow_mut(Option::take)?;
    crate::playback::set_mini(false);
    c.host.removeFromSuperview();
    c.view.removeFromSuperview();
    Some(c.host)
}

pub(crate) fn clear() {
    if let Some(c) = CORNER.with_borrow_mut(Option::take) {
        crate::playback::set_mini(false);
        c.view.removeFromSuperview();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const BR: At = At {
        right: true,
        bottom: true,
    };

    #[test]
    fn a_drag_snaps_to_the_nearest_corner() {
        let a = nearest_corner(1000.0, 800.0, 900.0, 700.0);
        assert!(a.right && a.bottom);
        let a = nearest_corner(1000.0, 800.0, 100.0, 100.0);
        assert!(!a.right && !a.bottom);
        let a = nearest_corner(1000.0, 800.0, 900.0, 100.0);
        assert!(a.right && !a.bottom);
    }

    #[test]
    fn corner_codes_round_trip() {
        for code in ["br", "bl", "tr", "tl"] {
            assert_eq!(At::parse(code).code(), code);
        }
    }

    #[test]
    fn origin_keeps_the_view_inside_the_window() {
        let (x, y) = origin_for(BR, (1000.0, 800.0), (360.0, 300.0), 112.0);
        assert_eq!((x, y), (624.0, 484.0));
        let (x, _) = origin_for(At::parse("bl"), (1000.0, 800.0), (360.0, 300.0), 112.0);
        assert_eq!(x, 128.0);
    }

    #[test]
    fn pulling_the_inner_corner_resizes_within_limits() {
        // Bottom right: the inner corner is the top left; pulling it left widens.
        assert_eq!(resized_width(BR, 600.0, 360.0, 500.0), 460.0);
        assert_eq!(resized_width(BR, 600.0, 360.0, 0.0), MAX_W);
        assert_eq!(resized_width(BR, 600.0, 360.0, 900.0), MIN_W);
        // Left side: the inner corner is on the right; pulling it right widens.
        let bl = At::parse("bl");
        assert_eq!(resized_width(bl, 100.0, 360.0, 600.0), 500.0);
    }
}
