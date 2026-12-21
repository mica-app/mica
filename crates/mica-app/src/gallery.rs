//! The theme gallery: a grid of small live swatches (a mini window drawn with plain layers
//! in the theme's own colours), grouped, searchable and keyboard-driven. Used by
//! Settings > Appearance (scrolling, lazily laid out: only the swatches in view exist and
//! they are reused on scroll) and by the Customize drawer (one swatch per group).

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ptr::NonNull;

use block2::RcBlock;
use mica_core::themes::{self, Theme};
use objc2::rc::{Retained, Weak};
use objc2::runtime::AnyObject;
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::*;
use objc2_foundation::*;
use objc2_quartz_core::{CALayer, CATransaction};

use crate::guard;
use crate::theme::{color, color_a, pal};
use crate::ui::{flip, label, pill_button, rect, text_button};

const GAP: f64 = 12.0;
const HEADER_H: f64 = 34.0;
const COMMUNITY: &str = "Community (base16)";
const FAMILIES: [&str; 6] = ["Blue", "Teal", "Green", "Yellow", "Orange", "Neutral"];

#[derive(Clone)]
enum Row {
    Header(String, f64),
    Cells(f64, usize, usize),
}

pub struct Ivars {
    cw: f64,
    sh: f64,
    full: bool,
    shown: RefCell<Vec<&'static Theme>>,
    rows: RefCell<Vec<Row>>,
    headers: RefCell<Vec<Retained<NSView>>>,
    live: RefCell<HashMap<usize, Retained<NSButton>>>,
    pool: RefCell<Vec<Retained<NSButton>>>,
    focus: Cell<usize>,
    query: RefCell<String>,
    cols: Cell<usize>,
    observer: RefCell<Option<Retained<objc2::runtime::ProtocolObject<dyn NSObjectProtocol>>>>,
}

impl Drop for Ivars {
    fn drop(&mut self) {
        if let Some(o) = self.observer.take() {
            // SAFETY: the token came from addObserverForName on the default centre.
            unsafe { NSNotificationCenter::defaultCenter().removeObserver(o.as_ref()) };
        }
    }
}

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[name = "MicaThemeGrid"]
    #[ivars = Ivars]
    pub struct Grid;

    impl Grid {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }

        #[unsafe(method(acceptsFirstResponder))]
        fn accepts_first_responder(&self) -> bool {
            true
        }

        #[unsafe(method(keyDown:))]
        fn key_down(&self, e: &NSEvent) {
            guard(|| self.key(e))
        }

        #[unsafe(method(pick:))]
        fn pick(&self, b: Option<&NSButton>) {
            guard(|| {
                let Some(b) = b else { return };
                self.ivars().focus.set(b.tag().max(0) as usize);
                if let Some(w) = self.window() {
                    w.makeFirstResponder(Some(self));
                }
                if let Some(id) = b.identifier() {
                    apply(&id.to_string());
                }
            })
        }

        #[unsafe(method(reset:))]
        fn reset(&self, _s: Option<&AnyObject>) {
            guard(reset_default)
        }

        #[unsafe(method(search:))]
        fn search(&self, f: Option<&NSSearchField>) {
            guard(|| {
                if let Some(f) = f {
                    *self.ivars().query.borrow_mut() = f.stringValue().to_string();
                    self.ivars().focus.set(0);
                    self.relayout();
                }
            })
        }
    }
);

thread_local! {
    static GRIDS: RefCell<Vec<Weak<Grid>>> = const { RefCell::new(Vec::new()) };
}

/// Apply a theme through the normal settings path; every open view repaints from the
/// settings change.
pub fn apply(id: &str) {
    let s = crate::state::settings();
    if let Some(id) = id.strip_prefix(mica_core::themestore::PRESET_PREFIX) {
        if let Some(f) = mica_core::themestore::installed(&s)
            .into_iter()
            .find(|f| f.id == id)
        {
            mica_core::themestore::apply(&s, &f);
            crate::customize::redraw_open();
        }
    } else if let Some(t) = themes::find(id) {
        themes::apply(&s, t);
        crate::customize::redraw_open();
    }
}

