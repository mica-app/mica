//! Skeleton loading: placeholder cards as CALayers in the real grid layout, one shared
//! shimmer, no views. The layers are removed when the real cards arrive.

use super::*;
use objc2_core_graphics::CGColor;
use objc2_quartz_core::{CABasicAnimation, CAGradientLayer, CALayer, CAMediaTiming};

const NAME: &str = "mica-skeleton";

/// A band slightly lighter than the fill: `bg` over `soft` in light themes, a faint `ink`
/// in dark ones.
fn band_color() -> Retained<NSColor> {
    let p = pal();
    let lum = |h: u32| ((h >> 16) & 0xFF) + ((h >> 8) & 0xFF) + (h & 0xFF);
    if lum(p.bg) > lum(p.soft) {
        color_a(p.bg, 0.6)
    } else {
        color_a(p.ink, 0.08)
    }
}

fn bar(parent: &CALayer, r: NSRect, radius: f64, fill: &NSColor) {
    let l = CALayer::new();
    l.setFrame(r);
    l.setCornerRadius(radius);
    l.setBackgroundColor(Some(&fill.CGColor()));
    parent.addSublayer(&l);
}

/// The card shapes for `rows` rows, placed as the flow layout and `layout_card` place cards.
fn card_shapes(parent: &CALayer, grid_w: f64, rows: usize, fill: &NSColor, shelf: bool) {
    let cols = cols_for(grid_w);
    let w = col_width(grid_w);
    let th = (w * 9.0 / 16.0).round();
    let lines = usize::from(crate::state::get::<mica_core::settings::TitleLines>());
    let line_h = TITLE_2_LINES / 2.0 * crate::fonts::scale();
    let avatar = crate::state::get::<mica_core::settings::ShowAvatar>();
    let x = if avatar { 48.0 } else { 0.0 };
    let tw = w - x - 8.0;
    let step = card_height(w) + gap_y();
    let shelf_h = if shelf {
        super::shelf::shelf_height() + gap_y()
    } else {
        0.0
    };
    if shelf {
        let sy = 12.0 + step;
        bar(parent, rect(PAD, sy, 80.0, 18.0), 4.0, fill);
        let (sw, sh) = (super::shelf::SHORT_W, super::shelf::shelf_height());
        let mut x = PAD;
        while x < grid_w - PAD {
            bar(parent, rect(x, sy + 36.0, sw, sh - 44.0), CARD_RADIUS, fill);
            x += sw + GAP_X;
        }
    }
    for r in 0..rows {
        for c in 0..cols {
            let extra = if r >= 1 { shelf_h } else { 0.0 };
            let (cx, cy) = (PAD + c as f64 * (w + GAP_X), 12.0 + r as f64 * step + extra);
            bar(parent, rect(cx, cy, w, th), CARD_RADIUS, fill);
            if avatar {
                bar(parent, rect(cx, cy + th + 12.0, 36.0, 36.0), 18.0, fill);
            }
            let mut y = cy + th + 12.0;
            for i in 0..lines {
                let lw = if i + 1 == lines { tw * 0.6 } else { tw };
                bar(parent, rect(cx + x, y + 3.0, lw, line_h - 8.0), 4.0, fill);
                y += line_h;
            }
            bar(parent, rect(cx + x, y + 8.0, tw * 0.4, 10.0), 4.0, fill);
        }
    }
}

objc2::define_class!(
    /// Flipped, and clicks pass through it: placeholder shapes never block real controls.
    #[unsafe(super(NSView))]
    #[thread_kind = objc2::MainThreadOnly]
    #[name = "MicaGhostView"]
    pub(crate) struct Ghost;

    impl Ghost {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }

        #[unsafe(method(hitTest:))]
        fn hit_test(&self, _p: NSPoint) -> *mut NSView {
            std::ptr::null_mut()
        }
    }
);

/// One placeholder shape. The caller sets its frame.
pub(crate) fn shape(mtm: MainThreadMarker, radius: f64) -> Retained<NSView> {
    // SAFETY: `init` on a freshly allocated object of this class.
    let v: Retained<Ghost> = unsafe { objc2::msg_send![Ghost::alloc(mtm), init] };
    v.setWantsLayer(true);
    if let Some(l) = v.layer() {
        l.setBackgroundColor(Some(&color(pal().soft).CGColor()));
        l.setCornerRadius(radius);
    }
    Retained::into_super(v)
}

/// A click-through container whose children pulse together by opacity (still under
/// Reduce Motion). Returns (outer, inner): fade `outer` away, put shapes in `inner`.
pub(crate) fn ghost_pair(mtm: MainThreadMarker) -> (Retained<NSView>, Retained<NSView>) {
    // SAFETY: `init` on freshly allocated objects of this class.
    let outer: Retained<Ghost> = unsafe { objc2::msg_send![Ghost::alloc(mtm), init] };
    let inner: Retained<Ghost> = unsafe { objc2::msg_send![Ghost::alloc(mtm), init] };
    outer.setWantsLayer(true);
    inner.setWantsLayer(true);
    outer.addSubview(&inner);
    if let Some(root) = inner.layer()
        && !crate::startup::reduce_motion()
    {
        pulse(&root);
    }
    (Retained::into_super(outer), Retained::into_super(inner))
}

