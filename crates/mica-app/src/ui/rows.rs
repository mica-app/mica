//! Home's rows: sideways-scrolling sections stacked in one vertical scroll view.
//!
//! The plan's own recycled pool (the compositional-layout trial was not made: orthogonal
//! scrolling sections are not supported by AppKit's collection view on macOS as far as
//! documented, unverified here). Each row is a horizontal scroll view whose document is
//! as wide as all its cards, but only the cards within one screen width either side of
//! the visible part exist; the rest are recycled. Views take item lists and never fetch.

// shortcut: part D wires the callbacks; remove this allow when it has.
#![allow(dead_code)]

use super::motion;
use super::*;
use objc2_app_kit::NSClickGestureRecognizer;
use std::cell::RefCell;

const HEAD_H: f64 = 44.0;
const ROW_GAP: f64 = 28.0;
/// Between a row's name and what follows it, and between icons: measured from what is seen.
pub(super) const SPACE: f64 = 14.0;
/// Width of an icon button beside a heading: its 10 pt picture plus space, so the
/// pictures of two neighbours are `SPACE` apart.
pub(super) const ICON_W: f64 = 24.0;
/// From the end of a heading's text to the left edge of its first icon button, measured
/// so the visible gap to the first picture is `SPACE`.
pub(super) const NAME_TO_ICONS: f64 = 7.5;
/// Wide card width and Short card width in points (design page).
const WIDE_W: f64 = 300.0;
const SHORT_CARD_W: f64 = 150.0;
const POOL_KEEP: usize = 6;

type Callback = Rc<dyn Fn(&str)>;
type KeyHandler = Rc<dyn Fn(u16) -> bool>;

#[derive(Clone, Debug, Default)]
pub(crate) struct Section {
    pub id: String,
    pub title: String,
    pub short: bool,
    /// Where the heading leads (a topic page); `None` for a plain heading.
    pub heading_target: Option<String>,
    pub items: Vec<VideoItem>,
    /// A line after the last card, such as "You're all caught up".
    pub footer: Option<String>,
    /// A view in the heading line, right of the title (Home's length buttons).
    pub accessory: Option<Retained<NSView>>,
}

#[derive(Clone)]
enum Act {
    Heading(usize),
    Scroll(usize, f64),
    Open(String),
    Hover(Option<NSPoint>),
    WatchLater,
}

struct TargetIvars(Rc<dyn Fn(Act, Option<String>)>);

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "MicaRowsTarget"]
    #[ivars = TargetIvars]
    struct RowsTarget;

    unsafe impl NSObjectProtocol for RowsTarget {}

    impl RowsTarget {
        #[unsafe(method(heading:))]
        fn heading(&self, b: &NSButton) {
            guard(|| (self.ivars().0)(Act::Heading(b.tag() as usize), None))
        }

        #[unsafe(method(scrollRow:))]
        fn scroll_row(&self, b: &NSButton) {
            guard(|| {
                let t = b.tag();
                let dir = if t % 2 == 0 { -1.0 } else { 1.0 };
                (self.ivars().0)(Act::Scroll((t / 2) as usize, dir), None)
            })
        }

        #[unsafe(method(mouseMoved:))]
        fn mouse_moved(&self, e: &NSEvent) {
            guard(|| (self.ivars().0)(Act::Hover(Some(e.locationInWindow())), None))
        }

        #[unsafe(method(mouseExited:))]
        fn mouse_exited(&self, _e: &NSEvent) {
            guard(|| (self.ivars().0)(Act::Hover(None), None))
        }

        #[unsafe(method(watchLater:))]
        fn watch_later(&self, _b: &NSButton) {
            guard(|| (self.ivars().0)(Act::WatchLater, None))
        }

        #[unsafe(method(clicked:))]
        fn clicked(&self, g: &NSClickGestureRecognizer) {
            guard(|| {
                let id = g
                    .view()
                    .and_then(|v| v.identifier())
                    .map(|s| s.to_string());
                if let Some(id) = id {
                    (self.ivars().0)(Act::Open(id), None);
                }
            })
        }
    }
);

struct ScrollIvars(RefCell<Option<Rc<dyn Fn()>>>, RefCell<Option<KeyHandler>>);

thread_local! {
    /// The way the scroll gesture in progress went first; `None` before it has moved.
    static SIDEWAYS: Cell<Option<bool>> = const { Cell::new(None) };
}

fn sideways(decided: Option<bool>, dx: f64, dy: f64) -> Option<bool> {
    decided.or_else(|| (dx != 0.0 || dy != 0.0).then(|| dx.abs() > dy.abs()))
}

