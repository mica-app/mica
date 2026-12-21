//! The online Looks store's data: the Look file format, its strict validation, the index
//! of Looks, and the per-profile list of installed Looks. A Look file is data only:
//! colours as #RRGGBB, an optional built-in accent, a background (a built-in texture, a
//! three-stop gradient, or a picture hosted next to the file), blur and softening, and
//! whether it is light or dark. The files live in the `themes/` folder of the public
//! repository (see `themes/README.md`).

use std::sync::OnceLock;

use serde::Deserialize;
use serde_json::json;

use crate::settings::{BackgroundBlur, Settings};
use crate::themes;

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
/// A Look's picture: at most 1.5 MB and 3200 px on the long side.
pub const IMAGE_MAX: usize = 1536 * 1024;
pub const IMAGE_LONG_SIDE: u32 = 3200;
/// The small preview the store grid draws (a card never loads the full picture).
pub const THUMB_MAX: usize = 48 * 1024;
const INSTALLED_MAX: usize = 48;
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
    gradient: Option<Vec<String>>,
    image: Option<String>,
    dim: Option<u8>,
    blur: Option<String>,
    mode: Option<String>,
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
    /// The three stops of a gradient background, if it has one.
    pub gradient: Option<[u32; 3]>,
    /// The picture's file name next to the Look file (`<id>.jpg`, `.png` or `.webp`).
    pub image: Option<String>,
    /// How far the background fades toward black (dark) or white (light), 0 to 80.
    pub dim: u8,
    pub blur: BackgroundBlur,
    /// `Some(true)` for a Look that is always dark, `Some(false)` always light.
    pub dark_only: Option<bool>,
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

    /// The tokens for the mode in force: its own when it is always light or dark.
    pub fn tokens_in(&self, dark: bool) -> Tokens {
        self.tokens(self.dark_only.unwrap_or(dark))
    }

    /// The smallest `dim` (at least this Look's own) at which `ink` and `mute` stay readable
    /// over a picture whose 2nd and 98th percentile grey values (0 to 255) are `p02` and
    /// `p98`, in every mode the Look can show; None when even the strongest softening fails.
    pub fn fit_dim(&self, p02: u8, p98: u8) -> Option<u8> {
        let modes: &[bool] = match self.dark_only {
            Some(true) => &[true],
            Some(false) => &[false],
            None => &[true, false],
        };
        (self.dim..=DIM_MAX).find(|&d| {
            modes.iter().all(|&dark| {
                let t = self.tokens(dark);
                let (edge, to) = if dark { (p98, 0.0) } else { (p02, 255.0) };
                let g = f64::from(edge) + (to - f64::from(edge)) * f64::from(d) / 100.0;
                let g = g.round() as u32;
                let under = g << 16 | g << 8 | g;
                tokens::contrast(t.ink, under) >= tokens::TEXT_MIN
                    && tokens::contrast(t.mute, under) >= MUTE_OVER_PICTURE
            })
        })
    }
}

