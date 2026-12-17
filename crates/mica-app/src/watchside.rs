//! The video page's right column: Up next and Chapters as tabs, a refresh button, its own
//! scroll area. It stays in view while the page scrolls, and when the video has scrolled
//! away the same player moves to its top (never a second player).

use std::cell::RefCell;

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{AnyThread, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::*;
use objc2_foundation::*;

use crate::guard;
use crate::theme::*;
use crate::ui::{FlipView, attributed, flip, pill_button, rect, text_button};

pub(crate) const SIDE_W: f64 = 352.0;
const TABS_H: f64 = 36.0;
const CHAPTER_H: f64 = 32.0;

struct Side {
    root: Retained<FlipView>,
    tabs: [Retained<NSButton>; 2],
    refresh: Retained<NSButton>,
    scroll: Retained<NSScrollView>,
    doc: Retained<FlipView>,
    rows: Vec<Retained<FlipView>>,
    /// One rounded highlight per row, shown while the pointer is on it.
    hover: Vec<Retained<objc2_quartz_core::CALayer>>,
    hot: Option<usize>,
    chapters: Vec<Retained<NSButton>>,
    /// 0 Up next, 1 Chapters.
    tab: usize,
    /// The player's host while it sits at the top of this column.
    docked: Option<Retained<NSView>>,
    /// The click-through that scrolls back up to the video.
    to_video: Retained<NSButton>,
    _target: Retained<SideTarget>,
    size: (f64, f64),
    /// Placeholder rows while the page loads.
    skel: Option<Retained<NSView>>,
}

thread_local!(static SIDE: RefCell<Option<Side>> = const { RefCell::new(None) });

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "MicaWatchSide"]
    struct SideTarget;

    unsafe impl NSObjectProtocol for SideTarget {}

    impl SideTarget {
        #[unsafe(method(tabNext:))]
        fn tab_next(&self, _s: Option<&AnyObject>) {
            guard(|| pick(0))
        }

        #[unsafe(method(tabChapters:))]
        fn tab_chapters(&self, _s: Option<&AnyObject>) {
            guard(|| pick(1))
        }

        #[unsafe(method(refreshNext:))]
        fn refresh_next(&self, _s: Option<&AnyObject>) {
            guard(|| crate::with_app(|d| d.refresh_up_next()))
        }

        #[unsafe(method(toVideo:))]
        fn to_video(&self, _s: Option<&AnyObject>) {
            guard(|| crate::with_app(|d| d.scroll_watch_top()))
        }

        #[unsafe(method(chapter:))]
        fn chapter(&self, s: Option<&NSButton>) {
            guard(|| {
                let secs = s
                    .and_then(|b| b.identifier())
                    .and_then(|i| i.to_string().parse::<f64>().ok());
                if let Some(t) = secs {
                    crate::playback::seek_to(t);
                }
            })
        }
    }
);

fn pick(tab: usize) {
    SIDE.with_borrow_mut(|s| {
        if let Some(s) = s {
            s.tab = tab;
            show_tab(s);
        }
    });
}

fn show_tab(s: &mut Side) {
    for (i, b) in s.tabs.iter().enumerate() {
        let on = i == s.tab;
        let t = if i == 0 { "Up next" } else { "Chapters" };
        b.setAttributedTitle(&attributed(
            t,
            14.0,
            true,
            if on { pal().bg } else { pal().ink },
        ));
        if let Some(l) = b.layer() {
            l.setBackgroundColor(Some(
                &color(if on { pal().ink } else { pal().soft }).CGColor(),
            ));
        }
    }
    s.refresh.setHidden(s.tab != 0);
    for r in &s.rows {
        r.setHidden(s.tab != 0);
    }
    for c in &s.chapters {
        c.setHidden(s.tab != 1);
    }
    layout_rows(s);
    s.scroll.contentView().scrollToPoint(NSPoint::new(0.0, 0.0));
    s.scroll.reflectScrolledClipView(&s.scroll.contentView());
}

fn layout_rows(s: &Side) {
    let w = s.size.0;
    let mut y = 0.0;
    if s.tab == 0 {
        for r in &s.rows {
            let h = crate::watch::layout_up_next_row(r, w - 16.0);
            r.setFrame(rect(8.0, y + 6.0, w - 16.0, h));
            y += h + 12.0;
        }
    } else {
        for c in &s.chapters {
            c.setFrame(rect(0.0, y, w, CHAPTER_H));
            y += CHAPTER_H;
        }
    }
    if s.skel.is_some() {
        y = y.max(8.0 * LOADING_STRIDE);
    }
    s.doc.setFrame(rect(0.0, 0.0, w, y.max(1.0)));
}

