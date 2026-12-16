//! The theme gallery's data: named presets that set existing look settings only (base,
//! light or dark, accent, background, dim, card size, corner radius, density, cursor).
//! Hand-made themes first, then the base16 community schemes that pass the colour and
//! contrast filter (see `build.rs`). A theme is data: no code, no files.

use serde_json::json;

use crate::settings::Settings;

/// The setting that remembers which theme is applied ("" for none). Changing the theme,
/// light or dark, or accent by hand clears it.
pub const KEY: &str = "theme_preset";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Theme {
    pub id: &'static str,
    pub name: &'static str,
    pub group: &'static str,
    /// Who made it ("" for Mica's own).
    pub author: &'static str,
    pub dark: bool,
    pub bg: u32,
    pub ink: u32,
    pub mute: u32,
    pub line: u32,
    pub soft: u32,
    pub hov: u32,
    pub acc: u32,
    pub on_acc: u32,
    /// The nearest built-in base and accent, written to the plain settings too.
    pub base: &'static str,
    pub accent: &'static str,
    /// A built-in background name, or "" for none.
    pub background: &'static str,
    pub dim: u8,
    pub card: &'static str,
    pub radius: u8,
    pub density: &'static str,
    pub cursor: &'static str,
    /// The three stops of the window-background gradient (all zero when there is none).
    pub grad: [u32; 3],
}

include!(concat!(env!("OUT_DIR"), "/community.rs"));

const fn ch(a: u32, b: u32, pct: u32, s: u32) -> u32 {
    ((((a >> s) & 255) * (100 - pct) + ((b >> s) & 255) * pct + 50) / 100) << s
}
const fn mix(a: u32, b: u32, pct: u32) -> u32 {
    ch(a, b, pct, 16) | ch(a, b, pct, 8) | ch(a, b, pct, 0)
}

#[allow(clippy::too_many_arguments)]
const fn t(
    id: &'static str,
    name: &'static str,
    group: &'static str,
    dark: bool,
    bg: u32,
    ink: u32,
    acc: u32,
    on_dark_text: bool,
    base: &'static str,
    accent: &'static str,
    background: &'static str,
    card: &'static str,
    radius: u8,
    density: &'static str,
    cursor: &'static str,
) -> Theme {
    Theme {
        id,
        name,
        group,
        author: "",
        dark,
        bg,
        ink,
        mute: mix(bg, ink, 76),
        line: mix(bg, ink, 16),
        soft: mix(bg, ink, 6),
        hov: mix(bg, ink, 11),
        acc,
        on_acc: if on_dark_text { 0x111417 } else { 0xFFFFFF },
        base,
        accent,
        background,
        dim: if background.is_empty() { 30 } else { 8 },
        card,
        radius,
        density,
        cursor,
        grad: [0; 3],
    }
}

/// The default: black stone ground, white text and selection, the rock behind the content.
const fn stone() -> Theme {
    let mut th = t(
        "stone", "Stone", "Deep", true, 0x0B0B0B, 0xF5F5F5, 0xF5F5F5, true, "cinema", "amber",
        "rock", M, 12, R, S,
    );
    // The rock ignores dim; 30 is what a picture chosen later starts with.
    th.dim = 30;
    th
}

/// A theme whose window background is a soft three-stop gradient; `bg` is the middle stop.
#[allow(clippy::too_many_arguments)]
const fn g(
    id: &'static str,
    name: &'static str,
    dark: bool,
    grad: [u32; 3],
    ink: u32,
    acc: u32,
    base: &'static str,
    accent: &'static str,
) -> Theme {
    let mut th = t(
        id,
        name,
        "Gradients",
        dark,
        grad[1],
        ink,
        acc,
        dark,
        base,
        accent,
        "gradient",
        M,
        12,
        R,
        S,
    );
    th.dim = 0;
    th.grad = grad;
    th
}