define_class!(
    /// A row's horizontal scroller: tells the pool whenever the visible part moves.
    #[unsafe(super(NSScrollView))]
    #[thread_kind = MainThreadOnly]
    #[name = "MicaRowScroll"]
    #[ivars = ScrollIvars]
    struct RowScroll;

    impl RowScroll {
        #[unsafe(method(acceptsFirstResponder))]
        fn accepts_first_responder(&self) -> bool {
            self.ivars().1.borrow().is_some()
        }

        #[unsafe(method(keyDown:))]
        fn key_down(&self, e: &NSEvent) {
            guard(|| {
                let cb = self.ivars().1.borrow().clone();
                if cb.is_some_and(|f| f(e.keyCode())) {
                    return;
                }
                // SAFETY: the superclass implements this method with this signature.
                let _: () = unsafe { msg_send![super(self), keyDown: e] };
            })
        }

        /// A row only scrolls sideways: up and down belong to the page under the pointer.
        /// The direction a gesture starts in holds until its momentum ends.
        #[unsafe(method(scrollWheel:))]
        fn scroll_wheel(&self, e: &NSEvent) {
            guard(|| {
                // The page is the same kind of view; it scrolls up and down itself.
                if self.hasVerticalScroller() {
                    // SAFETY: the superclass implements this method with this signature.
                    return unsafe { msg_send![super(self), scrollWheel: e] };
                }
                let begins = e.phase().intersects(NSEventPhase::Began | NSEventPhase::MayBegin)
                    || (e.phase().is_empty() && e.momentumPhase().is_empty());
                let way = sideways(
                    (!begins).then(|| SIDEWAYS.get()).flatten(),
                    e.scrollingDeltaX(),
                    e.scrollingDeltaY(),
                );
                SIDEWAYS.set(way);
                if way == Some(true) {
                    // SAFETY: the superclass implements this method with this signature.
                    let _: () = unsafe { msg_send![super(self), scrollWheel: e] };
                // SAFETY: property read on the main thread.
                } else if let Some(page) = unsafe { self.nextResponder() } {
                    page.scrollWheel(e);
                }
            })
        }

        #[unsafe(method(reflectScrolledClipView:))]
        fn reflect(&self, clip: &NSClipView) {
            guard(|| {
                // SAFETY: the superclass implements this method with this signature.
                let _: () = unsafe { msg_send![super(self), reflectScrolledClipView: clip] };
                let cb = self.ivars().0.borrow().clone();
                if let Some(cb) = cb {
                    cb();
                }
            })
        }
    }
);

struct Row {
    sec: Section,
    scroller: Retained<RowScroll>,
    doc: Retained<FlipView>,
    head: Retained<NSButton>,
    arrows: [Retained<NSButton>; 2],
    foot: Option<Retained<NSTextField>>,
    empty: Option<Retained<NSTextField>>,
    assigned: HashMap<usize, Retained<NSView>>,
    free: Vec<Retained<NSView>>,
    card_w: f64,
    card_h: f64,
    /// Top of the heading in the page, set by `layout`.
    top: f64,
    /// Whether the row has cards: it touches the visible part of the page, or is the
    /// next one below.
    active: bool,
}

#[derive(Default)]
struct Callbacks {
    open: Option<Callback>,
    heading: Option<Callback>,
    more: Option<Callback>,
}

struct State {
    focus: Option<(usize, usize)>,
    hover: Option<Retained<NSButton>>,
    cb_later: Option<Callback>,
    vclip: Option<Retained<NSClipView>>,
    target: Option<Retained<RowsTarget>>,
    rows: Vec<Row>,
    cb: Callbacks,
    width: f64,
    header_h: f64,
}

/// The rows view. Build with [`Rows::new`], put [`Rows::view`] in the window, feed it
/// with [`Rows::set_sections`] and [`Rows::append`].
pub(crate) struct Rows {
    mtm: MainThreadMarker,
    scroll: Retained<NSScrollView>,
    doc: Retained<FlipView>,
    target: Retained<RowsTarget>,
    st: Rc<RefCell<State>>,
}

/// Layer-backed scrolling: the clip view moves layers instead of copying and redrawing
/// pixels, and nothing redraws because a view moved.
fn backed(scroll: &NSScrollView, doc: &NSView) {
    scroll.setWantsLayer(true);
    doc.setWantsLayer(true);
    doc.setLayerContentsRedrawPolicy(NSViewLayerContentsRedrawPolicy::OnSetNeedsDisplay);
}

fn animate(v: &NSView, key_path: &str, from: f64, to: f64) {
    if let Some(l) = v.layer() {
        motion::animate(&l, key_path, from, to, motion::CHANGE_SECS);
    }
}

fn animate_slide(v: &NSView, from: f64) {
    animate(v, "transform.translation.x", from, 0.0);
}

fn fade_in(v: &NSView) {
    animate(v, "opacity", 0.0, 1.0);
}

/// Where a card's layer is drawn now, as a horizontal offset from its resting place.
fn shown_offset(v: &NSView) -> f64 {
    v.layer()
        // SAFETY: main thread; the presentation layer is read at once.
        .and_then(|l| unsafe { l.presentationLayer() })
        .map_or(0.0, |p| {
            // SAFETY: a numeric key path on a layer.
            let n: Option<Retained<NSNumber>> = unsafe {
                msg_send![&*p, valueForKeyPath: &*NSString::from_str("transform.translation.x")]
            };
            n.map_or(0.0, |n| n.as_f64())
        })
}

fn card_size(short: bool) -> (f64, f64) {
    let w = if short && !thin() {
        SHORT_CARD_W
    } else {
        WIDE_W
    };
    (
        w,
        if short {
            short_height(w)
        } else {
            card_height(w)
        },
    )
}