/// Make the column for a page. `rows` are Up next rows, `chapters` (start, title).
pub(crate) fn build(
    mtm: MainThreadMarker,
    rows: Vec<Retained<FlipView>>,
    chapters: &[(u64, String)],
) {
    clear();
    // SAFETY: `init` on a freshly allocated object.
    let target: Retained<SideTarget> = unsafe { msg_send![SideTarget::alloc(mtm), init] };
    let t: &AnyObject = &target;
    let root = flip(mtm, None, 0.0);
    let t0 = pill_button(mtm, "Up next", Some(t), sel!(tabNext:), false);
    let t1 = pill_button(mtm, "Chapters", Some(t), sel!(tabChapters:), false);
    t1.setHidden(chapters.is_empty());
    let refresh = crate::playicons::button(
        mtm,
        crate::playicons::REFRESH,
        "Show other videos",
        Some(t),
        sel!(refreshNext:),
        pal().ink,
    );
    let scroll = NSScrollView::new(mtm);
    scroll.setHasVerticalScroller(true);
    scroll.setDrawsBackground(false);
    scroll.setAutohidesScrollers(true);
    scroll.setBorderType(NSBorderType::NoBorder);
    let doc = flip(mtm, None, 0.0);
    scroll.setDocumentView(Some(&doc));
    let to_video = text_button(mtm, "", Some(t), sel!(toVideo:));
    to_video.setTransparent(true);
    to_video.setHidden(true);
    to_video.setAccessibilityLabel(Some(&NSString::from_str("Back to the video")));
    for r in &rows {
        doc.addSubview(r);
    }
    let chapter_rows = chapter_buttons(mtm, t, &doc, chapters);
    for v in [&*t0 as &NSView, &t1, &refresh, &scroll, &to_video] {
        root.addSubview(v);
    }
    let mut side = Side {
        root,
        tabs: [t0, t1],
        refresh,
        scroll,
        doc,
        hover: Vec::new(),
        hot: None,
        rows,
        chapters: chapter_rows,
        tab: 0,
        docked: None,
        to_video,
        _target: target,
        size: (SIDE_W, 400.0),
        skel: None,
    };
    side.hover = side.rows.iter().map(hover_layer).collect();
    show_tab(&mut side);
    SIDE.with_borrow_mut(|s| *s = Some(side));
}

fn chapter_buttons(
    mtm: MainThreadMarker,
    t: &AnyObject,
    doc: &FlipView,
    chapters: &[(u64, String)],
) -> Vec<Retained<NSButton>> {
    chapters
        .iter()
        .map(|(start, title)| {
            let b = text_button(mtm, "", Some(t), sel!(chapter:));
            b.setAlignment(NSTextAlignment::Left);
            b.setIdentifier(Some(&NSString::from_str(&start.to_string())));
            let m = NSMutableAttributedString::initWithAttributedString(
                NSMutableAttributedString::alloc(),
                &attributed(
                    &format!("{}  {title}", crate::watch::clock(*start)),
                    14.0,
                    false,
                    pal().ink,
                ),
            );
            // SAFETY: the range is the timestamp, which starts the string.
            unsafe {
                m.addAttribute_value_range(
                    NSForegroundColorAttributeName,
                    &color(pal().acc),
                    NSRange::new(0, crate::watch::clock(*start).encode_utf16().count()),
                );
            }
            b.setAttributedTitle(&m);
            b.setHidden(true);
            doc.addSubview(&b);
            b
        })
        .collect()
}

/// Placeholder Up next rows until the page's own arrive.
pub(crate) fn set_loading() {
    SIDE.with_borrow_mut(|s| {
        let Some(s) = s else { return };
        let Some(mtm) = MainThreadMarker::new() else {
            return;
        };
        let (outer, inner) = crate::ui::skeleton::ghost_pair(mtm);
        for i in 0..8 {
            let y = f64::from(i) * LOADING_STRIDE + 6.0;
            for (x, yy, w, h, r) in [
                (8.0, y, 156.0, 88.0, 8.0),
                (176.0, y + 4.0, SIDE_W - 200.0, 14.0, 4.0),
                (176.0, y + 26.0, (SIDE_W - 200.0) * 0.7, 14.0, 4.0),
                (176.0, y + 52.0, (SIDE_W - 200.0) * 0.4, 12.0, 4.0),
            ] {
                let b = crate::ui::skeleton::shape(mtm, r);
                b.setFrame(rect(x, yy, w, h));
                inner.addSubview(&b);
            }
        }
        outer.setFrame(rect(0.0, 0.0, SIDE_W, 8.0 * LOADING_STRIDE));
        inner.setFrame(outer.bounds());
        s.doc.addSubview(&outer);
        s.skel = Some(outer);
        layout_rows(s);
    });
}

