//! Pictures that show up when you point: the timeline's picture of a moment (from YouTube's
//! storyboard sheets) and the three stills that flick by on a card.
//!
//! Timeline: only the sheet that is needed is fetched, at most two stay in memory, and all
//! of it is dropped when the pointer leaves. Cards: see [`rest_on`].

use std::cell::{Cell, RefCell};
use std::ptr::NonNull;

use mica_yt::storyboard::{self, Level};
use objc2::rc::Retained;
use objc2_app_kit::{NSTextAlignment, NSView};
use objc2_foundation::{NSProcessInfo, NSRect, NSString, NSTimer};
use objc2_quartz_core::{CALayer, CATransaction};

use crate::images::{self, Surface};
use crate::theme::*;
use crate::ui::{FlipView, flip, label, rect};

const SHEETS_KEPT: usize = 2;
const SHOW_W: f64 = 176.0;

struct Timeline {
    id: String,
    level: Level,
    sheets: Vec<(u32, Surface)>,
    asked: Vec<u32>,
    view: Option<Retained<FlipView>>,
    pic: Retained<CALayer>,
    text: Option<Retained<objc2_app_kit::NSTextField>>,
    /// The cell last asked for, to show it once its sheet arrives.
    want: Option<(storyboard::Cell, f64)>,
}

thread_local! {
    static TL: RefCell<Option<Timeline>> = const { RefCell::new(None) };
    static FLICK: RefCell<Flick> = const { RefCell::new(Flick { timer: None, layer: None, stills: Vec::new() }) };
    static FLICK_VIEW: RefCell<Option<Retained<NSView>>> = const { RefCell::new(None) };
    static FLICK_GEN: Cell<u64> = const { Cell::new(0) };
}

/// The video's storyboard arrived (or it has none).
pub(crate) fn set_storyboard(id: &str, spec: Option<&str>) {
    let level = spec
        .map(storyboard::parse)
        .and_then(|l| storyboard::pick(&l, 120).cloned());
    TL.with_borrow_mut(|t| {
        *t = level.map(|level| Timeline {
            id: id.to_owned(),
            level,
            sheets: Vec::new(),
            asked: Vec::new(),
            view: None,
            pic: CALayer::layer(),
            text: None,
            want: None,
        });
    });
}

pub(crate) fn clear() {
    hide();
    TL.with_borrow_mut(|t| *t = None);
}

/// Show the picture of the moment `frac` (0 to 1) along a timeline whose slider sits at
/// `seek` in `host`, for a video `duration` seconds long.
pub(crate) fn show(
    host: &NSView,
    seek: NSRect,
    frac: f64,
    duration: f64,
    chapter: Option<&str>,
    mtm: objc2::MainThreadMarker,
) {
    if duration <= 0.0 || host.bounds().size.width < 500.0 {
        return;
    }
    let t = frac * duration;
    let ask = TL.with_borrow_mut(|tl| {
        let tl = tl.as_mut()?;
        let cell = tl.level.cell(t, duration);
        let ph = (SHOW_W * f64::from(tl.level.height) / f64::from(tl.level.width)).round();
        let view = tl.view.get_or_insert_with(|| {
            let v = flip(mtm, Some(0x0B0E10), 10.0);
            tl.pic
                .setMagnificationFilter(unsafe { objc2_quartz_core::kCAFilterLinear });
            v.addSubview(&label(mtm, "", 1.0, false, BADGE_INK));
            let text = label(mtm, "", 13.0, true, BADGE_INK);
            text.setAlignment(NSTextAlignment::Center);
            v.addSubview(&text);
            tl.text = Some(text);
            if let Some(l) = v.layer() {
                l.addSublayer(&tl.pic);
                l.setOpacity(0.0);
            }
            v
        });
        let (pw, total_h) = (SHOW_W, ph + 34.0);
        let x = (seek.origin.x + 8.0 + frac * (seek.size.width - 16.0) - pw / 2.0)
            .clamp(8.0, (host.bounds().size.width - pw - 8.0).max(8.0));
        view.setFrame(rect(x, seek.origin.y - total_h - 6.0, pw, total_h));
        CATransaction::begin();
        CATransaction::setDisableActions(true);
        tl.pic.setFrame(rect(6.0, 6.0, pw - 12.0, ph));
        tl.pic.setCornerRadius(6.0);
        tl.pic.setMasksToBounds(true);
        CATransaction::commit();
        if let Some(text) = &tl.text {
            let when = clock(t);
            let s = chapter
                .filter(|c| !c.is_empty())
                .map_or(when.clone(), |c| format!("{when}  {c}"));
            text.setStringValue(&NSString::from_str(&s));
            text.setFrame(rect(6.0, ph + 10.0, pw - 12.0, 18.0));
        }
        // SAFETY: property read on the main thread.
        if unsafe { view.superview() }.is_none() {
            host.addSubview(view);
        }
        crate::keyhud::set_opacity_in(view, 1.0, 0.14);
        tl.want = Some((cell, duration));
        apply(tl);
        let need =
            tl.sheets.iter().all(|(s, _)| *s != cell.sheet) && !tl.asked.contains(&cell.sheet);
        need.then(|| {
            tl.asked.push(cell.sheet);
            (tl.id.clone(), cell.sheet, tl.level.url(cell.sheet))
        })
    });
    if let Some((id, sheet, url)) = ask {
        crate::runtime().spawn(async move {
            let Ok(bytes) = crate::data::image_bytes(&url).await else {
                return;
            };
            let surface = tokio::task::spawn_blocking(move || images::decode(&bytes, 1000))
                .await
                .ok()
                .flatten();
            if let Some(s) = surface {
                crate::on_main(move |_| loaded(&id, sheet, s));
            }
        });
    }
}

