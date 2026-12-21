//! Captions drawn by Mica instead of AVFoundation, so they can be sized, restyled and
//! moved. While a caption track is on, an `AVPlayerItemLegibleOutput` hands us the text
//! (and the player stops drawing it); a small view over the picture draws it. With
//! captions off there is no output and no view: nothing runs.
//!
//! The place is kept as fractions of the picture (centre across, bottom edge down), so it
//! holds in the window, the corner player and full screen. The box always lies inside the
//! picture, is never wider than it and never more than two lines tall, and lifts clear of
//! the controls while they show.

use std::cell::{Cell, RefCell};

use dispatch2::DispatchQueue;
use mica_core::settings::{
    CaptionLook, CaptionLookName, CaptionPlace, CaptionSize, CaptionSizeName,
};
use objc2::rc::{Retained, Weak};
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2::{
    AnyThread, DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel,
};
use objc2_app_kit::*;
use objc2_av_foundation::{
    AVPlayerItem, AVPlayerItemLegibleOutput, AVPlayerItemLegibleOutputPushDelegate,
    AVPlayerItemOutput, AVPlayerItemOutputPushDelegate,
};
use objc2_core_media::CMTime;
use objc2_foundation::*;

use crate::state;
use crate::theme::{color, color_a};
use crate::ui::rect;

/// Space kept free around the box, inside the picture.
const MARGIN: f64 = 10.0;
/// Where captions sit until the person moves them: centred, bottom edge at 94 %.
const HOME: Place = Place { x: 0.5, y: 0.94 };
/// Room kept at the bottom while the controls show: the strip in full screen, the time
/// line of the hover controls in the corner player.
const CLEAR_FULL: f64 = crate::playback::STRIP_H + 10.0;
const CLEAR_CORNER: f64 = 38.0;

#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) struct Place {
    x: f64,
    y: f64,
}

impl Place {
    fn parse(s: &str) -> Option<Place> {
        let (x, y) = s.split_once(',')?;
        let (x, y) = (x.trim().parse::<f64>().ok()?, y.trim().parse::<f64>().ok()?);
        (x.is_finite() && y.is_finite()).then(|| Place {
            x: x.clamp(0.0, 1.0),
            y: y.clamp(0.0, 1.0),
        })
    }

    fn text(self) -> String {
        format!("{:.4},{:.4}", self.x, self.y)
    }
}

/// Where the video is shown.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) enum Mode {
    Window,
    Full,
    Corner,
}

/// Text size as a share of the picture's height.
fn size_share(s: CaptionSizeName) -> f64 {
    match s {
        CaptionSizeName::VerySmall => 0.026,
        CaptionSizeName::Small => 0.034,
        CaptionSizeName::Medium => 0.044,
        CaptionSizeName::Large => 0.058,
        CaptionSizeName::ExtraLarge => 0.076,
    }
}

/// Top-left of a box `bx` (w, h) in a picture `pic` (w, h): centred on `place.x`, bottom
/// edge at `place.y`, kept inside the picture and above `clear` points at the bottom.
fn frame_for(place: Place, pic: (f64, f64), bx: (f64, f64), clear: f64) -> (f64, f64) {
    let (pw, ph) = pic;
    let x = (place.x * pw - bx.0 / 2.0).clamp(
        MARGIN.min(pw - bx.0).max(0.0),
        (pw - bx.0 - MARGIN).max(0.0),
    );
    let bottom = (place.y * ph).min(ph - clear - MARGIN);
    let y = (bottom - bx.1).max(MARGIN.min(ph - bx.1).max(0.0));
    (x, y)
}

/// The place a box at top-left `at` stands for.
fn place_of(at: (f64, f64), pic: (f64, f64), bx: (f64, f64)) -> Place {
    Place {
        x: ((at.0 + bx.0 / 2.0) / pic.0.max(1.0)).clamp(0.0, 1.0),
        y: ((at.1 + bx.1) / pic.1.max(1.0)).clamp(0.0, 1.0),
    }
}