fn reset_default() {
    themes::reset(&crate::state::settings());
    crate::customize::redraw_open();
}

/// Repaint every open gallery in the current palette (after a theme change).
pub fn refresh_all() {
    GRIDS.with(|g| {
        g.borrow_mut().retain(|w| w.load().is_some());
        for w in g.borrow().iter().filter_map(Weak::load) {
            w.refresh();
        }
    });
}

fn current_id() -> String {
    let s = crate::state::settings();
    themes::current(&s).map_or_else(
        || {
            mica_core::themestore::applied_id(&s).map_or(String::new(), |id| {
                format!("{}{id}", mica_core::themestore::PRESET_PREFIX)
            })
        },
        |t| t.id.to_owned(),
    )
}

/// `MICA_TEST_GALLERY=text` starts the gallery filtered, for hidden screenshot runs.
fn test_query() -> String {
    #[cfg(any(debug_assertions, feature = "test-hooks"))]
    if let Ok(q) = std::env::var("MICA_TEST_GALLERY") {
        return q;
    }
    String::new()
}

fn new_grid(mtm: MainThreadMarker, cw: f64, sh: f64, full: bool) -> Retained<Grid> {
    let this = Grid::alloc(mtm).set_ivars(Ivars {
        cw,
        sh,
        full,
        shown: RefCell::new(Vec::new()),
        rows: RefCell::new(Vec::new()),
        headers: RefCell::new(Vec::new()),
        live: RefCell::new(HashMap::new()),
        pool: RefCell::new(Vec::new()),
        focus: Cell::new(0),
        query: RefCell::new(test_query()),
        cols: Cell::new(1),
        observer: RefCell::new(None),
    });
    let g: Retained<Grid> = unsafe { msg_send![super(this), init] };
    GRIDS.with(|l| l.borrow_mut().push(Weak::new(&g)));
    g
}

/// The Settings gallery: a search field above a scrolling, lazily laid-out grid, `w` by `h`.
pub fn build(mtm: MainThreadMarker, w: f64, h: f64) -> Retained<crate::ui::FlipView> {
    let p = pal();
    let root = flip(mtm, Some(p.soft), 12.0);
    root.setFrame(rect(0.0, 0.0, w, h));
    root.setAccessibilityLabel(Some(ns_string!("Themes")));
    let grid = new_grid(mtm, 112.0, 62.0, true);
    let field = NSSearchField::new(mtm);
    field.setFrame(rect(12.0, 12.0, w - 24.0, 28.0));
    field.setPlaceholderString(Some(ns_string!("Search themes")));
    field.setAccessibilityLabel(Some(ns_string!("Search themes")));
    // SAFETY: the grid outlives the field (it is in the same view tree).
    unsafe {
        field.setTarget(Some(grid.as_ref()));
        field.setAction(Some(sel!(search:)));
    }
    root.addSubview(&field);
    let scroll = NSScrollView::new(mtm);
    scroll.setFrame(rect(0.0, 48.0, w, h - 48.0));
    scroll.setHasVerticalScroller(true);
    scroll.setDrawsBackground(false);
    scroll.setAccessibilityLabel(Some(ns_string!("Theme list")));
    grid.setFrame(rect(0.0, 0.0, w - 16.0, 100.0));
    scroll.setDocumentView(Some(&grid));
    root.addSubview(&scroll);
    let clip = scroll.contentView();
    clip.setPostsBoundsChangedNotifications(true);
    let weak = Weak::new(&*grid);
    let block = RcBlock::new(move |_n: NonNull<NSNotification>| {
        if let Some(g) = weak.load() {
            guard(|| g.layout_visible());
        }
    });
    // SAFETY: the block runs on the main queue's thread (posting thread) and only touches
    // main-thread views through a weak reference.
    let token = unsafe {
        NSNotificationCenter::defaultCenter().addObserverForName_object_queue_usingBlock(
            Some(NSViewBoundsDidChangeNotification),
            Some(&clip),
            None,
            &block,
        )
    };
    *grid.ivars().observer.borrow_mut() = Some(token);
    grid.relayout();
    root
}

