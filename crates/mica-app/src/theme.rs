<<<<<<< HEAD
//! Design tokens generated from design/tokens.json (DESIGN.md §2–4) by build.rs, and the
//! Cinema dark values the screens use today.
=======
//! Colour, space and size tokens from DESIGN.md §2–4: the six palettes (three themes,
//! dark and light) and six accents, chosen live from settings.
//! shortcut: hand-copied from DESIGN.md; switch to the code generated from
//! design/tokens.json (plan §4 "Theming from tokens") when the foundation lands it.
>>>>>>> af678e2 (App: six palettes and accents from settings applied live (window rebuilt), density and videos per row, policy follows settings, dimmed controls checked at 4.5:1)

use std::cell::Cell;

use mica_core::settings::{AccentName, DensityName, ThemeName};
use objc2::rc::Retained;
use objc2_app_kit::NSColor;
use objc2_core_foundation::CGFloat;

<<<<<<< HEAD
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
=======
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Palette {
    pub bg: u32,
    pub ink: u32,
    pub mute: u32,
    pub line: u32,
    pub soft: u32,
    pub hov: u32,
    pub acc: u32,
    pub on_acc: u32,
    pub dark: bool,
}

/// DESIGN.md §2 table: bg, ink, mute, line, soft, hov.
const fn base(theme: ThemeName, dark: bool) -> [u32; 6] {
    match (theme, dark) {
        (ThemeName::Cinema, true) => [0x111417, 0xE9ECEE, 0x9AA3AA, 0x252A2F, 0x1E2226, 0x262B30],
        (ThemeName::Cinema, false) => [0xF6F7F9, 0x111417, 0x5A636A, 0xDCE0E5, 0xE9ECEF, 0xE1E5E9],
        (ThemeName::Paper, false) => [0xF6F7F4, 0x1E2220, 0x5F6662, 0xDDE2DB, 0xE9ECE7, 0xE1E5DF],
        (ThemeName::Paper, true) => [0x141615, 0xE8EBE7, 0x9AA19C, 0x2A2E2B, 0x202421, 0x272B28],
        (ThemeName::Classic, false) => [0xFFFFFF, 0x1D1D1F, 0x6E6E73, 0xE5E5EA, 0xF2F2F4, 0xEAEAED],
        (ThemeName::Classic, true) => [0x1C1C1E, 0xF5F5F7, 0xA1A1A6, 0x38383A, 0x2C2C2E, 0x343436],
    }
}

/// DESIGN.md §2 accents: (acc, on-acc).
const fn accent(a: AccentName) -> (u32, u32) {
    match a {
        AccentName::Amber => (0xE8A33D, 0x111417),
        AccentName::Highlighter => (0xD7F25B, 0x1E2220),
        AccentName::Blue => (0x0A84FF, 0xFFFFFF),
        AccentName::Teal => (0x1F9E8F, 0xFFFFFF),
        AccentName::Green => (0x3FA34D, 0xFFFFFF),
        AccentName::Yellow => (0xF2C230, 0x16181A),
    }
}

pub const fn palette(theme: ThemeName, dark: bool, acc: AccentName) -> Palette {
    let [bg, ink, mute, line, soft, hov] = base(theme, dark);
    let (acc, on_acc) = accent(acc);
    Palette {
        bg,
        ink,
        mute,
        line,
        soft,
        hov,
        acc,
        on_acc,
        dark,
    }
}

thread_local! {
    static CURRENT: Cell<Palette> =
        const { Cell::new(palette(ThemeName::Cinema, true, AccentName::Amber)) };
    static ROW_GAP: Cell<CGFloat> = const { Cell::new(40.0) };
}

/// The palette views are built with (main thread).
pub fn pal() -> Palette {
    CURRENT.get()
}

pub fn set_palette(p: Palette) {
    CURRENT.set(p);
}

/// Vertical gap between card rows for a density (DESIGN.md §4: 40 regular).
pub fn set_density(d: DensityName) {
    ROW_GAP.set(match d {
        DensityName::Compact => 24.0,
        DensityName::Regular => 40.0,
        DensityName::Roomy => 56.0,
    });
}

pub fn gap_y() -> CGFloat {
    ROW_GAP.get()
}

>>>>>>> af678e2 (App: six palettes and accents from settings applied live (window rebuilt), density and videos per row, policy follows settings, dimmed controls checked at 4.5:1)
/// Duration badge text and fill (fixed colours, they sit on video).
pub const BADGE_INK: u32 = tokens::fixed::BADGE_INK;
pub const BADGE_BG: (u32, CGFloat) = (tokens::fixed::BADGE_BG, tokens::fixed::BADGE_BG_ALPHA);