thread_local! {
    static LIVE: RefCell<Option<Live>> = const { RefCell::new(None) };
    static TEXT: RefCell<String> = const { RefCell::new(String::new()) };
    /// The video area and the picture's rectangle in the caption view's parent.
    static LAST: RefCell<Option<(Weak<NSView>, NSRect, Mode)>> = const { RefCell::new(None) };
    static CONTROLS: Cell<bool> = const { Cell::new(false) };
    /// Place and size while history is paused or the session is private: not written down.
    static HELD_PLACE: Cell<Option<Place>> = const { Cell::new(None) };
    static HELD_SIZE: Cell<Option<CaptionSizeName>> = const { Cell::new(None) };
    static VIEW: RefCell<Option<Retained<CaptionView>>> = const { RefCell::new(None) };
    static EXAMPLE: RefCell<Option<Retained<CaptionView>>> = const { RefCell::new(None) };
    static MENU: RefCell<Option<Retained<MenuTarget>>> = const { RefCell::new(None) };
}

struct Live {
    item: Retained<AVPlayerItem>,
    output: Retained<AVPlayerItemLegibleOutput>,
    _feed: Retained<Feed>,
}

pub(crate) fn place() -> Place {
    HELD_PLACE
        .get()
        .or_else(|| Place::parse(&state::get::<CaptionPlace>()))
        .unwrap_or(HOME)
}

fn size() -> CaptionSizeName {
    HELD_SIZE.get().unwrap_or_else(state::get::<CaptionSize>)
}

fn save_place(p: Option<Place>) {
    if state::may_remember() {
        HELD_PLACE.set(None);
        state::settings().set::<CaptionPlace>(p.map(Place::text).unwrap_or_default());
    } else {
        HELD_PLACE.set(Some(p.unwrap_or(HOME)));
    }
}

fn save_size(s: CaptionSizeName) {
    if state::may_remember() {
        HELD_SIZE.set(None);
        state::settings().set::<CaptionSize>(s);
    } else {
        HELD_SIZE.set(Some(s));
    }
}

// MARK: feed from AVFoundation

define_class!(
    /// Receives the caption text from the item, on the main queue.
    #[unsafe(super(NSObject))]
    #[name = "MicaCaptionFeed"]
    struct Feed;

    unsafe impl NSObjectProtocol for Feed {}

    unsafe impl AVPlayerItemOutputPushDelegate for Feed {
        /// A seek or a change of direction: whatever is on screen is stale.
        #[unsafe(method(outputSequenceWasFlushed:))]
        fn flushed(&self, _output: &AVPlayerItemOutput) {
            crate::guard(|| set_text(String::new()));
        }
    }

    unsafe impl AVPlayerItemLegibleOutputPushDelegate for Feed {
        #[unsafe(method(legibleOutput:didOutputAttributedStrings:nativeSampleBuffers:forItemTime:))]
        fn strings(
            &self,
            _output: &AVPlayerItemLegibleOutput,
            strings: &NSArray<NSAttributedString>,
            _native: &NSArray,
            _time: CMTime,
        ) {
            let text = strings
                .iter()
                .map(|s| s.string().to_string())
                .collect::<Vec<_>>()
                .join("\n");
            crate::guard(|| set_text(text.trim().to_owned()));
        }
    }
);

// SAFETY: no state; AVFoundation calls it on the main queue we gave it.
unsafe impl Send for Feed {}
unsafe impl Sync for Feed {}

impl Feed {
    fn new() -> Retained<Self> {
        // SAFETY: `init` on a freshly allocated NSObject subclass.
        unsafe { msg_send![Self::alloc(), init] }
    }
}

/// A caption track was chosen (`on`) or captions went off. Called by the player.
pub(crate) fn selection(item: &AVPlayerItem, on: bool) {
    let same = LIVE.with_borrow(|l| l.as_ref().is_some_and(|l| *l.item == *item));
    if on && !same {
        stop_output();
        let feed = Feed::new();
        // SAFETY: AVFoundation calls on the main thread; the feed outlives the output
        // (kept in `Live`; the delegate is held weakly).
        let output = unsafe {
            let o = AVPlayerItemLegibleOutput::new();
            o.setSuppressesPlayerRendering(true);
            o.setDelegate_queue(
                Some(ProtocolObject::from_ref(&*feed)),
                Some(DispatchQueue::main()),
            );
            item.addOutput(&o);
            o
        };
        LIVE.set(Some(Live {
            item: objc2::Message::retain(item),
            output,
            _feed: feed,
        }));
    } else if !on {
        stop_output();
        set_text(String::new());
    }
}

