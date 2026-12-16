//! "Export my look": the settings that decide how Mica looks, lays out and sounds, plus
//! changed shortcuts, as one small JSON file that can be shared, imported or reset.

use serde_json::{Map, Value, json};

use crate::commands::Keymap;
use crate::settings::{Settings, clamp_value, default_value};
use crate::spec::{Pane, SPECS};

pub const FORMAT: &str = "mica-look";
pub const VERSION: u64 = 1;
const SHORTCUTS: &str = "shortcut_overrides";
const PICTURE: &str = "background_picture";
const SIDEBAR_ORDER: &str = "sidebar_order";
const HOME_CATEGORIES: &str = "home_categories";
/// A picture larger than this is not a background (ImageIO would still downsample it, but
/// a file from a look file should not make Mica read gigabytes).
const MAX_PICTURE_BYTES: u64 = 100 * 1024 * 1024;

/// Whether `path` is a readable regular file that starts like a PNG, JPEG, GIF, TIFF, HEIC
/// or WebP image. Used wherever a path comes from outside (a look file).
pub fn is_readable_image(path: &str) -> bool {
    use std::io::Read;
    let Ok(mut f) = std::fs::File::open(path) else {
        return false;
    };
    match f.metadata() {
        Ok(m) if m.is_file() && m.len() <= MAX_PICTURE_BYTES => {}
        _ => return false,
    }
    let mut h = [0u8; 12];
    if f.read_exact(&mut h).is_err() {
        return false;
    }
    h.starts_with(&[0x89, b'P', b'N', b'G'])
        || h.starts_with(&[0xFF, 0xD8, 0xFF])
        || h.starts_with(b"GIF8")
        || h.starts_with(b"II*\0")
        || h.starts_with(b"MM\0*")
        || &h[4..8] == b"ftyp"
        || (&h[..4] == b"RIFF" && &h[8..12] == b"WEBP")
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum LookError {
    #[error("this is not a Mica look file")]
    NotALookFile,
    #[error("this look file is from a newer Mica")]
    TooNew,
}

/// The setting keys a look covers: every Appearance row, the start screen and launch
/// animation, and the changed shortcuts.
pub fn keys() -> Vec<&'static str> {
    let mut v: Vec<&'static str> = SPECS
        .iter()
        .filter(|s| s.pane == Pane::Appearance)
        .filter_map(|s| s.key)
        .collect();
    v.extend([
        "launch_animation",
        "open_on",
        SHORTCUTS,
        PICTURE,
        SIDEBAR_ORDER,
        HOME_CATEGORIES,
        crate::surface::SURFACE_KEY,
        crate::surface::COLOUR_KEY,
        crate::surface::STRENGTH_KEY,
        crate::surface::TEXT_KEY,
    ]);
    v
}

pub fn export(s: &Settings) -> Value {
    let settings: Map<String, Value> = keys()
        .into_iter()
        .filter_map(|k| Some((k.to_owned(), s.get_raw(k)?)))
        .collect();
    json!({ "format": FORMAT, "version": VERSION, "settings": settings })
}

/// Apply a look file; returns how many settings were written. Unknown keys and values of the
/// wrong shape are skipped, numbers are brought into range.
pub fn import(s: &Settings, file: &Value) -> Result<usize, LookError> {
    if file["format"] != FORMAT {
        return Err(LookError::NotALookFile);
    }
    if file["version"].as_u64().is_none_or(|v| v > VERSION) {
        return Err(LookError::TooNew);
    }
    let Some(map) = file["settings"].as_object() else {
        return Err(LookError::NotALookFile);
    };
    let allowed = keys();
    let mut n = 0;
    // Colours that come without a known theme must not keep the old theme's palette.
    let named = map
        .get(crate::themes::KEY)
        .and_then(Value::as_str)
        .is_some_and(|id| crate::themes::find(id).is_some());
    if !named
        && ["theme", "appearance", "accent"]
            .iter()
            .any(|k| map.contains_key(*k))
    {
        s.set_raw(crate::themes::KEY, json!(""));
    }
    for (k, v) in map {
        let v = if k == SHORTCUTS {
            let Some(raw) = v.as_str() else { continue };
            json!(Keymap::from_json(raw).to_json())
        } else if k == SIDEBAR_ORDER {
            let Some(raw) = v.as_str() else { continue };
            json!(crate::sidebar::sanitize(raw))
        } else if k == HOME_CATEGORIES {
            let Some(raw) = v.as_str() else { continue };
            json!(crate::categories::sanitize(raw))
        } else if k == PICTURE {
            // Untrusted path: only a readable image file, otherwise ignored.
            match v.as_str() {
                Some(p) if is_readable_image(p) => v.clone(),
                _ => continue,
            }
        } else if k == crate::themes::KEY {
            // An unknown theme name is ignored; the other values still apply.
            match v.as_str() {
                Some(id) if crate::themes::find(id).is_some() => v.clone(),
                _ => continue,
            }
        } else {
            v.clone()
        };
        if allowed.contains(&k.as_str()) && clamp_value(k, &v).is_some() && s.set_raw(k, v) {
            n += 1;
        }
    }
    s.notify_all();
    Ok(n)
}

