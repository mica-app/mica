//! Design tokens (`design/tokens.json`): checks and Rust generation. Shared by
//! `mica-app/build.rs` (the build fails on a problem) and `cargo xtask gate contrast`,
//! through `#[path]`, so both apply the same rules.

use serde_json::Value;
use std::fmt::Write;

/// WCAG 2.2 AA for body text.
pub const TEXT_MIN: f64 = 4.5;

pub fn hex(s: &str) -> Result<u32, String> {
    s.strip_prefix('#')
        .filter(|h| h.len() == 6 && h.bytes().all(|b| b.is_ascii_hexdigit()))
        .and_then(|h| u32::from_str_radix(h, 16).ok())
        .ok_or_else(|| format!("not a #RRGGBB colour: {s:?}"))
}

fn channels(c: u32) -> [f64; 3] {
    [(c >> 16) & 0xFF, (c >> 8) & 0xFF, c & 0xFF].map(|v| v as f64 / 255.0)
}

fn luminance(c: u32) -> f64 {
    let [r, g, b] = channels(c).map(|v| {
        if v <= 0.04045 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    });
    0.2126 * r + 0.7152 * g + 0.0722 * b
}

/// WCAG contrast ratio, 1 to 21.
pub fn contrast(a: u32, b: u32) -> f64 {
    let (x, y) = (luminance(a), luminance(b));
    (x.max(y) + 0.05) / (x.min(y) + 0.05)
}

/// Hue in degrees, saturation and lightness (HSL), for the banned-colour rule.
fn hsl(c: u32) -> (f64, f64, f64) {
    let [r, g, b] = channels(c);
    let (max, min) = (r.max(g).max(b), r.min(g).min(b));
    let l = (max + min) / 2.0;
    let d = max - min;
    if d == 0.0 {
        return (0.0, 0.0, l);
    }
    let s = d / (1.0 - (2.0 * l - 1.0).abs());
    let h = if max == r {
        60.0 * (((g - b) / d).rem_euclid(6.0))
    } else if max == g {
        60.0 * ((b - r) / d + 2.0)
    } else {
        60.0 * ((r - g) / d + 4.0)
    };
    (h, s, l)
}

/// AGENTS.md rule 5: no red, pink, rose, magenta, salmon, peach, purple or indigo.
/// Greys and near-black or near-white colours have no meaningful hue and pass.
pub fn banned_hue(c: u32) -> Option<&'static str> {
    let (h, s, l) = hsl(c);
    if s < 0.25 || !(0.12..=0.92).contains(&l) {
        return None;
    }
    if !(18.0..330.0).contains(&h) {
        Some("red, pink, rose or magenta")
    } else if (250.0..330.0).contains(&h) {
        Some("purple, indigo or magenta")
    } else if h < 40.0 && l > 0.72 && s > 0.4 {
        Some("peach or salmon")
    } else {
        None
    }
}

fn color(v: &Value, what: &str, problems: &mut Vec<String>) -> u32 {
    match v.as_str().map(hex) {
        Some(Ok(c)) => {
            if let Some(b) = banned_hue(c) {
                problems.push(format!("{what} #{c:06X} is {b}, a banned colour"));
            }
            c
        }
        Some(Err(e)) => {
            problems.push(format!("{what}: {e}"));
            0
        }
        None => {
            problems.push(format!("{what}: missing"));
            0
        }
    }
}

fn need(problems: &mut Vec<String>, what: String, ratio: f64, min: f64) {
    if ratio < min {
        problems.push(format!("{what}: {ratio:.2}:1, needs {min}:1"));
    }
}

pub const MODES: [&str; 2] = ["dark", "light"];
const FIXED: [&str; 5] = [
    "badge_bg",
    "badge_ink",
    "player_controls",
    "scrim",
    "sponsor",
];
pub const THEMES: [&str; 3] = ["cinema", "paper", "classic"];
pub const ROLES: [&str; 6] = ["bg", "ink", "mute", "line", "soft", "hov"];