/// The drawer's strip: the first theme of each group, 4 across. Returns it and its height.
pub fn featured(mtm: MainThreadMarker, w: f64) -> (Retained<NSView>, f64) {
    let cw = (w - 3.0 * 10.0) / 4.0;
    let g = new_grid(mtm, cw, 42.0, false);
    let items: Vec<&'static Theme> = themes::GROUPS
        .iter()
        .filter_map(|n| themes::HAND.iter().find(|t| t.group == *n))
        .collect();
    let rows = items.len().div_ceil(4);
    let pitch = 42.0 + 28.0;
    let h = rows as f64 * pitch;
    g.setFrame(rect(0.0, 0.0, w, h));
    g.ivars().cols.set(4);
    *g.ivars().rows.borrow_mut() = (0..rows)
        .map(|r| Row::Cells(r as f64 * pitch, r * 4, ((r + 1) * 4).min(items.len())))
        .collect();
    *g.ivars().shown.borrow_mut() = items;
    g.layout_visible();
    (Retained::into_super(g), h)
}

impl Grid {
    fn pitch(&self) -> f64 {
        self.ivars().sh + 34.0
    }

    fn matches(t: &Theme, q: &str) -> bool {
        q.is_empty()
            || t.name.to_lowercase().contains(q)
            || t.group.to_lowercase().contains(q)
            || t.author.to_lowercase().contains(q)
    }