impl Rows {
    pub(crate) fn new(mtm: MainThreadMarker) -> Rows {
        let st = Rc::new(RefCell::new(State {
            focus: None,
            hover: None,
            cb_later: None,
            vclip: None,
            target: None,
            rows: Vec::new(),
            cb: Callbacks::default(),
            width: 0.0,
            header_h: 0.0,
        }));
        let handler = {
            let st = Rc::downgrade(&st);
            Rc::new(move |act: Act, _: Option<String>| {
                let Some(st) = st.upgrade() else { return };
                Rows::act(&st, act);
            })
        };
        let target = RowsTarget::alloc(mtm).set_ivars(TargetIvars(handler));
        // SAFETY: `init` on a freshly allocated object of this class.
        let target: Retained<RowsTarget> = unsafe { msg_send![super(target), init] };
        st.borrow_mut().target = Some(target.clone());
        let scroll: Retained<RowScroll> = {
            let a = RowScroll::alloc(mtm)
                .set_ivars(ScrollIvars(RefCell::new(None), RefCell::new(None)));
            // SAFETY: `init` on a freshly allocated object of this class.
            unsafe { msg_send![super(a), init] }
        };
        let weak = Rc::downgrade(&st);
        *scroll.ivars().0.borrow_mut() = Some(Rc::new(move || {
            if let Some(st) = weak.upgrade() {
                Rows::update_active(&st);
            }
        }));
        let weak = Rc::downgrade(&st);
        *scroll.ivars().1.borrow_mut() = Some(Rc::new(move |code| {
            weak.upgrade().is_some_and(|st| Rows::key(&st, code))
        }));
        st.borrow_mut().vclip = Some(scroll.contentView());
        scroll.setHasVerticalScroller(true);
        scroll.setDrawsBackground(false);
        scroll.setAutohidesScrollers(true);
        let doc = flip(mtm, None, 0.0);
        backed(&scroll, &doc);
        scroll.setDocumentView(Some(&doc));
        let scroll: Retained<NSScrollView> = Retained::into_super(scroll);
        {
            // Pointer tracking over the whole page: the Watch later button follows it.
            let t: &AnyObject = &target;
            // SAFETY: the target outlives the tracking area through `Rows`.
            let ta = unsafe {
                NSTrackingArea::initWithRect_options_owner_userInfo(
                    NSTrackingArea::alloc(),
                    NSRect::ZERO,
                    NSTrackingAreaOptions::MouseMoved
                        | NSTrackingAreaOptions::MouseEnteredAndExited
                        | NSTrackingAreaOptions::ActiveInKeyWindow
                        | NSTrackingAreaOptions::InVisibleRect,
                    Some(t),
                    None,
                )
            };
            scroll.addTrackingArea(&ta);
        }
        Rows {
            mtm,
            scroll,
            doc,
            target,
            st,
        }
    }

    pub(crate) fn view(&self) -> &NSView {
        &self.scroll
    }

    /// A view above the first row that scrolls with them (Home's large picture).
    pub(crate) fn set_header(&self, v: &NSView, height: f64) {
        self.doc.addSubview(v);
        v.setFrame(rect(0.0, 0.0, self.scroll.contentSize().width, height));
        self.st.borrow_mut().header_h = height;
        let w = self.scroll.contentSize().width;
        self.layout(w);
    }

    pub(crate) fn scroll_view(&self) -> &NSScrollView {
        &self.scroll
    }

    /// The first row's scroller, for scripted scrolling in tests.
    #[cfg(any(debug_assertions, feature = "test-hooks"))]
    pub(crate) fn first_row_scroller(&self) -> Option<Retained<NSScrollView>> {
        self.st
            .borrow()
            .rows
            .first()
            .map(|r| Retained::into_super(r.scroller.clone()))
    }

    pub(crate) fn on_open(&self, f: Rc<dyn Fn(&str)>) {
        self.st.borrow_mut().cb.open = Some(f);
    }
    pub(crate) fn on_heading(&self, f: Rc<dyn Fn(&str)>) {
        self.st.borrow_mut().cb.heading = Some(f);
    }
    /// Called with the section id when a row is scrolled near its last card.
    pub(crate) fn on_need_more(&self, f: Rc<dyn Fn(&str)>) {
        self.st.borrow_mut().cb.more = Some(f);
    }

    /// Number of card views alive across all rows (test-hooks counter).
    pub(crate) fn live_cards(&self) -> usize {
        self.st
            .borrow()
            .rows
            .iter()
            .map(|r| r.assigned.len() + r.free.len())
            .sum()
    }

    fn act(st: &Rc<RefCell<State>>, act: Act) {
        match act {
            Act::Heading(i) => {
                let (cb, id) = {
                    let s = st.borrow();
                    let id = s
                        .rows
                        .get(i)
                        .and_then(|r| r.sec.heading_target.clone().or(Some(r.sec.id.clone())));
                    (s.cb.heading.clone(), id)
                };
                if let (Some(cb), Some(id)) = (cb, id) {
                    cb(&id);
                }
            }
            Act::Scroll(i, dir) => {
                let s = st.borrow();
                if let Some(r) = s.rows.get(i) {
                    let clip = r.scroller.contentView();
                    let b = clip.bounds();
                    let max = (r.doc.frame().size.width - b.size.width).max(0.0);
                    let x = (b.origin.x + dir * b.size.width * 0.8).clamp(0.0, max);
                    glide(&r.scroller, x);
                }
            }
            Act::Hover(p) => Rows::hover(st, p),
            Act::WatchLater => {
                let (cb, id) = {
                    let s = st.borrow();
                    let id = s
                        .hover
                        .as_ref()
                        .and_then(|b| sup(b))
                        .and_then(|c| c.identifier())
                        .and_then(|i| i.to_string().split_once('\t').map(|x| x.1.to_owned()));
                    (s.cb_later.clone(), id)
                };
                if let (Some(cb), Some(id)) = (cb, id) {
                    cb(&id);
                }
            }
            Act::Open(tag) => {
                let cb = st.borrow().cb.open.clone();
                if let (Some(cb), Some((_, id))) = (cb, tag.split_once('\t')) {
                    cb(id);
                }
            }
        }
    }

