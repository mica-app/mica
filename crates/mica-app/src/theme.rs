//! Design tokens generated from design/tokens.json (DESIGN.md §2–4) by build.rs, and the
//! Cinema dark values the screens use today.

use objc2::rc::Retained;
use objc2_app_kit::NSColor;
use objc2_core_foundation::CGFloat;

// shortcut: most generated tokens are unused until palettes and accents can be switched;
// remove this allow then.
#[allow(dead_code)]
pub mod tokens {
    include!(concat!(env!("OUT_DIR"), "/tokens.rs"));
}

use tokens::{ACCENTS, PALETTES, layout, radius};

const fn palette(theme: &str, mode: &str) -> tokens::Palette {
    let mut i = 0;
    while i < PALETTES.len() {
        let (t, m, p) = PALETTES[i];
        if t.eq_ignore_ascii_case(theme) && m.eq_ignore_ascii_case(mode) {
            return p;
        }
        i += 1;
    }
    panic!("no such palette in design/tokens.json")
}

const fn accent(name: &str) -> tokens::Accent {
    let mut i = 0;
    while i < ACCENTS.len() {
        if ACCENTS[i].name.eq_ignore_ascii_case(name) {
            return ACCENTS[i];
        }
        i += 1;
    }
    panic!("no such accent in design/tokens.json")
}

const CINEMA_DARK: tokens::Palette = palette("cinema", "dark");
pub const BG: u32 = CINEMA_DARK.bg;
pub const INK: u32 = CINEMA_DARK.ink;
pub const MUTE: u32 = CINEMA_DARK.mute;
pub const LINE: u32 = CINEMA_DARK.line;
pub const SOFT: u32 = CINEMA_DARK.soft;
pub const ACC: u32 = accent("amber").acc;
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
