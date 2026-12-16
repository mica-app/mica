//! Icon buttons for the player's strip, drawn with the app's own icon set.

use objc2::MainThreadMarker;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2_app_kit::{NSAccessibility, NSButton};
use objc2_foundation::NSString;

use crate::icons;
use crate::theme::*;
use crate::ui::{rect, text_button};

pub const REFRESH: &str = icons::REFRESH;
pub const PLAY: &str = r#"<path d="M8 5v14l11-7z"/>"#;
pub const PAUSE: &str = r#"<path d="M8 5v14M16 5v14"/>"#;
pub const NEXT: &str = r#"<path d="M6 5v14l10-7zM19 5v14"/>"#;
pub const VOLUME: &str = r#"<path d="M4 9v6h4l5 4V5L8 9zM16.5 9a4 4 0 010 6"/>"#;
pub const MUTED: &str = r#"<path d="M4 9v6h4l5 4V5L8 9zM16 10l5 4M21 10l-5 4"/>"#;
pub const PIP: &str = r#"<rect x="3" y="5" width="18" height="14" rx="2"/><rect x="12" y="12" width="6" height="4" rx="1"/>"#;
pub const FULL: &str = r#"<path d="M4 9V4h5M20 9V4h-5M4 15v5h5M20 15v5h-5"/>"#;

pub const BACK10: &str =
    r#"<path d="M5 12a7 7 0 1 0 2.2-5.1M5 4v4h4"/><path d="M10 10v5M14 10v5"/>"#;
pub const OPEN: &str = r#"<path d="M7 17L17 7M9 7h8v8"/>"#;
pub const CLOSE: &str = r#"<path d="M6 6l12 12M18 6L6 18"/>"#;

pub const SIZE: f64 = 36.0;

/// A transparent 36 pt button showing `svg`, with a tooltip and a VoiceOver label.
pub fn button(
    mtm: MainThreadMarker,
    svg: &str,
    name: &str,
    target: Option<&AnyObject>,
    action: objc2::runtime::Sel,
    ink: u32,
) -> Retained<NSButton> {
    let b = text_button(mtm, "", target, action);
    b.setTransparent(true);
    b.setToolTip(Some(&NSString::from_str(name)));
    b.setAccessibilityLabel(Some(&NSString::from_str(name)));
    b.setFrame(rect(0.0, 0.0, SIZE, SIZE));
    set_icon(mtm, &b, svg, ink);
    b
}

/// Swap the picture on a button made by [`button`].
pub fn set_icon(mtm: MainThreadMarker, b: &NSButton, svg: &str, ink: u32) {
    for v in b.subviews().iter() {
        v.removeFromSuperview();
    }
    let ink = color(ink).CGColor();
    let icon = icons::view(mtm, svg, 22.0, &ink);
    icon.setFrame(rect(7.0, 7.0, 22.0, 22.0));
    b.addSubview(&icon);
}