    /// Replace all sections.
    pub(crate) fn set_sections(&mut self, sections: Vec<Section>) {
        let old: Vec<Row> = std::mem::take(&mut self.st.borrow_mut().rows);
        for r in old {
            r.scroller.removeFromSuperview();
            r.head.removeFromSuperview();
            r.arrows.iter().for_each(|a| a.removeFromSuperview());
            if let Some(f) = &r.foot {
                f.removeFromSuperview();
            }
            for v in r.assigned.values() {
                if let Some(t) = thumb(v) {
                    set_image(&t, None);
                }
            }
        }
        self.add_sections(sections);
    }

    /// More rows below the ones there are.
    pub(crate) fn add_sections(&mut self, sections: Vec<Section>) {
        let first = self.st.borrow().rows.len();
        for (i, sec) in sections.into_iter().enumerate() {
            let row = self.build_row(first + i, sec);
            self.st.borrow_mut().rows.push(row);
        }
        let w = self.scroll.contentSize().width;
        self.layout(w);
    }

    /// Swap one row's cards in place. Cards whose video stays keep their view and picture and
    /// slide to their new place, new ones fade in, the row goes back to its start, and no
    /// other row is touched. `empty` is shown in place of the cards when `items` is empty.
    /// `animate` false (Reduce Motion) cuts.
    pub(crate) fn update_section(
        &self,
        id: &str,
        items: Vec<VideoItem>,
        empty: Option<String>,
        animate: bool,
    ) {
        let scroller;
        {
            let mut s = self.st.borrow_mut();
            let Some(r) = s.rows.iter_mut().find(|r| r.sec.id == id) else {
                return;
            };
            let step = r.card_w + GAP_X;
            let old: Vec<(usize, Retained<NSView>)> = r.assigned.drain().collect();
            let mut taken = vec![false; items.len()];
            for (_, v) in old {
                let vid = v
                    .identifier()
                    .map(|s| s.to_string())
                    .and_then(|s| s.split_once('\t').map(|x| x.1.to_owned()));
                let slot = vid.and_then(|vid| {
                    items
                        .iter()
                        .enumerate()
                        .find(|(i, it)| !taken[*i] && it.id == vid)
                        .map(|(i, _)| i)
                });
                match slot {
                    Some(i) => {
                        taken[i] = true;
                        let from = v.frame().origin.x - (PAD + i as f64 * step) + shown_offset(&v);
                        v.setFrame(rect(PAD + i as f64 * step, 0.0, r.card_w, r.card_h));
                        if let Some(l) = v.layer() {
                            l.removeAllAnimations();
                        }
                        if animate && from.abs() > 0.5 {
                            animate_slide(&v, from);
                        }
                        r.assigned.insert(i, v);
                    }
                    None => {
                        v.removeFromSuperview();
                        if let Some(t) = thumb(&v) {
                            set_image(&t, None);
                            t.setIdentifier(None);
                        }
                        r.free.push(v);
                    }
                }
            }
            r.sec.items = items;
            let n = r.sec.items.len() as f64;
            let doc_w = PAD * 2.0 + n * step - GAP_X;
            let w = r.scroller.frame().size.width;
            r.doc.setFrame(rect(0.0, 0.0, doc_w.max(w), r.card_h));
            if let Some(e) = r.empty.take() {
                e.removeFromSuperview();
            }
            if r.sec.items.is_empty()
                && let Some(t) = &empty
            {
                let l = label(self.mtm, t, 15.0, false, pal().mute);
                l.setFrame(rect(
                    PAD,
                    r.head.frame().origin.y + HEAD_H + 8.0,
                    w - PAD * 2.0,
                    22.0,
                ));
                self.doc.addSubview(&l);
                r.empty = Some(l);
            }
            scroller = r.scroller.clone();
        }
        scroller.contentView().scrollToPoint(NSPoint::new(0.0, 0.0));
        scroller.reflectScrolledClipView(&scroller.contentView());
        Rows::refresh_row(
            &self.st,
            id,
            animate && !crate::startup::reduce_motion(),
            usize::MAX,
        );
    }

    /// Add items to the end of one section; only the new cards are laid out.
    pub(crate) fn append(&mut self, section_id: &str, items: &[VideoItem]) {
        let w;
        {
            let mut s = self.st.borrow_mut();
            let Some(r) = s.rows.iter_mut().find(|r| r.sec.id == section_id) else {
                return;
            };
            r.sec.items.extend_from_slice(items);
            w = s.width;
        }
        self.layout(w);
    }

