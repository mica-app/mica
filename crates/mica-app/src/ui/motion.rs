//! One motion system (docs/ui-build-2.md, Motion): 140 ms for pointing and pressing,
//! 260 ms for anything that changes, curve (0.22, 1, 0.36, 1). Only opacity and transform.

use objc2::rc::Retained;
use objc2_foundation::{NSNumber, NSString};
use objc2_quartz_core::{CABasicAnimation, CALayer, CAMediaTiming, CAMediaTimingFunction};

pub(crate) const POINT_SECS: f64 = 0.14;
pub(crate) const CHANGE_SECS: f64 = 0.26;

fn curve() -> Retained<CAMediaTimingFunction> {
    CAMediaTimingFunction::functionWithControlPoints(0.22, 1.0, 0.36, 1.0)
}

/// Animate a numeric key path of `layer` from `from` to `to`; the model value is not
/// changed here (set it before or after as the caller needs).
pub(crate) fn animate(layer: &CALayer, key_path: &str, from: f64, to: f64, secs: f64) {
    let a = CABasicAnimation::animationWithKeyPath(Some(&NSString::from_str(key_path)));
    // SAFETY: plain numbers for a numeric key path.
    unsafe {
        a.setFromValue(Some(&NSNumber::new_f64(from)));
        a.setToValue(Some(&NSNumber::new_f64(to)));
    }
    a.setDuration(secs);
    a.setTimingFunction(Some(&curve()));
    layer.addAnimation_forKey(&a, Some(&NSString::from_str(key_path)));
}