/// Mica's own groups, in gallery order.
pub const GROUPS: [&str; 9] = [
    "Calm",
    "Deep",
    "Warm",
    "Fresh",
    "High contrast",
    "Paper and ink",
    "Cinema",
    "Retro",
    "Gradients",
];

const S: &str = "system";
const M: &str = "medium";
const R: &str = "regular";

#[rustfmt::skip]
pub static HAND: &[Theme] = &[
    stone(),
    t("mist", "Mist", "Calm", false, 0xF1F3F4, 0x22292E, 0x2F6F86, false, "classic", "teal", "", M, 12, R, S),
    t("sage", "Sage", "Calm", false, 0xEDF1EA, 0x222A22, 0x4A6E44, false, "paper", "green", "grain", M, 14, R, S),
    t("sand", "Sand", "Calm", false, 0xF4F0E6, 0x2B2821, 0x7A5F2E, false, "paper", "amber", "linen", M, 14, "roomy", S),
    t("pebble", "Pebble", "Calm", true, 0x1F2123, 0xE6E7E5, 0x9FB5AB, true, "cinema", "teal", "grain", M, 10, R, S),
    t("fog", "Fog", "Calm", true, 0x22272B, 0xE3E8EB, 0x8DB4C7, true, "cinema", "blue", "blend", M, 16, "roomy", S),
    t("dune", "Dune", "Calm", true, 0x262320, 0xEAE5DB, 0xC2A66B, true, "cinema", "amber", "grain", M, 12, R, S),
    t("midnight", "Midnight", "Deep", true, 0x0E1524, 0xE4EAF5, 0x5C9DFF, true, "cinema", "blue", "stars", M, 12, R, S),
    t("slate", "Slate", "Deep", true, 0x1B2127, 0xE3E8ED, 0x7FA6C9, true, "cinema", "blue", "slate", M, 8, R, S),
    t("charcoal", "Charcoal", "Deep", true, 0x161616, 0xE8E8E8, 0x9AA5B1, true, "classic", "blue", "", "small", 8, "compact", S),
    t("forest", "Forest", "Deep", true, 0x0F1A15, 0xDDE9E1, 0x5FBF86, true, "cinema", "green", "grain", M, 12, R, S),
    t("ocean", "Ocean", "Deep", true, 0x0B1D24, 0xDCEBF0, 0x3FB6B0, true, "cinema", "teal", "blend", M, 14, R, S),
    t("navy", "Navy", "Deep", true, 0x0F1A33, 0xE2E9F7, 0x7AB0FF, true, "cinema", "blue", "grid", M, 10, R, S),
    t("amber", "Amber glow", "Warm", true, 0x1D1710, 0xF2E8D8, 0xF0A93A, true, "cinema", "amber", "blend", M, 12, R, S),
    t("ochre", "Ochre", "Warm", false, 0xF6F0E1, 0x2A2412, 0x7F5C06, false, "paper", "amber", "linen", M, 10, R, S),
    t("clay", "Clay", "Warm", true, 0x241A15, 0xF0E4DA, 0xC98458, true, "cinema", "amber", "grain", "large", 14, R, S),
    t("honey", "Honey", "Warm", false, 0xFAF3DF, 0x2B2512, 0x8A5E00, false, "paper", "yellow", "dots", M, 16, "roomy", S),
    t("toffee", "Toffee", "Warm", true, 0x2A1F17, 0xF3E6D3, 0xD9A15B, true, "cinema", "amber", "grain", M, 12, R, S),
    t("sepia", "Sepia", "Warm", false, 0xEFE6D2, 0x3A2E1C, 0x7E5019, false, "paper", "amber", "grain", M, 6, R, S),
    t("mint", "Mint", "Fresh", false, 0xEDF7F2, 0x12281F, 0x17725A, false, "classic", "green", "blend", M, 16, R, S),
    t("lagoon", "Lagoon", "Fresh", false, 0xEAF5F5, 0x0F2A2B, 0x0E6E76, false, "classic", "teal", "dots", M, 14, R, S),
    t("sky", "Sky", "Fresh", false, 0xEEF5FB, 0x12263A, 0x1A60AA, false, "classic", "blue", "blend", M, 12, R, S),
    t("lime", "Lime", "Fresh", false, 0xF4F8E8, 0x1F2A10, 0x4C6A0E, false, "paper", "highlighter", "grain", M, 12, R, S),
    t("spring", "Spring", "Fresh", true, 0x0F1F1B, 0xDFF2EA, 0x4ADE9F, true, "cinema", "green", "dots", M, 16, R, S),
    t("glacier", "Glacier", "Fresh", false, 0xF0F6F8, 0x14262D, 0x246E8D, false, "classic", "teal", "blend", M, 10, R, S),
    t("black-white", "Black and white", "High contrast", true, 0x000000, 0xFFFFFF, 0xFFD60A, true, "classic", "yellow", "", M, 4, "compact", "outline"),
    t("white-black", "White and black", "High contrast", false, 0xFFFFFF, 0x000000, 0x0033AA, false, "classic", "blue", "", M, 4, "compact", "outline"),
    t("cyan-night", "Cyan on black", "High contrast", true, 0x000000, 0xFFFFFF, 0x00D0FF, true, "classic", "teal", "", M, 4, R, "mica_large"),
    t("hivis", "Hi-vis green", "High contrast", true, 0x000000, 0xFFFFFF, 0x39E61A, true, "classic", "green", "", M, 4, R, "outline"),
    t("blue-white", "Blue on white", "High contrast", false, 0xFFFFFF, 0x0A0A0A, 0x0A4FD6, false, "classic", "blue", "", M, 6, R, "mica_large"),
    t("graphite", "Graphite", "High contrast", true, 0x111111, 0xFFFFFF, 0xFFB000, true, "classic", "amber", "", M, 4, "compact", "mica_large"),
    t("newsprint", "Newsprint", "Paper and ink", false, 0xECEAE4, 0x1A1A1A, 0x2A5B8A, false, "paper", "blue", "lines", M, 2, "compact", S),
    t("manuscript", "Manuscript", "Paper and ink", false, 0xF7F2E7, 0x2A2118, 0x7A5A1E, false, "paper", "amber", "linen", M, 4, R, S),
    t("fountain", "Fountain pen", "Paper and ink", false, 0xF8F8F5, 0x0F1B3D, 0x1D4ED8, false, "paper", "blue", "", M, 6, R, S),
    t("blackboard", "Blackboard", "Paper and ink", true, 0x1E2A25, 0xEDF1EC, 0xE8D88A, true, "cinema", "yellow", "grain", M, 6, R, S),
    t("vellum", "Vellum", "Paper and ink", false, 0xF3EEDF, 0x33301F, 0x5E6F2C, false, "paper", "green", "grain", M, 8, R, S),
    t("index-card", "Index card", "Paper and ink", false, 0xFBFBF7, 0x1D2433, 0x1F6F5E, false, "paper", "teal", "grid", M, 4, R, S),
    t("noir", "Noir", "Cinema", true, 0x0B0B0C, 0xEDEDED, 0xD4AF37, true, "cinema", "amber", "", M, 6, R, S),
    t("projector", "Projector", "Cinema", true, 0x101010, 0xF2EDE2, 0xF5B83D, true, "cinema", "amber", "blend", "large", 12, "roomy", S),
    t("letterbox", "Letterbox", "Cinema", true, 0x050505, 0xE8E8E8, 0x4FA3A5, true, "cinema", "teal", "", M, 2, R, S),
    t("teal-orange", "Teal and orange", "Cinema", true, 0x0C1A1F, 0xE8F0F2, 0xFF9F43, true, "cinema", "amber", "blend", M, 12, R, S),
    t("aurora", "Aurora", "Cinema", true, 0x0C1620, 0xDFF0F5, 0x5EEAD4, true, "cinema", "teal", "stars", M, 14, R, S),
    t("dusk", "Dusk", "Cinema", true, 0x141821, 0xE6E9F0, 0xF0B35A, true, "cinema", "amber", "blend", "large", 16, "roomy", S),
    t("amber-terminal", "Amber terminal", "Retro", true, 0x120C00, 0xFFB000, 0xFFB000, true, "cinema", "amber", "lines", "small", 0, "compact", "outline"),
    t("phosphor", "Green phosphor", "Retro", true, 0x03120A, 0x7CFF9B, 0x33FF66, true, "cinema", "green", "lines", "small", 0, "compact", "outline"),
    t("olive", "Olive", "Retro", true, 0x1C1F12, 0xE3E6CF, 0xA3B04A, true, "cinema", "green", "grain", M, 4, R, S),
    t("mustard", "Mustard", "Retro", false, 0xF2E8C8, 0x2B2508, 0x7A5E00, false, "paper", "yellow", "dots", M, 4, R, S),
    t("arcade", "Arcade", "Retro", true, 0x0A0F1E, 0xE6ECFF, 0x3DDBD9, true, "cinema", "teal", "grid", M, 2, R, "mica"),
    t("floppy", "Floppy", "Retro", false, 0xDAD7CC, 0x1E1E1E, 0x2F5F8F, false, "classic", "blue", "lines", M, 0, R, S),
    g("g-dusk", "Dusk fade", true, [0x243249, 0x1E3541, 0x1A4046], 0xE6EEF1, 0x7CC4D0, "cinema", "teal"),
    g("g-deep-sea", "Deep sea", true, [0x0E2038, 0x0E2E40, 0x0F3D49], 0xE0EEF2, 0x4FC3C0, "cinema", "teal"),
    g("g-fog-bank", "Fog bank", true, [0x2A3138, 0x2C3842, 0x30404B], 0xE6ECF0, 0x8DB4C7, "cinema", "blue"),
    g("g-amber-hour", "Amber hour", true, [0x3A2A16, 0x32291E, 0x2D2924], 0xF4EBDD, 0xF0A93A, "cinema", "amber"),
    g("g-forest-floor", "Forest floor", true, [0x10261C, 0x1A2A1A, 0x252B17], 0xE2EEDF, 0x8FCB7A, "cinema", "green"),
    g("g-graphite", "Graphite fade", true, [0x1A1C1F, 0x24292F, 0x2E3640], 0xE8EBEE, 0x9AB4CC, "cinema", "blue"),
    g("g-sage-sand", "Sage and sand", false, [0xDCE6D6, 0xE6E9D8, 0xF0EBDC], 0x23291F, 0x4A6E44, "paper", "green"),
    g("g-glacier", "Glacier ice", false, [0xD4E6F0, 0xE6F1F6, 0xF8FBFC], 0x14262D, 0x246E8D, "classic", "teal"),
    g("g-honey", "Honey cream", false, [0xF2DFA8, 0xF6E9C2, 0xFBF3DD], 0x2B2512, 0x7A5400, "paper", "yellow"),
    g("g-ocean-mist", "Ocean mist", false, [0xCFE3E8, 0xDCEBEC, 0xE8F2EE], 0x12292E, 0x0E6E76, "classic", "teal"),
    g("g-tidepool", "Tidepool", false, [0xBFE3DE, 0xD2EEE4, 0xE4F6EC], 0x0F2A24, 0x0F6F5C, "classic", "green"),
    g("g-sky-haze", "Sky haze", false, [0xD8E6F4, 0xE4ECF4, 0xEEF2F6], 0x12263A, 0x1A60AA, "classic", "blue"),
];