    fn build_row(&self, i: usize, sec: Section) -> Row {
        let mtm = self.mtm;
        let (card_w, card_h) = card_size(sec.short);
        let scroller: Retained<RowScroll> = {
            let a = RowScroll::alloc(mtm)
                .set_ivars(ScrollIvars(RefCell::new(None), RefCell::new(None)));
            // SAFETY: `init` on a freshly allocated object of this class.
            unsafe { msg_send![super(a), init] }
        };
        scroller.setHasHorizontalScroller(false);
        scroller.setHasVerticalScroller(false);
        scroller.setDrawsBackground(false);
        let doc = flip(mtm, None, 0.0);
        backed(&scroller, &doc);
        scroller.setDocumentView(Some(&doc));
        let weak = Rc::downgrade(&self.st);
        let id = sec.id.clone();
        *scroller.ivars().0.borrow_mut() = Some(Rc::new(move || {
            if let Some(st) = weak.upgrade() {
                Rows::refresh_row(&st, &id, false, usize::MAX);
            }
        }));
        let target: &AnyObject = &self.target;
        let head = text_button(mtm, &sec.title, Some(target), sel!(heading:));
        head.setAttributedTitle(&attributed(&sec.title, 20.0, true, pal().ink));
        head.setTag(i as NSInteger);
        head.setAlignment(NSTextAlignment::Left);
        head.setIdentifier(Some(&NSString::from_str(&sec.id)));
        head.setAccessibilityLabel(Some(&NSString::from_str(&sec.title)));
        let mk = |glyph: &str, tag: usize, name: &str| {
            let b = text_button(mtm, glyph, Some(target), sel!(scrollRow:));
            b.setAttributedTitle(&attributed(glyph, 18.0, true, pal().ink));
            b.setTag(tag as NSInteger);
            b.setAccessibilityLabel(Some(&NSString::from_str(&format!("{name}: {}", sec.title))));
            b
        };
        let arrows = [
            mk("‹", i * 2, "Scroll back"),
            mk("›", i * 2 + 1, "Scroll forward"),
        ];
        self.doc.addSubview(&head);
        self.doc.addSubview(&scroller);
        arrows.iter().for_each(|a| self.doc.addSubview(a));
        if let Some(a) = &sec.accessory {
            self.doc.addSubview(a);
        }
        let foot = sec.footer.as_ref().map(|t| {
            let l = label(mtm, t, 14.0, false, pal().mute);
            self.doc.addSubview(&l);
            l
        });
        Row {
            sec,
            scroller,
            doc,
            head,
            arrows,
            foot,
            empty: None,
            assigned: HashMap::new(),
            free: Vec::new(),
            card_w,
            card_h,
            top: 0.0,
            active: false,
        }
    }

    /// Position everything for a content width, then fill the visible cards.
    pub(crate) fn layout(&self, width: f64) {
        {
            let mut s = self.st.borrow_mut();
            s.width = width;
            let mut y = s.header_h + 8.0;
            for r in s.rows.iter_mut() {
                r.top = y;
                let n = r.sec.items.len() as f64;
                let doc_w = PAD * 2.0 + n * (r.card_w + GAP_X) - GAP_X;
                let avail = (width - PAD * 2.0 - 80.0).max(80.0);
                if let Some(a) = &r.sec.accessory {
                    let tw = r.head.attributedTitle().size().width.ceil() + 4.0;
                    r.head.setFrame(rect(PAD, y, tw.min(avail), 32.0));
                    let sz = a.fittingSize();
                    let aw = if sz.width > 1.0 {
                        sz.width
                    } else {
                        a.frame().size.width
                    };
                    a.setFrame(rect(PAD + tw + SPACE - 4.0, y, aw, 32.0));
                } else {
                    r.head.setFrame(rect(PAD, y, avail, 32.0));
                }
                if let Some(e) = &r.empty {
                    e.sizeToFit();
                    e.setFrame(rect(PAD, y + HEAD_H + 8.0, width - PAD * 2.0, 22.0));
                }
                r.arrows[0].setFrame(rect(width - PAD - 72.0, y, 36.0, 32.0));
                r.arrows[1].setFrame(rect(width - PAD - 36.0, y, 36.0, 32.0));
                r.scroller.setFrame(rect(0.0, y + HEAD_H, width, r.card_h));
                r.doc.setFrame(rect(0.0, 0.0, doc_w.max(width), r.card_h));
                y += HEAD_H + r.card_h;
                if let Some(f) = &r.foot {
                    f.sizeToFit();
                    f.setFrame(rect(PAD, y + 6.0, width - PAD * 2.0, 22.0));
                    y += 30.0;
                }
                y += ROW_GAP;
            }
            self.doc.setFrame(rect(0.0, 0.0, width, y));
        }
        Rows::update_active(&self.st);
    }

