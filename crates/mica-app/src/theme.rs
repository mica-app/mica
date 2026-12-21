//! Design tokens generated from design/tokens.json (DESIGN.md §2–4) by build.rs, and the
//! palette the screens use, chosen live from the theme, appearance and accent settings.

use std::cell::Cell;

use mica_core::settings::{AccentName, DensityName, ThemeName};
use objc2::rc::Retained;
use objc2_app_kit::NSColor;
use objc2_core_foundation::CGFloat;

// shortcut: type scale, tiles and other generated tokens are not used by the screens yet;
// remove this allow when the type scale and the Settings tiles use them.
#[allow(dead_code)]
pub mod tokens {
    include!(concat!(env!("OUT_DIR"), "/tokens.rs"));
}

use tokens::{ACCENTS, PALETTES, layout, radius};

/// The colours views are built with.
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

fn theme_key(t: ThemeName) -> &'static str {
    match t {
        ThemeName::Cinema => "cinema",
        ThemeName::Paper => "paper",
        ThemeName::Classic => "classic",
    }
}

fn accent_key(a: AccentName) -> &'static str {
    match a {
        AccentName::Amber => "amber",
        AccentName::Highlighter => "highlighter",
        AccentName::Blue => "blue",
        AccentName::Teal => "teal",
        AccentName::Green => "green",
        AccentName::Yellow => "yellow",
    }
}

/// The tokens for a theme, mode and accent. build.rs guarantees all six palettes and
/// every accent exist; the fallbacks (first palette and accent, then abort on empty
/// tokens) only guard against a broken build.
pub fn palette(theme: ThemeName, dark: bool, acc: AccentName) -> Palette {
    let mode = if dark { "dark" } else { "light" };
    let base = PALETTES
        .iter()
        .find(|(t, m, _)| t.eq_ignore_ascii_case(theme_key(theme)) && *m == mode)
        .or_else(|| PALETTES.first())
        .map(|p| p.2);
    let a = ACCENTS
        .iter()
        .find(|a| a.name.eq_ignore_ascii_case(accent_key(acc)))
        .or_else(|| ACCENTS.first());
    let (Some(p), Some(a)) = (base, a) else {
        crate::fatal("design tokens are empty")
    };
    Palette {
        bg: p.bg,
        ink: p.ink,
        mute: p.mute,
        line: p.line,
        soft: p.soft,
        hov: p.hov,
        acc: a.acc,
        on_acc: a.on_acc,
        dark,
    }
}

/// The palette of a gallery theme (its own colours; light or dark is the theme's).
pub fn of_theme(t: &mica_core::themes::Theme) -> Palette {
    Palette {
        bg: t.bg,
        ink: t.ink,
        mute: t.mute,
        line: t.line,
        soft: t.soft,
        hov: t.hov,
        acc: t.acc,
        on_acc: t.on_acc,
        dark: t.dark,
    }
}

/// The palette of an installed store theme, in light or dark with its own accent.
pub fn of_store(f: &mica_core::themestore::ThemeFile, dark: bool) -> Palette {
    let dark = f.dark_only.unwrap_or(dark);
    let (t, (acc, on_acc)) = (f.tokens(dark), f.accent_colours());
    Palette {
        bg: t.bg,
        ink: t.ink,
        mute: t.mute,
        line: t.line,
        soft: t.soft,
        hov: t.hov,
        acc,
        on_acc,
        dark,
    }
}

/// Stone takes its colours from the Look: surface, colour and, for an own picture, the text.
fn look_palette() -> Palette {
    use mica_core::settings::{LookColour, LookSurface, PictureText};
    let (sf, col) = (
        crate::state::get::<LookSurface>(),
        crate::state::get::<LookColour>(),
    );
    let k = mica_core::surface::colours(&sf, &col, crate::state::get::<PictureText>() == "dark");
    Palette {
        bg: k.bg,
        ink: k.ink,
        mute: k.mute,
        line: k.line,
        soft: k.soft,
        hov: k.hov,
        acc: k.ink,
        on_acc: k.bg,
        dark: !k.light,
    }
}

/// The palette for the current settings: the applied gallery theme's own colours, else the
/// base, mode and accent.
pub fn resolve(theme: ThemeName, dark: bool, acc: AccentName) -> Palette {
    match mica_core::themes::current(&crate::state::settings()) {
        Some(t) if t.id == "stone" => look_palette(),
        Some(t) => of_theme(t),
        None => match mica_core::themestore::current(&crate::state::settings()) {
            Some(f) => of_store(&f, dark),
            None => palette(theme, dark, acc),
        },
    }
}

/// `fg` drawn at `alpha` over `bg`.
fn mix(fg: u32, bg: u32, alpha: f64) -> u32 {
    let ch = |s: u32| {
        let (f, b) = (f64::from((fg >> s) & 0xFF), f64::from((bg >> s) & 0xFF));
        ((f * alpha + b * (1.0 - alpha)).round() as u32) << s
    };
    ch(16) | ch(8) | ch(0)
}

