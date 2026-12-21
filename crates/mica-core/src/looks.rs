//! Looks: the one idea behind themes and backgrounds. A Look is colours plus a background
//! (a texture, a gradient or a picture), and sometimes blur, softening and an accent. This
//! module lists the Looks that are built into Mica (Cinema, Paper and Classic, Stone and its
//! surfaces, every gallery theme), applies them, and works out which Look the current
//! settings are, so older settings show as the matching Look without being changed. The
//! store Looks (online, with pictures) are in [`crate::themestore`].

use std::sync::OnceLock;

use serde_json::json;

use crate::settings::Settings;
use crate::surface::{self, Surface};
use crate::themes::{self, Theme};
use crate::themestore;

/// The styles the store filters by: id and name. The first two are for built-in Looks.
pub const STYLES: [(&str, &str); 14] = [
    ("mica", "Mica"),
    ("calm", "Calm"),
    ("nature", "Nature"),
    ("dark", "Dark"),
    ("contrast", "High contrast"),
    ("warm", "Warm"),
    ("cool", "Cool"),
    ("retro", "Retro"),
    ("city", "City"),
    ("seasonal", "Seasonal"),
    ("cinema", "Cinema"),
    ("paper", "Paper and ink"),
    ("gradient", "Gradients"),
    ("community", "Community"),
];

pub fn style_name(id: &str) -> &'static str {
    STYLES.iter().find(|s| s.0 == id).map_or("", |s| s.1)
}

/// The id of the Look made of the user's own picture.
pub const OWN: &str = "own";
/// The setting that remembers the user's own picture while another Look is applied.
pub const OWN_KEY: &str = "own_picture";
const BASES: [(&str, &str, &str); 3] = [
    (
        "cinema",
        "Cinema",
        "Mica's dark theatre colours; light or dark as you choose.",
    ),
    (
        "paper",
        "Paper",
        "Warm paper colours made for reading; light or dark as you choose.",
    ),
    (
        "classic",
        "Classic",
        "Neutral colours close to the Mac's own; light or dark as you choose.",
    ),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// Cinema, Paper or Classic: the base colours, no background.
    Base(&'static str),
    /// Stone with one of its surfaces.
    Stone(Surface),
    /// A gallery theme.
    Theme(&'static Theme),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BuiltIn {
    pub id: String,
    pub name: String,
    pub style: &'static str,
    pub description: String,
    pub kind: Kind,
}

/// Which of light and dark a Look can show.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Modes {
    Both,
    DarkOnly,
    LightOnly,
}

fn texture_name(t: &str) -> &'static str {
    match t {
        "grain" => "soft grain",
        "blend" => "a two-tone blend",
        "dots" => "fine dots",
        "slate" => "slate",
        "grid" => "graph paper",
        "lines" => "fine lines",
        "linen" => "a linen weave",
        "stars" => "a starfield",
        "rock" => "dark rock",
        _ => "",
    }
}

fn theme_style(t: &Theme) -> &'static str {
    if t.id == "stone" {
        return "mica";
    }
    if t.id.starts_with("b16-") {
        return "community";
    }
    match t.group {
        "Calm" => "calm",
        "Deep" => "dark",
        "Warm" => "warm",
        "Fresh" => "cool",
        "High contrast" => "contrast",
        "Paper and ink" => "paper",
        "Cinema" => "cinema",
        "Retro" => "retro",
        _ => "gradient",
    }
}

fn theme_description(t: &Theme, style: &str) -> String {
    if t.id == "stone" {
        return "Black rock behind everything: the Mica default.".into();
    }
    if style == "community" {
        return format!("The {} colour scheme by {}.", t.name, t.author);
    }
    if style == "gradient" {
        return "A soft three-colour gradient.".into();
    }
    let lead = match style {
        "calm" => "Quiet colours",
        "dark" => "Deep colours",
        "warm" => "Warm colours",
        "cool" => "Fresh colours",
        "contrast" => "Strong contrast",
        "paper" => "Ink on paper",
        "cinema" => "Dim cinema colours",
        _ => "Retro colours",
    };
    match texture_name(t.background) {
        "" => format!("{lead}, no background."),
        tex => format!("{lead} with {tex}."),
    }
}