fn stop_output() {
    if let Some(l) = LIVE.take() {
        // SAFETY: the output was added to this item.
        unsafe { l.item.removeOutput(&l.output) };
    }
}

/// Leaving the video: the output and the view go.
pub(crate) fn clear() {
    crate::translate::clear();
    crate::macsub::clear();
    crate::captions_yt::clear();
    stop_output();
    TEXT.take();
    LAST.take();
    CONTROLS.set(false);
    if let Some(v) = VIEW.take() {
        v.removeFromSuperview();
    }
}

/// A profile switch: the place and size held back while history was paused or private.
pub(crate) fn reset_profile() {
    HELD_PLACE.set(None);
    HELD_SIZE.set(None);
}

/// Draw `t`, translated when translating is on.
pub(crate) fn set_text(t: String) {
    set_text_raw(crate::translate::shown(t));
}

/// Draw `t` as it is.
pub(crate) fn set_text_raw(t: String) {
    if TEXT.with_borrow(|s| *s == t) {
        return;
    }
    TEXT.set(t);
    show();
}

#[cfg(test)]
pub(crate) fn is_text_empty_for_test() -> bool {
    TEXT.with_borrow(String::is_empty)
}

/// Draw the current text in the video's view (making it on the first line).
fn show() {
    let text = TEXT.with_borrow(Clone::clone);
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    if text.is_empty() {
        if let Some(v) = VIEW.with_borrow(Clone::clone) {
            v.set_text("");
            v.setHidden(true);
        }
        return;
    }
    let existing = VIEW.with_borrow(Clone::clone);
    let view = match existing {
        Some(v) => v,
        None => {
            let v = CaptionView::new(mtm, false);
            VIEW.set(Some(v.clone()));
            v
        }
    };
    // Only ask playback to lay out when the picture geometry is not yet known.
    if LAST.with_borrow(Option::is_none) {
        crate::playback::relayout();
    }
    view.set_text(&text);
    place_now();
}

fn place_now() {
    let Some(view) = VIEW.with_borrow(Clone::clone) else {
        return;
    };
    if TEXT.with_borrow(String::is_empty) {
        view.setHidden(true);
        return;
    }
    let Some((host, pic, mode)) = LAST.with_borrow(|l| {
        l.as_ref()
            .and_then(|(h, p, m)| h.load().map(|h| (h, *p, *m)))
    }) else {
        return;
    };
    let parent: Option<Retained<NSView>> = match mode {
        // The hover controls of the corner player lie over the host: the caption lives
        // above them, in the view that holds both.
        // SAFETY: property read on the main thread.
        Mode::Corner => unsafe { host.superview() },
        _ => Some(host),
    };
    let Some(parent) = parent else { return };
    // SAFETY: property read on the main thread.
    if unsafe { view.superview() }.as_deref() != Some(&*parent) {
        view.removeFromSuperview();
        parent.addSubview(&view);
    }
    let clear = if CONTROLS.get() {
        match mode {
            Mode::Full => CLEAR_FULL,
            Mode::Corner => CLEAR_CORNER,
            Mode::Window => 0.0,
        }
    } else {
        0.0
    };
    view.place_in(pic, clear, place());
}

/// The playback code laid the video out: `pic` is the picture's rectangle in the video
/// area, `shown` whether the controls over the picture show (full screen only).
pub(crate) fn layout(host: &NSView, pic: NSRect, mode: Mode, shown: bool) {
    if VIEW.with_borrow(Option::is_none) {
        return;
    }
    match mode {
        Mode::Full => CONTROLS.set(shown),
        Mode::Window => CONTROLS.set(false),
        Mode::Corner => {}
    }
    let origin = host.frame().origin;
    let pic = if mode == Mode::Corner {
        NSRect::new(
            NSPoint::new(origin.x + pic.origin.x, origin.y + pic.origin.y),
            pic.size,
        )
    } else {
        pic
    };
    LAST.set(Some((Weak::new(host), pic, mode)));
    place_now();
}