    /// Recompute the sections and the total height for the search text and width.
    fn relayout(&self) {
        let iv = self.ivars();
        let q = iv.query.borrow().trim().to_lowercase();
        let w = self.frame().size.width;
        let cols = (((w - 24.0 + GAP) / (iv.cw + GAP)).floor() as usize).max(1);
        iv.cols.set(cols);
        let mut shown: Vec<&'static Theme> = Vec::new();
        let mut rows = Vec::new();
        let mut y = 8.0;
        let mut first = true;
        let mut section = |title: String, items: Vec<&'static Theme>, sub: bool, pre: bool| {
            if items.is_empty() {
                return;
            }
            if pre {
                rows.push(Row::Header(COMMUNITY.to_owned(), y));
                y += HEADER_H;
            }
            rows.push(Row::Header(title, y));
            y += if sub { HEADER_H - 6.0 } else { HEADER_H };
            for chunk in items.chunks(cols) {
                rows.push(Row::Cells(y, shown.len(), shown.len() + chunk.len()));
                shown.extend_from_slice(chunk);
                y += self.pitch();
            }
        };
        let dark = pal().dark;
        let installed: Vec<&'static Theme> =
            mica_core::themestore::installed(&crate::state::settings())
                .iter()
                .map(|f| mica_core::themestore::as_theme(f, dark))
                .filter(|t| Self::matches(t, &q))
                .collect();
        section("Installed".to_owned(), installed, false, false);
        for g in themes::GROUPS {
            let items = themes::HAND
                .iter()
                .filter(|t| t.group == g && Self::matches(t, &q))
                .collect();
            section(g.to_owned(), items, false, false);
        }
        for mode in ["Dark", "Light"] {
            for fam in FAMILIES {
                let name = format!("{mode} / {fam}");
                let items: Vec<_> = themes::COMMUNITY
                    .iter()
                    .filter(|t| t.group == name && Self::matches(t, &q))
                    .collect();
                let pre = !items.is_empty() && std::mem::take(&mut first);
                section(name.replace(" / ", " · "), items, true, pre);
            }
        }
        if shown.is_empty() {
            rows.push(Row::Header("No themes match".to_owned(), y));
            y += HEADER_H;
        }
        let end = y + 8.0;
        *iv.shown.borrow_mut() = shown;
        *iv.rows.borrow_mut() = rows;
        self.rebuild_chrome(end);
        self.setFrameSize(NSSize::new(w, end + 120.0));
        self.layout_visible();
    }

    /// Headers (few labels), the reset button and the acknowledgement line.
    fn rebuild_chrome(&self, end: f64) {
        let iv = self.ivars();
        let mtm = self.mtm();
        let p = pal();
        for h in iv.headers.borrow_mut().drain(..) {
            h.removeFromSuperview();
        }
        let mut hs: Vec<Retained<NSView>> = Vec::new();
        for r in iv.rows.borrow().iter() {
            if let Row::Header(t, y) = r
                && !t.is_empty()
            {
                let strong = !t.contains('·');
                let l = label(
                    mtm,
                    t,
                    if strong { 13.0 } else { 12.0 },
                    strong,
                    if strong { p.ink } else { p.mute },
                );
                l.setFrame(rect(12.0, *y + 8.0, 300.0, 18.0));
                l.setAccessibilityRole(Some(unsafe { NSAccessibilityStaticTextRole }));
                self.addSubview(&l);
                hs.push(Retained::into_super(Retained::into_super(l)));
            }
        }
        let reset = pill_button(
            mtm,
            "Reset to default",
            Some(self.as_ref()),
            sel!(reset:),
            false,
        );
        reset.setFrame(rect(12.0, end, 160.0, 34.0));
        reset.setAccessibilityLabel(Some(ns_string!("Reset to the default theme")));
        self.addSubview(&reset);
        hs.push(Retained::into_super(Retained::into_super(reset)));
        let credit = label(
            mtm,
            "Community themes are base16 schemes from tinted-theming/schemes (MIT licence).",
            11.0,
            false,
            p.mute,
        );
        credit.setFrame(rect(12.0, end + 44.0, 460.0, 16.0));
        self.addSubview(&credit);
        hs.push(Retained::into_super(Retained::into_super(credit)));
        *iv.headers.borrow_mut() = hs;
        // Swatches follow the new rows: drop the live ones so they are placed again.
        let mut live = iv.live.borrow_mut();
        for (_, b) in live.drain() {
            b.removeFromSuperview();
            iv.pool.borrow_mut().push(b);
        }
    }

    fn pos_of(&self, idx: usize) -> Option<(f64, f64)> {
        let iv = self.ivars();
        iv.rows.borrow().iter().find_map(|r| match r {
            Row::Cells(y, a, b) if (*a..*b).contains(&idx) => {
                Some((12.0 + (idx - a) as f64 * (iv.cw + GAP), *y))
            }
            _ => None,
        })
    }

    /// Make the swatches that intersect the visible area, recycle the rest.
    fn layout_visible(&self) {
        let iv = self.ivars();
        let vis = self.visibleRect();
        let (y0, y1) = (vis.origin.y - 120.0, vis.origin.y + vis.size.height + 120.0);
        let mut want: Vec<usize> = Vec::new();
        for r in iv.rows.borrow().iter() {
            if let Row::Cells(y, a, b) = r
                && *y + self.pitch() >= y0
                && *y <= y1
            {
                want.extend(*a..*b);
            }
        }
        CATransaction::begin();
        CATransaction::setDisableActions(true);
        let stale: Vec<usize> = iv
            .live
            .borrow()
            .keys()
            .copied()
            .filter(|k| !want.contains(k))
            .collect();
        for k in stale {
            if let Some(b) = iv.live.borrow_mut().remove(&k) {
                b.removeFromSuperview();
                iv.pool.borrow_mut().push(b);
            }
        }
        let cur = current_id();
        for i in want {
            let Some(t) = iv.shown.borrow().get(i).copied() else {
                continue;
            };
            let Some((x, y)) = self.pos_of(i) else {
                continue;
            };
            let existing = iv.live.borrow().get(&i).cloned();
            let b = existing.unwrap_or_else(|| {
                let b = iv
                    .pool
                    .borrow_mut()
                    .pop()
                    .unwrap_or_else(|| self.make_cell());
                self.addSubview(&b);
                iv.live.borrow_mut().insert(i, b.clone());
                b
            });
            b.setFrame(rect(x, y, iv.cw, self.pitch() - 6.0));
            self.configure(&b, t, i, &cur);
        }
        CATransaction::commit();
    }

    fn refresh(&self) {
        let iv = self.ivars();
        if iv.full {
            // Installed themes may have come or gone.
            self.relayout();
        }
        let p = pal();
        let cur = current_id();
        for (i, b) in iv.live.borrow().iter() {
            if let Some(t) = iv.shown.borrow().get(*i).copied() {
                self.configure(b, t, *i, &cur);
            }
        }
        for h in iv.headers.borrow().iter() {
            if let Some(l) = h.downcast_ref::<NSTextField>() {
                let strong = l.stringValue().to_string().contains('·');
                l.setTextColor(Some(&color(if strong { p.mute } else { p.ink })));
            }
        }
        // SAFETY: read-only walk up the view tree on the main thread.
        let root = unsafe {
            self.superview()
                .and_then(|v| v.superview())
                .and_then(|v| v.superview())
        };
        if let Some(r) = root
            && let Some(l) = r.layer()
        {
            l.setBackgroundColor(Some(&color(p.soft).CGColor()));
        }
    }

    fn make_cell(&self) -> Retained<NSButton> {
        let iv = self.ivars();
        let mtm = self.mtm();
        let b = text_button(mtm, "", Some(self.as_ref()), sel!(pick:));
        b.setWantsLayer(true);
        let sw = flip(mtm, None, 8.0);
        sw.setFrame(rect(0.0, 0.0, iv.cw, iv.sh));
        sw.setWantsLayer(true);
        if let Some(l) = sw.layer() {
            l.setBorderWidth(1.0);
            for _ in 0..8 {
                l.addSublayer(&CALayer::new());
            }
        }
        b.addSubview(&sw);
        let name = label(mtm, "", if iv.full { 12.0 } else { 11.0 }, false, pal().ink);
        name.setFrame(rect(2.0, iv.sh + 6.0, iv.cw - 4.0, 16.0));
        b.addSubview(&name);
        let tick = label(mtm, "✓", 11.0, true, pal().on_acc);
        tick.setAlignment(NSTextAlignment::Center);
        tick.setWantsLayer(true);
        if let Some(l) = tick.layer() {
            l.setCornerRadius(9.0);
        }
        tick.setFrame(rect(iv.cw - 24.0, 6.0, 18.0, 18.0));
        b.addSubview(&tick);
        b
    }

    fn configure(&self, b: &NSButton, t: &Theme, idx: usize, cur: &str) {
        let iv = self.ivars();
        let p = pal();
        let on = t.id == cur;
        let focused = idx == iv.focus.get()
            && self.window().is_some_and(|w| {
                w.firstResponder().is_some_and(|r| {
                    std::ptr::eq(&*r as *const _ as *const u8, self as *const _ as *const u8)
                })
            });
        b.setTag(idx as isize);
        b.setIdentifier(Some(&NSString::from_str(t.id)));
        let mut tip = t.name.to_owned();
        if !t.author.is_empty() {
            tip = format!("{tip}, by {}", t.author);
        }
        b.setToolTip(Some(&NSString::from_str(&tip)));
        b.setAccessibilityLabel(Some(&NSString::from_str(&format!(
            "{}, {} theme{}",
            t.name,
            t.group.replace(" / ", ", "),
            if on { ", selected" } else { "" }
        ))));
        b.setAccessibilityRole(Some(unsafe { NSAccessibilityRadioButtonRole }));
        if let Some(l) = b.layer() {
            l.setCornerRadius(10.0);
            l.setBorderWidth(if focused { 2.0 } else { 0.0 });
            l.setBorderColor(Some(&color(p.ink).CGColor()));
        }
        let subs = b.subviews();
        let (cw, sh) = (iv.cw, iv.sh);
        if let Some(sw) = subs.iter().next()
            && let Some(l) = sw.layer()
        {
            l.setBackgroundColor(Some(&color(t.bg).CGColor()));
            // SAFETY: a CGImage (or none) is valid layer contents.
            unsafe {
                l.setContents(
                    (t.grad != [0; 3])
                        .then(|| crate::background::gradient_image(t.grad))
                        .flatten()
                        .as_deref()
                        .map(|i| &*(i as *const _ as *const objc2::runtime::AnyObject)),
                );
                l.setMagnificationFilter(objc2_quartz_core::kCAFilterLinear);
            }
            l.setBorderColor(Some(&color(if on { t.acc } else { t.line }).CGColor()));
            l.setBorderWidth(if on { 2.0 } else { 1.0 });
            // SAFETY: read-only access to the layer tree on the main thread.
            let layers = unsafe { l.sublayers() }
                .map(|s| s.to_vec())
                .unwrap_or_default();
            let side = cw * 0.24;
            let cw1 = (cw - side - 24.0) / 2.0;
            let parts: [(CGRectArg, u32, f64); 8] = [
                ((0.0, 0.0, side, sh), t.soft, 1.0),
                ((7.0, 9.0, side - 14.0, 5.0), t.acc, 1.0),
                ((side + 8.0, 9.0, cw1, sh - 18.0), t.soft, 1.0),
                (
                    (side + 11.0, 12.0, cw1 - 6.0, (sh - 18.0) * 0.5),
                    t.line,
                    1.0,
                ),
                (
                    (side + 11.0, 12.0 + (sh - 18.0) * 0.5 + 6.0, cw1 * 0.6, 3.0),
                    t.ink,
                    0.7,
                ),
                ((side + 16.0 + cw1, 9.0, cw1, sh - 18.0), t.soft, 1.0),
                (
                    (side + 19.0 + cw1, 12.0, cw1 - 6.0, (sh - 18.0) * 0.5),
                    t.line,
                    1.0,
                ),
                (
                    (
                        side + 19.0 + cw1,
                        12.0 + (sh - 18.0) * 0.5 + 6.0,
                        cw1 * 0.6,
                        4.0,
                    ),
                    t.acc,
                    1.0,
                ),
            ];
            for (layer, ((x, y, w, h), c, a)) in layers.iter().zip(parts) {
                layer.setFrame(rect(x, y, w, h));
                layer.setBackgroundColor(Some(&color_a(c, a).CGColor()));
                layer.setCornerRadius(2.0);
            }
        }
        for v in subs.iter() {
            if let Some(f) = v.downcast_ref::<NSTextField>() {
                if f.stringValue().to_string() == "✓" {
                    f.setHidden(!on);
                    f.setTextColor(Some(&color(t.on_acc)));
                    if let Some(l) = f.layer() {
                        l.setBackgroundColor(Some(&color(t.acc).CGColor()));
                    }
                } else {
                    f.setStringValue(&NSString::from_str(t.name));
                    f.setTextColor(Some(&color(p.ink)));
                }
            }
        }
    }

    fn key(&self, e: &NSEvent) {
        let iv = self.ivars();
        let n = iv.shown.borrow().len();
        if n == 0 {
            return;
        }
        let cols = iv.cols.get() as isize;
        let f = iv.focus.get().min(n - 1) as isize;
        let to = match e.keyCode() {
            123 => f - 1,
            124 => f + 1,
            125 => f + cols,
            126 => f - cols,
            36 | 76 | 49 => {
                if let Some(t) = iv.shown.borrow().get(f as usize) {
                    apply(t.id);
                }
                return;
            }
            _ => return,
        };
        let to = to.clamp(0, n as isize - 1) as usize;
        iv.focus.set(to);
        if let Some((x, y)) = self.pos_of(to) {
            self.scrollRectToVisible(rect(x, y - 8.0, iv.cw, self.pitch() + 8.0));
        }
        self.layout_visible();
        self.refresh();
        if let Some(b) = iv.live.borrow().get(&to) {
            b.setAccessibilityFocused(true);
        }
    }
}

type CGRectArg = (f64, f64, f64, f64);
