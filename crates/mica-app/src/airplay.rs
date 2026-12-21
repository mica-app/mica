//! The AirPlay button: the system's own route picker next to Picture in picture, in the same
//! white as the other controls. The picker looks for routes only while it is visible, so
//! `playback.rs` hides it with the controls (review G-2).

use objc2::rc::Retained;
use objc2::{MainThreadMarker, MainThreadOnly};
use objc2_av_foundation::AVPlayer;
use objc2_av_kit::{AVRoutePickerView, AVRoutePickerViewButtonState};

use crate::theme::*;
use crate::ui::rect;

pub(crate) fn picker(
    mtm: MainThreadMarker,
    player: Option<Retained<AVPlayer>>,
) -> Retained<AVRoutePickerView> {
    // SAFETY: AVKit view calls on the main thread.
    unsafe {
        let v = AVRoutePickerView::initWithFrame(
            AVRoutePickerView::alloc(mtm),
            rect(0.0, 0.0, 36.0, 36.0),
        );
        v.setRoutePickerButtonBordered(false);
        v.setPlayer(player.as_deref());
        let white = color(BADGE_INK);
        v.setRoutePickerButtonColor_forState(Some(&white), AVRoutePickerViewButtonState::Normal);
        v.setRoutePickerButtonColor_forState(
            Some(&white),
            AVRoutePickerViewButtonState::NormalHighlighted,
        );
        v.setActiveTintColor(Some(&color(pal().acc)));
        v.setToolTip(Some(&objc2_foundation::NSString::from_str("AirPlay")));
        v
    }
}
