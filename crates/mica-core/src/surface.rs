//! The Look: surfaces (one grey channel each), the colours that tint them, and the palette
//! a choice gives. A surface is a mask between the colour's ground and its highlight, so a
//! colour costs no memory; only the chosen surface is ever loaded.

use serde_json::json;

use crate::settings::Settings;

/// Which surface (or plain / own picture) is chosen, which colour, how strong.
pub const SURFACE_KEY: &str = "look_surface";
pub const COLOUR_KEY: &str = "look_colour";
pub const STRENGTH_KEY: &str = "look_strength";
/// Text on an own picture: "light" or "dark".
pub const TEXT_KEY: &str = "picture_text";
/// A picture is softened by a third.
pub const PICTURE_SOFTEN: u8 = 33;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Surface {
    pub id: &'static str,
    pub name: &'static str,
    pub light: bool,
    /// The grey value that 99 % of a dark surface stays under (of a light one, above),
    /// plus 3 for the JPEG. Text contrast is checked against it.
    pub extreme: u8,
}

const fn s(id: &'static str, name: &'static str, light: bool, extreme: u8) -> Surface {
    Surface {
        id,
        name,
        light,
        extreme,
    }
}

pub const DARK: [Surface; 8] = [
    s("rock", "Black rock", false, 55),
    s("dunes", "Night dunes", false, 71),
    s("ice", "Cracked ice", false, 60),
    s("moon", "Moon", false, 64),
    s("marble", "Black marble", false, 80),
    s("slate", "Slate", false, 52),
    s("flakes", "Mica", false, 42),
    s("water", "Night sea", false, 102),
];
pub const LIGHT: [Surface; 6] = [
    s("chalk", "Chalk", true, 193),
    s("salt", "Salt dunes", true, 196),
    s("snow", "Snow craters", true, 202),
    s("carrara", "White marble", true, 153),
    s("frost", "Frost", true, 164),
    s("paper", "Paper", true, 218),
];
pub const BLACK: Surface = s("black", "Plain black", false, 11);
pub const WHITE: Surface = s("white", "Plain white", true, 241);
pub const OWN: &str = "own";

pub fn find(id: &str) -> Option<Surface> {
    DARK.iter()
        .chain(LIGHT.iter())
        .copied()
        .chain([BLACK, WHITE])
        .find(|x| x.id == id)
}

/// Whether the surface has a picture (plain black and white do not).
pub fn has_picture(sf: &Surface) -> bool {
    sf.id != BLACK.id && sf.id != WHITE.id
}

pub type Rgb = [u8; 3];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Colour {
    pub id: &'static str,
    pub name: &'static str,
    pub ground: Rgb,
    pub high: Rgb,
    pub paper: Rgb,
    pub shade: Rgb,
}

const fn c(id: &'static str, name: &'static str, g: Rgb, h: Rgb, p: Rgb, sh: Rgb) -> Colour {
    Colour {
        id,
        name,
        ground: g,
        high: h,
        paper: p,
        shade: sh,
    }
}

/// "none" is not in the list: it keeps the surface grey.
pub const COLOURS: [Colour; 7] = [
    c(
        "ocean",
        "Ocean",
        [4, 14, 25],
        [82, 160, 216],
        [236, 243, 249],
        [128, 170, 200],
    ),
    c(
        "teal",
        "Teal",
        [3, 18, 20],
        [66, 178, 172],
        [234, 245, 244],
        [122, 178, 174],
    ),
    c(
        "forest",
        "Forest",
        [6, 18, 10],
        [104, 170, 108],
        [238, 245, 238],
        [138, 176, 140],
    ),
    c(
        "olive",
        "Olive",
        [16, 17, 6],
        [172, 172, 90],
        [245, 245, 234],
        [174, 174, 122],
    ),
    c(
        "gold",
        "Gold",
        [20, 14, 3],
        [222, 172, 66],
        [250, 245, 232],
        [206, 176, 112],
    ),
    c(
        "copper",
        "Copper",
        [20, 12, 6],
        [204, 132, 72],
        [248, 242, 234],
        [196, 160, 124],
    ),
    c(
        "steel",
        "Steel",
        [11, 15, 20],
        [146, 168, 192],
        [240, 243, 246],
        [150, 164, 180],
    ),
];

pub fn colour(id: &str) -> Option<Colour> {
    COLOURS.iter().copied().find(|x| x.id == id)
}

pub const DARK_GROUND: u32 = 0x0B0B0B;
pub const LIGHT_GROUND: u32 = 0xF1F1EF;
pub const DARK_INK: u32 = 0xF5F5F5;
pub const LIGHT_INK: u32 = 0x141414;

pub fn hex(c: Rgb) -> u32 {
    u32::from(c[0]) << 16 | u32::from(c[1]) << 8 | u32::from(c[2])
}