    /// Create the cards that should be visible and recycle those that should not.
    /// Returns true when `budget` stopped it before every wanted card was built.
    fn refresh_row(st: &Rc<RefCell<State>>, id: &str, fade: bool, budget: usize) -> bool {
        crate::preview::leave();
        let mut need_more = None;
        let mut left = false;
        {
            // Busy means a layout is moving views; it refreshes every row when it ends.
            let Ok(mut s) = st.try_borrow_mut() else {
                return false;
            };
            let more = s.cb.more.clone();
            let target = s.target.clone();
            let Some(r) = s.rows.iter_mut().find(|r| r.sec.id == id) else {
                return false;
            };
            if !r.active {
                return false;
            }
            let b = r.scroller.contentView().bounds();
            let step = r.card_w + GAP_X;
            let (x0, vw) = (b.origin.x, b.size.width.max(step));
            let n = r.sec.items.len();
            // What is shown plus one card each side.
            let first = (((x0 - PAD) / step).floor() - 1.0).max(0.0) as usize;
            let last = ((((x0 + vw - PAD) / step).ceil() + 1.0).max(0.0) as usize).min(n);
            let gone: Vec<usize> = r
                .assigned
                .keys()
                .copied()
                .filter(|i| *i < first || *i >= last)
                .collect();
            for i in gone {
                if let Some(v) = r.assigned.remove(&i) {
                    v.removeFromSuperview();
                    if let Some(t) = thumb(&v) {
                        let key = t.identifier().map(|k| k.to_string());
                        set_image(&t, None);
                        t.setIdentifier(None);
                        if let Some(k) = key {
                            crate::with_app(|d| d.cancel_picture(&k));
                        }
                    }
                    r.free.push(v);
                }
            }
            r.free.truncate(POOL_KEEP);
            let mtm = MainThreadMarker::new();
            let mut made = 0;
            for i in first..last {
                if r.assigned.contains_key(&i) {
                    continue;
                }
                if made >= budget {
                    left = true;
                    break;
                }
                made += 1;
                let Some(mtm) = mtm else { return false };
                let v = r.free.pop().unwrap_or_else(|| {
                    let c = build_card(mtm);
                    c.setWantsLayer(true);
                    c.setLayerContentsRedrawPolicy(
                        NSViewLayerContentsRedrawPolicy::OnSetNeedsDisplay,
                    );
                    if let Some(t) = &target {
                        let t: &AnyObject = t;
                        // SAFETY: the target is kept alive by `State` for the life of the row.
                        let g = unsafe {
                            NSClickGestureRecognizer::initWithTarget_action(
                                NSClickGestureRecognizer::alloc(mtm),
                                Some(t),
                                Some(sel!(clicked:)),
                            )
                        };
                        c.addGestureRecognizer(&g);
                    }
                    c
                });
                v.setFrame(rect(PAD + i as f64 * step, 0.0, r.card_w, r.card_h));
                let item = r.sec.items[i].clone();
                v.setIdentifier(Some(&NSString::from_str(&format!(
                    "{}\t{}",
                    r.sec.id, item.id
                ))));
                let (cw, short) = (r.card_w, r.sec.short);
                crate::with_app(|d| d.configure_in(&v, &item, i, Some((cw, short))));
                if fade && !crate::startup::reduce_motion() {
                    fade_in(&v);
                }
                r.doc.addSubview(&v);
                r.assigned.insert(i, v);
            }
            if more.is_some() && n > 0 && last >= n.saturating_sub(2) {
                need_more = more.map(|m| (m, r.sec.id.clone()));
            }
        }
        if let Some((m, id)) = need_more {
            m(&id);
        }
        left
    }

    /// Give cards to the rows that touch the visible part of the page and to the next one
    /// below, and take them back from the rest (cards to the pool, pictures emptied). The
    /// next row is built two cards per frame so it is ready before it is needed.
    fn update_active(st: &Rc<RefCell<State>>) {
        crate::preview::leave();
        let mut work: Vec<(String, bool)> = Vec::new();
        {
            let Ok(mut s) = st.try_borrow_mut() else {
                return;
            };
            let Some(clip) = s.vclip.clone() else { return };
            let b = clip.bounds();
            let (y0, y1) = (b.origin.y, b.origin.y + b.size.height);
            let vis: Vec<bool> = s
                .rows
                .iter()
                .map(|r| r.top + HEAD_H < y1 && r.top + HEAD_H + r.card_h > y0)
                .collect();
            let next = match vis.iter().rposition(|v| *v) {
                Some(i) => i + 1,
                None => s
                    .rows
                    .iter()
                    .position(|r| r.top + HEAD_H >= y1)
                    .unwrap_or(usize::MAX),
            };
            for (i, r) in s.rows.iter_mut().enumerate() {
                let want = vis[i] || i == next;
                if r.active && !want {
                    release_row(r);
                }
                r.active = want;
                if want {
                    work.push((r.sec.id.clone(), !vis[i]));
                }
            }
        }
        let mut again = false;
        for (id, lookahead) in work {
            again |= Rows::refresh_row(st, &id, false, if lookahead { 2 } else { usize::MAX });
        }
        if again {
            let weak = Rc::downgrade(st);
            let block = block2::RcBlock::new(move |_t: std::ptr::NonNull<NSTimer>| {
                guard(|| {
                    if let Some(st) = weak.upgrade() {
                        Rows::update_active(&st);
                    }
                })
            });
            // SAFETY: a one-shot timer on the main run loop; the block owns a weak handle.
            let _ = unsafe {
                NSTimer::scheduledTimerWithTimeInterval_repeats_block(1.0 / 60.0, false, &block)
            };
        }
    }

    /// The Watch later button on a hovered card was pressed (video id).
    pub(crate) fn on_watch_later(&self, f: Rc<dyn Fn(&str)>) {
        self.st.borrow_mut().cb_later = Some(f);
    }

