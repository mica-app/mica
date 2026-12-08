//! "Export my look": the settings that decide how Mica looks, lays out and sounds, plus
//! changed shortcuts, as one small JSON file that can be shared, imported or reset.

use serde_json::{Map, Value, json};

use crate::settings::{Settings, clamp_value, default_value};
use crate::spec::{Pane, SPECS};

pub const FORMAT: &str = "mica-look";
pub const VERSION: u64 = 1;
const SHORTCUTS: &str = "shortcut_overrides";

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
    v.extend(["launch_animation", "open_on", SHORTCUTS]);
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
    for (k, v) in map {
        if allowed.contains(&k.as_str()) && clamp_value(k, v).is_some() && s.set_raw(k, v.clone()) {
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
    fn reset_restores_defaults_for_the_look_only() {
        let s = settings();
        s.set_raw("theme", json!("classic"));
        s.set_raw("history_paused", json!(true));
        reset(&s);
        assert_eq!(s.get_raw("theme"), Some(json!("cinema")));
        assert_eq!(s.get_raw("history_paused"), Some(json!(true)));
    }
}