pub const DIM_MAX: u8 = 80;
/// Secondary text over the hardest place of a picture (as for the stone surfaces).
const MUTE_OVER_PICTURE: f64 = 3.0;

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
    if [
        raw.background.is_some(),
        raw.gradient.is_some(),
        raw.image.is_some(),
    ]
    .into_iter()
    .filter(|x| *x)
    .count()
        > 1
    {
        return Err(rule(
            "use one background: a texture, a gradient or an image".into(),
        ));
    }
    let dark_only = match raw.mode.as_deref() {
        None => None,
        Some("dark") => Some(true),
        Some("light") => Some(false),
        Some(m) => return Err(rule(format!("mode {m:?} must be \"dark\" or \"light\""))),
    };
    let light = mode_tokens("light", &raw.light)?;
    let dark = mode_tokens("dark", &raw.dark)?;
    let gradient = match &raw.gradient {
        None => None,
        Some(g) => {
            let stops: [u32; 3] = g
                .iter()
                .map(|c| colour("gradient", c))
                .collect::<Result<Vec<_>, _>>()?
                .try_into()
                .map_err(|_| rule("gradient needs 3 colours".into()))?;
            for (mode, t) in [(true, &dark), (false, &light)] {
                if dark_only.is_some_and(|d| d != mode) {
                    continue;
                }
                for stop in stops {
                    for (fg, name) in [(t.ink, "ink"), (t.mute, "mute")] {
                        if tokens::contrast(fg, stop) < tokens::TEXT_MIN {
                            return Err(rule(format!(
                                "{} {name} is not readable on the gradient colour #{stop:06X}",
                                if mode { "dark" } else { "light" }
                            )));
                        }
                    }
                }
            }
            Some(stops)
        }
    };
    if let Some(i) = &raw.image
        && !["jpg", "png", "webp"]
            .iter()
            .any(|e| *i == format!("{}.{e}", raw.id))
    {
        return Err(rule("image must be <id>.jpg, <id>.png or <id>.webp".into()));
    }
    let dim = raw.dim.unwrap_or(match (&raw.image, &raw.background) {
        (Some(_), _) => 30,
        (_, Some(_)) => 8,
        _ => 0,
    });
    if dim > DIM_MAX {
        return Err(rule(format!("dim must be 0 to {DIM_MAX}")));
    }
    let blur = match raw.blur.as_deref() {
        None | Some("off") => BackgroundBlur::Off,
        Some(_) if raw.image.is_none() => {
            return Err(rule("blur only applies to an image".into()));
        }
        Some("light") => BackgroundBlur::Light,
        Some("strong") => BackgroundBlur::Strong,
        Some(b) => return Err(rule(format!("blur {b:?} must be off, light or strong"))),
    };
    Ok(ThemeFile {
        light,
        dark,
        gradient,
        image: raw.image,
        dim,
        blur,
        dark_only,
        id: raw.id,
        name: raw.name,
        author: raw.author,
        version: raw.version,
        accent,
        background: raw.background,
        text,
    })
}

/// Width and height read from a JPEG, PNG or WebP header; None for anything else.
fn image_size(b: &[u8], ext: &str) -> Option<(u32, u32)> {
    let be16 = |i: usize| Some(u32::from(u16::from_be_bytes([*b.get(i)?, *b.get(i + 1)?])));
    let le24 = |i: usize| {
        Some(u32::from_le_bytes([
            *b.get(i)?,
            *b.get(i + 1)?,
            *b.get(i + 2)?,
            0,
        ]))
    };
    match ext {
        "png"
            if b.starts_with(&[0x89, b'P', b'N', b'G', 13, 10, 26, 10])
                && b.get(12..16)? == b"IHDR" =>
        {
            let w = u32::from_be_bytes(b.get(16..20)?.try_into().ok()?);
            let h = u32::from_be_bytes(b.get(20..24)?.try_into().ok()?);
            Some((w, h))
        }
        "jpg" if b.starts_with(&[0xFF, 0xD8]) => {
            let mut i = 2;
            while i + 9 < b.len() {
                if b[i] != 0xFF {
                    i += 1;
                    continue;
                }
                let m = b[i + 1];
                if m == 0xFF {
                    i += 1;
                } else if (0xC0..=0xCF).contains(&m) && ![0xC4, 0xC8, 0xCC].contains(&m) {
                    return Some((be16(i + 7)?, be16(i + 5)?));
                } else if m == 0xD8 || m == 0x01 || (0xD0..=0xD7).contains(&m) {
                    i += 2;
                } else {
                    i += 2 + be16(i + 2)? as usize;
                }
            }
            None
        }
        "webp" if b.get(..4)? == b"RIFF" && b.get(8..12)? == b"WEBP" => match b.get(12..16)? {
            b"VP8X" => Some((le24(24)? + 1, le24(27)? + 1)),
            b"VP8L" if *b.get(20)? == 0x2F => {
                let v = u32::from_le_bytes(b.get(21..25)?.try_into().ok()?);
                Some(((v & 0x3FFF) + 1, ((v >> 14) & 0x3FFF) + 1))
            }
            b"VP8 " if b.get(23..26)? == [0x9D, 0x01, 0x2A] => {
                let w = u32::from(u16::from_le_bytes([*b.get(26)?, *b.get(27)?]) & 0x3FFF);
                let h = u32::from(u16::from_le_bytes([*b.get(28)?, *b.get(29)?]) & 0x3FFF);
                Some((w, h))
            }
            _ => None,
        },
        _ => None,
    }
}

