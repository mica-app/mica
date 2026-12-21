//! The online theme store's data: the theme file format, its strict validation, the index
//! of themes, and the per-profile list of installed themes. A theme file is data only:
//! colours as #RRGGBB, an optional built-in accent and texture, nothing else. The files live
//! in the `themes/` folder of the public repository (see `themes/README.md`).

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

use serde::Deserialize;
use serde_json::json;

use crate::settings::Settings;
use crate::themes::{self, Theme};

// The same colour rules as the design tokens and the build scripts.
#[allow(dead_code, clippy::duplicate_mod)]
#[path = "../../mica-app/build/tokens.rs"]
mod tokens;

/// The setting holding the installed theme files (a JSON array of the files' text).
pub const INSTALLED_KEY: &str = "installed_themes";
/// The setting holding the last index and its ETag.
pub const CACHE_KEY: &str = "theme_index_cache";
/// `theme_preset` for an applied store theme is this prefix and the theme's id.
pub const PRESET_PREFIX: &str = "store:";

pub const FILE_MAX: usize = 64 * 1024;
const INSTALLED_MAX: usize = 24;
const INDEX_MAX_ENTRIES: usize = 200;

/// The built-in accents (colours from design/tokens.json; mica-app tests that they agree).
pub const ACCENTS: [(&str, u32, u32); 6] = [
    ("amber", 0xE8A33D, 0x111417),
    ("highlighter", 0xD7F25B, 0x1E2220),
    ("blue", 0x0A84FF, 0x111417),
    ("teal", 0x1F9E8F, 0x111417),
    ("green", 0x3FA34D, 0x111417),
    ("yellow", 0xF2C230, 0x16181A),
];
/// The built-in background textures a theme may choose.
pub const TEXTURES: [&str; 8] = [
    "grain", "blend", "dots", "slate", "grid", "lines", "linen", "stars",
];

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Reject {
    #[error("the file is larger than 64 KB")]
    TooLarge,
    #[error("not a valid theme file: {0}")]
    Format(String),
    #[error("{0}")]
    Rule(String),
}