const LOADING_STRIDE: f64 = 100.0;

/// The refresh button: placeholders take the rows' place in the same frame. False while a
/// refresh is already under way.
pub(crate) fn start_refresh() -> bool {
    let idle = SIDE.with_borrow(|s| {
        let Some(s) = s.as_ref().filter(|s| s.skel.is_none()) else {
            return false;
        };
        for r in &s.rows {
            r.setHidden(true);
        }
        s.scroll.contentView().scrollToPoint(NSPoint::new(0.0, 0.0));
        true
    });
    if idle {
        set_loading();
    }
    idle
}

/// The placeholders go; without new rows the old ones come back.
pub(crate) fn end_refresh() {
    let skel = SIDE.with_borrow_mut(|s| {
        let s = s.as_mut()?;
        for r in &s.rows {
            r.setHidden(s.tab != 0);
        }
        s.skel.take()
    });
    if let Some(v) = skel {
        crate::ui::remove_after_fade(v);
    }
}

/// The page's own Up next rows and chapters replace the placeholders, which fade away.
pub(crate) fn fill(rows: Vec<Retained<FlipView>>, chapters: &[(u64, String)]) {
    if let Some(old) = SIDE.with_borrow_mut(|s| s.as_mut().and_then(|s| s.skel.take())) {
        crate::ui::remove_after_fade(old);
    }
    set_rows(rows);
    SIDE.with_borrow_mut(|s| {
        let Some(s) = s else { return };
        let t: &AnyObject = &s._target;
        let Some(mtm) = MainThreadMarker::new() else {
            return;
        };
        for c in s.chapters.drain(..) {
            c.removeFromSuperview();
        }
        s.chapters = chapter_buttons(mtm, t, &s.doc, chapters);
        s.tabs[1].setHidden(chapters.is_empty());
        show_tab(s);
    });
}

pub(crate) fn clear() {
    if let Some(s) = SIDE.with_borrow_mut(Option::take) {
        s.root.removeFromSuperview();
    }
}

/// Put the column into `parent` (the window in two columns, the page under it otherwise).
pub(crate) fn attach(parent: &NSView) {
    SIDE.with_borrow(|s| {
        if let Some(s) = s
            // SAFETY: property read on the main thread.
            && unsafe { s.root.superview() }.is_none_or(|p| &*p != parent)
        {
            parent.addSubview(&s.root);
        }
    });
}

pub(crate) fn is_docked() -> bool {
    SIDE.with_borrow(|s| s.as_ref().is_some_and(|s| s.docked.is_some()))
}

/// Size and place the column; a docked player takes the top.
pub(crate) fn layout(frame: NSRect) {
    SIDE.with_borrow_mut(|s| {
        let Some(s) = s else { return };
        let (w, h) = (frame.size.width, frame.size.height);
        s.root.setFrame(frame);
        s.size = (w, h);
        let mut y = 12.0;
        if let Some(host) = &s.docked {
            let dh = (w * 9.0 / 16.0).round() + crate::playback::STRIP_H;
            host.setFrame(rect(0.0, 0.0, w, dh));
            s.to_video
                .setFrame(rect(0.0, 0.0, w, dh - crate::playback::STRIP_H));
            y = dh + 10.0;
        }
        let tw = [("Up next", 0), ("Chapters", 1)]
            .map(|(t, _)| attributed(t, 14.0, true, pal().ink).size().width.ceil() + 32.0);
        s.tabs[0].setFrame(rect(0.0, y, tw[0], TABS_H));
        s.tabs[1].setFrame(rect(tw[0] + 8.0, y, tw[1], TABS_H));
        let rw = attributed("Refresh", 14.0, true, pal().ink)
            .size()
            .width
            .ceil()
            + 32.0;
        s.refresh.setFrame(rect(w - rw, y, rw, TABS_H));
        s.scroll.setFrame(rect(
            0.0,
            y + TABS_H + 10.0,
            w,
            (h - y - TABS_H - 10.0).max(0.0),
        ));
        layout_rows(s);
    });
}

/// The player's host moves to the top of the column.
pub(crate) fn dock(host: &NSView) {
    SIDE.with_borrow_mut(|s| {
        let Some(s) = s else { return };
        host.removeFromSuperview();
        s.root.addSubview_positioned_relativeTo(
            host,
            NSWindowOrderingMode::Below,
            Some(&s.to_video),
        );
        s.docked = Some(objc2::rc::Retained::from(host));
        s.to_video.setHidden(false);
    });
}