/// The share (0 to 1) of pixels, given as #RRGGBB, that are in a banned hue (rule 5). A
/// picture over 2 % is not accepted as a Look's background.
pub fn banned_share(px: impl Iterator<Item = u32>) -> f64 {
    let (mut bad, mut all) = (0usize, 0usize);
    for c in px {
        all += 1;
        bad += usize::from(tokens::banned_hue(c).is_some());
    }
    if all == 0 {
        0.0
    } else {
        bad as f64 / all as f64
    }
}

/// The most pixels in banned hues a Look's picture may have.
pub const BANNED_MAX: f64 = 0.02;

/// Check a Look's picture file: its type from the name, at most 1.5 MB and 3200 px on the
/// long side. The app decodes it as well before it keeps it.
pub fn check_image(bytes: &[u8], file: &str) -> Result<(u32, u32), Reject> {
    if bytes.len() > IMAGE_MAX {
        return Err(rule("the picture is larger than 1.5 MB".into()));
    }
    let ext = file.rsplit('.').next().unwrap_or_default();
    let (w, h) = image_size(bytes, ext)
        .ok_or_else(|| rule("the picture is not a JPEG, PNG or WebP image".into()))?;
    if w == 0 || h == 0 || w.max(h) > IMAGE_LONG_SIDE {
        return Err(rule(format!(
            "the picture is {w} x {h}; at most {IMAGE_LONG_SIDE} px on the long side"
        )));
    }
    Ok((w, h))
}

/// The small preview file next to an image Look: a JPEG of at most 48 KB.
pub fn check_thumb(bytes: &[u8]) -> Result<(), Reject> {
    if bytes.len() > THUMB_MAX {
        return Err(rule("the preview is larger than 48 KB".into()));
    }
    match image_size(bytes, "jpg") {
        Some((w, h)) if w.max(h) <= 800 => Ok(()),
        _ => Err(rule("the preview must be a JPEG of at most 800 px".into())),
    }
}

/// One line of the store's index.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub id: String,
    pub name: String,
    pub author: String,
    pub description: String,
    pub tags: Vec<String>,
    /// One of [`crate::looks::STYLES`].
    pub style: String,
    pub accent: String,
    /// Dark bg, dark ink, light bg, light ink: what a card draws.
    pub preview: [u32; 4],
    /// The picture's file name, if the Look has one.
    pub image: Option<String>,
    /// Where the store's small preview of the picture is (`thumbs/<id>.jpg`).
    pub thumb: Option<String>,
    /// The texture or gradient, so a card can draw it before the Look is installed.
    pub background: Option<String>,
    pub gradient: Option<[u32; 3]>,
    /// `Some(true)` always dark, `Some(false)` always light.
    pub dark_only: Option<bool>,
    /// How far the picture fades (only for a Look with a picture).
    pub dim: Option<u8>,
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
    style: String,
    accent: Option<String>,
    preview: Vec<String>,
    image: Option<String>,
    thumb: Option<String>,
    background: Option<String>,
    gradient: Option<Vec<String>>,
    mode: Option<String>,
    dim: Option<u8>,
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
            if !crate::looks::STYLES.iter().any(|s| s.0 == e.style) {
                return Err(rule(format!("index entry {}: unknown style", e.id)));
            }
            if e.image.is_some() != e.thumb.is_some()
                || e.image.as_deref().is_some_and(|i| {
                    !["jpg", "png", "webp"]
                        .iter()
                        .any(|x| i == format!("{}.{x}", e.id))
                })
                || e.thumb
                    .as_deref()
                    .is_some_and(|t| t != format!("thumbs/{}.jpg", e.id))
            {
                return Err(rule(format!("index entry {}: bad image or thumb", e.id)));
            }
            let preview: Vec<u32> = e
                .preview
                .iter()
                .map(|c| colour("preview", c))
                .collect::<Result<_, _>>()?;
            let preview: [u32; 4] = preview
                .try_into()
                .map_err(|_| rule(format!("index entry {}: preview needs 4 colours", e.id)))?;
            if e.background
                .as_deref()
                .is_some_and(|b| !TEXTURES.contains(&b))
            {
                return Err(rule(format!("index entry {}: unknown texture", e.id)));
            }
            let gradient = match &e.gradient {
                None => None,
                Some(g) => Some(
                    g.iter()
                        .map(|c| colour("gradient", c))
                        .collect::<Result<Vec<_>, _>>()?
                        .try_into()
                        .map_err(|_| rule(format!("index entry {}: gradient needs 3", e.id)))?,
                ),
            };
            let dark_only = match e.mode.as_deref() {
                None => None,
                Some("dark") => Some(true),
                Some("light") => Some(false),
                Some(_) => return Err(rule(format!("index entry {}: bad mode", e.id))),
            };
            Ok(Entry {
                id: e.id,
                name: e.name,
                author: e.author,
                description: e.description,
                tags: e.tags,
                style: e.style,
                accent,
                preview,
                image: e.image,
                thumb: e.thumb,
                background: e.background,
                gradient,
                dark_only,
                dim: e.dim.filter(|d| *d <= DIM_MAX),
            })
        })
        .collect()
}

