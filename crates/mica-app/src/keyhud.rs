//! The short label over the player that confirms a key, and the `?` list of keys.
//! Opacity only: 140 ms in, 260 ms out, cut under Reduce Motion.

use std::cell::RefCell;
use std::ptr::NonNull;

use objc2::MainThreadMarker;
use objc2::rc::Retained;
use objc2_app_kit::{NSTextAlignment, NSView};
use objc2_foundation::{NSNumber, NSRect, NSString, NSTimer, ns_string};

use crate::theme::*;
use crate::ui::{FlipView, flip, label, rect, text_height, wrapping};

struct Hud {
    pill: Retained<FlipView>,
    text: Retained<objc2_app_kit::NSTextField>,
    timer: Option<Retained<NSTimer>>,
}

struct Help {
    panel: Retained<FlipView>,
}

thread_local! {
    static HUD: RefCell<Option<Hud>> = const { RefCell::new(None) };
    static HELP: RefCell<Option<Help>> = const { RefCell::new(None) };
}

pub(crate) fn set_opacity(v: &NSView, to: f32) {
    set_opacity_in(v, to, 0.26);
}

pub(crate) fn set_opacity_in(v: &NSView, to: f32, secs: f64) {
    v.setWantsLayer(true);
    fade(v, to, secs);
}

/// The same for a plain layer.
pub(crate) fn fade_layer(l: &objc2_quartz_core::CALayer, to: f32, secs: f64) {
    // SAFETY: property read on the main thread.
    let from = unsafe { l.presentationLayer() }.map_or(l.opacity(), |p| p.opacity());
    l.setOpacity(to);
    if crate::startup::reduce_motion() {
        return;
    }
    let a = objc2_quartz_core::CABasicAnimation::animationWithKeyPath(Some(ns_string!("opacity")));
    // SAFETY: plain numbers for a numeric key path.
    unsafe {
        a.setFromValue(Some(&NSNumber::new_f32(from)));
        a.setToValue(Some(&NSNumber::new_f32(to)));
    }
    objc2_quartz_core::CAMediaTiming::setDuration(&*a, secs);
    a.setTimingFunction(Some(
        &objc2_quartz_core::CAMediaTimingFunction::functionWithControlPoints(0.22, 1.0, 0.36, 1.0),
    ));
    l.addAnimation_forKey(&a, Some(ns_string!("mica-hud")));
}

fn fade(v: &NSView, to: f32, secs: f64) {
    let Some(l) = v.layer() else { return };
    // SAFETY: property read on the main thread.
    let from = unsafe { l.presentationLayer() }.map_or(l.opacity(), |p| p.opacity());
    l.setOpacity(to);
    if crate::startup::reduce_motion() {
        return;
    }
    let a = objc2_quartz_core::CABasicAnimation::animationWithKeyPath(Some(ns_string!("opacity")));
    // SAFETY: plain numbers for a numeric key path.
    unsafe {
        a.setFromValue(Some(&NSNumber::new_f32(from)));
        a.setToValue(Some(&NSNumber::new_f32(to)));
    }
    objc2_quartz_core::CAMediaTiming::setDuration(&*a, secs);
    a.setTimingFunction(Some(
        &objc2_quartz_core::CAMediaTimingFunction::functionWithControlPoints(0.22, 1.0, 0.36, 1.0),
    ));
    l.addAnimation_forKey(&a, Some(ns_string!("mica-hud")));
}

/// Show `text` over the picture for about a second.
pub(crate) fn flash(mtm: MainThreadMarker, host: &NSView, text: &str, pic: NSRect) {
    HUD.with_borrow_mut(|h| {
        let hud = h.get_or_insert_with(|| {
            let pill = flip(mtm, Some(0x0B0E10), 10.0);
            if let Some(l) = pill.layer() {
                l.setOpacity(0.0);
            }
            let text = label(mtm, "", 15.0, true, BADGE_INK);
            text.setAlignment(NSTextAlignment::Center);
            pill.addSubview(&text);
            Hud {
                pill,
                text,
                timer: None,
            }
        });
        if let Some(t) = hud.timer.take() {
            t.invalidate();
        }
        hud.text.setStringValue(&NSString::from_str(text));
        hud.text.sizeToFit();
        let w = hud.text.frame().size.width.ceil() + 32.0;
        hud.text.setFrame(rect(16.0, 8.0, w - 32.0, 20.0));
        hud.pill.setFrame(rect(
            pic.origin.x + (pic.size.width - w) / 2.0,
            pic.origin.y + pic.size.height * 0.12,
            w,
            36.0,
        ));
        // SAFETY: property read on the main thread.
        if unsafe { hud.pill.superview() }.is_none() {
            host.addSubview(&hud.pill);
        }
        fade(&hud.pill, 0.88, 0.14);
        let pill = hud.pill.clone();
        let block = block2::RcBlock::new(move |_t: NonNull<NSTimer>| {
            crate::guard(|| fade(&pill, 0.0, 0.26));
        });
        // SAFETY: the block only fades a view on the main thread.
        hud.timer = Some(unsafe {
            NSTimer::scheduledTimerWithTimeInterval_repeats_block(1.0, false, &block)
        });
    });
}

pub(crate) fn toggle_help(mtm: MainThreadMarker, host: &NSView, pic: NSRect) {
    if HELP.with_borrow(Option::is_some) {
        close_help();
        return;
    }
    let lines = crate::keys::help_lines();
    let panel = flip(mtm, Some(0x0B0E10), 14.0);
    let (left, right) = lines.split_at(lines.len().div_ceil(2));
    let w = (pic.size.width - 40.0).clamp(300.0, 600.0);
    let col = (w - 60.0) / 2.0;
    let mut h = 0.0_f64;
    for (i, part) in [left, right].into_iter().enumerate() {
        let text = wrapping(mtm, &part.join("\n"), 13.0, false, BADGE_INK, 0);
        let th = text_height(&text, col).ceil();
        text.setFrame(rect(20.0 + i as f64 * (col + 20.0), 20.0, col, th));
        panel.addSubview(&text);
        h = h.max(th);
    }
    let h = h + 40.0;
    panel.setFrame(rect(
        pic.origin.x + (pic.size.width - w) / 2.0,
        pic.origin.y + ((pic.size.height - h) / 2.0).max(0.0),
        w,
        h,
    ));
    if let Some(l) = panel.layer() {
        l.setOpacity(0.0);
    }
    host.addSubview(&panel);
    fade(&panel, 0.94, 0.14);
    HELP.with_borrow_mut(|x| *x = Some(Help { panel }));
}

pub(crate) fn help_open() -> bool {
    HELP.with_borrow(Option::is_some)
}

pub(crate) fn close_help() {
    if let Some(h) = HELP.with_borrow_mut(Option::take) {
        h.panel.removeFromSuperview();
    }
}

/// The player is going away: drop both views.
pub(crate) fn clear() {
    close_help();
    if let Some(mut h) = HUD.with_borrow_mut(Option::take) {
        if let Some(t) = h.timer.take() {
            t.invalidate();
        }
        h.pill.removeFromSuperview();
    }
}