    /// Move the Watch later button to the card under the pointer (fading over 140 ms),
    /// or hide it.
    fn hover(st: &Rc<RefCell<State>>, p: Option<NSPoint>) {
        let Some(mtm) = MainThreadMarker::new() else {
            return;
        };
        let (btn, target) = {
            let mut s = st.borrow_mut();
            if s.hover.is_none()
                && let Some(t) = s.target.clone()
            {
                let t: &AnyObject = &t;
                let b = pill_button(mtm, "Watch later", Some(t), sel!(watchLater:), false);
                b.setWantsLayer(true);
                s.hover = Some(b);
            }
            (s.hover.clone(), s.vclip.clone())
        };
        let (Some(btn), Some(clip)) = (btn, target) else {
            return;
        };
        // The scroll bar shows while the pointer is within 20 pt of the right edge, where it
        // can be dragged.
        if let (Some(p), Some(sv)) = (
            p,
            sup(&clip).and_then(|v| v.downcast::<NSScrollView>().ok()),
        ) {
            let local = sv.convertPoint_fromView(p, None);
            if local.x > sv.frame().size.width - 20.0 {
                sv.flashScrollers();
            }
        }
        let card = p.and_then(|p| {
            let win = clip.window()?;
            let content = win.contentView()?;
            let sv = sup(&content)?;
            let hit = content.hitTest(sv.convertPoint_fromView(p, None))?;
            let mut v = Some(hit);
            while let Some(x) = v {
                if x.identifier().is_some_and(|i| i.to_string().contains('\t')) {
                    return Some(x);
                }
                v = sup(&x);
            }
            None
        });
        match card {
            Some(c) if sup(&btn).as_deref() != Some(&*c) => hover_card(&btn, &c),
            Some(_) => {}
            None => {
                btn.removeFromSuperview();
                crate::preview::leave();
            }
        }
    }

    /// Arrow keys walk between cards and rows, Return opens the focused card.
    fn key(st: &Rc<RefCell<State>>, code: u16) -> bool {
        // 123 left, 124 right, 125 down, 126 up, 36 and 76 Return.
        if !matches!(code, 123..=126 | 36 | 76) {
            return false;
        }
        let (row, idx, id) = {
            let s = st.borrow();
            if s.rows.is_empty() {
                return false;
            }
            let (mut row, mut idx) = s.focus.unwrap_or_else(|| {
                let r = s.rows.iter().position(|r| r.active).unwrap_or(0);
                (r, 0)
            });
            row = row.min(s.rows.len() - 1);
            let n = s.rows[row].sec.items.len();
            idx = idx.min(n.saturating_sub(1));
            match code {
                123 => idx = idx.saturating_sub(1),
                124 => idx = (idx + 1).min(n.saturating_sub(1)),
                125 | 126 => {
                    let nr = if code == 125 {
                        (row + 1).min(s.rows.len() - 1)
                    } else {
                        row.saturating_sub(1)
                    };
                    if s.rows[nr].sec.items.is_empty() {
                        return true;
                    }
                    row = nr;
                    idx = idx.min(s.rows[nr].sec.items.len() - 1);
                }
                _ => {
                    let cb = s.cb.open.clone();
                    let id = s.rows[row].sec.items.get(idx).map(|i| i.id.clone());
                    drop(s);
                    if let (Some(cb), Some(id)) = (cb, id) {
                        cb(&id);
                    }
                    return true;
                }
            }
            (
                row,
                idx,
                s.rows[row].sec.items.get(idx).map(|i| i.id.clone()),
            )
        };
        let _ = id;
        st.borrow_mut().focus = Some((row, idx));
        Rows::reveal(st, row, idx);
        true
    }

    /// Scroll the page and the row so the focused card is on screen, then ring it.
    fn reveal(st: &Rc<RefCell<State>>, row: usize, idx: usize) {
        {
            let s = st.borrow();
            let (Some(r), Some(vclip)) = (s.rows.get(row), s.vclip.clone()) else {
                return;
            };
            let step = r.card_w + GAP_X;
            let (cx, b) = (PAD + idx as f64 * step, r.scroller.contentView().bounds());
            if cx < b.origin.x + PAD {
                glide(&r.scroller, (cx - PAD).max(0.0));
            } else if cx + r.card_w > b.origin.x + b.size.width - PAD {
                glide(&r.scroller, cx + r.card_w - b.size.width + PAD);
            }
            let v = vclip.bounds();
            let (top, bottom) = (r.top, r.top + HEAD_H + r.card_h + 24.0);
            let y = if top < v.origin.y {
                Some(top - 8.0)
            } else if bottom > v.origin.y + v.size.height {
                Some(bottom - v.size.height)
            } else {
                None
            };
            if let Some(y) = y
                && let Some(sv) = sup(&vclip).and_then(|v| v.downcast::<NSScrollView>().ok())
            {
                vclip.scrollToPoint(NSPoint::new(0.0, y.max(0.0)));
                sv.reflectScrolledClipView(&vclip);
            }
        }
        Rows::update_active(st);
        Rows::ring(st);
    }