/// The controls over the picture appeared or went (the hover controls of the corner
/// player, the control bar in full screen).
pub(crate) fn lift(shown: bool) {
    if CONTROLS.replace(shown) != shown {
        place_now();
    }
}

// MARK: the caption view

#[derive(Default)]
struct Ivars {
    /// The pointer's place and the box's origin when a drag began.
    grab: Cell<(f64, f64, f64, f64)>,
    moved: Cell<bool>,
    example: Cell<bool>,
    pic: Cell<(f64, f64, f64, f64)>,
    clear: Cell<f64>,
    field: RefCell<Option<Retained<NSTextField>>>,
    text: RefCell<String>,
}

define_class!(
    /// The box with the caption text. Takes the mouse only where it is drawn.
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = Ivars]
    #[name = "MicaCaptionView"]
    struct CaptionView;

    impl CaptionView {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }

        #[unsafe(method(acceptsFirstMouse:))]
        fn accepts_first_mouse(&self, _e: Option<&NSEvent>) -> bool {
            true
        }

        #[unsafe(method(hitTest:))]
        fn hit_test(&self, p: NSPoint) -> Option<&NSView> {
            let f = self.frame();
            let inside = p.x >= f.origin.x
                && p.x <= f.origin.x + f.size.width
                && p.y >= f.origin.y
                && p.y <= f.origin.y + f.size.height;
            (inside && !self.isHidden() && !self.ivars().example.get()).then(|| -> &NSView { self })
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, e: &NSEvent) {
            crate::guard(|| {
                let Some(p) = self.pointer(e) else { return };
                let o = self.frame().origin;
                self.ivars().grab.set((p.x, p.y, o.x, o.y));
                self.ivars().moved.set(false);
            })
        }

        #[unsafe(method(mouseDragged:))]
        fn mouse_dragged(&self, e: &NSEvent) {
            crate::guard(|| {
                let Some(p) = self.pointer(e) else { return };
                let (gx, gy, ox, oy) = self.ivars().grab.get();
                if !self.ivars().moved.get() && (p.x - gx).abs() + (p.y - gy).abs() < 4.0 {
                    return;
                }
                self.ivars().moved.set(true);
                self.drag_to(ox + p.x - gx, oy + p.y - gy);
            })
        }

        #[unsafe(method(mouseUp:))]
        fn mouse_up(&self, e: &NSEvent) {
            crate::guard(|| {
                if self.ivars().moved.get() {
                    self.drop_here();
                    return;
                }
                let corner = crate::corner::active().is_some();
                match e.clickCount() {
                    1 if !corner => crate::playback::act(crate::keys::Act::PlayPause),
                    2 => {
                        // The first click paused or played: the second takes that back.
                        if !corner {
                            crate::playback::act(crate::keys::Act::PlayPause);
                        }
                        put_back();
                    }
                    _ => {}
                }
            })
        }
    }
);

impl CaptionView {
    fn new(mtm: MainThreadMarker, example: bool) -> Retained<Self> {
        let ivars = Ivars::default();
        ivars.example.set(example);
        let this = Self::alloc(mtm).set_ivars(ivars);
        // SAFETY: `init` on a freshly allocated view.
        let this: Retained<Self> = unsafe { msg_send![super(this), init] };
        this.setWantsLayer(true);
        let f = NSTextField::labelWithString(ns_string!(""), mtm);
        f.setDrawsBackground(false);
        f.setSelectable(false);
        f.setUsesSingleLineMode(false);
        f.setLineBreakMode(NSLineBreakMode::ByWordWrapping);
        f.setMaximumNumberOfLines(2);
        if let Some(c) = f.cell() {
            c.setWraps(true);
            c.setTruncatesLastVisibleLine(true);
        }
        this.addSubview(&f);
        *this.ivars().field.borrow_mut() = Some(f);
        this.setAccessibilityLabel(Some(&NSString::from_str(if example {
            "Caption example"
        } else {
            "Caption"
        })));
        if !example {
            this.setAccessibilityHelp(Some(ns_string!(
                "Drag to move the captions. Double click puts them back."
            )));
        }
        this
    }