/// The Increase contrast and Window background settings applied to a palette.
pub fn adjust(mut p: Palette, contrast: bool, soft_backdrop: bool) -> Palette {
    if contrast {
        p.mute = mix(p.ink, p.mute, 0.7);
        p.line = mix(p.ink, p.line, 0.35);
    }
    if soft_backdrop {
        p.bg = mix(p.soft, p.bg, 0.5);
    }
    p
}

thread_local! {
    static CURRENT: Cell<Option<Palette>> = const { Cell::new(None) };
    static ROW_GAP: Cell<CGFloat> = const { Cell::new(layout::GRID_GAP_Y) };
}

/// The palette views are built with (main thread); Cinema dark until settings load.
pub fn pal() -> Palette {
    CURRENT.get().unwrap_or_else(|| {
        let p = palette(ThemeName::Cinema, true, AccentName::Amber);
        CURRENT.set(Some(p));
        p
    })
}

pub fn set_palette(p: Palette) {
    CURRENT.set(Some(p));
}

/// Vertical gap between card rows for a density (the token is Regular).
pub fn set_density(d: DensityName) {
    ROW_GAP.set(match d {
        DensityName::Compact => layout::GRID_GAP_Y * 0.6,
        DensityName::Regular => layout::GRID_GAP_Y,
        DensityName::Roomy => layout::GRID_GAP_Y * 1.4,
    });
}

pub fn gap_y() -> CGFloat {
    ROW_GAP.get()
}

/// Duration badge text and fill (fixed colours, they sit on video).
pub const BADGE_INK: u32 = tokens::fixed::BADGE_INK;
pub const BADGE_BG: (u32, CGFloat) = (tokens::fixed::BADGE_BG, tokens::fixed::BADGE_BG_ALPHA);

/// Avatar placeholders until channel avatars load: muted, from the allowed hues only
/// (blue, teal, green, olive, amber, slate; never red, pink or purple).
pub const AVATARS: [u32; 6] = [0x5B7A90, 0x3F7F78, 0x5E8A62, 0x8A8656, 0xA0784A, 0x6A7480];

pub const PAD: CGFloat = layout::CONTENT_PAD;
pub const GAP_X: CGFloat = layout::GRID_GAP_X;
pub const CARD_RADIUS: CGFloat = radius::CARD;

pub fn color(hex: u32) -> Retained<NSColor> {
    color_a(hex, 1.0)
}

pub fn color_a(hex: u32, alpha: CGFloat) -> Retained<NSColor> {
    let c = |shift: u32| ((hex >> shift) & 0xFF) as CGFloat / 255.0;
    NSColor::colorWithSRGBRed_green_blue_alpha(c(16), c(8), c(0), alpha)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn contrast(a: u32, b: u32) -> f64 {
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

    /// `fg` drawn at `alpha` over `bg`, as the eye sees it.
    fn blend(fg: u32, bg: u32, alpha: f64) -> u32 {
        let mix = |s: u32| {
            let (f, b) = (((fg >> s) & 0xFF) as f64, ((bg >> s) & 0xFF) as f64);
            ((f * alpha + b * (1.0 - alpha)).round() as u32) << s
        };
        mix(16) | mix(8) | mix(0)
    }

    const THEMES: [ThemeName; 3] = [ThemeName::Cinema, ThemeName::Paper, ThemeName::Classic];

    #[test]
    fn every_theme_and_accent_resolves_from_the_tokens() {
        for t in THEMES {
            for dark in [true, false] {
                let p = palette(t, dark, AccentName::Teal);
                assert_ne!(p.bg, p.ink, "{t:?} dark={dark}");
            }
        }
        assert_ne!(
            palette(ThemeName::Paper, false, AccentName::Amber),
            palette(ThemeName::Cinema, true, AccentName::Amber)
        );
    }

    /// Review item: dimmed controls (alpha [`crate::ui::DIM_ALPHA`]) keep their text at
    /// 4.5:1: `ink` on `soft`, both seen through the dimming over the page `bg`.
    #[test]
    fn dimmed_text_stays_readable() {
        for t in THEMES {
            for dark in [true, false] {
                let p = palette(t, dark, AccentName::Amber);
                let a = crate::ui::DIM_ALPHA;
                let c = contrast(blend(p.ink, p.bg, a), blend(p.soft, p.bg, a));
                assert!(c >= 4.5, "{t:?} dark={dark}: dimmed text is {c:.2}:1");
            }
        }
    }

    #[test]
    fn contrast_helpers_match_known_values() {
        assert!((contrast(0x000000, 0xFFFFFF) - 21.0).abs() < 0.01);
        assert_eq!(blend(0xFFFFFF, 0x000000, 0.5), 0x808080);
    }
}