/// The first eight Looks of the store, built into Mica: always installed, never removable.
const EMBEDDED: [&str; 8] = [
    include_str!("../../../themes/ember.json"),
    include_str!("../../../themes/fern.json"),
    include_str!("../../../themes/graphite.json"),
    include_str!("../../../themes/harbor.json"),
    include_str!("../../../themes/lantern.json"),
    include_str!("../../../themes/meadow.json"),
    include_str!("../../../themes/parchment.json"),
    include_str!("../../../themes/tidewater.json"),
];

pub fn embedded() -> &'static [ThemeFile] {
    static ALL: OnceLock<Vec<ThemeFile>> = OnceLock::new();
    ALL.get_or_init(|| {
        EMBEDDED
            .iter()
            .filter_map(|t| validate(t.as_bytes()).ok())
            .collect()
    })
}

/// The index lines of the built-in Looks (their descriptions work offline).
pub fn embedded_entries() -> &'static [Entry] {
    static ALL: OnceLock<Vec<Entry>> = OnceLock::new();
    ALL.get_or_init(|| {
        parse_index(include_bytes!("../../../themes/index.json"))
            .unwrap_or_default()
            .into_iter()
            .filter(|e| is_embedded(&e.id))
            .collect()
    })
}

pub fn is_embedded(id: &str) -> bool {
    embedded().iter().any(|f| f.id == id)
}

/// The Looks this profile installed from the store (each file checked again as it is read).
pub fn installed(s: &Settings) -> Vec<ThemeFile> {
    let Some(list) = s
        .get_raw(INSTALLED_KEY)
        .and_then(|v| serde_json::from_str::<Vec<String>>(v.as_str()?).ok())
    else {
        return Vec::new();
    };
    list.iter()
        .filter_map(|t| validate(t.as_bytes()).ok())
        .filter(|f| !is_embedded(&f.id))
        .collect()
}

/// Every store Look that works offline: the built-in ones and the installed ones.
pub fn available(s: &Settings) -> Vec<ThemeFile> {
    embedded().iter().cloned().chain(installed(s)).collect()
}

fn save_installed(s: &Settings, files: &[ThemeFile]) {
    let texts: Vec<&str> = files.iter().map(ThemeFile::text).collect();
    s.set_raw(INSTALLED_KEY, json!(json!(texts).to_string()));
}

/// Add a Look (or replace the one with the same id). Applying it is separate.
pub fn install(s: &Settings, f: &ThemeFile) -> Result<(), Reject> {
    if is_embedded(&f.id) {
        return Ok(());
    }
    let mut all = installed(s);
    match all.iter().position(|x| x.id == f.id) {
        Some(i) => all[i] = f.clone(),
        None if all.len() >= INSTALLED_MAX => {
            return Err(rule(format!(
                "{INSTALLED_MAX} Looks are installed; remove one first"
            )));
        }
        None => all.push(f.clone()),
    }
    save_installed(s, &all);
    Ok(())
}

/// Remove an installed Look (a built-in one stays); if it was the applied one, Stone (the
/// default) is applied instead.
pub fn remove(s: &Settings, id: &str) {
    if is_embedded(id) {
        return;
    }
    let mut all = installed(s);
    all.retain(|x| x.id != id);
    let was_applied = applied_id(s).as_deref() == Some(id);
    save_installed(s, &all);
    if was_applied && let Some(t) = themes::find("stone") {
        themes::apply(s, t);
    }
}