/// Every Look that is built into Mica, in the order the store shows them.
pub fn builtins() -> &'static [BuiltIn] {
    static ALL: OnceLock<Vec<BuiltIn>> = OnceLock::new();
    ALL.get_or_init(|| {
        let mut v: Vec<BuiltIn> = Vec::new();
        let stone = themes::find("stone");
        if let Some(t) = stone {
            v.push(BuiltIn {
                id: t.id.into(),
                name: t.name.into(),
                style: "mica",
                description: theme_description(t, "mica"),
                kind: Kind::Theme(t),
            });
        }
        for (id, name, text) in BASES {
            v.push(BuiltIn {
                id: id.into(),
                name: name.into(),
                style: "mica",
                description: text.into(),
                kind: Kind::Base(id),
            });
        }
        for sf in surface::DARK
            .iter()
            .chain(surface::LIGHT.iter())
            .copied()
            .chain([surface::BLACK, surface::WHITE])
            .filter(|s| s.id != "rock")
        {
            v.push(BuiltIn {
                id: format!("stone-{}", sf.id),
                name: format!("Stone {}", sf.name.to_lowercase()),
                style: "mica",
                description: format!(
                    "Stone with {}, always {}.",
                    sf.name.to_lowercase(),
                    if sf.light { "light" } else { "dark" }
                ),
                kind: Kind::Stone(sf),
            });
        }
        for t in themes::all().filter(|t| t.id != "stone") {
            let style = theme_style(t);
            let taken = v.iter().any(|b| b.name == t.name);
            v.push(BuiltIn {
                id: t.id.into(),
                name: if taken {
                    format!("{} (base16)", t.name)
                } else {
                    t.name.into()
                },
                style,
                description: theme_description(t, style),
                kind: Kind::Theme(t),
            });
        }
        v
    })
}

pub fn find(id: &str) -> Option<&'static BuiltIn> {
    builtins().iter().find(|b| b.id == id)
}

/// Apply a built-in Look through the normal settings path. False for an unknown id.
pub fn apply(s: &Settings, id: &str) -> bool {
    let Some(b) = find(id) else { return false };
    match b.kind {
        Kind::Theme(t) => themes::apply(s, t),
        Kind::Base(base) => {
            let appearance = s.get_raw("appearance");
            themes::reset(s);
            s.set_raw("theme", json!(base));
            s.set_raw("background", json!("off"));
            if let Some(a) = appearance {
                s.set_raw("appearance", a);
            }
            s.set_raw(themes::KEY, json!(""));
            s.touch(themes::KEY);
        }
        Kind::Stone(sf) => {
            if let Some(t) = themes::find("stone") {
                themes::apply(s, t);
            }
            s.set_raw(surface::COLOUR_KEY, json!("none"));
            s.set_raw(surface::STRENGTH_KEY, json!(0));
            surface::apply_surface(s, sf.id);
        }
    }
    true
}

/// Remember the user's own picture before another Look replaces its path.
pub fn keep_own_picture(s: &Settings) {
    if current_id(s) == OWN
        && let Some(p) = s.get_raw("background_picture")
    {
        s.set_raw(OWN_KEY, p);
    }
}

/// The user's own picture: the one in use, else the one kept while another Look is applied
/// (a picture chosen before Looks existed counts too).
pub fn own_picture(s: &Settings) -> Option<String> {
    let path = |k: &str| {
        s.get_raw(k)
            .and_then(|v| v.as_str().map(str::to_owned))
            .filter(|p| crate::look::is_readable_image(p))
    };
    if current_id(s) == OWN {
        path("background_picture")
    } else {
        // Before this was kept, a picture chosen earlier stayed in `background_picture`.
        path(OWN_KEY).or_else(|| path("background_picture").filter(|p| !p.contains("/looks/")))
    }
}

