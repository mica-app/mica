//! Hover feedback for everything clickable, in one place: a single glass-look highlight
//! layer that moves to whatever is under the pointer, the pointing-hand cursor, and the
//! optional Mica cursors (Settings > Appearance > Cursor).
//!
//! One tracking area per window (on its frame view) and one scroll monitor serve every
//! screen, so views carry no hover code and a list costs one layer, not one per item.
//! NSGlassEffectView is not used: it blurs what is behind it, which would blur the card
//! text under it and breaks the no-blur-layers rule (DESIGN.md §1).

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ptr::NonNull;

use block2::RcBlock;
use objc2::rc::{Retained, Weak};
use objc2::runtime::{AnyClass, NSObject, NSObjectProtocol};
use objc2::{
    AnyThread, ClassType, MainThreadMarker, MainThreadOnly, Message, define_class, msg_send,
};
use objc2_app_kit::{
    NSApplication, NSBezierPath, NSButton, NSCursor, NSEvent, NSEventMask, NSImage,
    NSSegmentedControl, NSSlider, NSTextField, NSTextView, NSTrackingArea, NSTrackingAreaOptions,
    NSUserInterfaceItemIdentification, NSView, NSWindow, NSWindowButton,
};
use objc2_foundation::{NSPoint, NSRect, NSSize};
use objc2_quartz_core::{CALayer, CATransaction};

use mica_core::settings::{Cursor, CursorScale, CursorSize, CursorStyle};

use crate::theme::{color, color_a, pal};

const FADE_IN: f64 = 0.12;
const FADE_OUT: f64 = 0.18;
/// Share of the label colour (`ink`) in the highlight fill and in its hairline.
const FILL_ALPHA: f64 = 0.08;
const EDGE_ALPHA: f64 = 0.14;
const CARD_RADIUS: f64 = 12.0;
const ITEM_RADIUS: f64 = 10.0;
const LARGE: f64 = 1.5;

#[derive(Default)]
struct State {
    layer: Option<Retained<CALayer>>,
    on: Option<Weak<NSView>>,
    grid_preview: bool,
}

thread_local! {
    static STATE: RefCell<State> = RefCell::new(State::default());
    static CURSORS: RefCell<HashMap<CursorKey, Retained<NSCursor>>> = RefCell::new(HashMap::new());
    static ATTACHED: Cell<bool> = const { Cell::new(false) };
    static OWNER: RefCell<Option<Retained<HoverOwner>>> = const { RefCell::new(None) };
}

define_class!(
    /// Receives mouseMoved and mouseExited from each window's tracking area.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "MicaHoverOwner"]
    struct HoverOwner;

    impl HoverOwner {
        #[unsafe(method(mouseMoved:))]
        fn mouse_moved(&self, event: &NSEvent) {
            crate::guard(|| update(event));
        }

        #[unsafe(method(mouseExited:))]
        fn mouse_exited(&self, _event: &NSEvent) {
            crate::guard(clear);
        }
    }
);

/// Give `window` hover feedback. Call once after creating it.
pub(crate) fn attach(mtm: MainThreadMarker, window: &NSWindow) {
    let Some(frame) = window.contentView().and_then(|c| unsafe { c.superview() }) else {
        return;
    };
    let owner = OWNER.with_borrow_mut(|o| {
        o.get_or_insert_with(|| {
            // SAFETY: `init` on a freshly allocated object of this class.
            let o: Retained<HoverOwner> = unsafe { msg_send![HoverOwner::alloc(mtm), init] };
            o
        })
        .clone()
    });
    let opts = NSTrackingAreaOptions::MouseMoved
        | NSTrackingAreaOptions::MouseEnteredAndExited
        | NSTrackingAreaOptions::ActiveAlways
        | NSTrackingAreaOptions::InVisibleRect;
    // SAFETY: the owner outlives the area (it lives in a thread-local for the process).
    let area = unsafe {
        NSTrackingArea::initWithRect_options_owner_userInfo(
            NSTrackingArea::alloc(),
            NSRect::ZERO,
            opts,
            Some(&owner),
            None,
        )
    };
    frame.addTrackingArea(&area);
    if !ATTACHED.replace(true) {
        watch_scroll();
        #[cfg(any(debug_assertions, feature = "test-hooks"))]
        if std::env::var_os("MICA_TEST_HOVER").is_some() {
            crate::runtime().spawn(async {
                tokio::time::sleep(std::time::Duration::from_secs(14)).await;
                crate::on_main(|_| test_hover_first_card());
            });
        }
    }
}

