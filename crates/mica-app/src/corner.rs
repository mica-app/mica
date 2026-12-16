//! The corner player: leaving a playing video keeps it in a small window over the app,
//! like YouTube's. The same player view moves here (never a second player); it can be
//! dragged to any corner, opens the video page again, or closes.

use std::cell::{Cell, RefCell};

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::*;
use objc2_foundation::*;

use crate::guard;
use crate::theme::*;
use crate::ui::{Route, label, pill_button, rect};

const W: f64 = 360.0;
const MARGIN: f64 = 16.0;
const TEXT_H: f64 = 52.0;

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
pub(crate) fn origin_for(at: At, win: (f64, f64), size: (f64, f64)) -> (f64, f64) {
    let x = if at.right {
        win.0 - size.0 - MARGIN
    } else {
        crate::ui::content_x() + MARGIN
    };
    let y = if at.bottom {
        win.1 - size.1 - MARGIN
    } else {
        MARGIN
    };
    (x.max(0.0), y.max(0.0))
}

struct Corner {
    view: Retained<CornerView>,
    host: Retained<NSView>,
    id: String,
    at: At,
    _target: Retained<CornerTarget>,
}

thread_local! {
    static CORNER: RefCell<Option<Corner>> = const { RefCell::new(None) };
    static GRAB: Cell<(f64, f64)> = const { Cell::new((0.0, 0.0)) };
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
                if let Some((x, y)) = self.in_root(e) {
                    let o = self.frame().origin;
                    GRAB.set((x - o.x, y - o.y));
                }
            })
        }

        #[unsafe(method(mouseDragged:))]
        fn mouse_dragged(&self, e: &NSEvent) {
            guard(|| {
                if let Some((x, y)) = self.in_root(e) {
                    let g = GRAB.get();
                    self.setFrameOrigin(NSPoint::new(x - g.0, y - g.1));
                }
            })
        }

        #[unsafe(method(mouseUp:))]
        fn mouse_up(&self, _e: &NSEvent) {
            guard(|| snap(self))
        }
    }
);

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
    // Test runs never write the owner's preferences.
    if std::env::var_os("MICA_TEST_WINDOW").is_none() {
        // SAFETY: a string value under a plain key.
        unsafe {
            NSUserDefaults::standardUserDefaults().setObject_forKey(
                Some(&NSString::from_str(at.code())),
                &NSString::from_str("mica.corner"),
            );
        }
    }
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
    // SAFETY: `init` on a freshly allocated object.
    let view: Retained<CornerView> = unsafe { msg_send![CornerView::alloc(mtm), init] };
    // SAFETY: `init` on a freshly allocated object.
    let target: Retained<CornerTarget> = unsafe { msg_send![CornerTarget::alloc(mtm), init] };
    let t: &AnyObject = &target;
    view.setWantsLayer(true);
    if let Some(l) = view.layer() {
        l.setBackgroundColor(Some(&color_a(0x0B0E10, 0.94).CGColor()));
        l.setCornerRadius(14.0);
        l.setMasksToBounds(true);
    }
    let pic_h = (W * 9.0 / 16.0).round();
    let host_h = pic_h + crate::playback::STRIP_H;
    host.removeFromSuperview();
    host.setFrame(rect(0.0, 0.0, W, host_h));
    view.addSubview(host);
    let open = pill_button(mtm, "Open", Some(t), sel!(openPage:), false);
    let close = pill_button(mtm, "Close", Some(t), sel!(closeCorner:), false);
    let title_l = label(mtm, title, 14.0, true, BADGE_INK);
    let chan = label(mtm, channel, 12.5, false, 0xB8C0C4);
    let (ow, cw) = (72.0, 72.0);
    open.setFrame(rect(W - 10.0 - cw - 8.0 - ow, host_h + 10.0, ow, 30.0));
    close.setFrame(rect(W - 10.0 - cw, host_h + 10.0, cw, 30.0));
    let text_w = W - 20.0 - ow - cw - 24.0;
    title_l.setFrame(rect(12.0, host_h + 8.0, text_w, 20.0));
    chan.setFrame(rect(12.0, host_h + 28.0, text_w, 17.0));
    for v in [&*open as &NSView, &close, &title_l, &chan] {
        view.addSubview(v);
    }
    view.setFrameSize(NSSize::new(W, host_h + TEXT_H));
    root.addSubview(&view);
    let at = NSUserDefaults::standardUserDefaults()
        .stringForKey(&NSString::from_str("mica.corner"))
        .map_or(At::parse("br"), |s| At::parse(&s.to_string()));
    CORNER.with_borrow_mut(|c| {
        *c = Some(Corner {
            view: view.clone(),
            host: objc2::rc::Retained::from(host),
            id: id.to_owned(),
            at,
            _target: target,
        });
    });
    relayout();
}

/// Put the corner where its corner setting says, after any resize of the window.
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
    let (x, y) = origin_for(at, (b.width, b.height), (s.width, s.height));
    view.setFrameOrigin(NSPoint::new(x, y));
}

/// The player's host, taken back for the video page.
pub(crate) fn take() -> Option<Retained<NSView>> {
    let c = CORNER.with_borrow_mut(Option::take)?;
    c.host.removeFromSuperview();
    c.view.removeFromSuperview();
    Some(c.host)
}

pub(crate) fn clear() {
    if let Some(c) = CORNER.with_borrow_mut(Option::take) {
        c.view.removeFromSuperview();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
        let (x, y) = origin_for(
            At {
                right: true,
                bottom: true,
            },
            (1000.0, 800.0),
            (360.0, 300.0),
        );
        assert_eq!((x, y), (624.0, 484.0));
    }
}