    /// Put the focus ring on the focused card and take it off the others.
    fn ring(st: &Rc<RefCell<State>>) {
        let s = st.borrow();
        for (ri, r) in s.rows.iter().enumerate() {
            for (i, v) in &r.assigned {
                let on = s.focus == Some((ri, *i));
                if let Some(l) = thumb(v).and_then(|t| t.layer()) {
                    l.setBorderWidth(if on { 2.0 } else { 0.0 });
                    if on {
                        l.setBorderColor(Some(&color(pal().acc).CGColor()));
                        // SAFETY: framework constant, only read.
                        // SAFETY: a live view and a framework constant.
                        unsafe {
                            NSAccessibilityPostNotification(
                                v,
                                NSAccessibilityFocusedUIElementChangedNotification,
                            );
                        }
                    }
                }
            }
        }
    }

    /// Hover a card as if the pointer rested on it (test hooks).
    #[cfg(any(debug_assertions, feature = "test-hooks"))]
    pub(crate) fn test_hover(&self, row: &str, idx: usize) {
        let (btn, card) = {
            let mut s = self.st.borrow_mut();
            if s.hover.is_none()
                && let Some(t) = s.target.clone()
            {
                let t: &AnyObject = &t;
                let b = pill_button(self.mtm, "Watch later", Some(t), sel!(watchLater:), false);
                b.setWantsLayer(true);
                s.hover = Some(b);
            }
            let card = s
                .rows
                .iter()
                .find(|r| r.sec.id == row)
                .and_then(|r| r.assigned.get(&idx).cloned());
            (s.hover.clone(), card)
        };
        if let (Some(b), Some(c)) = (btn, card) {
            hover_card(&b, &c);
        }
    }

    /// Send a key code as if pressed (test hooks).
    #[cfg(any(debug_assertions, feature = "test-hooks"))]
    pub(crate) fn press(&self, code: u16) -> bool {
        Rows::key(&self.st, code)
    }

    /// Ids of the rows that currently have cards (test hooks).
    #[cfg(any(debug_assertions, feature = "test-hooks"))]
    pub(crate) fn active_rows(&self) -> Vec<String> {
        self.st
            .borrow()
            .rows
            .iter()
            .filter(|r| r.active)
            .map(|r| r.sec.id.clone())
            .collect()
    }
}

fn sup(v: &NSView) -> Option<Retained<NSView>> {
    // SAFETY: main thread; the superview is read at once.
    unsafe { v.superview() }
}

/// Put the Watch later button on a card and start its stills.
fn hover_card(btn: &NSButton, c: &NSView) {
    btn.removeFromSuperview();
    let w = c.frame().size.width;
    btn.sizeToFit();
    let bw = btn.frame().size.width.max(96.0);
    btn.setFrame(rect(w - bw - 10.0, 10.0, bw, 32.0));
    btn.setToolTip(Some(&NSString::from_str("Save to Watch later")));
    c.addSubview(btn);
    // The card's three stills flick over its picture once the pointer rests.
    crate::preview::leave();
    if let (Some(t), Some(id)) = (
        thumb(c),
        c.identifier()
            .and_then(|i| i.to_string().split_once('\t').map(|x| x.1.to_owned())),
    ) {
        crate::preview::rest_on(&t, &id);
    }
    if let Some(l) = btn.layer() {
        l.setOpacity(1.0);
        if !crate::startup::reduce_motion() {
            motion::animate(&l, "opacity", 0.0, 1.0, motion::POINT_SECS);
        }
    }
}

/// Scroll a row sideways to `x` with the motion curve (a cut under Reduce Motion).
fn glide(scroller: &NSScrollView, x: f64) {
    let clip = scroller.contentView();
    let to = NSPoint::new(x, 0.0);
    if crate::startup::reduce_motion() {
        clip.scrollToPoint(to);
        scroller.reflectScrolledClipView(&clip);
        return;
    }
    NSAnimationContext::beginGrouping();
    let ctx = NSAnimationContext::currentContext();
    ctx.setDuration(motion::CHANGE_SECS);
    ctx.setAllowsImplicitAnimation(true);
    clip.animator().setBoundsOrigin(to);
    NSAnimationContext::endGrouping();
    scroller.reflectScrolledClipView(&clip);
}

/// A row left the visible part of the page: every card goes back and its picture is
/// emptied. The row keeps its items and its sideways position.
fn release_row(r: &mut Row) {
    for (_, v) in r.assigned.drain() {
        v.removeFromSuperview();
        if let Some(t) = thumb(&v) {
            let key = t.identifier().map(|k| k.to_string());
            set_image(&t, None);
            t.setIdentifier(None);
            if let Some(k) = key {
                crate::with_app(|d| {
                    d.cancel_picture(&k);
                    d.drop_picture(&k);
                });
            }
        }
    }
    r.free.clear();
}

#[cfg(test)]
mod tests {
    #[test]
    fn up_and_down_over_a_row_go_to_the_page() {
        use super::sideways;
        assert_eq!(sideways(None, 0.0, -3.0), Some(false));
        assert_eq!(sideways(None, 4.0, 1.0), Some(true));
        assert_eq!(sideways(None, 0.0, 0.0), None, "not moved yet");
        // A wobble does not change the direction of a gesture.
        assert_eq!(sideways(Some(false), 9.0, 1.0), Some(false));
        assert_eq!(sideways(Some(true), 0.0, 5.0), Some(true));
    }
}