    fn pointer(&self, e: &NSEvent) -> Option<NSPoint> {
        // SAFETY: property read on the main thread.
        let sup = unsafe { self.superview() }?;
        Some(sup.convertPoint_fromView(e.locationInWindow(), None))
    }

    /// Move the box so its top-left is at (x, y) in the parent, kept inside the picture and
    /// above the controls.
    fn drag_to(&self, x: f64, y: f64) {
        let (px, py, pw, ph) = self.ivars().pic.get();
        let f = self.frame();
        let (w, h) = (f.size.width, f.size.height);
        let x = x.clamp(
            px + MARGIN.min(pw - w).max(0.0),
            px + (pw - w - MARGIN).max(0.0),
        );
        let top = py + MARGIN.min(ph - h).max(0.0);
        let bottom = py + (ph - h - self.ivars().clear.get() - MARGIN).max(0.0);
        self.setFrameOrigin(NSPoint::new(x, y.clamp(top, bottom.max(top))));
    }

    /// The drag ended: remember where the box is.
    fn drop_here(&self) {
        let (px, py, pw, ph) = self.ivars().pic.get();
        let f = self.frame();
        save_place(Some(place_of(
            (f.origin.x - px, f.origin.y - py),
            (pw, ph),
            (f.size.width, f.size.height),
        )));
    }

    fn set_text(&self, t: &str) {
        *self.ivars().text.borrow_mut() = t.to_owned();
        if t.is_empty()
            && let Some(f) = self.ivars().field.borrow().as_ref()
        {
            f.setStringValue(ns_string!(""));
        }
        // SAFETY: plain string value on the main thread.
        unsafe { self.setAccessibilityValue(Some(&NSString::from_str(t))) };
    }

    /// Fit the text to the picture `pic` (x, y, w, h in the parent), draw it in the chosen
    /// look and put the box at `place`.
    fn place_in(&self, pic: NSRect, clear: f64, place: Place) {
        let (pw, ph) = (pic.size.width, pic.size.height);
        self.ivars().pic.set((pic.origin.x, pic.origin.y, pw, ph));
        self.ivars().clear.set(clear);
        let text = self.ivars().text.borrow().clone();
        let field = self.ivars().field.borrow().clone();
        let (Some(field), true) = (field, !text.is_empty() && pw > 40.0 && ph > 40.0) else {
            self.setHidden(true);
            return;
        };
        let look = state::get::<CaptionLook>();
        let (pad_x, pad_y, w, h, pt) = fit(
            &field,
            &text,
            look,
            size(),
            pw,
            // The example is small: its text is sized as for a picture twice as tall.
            if self.ivars().example.get() {
                ph * 2.0
            } else {
                ph
            },
        );
        field.setFrame(rect(pad_x, pad_y, w, h));
        let (bw, bh) = (w + 2.0 * pad_x, h + 2.0 * pad_y);
        let (x, y) = frame_for(place, (pw, ph), (bw, bh), clear);
        let _ = pt;
        if let Some(l) = self.layer() {
            let shaded = look == CaptionLookName::Shaded;
            let bg = color_a(0x000000, 0.74).CGColor();
            l.setBackgroundColor(if shaded { Some(&bg) } else { None });
            l.setCornerRadius(if shaded { (pt * 0.3).min(10.0) } else { 0.0 });
        }
        self.setFrame(rect(pic.origin.x + x, pic.origin.y + y, bw, bh));
        self.setHidden(false);
    }
}