/// Every theme: Mica's own, then the community schemes.
pub fn all() -> impl Iterator<Item = &'static Theme> {
    HAND.iter().chain(COMMUNITY.iter())
}

pub fn find(id: &str) -> Option<&'static Theme> {
    all().find(|t| t.id == id)
}

/// The applied theme, if any.
pub fn current(s: &Settings) -> Option<&'static Theme> {
    s.get_raw(KEY).and_then(|v| find(v.as_str()?))
}

/// Write a theme through the normal settings path. The theme key goes last and a change
/// event is always sent, so followers repaint once.
pub fn apply(s: &Settings, t: &Theme) {
    let set = |k: &str, v: serde_json::Value| {
        s.set_raw(k, v);
    };
    set("theme", json!(t.base));
    set("appearance", json!(if t.dark { "dark" } else { "light" }));
    set("accent", json!(t.accent));
    if t.background.is_empty() {
        set("background", json!("off"));
    } else {
        set("background", json!("builtin"));
        set("background_builtin", json!(t.background));
    }
    set("background_dim", json!(t.dim));
    set("background_blur", json!("off"));
    set("card_size", json!(t.card));
    set("thumb_radius", json!(t.radius));
    set("density", json!(t.density));
    set("cursor", json!(t.cursor));
    set(KEY, json!(t.id));
    s.touch(KEY);
}

