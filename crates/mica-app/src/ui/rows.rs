//! Home's rows: sideways-scrolling sections stacked in one vertical scroll view.
//!
//! The plan's own recycled pool (the compositional-layout trial was not made: orthogonal
//! scrolling sections are not supported by AppKit's collection view on macOS as far as
//! documented, unverified here). Each row is a horizontal scroll view whose document is
//! as wide as all its cards, but only the cards within one screen width either side of
//! the visible part exist; the rest are recycled. Views take item lists and never fetch.

// shortcut: part D wires the callbacks; remove this allow when it has.
#![allow(dead_code)]

use super::*;
use objc2_app_kit::NSClickGestureRecognizer;
use objc2_quartz_core::{
    CABasicAnimation, CAMediaTiming, CAMediaTimingFunction, kCAMediaTimingFunctionEaseOut,
};
use std::cell::RefCell;

const HEAD_H: f64 = 44.0;
const ROW_GAP: f64 = 28.0;
/// Wide card width and Short card width in points (design page).
const WIDE_W: f64 = 300.0;
const SHORT_CARD_W: f64 = 150.0;
const POOL_KEEP: usize = 6;
const SLIDE_SECS: f64 = 0.22;

type Callback = Rc<dyn Fn(&str)>;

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

struct ScrollIvars(RefCell<Option<Rc<dyn Fn()>>>);

define_class!(
    /// A row's horizontal scroller: tells the pool whenever the visible part moves.
    #[unsafe(super(NSScrollView))]
    #[thread_kind = MainThreadOnly]
    #[name = "MicaRowScroll"]
    #[ivars = ScrollIvars]
    struct RowScroll;

    impl RowScroll {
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
}

#[derive(Default)]
struct Callbacks {
    open: Option<Callback>,
    heading: Option<Callback>,
    more: Option<Callback>,
}

struct State {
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
    let Some(l) = v.layer() else { return };
    let a = CABasicAnimation::animationWithKeyPath(Some(&NSString::from_str(key_path)));
    // SAFETY: plain numbers for a numeric key path.
    unsafe {
        a.setFromValue(Some(&NSNumber::new_f64(from)));
        a.setToValue(Some(&NSNumber::new_f64(to)));
    }
    a.setDuration(SLIDE_SECS);
    a.setTimingFunction(Some(&CAMediaTimingFunction::functionWithName(
        // SAFETY: framework constant, only read.
        unsafe { kCAMediaTimingFunctionEaseOut },
    )));
    l.addAnimation_forKey(&a, Some(&NSString::from_str(key_path)));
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
    let w = if short { SHORT_CARD_W } else { WIDE_W };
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
        let scroll = NSScrollView::new(mtm);
        scroll.setHasVerticalScroller(true);
        scroll.setDrawsBackground(false);
        scroll.setAutohidesScrollers(true);
        let doc = flip(mtm, None, 0.0);
        backed(&scroll, &doc);
        scroll.setDocumentView(Some(&doc));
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
                    clip.scrollToPoint(NSPoint::new(x, 0.0));
                    r.scroller.reflectScrolledClipView(&clip);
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
        for (i, sec) in sections.into_iter().enumerate() {
            let row = self.build_row(i, sec);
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
        Rows::refresh_row(&self.st, id, animate && !crate::startup::reduce_motion());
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
            let a = RowScroll::alloc(mtm).set_ivars(ScrollIvars(RefCell::new(None)));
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
                Rows::refresh_row(&st, &id, false);
            }
        }));
        let target: &AnyObject = &self.target;
        let head = text_button(mtm, &sec.title, Some(target), sel!(heading:));
        head.setAttributedTitle(&attributed(&sec.title, 20.0, true, pal().ink));
        head.setTag(i as NSInteger);
        head.setAlignment(NSTextAlignment::Left);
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
        }
    }

    /// Position everything for a content width, then fill the visible cards.
    pub(crate) fn layout(&self, width: f64) {
        let ids: Vec<String>;
        {
            let mut s = self.st.borrow_mut();
            s.width = width;
            let mut y = s.header_h + 8.0;
            for r in s.rows.iter() {
                let n = r.sec.items.len() as f64;
                let doc_w = PAD * 2.0 + n * (r.card_w + GAP_X) - GAP_X;
                let avail = (width - PAD * 2.0 - 80.0).max(80.0);
                if let Some(a) = &r.sec.accessory {
                    let tw = r.head.attributedTitle().size().width.ceil() + 28.0;
                    r.head.setFrame(rect(PAD, y, tw.min(avail), 32.0));
                    let sz = a.fittingSize();
                    let aw = if sz.width > 1.0 {
                        sz.width
                    } else {
                        a.frame().size.width
                    };
                    a.setFrame(rect(PAD + tw + 12.0, y, aw, 32.0));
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
            ids = s.rows.iter().map(|r| r.sec.id.clone()).collect();
        }
        for id in ids {
            Rows::refresh_row(&self.st, &id, false);
        }
    }

    /// Create the cards that should be visible and recycle those that should not.
    fn refresh_row(st: &Rc<RefCell<State>>, id: &str, fade: bool) {
        let mut need_more = None;
        {
            // Busy means a layout is moving views; it refreshes every row when it ends.
            let Ok(mut s) = st.try_borrow_mut() else {
                return;
            };
            let more = s.cb.more.clone();
            let target = s.target.clone();
            let Some(r) = s.rows.iter_mut().find(|r| r.sec.id == id) else {
                return;
            };
            let b = r.scroller.contentView().bounds();
            let step = r.card_w + GAP_X;
            let (x0, vw) = (b.origin.x, b.size.width.max(step));
            let n = r.sec.items.len();
            // One screen width either side of what is shown (plan, done-means target 6).
            let first = (((x0 - vw - PAD) / step).floor().max(0.0)) as usize;
            let last = ((((x0 + 2.0 * vw - PAD) / step).ceil().max(0.0)) as usize).min(n);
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
                        set_image(&t, None);
                        t.setIdentifier(None);
                    }
                    r.free.push(v);
                }
            }
            r.free.truncate(POOL_KEEP);
            let mtm = MainThreadMarker::new();
            for i in first..last {
                if r.assigned.contains_key(&i) {
                    continue;
                }
                let Some(mtm) = mtm else { return };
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
    }
}