/// `MICA_TEST_HOVER=1` highlights the first visible card, for hidden-window screenshots.
#[cfg(any(debug_assertions, feature = "test-hooks"))]
fn test_hover_first_card() {
    fn find(v: &NSView) -> Option<Retained<NSView>> {
        if is(v, crate::ui::CardView::class()) && v.frame().size.width > 50.0 {
            return Some(v.retain());
        }
        v.subviews().iter().find_map(|s| find(&s))
    }
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    for w in NSApplication::sharedApplication(mtm).windows().iter() {
        if let Some(card) = w.contentView().and_then(|c| find(&c)) {
            show(&card);
            return;
        }
    }
}

/// A scroll moves cards under a still pointer without a mouseMoved.
fn watch_scroll() {
    let block = RcBlock::new(|e: NonNull<NSEvent>| -> *mut NSEvent {
        // SAFETY: AppKit passes a valid event for the monitor's duration.
        let ev = unsafe { e.as_ref() };
        crate::guard(|| update(ev));
        e.as_ptr()
    });
    // SAFETY: the handler returns the event it was given, as required. The monitor lives
    // for the process.
    let m = unsafe {
        NSEvent::addLocalMonitorForEventsMatchingMask_handler(NSEventMask::ScrollWheel, &block)
    };
    std::mem::forget(m);
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Click,
    Text,
    Plain,
}

fn is(v: &NSView, class: &AnyClass) -> bool {
    v.isKindOfClass(class)
}

/// What the pointer is over: the view to highlight (a card, else the nearest control)
/// and the cursor it wants.
fn classify(win: &NSWindow, hit: &NSView) -> (Kind, Option<Retained<NSView>>) {
    let chrome = [
        NSWindowButton::CloseButton,
        NSWindowButton::MiniaturizeButton,
        NSWindowButton::ZoomButton,
    ]
    .into_iter()
    .filter_map(|b| win.standardWindowButton(b));
    let mut control = None;
    let mut v = Some(hit.retain());
    while let Some(cur) = v {
        if is(&cur, NSTextView::class()) {
            return (Kind::Text, None);
        }
        if let Some(t) = cur.downcast_ref::<NSTextField>() {
            if t.isEditable() {
                return (Kind::Text, None);
            }
        } else if is(&cur, crate::ui::CardView::class()) {
            return (Kind::Click, Some(cur));
        } else if control.is_none()
            && (is(&cur, NSButton::class())
                || is(&cur, NSSegmentedControl::class())
                || is(&cur, NSSlider::class()))
        {
            let enabled = cur
                .downcast_ref::<objc2_app_kit::NSControl>()
                .is_none_or(|c| c.isEnabled());
            if chrome.clone().any(|b| std::ptr::eq(&*b as &NSView, &*cur)) {
                return (Kind::Plain, None);
            }
            if enabled {
                control = Some(cur.clone());
            }
        }
        v = unsafe { cur.superview() };
    }
    match control {
        Some(c) => (Kind::Click, Some(c)),
        None => (Kind::Plain, None),
    }
}

