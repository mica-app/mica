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
    static PULSE: RefCell<Option<Retained<objc2_quartz_core::CALayer>>> =
        const { RefCell::new(None) };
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

/// Take the pill away now, without waiting for its second to pass.
pub(crate) fn dismiss() {
    HUD.with_borrow_mut(|h| {
        if let Some(h) = h {
            if let Some(t) = h.timer.take() {
                t.invalidate();
            }
            fade(&h.pill, 0.0, 0.15);
        }
    });
}

thread_local! {
    /// The last skip: when, and the total so far in that direction.
    static SKIP_RUN: std::cell::Cell<Option<(std::time::Instant, f64)>> =
        const { std::cell::Cell::new(None) };
}

/// Skips in one direction less than a second apart (a held arrow key, quick presses) add up,
/// so the sign shows the whole jump, as the player itself does.
fn skip_total(secs: f64, now: std::time::Instant) -> f64 {
    SKIP_RUN.with(|r| {
        let total = match r.get() {
            Some((t, sum))
                if now.duration_since(t) < std::time::Duration::from_secs(1)
                    && (sum > 0.0) == (secs > 0.0) =>
            {
                sum + secs
            }
            _ => secs,
        };
        r.set(Some((now, total)));
        total
    })
}

/// Skipping: two arrows and the seconds at the side it goes to, as on YouTube.
pub(crate) fn skipped(host: &NSView, secs: f64, pic: NSRect) {
    let secs = skip_total(secs, std::time::Instant::now());
    let ahead = secs > 0.0;
    let x = pic.origin.x + pic.size.width * if ahead { 0.84 } else { 0.16 };
    let svg = if ahead {
        crate::playicons::AHEAD
    } else {
        crate::playicons::BEHIND
    };
    let words = format!("{} seconds", secs.abs().round());
    sign(
        host,
        svg,
        (x, pic.origin.y + pic.size.height / 2.0),
        Some(&words),
    );
}

/// The round play or pause sign in the middle of the picture: it grows a little and fades.
/// Under Reduce Motion it only fades.
pub(crate) fn pulse(host: &NSView, svg: &str, pic: NSRect) {
    let mid = (
        pic.origin.x + pic.size.width / 2.0,
        pic.origin.y + pic.size.height / 2.0,
    );
    sign(host, svg, mid, None);
}

fn sign(host: &NSView, svg: &str, at: (f64, f64), words: Option<&str>) {
    use objc2_core_foundation::{CGPoint, CGRect, CGSize};
    use objc2_quartz_core::{
        CABasicAnimation, CALayer, CAMediaTiming, CAMediaTimingFunction, CAShapeLayer,
    };
    const ICON: f64 = 34.0;
    #[allow(non_snake_case)]
    let (D, SECS) = if words.is_some() {
        (112.0, 0.7)
    } else {
        (72.0, 0.5)
    };
    PULSE.with_borrow_mut(|p| {
        if let Some(old) = p.take() {
            old.removeFromSuperlayer();
        }
    });
    let Some(root) = host.layer() else { return };
    let disc = CALayer::new();
    disc.setBounds(CGRect::new(CGPoint::ZERO, CGSize::new(D, D)));
    disc.setPosition(CGPoint::new(at.0, at.1));
    disc.setCornerRadius(D / 2.0);
    disc.setBackgroundColor(Some(&color_a(0x0B0E10, 0.62).CGColor()));
    disc.setZPosition(5.0);
    let sign = CAShapeLayer::new();
    let (ix, iy) = ((D - ICON) / 2.0, (D - ICON) / 2.0);
    let up = if words.is_some() { 12.0 } else { 0.0 };
    sign.setFrame(CGRect::new(
        CGPoint::new(ix, iy - up),
        CGSize::new(ICON, ICON),
    ));
    sign.setPath(Some(&crate::icons::cg_path(
        &crate::icons::parse(svg),
        ICON,
    )));
    let ink = color(BADGE_INK).CGColor();
    // Play is filled; pause is two lines, which have no inside.
    sign.setFillColor(Some(&ink));
    sign.setStrokeColor(Some(&ink));
    sign.setLineWidth(if svg == crate::playicons::PAUSE {
        5.0
    } else {
        2.0
    });
    disc.addSublayer(&sign);
    if let Some(words) = words {
        let t = objc2_quartz_core::CATextLayer::new();
        // SAFETY: an attributed string is valid text layer content.
        unsafe { t.setString(Some(&crate::ui::attributed(words, 13.0, true, BADGE_INK))) };
        // SAFETY: framework constant, only read.
        t.setAlignmentMode(unsafe { objc2_quartz_core::kCAAlignmentCenter });
        t.setContentsScale(host.window().map_or(2.0, |w| w.backingScaleFactor()));
        t.setFrame(CGRect::new(
            CGPoint::new(0.0, D / 2.0 + 14.0),
            CGSize::new(D, 18.0),
        ));
        disc.addSublayer(&t);
    }
    disc.setOpacity(0.0);
    root.addSublayer(&disc);
    let run = |key: &NSString, from: f64, to: f64| {
        let a = CABasicAnimation::animationWithKeyPath(Some(key));
        // SAFETY: plain numbers for numeric key paths.
        unsafe {
            a.setFromValue(Some(&NSNumber::new_f64(from)));
            a.setToValue(Some(&NSNumber::new_f64(to)));
        }
        a.setDuration(SECS);
        a.setTimingFunction(Some(&CAMediaTimingFunction::functionWithControlPoints(
            0.3, 0.0, 0.6, 1.0,
        )));
        disc.addAnimation_forKey(&a, Some(key));
    };
    run(ns_string!("opacity"), 1.0, 0.0);
    if !crate::startup::reduce_motion() {
        run(ns_string!("transform.scale"), 0.9, 1.4);
    }
    PULSE.with_borrow_mut(|p| *p = Some(disc));
}

pub(crate) fn toggle_help(mtm: MainThreadMarker, host: &NSView, pic: NSRect) {
    if HELP.with_borrow(Option::is_some) {
        close_help();
        return;
    }
    let lines = crate::keys::help_lines(crate::state::get::<mica_core::settings::SkipSeconds>());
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
    if let Some(l) = PULSE.with_borrow_mut(Option::take) {
        l.removeFromSuperlayer();
    }
    if let Some(mut h) = HUD.with_borrow_mut(Option::take) {
        if let Some(t) = h.timer.take() {
            t.invalidate();
        }
        h.pill.removeFromSuperview();
    }
}

#[cfg(test)]
mod skip_tests {
    use super::skip_total;
    use std::time::{Duration, Instant};

    #[test]
    fn held_skips_add_up_and_reset() {
        let t = Instant::now();
        assert_eq!(skip_total(5.0, t), 5.0);
        assert_eq!(skip_total(5.0, t + Duration::from_millis(300)), 10.0);
        assert_eq!(skip_total(5.0, t + Duration::from_millis(600)), 15.0);
        assert_eq!(skip_total(-5.0, t + Duration::from_millis(700)), -5.0);
        assert_eq!(skip_total(5.0, t + Duration::from_secs(5)), 5.0);
    }
}