/// The Look the settings amount to: the applied preset, else what the older settings
/// (base theme, background, surface) say. Nothing is written, so an upgrade changes
/// nothing on screen. Store Looks are "store:<id>".
pub fn current_id(s: &Settings) -> String {
    let preset = s
        .get_raw(themes::KEY)
        .and_then(|v| v.as_str().map(str::to_owned))
        .unwrap_or_default();
    if let Some(id) = preset.strip_prefix(themestore::PRESET_PREFIX)
        && themestore::available(s).iter().any(|f| f.id == id)
    {
        return preset;
    }
    let text = |k: &str| {
        s.get_raw(k)
            .and_then(|v| v.as_str().map(str::to_owned))
            .unwrap_or_default()
    };
    if text("background") == "picture" {
        return OWN.into();
    }
    match preset.as_str() {
        "stone" => {
            let sf = text(surface::SURFACE_KEY);
            if sf.is_empty() || sf == "rock" || surface::find(&sf).is_none() {
                "stone".into()
            } else {
                format!("stone-{sf}")
            }
        }
        p if themes::find(p).is_some() => p.into(),
        _ => match text("theme").as_str() {
            b @ ("paper" | "classic") => b.into(),
            _ => "cinema".into(),
        },
    }
}

/// Which of light and dark the current Look can show (the rest is the user's choice).
pub fn modes(s: &Settings) -> Modes {
    let id = current_id(s);
    let only = |dark: bool| {
        if dark {
            Modes::DarkOnly
        } else {
            Modes::LightOnly
        }
    };
    if let Some(sid) = id.strip_prefix(themestore::PRESET_PREFIX) {
        return themestore::available(s)
            .iter()
            .find(|f| f.id == sid)
            .and_then(|f| f.dark_only)
            .map_or(Modes::Both, only);
    }
    if id == OWN {
        return only(s.get_raw(surface::TEXT_KEY) != Some(json!("dark")));
    }
    match find(&id).map(|b| b.kind) {
        Some(Kind::Theme(t)) => only(t.dark),
        Some(Kind::Stone(sf)) => only(!sf.light),
        _ => Modes::Both,
    }
}