/// After full screen a docked player goes back under the click area over it.
pub(crate) fn host_back(host: &NSView) {
    SIDE.with_borrow(|s| {
        if let Some(s) = s
            && s.docked.is_some()
        {
            host.removeFromSuperview();
            s.root.addSubview_positioned_relativeTo(
                host,
                NSWindowOrderingMode::Below,
                Some(&s.to_video),
            );
        }
    });
}

/// Take the host back; the caller puts it in the page.
pub(crate) fn undock() -> Option<Retained<NSView>> {
    SIDE.with_borrow_mut(|s| {
        let s = s.as_mut()?;
        s.to_video.setHidden(true);
        let host = s.docked.take()?;
        host.removeFromSuperview();
        Some(host)
    })
}

/// Swap in new Up next rows; they fade in.
pub(crate) fn set_rows(rows: Vec<Retained<FlipView>>) {
    SIDE.with_borrow_mut(|s| {
        let Some(s) = s else { return };
        for r in s.rows.drain(..) {
            r.removeFromSuperview();
        }
        for r in &rows {
            s.doc.addSubview(r);
            r.setHidden(s.tab != 0);
            r.setWantsLayer(true);
            if let Some(l) = r.layer() {
                l.setOpacity(0.0);
            }
        }
        s.rows = rows;
        s.hover = s.rows.iter().map(hover_layer).collect();
        s.hot = None;
        layout_rows(s);
        s.scroll.contentView().scrollToPoint(NSPoint::new(0.0, 0.0));
        for r in &s.rows {
            crate::keyhud::set_opacity(r, 1.0);
        }
    });
}

/// More Up next rows after the first ones (built a few per turn of the main loop).
pub(crate) fn append_rows(rows: Vec<Retained<FlipView>>) {
    SIDE.with_borrow_mut(|s| {
        let Some(s) = s else { return };
        for r in &rows {
            s.doc.addSubview(r);
            r.setHidden(s.tab != 0);
            s.hover.push(hover_layer(r));
        }
        s.rows.extend(rows);
        layout_rows(s);
    });
}

/// The rounded highlight behind an Up next row, under its views.
fn hover_layer(row: &Retained<FlipView>) -> Retained<objc2_quartz_core::CALayer> {
    row.setWantsLayer(true);
    let l = objc2_quartz_core::CALayer::layer();
    l.setBackgroundColor(Some(&color(pal().hov).CGColor()));
    l.setCornerRadius(16.0);
    l.setOpacity(0.0);
    if let Some(root) = row.layer() {
        root.insertSublayer_atIndex(&l, 0);
    }
    l
}

/// Pointer moved: highlight the Up next row under it.
pub(crate) fn moved(e: &NSEvent) {
    SIDE.with_borrow_mut(|s| {
        let Some(s) = s else { return };
        let mut now = None;
        if s.tab == 0 && s.root.window().is_some() {
            let p = s.doc.convertPoint_fromView(e.locationInWindow(), None);
            let vis = s.scroll.documentVisibleRect();
            let inside = p.x >= vis.origin.x
                && p.x <= vis.origin.x + vis.size.width
                && p.y >= vis.origin.y
                && p.y <= vis.origin.y + vis.size.height;
            if inside {
                now = s.rows.iter().position(|r| {
                    let f = r.frame();
                    p.y >= f.origin.y - 6.0 && p.y <= f.origin.y + f.size.height + 6.0
                });
            }
        }
        if now == s.hot {
            return;
        }
        if let Some(i) = s.hot
            && let Some(l) = s.hover.get(i)
        {
            crate::keyhud::fade_layer(l, 0.0, 0.14);
        }
        if let Some(i) = now
            && let (Some(l), Some(r)) = (s.hover.get(i), s.rows.get(i))
        {
            let f = r.bounds();
            objc2_quartz_core::CATransaction::begin();
            objc2_quartz_core::CATransaction::setDisableActions(true);
            l.setFrame(rect(-8.0, -6.0, f.size.width + 16.0, f.size.height + 12.0));
            objc2_quartz_core::CATransaction::commit();
            crate::keyhud::fade_layer(l, 1.0, 0.14);
        }
        s.hot = now;
    });
}

/// The column's own scroll view, for the scroll bar reveal.
pub(crate) fn scroll_view() -> Option<Retained<NSScrollView>> {
    SIDE.with_borrow(|s| s.as_ref().map(|s| s.scroll.clone()))
}
