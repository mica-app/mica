//! SponsorBlock during playback (plan §6): segments for the playing video, skipping, the
//! "Skipped" notice with Undo and coloured marks on the seek bar. Fetches only while the
//! "Skip sponsor segments" setting is on. `playback.rs` calls `begin`, `tick`, `layout`
//! and `end`; everything runs on the main thread except the fetch.

use std::cell::RefCell;

use mica_core::addons::{self, Category, Segment, Skip, Skipper};
use mica_core::settings::{
    SegInteraction, SegIntro, SegOffTopic, SegOutro, SegSelfPromo, SegSponsor, SegmentAction,
    SponsorSkip,
};
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::*;
use objc2_foundation::*;
use objc2_quartz_core::CALayer;

use crate::state;
use crate::theme::*;
use crate::ui::{attributed, label, pill_button, rect};

const SIX_HOURS_MS: i64 = 6 * 3600 * 1000;
/// The notice stays for 12 ticks (6 s).
const NOTICE_TICKS: u32 = 12;

define_class!(
    /// The coloured marks over the seek bar; clicks go through to the slider.
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[name = "MicaSegmentMarks"]
    struct Marks;

    impl Marks {
        #[unsafe(method(hitTest:))]
        fn hit_test(&self, _p: NSPoint) -> *mut NSView {
            std::ptr::null_mut()
        }
    }
);

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "MicaSkipUndoTarget"]
    struct UndoTarget;

    unsafe impl NSObjectProtocol for UndoTarget {}

    impl UndoTarget {
        #[unsafe(method(undoSkip:))]
        fn undo_skip(&self, _s: Option<&AnyObject>) {
            crate::guard(undo);
        }
    }
);

struct Notice {
    view: Retained<NSView>,
    text: Retained<NSTextField>,
    left: u32,
}

type MarkBars = (Option<Retained<Marks>>, Vec<(Retained<CALayer>, f64, f64)>);

struct State {
    id: String,
    segments: Vec<Segment>,
    duration: f64,
    skipper: Option<Skipper>,
    marks: Option<Retained<Marks>>,
    bars: Vec<(Retained<CALayer>, f64, f64)>,
    notice: Option<Notice>,
    target: Option<Retained<UndoTarget>>,
    seek: NSRect,
    bar_top: f64,
}

thread_local!(static STATE: RefCell<Option<State>> = const { RefCell::new(None) });

fn action(c: Category) -> SegmentAction {
    match c {
        Category::Sponsor => state::get::<SegSponsor>(),
        Category::SelfPromo => state::get::<SegSelfPromo>(),
        Category::Interaction => state::get::<SegInteraction>(),
        Category::Intro => state::get::<SegIntro>(),
        Category::Outro => state::get::<SegOutro>(),
        Category::OffTopic => state::get::<SegOffTopic>(),
    }
}

/// Mark colours: blue, teal, green and amber hues only (AGENTS.md rule 5).
fn mark_color(c: Category) -> u32 {
    match c {
        Category::Sponsor => 0x3FA76A,
        Category::SelfPromo => 0xE0A21B,
        Category::Interaction => 0x3E8EDE,
        Category::Intro => 0x20A8A8,
        Category::Outro => 0xC9B42A,
        Category::OffTopic => 0x7C93A8,
    }
}

/// Start fetching for a new video. Does nothing, and sends nothing, while the add-on is off.
pub(crate) fn begin(id: &str) {
    STATE.with_borrow_mut(|s| {
        *s = Some(State {
            id: id.to_owned(),
            segments: Vec::new(),
            duration: 0.0,
            skipper: None,
            marks: None,
            bars: Vec::new(),
            notice: None,
            target: None,
            seek: NSRect::ZERO,
            bar_top: 0.0,
        })
    });
    let Some(url) = addons::segments_url(state::get::<SponsorSkip>(), id) else {
        return;
    };
    #[cfg(feature = "test-hooks")]
    eprintln!("mica: sponsor request {url}");
    let id = id.to_owned();
    crate::runtime().spawn(async move {
        let want = id.clone();
        let body = cached(&url, SIX_HOURS_MS, move |b| {
            addons::segments_to_json(&want, &addons::parse_segments(b, &want))
        })
        .await;
        let segs = body.map(|b| addons::parse_segments(&b, &id));
        crate::on_main(move |_| set_segments(&id, segs.unwrap_or_default()));
    });
}

