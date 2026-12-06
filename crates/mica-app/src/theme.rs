//! Cinema dark tokens from DESIGN.md §2–4.
//! shortcut: hand-copied constants, one palette; replace with code generated from
//! design/tokens.json (plan §4 "Theming from tokens") when that file lands.

use objc2::rc::Retained;
use objc2_app_kit::NSColor;
use objc2_core_foundation::CGFloat;

pub const BG: u32 = 0x111417;
pub const INK: u32 = 0xE9ECEE;
pub const MUTE: u32 = 0x9AA3AA;
pub const LINE: u32 = 0x252A2F;
pub const SOFT: u32 = 0x1E2226;
pub const ACC: u32 = 0xE8A33D;
/// Duration badge text and fill (fixed colours, they sit on video).
pub const BADGE_INK: u32 = 0xF4F5F3;
pub const BADGE_BG: (u32, CGFloat) = (0x0A0C0E, 0.82);

/// Avatar placeholders until channel avatars load: muted, from the allowed hues only
/// (blue, teal, green, olive, amber, slate; never red, pink or purple).
pub const AVATARS: [u32; 6] = [0x5B7A90, 0x3F7F78, 0x5E8A62, 0x8A8656, 0xA0784A, 0x6A7480];

pub const TOP_BAR: CGFloat = 56.0;
pub const SIDEBAR: CGFloat = 240.0;
pub const RAIL: CGFloat = 72.0;
pub const PAD: CGFloat = 24.0;
pub const GAP_X: CGFloat = 16.0;
pub const GAP_Y: CGFloat = 40.0;
pub const CARD_RADIUS: CGFloat = 12.0;
pub const CHIP_H: CGFloat = 32.0;

pub fn color(hex: u32) -> Retained<NSColor> {
    color_a(hex, 1.0)
}

pub fn color_a(hex: u32, alpha: CGFloat) -> Retained<NSColor> {
    let c = |shift: u32| ((hex >> shift) & 0xFF) as CGFloat / 255.0;
    NSColor::colorWithSRGBRed_green_blue_alpha(c(16), c(8), c(0), alpha)
}