/// Every problem with the tokens: missing or malformed values, banned colours, and text
/// pairs below 4.5:1 (ink and mute on bg and soft; on-accent on accent; tile glyphs).
pub fn check(t: &Value) -> Vec<String> {
    let mut p = vec![];
    for theme in THEMES {
        for mode in MODES {
            let pal = &t["palettes"][theme][mode];
            let c = |role: &str, p: &mut Vec<String>| {
                color(&pal[role], &format!("{theme} {mode} {role}"), p)
            };
            let [bg, ink, mute, _line, soft, _hov] = ROLES.map(|r| c(r, &mut p));
            for (fg, fg_name) in [(ink, "ink"), (mute, "mute")] {
                for (back, back_name) in [(bg, "bg"), (soft, "soft")] {
                    let what = format!("{theme} {mode}: {fg_name} on {back_name}");
                    need(&mut p, what, contrast(fg, back), TEXT_MIN);
                }
            }
        }
    }
    let accents = t["accents"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    if accents.len() != 6 {
        p.push(format!(
            "accents: {} entries, DESIGN.md has 6",
            accents.len()
        ));
    }
    let mut names = std::collections::HashSet::new();
    for a in accents {
        let name = a["name"].as_str().unwrap_or("?");
        if !names.insert(name) {
            p.push(format!("accent {name}: name used twice"));
        }
        match &a["default_for"] {
            Value::Null => {}
            Value::String(t) if THEMES.contains(&t.as_str()) => {}
            other => p.push(format!("accent {name}: default_for {other} is not a theme")),
        }
        let acc = color(&a["acc"], &format!("accent {name}"), &mut p);
        let on = color(&a["on_acc"], &format!("accent {name} on_acc"), &mut p);
        need(
            &mut p,
            format!("accent {name}: text on accent"),
            contrast(on, acc),
            TEXT_MIN,
        );
    }
    for theme in THEMES {
        let n = accents.iter().filter(|a| a["default_for"] == theme).count();
        if n != 1 {
            p.push(format!(
                "theme {theme}: {n} default accents, needs exactly 1"
            ));
        }
    }
    let tiles = t["tiles"].as_array().map(Vec::as_slice).unwrap_or_default();
    if tiles.len() != 8 {
        p.push(format!(
            "tiles: {} entries, Settings has 8 panes",
            tiles.len()
        ));
    }
    for tile in tiles {
        let pane = tile["pane"].as_str().unwrap_or("?");
        let fill = color(&tile["fill"], &format!("tile {pane}"), &mut p);
        let glyph = color(&tile["glyph"], &format!("tile {pane} glyph"), &mut p);
        need(
            &mut p,
            format!("tile {pane}: glyph on fill"),
            contrast(glyph, fill),
            TEXT_MIN,
        );
    }
    let [badge_bg, badge_ink, ..] =
        FIXED.map(|k| color(&t["fixed"][k], &format!("fixed {k}"), &mut p));
    need(
        &mut p,
        "badge text on badge".into(),
        contrast(badge_ink, badge_bg),
        TEXT_MIN,
    );
    for k in ["badge_bg_alpha", "scrim_alpha"] {
        if !t["fixed"][k]
            .as_f64()
            .is_some_and(|a| (0.0..=1.0).contains(&a))
        {
            p.push(format!("fixed {k}: needs a number from 0 to 1"));
        }
    }
    let styles = t["type"].as_array().map(Vec::as_slice).unwrap_or_default();
    if styles.is_empty() {
        p.push("type: missing".into());
    }
    for s in styles {
        let name = s["name"].as_str().unwrap_or("?");
        if !s["weight"].as_u64().is_some_and(|w| w == 400 || w == 600) {
            p.push(format!(
                "type {name}: weight must be 400 or 600 (DESIGN.md §3)"
            ));
        }
        for k in ["size", "line"] {
            if !s[k].as_f64().is_some_and(|v| v > 0.0) {
                p.push(format!("type {name}: {k} must be a positive number"));
            }
        }
    }
    let positive = |v: &Value| v.as_f64().is_some_and(|n| n > 0.0);
    if !t["space"]
        .as_array()
        .is_some_and(|a| !a.is_empty() && a.iter().all(positive))
    {
        p.push("space: needs positive numbers".into());
    }
    for k in ["layout", "radius"] {
        match t[k].as_object() {
            Some(m) if m.values().all(positive) => {}
            _ => p.push(format!("{k}: needs positive numbers")),
        }
    }
    p
}

fn ident(s: &str) -> String {
    s.to_ascii_uppercase()
}

fn num(v: &Value, what: &str) -> Result<f64, String> {
    v.as_f64().ok_or_else(|| format!("{what}: not a number"))
}

fn col(v: &Value, what: &str) -> Result<u32, String> {
    hex(v.as_str().ok_or_else(|| format!("{what}: missing"))?)
}

/// Rust source for `tokens.rs`. Call after [`check`] found no problems.
pub fn generate(t: &Value) -> Result<String, String> {
    let mut o = String::from(
        "// Generated from design/tokens.json by mica-app/build.rs. Do not edit.\n\n\
         #[derive(Debug, Clone, Copy, PartialEq, Eq)]\n\
         pub struct Palette { pub bg: u32, pub ink: u32, pub mute: u32, pub line: u32, pub soft: u32, pub hov: u32 }\n\n\
         #[derive(Debug, Clone, Copy, PartialEq, Eq)]\n\
         pub struct Accent { pub name: &'static str, pub acc: u32, pub on_acc: u32, pub default_for: Option<&'static str> }\n\n\
         #[derive(Debug, Clone, Copy, PartialEq, Eq)]\n\
         pub struct Tile { pub pane: &'static str, pub fill: u32, pub glyph: u32 }\n\n\
         #[derive(Debug, Clone, Copy, PartialEq)]\n\
         pub struct TypeStyle { pub size: f64, pub line_height: f64, pub weight: u16, pub tracking_em: f64 }\n\n",
    );
    let w = |o: &mut String, s: String| o.push_str(&s);

    w(
        &mut o,
        "/// (theme, mode, palette) for the 6 built-in palettes.\n".into(),
    );
    w(
        &mut o,
        "pub const PALETTES: [(&str, &str, Palette); 6] = [\n".into(),
    );
    for theme in THEMES {
        for mode in MODES {
            let pal = &t["palettes"][theme][mode];
            let mut fields = String::new();
            for r in ROLES {
                let c = col(&pal[r], &format!("{theme} {mode} {r}"))?;
                let _ = write!(fields, "{r}: 0x{c:06X}, ");
            }
            w(
                &mut o,
                format!("    (\"{theme}\", \"{mode}\", Palette {{ {fields}}}),\n"),
            );
        }
    }
    o.push_str("];\n\n");

    let accents = t["accents"].as_array().ok_or("accents: missing")?;
    w(
        &mut o,
        format!("pub const ACCENTS: [Accent; {}] = [\n", accents.len()),
    );
    for a in accents {
        let name = a["name"].as_str().ok_or("accent name")?;
        let def = match a["default_for"].as_str() {
            Some(t) => format!("Some(\"{t}\")"),
            None => "None".into(),
        };
        w(
            &mut o,
            format!(
                "    Accent {{ name: \"{name}\", acc: 0x{:06X}, on_acc: 0x{:06X}, default_for: {def} }},\n",
                col(&a["acc"], name)?,
                col(&a["on_acc"], name)?
            ),
        );
    }
    o.push_str("];\n\n");

    let tiles = t["tiles"].as_array().ok_or("tiles: missing")?;
    w(
        &mut o,
        format!(
            "/// Settings pane icon tiles, in sidebar order.\npub const TILES: [Tile; {}] = [\n",
            tiles.len()
        ),
    );
    for tile in tiles {
        let pane = tile["pane"].as_str().ok_or("tile pane")?;
        w(
            &mut o,
            format!(
                "    Tile {{ pane: \"{pane}\", fill: 0x{:06X}, glyph: 0x{:06X} }},\n",
                col(&tile["fill"], pane)?,
                col(&tile["glyph"], pane)?
            ),
        );
    }
    o.push_str("];\n\n/// Same in every theme: these sit on video.\npub mod fixed {\n");
    let f = &t["fixed"];
    for k in FIXED {
        w(
            &mut o,
            format!(
                "    pub const {}: u32 = 0x{:06X};\n",
                ident(k),
                col(&f[k], k)?
            ),
        );
    }
    for k in ["badge_bg_alpha", "scrim_alpha"] {
        w(
            &mut o,
            format!("    pub const {}: f64 = {:?};\n", ident(k), num(&f[k], k)?),
        );
    }
    o.push_str("}\n\n/// Type scale (DESIGN.md §3) at the default text size.\npub mod text {\n    use super::TypeStyle;\n");
    for s in t["type"].as_array().ok_or("type: missing")? {
        let name = s["name"].as_str().ok_or("type name")?;
        w(
            &mut o,
            format!(
                "    pub const {}: TypeStyle = TypeStyle {{ size: {:?}, line_height: {:?}, weight: {}, tracking_em: {:?} }};\n",
                ident(name),
                num(&s["size"], name)?,
                num(&s["line"], name)?,
                s["weight"]
                    .as_u64()
                    .and_then(|w| u16::try_from(w).ok())
                    .ok_or("type weight")?,
                num(&s["tracking"], name)?
            ),
        );
    }
    o.push_str("}\n\n");
    let space: Vec<String> = t["space"]
        .as_array()
        .ok_or("space: missing")?
        .iter()
        .map(|v| num(v, "space").map(|n| format!("{n:?}")))
        .collect::<Result<_, _>>()?;
    w(
        &mut o,
        format!(
            "/// Spacing scale in points.\npub const SPACE: [f64; {}] = [{}];\n\n",
            space.len(),
            space.join(", ")
        ),
    );
    for (module, doc) in [
        ("layout", "Fixed sizes in points (DESIGN.md §4)."),
        ("radius", "Corner radii in points."),
    ] {
        w(&mut o, format!("/// {doc}\npub mod {module} {{\n"));
        let m = t[module]
            .as_object()
            .ok_or_else(|| format!("{module}: missing"))?;
        for (k, v) in m {
            w(
                &mut o,
                format!("    pub const {}: f64 = {:?};\n", ident(k), num(v, k)?),
            );
        }
        o.push_str("}\n\n");
    }
    Ok(o)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn contrast_matches_wcag_examples() {
        assert!((contrast(0x000000, 0xFFFFFF) - 21.0).abs() < 1e-9);
        assert!((contrast(0x777777, 0xFFFFFF) - 4.48).abs() < 0.01);
        assert_eq!(contrast(0x123456, 0x123456), 1.0);
    }

    #[test]
    fn banned_colours_are_caught() {
        for (c, why) in [
            (0xFF0000, "red"),
            (0xE91E63, "pink"),
            (0xFF00FF, "magenta"),
            (0x8E44AD, "purple"),
            (0x4B0082, "indigo"),
            (0xFFDAB9, "peach"),
            (0xFA8072, "salmon"),
        ] {
            assert!(banned_hue(c).is_some(), "{why} #{c:06X} passed");
        }
        for c in [
            0xE8A33D, 0x0A84FF, 0x1F9E8F, 0x3FA34D, 0xF2C230, 0xD7F25B, 0x111417, 0xFFFFFF,
            0x6B7680, 0xA26813,
        ] {
            assert!(banned_hue(c).is_none(), "#{c:06X} flagged");
        }
    }

    #[test]
    fn a_low_contrast_pair_is_reported() {
        let mut t: Value =
            serde_json::from_str(include_str!("../../../design/tokens.json")).unwrap();
        assert!(check(&t).is_empty(), "{:?}", check(&t));
        t["accents"][2]["on_acc"] = "#FFFFFF".into();
        t["tiles"][3]["fill"] = "#E8A33D".into();
        t["palettes"]["paper"]["light"]["mute"] = "#B0B5B2".into();
        let p = check(&t);
        assert_eq!(p.len(), 4, "{p:?}");
        assert!(
            p.iter()
                .any(|x| x.starts_with("accent blue: text on accent"))
        );
        assert!(p.iter().any(|x| x.starts_with("tile addons")));
    }

    #[test]
    fn generated_source_has_every_group() {
        let t: Value = serde_json::from_str(include_str!("../../../design/tokens.json")).unwrap();
        let src = generate(&t).unwrap();
        for s in [
            "PALETTES: [(&str, &str, Palette); 6]",
            "ACCENTS: [Accent; 6]",
            "TILES: [Tile; 8]",
            "pub const DISPLAY: TypeStyle",
            "pub const TOP_BAR: f64 = 56.0",
            "pub const CARD: f64 = 12.0",
            "SPACE: [f64; 11]",
        ] {
            assert!(src.contains(s), "{s}");
        }
    }

    #[test]
    fn malformed_values_and_accent_defaults_are_reported() {
        assert!(hex("#+12345").is_err());
        let mut t: Value =
            serde_json::from_str(include_str!("../../../design/tokens.json")).unwrap();
        t["accents"][3]["default_for"] = "cinema".into();
        t["accents"][4]["name"] = "teal".into();
        t["type"][0]["weight"] = 700.into();
        t["fixed"]["scrim_alpha"] = 1.5.into();
        t["layout"]["top_bar"] = 0.into();
        let p = check(&t);
        for want in [
            "theme cinema: 2 default accents",
            "accent teal: name used twice",
            "type display: weight",
            "fixed scrim_alpha",
            "layout: needs positive",
        ] {
            assert!(p.iter().any(|x| x.starts_with(want)), "{want}: {p:?}");
        }
    }
}