/// The response for `url` from the HTTP cache or the network, shrunk by `shrink` before
/// it is stored (a prefix response lists many videos; only ours is kept).
pub(crate) async fn cached(
    url: &str,
    ttl_ms: i64,
    shrink: impl FnOnce(&[u8]) -> Vec<u8> + Send + 'static,
) -> Option<Vec<u8>> {
    let store = crate::startup::store().cloned();
    if let Some(s) = store.clone() {
        let u = url.to_owned();
        let hit = tokio::task::spawn_blocking(move || s.cache_get(&u))
            .await
            .ok()
            .and_then(Result::ok)
            .flatten();
        if let Some(c) = hit.filter(|c| c.fresh) {
            return Some(c.body);
        }
    }
    #[cfg(feature = "test-hooks")]
    eprintln!(
        "mica: add-on network request {}",
        url.split('?').next().unwrap_or_default()
    );
    let body = state::http()?
        .get(url, mica_core::Body::Addon)
        .await
        .inspect_err(|_| eprintln!("mica: add-on request failed"))
        .ok()?;
    let small = shrink(&body);
    // The answer names the video: while private or paused, keep it in memory only.
    if let Some(s) = store.filter(|_| state::may_remember()) {
        let (u, b) = (url.to_owned(), small.clone());
        let _ = tokio::task::spawn_blocking(move || s.cache_put(&u, &b, None, ttl_ms)).await;
    }
    Some(small)
}

fn set_segments(id: &str, segs: Vec<Segment>) {
    STATE.with_borrow_mut(|s| {
        if let Some(s) = s.as_mut().filter(|s| s.id == id) {
            s.segments = segs;
            s.skipper = None;
            s.duration = 0.0;
        }
    });
}

/// Every tick: the playhead and duration. Returns where to seek, if a segment is to be
/// skipped. `host` is the video view the marks and the notice live in.
pub(crate) fn tick(host: &NSView, pos: f64, dur: f64) -> Option<f64> {
    let mtm = MainThreadMarker::new()?;
    let on = state::get::<SponsorSkip>();
    STATE.with_borrow_mut(|st| {
        let s = st.as_mut()?;
        if let Some(n) = &mut s.notice {
            n.left = n.left.saturating_sub(1);
            if n.left == 0 {
                n.view.removeFromSuperview();
                s.notice = None;
            }
        }
        if !on {
            if let Some(m) = s.marks.take() {
                m.removeFromSuperview();
            }
            s.skipper = None;
            s.duration = 0.0;
            return None;
        }
        if s.skipper.is_none() || (dur - s.duration).abs() > 1.0 {
            if s.segments.is_empty() || !dur.is_finite() || dur <= 0.0 {
                return None;
            }
            s.duration = dur;
            let k = Skipper::new(&s.segments, dur, |c| action(c) == SegmentAction::Skip);
            if let Some(m) = s.marks.take() {
                m.removeFromSuperview();
            }
            (s.marks, s.bars) = build_marks(mtm, host, &k, dur);
            s.skipper = Some(k);
            apply_layout(s);
        }
        let skip = s.skipper.as_mut()?.check(pos)?;
        #[cfg(feature = "test-hooks")]
        eprintln!(
            "mica: sponsor skip {:.1} -> {:.1} ({})",
            skip.from,
            skip.to,
            skip.category.label()
        );
        show_notice(mtm, host, s, &skip);
        Some(skip.to)
    })
}

fn build_marks(mtm: MainThreadMarker, host: &NSView, k: &Skipper, dur: f64) -> MarkBars {
    // SAFETY: `init` on a freshly allocated view.
    let v: Retained<Marks> = unsafe { msg_send![Marks::alloc(mtm), init] };
    v.setWantsLayer(true);
    let Some(root) = v.layer() else {
        return (None, Vec::new());
    };
    let mut bars = Vec::new();
    for seg in k.segments() {
        let l = CALayer::new();
        l.setBackgroundColor(Some(&color_a(mark_color(seg.category), 0.95).CGColor()));
        l.setCornerRadius(1.5);
        root.addSublayer(&l);
        bars.push((l, seg.start / dur, seg.end / dur));
    }
    host.addSubview(&v);
    (Some(v), bars)
}