/// Avatar placeholders until channel avatars load: muted, from the allowed hues only
/// (blue, teal, green, olive, amber, slate; never red, pink or purple).
pub const AVATARS: [u32; 6] = [0x5B7A90, 0x3F7F78, 0x5E8A62, 0x8A8656, 0xA0784A, 0x6A7480];

<<<<<<< HEAD
pub const TOP_BAR: CGFloat = layout::TOP_BAR;
pub const SIDEBAR: CGFloat = layout::SIDEBAR;
pub const RAIL: CGFloat = layout::RAIL;
pub const PAD: CGFloat = layout::CONTENT_PAD;
pub const GAP_X: CGFloat = layout::GRID_GAP_X;
pub const GAP_Y: CGFloat = layout::GRID_GAP_Y;
pub const CARD_RADIUS: CGFloat = radius::CARD;
pub const CHIP_H: CGFloat = layout::CHIP_HEIGHT;
=======
pub const TOP_BAR: CGFloat = 56.0;
pub const SIDEBAR: CGFloat = 240.0;
pub const RAIL: CGFloat = 72.0;
pub const PAD: CGFloat = 24.0;
pub const GAP_X: CGFloat = 16.0;
pub const CARD_RADIUS: CGFloat = 12.0;
pub const CHIP_H: CGFloat = 32.0;
>>>>>>> af678e2 (App: six palettes and accents from settings applied live (window rebuilt), density and videos per row, policy follows settings, dimmed controls checked at 4.5:1)

pub fn color(hex: u32) -> Retained<NSColor> {
    color_a(hex, 1.0)
}

pub fn color_a(hex: u32, alpha: CGFloat) -> Retained<NSColor> {
    let c = |shift: u32| ((hex >> shift) & 0xFF) as CGFloat / 255.0;
    NSColor::colorWithSRGBRed_green_blue_alpha(c(16), c(8), c(0), alpha)
}

/// WCAG relative-luminance contrast ratio of two sRGB colours.
#[cfg(test)]
pub fn contrast(a: u32, b: u32) -> f64 {
    fn lum(c: u32) -> f64 {
        let ch = |s: u32| {
            let v = ((c >> s) & 0xFF) as f64 / 255.0;
            if v <= 0.03928 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * ch(16) + 0.7152 * ch(8) + 0.0722 * ch(0)
    }
    let (x, y) = (lum(a), lum(b));
    (x.max(y) + 0.05) / (x.min(y) + 0.05)
}

/// `fg` drawn at `alpha` over `bg`, as the eye sees it (for dimmed controls).
#[cfg(test)]
pub fn blend(fg: u32, bg: u32, alpha: f64) -> u32 {
    let mix = |s: u32| {
        let (f, b) = (((fg >> s) & 0xFF) as f64, ((bg >> s) & 0xFF) as f64);
        ((f * alpha + b * (1.0 - alpha)).round() as u32) << s
    };
    mix(16) | mix(8) | mix(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    const THEMES: [ThemeName; 3] = [ThemeName::Cinema, ThemeName::Paper, ThemeName::Classic];

    /// DESIGN.md §2: body and meta text at least 4.5:1 on `bg` and `soft`, every palette.
    #[test]
    fn text_contrast_in_every_palette() {
        for t in THEMES {
            for dark in [true, false] {
                let p = palette(t, dark, AccentName::Amber);
                for fg in [p.ink, p.mute] {
                    for bg in [p.bg, p.soft] {
                        let c = contrast(fg, bg);
                        assert!(
                            c >= 4.5,
                            "{t:?} dark={dark}: {fg:06X} on {bg:06X} is {c:.2}"
                        );
                    }
                }
            }
        }
    }

    /// Review item: dimmed controls (alpha [`crate::ui::DIM_ALPHA`]) keep their text
    /// readable: `ink` on `soft`, seen through the dimming, against the page `bg`.
    #[test]
    fn dimmed_text_stays_readable() {
        for t in THEMES {
            for dark in [true, false] {
                let p = palette(t, dark, AccentName::Amber);
                let a = crate::ui::DIM_ALPHA;
                let text = blend(p.ink, p.bg, a);
                let fill = blend(p.soft, p.bg, a);
                let c = contrast(text, fill);
                assert!(c >= 4.5, "{t:?} dark={dark}: dimmed text is {c:.2}:1");
            }
        }
    }

    #[test]
    fn contrast_matches_known_values() {
        assert!((contrast(0x000000, 0xFFFFFF) - 21.0).abs() < 0.01);
        assert_eq!(blend(0xFFFFFF, 0x000000, 0.5), 0x808080);
    }
}