fn apply(tl: &Timeline) {
    let Some((cell, _)) = tl.want else { return };
    let Some((_, surface)) = tl.sheets.iter().find(|(s, _)| *s == cell.sheet) else {
        return;
    };
    CATransaction::begin();
    CATransaction::setDisableActions(true);
    // SAFETY: an IOSurface is valid layer contents.
    unsafe { tl.pic.setContents(Some(surface.as_contents())) };
    let (c, r) = (f64::from(tl.level.cols), f64::from(tl.level.rows));
    tl.pic.setContentsRect(objc2_core_foundation::CGRect::new(
        objc2_core_foundation::CGPoint::new(f64::from(cell.col) / c, f64::from(cell.row) / r),
        objc2_core_foundation::CGSize::new(1.0 / c, 1.0 / r),
    ));
    CATransaction::commit();
}

fn loaded(id: &str, sheet: u32, surface: Surface) {
    TL.with_borrow_mut(|tl| {
        let Some(tl) = tl.as_mut().filter(|t| t.id == id && t.view.is_some()) else {
            return;
        };
        tl.sheets.push((sheet, surface));
        while tl.sheets.len() > SHEETS_KEPT {
            let (_, old) = tl.sheets.remove(0);
            old.purge();
        }
        apply(tl);
    });
}

/// The pointer left the timeline: hide the picture and drop the sheets.
pub(crate) fn hide() {
    TL.with_borrow_mut(|tl| {
        let Some(tl) = tl else { return };
        if let Some(v) = &tl.view {
            v.removeFromSuperview();
            if let Some(l) = v.layer() {
                l.setOpacity(0.0);
            }
        }
        for (_, s) in tl.sheets.drain(..) {
            s.purge();
        }
        tl.asked.clear();
        tl.want = None;
        // SAFETY: nil clears the picture.
        unsafe { tl.pic.setContents(None) };
    });
}