/// Style `text`, shrink it until it takes at most two lines (and is never wider than the
/// picture), size `field` for it. Returns (pad x, pad y, text w, text h, points).
fn fit(
    field: &NSTextField,
    text: &str,
    look: CaptionLookName,
    size: CaptionSizeName,
    pw: f64,
    ph: f64,
) -> (f64, f64, f64, f64, f64) {
    let target = (ph * size_share(size)).clamp(11.0, 72.0);
    let floor = (target * 0.55).max(9.0);
    let shaded = look == CaptionLookName::Shaded;
    let mut pt = target;
    loop {
        let pad_x = if shaded { (pt * 0.5).round() } else { 3.0 };
        let pad_y = if shaded { (pt * 0.22).round() } else { 2.0 };
        let max_w = (pw - 2.0 * MARGIN - 2.0 * pad_x).max(20.0);
        field.setAttributedStringValue(&styled(text, pt, look));
        let Some(cell) = field.cell() else {
            return (pad_x, pad_y, max_w, pt * 1.3, pt);
        };
        let one = styled("Ag", pt, look);
        let line_h = {
            field.setAttributedStringValue(&one);
            cell.cellSizeForBounds(rect(0.0, 0.0, 10_000.0, 10_000.0))
                .height
        };
        field.setAttributedStringValue(&styled(text, pt, look));
        let natural = cell.cellSizeForBounds(rect(0.0, 0.0, 100_000.0, 100_000.0));
        let w = natural.width.ceil().min(max_w).max(1.0);
        let wrapped = cell.cellSizeForBounds(rect(0.0, 0.0, w, 100_000.0));
        let lines_h = wrapped.height.ceil();
        if lines_h <= (line_h * 2.0).ceil() + 1.0 || pt <= floor {
            return (pad_x, pad_y, w, lines_h.min((line_h * 2.0).ceil()), pt);
        }
        pt = (pt - 1.0).max(floor);
    }
}

fn styled(text: &str, pt: f64, look: CaptionLookName) -> Retained<NSAttributedString> {
    let font = NSFont::systemFontOfSize_weight(pt, unsafe { NSFontWeightSemibold });
    let white = color(0xFFFFFF);
    let para = NSMutableParagraphStyle::new();
    para.setAlignment(NSTextAlignment::Center);
    para.setBaseWritingDirection(NSWritingDirection::Natural);
    para.setLineBreakMode(NSLineBreakMode::ByWordWrapping);
    let mut keys: Vec<&NSString> = Vec::new();
    let mut vals: Vec<Retained<AnyObject>> = Vec::new();
    // SAFETY: framework constants, only read.
    unsafe {
        keys.push(NSFontAttributeName);
        vals.push(Retained::into_super(Retained::into_super(font)));
        keys.push(NSForegroundColorAttributeName);
        vals.push(Retained::into_super(white).into());
        keys.push(NSParagraphStyleAttributeName);
        vals.push(Retained::into_super(Retained::into_super(para)).into());
        match look {
            CaptionLookName::Outline => {
                keys.push(NSStrokeWidthAttributeName);
                vals.push(
                    Retained::into_super(Retained::into_super(NSNumber::new_f64(-4.0))).into(),
                );
                keys.push(NSStrokeColorAttributeName);
                vals.push(Retained::into_super(color(0x000000)).into());
            }
            CaptionLookName::Plain => {
                let sh = NSShadow::new();
                sh.setShadowOffset(NSSize::new(0.0, -1.0));
                sh.setShadowBlurRadius(3.0);
                sh.setShadowColor(Some(&color_a(0x000000, 0.85)));
                keys.push(NSShadowAttributeName);
                vals.push(Retained::into_super(sh).into());
            }
            CaptionLookName::Shaded => {}
        }
    }
    let refs: Vec<&AnyObject> = vals.iter().map(|v| &**v).collect();
    let attrs = NSDictionary::from_slices(&keys, &refs);
    // SAFETY: attribute keys and values are the types AppKit documents for them.
    unsafe {
        NSAttributedString::initWithString_attributes(
            NSAttributedString::alloc(),
            &NSString::from_str(text),
            Some(&attrs),
        )
    }
}

/// Double click: back to the usual place.
fn put_back() {
    save_place(None);
    place_now();
    refresh_example();
}

// MARK: the captions menu