/// The current Look's name and one-line description for Settings.
pub fn current_summary(s: &Settings) -> (String, String) {
    let id = current_id(s);
    if let Some(sid) = id.strip_prefix(themestore::PRESET_PREFIX)
        && let Some(f) = themestore::available(s).into_iter().find(|f| f.id == sid)
    {
        return (f.name, "A Look from the store.".into());
    }
    if id == OWN {
        return ("Your picture".into(), "A picture from your Mac.".into());
    }
    find(&id).map_or_else(
        || (id.clone(), String::new()),
        |b| (b.name.clone(), b.description.clone()),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::MemoryBackend;
    use std::collections::HashSet;

    fn fresh() -> Settings {
        Settings::new(MemoryBackend::default())
    }

    #[test]
    fn built_in_ids_and_names_are_unique_and_styles_known() {
        let all = builtins();
        let ids: HashSet<_> = all.iter().map(|b| b.id.as_str()).collect();
        assert_eq!(ids.len(), all.len());
        let names: HashSet<_> = all.iter().map(|b| b.name.as_str()).collect();
        let dup: Vec<_> = all
            .iter()
            .filter(|b| all.iter().filter(|c| c.name == b.name).count() > 1)
            .map(|b| format!("{} ({})", b.name, b.id))
            .collect();
        assert!(
            dup.is_empty(),
            "same name twice: {dup:?} of {}",
            names.len()
        );
        assert!(all.iter().all(|b| STYLES.iter().any(|s| s.0 == b.style)));
        assert!(all.iter().all(|b| !b.description.is_empty()));
        for id in [
            "stone",
            "cinema",
            "paper",
            "classic",
            "stone-dunes",
            "midnight",
        ] {
            assert!(find(id).is_some(), "{id}");
        }
    }

    #[test]
    fn store_look_names_do_not_repeat_a_built_in_name_or_each_other() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../themes");
        let index = std::fs::read(dir.join("index.json")).expect("index");
        let entries = themestore::parse_index(&index).expect("index parses");
        let mut seen: HashSet<String> = builtins().iter().map(|b| b.name.to_lowercase()).collect();
        for e in entries {
            assert!(
                seen.insert(e.name.to_lowercase()),
                "name {:?} is taken",
                e.name
            );
        }
    }

    #[test]
    fn every_built_in_look_applies_and_is_then_the_current_look() {
        for b in builtins() {
            let s = fresh();
            assert!(apply(&s, &b.id), "{}", b.id);
            assert_eq!(current_id(&s), b.id, "{}", b.id);
        }
        assert!(!apply(&fresh(), "nope"));
    }

    #[test]
    fn older_settings_map_to_the_matching_look_and_nothing_is_written() {
        let case = |pairs: &[(&str, serde_json::Value)]| {
            let s = fresh();
            for (k, v) in pairs {
                s.set_raw(k, v.clone());
            }
            let before: Vec<_> = crate::settings::ALL_KEYS
                .iter()
                .map(|k| s.get_raw(k))
                .collect();
            let id = current_id(&s);
            let after: Vec<_> = crate::settings::ALL_KEYS
                .iter()
                .map(|k| s.get_raw(k))
                .collect();
            assert_eq!(before, after, "reading the look writes nothing");
            id
        };
        assert_eq!(case(&[]), "stone");
        assert_eq!(
            case(&[("theme_preset", json!("")), ("theme", json!("paper"))]),
            "paper"
        );
        assert_eq!(
            case(&[("theme_preset", json!("")), ("theme", json!("classic"))]),
            "classic"
        );
        assert_eq!(
            case(&[("theme_preset", json!("")), ("theme", json!("cinema"))]),
            "cinema"
        );
        assert_eq!(case(&[("theme_preset", json!("mist"))]), "mist");
        let b16 = themes::COMMUNITY[0].id;
        assert_eq!(case(&[("theme_preset", json!(b16))]), b16);
        assert_eq!(
            case(&[
                ("theme_preset", json!("stone")),
                ("look_surface", json!("dunes"))
            ]),
            "stone-dunes"
        );
        assert_eq!(
            case(&[
                ("theme_preset", json!("stone")),
                ("look_surface", json!("own")),
                ("background", json!("picture"))
            ]),
            OWN
        );
        assert_eq!(
            case(&[
                ("theme_preset", json!("mist")),
                ("background", json!("picture"))
            ]),
            OWN
        );
        assert_eq!(
            case(&[("theme_preset", json!("store:harbor"))]),
            "store:harbor"
        );
        assert_eq!(
            case(&[
                ("theme_preset", json!("store:gone")),
                ("theme", json!("paper"))
            ]),
            "paper"
        );
    }

    #[test]
    fn modes_follow_the_look() {
        let s = fresh();
        assert_eq!(modes(&s), Modes::DarkOnly);
        apply(&s, "paper");
        assert_eq!(modes(&s), Modes::Both);
        apply(&s, "stone-chalk");
        assert_eq!(modes(&s), Modes::LightOnly);
        apply(&s, "sand");
        assert_eq!(modes(&s), Modes::LightOnly);
    }

    #[test]
    fn applying_cinema_keeps_the_chosen_light_or_dark() {
        let s = fresh();
        s.set_raw("appearance", json!("light"));
        apply(&s, "classic");
        assert_eq!(s.get_raw("appearance"), Some(json!("light")));
        assert_eq!(s.get_raw("theme"), Some(json!("classic")));
        assert_eq!(s.get_raw("background"), Some(json!("off")));
    }
}
