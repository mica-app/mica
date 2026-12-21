//! Pinch-to-zoom, two-finger pan and zoom to fill on the picture (review F-15). The zoom is a
//! transform on the player layer, on top of the scale Cinema already puts there, and a clip
//! layer around the player layer keeps the zoomed picture inside the picture area. Nothing
//! but four numbers exists while the picture is not zoomed.

use std::cell::Cell;

use objc2_foundation::{NSPoint, NSRect, ns_string};
use objc2_quartz_core::{CALayer, CATransform3D};

use crate::ui::rect;

/// Pinch and wheel zoom stop here; fill may go further for a tall video in a wide window.
const MAX: f64 = 3.0;
const FILL_MAX: f64 = 4.0;
/// Pinching back to about the whole picture lets go of the zoom.
const SNAP: f64 = 1.05;

#[derive(Clone, Copy, PartialEq, Debug)]
struct Zoom {
    /// Scale on top of the plain picture, 1 = not zoomed.
    z: f64,
    /// Where the picture's centre moved to, in points.
    tx: f64,
    ty: f64,
    /// Zoom to fill: `z` follows what covers the picture area.
    fill: bool,
    /// Bars inside the picture itself, as a fraction of its height and width on each side.
    rows: f64,
    cols: f64,
}

const OFF: Zoom = Zoom {
    z: 1.0,
    tx: 0.0,
    ty: 0.0,
    fill: false,
    rows: 0.0,
    cols: 0.0,
};

thread_local!(static STATE: Cell<Zoom> = const { Cell::new(OFF) });

pub(crate) fn active() -> bool {
    STATE.get() != OFF
}

/// The picture is bigger than the area now (a fill that changed nothing is not).
pub(crate) fn active_zoom() -> bool {
    STATE.get().z > 1.0
}

/// A new video, or Escape: the whole picture again.
pub(crate) fn reset() {
    STATE.set(OFF);
}

/// A trackpad pinch of `magnification` (the event's change) at `at`, measured from the
/// middle of the picture area. The point under the fingers stays where it is.
pub(crate) fn pinch(magnification: f64, at: NSPoint, ended: bool) {
    let s = STATE.get();
    let z = (s.z * (1.0 + magnification)).clamp(1.0, MAX);
    let ratio = z / s.z;
    let mut n = Zoom {
        z,
        tx: at.x - (at.x - s.tx) * ratio,
        ty: at.y - (at.y - s.ty) * ratio,
        fill: false,
        rows: 0.0,
        cols: 0.0,
    };
    if z < SNAP && (ended || z <= 1.0) {
        n = OFF;
    }
    STATE.set(n);
}

/// Two fingers moving: the picture follows them while it is zoomed. False when it is not,
/// so the page can scroll instead.
pub(crate) fn pan(dx: f64, dy: f64) -> bool {
    let s = STATE.get();
    if s.z <= 1.0 {
        return false;
    }
    STATE.set(Zoom {
        tx: s.tx + dx,
        ty: s.ty + dy,
        ..s
    });
    true
}

/// The black bars found in the picture itself: fill cuts them away too.
pub(crate) fn set_bars(rows: f64, cols: f64) {
    let s = STATE.get();
    if s.fill {
        STATE.set(Zoom { rows, cols, ..s });
    }
}

/// Fill the picture area by cutting the bars away, or give the whole picture back.
/// Returns whether it fills now.
pub(crate) fn toggle_fill() -> bool {
    let on = !STATE.get().fill;
    STATE.set(if on { Zoom { fill: true, ..OFF } } else { OFF });
    on
}

const CLIP: &str = "mica-zoom-clip";

/// Put the player layer in a clip layer under `root`.
pub(crate) fn attach(root: &CALayer, layer: &CALayer) {
    let clip = CALayer::new();
    clip.setName(Some(&objc2_foundation::NSString::from_str(CLIP)));
    clip.setMasksToBounds(true);
    clip.setGeometryFlipped(root.isGeometryFlipped());
    clip.setFrame(root.bounds());
    root.addSublayer(&clip);
    clip.addSublayer(layer);
}