/// Apply through the normal settings path. `picture` is the cached copy of the Look's
/// image and the softening that keeps text readable over it (see [`ThemeFile::fit_dim`]).
/// Light or dark stays the user's choice unless the Look is always one of them.
pub fn apply(s: &Settings, f: &ThemeFile, picture: Option<(&str, u8)>) {
    s.set_raw("theme", json!("cinema"));
    s.set_raw("accent", json!(f.accent));
    if let Some(dark) = f.dark_only {
        s.set_raw("appearance", json!(if dark { "dark" } else { "light" }));
    }
    let mut blur = BackgroundBlur::Off;
    match (&f.image, picture, f.gradient, &f.background) {
        (Some(_), Some((path, dim)), ..) => {
            s.set_raw("background", json!("picture"));
            s.set_raw("background_picture", json!(path));
            s.set_raw("background_dim", json!(dim.min(DIM_MAX)));
            blur = f.blur;
        }
        (None, _, Some(_), _) => {
            s.set_raw("background", json!("builtin"));
            s.set_raw("background_builtin", json!("gradient"));
            s.set_raw("background_dim", json!(f.dim));
        }
        (None, _, None, Some(b)) => {
            s.set_raw("background", json!("builtin"));
            s.set_raw("background_builtin", json!(b));
            s.set_raw("background_dim", json!(f.dim));
        }
        _ => {
            s.set_raw("background", json!("off"));
        }
    }
    s.set_raw(
        "background_blur",
        json!(match blur {
            BackgroundBlur::Off => "off",
            BackgroundBlur::Light => "light",
            BackgroundBlur::Strong => "strong",
        }),
    );
    s.set_raw(themes::KEY, json!(format!("{PRESET_PREFIX}{}", f.id)));
    s.touch(themes::KEY);
}

/// The id of the applied store Look, if one is applied.
pub fn applied_id(s: &Settings) -> Option<String> {
    s.get_raw(themes::KEY)?
        .as_str()?
        .strip_prefix(PRESET_PREFIX)
        .map(str::to_owned)
}