fn show_notice(mtm: MainThreadMarker, host: &NSView, s: &mut State, skip: &Skip) {
    if crate::cinema::active() {
        return;
    }
    if let Some(n) = s.notice.take() {
        n.view.removeFromSuperview();
    }
    let target = s
        .target
        .get_or_insert_with(|| {
            // SAFETY: `init` on a freshly allocated object.
            unsafe { msg_send![UndoTarget::alloc(mtm), init] }
        })
        .clone();
    let view = NSView::new(mtm);
    view.setWantsLayer(true);
    if let Some(l) = view.layer() {
        l.setBackgroundColor(Some(&color_a(0x0B0E10, 0.82).CGColor()));
        l.setCornerRadius(8.0);
    }
    let text = label(
        mtm,
        &format!("Skipped {}", skip.category.label()),
        13.0,
        true,
        BADGE_INK,
    );
    let undo = pill_button(mtm, "Undo", Some(&target), sel!(undoSkip:), false);
    undo.setAttributedTitle(&attributed("Undo", 13.0, true, BADGE_INK));
    undo.setAccessibilityLabel(Some(&NSString::from_str("Undo skip")));
    view.addSubview(&text);
    view.addSubview(&undo);
    host.addSubview(&view);
    announce(&format!("Skipped {}", skip.category.label()));
    s.notice = Some(Notice {
        view,
        text,
        left: NOTICE_TICKS,
    });
    apply_layout(s);
}

/// Tell VoiceOver about the skip.
fn announce(text: &str) {
    let Some(app) = MainThreadMarker::new().map(NSApplication::sharedApplication) else {
        return;
    };
    // SAFETY: framework constants, only read; the dictionary holds one NSString.
    unsafe {
        let msg = NSString::from_str(text);
        let info =
            NSDictionary::from_slices(&[NSAccessibilityAnnouncementKey], &[&*msg as &AnyObject]);
        NSAccessibilityPostNotificationWithUserInfo(
            &app,
            NSAccessibilityAnnouncementRequestedNotification,
            Some(&info),
        );
    }
}

fn undo() {
    let to = STATE.with_borrow_mut(|st| {
        let s = st.as_mut()?;
        if let Some(n) = s.notice.take() {
            n.view.removeFromSuperview();
        }
        s.skipper.as_mut()?.undo()
    });
    if let Some(t) = to {
        crate::playback::seek_to(t);
    }
}

/// Remember where the seek bar is and place the marks and notice (called on every relayout).
pub(crate) fn layout(seek: NSRect, bar_top: f64) {
    STATE.with_borrow_mut(|st| {
        if let Some(s) = st {
            s.seek = seek;
            s.bar_top = bar_top;
            apply_layout(s);
        }
    });
}

fn apply_layout(s: &State) {
    let (seek, bar_top) = (s.seek, s.bar_top);
    if let Some(m) = &s.marks {
        m.setFrame(seek);
        let (inset, w) = (7.0, (seek.size.width - 14.0).max(1.0));
        for (l, a, b) in &s.bars {
            l.setFrame(rect(
                inset + w * a,
                seek.size.height / 2.0 - 2.0,
                (w * (b - a)).max(2.0),
                4.0,
            ));
        }
    }
    if let Some(n) = &s.notice {
        n.text.sizeToFit();
        let tw = n.text.frame().size.width.ceil();
        let (h, bw) = (30.0, 56.0);
        n.view
            .setFrame(rect(12.0, bar_top - h - 8.0, tw + bw + 24.0, h));
        n.text.setFrame(rect(12.0, 6.0, tw, 18.0));
        if let Some(b) = n.view.subviews().iter().nth(1) {
            b.setFrame(rect(tw + 16.0, 2.0, bw, 26.0));
        }
    }
}

/// Leaving Watch with the player kept in picture in picture: the views go, skipping stays.
pub(crate) fn detach() {
    STATE.with_borrow_mut(|st| {
        if let Some(s) = st {
            if let Some(m) = s.marks.take() {
                m.removeFromSuperview();
            }
            if let Some(n) = s.notice.take() {
                n.view.removeFromSuperview();
            }
        }
    });
}

/// Where to seek if `pos` is inside a segment to skip, with no views (picture in picture).
pub(crate) fn skip_headless(pos: f64) -> Option<f64> {
    if !state::get::<SponsorSkip>() {
        return None;
    }
    STATE.with_borrow_mut(|st| Some(st.as_mut()?.skipper.as_mut()?.check(pos)?.to))
}

/// Leaving Watch.
pub(crate) fn end() {
    STATE.with_borrow_mut(|s| {
        if let Some(s) = s.take() {
            if let Some(m) = s.marks {
                m.removeFromSuperview();
            }
            if let Some(n) = s.notice {
                n.view.removeFromSuperview();
            }
        }
    });
}