/// Every look setting back to its default.
pub fn reset(s: &Settings) {
    for k in keys() {
        if let Some(d) = default_value(k) {
            s.set_raw(k, d);
        }
    }
    s.notify_all();
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::MemoryBackend;

    fn settings() -> Settings {
        Settings::new(MemoryBackend::default())
    }

    #[test]
    fn export_then_import_round_trips_to_another_mac() {
        let a = settings();
        a.set_raw("theme", json!("paper"));
        a.set_raw("videos_per_row", json!(5));
        a.set_raw("shortcut_overrides", json!(r#"{"go.home":["cmd+8"]}"#));
        a.set_raw("history_paused", json!(true));
        let file = export(&a);
        assert_eq!(file["format"], FORMAT);
        assert!(
            file["settings"].get("history_paused").is_none(),
            "privacy is not a look"
        );
        let b = settings();
        let n = import(&b, &file).expect("imports");
        assert!(n >= 3);
        assert_eq!(b.get_raw("theme"), Some(json!("paper")));
        assert_eq!(b.get_raw("videos_per_row"), Some(json!(5)));
        assert_eq!(
            b.get_raw("shortcut_overrides"),
            a.get_raw("shortcut_overrides")
        );
        assert_eq!(b.get_raw("history_paused"), Some(json!(false)));
    }

    #[test]
    fn import_refuses_other_files_and_skips_bad_values() {
        let s = settings();
        assert_eq!(
            import(&s, &json!({"format":"other"})),
            Err(LookError::NotALookFile)
        );
        assert_eq!(
            import(&s, &json!({"format":FORMAT,"version":99,"settings":{}})),
            Err(LookError::TooNew)
        );
        let file = json!({"format":FORMAT,"version":1,"settings":{
            "theme":"neon", "videos_per_row": 99, "history_paused": true, "nope": 1, "accent":"teal"}});
        let n = import(&s, &file).expect("imports");
        assert_eq!(n, 2, "clamped number and the valid choice");
        assert_eq!(s.get_raw("videos_per_row"), Some(json!(6)));
        assert_eq!(s.get_raw("accent"), Some(json!("teal")));
        assert_eq!(s.get_raw("theme"), Some(json!("cinema")));
        assert_eq!(s.get_raw("history_paused"), Some(json!(false)));
    }

    #[test]
    fn theme_name_exports_and_unknown_names_are_ignored() {
        let a = settings();
        crate::themes::apply(&a, crate::themes::find("noir").expect("theme"));
        let file = export(&a);
        assert_eq!(file["settings"]["theme_preset"], "noir");
        let b = settings();
        import(&b, &file).expect("imports");
        assert_eq!(b.get_raw("theme_preset"), Some(json!("noir")));
        assert_eq!(b.get_raw("accent"), Some(json!("amber")));
        let odd = json!({"format":FORMAT,"version":1,"settings":{
            "theme_preset":"no-such-theme","accent":"teal","thumb_radius":4}});
        import(&b, &odd).expect("imports");
        assert_eq!(
            b.get_raw("theme_preset"),
            Some(json!("")),
            "stale name cleared"
        );
        assert_eq!(b.get_raw("accent"), Some(json!("teal")));
        assert_eq!(b.get_raw("thumb_radius"), Some(json!(4)));
    }

    #[test]
    fn hostile_shortcut_overrides_are_sanitised_on_import() {
        let s = settings();
        let hostile = r#"{"go.home":["cmd+q"],"nope.x":["cmd+8"],"go.shorts":["a"],
            "go.history":["cmd+9"],"go.downloads":["cmd+9"],"go.subscriptions":["cmd+shift+9"]}"#;
        let file = json!({"format":FORMAT,"version":1,"settings":{"shortcut_overrides":hostile}});
        import(&s, &file).expect("imports");
        let stored = s.get_raw("shortcut_overrides").expect("stored");
        let km = Keymap::from_json(stored.as_str().expect("string"));
        assert_eq!(km.to_json(), stored.as_str().unwrap());
        assert!(!stored.as_str().unwrap().contains("cmd+q"));
        assert!(!stored.as_str().unwrap().contains("nope.x"));
        assert!(!stored.as_str().unwrap().contains(r#""a""#));
        let nines = stored.as_str().unwrap().matches("cmd+9").count();
        assert!(nines <= 1, "duplicate key kept once at most");
        let bad = json!({"format":FORMAT,"version":1,"settings":{"shortcut_overrides":42}});
        import(&s, &bad).expect("imports");
    }

    #[test]
    fn sidebar_order_and_pins_round_trip_and_hostile_orders_are_cleaned() {
        let a = settings();
        a.set_raw("sidebar_order", json!("Downloads,History"));
        a.set_raw("sidebar_pin_playlists", json!(true));
        let b = settings();
        import(&b, &export(&a)).expect("imports");
        assert_eq!(b.get_raw("sidebar_order"), Some(json!("Downloads,History")));
        assert_eq!(b.get_raw("sidebar_pin_playlists"), Some(json!(true)));
        let hostile = json!({"format":FORMAT,"version":1,"settings":{"sidebar_order":"History,Home,../x,History"}});
        import(&b, &hostile).expect("imports");
        assert_eq!(b.get_raw("sidebar_order"), Some(json!("History")));
        let bad = json!({"format":FORMAT,"version":1,"settings":{"sidebar_order":7}});
        import(&b, &bad).expect("imports");
        assert_eq!(b.get_raw("sidebar_order"), Some(json!("History")));
    }

    #[test]
    fn background_settings_round_trip_and_clamp() {
        let a = settings();
        a.set_raw("background", json!("builtin"));
        a.set_raw("background_builtin", json!("dots"));
        a.set_raw("background_blur", json!("strong"));
        a.set_raw("background_dim", json!(55));
        let b = settings();
        import(&b, &export(&a)).expect("imports");
        assert_eq!(b.get_raw("background"), Some(json!("builtin")));
        assert_eq!(b.get_raw("background_builtin"), Some(json!("dots")));
        assert_eq!(b.get_raw("background_blur"), Some(json!("strong")));
        assert_eq!(b.get_raw("background_dim"), Some(json!(55)));
        let file = json!({"format":FORMAT,"version":1,"settings":{
            "background_dim": 99, "background": "video", "background_blur": "huge"}});
        import(&b, &file).expect("imports");
        assert_eq!(b.get_raw("background_dim"), Some(json!(80)));
        assert_eq!(
            b.get_raw("background"),
            Some(json!("builtin")),
            "bad value ignored"
        );
        assert_eq!(b.get_raw("background_blur"), Some(json!("strong")));
    }

    #[test]
    fn picture_path_must_be_a_readable_image() {
        let dir = std::env::temp_dir().join(format!("mica-look-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let png = dir.join("a.png");
        std::fs::write(&png, [0x89, b'P', b'N', b'G', 13, 10, 26, 10, 0, 0, 0, 13]).expect("write");
        let text = dir.join("b.png");
        std::fs::write(&text, b"not an image at all").expect("write");
        let s = settings();
        let with =
            |p: &str| json!({"format":FORMAT,"version":1,"settings":{"background_picture":p}});
        import(&s, &with(text.to_str().unwrap())).expect("imports");
        assert_eq!(
            s.get_raw("background_picture"),
            Some(json!("")),
            "text file refused"
        );
        import(&s, &with("/nonexistent/x.png")).expect("imports");
        assert_eq!(
            s.get_raw("background_picture"),
            Some(json!("")),
            "missing file refused"
        );
        import(&s, &with(dir.to_str().unwrap())).expect("imports");
        assert_eq!(
            s.get_raw("background_picture"),
            Some(json!("")),
            "folder refused"
        );
        import(
            &s,
            &json!({"format":FORMAT,"version":1,"settings":{"background_picture":7}}),
        )
        .expect("imports");
        assert_eq!(s.get_raw("background_picture"), Some(json!("")));
        import(&s, &with(png.to_str().unwrap())).expect("imports");
        assert_eq!(
            s.get_raw("background_picture"),
            Some(json!(png.to_str().unwrap()))
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn reset_restores_defaults_for_the_look_only() {
        let s = settings();
        s.set_raw("theme", json!("classic"));
        s.set_raw("history_paused", json!(true));
        reset(&s);
        assert_eq!(s.get_raw("theme"), Some(json!("cinema")));
        assert_eq!(s.get_raw("history_paused"), Some(json!(true)));
    }
}