define_class!(
    /// Target of the size and "Put back in place" items of the captions menu.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "MicaCaptionsMenu"]
    struct MenuTarget;

    impl MenuTarget {
        #[unsafe(method(pickSize:))]
        fn pick_size(&self, item: &NSMenuItem) {
            crate::guard(|| {
                let s = SIZES[(item.tag().max(0) as usize).min(3)].0;
                save_size(s);
                if let Some(m) = unsafe { item.menu() } {
                    for i in m.itemArray().iter() {
                        i.setState(if i.tag() == item.tag() {
                            NSControlStateValueOn
                        } else {
                            NSControlStateValueOff
                        });
                    }
                }
                place_now();
                refresh_example();
                crate::playback::show_captions();
            })
        }

        #[unsafe(method(putBack:))]
        fn put_back_item(&self, _item: &NSMenuItem) {
            crate::guard(|| {
                put_back();
                crate::playback::show_captions();
            })
        }
    }
);

const SIZES: [(CaptionSizeName, &str); 5] = [
    (CaptionSizeName::VerySmall, "Very small"),
    (CaptionSizeName::Small, "Small"),
    (CaptionSizeName::Medium, "Medium"),
    (CaptionSizeName::Large, "Large"),
    (CaptionSizeName::ExtraLarge, "Extra large"),
];

/// Add the size choices and "Put back in place" under the caption tracks of the captions
/// pop-up.
pub(crate) fn extend_menu(pop: &NSPopUpButton, mtm: MainThreadMarker) {
    let target = MENU.with_borrow_mut(|m| {
        m.get_or_insert_with(|| {
            // SAFETY: `init` on a freshly allocated object.
            unsafe { msg_send![MenuTarget::alloc(mtm), init] }
        })
        .clone()
    });
    let Some(menu) = pop.menu() else { return };
    menu.addItem(&NSMenuItem::separatorItem(mtm));
    let sub = NSMenu::new(mtm);
    sub.setAutoenablesItems(false);
    let now = size();
    for (i, (s, name)) in SIZES.iter().enumerate() {
        // SAFETY: the target is kept alive in MENU; the selector exists on it.
        let it = unsafe {
            NSMenuItem::initWithTitle_action_keyEquivalent(
                NSMenuItem::alloc(mtm),
                &NSString::from_str(name),
                Some(sel!(pickSize:)),
                ns_string!(""),
            )
        };
        it.setTag(i as isize);
        // SAFETY: as above.
        unsafe { it.setTarget(Some(&target)) };
        it.setState(if *s == now {
            NSControlStateValueOn
        } else {
            NSControlStateValueOff
        });
        sub.addItem(&it);
    }
    // SAFETY: `initWithTitle` on a freshly allocated item.
    let head = unsafe {
        NSMenuItem::initWithTitle_action_keyEquivalent(
            NSMenuItem::alloc(mtm),
            ns_string!("Caption size"),
            None,
            ns_string!(""),
        )
    };
    head.setSubmenu(Some(&sub));
    menu.addItem(&head);
    // SAFETY: as above.
    let back = unsafe {
        NSMenuItem::initWithTitle_action_keyEquivalent(
            NSMenuItem::alloc(mtm),
            ns_string!("Put back in place"),
            Some(sel!(putBack:)),
            ns_string!(""),
        )
    };
    // SAFETY: as above.
    unsafe { back.setTarget(Some(&target)) };
    menu.addItem(&back);
}

// MARK: Settings example

/// The example under Settings > Playback: a picture half dark and half light with a caption
/// in the chosen size and look.
pub(crate) fn example(mtm: MainThreadMarker, w: f64, h: f64) -> Retained<NSView> {
    let root = crate::ui::flip(mtm, Some(0x1F3038), 14.0);
    root.setFrame(rect(0.0, 0.0, w, h));
    if let Some(l) = root.layer() {
        l.setMasksToBounds(true);
    }
    let light = crate::ui::flip(mtm, Some(0xCFC8B8), 0.0);
    light.setFrame(rect(w / 2.0, 0.0, w / 2.0, h));
    root.addSubview(&light);
    let v = CaptionView::new(mtm, true);
    v.set_text("Captions look like this,\non a dark or a light picture.");
    root.addSubview(&v);
    v.place_in(rect(0.0, 0.0, w, h), 0.0, HOME);
    root.setAccessibilityLabel(Some(ns_string!("Caption example")));
    EXAMPLE.set(Some(v));
    Retained::into_super(root)
}