/// The first launch of the version with Stone moves people who already have Mica to Stone,
/// once; their own background picture stays. New users already have Stone as the default.
pub fn switch_to_stone_once(s: &Settings, existing_user: bool) {
    if s.get_raw("stone_switched") == Some(json!(true)) {
        return;
    }
    if existing_user && let Some(t) = find("stone") {
        let keep: Vec<_> = (s.get_raw("background") == Some(json!("picture")))
            .then(|| {
                ["background", "background_dim", "background_blur"]
                    .map(|k| (k, s.get_raw(k).unwrap_or_default()))
            })
            .into_iter()
            .flatten()
            .collect();
        apply(s, t);
        for (k, v) in keep {
            s.set_raw(k, v);
        }
    }
    s.set_raw("stone_switched", json!(true));
}

/// The look settings a theme writes, back to their defaults (not shortcuts, sidebar or
/// anything else in a look file).
pub fn reset(s: &Settings) {
    for k in [
        "theme",
        "appearance",
        "accent",
        "background",
        "background_dim",
        "background_blur",
        "card_size",
        "thumb_radius",
        "density",
        "cursor",
        KEY,
    ] {
        if let Some(d) = crate::settings::default_value(k) {
            s.set_raw(k, d);
        }
    }
    s.touch(KEY);
}