fn clock(s: f64) -> String {
    let s = s.max(0.0) as u64;
    let (h, m, s) = (s / 3600, s / 60 % 60, s % 60);
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

// ---- Stills on cards ------------------------------------------------------------------

#[allow(dead_code)] // the card hover in rows.rs (part B) calls `rest_on` and `leave`
struct Flick {
    timer: Option<Retained<NSTimer>>,
    layer: Option<Retained<CALayer>>,
    stills: Vec<Surface>,
}

#[allow(dead_code)]
fn allowed() -> bool {
    !crate::ui::thin()
        && !crate::startup::reduce_motion()
        && !NSProcessInfo::processInfo().isLowPowerModeEnabled()
}

/// The pointer came to rest on a card: `pic` is the card's picture view, `id` its video.
/// After half a second the video's three stills (`mq1`, `mq2`, `mq3`) are fetched and
/// flicked through over the picture, one every 700 ms. Does nothing under Reduce Motion
/// or in Low Power Mode. Call [`leave`] when the pointer goes (or the card scrolls away);
/// it drops the stills. Main thread only.
#[allow(dead_code)]
pub(crate) fn rest_on(pic: &NSView, id: &str) {
    if !allowed() || crate::state::get::<mica_core::settings::PrivateSession>() {
        return;
    }
    leave();
    let seq = FLICK_GEN.get() + 1;
    FLICK_GEN.set(seq);
    FLICK_VIEW.with_borrow_mut(|v| *v = Some(Retained::from(pic)));
    let id = id.to_owned();
    crate::runtime().spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        // A card the pointer only crossed fetches nothing.
        let (tx, rx) = tokio::sync::oneshot::channel();
        crate::on_main(move |_| {
            let _ = tx.send(seq == FLICK_GEN.get());
        });
        if !rx.await.unwrap_or(false) {
            return;
        }
        let mut stills = Vec::new();
        for n in 1..=3 {
            let Some(url) = images::thumb_url_named(&id, &format!("mq{n}")) else {
                return;
            };
            if let Ok(bytes) = crate::data::image_bytes(&url).await
                && let Some(s) = tokio::task::spawn_blocking(move || images::decode(&bytes, 480))
                    .await
                    .ok()
                    .flatten()
            {
                stills.push(s);
            }
        }
        crate::on_main(move |_| {
            if let Some(pic) = FLICK_VIEW.with_borrow(Clone::clone) {
                begin_flick(seq, &pic, stills);
            }
        });
    });
}

fn begin_flick(seq: u64, pic: &NSView, stills: Vec<Surface>) {
    if seq != FLICK_GEN.get() || stills.is_empty() {
        return;
    }
    pic.setWantsLayer(true);
    let Some(root) = pic.layer() else { return };
    let layer = CALayer::layer();
    layer.setFrame(root.bounds());
    layer.setCornerRadius(root.cornerRadius());
    layer.setContentsGravity(unsafe { objc2_quartz_core::kCAGravityResizeAspectFill });
    layer.setMasksToBounds(true);
    layer.setOpacity(0.0);
    // Above the thumbnail's own contents and below the duration badge subview.
    root.insertSublayer_atIndex(&layer, 0);
    let step = Cell::new(0usize);
    let l2 = layer.clone();
    let block = block2::RcBlock::new(move |_t: NonNull<NSTimer>| {
        crate::guard(|| {
            FLICK.with_borrow(|f| {
                if f.stills.is_empty() {
                    return;
                }
                let i = step.get() % f.stills.len();
                step.set(i + 1);
                CATransaction::begin();
                CATransaction::setDisableActions(true);
                // SAFETY: an IOSurface is valid layer contents.
                unsafe { l2.setContents(Some(f.stills[i].as_contents())) };
                CATransaction::commit();
                if i == 0 {
                    crate::keyhud::fade_layer(&l2, 1.0, 0.14);
                }
            })
        })
    });
    // SAFETY: the block only swaps layer contents on the main thread.
    let timer = unsafe { NSTimer::scheduledTimerWithTimeInterval_repeats_block(0.7, true, &block) };
    FLICK.with_borrow_mut(|f| {
        *f = Flick {
            timer: Some(timer.clone()),
            layer: Some(layer),
            stills,
        };
    });
    timer.fire();
}

/// The pointer left the card: stop, fade nothing, drop the stills.
#[allow(dead_code)]
pub(crate) fn leave() {
    FLICK_GEN.set(FLICK_GEN.get() + 1);
    FLICK_VIEW.with_borrow_mut(|v| *v = None);
    FLICK.with_borrow_mut(|f| {
        if let Some(t) = f.timer.take() {
            t.invalidate();
        }
        if let Some(l) = f.layer.take() {
            l.removeFromSuperlayer();
        }
        for s in f.stills.drain(..) {
            s.purge();
        }
    });
}