/// How much of the highlight (dark) or shade (light) a grey value shows, 0..=255.
pub fn mask_alpha(light: bool, v: u8) -> u8 {
    let v = f64::from(v);
    let t = if light {
        ((250.0 - v) / 104.0).clamp(0.0, 1.0)
    } else {
        (v / 255.0 * 1.2).min(1.0)
    };
    (t * 255.0).round() as u8
}

/// The 256-entry table that turns a surface's grey into the mask.
pub fn mask_table(light: bool) -> [u8; 256] {
    let mut t = [0u8; 256];
    for (v, o) in t.iter_mut().enumerate() {
        *o = mask_alpha(light, v as u8);
    }
    t
}

fn lerp(a: Rgb, b: Rgb, t: f64) -> Rgb {
    let m = |i: usize| (f64::from(a[i]) + (f64::from(b[i]) - f64::from(a[i])) * t).round() as u8;
    [m(0), m(1), m(2)]
}

/// What a choice looks like. `fill` is the layer colour the mask shows over `bg` (None:
/// the grey picture is drawn as it is).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Colours {
    pub light: bool,
    pub bg: u32,
    pub fill: Option<u32>,
    pub ink: u32,
    pub mute: u32,
    pub line: u32,
    pub soft: u32,
    pub hov: u32,
}

fn mix(a: u32, b: u32, pct: u32) -> u32 {
    let ch = |s: u32| ((((a >> s) & 255) * (100 - pct) + ((b >> s) & 255) * pct + 50) / 100) << s;
    ch(16) | ch(8) | ch(0)
}

/// Colours for a surface id ("own" and unknown ids count as plain dark) and a colour id.
pub fn colours(surface: &str, colour_id: &str, own_dark_text: bool) -> Colours {
    let sf = find(surface);
    let light = match sf {
        Some(sf) => sf.light,
        None => own_dark_text,
    };
    let tint = colour(colour_id).filter(|_| sf.is_some_and(|x| has_picture(&x)));
    let (bg, fill) = match (tint, light) {
        (Some(c), false) => (hex(c.ground), Some(hex(c.high))),
        (Some(c), true) => (
            hex([
                (f64::from(c.paper[0]) * 0.97) as u8,
                (f64::from(c.paper[1]) * 0.97) as u8,
                (f64::from(c.paper[2]) * 0.97) as u8,
            ]),
            Some(hex(c.shade)),
        ),
        (None, false) => (DARK_GROUND, None),
        (None, true) => (LIGHT_GROUND, None),
    };
    let ink = if light { LIGHT_INK } else { DARK_INK };
    Colours {
        light,
        bg,
        fill,
        ink,
        mute: mix(bg, ink, if light { 80 } else { 84 }),
        line: mix(bg, ink, 16),
        soft: mix(bg, ink, 6),
        hov: mix(bg, ink, 11),
    }
}

/// The pixel colour a surface shows at its extreme grey value (the hardest place for text).
pub fn worst_pixel(sf: &Surface, colour_id: &str) -> u32 {
    let t = f64::from(mask_alpha(sf.light, sf.extreme)) / 255.0;
    match colour(colour_id) {
        Some(c) if sf.light => hex(lerp(c.paper, c.shade, t)),
        Some(c) => hex(lerp(c.ground, c.high, t)),
        None => {
            let g = sf.extreme;
            hex([g, g, g])
        }
    }
}

/// Write a surface choice. Surfaces and plain colours go through the Stone preset, which
/// takes its colours from these settings; a light one turns the whole app light.
pub fn apply_surface(s: &Settings, id: &str) -> bool {
    let Some(sf) = find(id) else { return false };
    let set = |k: &str, v: serde_json::Value| {
        s.set_raw(k, v);
    };
    set("theme_preset", json!("stone"));
    set("appearance", json!(if sf.light { "light" } else { "dark" }));
    if has_picture(&sf) {
        set("background", json!("builtin"));
        set("background_builtin", json!("rock"));
    } else {
        set("background", json!("off"));
    }
    set(SURFACE_KEY, json!(id));
    s.touch(SURFACE_KEY);
    true
}

/// Write a colour choice ("none" or one of [`COLOURS`]). A picture of one's own cannot be
/// tinted, so the colour moves to the rock, as on the design page.
pub fn apply_colour(s: &Settings, id: &str) -> bool {
    if id != "none" && colour(id).is_none() {
        return false;
    }
    s.set_raw(COLOUR_KEY, json!(id));
    let own = s.get_raw(SURFACE_KEY) == Some(json!(OWN));
    if own && id != "none" {
        return apply_surface(s, "rock");
    }
    s.touch(COLOUR_KEY);
    true
}