#[cfg(test)]
#[allow(dead_code)]
#[path = "../../mica-app/build/tokens.rs"]
mod tokens;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::MemoryBackend;
    use serde_json::Value;

    use super::tokens;

    #[test]
    fn stone_is_the_default_and_existing_users_switch_once() {
        let fresh = Settings::new(MemoryBackend::default());
        assert_eq!(current(&fresh).map(|t| t.id), Some("stone"));
        assert_eq!(fresh.get_raw("background"), Some(json!("builtin")));
        assert_eq!(fresh.get_raw("background_builtin"), Some(json!("rock")));

        let old = Settings::new(MemoryBackend::default());
        old.set_raw("theme_preset", json!("mist"));
        old.set_raw("background", json!("picture"));
        old.set_raw("background_blur", json!("light"));
        switch_to_stone_once(&old, true);
        assert_eq!(current(&old).map(|t| t.id), Some("stone"));
        assert_eq!(old.get_raw("background"), Some(json!("picture")));
        assert_eq!(
            old.get_raw("background_dim"),
            Some(json!(30)),
            "unset dim stays 30"
        );
        assert_eq!(old.get_raw("background_blur"), Some(json!("light")));
        old.set_raw("theme_preset", json!("mist"));
        switch_to_stone_once(&old, true);
        assert_eq!(current(&old).map(|t| t.id), Some("mist"), "only once");
    }

    #[test]
    fn there_are_enough_themes_in_eight_groups_with_unique_ids() {
        assert!(HAND.len() >= 40, "{} hand-made themes", HAND.len());
        let mut ids: Vec<_> = all().map(|t| t.id).collect();
        let n = ids.len();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), n, "ids are unique");
        for g in GROUPS {
            assert!(HAND.iter().filter(|t| t.group == g).count() >= 5, "{g}");
        }
        assert!(HAND.iter().all(|t| GROUPS.contains(&t.group)));
    }

    #[test]
    fn every_palette_meets_contrast_and_the_colour_bans() {
        for t in all() {
            let who = t.id;
            for (fg, name) in [(t.ink, "ink"), (t.mute, "mute")] {
                for (back, b) in [(t.bg, "bg"), (t.soft, "soft")] {
                    let c = tokens::contrast(fg, back);
                    assert!(c >= 4.5, "{who}: {name} on {b} is {c:.2}:1");
                }
            }
            for (i, stop) in t.grad.into_iter().enumerate().filter(|(_, c)| *c != 0) {
                for (fg, name, min) in [
                    (t.ink, "ink", 4.5),
                    (t.mute, "mute", 4.5),
                    (t.acc, "accent", 3.0),
                ] {
                    let c = tokens::contrast(fg, stop);
                    assert!(c >= min, "{who}: {name} on stop {i} is {c:.2}:1");
                }
            }
            for (back, b) in [(t.bg, "bg"), (t.soft, "soft")] {
                let c = tokens::contrast(t.acc, back);
                assert!(c >= 3.0, "{who}: accent on {b} is {c:.2}:1");
            }
            let c = tokens::contrast(t.on_acc, t.acc);
            assert!(c >= 4.5, "{who}: on-accent is {c:.2}:1");
            for (col, name) in [
                (t.bg, "bg"),
                (t.soft, "soft"),
                (t.line, "line"),
                (t.hov, "hov"),
                (t.acc, "accent"),
            ]
            .into_iter()
            .chain(t.grad.map(|c| (c, "gradient stop")))
            {
                assert_eq!(tokens::banned_hue(col), None, "{who}: {name} {col:06X}");
            }
        }
    }

    #[test]
    fn community_themes_are_filtered_and_credited() {
        eprintln!(
            "base16: {} of {} vendored schemes pass the filter",
            COMMUNITY.len(),
            SCHEMES_TOTAL
        );
        assert!(COMMUNITY.len() >= 100, "{}", COMMUNITY.len());
        assert!(COMMUNITY.iter().all(|t| !t.author.is_empty()));
        assert!(COMMUNITY.iter().all(|t| !t.author.contains(['<', '('])));
    }

    #[test]
    fn applying_a_theme_writes_look_settings_every_value_is_accepted() {
        let s = Settings::new(MemoryBackend::default());
        let t = find("midnight").expect("theme");
        apply(&s, t);
        assert_eq!(s.get_raw("appearance"), Some(json!("dark")));
        assert_eq!(s.get_raw("accent"), Some(json!("blue")));
        assert_eq!(s.get_raw("background"), Some(json!("builtin")));
        assert_eq!(s.get_raw("background_builtin"), Some(json!("stars")));
        assert_eq!(current(&s).map(|t| t.id), Some("midnight"));
        for t in all() {
            let s = Settings::new(MemoryBackend::default());
            apply(&s, t);
            for (k, v) in [
                ("theme", Value::from(t.base)),
                ("accent", Value::from(t.accent)),
                ("density", Value::from(t.density)),
                ("cursor", Value::from(t.cursor)),
                ("card_size", Value::from(t.card)),
                ("thumb_radius", Value::from(t.radius)),
            ] {
                assert_eq!(s.get_raw(k), Some(v), "{}: {k} accepted", t.id);
            }
        }
    }
}