fn rule(s: String) -> Reject {
    Reject::Rule(s)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawTokens {
    bg: String,
    ink: String,
    mute: String,
    line: String,
    soft: String,
    hov: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawFile {
    id: String,
    name: String,
    author: String,
    version: u32,
    accent: Option<String>,
    background: Option<String>,
    light: RawTokens,
    dark: RawTokens,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Tokens {
    pub bg: u32,
    pub ink: u32,
    pub mute: u32,
    pub line: u32,
    pub soft: u32,
    pub hov: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThemeFile {
    pub id: String,
    pub name: String,
    pub author: String,
    pub version: u32,
    /// A built-in accent name.
    pub accent: String,
    /// A built-in texture name, if any.
    pub background: Option<String>,
    pub light: Tokens,
    pub dark: Tokens,
    /// The file as it was read, kept so it can be stored as it came.
    text: String,
}

impl ThemeFile {
    pub fn tokens(&self, dark: bool) -> Tokens {
        if dark { self.dark } else { self.light }
    }

    pub fn accent_colours(&self) -> (u32, u32) {
        ACCENTS
            .iter()
            .find(|a| a.0 == self.accent)
            .map_or((ACCENTS[0].1, ACCENTS[0].2), |a| (a.1, a.2))
    }

    pub fn text(&self) -> &str {
        &self.text
    }
}

fn is_slug(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 32
        && !s.starts_with('-')
        && !s.ends_with('-')
        && !s.contains("--")
        && s.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

/// A short human text: no control characters, no link.
fn plain(what: &str, s: &str, max: usize) -> Result<(), Reject> {
    let n = s.chars().count();
    if s.trim() != s || n == 0 || n > max {
        return Err(rule(format!("{what} must be 1 to {max} characters")));
    }
    if s.chars().any(char::is_control) {
        return Err(rule(format!("{what} has a control character")));
    }
    if s.contains("://") || s.contains("www.") {
        return Err(rule(format!("{what} must not contain a link")));
    }
    Ok(())
}

fn colour(what: &str, s: &str) -> Result<u32, Reject> {
    let c = tokens::hex(s).map_err(|e| rule(format!("{what}: {e}")))?;
    if let Some(b) = tokens::banned_hue(c) {
        return Err(rule(format!("{what} {s} is {b}, which Mica does not use")));
    }
    Ok(c)
}

fn mode_tokens(mode: &str, r: &RawTokens) -> Result<Tokens, Reject> {
    let c = |k: &str, v: &str| colour(&format!("{mode}.{k}"), v);
    let t = Tokens {
        bg: c("bg", &r.bg)?,
        ink: c("ink", &r.ink)?,
        mute: c("mute", &r.mute)?,
        line: c("line", &r.line)?,
        soft: c("soft", &r.soft)?,
        hov: c("hov", &r.hov)?,
    };
    for (fg, on, bg_name) in [
        (t.ink, t.bg, "bg"),
        (t.ink, t.soft, "soft"),
        (t.ink, t.hov, "hov"),
        (t.mute, t.bg, "bg"),
        (t.mute, t.soft, "soft"),
    ] {
        let ratio = tokens::contrast(fg, on);
        if ratio < tokens::TEXT_MIN {
            let which = if fg == t.ink { "ink" } else { "mute" };
            return Err(rule(format!(
                "{mode}: {which} on {bg_name} is {ratio:.2}:1, at least 4.5:1 is needed"
            )));
        }
    }
    Ok(t)
}

/// Check a theme file's bytes. Everything not listed in the format is refused.
pub fn validate(bytes: &[u8]) -> Result<ThemeFile, Reject> {
    if bytes.len() > FILE_MAX {
        return Err(Reject::TooLarge);
    }
    let text = std::str::from_utf8(bytes)
        .map_err(|_| Reject::Format("not UTF-8 text".into()))?
        .to_owned();
    let raw: RawFile = serde_json::from_str(&text).map_err(|e| Reject::Format(e.to_string()))?;
    if !is_slug(&raw.id) {
        return Err(rule(
            "id must be lowercase letters, digits and single hyphens (32 at most)".into(),
        ));
    }
    plain("name", &raw.name, 40)?;
    plain("author", &raw.author, 40)?;
    if !(1..=9999).contains(&raw.version) {
        return Err(rule("version must be a number from 1 to 9999".into()));
    }
    let accent = raw.accent.unwrap_or_else(|| ACCENTS[0].0.to_owned());
    if !ACCENTS.iter().any(|a| a.0 == accent) {
        return Err(rule(format!(
            "accent {accent:?} is not one of Mica's accents"
        )));
    }
    if let Some(b) = &raw.background
        && !TEXTURES.contains(&b.as_str())
    {
        return Err(rule(format!(
            "background {b:?} is not one of Mica's textures"
        )));
    }
    Ok(ThemeFile {
        light: mode_tokens("light", &raw.light)?,
        dark: mode_tokens("dark", &raw.dark)?,
        id: raw.id,
        name: raw.name,
        author: raw.author,
        version: raw.version,
        accent,
        background: raw.background,
        text,
    })
}

/// One line of the store's index.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub id: String,
    pub name: String,
    pub author: String,
    pub description: String,
    pub tags: Vec<String>,
    pub accent: String,
    /// Dark bg, dark ink, light bg, light ink: what a card draws.
    pub preview: [u32; 4],
}

impl Entry {
    pub fn file(&self) -> String {
        format!("{}.json", self.id)
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawEntry {
    id: String,
    name: String,
    author: String,
    file: String,
    description: String,
    #[serde(default)]
    tags: Vec<String>,
    accent: Option<String>,
    preview: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawIndex {
    version: u32,
    themes: Vec<RawEntry>,
}

/// Check the index. One bad line refuses the whole index (CI keeps the real one clean).
pub fn parse_index(bytes: &[u8]) -> Result<Vec<Entry>, Reject> {
    if bytes.len() > FILE_MAX * 2 {
        return Err(Reject::TooLarge);
    }
    let raw: RawIndex = serde_json::from_slice(bytes).map_err(|e| Reject::Format(e.to_string()))?;
    if raw.version != 1 {
        return Err(rule(format!(
            "index version {} is not supported",
            raw.version
        )));
    }
    if raw.themes.len() > INDEX_MAX_ENTRIES {
        return Err(rule("the index lists too many themes".into()));
    }
    raw.themes
        .into_iter()
        .map(|e| {
            if !is_slug(&e.id) || e.file != format!("{}.json", e.id) {
                return Err(rule(format!(
                    "index entry {:?}: file must be <id>.json",
                    e.id
                )));
            }
            plain("name", &e.name, 40)?;
            plain("author", &e.author, 40)?;
            plain("description", &e.description, 140)?;
            if e.tags.len() > 4 || !e.tags.iter().all(|t| is_slug(t) && t.len() <= 16) {
                return Err(rule(format!("index entry {}: bad tags", e.id)));
            }
            let accent = e.accent.unwrap_or_else(|| ACCENTS[0].0.to_owned());
            if !ACCENTS.iter().any(|a| a.0 == accent) {
                return Err(rule(format!("index entry {}: unknown accent", e.id)));
            }
            let preview: Vec<u32> = e
                .preview
                .iter()
                .map(|c| colour("preview", c))
                .collect::<Result<_, _>>()?;
            let preview: [u32; 4] = preview
                .try_into()
                .map_err(|_| rule(format!("index entry {}: preview needs 4 colours", e.id)))?;
            Ok(Entry {
                id: e.id,
                name: e.name,
                author: e.author,
                description: e.description,
                tags: e.tags,
                accent,
                preview,
            })
        })
        .collect()
}

/// The installed themes of this profile (each file checked again as it is read).
pub fn installed(s: &Settings) -> Vec<ThemeFile> {
    let Some(list) = s
        .get_raw(INSTALLED_KEY)
        .and_then(|v| serde_json::from_str::<Vec<String>>(v.as_str()?).ok())
    else {
        return Vec::new();
    };
    list.iter()
        .filter_map(|t| validate(t.as_bytes()).ok())
        .collect()
}

fn save_installed(s: &Settings, files: &[ThemeFile]) {
    let texts: Vec<&str> = files.iter().map(ThemeFile::text).collect();
    s.set_raw(INSTALLED_KEY, json!(json!(texts).to_string()));
}

/// Add a theme (or replace the one with the same id) and apply it.
pub fn install(s: &Settings, f: &ThemeFile) -> Result<(), Reject> {
    let mut all = installed(s);
    match all.iter().position(|x| x.id == f.id) {
        Some(i) => all[i] = f.clone(),
        None if all.len() >= INSTALLED_MAX => {
            return Err(rule(format!(
                "{INSTALLED_MAX} themes are installed; remove one first"
            )));
        }
        None => all.push(f.clone()),
    }
    save_installed(s, &all);
    apply(s, f);
    Ok(())
}

/// Remove a theme; if it was the applied one, Stone (the default) is applied instead.
pub fn remove(s: &Settings, id: &str) {
    let mut all = installed(s);
    all.retain(|x| x.id != id);
    let was_applied = applied_id(s).as_deref() == Some(id);
    save_installed(s, &all);
    if was_applied && let Some(t) = themes::find("stone") {
        themes::apply(s, t);
    }
}

/// Apply through the normal settings path. The light or dark choice stays the user's.
pub fn apply(s: &Settings, f: &ThemeFile) {
    s.set_raw("theme", json!("cinema"));
    s.set_raw("accent", json!(f.accent));
    match &f.background {
        Some(b) => {
            s.set_raw("background", json!("builtin"));
            s.set_raw("background_builtin", json!(b));
            s.set_raw("background_dim", json!(8));
        }
        None => {
            s.set_raw("background", json!("off"));
        }
    }
    s.set_raw("background_blur", json!("off"));
    s.set_raw(themes::KEY, json!(format!("{PRESET_PREFIX}{}", f.id)));
    s.touch(themes::KEY);
}

/// The id of the applied store theme, if one is applied.
pub fn applied_id(s: &Settings) -> Option<String> {
    s.get_raw(themes::KEY)?
        .as_str()?
        .strip_prefix(PRESET_PREFIX)
        .map(str::to_owned)
}

/// The applied store theme, if it is still installed.
pub fn current(s: &Settings) -> Option<ThemeFile> {
    let id = applied_id(s)?;
    installed(s).into_iter().find(|f| f.id == id)
}

/// A gallery entry for an installed theme in light or dark. The few bytes of text are
/// leaked once per distinct file, because gallery themes are `'static`.
pub fn as_theme(f: &ThemeFile, dark: bool) -> &'static Theme {
    static MADE: OnceLock<Mutex<HashMap<String, &'static Theme>>> = OnceLock::new();
    let key = format!("{dark}{}", f.text);
    let mut made = MADE
        .get_or_init(Mutex::default)
        .lock()
        .unwrap_or_else(|p| p.into_inner());
    made.entry(key).or_insert_with(|| {
        let t = f.tokens(dark);
        let (acc, on_acc) = f.accent_colours();
        let leak = |s: &str| -> &'static str { Box::leak(s.to_owned().into_boxed_str()) };
        Box::leak(Box::new(Theme {
            id: leak(&format!("{PRESET_PREFIX}{}", f.id)),
            name: leak(&f.name),
            group: "Installed",
            author: leak(&f.author),
            dark,
            bg: t.bg,
            ink: t.ink,
            mute: t.mute,
            line: t.line,
            soft: t.soft,
            hov: t.hov,
            acc,
            on_acc,
            base: "cinema",
            accent: leak(&f.accent),
            background: f.background.as_deref().map_or("", leak),
            dim: 8,
            card: "medium",
            radius: 12,
            density: "regular",
            cursor: "system",
            grad: [0; 3],
        }))
    })
}

/// A cached index and the ETag it came with.
pub fn cached_index(s: &Settings) -> Option<(String, Vec<u8>)> {
    let v: serde_json::Value = serde_json::from_str(s.get_raw(CACHE_KEY)?.as_str()?).ok()?;
    Some((
        v["etag"].as_str()?.to_owned(),
        v["index"].as_str()?.as_bytes().to_vec(),
    ))
}

pub fn save_index_cache(s: &Settings, etag: &str, index: &[u8]) {
    if let Ok(text) = std::str::from_utf8(index) {
        s.set_raw(
            CACHE_KEY,
            json!(json!({"etag": etag, "index": text}).to_string()),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::MemoryBackend;

    pub(crate) fn good() -> String {
        r##"{"id":"harbor","name":"Harbor","author":"Someone","version":1,"accent":"teal","background":"grain",
        "light":{"bg":"#F4F7F8","ink":"#16252B","mute":"#51626A","line":"#D5DEE2","soft":"#E7EDEF","hov":"#DDE6E9"},
        "dark":{"bg":"#101A1E","ink":"#E3EEF1","mute":"#9DB1B8","line":"#25353B","soft":"#1A272C","hov":"#223238"}}"##
            .to_owned()
    }

    fn with(edit: impl Fn(&str) -> String) -> Result<ThemeFile, Reject> {
        validate(edit(&good()).as_bytes())
    }

    #[test]
    fn a_good_file_is_accepted() {
        let f = validate(good().as_bytes()).expect("valid");
        assert_eq!((f.id.as_str(), f.accent.as_str()), ("harbor", "teal"));
        assert_eq!(f.dark.bg, 0x101A1E);
    }

    #[test]
    fn bad_files_are_refused_with_a_reason() {
        let big = format!("{}{}", good(), " ".repeat(FILE_MAX));
        assert_eq!(validate(big.as_bytes()), Err(Reject::TooLarge));
        let cases: Vec<(&str, String)> = vec![
            (
                "unknown key",
                good().replace("\"version\":1", "\"version\":1,\"script\":\"x\""),
            ),
            (
                "url in name",
                good().replace("Harbor", "see http://x.example"),
            ),
            ("bad colour", good().replace("#F4F7F8", "#F4F7F")),
            ("css colour", good().replace("#F4F7F8", "red")),
            ("banned purple", good().replace("#101A1E", "#2A1060")),
            ("low contrast", good().replace("#16252B", "#B0B8BC")),
            ("bad accent", good().replace("teal", "crimson")),
            ("bad texture", good().replace("grain", "rock")),
            ("bad id", good().replace("harbor", "../x")),
            (
                "zero version",
                good().replace("\"version\":1", "\"version\":0"),
            ),
            ("not json", "not json".to_owned()),
        ];
        for (what, text) in cases {
            let e = validate(text.as_bytes()).expect_err(what);
            assert!(!e.to_string().is_empty(), "{what}");
        }
        let e = with(|g| g.replace("#16252B", "#B0B8BC")).expect_err("contrast");
        assert!(e.to_string().contains("4.5:1"), "{e}");
        let e = with(|g| g.replace("#101A1E", "#2A1060")).expect_err("purple");
        assert!(e.to_string().contains("purple"), "{e}");
    }

    #[test]
    fn index_rules() {
        let ok = r##"{"version":1,"themes":[{"id":"harbor","name":"Harbor","author":"A","file":"harbor.json",
            "description":"Calm teal.","tags":["calm"],"accent":"teal","preview":["#101A1E","#E3EEF1","#F4F7F8","#16252B"]}]}"##;
        let v = parse_index(ok.as_bytes()).expect("index");
        assert_eq!(v[0].file(), "harbor.json");
        for bad in [
            ok.replace("harbor.json", "other.json"),
            ok.replace("\"version\":1,\"themes\"", "\"version\":2,\"themes\""),
            ok.replace("Calm teal.", "https://x.example"),
            ok.replace("\"A\"", "\"A\",\"extra\":1"),
            ok.replace("\"#101A1E\",", ""),
        ] {
            assert!(parse_index(bad.as_bytes()).is_err());
        }
    }

    #[test]
    fn install_apply_and_remove_per_profile() {
        let s = Settings::new(MemoryBackend::default());
        let f = validate(good().as_bytes()).expect("valid");
        install(&s, &f).expect("install");
        assert_eq!(installed(&s).len(), 1);
        assert_eq!(current(&s).map(|c| c.id), Some("harbor".into()));
        assert_eq!(s.get_raw("accent"), Some(json!("teal")));
        remove(&s, "harbor");
        assert!(installed(&s).is_empty());
        assert_eq!(s.get_raw(themes::KEY), Some(json!("stone")));
        let t = as_theme(&f, true);
        assert_eq!((t.id, t.bg), ("store:harbor", 0x101A1E));
    }

    #[test]
    fn a_tampered_stored_file_is_dropped() {
        let s = Settings::new(MemoryBackend::default());
        let bad = good().replace("teal", "crimson");
        s.set_raw(INSTALLED_KEY, json!(json!([bad, good()]).to_string()));
        assert_eq!(installed(&s).len(), 1);
    }

    /// Every file in the repository's themes/ folder passes, and the index agrees with them.
    #[test]
    fn every_shipped_theme_is_valid() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../themes");
        let index = std::fs::read(dir.join("index.json")).expect("themes/index.json");
        let entries = parse_index(&index).expect("index.json");
        assert!(entries.len() >= 6, "ship at least six themes");
        let mut files = 0;
        for e in std::fs::read_dir(&dir).expect("themes/").flatten() {
            let p = e.path();
            if p.extension().is_none_or(|x| x != "json") || p.ends_with("index.json") {
                continue;
            }
            files += 1;
            let f = validate(&std::fs::read(&p).expect("read"))
                .unwrap_or_else(|e| panic!("{p:?}: {e}"));
            assert_eq!(
                p.file_stem().and_then(|s| s.to_str()),
                Some(f.id.as_str()),
                "{p:?}"
            );
            let entry = entries
                .iter()
                .find(|x| x.id == f.id)
                .unwrap_or_else(|| panic!("{} is not in index.json", f.id));
            assert_eq!(
                entry.preview,
                [f.dark.bg, f.dark.ink, f.light.bg, f.light.ink],
                "{}",
                f.id
            );
            assert_eq!(
                (
                    entry.name.as_str(),
                    entry.author.as_str(),
                    entry.accent.as_str()
                ),
                (f.name.as_str(), f.author.as_str(), f.accent.as_str()),
                "{}",
                f.id
            );
        }
        assert_eq!(files, entries.len(), "every index entry has a file");
    }
}