pub(crate) fn pulse(root: &CALayer) {
    let a = CABasicAnimation::animationWithKeyPath(Some(&NSString::from_str("opacity")));
    // SAFETY: plain numbers for a numeric key path.
    unsafe {
        a.setFromValue(Some(&NSNumber::new_f64(1.0)));
        a.setToValue(Some(&NSNumber::new_f64(0.55)));
    }
    a.setDuration(0.9);
    a.setAutoreverses(true);
    a.setRepeatCount(f32::INFINITY);
    root.addAnimation_forKey(&a, Some(&NSString::from_str("pulse")));
}

impl Delegate {
    /// Cover the grid with placeholder cards in the current layout until real ones arrive.
    pub(crate) fn show_skeleton(&self) {
        self.hide_skeleton();
        let v = self.views();
        let shelf = self.shelf_wanted();
        let Some(host) = v.grid.layer() else { return };
        let size = v.scroll.contentSize();
        let h = size.height.max(200.0);
        let step = card_height(col_width(size.width)) + gap_y();
        let rows = ((h / step).ceil() as usize).max(1);
        let root = CALayer::new();
        root.setName(Some(&NSString::from_str(NAME)));
        root.setFrame(rect(0.0, 0.0, size.width, h));
        card_shapes(&root, size.width, rows, &color(pal().soft), shelf);
        if !crate::startup::reduce_motion() {
            // One band, clipped to the card shapes by a mask built from the same shapes.
            let clip = CALayer::new();
            clip.setFrame(rect(0.0, 0.0, size.width, h));
            let mask = CALayer::new();
            mask.setFrame(rect(0.0, 0.0, size.width, h));
            card_shapes(&mask, size.width, rows, &color(0x00_0000), shelf);
            // SAFETY: a fresh layer, owned by `clip` from here on.
            unsafe { clip.setMask(Some(&mask)) };
            let band = CAGradientLayer::new();
            let bw = (size.width * 0.4).max(240.0);
            band.setFrame(rect(0.0, 0.0, bw, h));
            band.setStartPoint(NSPoint::new(0.0, 0.5));
            band.setEndPoint(NSPoint::new(1.0, 0.5));
            let (clear, mid) = (color_a(pal().soft, 0.0).CGColor(), band_color().CGColor());
            let obj = |c: &CGColor| {
                // SAFETY: CGColor is toll-free bridged to an object CAGradientLayer accepts.
                unsafe { &*(c as *const CGColor as *const AnyObject) }
            };
            // SAFETY: an array of CGColors, as `colors` requires.
            unsafe {
                band.setColors(Some(&NSArray::from_slice(&[
                    obj(&clear),
                    obj(&mid),
                    obj(&clear),
                ])));
            }
            let key = NSString::from_str("transform.translation.x");
            let sweep = CABasicAnimation::animationWithKeyPath(Some(&key));
            // SAFETY: plain numbers for a numeric key path.
            unsafe {
                sweep.setFromValue(Some(&NSNumber::new_f64(-bw)));
                sweep.setToValue(Some(&NSNumber::new_f64(size.width)));
            }
            sweep.setDuration(1.2);
            sweep.setRepeatCount(f32::INFINITY);
            band.addAnimation_forKey(&sweep, Some(&NSString::from_str("sweep")));
            clip.addSublayer(&band);
            root.addSublayer(&clip);
        }
        host.addSublayer(&root);
    }

    fn skeleton_layers(&self) -> Vec<Retained<CALayer>> {
        let Some(host) = self.views().grid.layer() else {
            return Vec::new();
        };
        // SAFETY: main thread; the array is copied at once.
        unsafe { host.sublayers() }
            .map(|a| a.to_vec())
            .unwrap_or_default()
            .into_iter()
            .filter(|l| l.name().is_some_and(|n| n.to_string() == NAME))
            .collect()
    }

    /// Remove the skeleton layers: nothing is kept once the real cards are in.
    pub(crate) fn hide_skeleton(&self) {
        for l in self.skeleton_layers() {
            l.removeFromSuperlayer();
        }
    }

    /// Redraw the skeleton for a new width or card setting, if one is showing.
    pub(crate) fn refresh_skeleton(&self) {
        if !self.skeleton_layers().is_empty() {
            self.show_skeleton();
        }
    }
}