/// Write an own picture: softened by a third, text light or dark by `bright` (mean
/// brightness 0..=255 of the picture).
pub fn apply_picture(s: &Settings, path: &str, bright: u8) {
    let light = text_is_dark(bright);
    let set = |k: &str, v: serde_json::Value| {
        s.set_raw(k, v);
    };
    set("theme_preset", json!("stone"));
    set("background_picture", json!(path));
    set("background", json!("picture"));
    set("background_dim", json!(PICTURE_SOFTEN));
    set("background_blur", json!("off"));
    set(TEXT_KEY, json!(if light { "dark" } else { "light" }));
    set("appearance", json!(if light { "light" } else { "dark" }));
    set(SURFACE_KEY, json!(OWN));
    set(COLOUR_KEY, json!("none"));
    s.touch(SURFACE_KEY);
}

/// A bright picture gets dark text.
pub fn text_is_dark(bright: u8) -> bool {
    bright > 140
}

/// Text on an own picture, changed by hand.
pub fn set_picture_text(s: &Settings, dark_text: bool) {
    s.set_raw(TEXT_KEY, json!(if dark_text { "dark" } else { "light" }));
    s.set_raw(
        "appearance",
        json!(if dark_text { "light" } else { "dark" }),
    );
    s.touch(TEXT_KEY);
}

/// WCAG contrast ratio of two colours.
pub fn contrast(a: u32, b: u32) -> f64 {
    let lum = |c: u32| {
        let ch = |s: u32| {
            let v = f64::from((c >> s) & 0xFF) / 255.0;
            if v <= 0.03928 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * ch(16) + 0.7152 * ch(8) + 0.0722 * ch(0)
    };
    let (x, y) = (lum(a), lum(b));
    (x.max(y) + 0.05) / (x.min(y) + 0.05)
}

/// Every surface x colour whose text fails: ink must read on the hardest place (4.5:1) and
/// well on the ground (7:1); secondary text on the ground (4.5:1) and, at the hardest place
/// (a vein or a glint), 3:1. Empty when all pass. Used by the tests and `gate contrast`.
pub fn contrast_problems() -> Vec<String> {
    let mut out = vec![];
    let mut ids = vec!["none"];
    ids.extend(COLOURS.iter().map(|c| c.id));
    for sf in DARK
        .iter()
        .chain(LIGHT.iter())
        .copied()
        .chain([BLACK, WHITE])
    {
        for col in &ids {
            let k = colours(sf.id, col, false);
            let px = if has_picture(&sf) {
                worst_pixel(&sf, col)
            } else {
                k.bg
            };
            for (name, fg, under, min) in [
                ("ink at the hardest place", k.ink, px, 4.5),
                ("ink on the ground", k.ink, k.bg, 7.0),
                ("mute on the ground", k.mute, k.bg, 4.5),
                ("mute at the hardest place", k.mute, px, 3.0),
            ] {
                let r = contrast(fg, under);
                if r < min {
                    out.push(format!(
                        "{} + {col}: {name} is {r:.2}:1 (needs {min})",
                        sf.id
                    ));
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::MemoryBackend;

    #[test]
    fn text_passes_on_every_surface_and_colour() {
        let p = contrast_problems();
        assert!(p.is_empty(), "{p:#?}");
    }

    #[test]
    fn masks_run_from_ground_to_highlight() {
        assert_eq!(mask_alpha(false, 0), 0);
        assert_eq!(mask_alpha(false, 255), 255);
        assert_eq!(mask_alpha(true, 250), 0);
        assert_eq!(mask_alpha(true, 146), 255);
        assert_eq!(mask_table(false)[255], 255);
    }

    #[test]
    fn a_light_surface_turns_the_app_light_and_a_picture_follows_its_brightness() {
        let s = Settings::new(MemoryBackend::default());
        assert!(apply_surface(&s, "chalk"));
        assert_eq!(s.get_raw("appearance"), Some(json!("light")));
        assert_eq!(s.get_raw("theme_preset"), Some(json!("stone")));
        assert!(apply_surface(&s, "black"));
        assert_eq!(s.get_raw("background"), Some(json!("off")));
        assert!(!apply_surface(&s, "nope"));
        apply_picture(&s, "/x.jpg", 200);
        assert_eq!(s.get_raw(TEXT_KEY), Some(json!("dark")));
        assert_eq!(s.get_raw("background_dim"), Some(json!(33)));
        // a colour cannot tint a picture: it moves to the rock
        assert!(apply_colour(&s, "gold"));
        assert_eq!(s.get_raw(SURFACE_KEY), Some(json!("rock")));
        assert!(!apply_colour(&s, "pink"));
    }

    #[test]
    fn no_banned_hue_in_the_colours() {
        for c in COLOURS {
            for rgb in [c.ground, c.high, c.paper, c.shade] {
                let [r, g, b] = rgb.map(i32::from);
                assert!(!(r > g + 12 && b > g + 12), "{} is purple or pink", c.id);
                assert!(
                    !(r > g + 40 && r > b + 40 && g < 120 && b < 120),
                    "{} is red",
                    c.id
                );
            }
        }
    }
}