/// The applied store Look, if it is still available.
pub fn current(s: &Settings) -> Option<ThemeFile> {
    let id = applied_id(s)?;
    available(s).into_iter().find(|f| f.id == id)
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
            "description":"Calm teal.","tags":["calm"],"style":"cool","accent":"teal","preview":["#101A1E","#E3EEF1","#F4F7F8","#16252B"]}]}"##;
        let v = parse_index(ok.as_bytes()).expect("index");
        assert_eq!(v[0].file(), "harbor.json");
        assert_eq!(v[0].image, None);
        let pic = ok.replace(
            "\"accent\"",
            "\"image\":\"harbor.jpg\",\"thumb\":\"thumbs/harbor.jpg\",\"accent\"",
        );
        assert_eq!(
            parse_index(pic.as_bytes())
                .expect("picture")
                .remove(0)
                .thumb
                .as_deref(),
            Some("thumbs/harbor.jpg")
        );
        for bad in [
            ok.replace("harbor.json", "other.json"),
            ok.replace("\"version\":1,\"themes\"", "\"version\":2,\"themes\""),
            ok.replace("Calm teal.", "https://x.example"),
            ok.replace("\"A\"", "\"A\",\"extra\":1"),
            ok.replace("\"#101A1E\",", ""),
            ok.replace("\"cool\"", "\"loud\""),
            pic.replace("thumbs/harbor.jpg", "thumbs/../x.jpg"),
            pic.replace("\"thumb\":\"thumbs/harbor.jpg\",", ""),
            pic.replace("harbor.jpg", "x.gif"),
        ] {
            assert!(parse_index(bad.as_bytes()).is_err(), "{bad}");
        }
    }

    #[test]
    fn backgrounds_blur_and_mode_are_checked() {
        let tex = |extra: &str| {
            validate(
                good()
                    .replace("\"background\":\"grain\",", extra)
                    .as_bytes(),
            )
        };
        let f = tex("\"image\":\"harbor.jpg\",\"dim\":40,\"blur\":\"light\",\"mode\":\"dark\",")
            .expect("image look");
        assert_eq!(
            (f.image.as_deref(), f.dim, f.blur, f.dark_only),
            (Some("harbor.jpg"), 40, BackgroundBlur::Light, Some(true))
        );
        let g = tex("\"mode\":\"dark\",\"gradient\":[\"#1A2A30\",\"#101A1E\",\"#0C1417\"],")
            .expect("gradient");
        assert_eq!(g.gradient, Some([0x1A2A30, 0x101A1E, 0x0C1417]));
        for (what, extra) in [
            (
                "two backgrounds",
                "\"background\":\"grain\",\"image\":\"harbor.jpg\",",
            ),
            ("other file name", "\"image\":\"other.jpg\","),
            ("gif", "\"image\":\"harbor.gif\","),
            ("dim too big", "\"image\":\"harbor.jpg\",\"dim\":81,"),
            ("blur without image", "\"blur\":\"light\","),
            ("bad blur", "\"image\":\"harbor.jpg\",\"blur\":\"huge\","),
            ("bad mode", "\"mode\":\"dusk\","),
            (
                "two stops",
                "\"mode\":\"dark\",\"gradient\":[\"#1A2A30\",\"#101A1E\"],",
            ),
            (
                "banned stop",
                "\"gradient\":[\"#1A2A30\",\"#101A1E\",\"#601040\"],",
            ),
            (
                "stop too bright for the text",
                "\"mode\":\"dark\",\"gradient\":[\"#1A2A30\",\"#101A1E\",\"#808080\"],",
            ),
        ] {
            assert!(tex(extra).is_err(), "{what}");
        }
    }

    #[test]
    fn dim_grows_until_text_is_readable_over_the_picture() {
        // A Look that is light and dark: both must read, so a wide-range picture is softened.
        let both = validate(good().as_bytes()).expect("valid");
        let d = both.fit_dim(10, 220).expect("fits");
        assert!((40..=DIM_MAX).contains(&d), "{d}");
        let dark = validate(
            good()
                .replace("\"background\":\"grain\",", "\"mode\":\"dark\",")
                .as_bytes(),
        )
        .expect("valid");
        assert_eq!(dark.fit_dim(250, 20), Some(0), "a dark picture needs none");
        let bright = dark.fit_dim(0, 255).expect("fits");
        assert!(bright > 40, "a bright picture is softened: {bright}");
        let own = validate(
            good()
                .replace("\"background\":\"grain\",", "\"dim\":50,\"mode\":\"dark\",")
                .as_bytes(),
        )
        .expect("valid");
        assert_eq!(own.fit_dim(0, 20), Some(50), "never less than its own dim");
    }

    fn png(w: u32, h: u32) -> Vec<u8> {
        let mut v = vec![0x89, b'P', b'N', b'G', 13, 10, 26, 10, 0, 0, 0, 13];
        v.extend(b"IHDR");
        v.extend(w.to_be_bytes());
        v.extend(h.to_be_bytes());
        v
    }

    #[test]
    fn pictures_are_checked_by_type_size_and_dimensions() {
        assert_eq!(check_image(&png(1920, 1200), "a.png"), Ok((1920, 1200)));
        assert!(check_image(&png(3201, 100), "a.png").is_err());
        assert!(
            check_image(&png(100, 100), "a.jpg").is_err(),
            "type must match the name"
        );
        assert!(check_image(&vec![0u8; IMAGE_MAX + 1], "a.png").is_err());
        let jpeg = [
            0xFF, 0xD8, 0xFF, 0xE0, 0, 4, 0, 0, 0xFF, 0xC0, 0, 17, 8, 0x03, 0xE8, 0x07, 0xD0, 3, 1,
            0x22, 0, 2, 0x11, 1, 3, 0x11, 1,
        ];
        assert_eq!(check_image(&jpeg, "a.jpg"), Ok((2000, 1000)));
        let mut webp = b"RIFF\0\0\0\0WEBPVP8X".to_vec();
        webp.extend([10, 0, 0, 0, 0, 0, 0, 0]);
        webp.extend([0x7F, 0x07, 0, 0x37, 0x04, 0]);
        assert_eq!(check_image(&webp, "a.webp"), Ok((1920, 1080)));
        assert!(check_image(b"GIF89a....", "a.jpg").is_err());
        assert!(check_image(&[], "a.png").is_err());
    }

    #[test]
    fn install_apply_and_remove_per_profile() {
        let s = Settings::new(MemoryBackend::default());
        let f = validate(good().as_bytes()).expect("valid");
        assert!(is_embedded("harbor"), "the eight first Looks are built in");
        let mine = validate(good().replace("harbor", "creek").as_bytes()).expect("valid");
        install(&s, &mine).expect("install");
        apply(&s, &mine, None);
        assert_eq!(installed(&s).len(), 1);
        assert_eq!(current(&s).map(|c| c.id), Some("creek".into()));
        assert_eq!(s.get_raw("accent"), Some(json!("teal")));
        remove(&s, "creek");
        assert!(installed(&s).is_empty());
        assert_eq!(s.get_raw(themes::KEY), Some(json!("stone")));
        // a built-in one is available without installing and cannot be removed
        apply(&s, &f, None);
        assert_eq!(current(&s).map(|c| c.id), Some("harbor".into()));
        remove(&s, "harbor");
        assert_eq!(available(&s).len(), 8);
        assert_eq!(current(&s).map(|c| c.id), Some("harbor".into()));
    }

    #[test]
    fn a_picture_look_is_applied_with_its_cached_file_and_softening() {
        let s = Settings::new(MemoryBackend::default());
        let f = validate(
            good()
                .replace(
                    "\"background\":\"grain\",",
                    "\"image\":\"harbor.jpg\",\"blur\":\"strong\",\"mode\":\"dark\",",
                )
                .as_bytes(),
        )
        .expect("valid");
        apply(&s, &f, Some(("/cache/harbor.jpg", 47)));
        assert_eq!(s.get_raw("background"), Some(json!("picture")));
        assert_eq!(
            s.get_raw("background_picture"),
            Some(json!("/cache/harbor.jpg"))
        );
        assert_eq!(s.get_raw("background_dim"), Some(json!(47)));
        assert_eq!(s.get_raw("background_blur"), Some(json!("strong")));
        assert_eq!(s.get_raw("appearance"), Some(json!("dark")));
        // without the file (not cached yet) the colours still apply, with no background
        apply(&s, &f, None);
        assert_eq!(s.get_raw("background"), Some(json!("off")));
    }

    #[test]
    fn a_tampered_stored_file_is_dropped() {
        let s = Settings::new(MemoryBackend::default());
        let bad = good().replace("teal", "crimson");
        let ok = good().replace("harbor", "creek");
        s.set_raw(INSTALLED_KEY, json!(json!([bad, ok]).to_string()));
        assert_eq!(installed(&s).len(), 1);
    }

    /// Every file in the repository's themes/ folder passes, and the index agrees with them.
    #[test]
    fn the_built_in_looks_have_index_lines() {
        assert_eq!(embedded_entries().len(), 8);
    }

    #[test]
    fn every_shipped_theme_is_valid() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../themes");
        let index = std::fs::read(dir.join("index.json")).expect("themes/index.json");
        let entries = parse_index(&index).expect("index.json");
        assert!(
            entries.len() >= 50,
            "ship the eight first Looks and many more"
        );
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
            assert_eq!(
                (
                    &entry.image,
                    &entry.background,
                    entry.gradient,
                    entry.dark_only
                ),
                (&f.image, &f.background, f.gradient, f.dark_only),
                "{}: index and file agree on the background and mode",
                f.id
            );
            if let Some(img) = &f.image {
                assert_eq!(
                    entry.dim,
                    Some(f.dim),
                    "{}: index and file agree on dim",
                    f.id
                );
                let bytes = std::fs::read(dir.join(img)).unwrap_or_else(|e| panic!("{img}: {e}"));
                check_image(&bytes, img).unwrap_or_else(|e| panic!("{img}: {e}"));
                let thumb = std::fs::read(dir.join(entry.thumb.as_deref().unwrap_or("none")))
                    .unwrap_or_else(|e| panic!("{}: thumb {e}", f.id));
                check_thumb(&thumb).unwrap_or_else(|e| panic!("{} thumb: {e}", f.id));
            }
        }
        assert_eq!(files, entries.len(), "every index entry has a file");
    }
}