fn update(event: &NSEvent) {
    let Some(win) = MainThreadMarker::new().and_then(|m| event.window(m)) else {
        return;
    };
    let Some(frame) = win.contentView().and_then(|c| unsafe { c.superview() }) else {
        return;
    };
    let p = frame.convertPoint_fromView(event.locationInWindow(), None);
    let Some(hit) = frame.hitTest(p) else {
        return clear();
    };
    let (kind, target) = classify(&win, &hit);
    match &target {
        Some(t) => show(t),
        None => clear(),
    }
    set_cursor(kind);
}

fn reduce_motion() -> bool {
    crate::startup::reduce_motion()
}

fn fade(layer: &CALayer, to: f32, secs: f64) {
    CATransaction::begin();
    if reduce_motion() {
        CATransaction::setDisableActions(true);
    } else {
        CATransaction::setAnimationDuration(secs);
    }
    layer.setOpacity(to);
    CATransaction::commit();
}

fn grid_card_thumb_and_id(target: &NSView) -> Option<(Retained<NSView>, String)> {
    if target
        .identifier()
        .is_some_and(|i| i.to_string().contains('\t'))
    {
        return None;
    }
    let th = target.subviews().iter().next()?;
    let raw = th.identifier()?.to_string();
    let vid = raw.strip_prefix("da:").unwrap_or(&raw);
    let ok = vid.len() == 11
        && vid
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
    ok.then(|| (th, vid.to_owned()))
}

fn show(target: &NSView) {
    let preview = STATE.with_borrow_mut(|s| {
        let same =
            s.on.as_ref()
                .and_then(Weak::load)
                .is_some_and(|c| std::ptr::eq(&*c, target));
        if same {
            return None;
        }
        let leave_prev = std::mem::replace(&mut s.grid_preview, false);
        target.setWantsLayer(true);
        let Some(host) = target.layer() else {
            return leave_prev.then_some(None);
        };
        let layer = s.layer.get_or_insert_with(CALayer::new).clone();
        let card = is(target, crate::ui::CardView::class());
        CATransaction::begin();
        CATransaction::setDisableActions(true);
        layer.removeFromSuperlayer();
        layer.setOpacity(0.0);
        layer.setFrame(host.bounds());
        let r = if card { CARD_RADIUS } else { ITEM_RADIUS };
        layer.setCornerRadius(r.min(target.frame().size.height / 2.0));
        layer.setBackgroundColor(Some(&color_a(pal().ink, FILL_ALPHA).CGColor()));
        layer.setBorderColor(Some(&color_a(pal().ink, EDGE_ALPHA).CGColor()));
        layer.setBorderWidth(0.5);
        host.addSublayer(&layer);
        CATransaction::commit();
        fade(&layer, 1.0, FADE_IN);
        s.on = Some(Weak::new(target));
        let next = if card {
            grid_card_thumb_and_id(target)
        } else {
            None
        };
        if next.is_some() {
            s.grid_preview = true;
        }
        (leave_prev || next.is_some()).then_some(next)
    });
    if let Some(next) = preview {
        match next {
            Some((th, vid)) => crate::preview::rest_on(&th, &vid),
            None => crate::preview::leave(),
        }
    }
}