fn refresh_example() {
    if let Some(v) = EXAMPLE.with_borrow(Clone::clone) {
        // SAFETY: property read on the main thread.
        if let Some(sup) = unsafe { v.superview() } {
            let b = sup.bounds();
            v.place_in(b, 0.0, HOME);
        }
    }
}

/// A caption setting was changed in Settings.
pub(crate) fn settings_changed() {
    HELD_SIZE.set(None);
    place_now();
    refresh_example();
}

/// Test-window steps: `capdrag:dx:dy`, `capback`, `capsize:small|medium|large|extra_large`,
/// `caplook:plain|shaded|outline`, `captext:<text>` (stands in for a caption).
#[cfg(feature = "test-hooks")]
pub(crate) fn test_step(step: &str) {
    let mut it = step.split(':');
    match (it.next(), it.next(), it.next()) {
        (Some("capdrag"), Some(dx), Some(dy)) => {
            if let (Some(v), Ok(dx), Ok(dy)) = (
                VIEW.with_borrow(Clone::clone),
                dx.parse::<f64>(),
                dy.parse::<f64>(),
            ) {
                let o = v.frame().origin;
                v.drag_to(o.x + dx, o.y + dy);
                v.drop_here();
            }
        }
        (Some("capback"), ..) => put_back(),
        (Some("capnth"), Some(n), _) => {
            if let Ok(n) = n.parse() {
                crate::playback::test_pick_caption(n);
            }
        }
        (Some("capsize"), Some(n), _) => {
            if let Ok(s) = serde_json::from_value(serde_json::Value::from(n)) {
                save_size(s);
                place_now();
            }
        }
        (Some("caplook"), Some(n), _) => {
            if let Ok(l) = serde_json::from_value::<CaptionLookName>(serde_json::Value::from(n)) {
                state::settings().set::<CaptionLook>(l);
                settings_changed();
            }
        }
        (Some("captext"), Some(_), _) => set_text(step["captext:".len()..].replace("\\n", "\n")),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn place_round_trips_and_rejects_nonsense() {
        let p = Place { x: 0.25, y: 0.5 };
        assert_eq!(Place::parse(&p.text()), Some(p));
        assert_eq!(Place::parse(""), None);
        assert_eq!(Place::parse("a,b"), None);
        assert_eq!(Place::parse("NaN,0.5"), None);
        assert_eq!(Place::parse("2,-1"), Some(Place { x: 1.0, y: 0.0 }));
    }

    #[test]
    fn box_stays_inside_the_picture() {
        let pic = (800.0, 450.0);
        let bx = (300.0, 60.0);
        for (x, y) in [(0.0, 0.0), (1.0, 1.0), (0.5, 0.94), (-5.0, 9.0)] {
            let (ox, oy) = frame_for(Place { x, y }, pic, bx, 0.0);
            assert!(ox >= 0.0 && ox + bx.0 <= pic.0, "x {ox}");
            assert!(oy >= 0.0 && oy + bx.1 <= pic.1, "y {oy}");
        }
    }

    #[test]
    fn box_lifts_above_the_controls() {
        let (_, y) = frame_for(HOME, (800.0, 450.0), (300.0, 60.0), 92.0);
        assert!(y + 60.0 <= 450.0 - 92.0);
        let (_, down) = frame_for(HOME, (800.0, 450.0), (300.0, 60.0), 0.0);
        assert!(down > y);
    }

    #[test]
    fn a_box_wider_than_the_picture_is_pinned_to_the_left() {
        let (x, _) = frame_for(HOME, (200.0, 200.0), (260.0, 40.0), 0.0);
        assert_eq!(x, 0.0);
    }

    #[test]
    fn dragging_to_a_spot_gives_that_place_back() {
        let pic = (800.0, 450.0);
        let bx = (300.0, 60.0);
        let p = Place { x: 0.3, y: 0.6 };
        let at = frame_for(p, pic, bx, 0.0);
        let q = place_of(at, pic, bx);
        assert!((q.x - p.x).abs() < 1e-9 && (q.y - p.y).abs() < 1e-9);
    }
}
