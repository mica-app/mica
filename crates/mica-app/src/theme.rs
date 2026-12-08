//! Design tokens generated from design/tokens.json (DESIGN.md §2–4) by build.rs, plus
//! the Cinema dark values the screens use until the theme engine switches palettes.

use objc2::rc::Retained;
use objc2_app_kit::NSColor;
use objc2_core_foundation::CGFloat;

// The theme engine (window track) uses the rest as palettes and accents become switchable.
#[allow(dead_code)]
pub mod tokens {
    include!(concat!(env!("OUT_DIR"), "/tokens.rs"));
}

use tokens::{ACCENTS, PALETTES, layout, radius};

const CINEMA_DARK: tokens::Palette = PALETTES[0].2;
pub const BG: u32 = CINEMA_DARK.bg;
pub const INK: u32 = CINEMA_DARK.ink;
pub const MUTE: u32 = CINEMA_DARK.mute;
pub const LINE: u32 = CINEMA_DARK.line;
pub const SOFT: u32 = CINEMA_DARK.soft;
pub const ACC: u32 = ACCENTS[0].acc;
/// Duration badge text and fill (fixed colours, they sit on video).
pub const BADGE_INK: u32 = tokens::fixed::BADGE_INK;
pub const BADGE_BG: (u32, CGFloat) = (tokens::fixed::BADGE_BG, tokens::fixed::BADGE_BG_ALPHA);

/// Avatar placeholders until channel avatars load: muted, from the allowed hues only
/// (blue, teal, green, olive, amber, slate; never red, pink or purple).
pub const AVATARS: [u32; 6] = [0x5B7A90, 0x3F7F78, 0x5E8A62, 0x8A8656, 0xA0784A, 0x6A7480];

pub const TOP_BAR: CGFloat = layout::TOP_BAR;
pub const SIDEBAR: CGFloat = layout::SIDEBAR;
pub const RAIL: CGFloat = layout::RAIL;
pub const PAD: CGFloat = layout::CONTENT_PAD;
pub const GAP_X: CGFloat = layout::GRID_GAP_X;
pub const GAP_Y: CGFloat = layout::GRID_GAP_Y;
pub const CARD_RADIUS: CGFloat = radius::CARD;
pub const CHIP_H: CGFloat = layout::CHIP_HEIGHT;

pub fn color(hex: u32) -> Retained<NSColor> {
    color_a(hex, 1.0)
}

pub fn color_a(hex: u32, alpha: CGFloat) -> Retained<NSColor> {
    let c = |shift: u32| ((hex >> shift) & 0xFF) as CGFloat / 255.0;
    NSColor::colorWithSRGBRed_green_blue_alpha(c(16), c(8), c(0), alpha)
}
