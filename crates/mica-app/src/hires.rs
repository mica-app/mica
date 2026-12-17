//! 1440p and 2160p. YouTube sends them only as VP9. macOS plays VP9 HLS only after the
//! system's VP9 decoder is registered, and then decodes it in hardware on Macs that can. The
//! decoder is registered the first time the quality menu opens on a video that has these
//! heights, or when such a height is picked, never at launch and never for Auto.

use std::cell::Cell;

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2::{MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{NSMenu, NSMenuDelegate, NSPopUpButton};
use objc2_foundation::{NSObject, NSObjectProtocol, NSString};

/// `kCMVideoCodecType_VP9` ('vp09').
const VP9: u32 = 0x7670_3039;

#[link(name = "VideoToolbox", kind = "framework")]
unsafe extern "C" {
    fn VTRegisterSupplementalVideoDecoderIfAvailable(codec: u32);
    fn VTIsHardwareDecodeSupported(codec: u32) -> u8;
}

thread_local!(static AVAILABLE: Cell<Option<bool>> = const { Cell::new(None) });
thread_local!(static DELEGATE: Cell<Option<Retained<MenuWatcher>>> = const { Cell::new(None) });

/// This Mac decodes VP9 in hardware once the decoder is registered. Registers on the first
/// call; the answer is kept.
pub fn available() -> bool {
    AVAILABLE.with(|a| {
        a.get().unwrap_or_else(|| {
            // SAFETY: plain VideoToolbox calls with a codec constant.
            let ok = unsafe {
                VTRegisterSupplementalVideoDecoderIfAvailable(VP9);
                VTIsHardwareDecodeSupported(VP9) != 0
            };
            a.set(Some(ok));
            ok
        })
    })
}

/// Which of `heights` (menu order) the menu shows for a video whose master has `offered`.
pub fn visible(heights: &[u32], offered: &[u32], hardware: impl FnOnce() -> bool) -> Vec<bool> {
    let any = heights.iter().any(|h| offered.contains(h));
    let hw = any && hardware();
    heights.iter().map(|h| hw && offered.contains(h)).collect()
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "MicaQualityMenuWatcher"]
    struct MenuWatcher;

    unsafe impl NSObjectProtocol for MenuWatcher {}

    unsafe impl NSMenuDelegate for MenuWatcher {
        #[unsafe(method(menuNeedsUpdate:))]
        fn menu_needs_update(&self, menu: &NSMenu) {
            let offered = crate::playback::tall_heights();
            let tall = crate::playback::TALL_HEIGHTS;
            let show = visible(&tall, &offered, available);
            for (h, show) in tall.iter().zip(show) {
                if let Some(item) = menu.itemWithTitle(&NSString::from_str(&format!("{h}p"))) {
                    item.setHidden(!show);
                }
            }
        }
    }
);

/// Hide the tall heights in `popup` and show them when the menu opens on a video that has
/// them and this Mac can decode them. `memory_note` is the small line under their names.
pub fn watch(mtm: MainThreadMarker, popup: &NSPopUpButton, memory_note: &str) {
    let Some(menu) = popup.menu() else { return };
    let note = NSString::from_str(memory_note);
    for h in crate::playback::TALL_HEIGHTS {
        if let Some(item) = menu.itemWithTitle(&NSString::from_str(&format!("{h}p"))) {
            item.setHidden(true);
            let raw: &AnyObject = &item;
            // SAFETY: `subtitle` exists from macOS 14.4; older systems skip it.
            unsafe {
                if msg_send![raw, respondsToSelector: sel!(setSubtitle:)] {
                    let _: () = msg_send![raw, setSubtitle: &*note];
                }
            }
        }
    }
    let w = MenuWatcher::alloc(mtm).set_ivars(());
    // SAFETY: `init` on a freshly allocated NSObject subclass.
    let w: Retained<MenuWatcher> = unsafe { msg_send![super(w), init] };
    menu.setDelegate(Some(ProtocolObject::from_ref(&*w)));
    // AppKit holds its delegate weakly.
    DELEGATE.with(|d| d.set(Some(w)));
}

#[cfg(test)]
mod tests {
    use super::visible;

    #[test]
    fn shows_only_offered_heights_on_hardware() {
        let t = [2160, 1440];
        assert_eq!(visible(&t, &[1440, 2160], || true), [true, true]);
        assert_eq!(visible(&t, &[1440], || true), [false, true]);
        assert_eq!(visible(&t, &[1440, 2160], || false), [false, false]);
    }

    #[test]
    fn does_not_ask_the_hardware_when_nothing_is_offered() {
        let t = [2160, 1440];
        assert_eq!(
            visible(&t, &[], || panic!("registered for nothing")),
            [false, false]
        );
    }
}