/// A view of placeholder shapes that pulses by opacity only (no gradient, no mask, no
/// layout). `build` draws the shapes into the root layer; the caller removes the view when
/// the real content arrives. Reduce Motion leaves it still.
fn pulsing(
    mtm: MainThreadMarker,
    w: f64,
    h: f64,
    build: impl FnOnce(&CALayer, &NSColor),
) -> Retained<NSView> {
    let v = flip(mtm, None, 0.0);
    v.setFrame(rect(0.0, 0.0, w, h));
    v.setWantsLayer(true);
    v.setAccessibilityLabel(Some(&NSString::from_str("Loading")));
    if let Some(root) = v.layer() {
        build(&root, &color(pal().soft));
        if !crate::startup::reduce_motion() {
            let a = CABasicAnimation::animationWithKeyPath(Some(&NSString::from_str("opacity")));
            // SAFETY: plain numbers for a numeric key path.
            unsafe {
                a.setFromValue(Some(&NSNumber::new_f64(1.0)));
                a.setToValue(Some(&NSNumber::new_f64(0.55)));
            }
            a.setDuration(0.9);
            a.setAutoreverses(true);
            a.setRepeatCount(f32::INFINITY);
            root.addAnimation_forKey(&a, Some(&NSString::from_str("pulse")));
        }
    }
    Retained::into_super(v)
}

fn text_lines(p: &CALayer, x: f64, y: f64, w: f64, fill: &NSColor) {
    bar(p, rect(x, y, w, 14.0), 4.0, fill);
    bar(p, rect(x, y + 22.0, w * 0.6, 12.0), 4.0, fill);
}

/// One sideways row: heading bar and cards.
fn row_shapes(p: &CALayer, y: f64, w: f64, short: bool, fill: &NSColor) -> f64 {
    bar(p, rect(PAD, y, 160.0, 20.0), 5.0, fill);
    let (cw, ch) = if short {
        (150.0, 267.0)
    } else {
        (300.0, 169.0)
    };
    let mut x = PAD;
    while x < w {
        bar(p, rect(x, y + 44.0, cw, ch), CARD_RADIUS, fill);
        text_lines(p, x, y + 44.0 + ch + 12.0, cw, fill);
        x += cw + GAP_X;
    }
    44.0 + ch + 12.0 + 40.0 + 28.0
}

#[allow(dead_code)]
/// A row of cards (a heading and cards as wide as `width`).
pub(crate) fn row(mtm: MainThreadMarker, width: f64, short: bool) -> Retained<NSView> {
    let h = if short { 399.0 } else { 301.0 };
    pulsing(mtm, width, h, |p, f| {
        row_shapes(p, 0.0, width, short, f);
    })
}

/// Home: the large picture with its text and buttons, then a wide row and a Shorts row.
pub(crate) fn home(mtm: MainThreadMarker, width: f64, height: f64) -> Retained<NSView> {
    pulsing(mtm, width, height, |p, f| {
        let hh = (height * 0.64).clamp(430.0, 620.0).min(width * 0.5625);
        bar(
            p,
            rect(
                width - hh * 16.0 / 9.0 * 0.78,
                0.0,
                hh * 16.0 / 9.0 * 0.78,
                hh,
            ),
            0.0,
            f,
        );
        bar(p, rect(PAD, hh - 250.0, 360.0, 44.0), 6.0, f);
        bar(p, rect(PAD, hh - 190.0, 240.0, 16.0), 5.0, f);
        bar(p, rect(PAD, hh - 110.0, 130.0, 40.0), 20.0, f);
        bar(p, rect(PAD + 140.0, hh - 110.0, 120.0, 40.0), 20.0, f);
        let mut y = hh + 14.0;
        y += row_shapes(p, y, width, false, f);
        row_shapes(p, y, width, true, f);
    })
}

/// A grid of cards `cols` across, as many rows as fit `height`.
pub(crate) fn grid(mtm: MainThreadMarker, width: f64, height: f64) -> Retained<NSView> {
    pulsing(mtm, width, height, |p, f| {
        let cols = cols_for(width);
        let w = col_width(width);
        let step = card_height(w) + gap_y();
        let rows = ((height / step).ceil() as usize).max(1);
        for r in 0..rows {
            for c in 0..cols {
                let (x, y) = (PAD + c as f64 * (w + GAP_X), 12.0 + r as f64 * step);
                let th = (w * 9.0 / 16.0).round();
                bar(p, rect(x, y, w, th), CARD_RADIUS, f);
                text_lines(p, x, y + th + 12.0, w - 8.0, f);
            }
        }
    })
}

/// A list of rows: picture on the left, two lines of text on the right.
pub(crate) fn list(mtm: MainThreadMarker, width: f64, height: f64) -> Retained<NSView> {
    pulsing(mtm, width, height, |p, f| {
        let mut y = 12.0;
        while y < height {
            bar(p, rect(PAD, y, 240.0, 135.0), CARD_RADIUS, f);
            text_lines(
                p,
                PAD + 256.0,
                y + 8.0,
                (width - PAD * 2.0 - 256.0).min(520.0),
                f,
            );
            y += 151.0;
        }
    })
}