fn clear() {
    let leave_preview = STATE.with_borrow_mut(|s| {
        if s.on.take().is_some()
            && let Some(l) = &s.layer
        {
            fade(l, 0.0, FADE_OUT);
        }
        std::mem::replace(&mut s.grid_preview, false)
    });
    if leave_preview {
        crate::preview::leave();
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct CursorKey {
    hand: bool,
    outline: bool,
    scale_pct: u32,
    acc: u32,
    bg: u32,
    ink: u32,
}

/// The Mica cursors apply when the style asks for them, and the size setting enlarges them.
fn custom_scale() -> Option<(bool, f64)> {
    let style = crate::state::get::<Cursor>();
    let large =
        style == CursorStyle::MicaLarge || crate::state::get::<CursorScale>() == CursorSize::Large;
    match style {
        CursorStyle::System => None,
        s => Some((s == CursorStyle::Outline, if large { LARGE } else { 1.0 })),
    }
}

fn set_cursor(kind: Kind) {
    if kind == Kind::Text {
        return;
    }
    let mtm = MainThreadMarker::new();
    if !mtm.is_some_and(|m| NSApplication::sharedApplication(m).isActive()) {
        return;
    }
    let hand = kind == Kind::Click;
    let cursor = match custom_scale() {
        Some((outline, scale)) => cached(hand, outline, scale),
        None if hand => NSCursor::pointingHandCursor(),
        None => return,
    };
    cursor.set();
    // AppKit resets the cursor when a region boundary is crossed during this same event;
    // setting it again after the event wins.
    let again = RcBlock::new(move || cursor.set());
    // SAFETY: the block runs once on the main queue and owns what it uses.
    unsafe { objc2_foundation::NSOperationQueue::mainQueue().addOperationWithBlock(&again) };
}

fn cached(hand: bool, outline: bool, scale: f64) -> Retained<NSCursor> {
    let p = pal();
    let key = CursorKey {
        hand,
        outline,
        scale_pct: (scale * 100.0) as u32,
        acc: p.acc,
        bg: p.bg,
        ink: p.ink,
    };
    CURSORS.with_borrow_mut(|c| {
        if c.len() > 16 {
            c.clear();
        }
        c.entry(key).or_insert_with(|| make_cursor(key)).clone()
    })
}

/// Cursor art is drawn on a 24-unit grid, y down.
const GRID: f64 = 24.0;

fn arrow_path() -> Retained<NSBezierPath> {
    let p = NSBezierPath::bezierPath();
    p.moveToPoint(NSPoint::new(3.0, 2.0));
    for (x, y) in [
        (3.0, 19.0),
        (7.2, 15.0),
        (10.0, 21.5),
        (13.0, 20.2),
        (10.3, 13.9),
        (16.0, 13.9),
    ] {
        p.lineToPoint(NSPoint::new(x, y));
    }
    p.closePath();
    p
}

fn hand_path() -> Retained<NSBezierPath> {
    let p = NSBezierPath::bezierPath();
    for (x, y, w, h, r) in [(9.0, 2.5, 4.6, 14.0, 2.3), (5.0, 11.5, 15.0, 10.0, 4.0)] {
        p.appendBezierPath(&NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(
            NSRect::new(NSPoint::new(x, y), NSSize::new(w, h)),
            r,
            r,
        ));
    }
    p
}

fn make_cursor(k: CursorKey) -> Retained<NSCursor> {
    let s = f64::from(k.scale_pct) / 100.0;
    let (fill, line) = if k.outline {
        (k.bg, k.ink)
    } else {
        (k.acc, k.bg)
    };
    let size = NSSize::new(GRID * s, GRID * s);
    let draw = RcBlock::new(move |_: NSRect| {
        let path = if k.hand { hand_path() } else { arrow_path() };
        let t = objc2_foundation::NSAffineTransform::transform();
        t.scaleBy(s);
        path.transformUsingAffineTransform(&t);
        path.setLineJoinStyle(objc2_app_kit::NSLineJoinStyle::Round);
        path.setLineWidth(2.5 * s);
        color(line).setStroke();
        path.stroke();
        color(fill).setFill();
        path.fill();
        objc2::runtime::Bool::YES
    });
    let img = NSImage::imageWithSize_flipped_drawingHandler(size, true, &draw);
    let hot = if k.hand {
        NSPoint::new(11.3 * s, 3.0 * s)
    } else {
        NSPoint::new(3.0 * s, 2.0 * s)
    };
    NSCursor::initWithImage_hotSpot(NSCursor::alloc(), &img, hot)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arrow_tip_is_inside_the_art_and_hot_spot_matches() {
        let b = arrow_path().bounds();
        assert!(b.origin.x <= 3.0 && b.origin.y <= 2.0);
        assert!(b.origin.x + b.size.width <= GRID && b.origin.y + b.size.height <= GRID);
    }
}
