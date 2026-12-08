//! The Dock icon chosen in Settings → Appearance. The default (Reel-less) is the bundle's own
//! icon, so nothing is decoded for it; the others are 256 px PNGs rendered from design/icons with Quick Look and compiled in
//! (decoding the SVG itself pulls in CoreImage: +85 MB measured 2026-12-08).

use mica_core::settings::AppIconName;
use objc2::{AnyThread, MainThreadMarker};
use objc2_app_kit::{NSApplication, NSImage};
use objc2_foundation::NSData;

fn artwork(name: AppIconName) -> Option<&'static [u8]> {
    Some(match name {
        AppIconName::ReelLess => return None,
        AppIconName::Sheet => include_bytes!("../assets/icons/mica-sheet.png"),
        AppIconName::Frame => include_bytes!("../assets/icons/mica-frame.png"),
        AppIconName::Flake => include_bytes!("../assets/icons/mica-flake.png"),
        AppIconName::Paper => include_bytes!("../assets/icons/mica-paper.png"),
        AppIconName::Mono => include_bytes!("../assets/icons/mica-mono.png"),
    })
}

/// Set the running app's Dock icon from the setting; the bundle icon for the default.
pub fn apply(mtm: MainThreadMarker) {
    let app = NSApplication::sharedApplication(mtm);
    let name = crate::state::get::<mica_core::settings::AppIcon>();
    let image = artwork(name).and_then(|bytes| {
        NSImage::initWithData(NSImage::alloc(), &NSData::with_bytes(bytes)).or_else(|| {
            eprintln!("mica: the app icon could not be drawn; keeping the bundle icon");
            None
        })
    });
    unsafe { app.setApplicationIconImage(image.as_deref()) };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_icon_but_the_default_has_artwork() {
        assert!(artwork(AppIconName::ReelLess).is_none());
        for n in [
            AppIconName::Sheet,
            AppIconName::Frame,
            AppIconName::Flake,
            AppIconName::Paper,
            AppIconName::Mono,
        ] {
            let bytes = artwork(n).expect("artwork");
            assert!(bytes.starts_with(b"\x89PNG"));
            let img = NSImage::initWithData(NSImage::alloc(), &NSData::with_bytes(bytes));
            assert!(img.is_some(), "{n:?} does not decode");
        }
    }
}