fn clip_of(layer: &CALayer) -> Option<objc2::rc::Retained<CALayer>> {
    layer.superlayer().filter(|c| {
        c.name()
            .is_some_and(|n| n.isEqualToString(ns_string!("mica-zoom-clip")))
    })
}

/// The player layer goes away with its clip.
pub(crate) fn detach(layer: &CALayer) {
    match clip_of(layer) {
        Some(c) => c.removeFromSuperlayer(),
        None => layer.removeFromSuperlayer(),
    }
}

/// The layer fills the picture area `pic` (its own frame is then the area at the origin).
pub(crate) fn place(layer: &CALayer, pic: NSRect, radius: f64) {
    match clip_of(layer) {
        Some(c) => {
            c.setFrame(pic);
            c.setMasksToBounds(true);
            c.setCornerRadius(radius);
            layer.setFrame(rect(0.0, 0.0, pic.size.width, pic.size.height));
        }
        None => layer.setFrame(pic),
    }
}

/// Put the zoom on the layer, on top of the scale already there; `video` is where the
/// picture lies in the layer. True when the picture now reaches past the area's edges.
pub(crate) fn apply(layer: &CALayer, pic: NSRect, video: NSRect) -> bool {
    let mut s = STATE.get();
    if s == OFF {
        return false;
    }
    let k = layer.transform().m11.max(1e-3);
    let (vw, vh) = if video.size.width > 40.0 && video.size.height > 40.0 {
        (
            video.size.width.min(pic.size.width) * k,
            video.size.height.min(pic.size.height) * k,
        )
    } else {
        (pic.size.width * k, pic.size.height * k)
    };
    if s.fill {
        let (seen_w, seen_h) = (vw * (1.0 - 2.0 * s.cols), vh * (1.0 - 2.0 * s.rows));
        s.z = (pic.size.width / seen_w)
            .max(pic.size.height / seen_h)
            .clamp(1.0, FILL_MAX);
    }
    // The picture may leave the area only on the side where it is bigger than the area.
    let (mx, my) = (
        ((vw * s.z - pic.size.width) / 2.0).max(0.0),
        ((vh * s.z - pic.size.height) / 2.0).max(0.0),
    );
    s.tx = s.tx.clamp(-mx, mx);
    s.ty = s.ty.clamp(-my, my);
    STATE.set(s);
    let mut t = CATransform3D::new_scale(k * s.z, k * s.z, 1.0);
    t.m41 = s.tx;
    t.m42 = s.ty;
    layer.setTransform(t);
    s.z > 1.0
}

/// Test hooks: where the zoom stands, as one line.
#[cfg(feature = "test-hooks")]
pub(crate) fn describe() -> String {
    let s = STATE.get();
    format!(
        "zoom z={:.2} tx={:.0} ty={:.0} fill={}",
        s.z, s.tx, s.ty, s.fill
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pinch_out_zooms_and_pinch_back_resets() {
        reset();
        pinch(0.5, NSPoint::new(0.0, 0.0), false);
        assert!((STATE.get().z - 1.5).abs() < 1e-9);
        pinch(-0.34, NSPoint::new(0.0, 0.0), true);
        assert_eq!(STATE.get(), OFF);
    }

    #[test]
    fn zoom_stops_at_three() {
        reset();
        pinch(10.0, NSPoint::new(0.0, 0.0), false);
        assert_eq!(STATE.get().z, MAX);
        reset();
    }

    #[test]
    fn the_point_under_the_fingers_stays_put() {
        reset();
        pinch(1.0, NSPoint::new(100.0, 40.0), false);
        let s = STATE.get();
        // Doubling around (100, 40) moves the centre by minus that point.
        assert!((s.tx + 100.0).abs() < 1e-9 && (s.ty + 40.0).abs() < 1e-9);
        reset();
    }

    #[test]
    fn panning_needs_a_zoom() {
        reset();
        assert!(!pan(5.0, 5.0));
        pinch(1.0, NSPoint::new(0.0, 0.0), false);
        assert!(pan(5.0, -5.0));
        reset();
    }

    #[test]
    fn fill_toggles() {
        reset();
        assert!(toggle_fill());
        assert!(!toggle_fill());
        assert_eq!(STATE.get(), OFF);
    }
}
