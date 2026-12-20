//! Profiles: separate people in one app. Each profile has its own data folder with its own
//! `mica.db` and picture store, so nothing of one can reach another through a forgotten
//! filter. The existing data folder is the first profile and is never moved or rewritten;
//! the others live in `profiles/<id>/` beside it. `profiles.json` in the top folder lists
//! them. A switch relaunches the app into the chosen profile (see [`relaunch`]): the store,
//! the settings and every cache are process-wide, so a fresh process is the one switch
//! that cannot leak.

use std::fs;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use mica_store::{Store, StoreError};
use serde_json::{Value, json};

/// The id of the first profile: the data folder as it already was.
pub const FIRST: &str = "main";
pub const FIRST_NAME: &str = "Main";
pub const MAX_NAME: usize = 24;
pub const MAX_PROFILES: usize = 8;
/// Profile colours: the app's accents, never red, pink, purple or peach.
pub const COLOURS: [&str; 6] = ["amber", "highlighter", "blue", "teal", "green", "yellow"];

const FILE: &str = "profiles.json";
const FLAG_PROFILE: &str = "--profile=";
const FLAG_PARENT: &str = "--relaunch-from=";

/// Settings kept the same in every profile: copied from the profile being left into the one
/// being entered at every switch, and into a new profile when it is made.
pub const SHARED: &[&str] = &[
    "shortcut_overrides",
    "crash_reports",
    "menu_bar_item",
    "app_icon",
    "language",
];

/// Settings copied once, into a new profile, so it does not start as a first launch: no
/// intro again, no one-time migration run on an empty profile.
pub const SEEDED: &[&str] = &["intro_done", "sponsorblock_migrated", "stone_switched"];

/// Every other setting belongs to the profile (look, Home, Lock in, privacy, playback). The
/// list exists so a test fails when a new setting is classified nowhere.
#[cfg(test)]
const PER_PROFILE: &[&str] = &[
    "theme",
    "appearance",
    "accent",
    "theme_preset",
    "font",
    "text_size",
    "density",
    "videos_per_row",
    "shorts_on_home",
    "launch_animation",
    "open_on",
    "memory_meter",
    "sidebar_collapsed",
    "focus_mode",
    "history_paused",
    "search_history_paused",
    "layout_preset",
    "addon_sponsorblock",
    "addon_dislikes",
    "addon_dearrow",
    "addon_dearrow_thumbs",
    "autoplay",
    "resume_playback",
    "default_quality",
    "captions_default",
    "caption_size",
    "caption_look",
    "caption_place",
    "download_quality",
    "download_audio_only",
    "region",
    "card_size",
    "title_lines",
    "show_avatar",
    "show_views",
    "show_age",
    "show_duration",
    "show_progress",
    "thumb_radius",
    "list_view",
    "hide_watched",
    "home_continue",
    "home_subscriptions",
    "home_topics",
    "home_categories",
    "home_categories_fav",
    "home_categories_keep",
    "home_categories_never",
    "home_categories_off",
    "chips_bar",
    "sidebar_badges",
    "sidebar_more_count",
    "sidebar_order",
    "sidebar_pin_shorts",
    "sidebar_pin_subscriptions",
    "sidebar_pin_history",
    "sidebar_pin_playlists",
    "sidebar_pin_watch_later",
    "sidebar_pin_downloads",
    "sidebar_show_shorts",
    "sidebar_show_subscriptions",
    "sidebar_show_history",
    "sidebar_show_playlists",
    "sidebar_show_watch_later",
    "sidebar_show_downloads",
    "sidebar_show_explore",
    "contrast_boost",
    "motion",
    "cursor",
    "cursor_size",
    "transparency",
    "window_background",
    "background",
    "background_builtin",
    "background_picture",
    "look_surface",
    "look_colour",
    "look_strength",
    "home_follows",
    "home_import_dismissed",
    "lock_in",
    "lock_auth",
    "picture_text",
    "background_dim",
    "background_blur",
    "toolbar_downloads",
    "toolbar_customize",
    "click_action",
    "link_open",
    "confirm_destructive",
    "history_retention",
    "search_retention",
    "search_sort",
    "search_filter",
    "notifications_bell",
    "bell_channels",
    "word_filters",
    "notification_sound",
    "private_session",
    "sync_youtube",
    "sync_last",
    "sync_expired",
    "try_other_ways",
    "smart_quality",
    "sharpen_lowres",
    "smooth_motion",
    "default_speed",
    "speed_per_channel",
    "original_audio",
    "background_play",
    "stable_volume",
    "fill_screen",
    "cinema_sound",
    "hold_space_2x",
    "skip_seconds",
    "sleep_default",
    "pip_auto",
    "download_format",
    "storage_limit",
    "embed_metadata",
    "embed_chapters",
    "embed_subtitles",
    "wifi_only",
    "segment_sponsor",
    "segment_self_promo",
    "segment_interaction",
    "segment_intro",
    "segment_outro",
    "segment_off_topic",
    "search_suggestions_online",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Profile {
    pub id: String,
    pub name: String,
    pub colour: String,
    /// Milliseconds since 1970 when it was last entered; 0 when never.
    pub last_used: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Registry {
    pub profiles: Vec<Profile>,
    /// The profile entered when none is asked for.
    pub last: String,
    /// False when this is a fallback or a list from a newer Mica: reading it is fine, but
    /// writing it back at launch would lose what it held.
    pub intact: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    Name,
    Taken,
    Full,
    Unknown,
    First,
    Active,
    Io(String),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Error::Name => "Give the profile a name",
            Error::Taken => "Another profile already has that name",
            Error::Full => "There is no room for another profile",
            Error::Unknown => "That profile does not exist",
            Error::First => "The first profile cannot be removed",
            Error::Active => "Switch to another profile before removing this one",
            Error::Io(_) => "The change could not be saved",
        })
    }
}

impl From<io::Error> for Error {
    fn from(e: io::Error) -> Error {
        Error::Io(e.kind().to_string())
    }
}

/// A plain generated id (`p` and 12 lowercase hex digits), or the first profile's.
pub fn valid_id(id: &str) -> bool {
    id == FIRST
        || (id.len() == 13
            && id.starts_with('p')
            && id[1..]
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)))
}

pub fn new_id() -> String {
    let mut b = [0u8; 6];
    let ok = fs::File::open("/dev/urandom").and_then(|mut f| f.read_exact(&mut b));
    if ok.is_err() {
        let t = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        b.copy_from_slice(&(t ^ u128::from(std::process::id())).to_le_bytes()[..6]);
    }
    let mut id = String::from("p");
    for x in b {
        id.push_str(&format!("{x:02x}"));
    }
    id
}

/// The folder of a profile: the top folder for the first, else `profiles/<id>`. The id is
/// checked here too, so a path can never be built from anything else.
pub fn dir_of(top: &Path, id: &str) -> Option<PathBuf> {
    if id == FIRST {
        Some(top.to_path_buf())
    } else if valid_id(id) {
        Some(top.join("profiles").join(id))
    } else {
        None
    }
}

/// A name as it is kept: trimmed, no control characters, at most [`MAX_NAME`] characters;
/// `None` when nothing is left.
pub fn clean_name(raw: &str) -> Option<String> {
    let s: String = raw
        .chars()
        .filter(|c| !c.is_control() && !invisible(*c))
        .collect();
    let s: String = s.trim().chars().take(MAX_NAME).collect();
    let s = s.trim().to_owned();
    (!s.is_empty()).then_some(s)
}

/// Zero-width and direction-changing marks: a name with one could show reversed or hidden.
fn invisible(c: char) -> bool {
    matches!(c, '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2060}'..='\u{2064}' | '\u{2066}'..='\u{2069}' | '\u{FEFF}')
}

/// The letter in the circle.
pub fn initial(name: &str) -> String {
    name.chars()
        .find(|c| c.is_alphanumeric())
        .map_or_else(|| "?".into(), |c| c.to_uppercase().to_string())
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(0))
}

fn first_profile() -> Profile {
    Profile {
        id: FIRST.into(),
        name: FIRST_NAME.into(),
        colour: COLOURS[0].into(),
        last_used: 0,
    }
}

impl Registry {
    fn only_first() -> Registry {
        Registry {
            profiles: vec![first_profile()],
            last: FIRST.into(),
            intact: true,
        }
    }

    /// The list from `profiles.json`. It never fails: a missing file is one profile, and a
    /// broken one falls back to the first profile, keeps a copy of the broken file and finds
    /// the other profiles' folders again, so no data is lost or left out of reach.
    pub fn load(top: &Path) -> Registry {
        let path = top.join(FILE);
        let text = match fs::read_to_string(&path) {
            Ok(t) => t,
            // Folders without a list (the file was deleted or lost in a restore) are found again.
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                return if top.join("profiles").is_dir() {
                    Registry::broken(top)
                } else {
                    Registry::only_first()
                };
            }
            Err(_) => return Registry::broken(top),
        };
        Registry::parse(&text).unwrap_or_else(|| {
            let keep = top.join("profiles.json.broken");
            if !keep.exists() {
                let _ = fs::copy(&path, keep);
            }
            Registry::broken(top)
        })
    }

    fn broken(top: &Path) -> Registry {
        let mut r = Registry::only_first();
        r.intact = false;
        let found = fs::read_dir(top.join("profiles"))
            .into_iter()
            .flatten()
            .flatten();
        let mut ids: Vec<String> = found
            .filter(|e| e.path().is_dir())
            .filter_map(|e| e.file_name().into_string().ok())
            .filter(|n| valid_id(n) && n != FIRST)
            .collect();
        ids.sort();
        for id in ids.into_iter().take(MAX_PROFILES - 1) {
            let n = r.profiles.len();
            r.profiles.push(Profile {
                id,
                name: format!("Profile {}", n + 1),
                colour: COLOURS[n % COLOURS.len()].into(),
                last_used: 0,
            });
        }
        r
    }

    fn parse(text: &str) -> Option<Registry> {
        let v: Value = serde_json::from_str(text).ok()?;
        let list = v.get("profiles")?.as_array()?;
        let mut profiles: Vec<Profile> = Vec::new();
        for (i, p) in list.iter().enumerate() {
            let Some(id) = p
                .get("id")
                .and_then(Value::as_str)
                .filter(|id| valid_id(id))
            else {
                continue;
            };
            if profiles.iter().any(|x| x.id == id) || profiles.len() >= MAX_PROFILES {
                continue;
            }
            let name = p
                .get("name")
                .and_then(Value::as_str)
                .and_then(clean_name)
                .unwrap_or_else(|| format!("Profile {}", i + 1));
            let colour = p
                .get("colour")
                .and_then(Value::as_str)
                .filter(|c| COLOURS.contains(c))
                .unwrap_or(COLOURS[i % COLOURS.len()])
                .to_owned();
            let last_used = p.get("last_used").and_then(Value::as_i64).unwrap_or(0);
            profiles.push(Profile {
                id: id.into(),
                name,
                colour,
                last_used,
            });
        }
        // The first profile is the owner's existing data: it is always there.
        if !profiles.iter().any(|p| p.id == FIRST) {
            profiles.insert(0, first_profile());
        }
        let last = v
            .get("last")
            .and_then(Value::as_str)
            .filter(|l| profiles.iter().any(|p| p.id == *l))
            .unwrap_or(FIRST)
            .to_owned();
        let intact = v.get("version").and_then(Value::as_i64).unwrap_or(1) <= 1;
        Some(Registry {
            profiles,
            last,
            intact,
        })
    }

    pub fn get(&self, id: &str) -> Option<&Profile> {
        self.profiles.iter().find(|p| p.id == id)
    }

    /// Write the list atomically (a temporary file in the same folder, then a rename).
    pub fn save(&self, top: &Path) -> io::Result<()> {
        let v = json!({
            "version": 1,
            "last": self.last,
            "profiles": self.profiles.iter().map(|p| json!({
                "id": p.id, "name": p.name, "colour": p.colour, "last_used": p.last_used,
            })).collect::<Vec<_>>(),
        });
        write_atomic(&top.join(FILE), v.to_string().as_bytes())
    }

    /// No other profile (not `except`) has this name, ignoring case.
    fn check_free(&self, name: &str, except: &str) -> Result<(), Error> {
        let key = name.to_lowercase();
        if self
            .profiles
            .iter()
            .any(|p| p.id != except && p.name.to_lowercase() == key)
        {
            return Err(Error::Taken);
        }
        Ok(())
    }

    /// A new profile. Its folder is made when it is first entered.
    pub fn add(&mut self, name: &str, colour: Option<&str>) -> Result<Profile, Error> {
        let name = clean_name(name).ok_or(Error::Name)?;
        self.check_free(&name, "")?;
        if self.profiles.len() >= MAX_PROFILES {
            return Err(Error::Full);
        }
        let colour = colour
            .filter(|c| COLOURS.contains(c))
            .or_else(|| {
                COLOURS
                    .iter()
                    .find(|c| !self.profiles.iter().any(|p| p.colour == **c))
                    .copied()
            })
            .unwrap_or(COLOURS[self.profiles.len() % COLOURS.len()]);
        let mut id = new_id();
        while self.get(&id).is_some() {
            id = new_id();
        }
        let p = Profile {
            id,
            name,
            colour: colour.into(),
            last_used: 0,
        };
        self.profiles.push(p.clone());
        Ok(p)
    }

    pub fn rename(&mut self, id: &str, name: &str) -> Result<(), Error> {
        let name = clean_name(name).ok_or(Error::Name)?;
        self.check_free(&name, id)?;
        self.profiles
            .iter_mut()
            .find(|p| p.id == id)
            .ok_or(Error::Unknown)?
            .name = name;
        Ok(())
    }

    pub fn set_colour(&mut self, id: &str, colour: &str) -> Result<(), Error> {
        if !COLOURS.contains(&colour) {
            return Err(Error::Unknown);
        }
        self.profiles
            .iter_mut()
            .find(|p| p.id == id)
            .ok_or(Error::Unknown)?
            .colour = colour.into();
        Ok(())
    }

    /// Take `id` out of the list. The first profile and the one in use stay.
    pub fn remove(&mut self, id: &str, active: &str) -> Result<Profile, Error> {
        if id == FIRST {
            return Err(Error::First);
        }
        if id == active {
            return Err(Error::Active);
        }
        let i = self
            .profiles
            .iter()
            .position(|p| p.id == id)
            .ok_or(Error::Unknown)?;
        let p = self.profiles.remove(i);
        if self.last == p.id {
            self.last = FIRST.into();
        }
        Ok(p)
    }
}

fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    use std::os::unix::fs::OpenOptionsExt;
    let tmp = path.with_extension("json.tmp");
    let mut f = fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(&tmp)?;
    f.write_all(bytes)?;
    f.sync_all()?;
    drop(f);
    fs::rename(&tmp, path).inspect_err(|_| {
        let _ = fs::remove_file(&tmp);
    })
}

/// Remove a profile for good from the app's point of view: its folder goes through `trash`
/// (the Trash, so it can still be put back), then the list is saved. If `trash` fails,
/// nothing has changed.
pub fn remove(
    top: &Path,
    id: &str,
    active: &str,
    trash: impl FnOnce(&Path) -> io::Result<()>,
) -> Result<Profile, Error> {
    let mut reg = Registry::load(top);
    let p = reg.remove(id, active)?;
    let dir = dir_of(top, id).ok_or(Error::Unknown)?;
    if dir.exists() {
        trash(&dir)?;
    }
    reg.save(top)?;
    Ok(p)
}

/// Move a folder to the Trash.
pub fn move_to_trash(dir: &Path) -> io::Result<()> {
    use objc2_foundation::{NSFileManager, NSString, NSURL};
    let url = NSURL::fileURLWithPath(&NSString::from_str(&dir.to_string_lossy()));
    NSFileManager::defaultManager()
        .trashItemAtURL_resultingItemURL_error(&url, None)
        .map_err(|e| io::Error::other(e.localizedDescription().to_string()))
}

// ---- Settings that follow the person across profiles ----

fn copy_keys(from: &Store, to: &Store, keys: &[&[&str]]) -> Result<(), StoreError> {
    let rows = from.setting_rows()?;
    for (k, v) in rows {
        if keys.iter().any(|l| l.contains(&k.as_str())) {
            to.put_setting(&k, &v)?;
        }
    }
    to.flush()
}

/// A new profile's database: the shared settings and the first-launch markers.
pub fn seed(from: &Store, to: &Store) -> Result<(), StoreError> {
    copy_keys(from, to, &[SHARED, SEEDED])?;
    // No first-run film in a profile made inside a running app, whatever the old one holds.
    to.put_setting("intro_done", "true")?;
    to.flush()
}

/// Make a profile's folder (and `profiles/` above it) readable by the owner only. A folder
/// that exists keeps its permissions.
pub fn make_private_dir(dir: &Path) -> io::Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)
}

/// The shared settings of the profile being left, into the one being entered.
pub fn sync_shared(from: &Store, to: &Store) -> Result<(), StoreError> {
    copy_keys(from, to, &[SHARED])
}

// ---- The profile this run uses ----

pub struct Active {
    pub id: String,
    pub dir: PathBuf,
    pub top: PathBuf,
}

/// `--profile=<id>` from the arguments, only if it is a valid id.
fn profile_flag(args: &[String]) -> Option<&str> {
    args.iter()
        .find_map(|a| a.strip_prefix(FLAG_PROFILE))
        .filter(|id| valid_id(id))
}

/// The profile to enter: the one asked for, else the last used, else the first.
pub fn choose<'a>(reg: &'a Registry, asked: Option<&str>) -> &'a str {
    asked
        .and_then(|a| reg.get(a))
        .or_else(|| reg.get(&reg.last))
        .map_or(FIRST, |p| p.id.as_str())
}

/// The profile this run uses, decided once from the data folder and the arguments.
pub fn active() -> Option<&'static Active> {
    static ACTIVE: OnceLock<Option<Active>> = OnceLock::new();
    ACTIVE
        .get_or_init(|| {
            let top = crate::startup::top_folder()?;
            let args: Vec<String> = std::env::args().collect();
            let mut reg = Registry::load(&top);
            let id = choose(&reg, profile_flag(&args)).to_owned();
            let dir = dir_of(&top, &id)?;
            // Only a person who has made profiles has a list to keep up to date.
            if reg.intact && top.join(FILE).exists() {
                reg.last.clone_from(&id);
                let t = now_ms();
                if let Some(p) = reg.profiles.iter_mut().find(|p| p.id == id) {
                    p.last_used = t;
                }
                if reg.save(&top).is_err() {
                    eprintln!("mica: could not save the profile list");
                }
            }
            Some(Active { id, dir, top })
        })
        .as_ref()
}

pub fn active_id() -> &'static str {
    active().map_or(FIRST, |a| a.id.as_str())
}

pub fn registry() -> Registry {
    active().map_or_else(Registry::only_first, |a| Registry::load(&a.top))
}

/// Save a changed list and tell the bar. `top` is the data folder.
pub fn commit(reg: &Registry) -> Result<(), Error> {
    let a = active().ok_or(Error::Unknown)?;
    reg.save(&a.top)?;
    Ok(())
}

// ---- Switching: a fresh process ----

/// The arguments for the next process: ours without the profile and relaunch flags, plus
/// the profile to enter and the process that must be gone first.
pub fn relaunch_args(args: &[String], id: &str, parent: u32) -> Vec<String> {
    let mut out: Vec<String> = args
        .iter()
        .skip(1)
        .filter(|a| {
            !a.starts_with(FLAG_PROFILE)
                && !a.starts_with(FLAG_PARENT)
                && a.as_str() != "--force-first-launch"
        })
        .cloned()
        .collect();
    out.push(format!("{FLAG_PROFILE}{id}"));
    out.push(format!("{FLAG_PARENT}{parent}"));
    out
}

/// Start this same program again, into profile `id`. The new process waits until this one
/// has gone before it opens anything ([`wait_for_parent`]), so there is never a second
/// copy and never two writers on one database. It runs the executable that is running now,
/// so the app can sit in any folder, and keeps the environment (a test copy keeps its
/// hidden window; its step script is replaced by `MICA_TEST_STEPS_CHILD`).
pub fn relaunch(id: &str) -> io::Result<()> {
    if !valid_id(id) {
        return Err(io::Error::other("not a profile id"));
    }
    let args: Vec<String> = std::env::args().collect();
    let mut cmd = std::process::Command::new(std::env::current_exe()?);
    cmd.args(relaunch_args(&args, id, std::process::id()))
        .stdin(std::process::Stdio::null());
    match std::env::var("MICA_TEST_STEPS_CHILD") {
        Ok(steps) => cmd.env("MICA_TEST_STEPS", steps),
        Err(_) => cmd.env_remove("MICA_TEST_STEPS"),
    };
    cmd.env_remove("MICA_TEST_STEPS_CHILD").spawn().map(drop)
}

/// First thing in a process started by [`relaunch`]: wait for the one that started it to
/// go. If it does not go within 30 seconds this process ends instead of opening a second
/// copy.
pub fn wait_for_parent() {
    let args: Vec<String> = std::env::args().collect();
    let Some(parent) = args
        .iter()
        .find_map(|a| a.strip_prefix(FLAG_PARENT))
        .and_then(|p| p.parse::<i32>().ok())
    else {
        return;
    };
    for _ in 0..600 {
        // Once the starting process is gone this one belongs to launchd.
        unsafe extern "C" {
            fn getppid() -> i32;
        }
        // SAFETY: getppid has no arguments and cannot fail.
        if unsafe { getppid() } != parent {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    std::process::exit(0);
}

#[cfg(test)]
mod tests {
    use super::*;
    use mica_store::{ChannelRow, VideoRow};

    fn tmp(tag: &str) -> PathBuf {
        static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        use std::sync::atomic::Ordering;
        let d = std::env::temp_dir().join(format!(
            "mica-profiles-{tag}-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).expect("temp folder");
        d
    }

    #[test]
    fn every_setting_is_classified_exactly_once() {
        let lists = [SHARED, SEEDED, PER_PROFILE];
        for k in mica_core::settings::ALL_KEYS {
            let n = lists.iter().filter(|l| l.contains(k)).count();
            assert_eq!(
                n, 1,
                "setting {k} must be in exactly one of SHARED, SEEDED, PER_PROFILE"
            );
        }
        for l in lists {
            for k in l {
                assert!(
                    mica_core::settings::ALL_KEYS.contains(k),
                    "{k} is not a setting"
                );
            }
        }
    }

    #[test]
    fn only_plain_generated_ids_are_accepted() {
        assert!(valid_id("main"));
        assert!(valid_id(&new_id()));
        assert!(valid_id("p0123456789ab"));
        for bad in [
            "",
            "..",
            "../x",
            "p../../../x",
            "main/",
            "/main",
            "p0123456789AB",
            "p0123456789a",
            "p0123456789abc",
            "q0123456789ab",
            "p0123456789a/",
            "Main",
            "p0123456789a\0",
        ] {
            assert!(!valid_id(bad), "{bad:?}");
            assert!(dir_of(Path::new("/x"), bad).is_none(), "{bad:?}");
        }
        assert_eq!(dir_of(Path::new("/x"), "main"), Some(PathBuf::from("/x")));
        assert_eq!(
            dir_of(Path::new("/x"), "p0123456789ab"),
            Some(PathBuf::from("/x/profiles/p0123456789ab"))
        );
    }

    #[test]
    fn names_are_cleaned() {
        assert_eq!(clean_name("  Sam \n").as_deref(), Some("Sam"));
        assert_eq!(clean_name("   "), None);
        assert_eq!(
            clean_name("a".repeat(50).as_str()).map(|n| n.len()),
            Some(MAX_NAME)
        );
        assert_eq!(initial("sam"), "S");
        assert_eq!(initial("  -x"), "X");
    }

    #[test]
    fn a_lost_list_finds_the_folders_and_a_newer_list_is_not_written_back() {
        let top = tmp("lost");
        fs::create_dir_all(top.join("profiles/p0123456789ab")).expect("folder");
        let r = Registry::load(&top);
        assert_eq!(r.profiles.len(), 2);
        assert!(!r.intact);
        let top = tmp("newer");
        fs::write(
            top.join(FILE),
            r#"{"version":2,"profiles":[{"id":"main","name":"A"}]}"#,
        )
        .expect("write");
        assert!(!Registry::load(&top).intact);
        assert_eq!(clean_name("a\u{202E}b\u{200B}c").as_deref(), Some("abc"));
    }

    #[test]
    fn two_profiles_cannot_share_a_name() {
        let mut r = Registry::only_first();
        let first = r.profiles[0].name.clone();
        assert_eq!(r.add(&first.to_uppercase(), None), Err(Error::Taken));
        let sam = r.add("Sam", None).expect("add").id;
        assert_eq!(r.add(" sam ", None), Err(Error::Taken));
        assert_eq!(r.rename(&sam, &first.to_lowercase()), Err(Error::Taken));
        assert_eq!(r.rename(&sam, "SAM"), Ok(()), "own name, other case");
        assert_eq!(r.profiles.len(), 2);
    }

    #[test]
    fn no_file_is_one_profile_and_nothing_is_written() {
        let top = tmp("nofile");
        let r = Registry::load(&top);
        assert_eq!(r.profiles.len(), 1);
        assert_eq!(r.last, FIRST);
        assert!(!top.join(FILE).exists());
    }

    #[test]
    fn a_broken_file_falls_back_to_the_first_profile_and_finds_the_others() {
        let top = tmp("broken");
        let id = "p0123456789ab";
        fs::create_dir_all(top.join("profiles").join(id)).expect("folder");
        fs::create_dir_all(top.join("profiles").join("not-an-id")).expect("folder");
        for text in ["{ not json", "[]", "{\"profiles\": 4}", ""] {
            fs::write(top.join(FILE), text).expect("write");
            let r = Registry::load(&top);
            assert_eq!(r.last, FIRST, "{text:?}");
            let ids: Vec<_> = r.profiles.iter().map(|p| p.id.as_str()).collect();
            assert_eq!(
                ids,
                [FIRST, id],
                "the folder on disk is still listed: {text:?}"
            );
        }
        assert!(
            top.join("profiles.json.broken").exists(),
            "a copy of the broken file is kept"
        );
    }

    #[test]
    fn bad_entries_are_dropped_and_the_first_profile_is_always_there() {
        let top = tmp("entries");
        let text = r#"{"last":"p0123456789ab","profiles":[
            {"id":"../../etc","name":"x"},
            {"id":"p0123456789ab","name":"  Sam  ","colour":"red"},
            {"id":"p0123456789ab","name":"Twin"},
            {"id":"p00000000000f","name":""}]}"#;
        fs::write(top.join(FILE), text).expect("write");
        let r = Registry::load(&top);
        let ids: Vec<_> = r.profiles.iter().map(|p| p.id.as_str()).collect();
        assert_eq!(ids, [FIRST, "p0123456789ab", "p00000000000f"]);
        assert_eq!(r.get("p0123456789ab").map(|p| p.name.as_str()), Some("Sam"));
        assert!(
            COLOURS.contains(&r.profiles[1].colour.as_str()),
            "a bad colour is replaced"
        );
        assert_eq!(
            r.get("p00000000000f").map(|p| p.name.as_str()),
            Some("Profile 4")
        );
        assert_eq!(r.last, "p0123456789ab");
    }

    #[test]
    fn the_list_survives_a_round_trip_and_leaves_no_temporary_file() {
        let top = tmp("roundtrip");
        let mut r = Registry::load(&top);
        let p = r.add("Sam", Some("teal")).expect("added");
        r.last = p.id.clone();
        r.save(&top).expect("saved");
        assert_eq!(Registry::load(&top), r);
        let names: Vec<_> = fs::read_dir(&top)
            .expect("dir")
            .flatten()
            .map(|e| e.file_name())
            .collect();
        assert_eq!(names, [FILE]);
    }

    #[test]
    fn adding_renaming_and_colours_follow_the_rules() {
        let mut r = Registry::only_first();
        assert_eq!(r.add(" ", None), Err(Error::Name));
        let a = r.add("Sam", None).expect("added");
        assert_ne!(
            a.colour, r.profiles[0].colour,
            "a new profile takes a colour not in use"
        );
        assert!(COLOURS.contains(&a.colour.as_str()));
        assert_eq!(r.add("x", Some("red")).map(|p| p.colour != "red"), Ok(true));
        assert_eq!(r.set_colour(&a.id, "pink"), Err(Error::Unknown));
        assert!(r.set_colour(&a.id, "blue").is_ok());
        assert!(r.rename(&a.id, "Alex").is_ok());
        assert_eq!(r.rename("p000000000000", "Zed"), Err(Error::Unknown));
        while r.profiles.len() < MAX_PROFILES {
            r.add(&format!("More {}", r.profiles.len()), None)
                .expect("room");
        }
        assert_eq!(r.add("One too many", None), Err(Error::Full));
    }

    #[test]
    fn removal_keeps_the_first_and_the_active_and_trashes_the_folder() {
        let top = tmp("remove");
        let mut r = Registry::load(&top);
        let a = r.add("Sam", None).expect("added");
        let b = r.add("Kim", None).expect("added");
        r.save(&top).expect("saved");
        let dir = dir_of(&top, &a.id).expect("dir");
        fs::create_dir_all(&dir).expect("folder");
        fs::write(dir.join("mica.db"), b"x").expect("db");
        let trash = tmp("trash");
        let to_trash = |d: &Path| fs::rename(d, trash.join("moved"));

        assert_eq!(
            remove(&top, FIRST, &a.id, to_trash).err(),
            Some(Error::First)
        );
        assert_eq!(
            remove(&top, &a.id, &a.id, to_trash).err(),
            Some(Error::Active)
        );
        assert!(dir.exists());
        let failing = |_: &Path| Err(io::Error::other("no"));
        assert!(matches!(
            remove(&top, &a.id, FIRST, failing),
            Err(Error::Io(_))
        ));
        assert!(
            dir.exists() && Registry::load(&top).get(&a.id).is_some(),
            "a failed trash changes nothing"
        );

        remove(&top, &a.id, &b.id, to_trash).expect("removed");
        assert!(!dir.exists() && trash.join("moved/mica.db").exists());
        let after = Registry::load(&top);
        assert!(after.get(&a.id).is_none() && after.get(&b.id).is_some());
        assert!(top.exists(), "the first profile's folder is untouched");
    }

    #[test]
    fn the_profile_to_enter_is_the_one_asked_for_else_the_last_else_the_first() {
        let mut r = Registry::only_first();
        let a = r.add("Sam", None).expect("added");
        assert_eq!(choose(&r, Some(&a.id)), a.id);
        assert_eq!(choose(&r, Some("p000000000000")), FIRST);
        r.last = a.id.clone();
        assert_eq!(choose(&r, None), a.id);
        r.last = "gone".into();
        assert_eq!(choose(&r, None), FIRST);
        let args: Vec<String> = ["mica", "--profile=../x"].map(String::from).to_vec();
        assert_eq!(profile_flag(&args), None);
    }

    #[test]
    fn relaunch_arguments_replace_ours_and_keep_the_data_folder() {
        let args: Vec<String> = [
            "/x/Mica",
            "--data-dir",
            "/d e",
            "--profile=main",
            "--relaunch-from=4",
            "--force-first-launch",
            "--reduce-motion",
        ]
        .map(String::from)
        .to_vec();
        assert_eq!(
            relaunch_args(&args, "p0123456789ab", 77),
            [
                "--data-dir",
                "/d e",
                "--reduce-motion",
                "--profile=p0123456789ab",
                "--relaunch-from=77"
            ]
        );
    }

    fn row(id: &str) -> VideoRow {
        VideoRow {
            id: id.into(),
            title: format!("title {id}"),
            ..VideoRow::default()
        }
    }

    #[test]
    fn two_profiles_never_see_each_others_data() {
        let top = tmp("isolation");
        let mut reg = Registry::load(&top);
        let p = reg.add("Sam", None).expect("added");
        let (da, db) = (
            dir_of(&top, FIRST).expect("dir"),
            dir_of(&top, &p.id).expect("dir"),
        );
        fs::create_dir_all(&db).expect("folder");
        let (a, b) = (
            Store::open(&da.join("mica.db")).expect("open a"),
            Store::open(&db.join("mica.db")).expect("open b"),
        );
        let ch = ChannelRow {
            id: "UCa".into(),
            title: "Chan".into(),
            handle: None,
            avatar_url: None,
        };
        a.add_history(&row("va"), 5.0).expect("history");
        a.record_search("secret query").expect("search");
        a.subscribe(&ch, "test").expect("subscribe");
        a.put_setting("home_categories", "[\"Cooking\"]")
            .expect("categories");
        a.create_playlist("Mine").expect("playlist");
        a.flush().expect("flush");
        let pics_a = crate::picstore::Store::new(da.join("pictures"));
        pics_a.put("https://x/a.jpg", b"abc", true);

        assert!(b.history(50).expect("history").is_empty());
        assert!(b.recent_searches("", 50).expect("searches").is_empty());
        assert!(b.subscriptions().expect("subs").is_empty());
        assert!(
            b.playlists()
                .expect("playlists")
                .iter()
                .all(|p| p.title != "Mine")
        );
        assert!(
            b.setting_rows()
                .expect("rows")
                .iter()
                .all(|(k, _)| k != "home_categories")
        );
        let pics_b = crate::picstore::Store::new(db.join("pictures"));
        assert!(pics_b.get("https://x/a.jpg").is_none());
        assert!(pics_a.get("https://x/a.jpg").is_some());

        b.add_history(&row("vb"), 1.0).expect("history");
        b.flush().expect("flush");
        assert_eq!(a.history(50).expect("history").len(), 1);
        assert_eq!(a.history(50).expect("history")[0].video_id, "va");
    }

    #[test]
    fn only_the_listed_settings_travel_between_profiles() {
        let top = tmp("shared");
        let (a, b) = (
            Store::open(&top.join("a.db")).expect("open"),
            Store::open(&top.join("b.db")).expect("open"),
        );
        a.put_setting("shortcut_overrides", "{\"x\":1}")
            .expect("put");
        a.put_setting("intro_done", "true").expect("put");
        a.put_setting("accent", "\"teal\"").expect("put");
        a.put_setting("home_categories", "[\"Cooking\"]")
            .expect("put");
        a.put_setting("visitor_data", "\"id\"").expect("put");
        seed(&a, &b).expect("seed");
        let keys = |s: &Store| {
            let mut k: Vec<_> = s
                .setting_rows()
                .expect("rows")
                .into_iter()
                .map(|(k, _)| k)
                .collect();
            k.sort();
            k
        };
        assert_eq!(keys(&b), ["intro_done", "shortcut_overrides"]);
        let intro = |s: &Store| {
            s.setting_rows()
                .expect("rows")
                .into_iter()
                .find(|(k, _)| k == "intro_done")
        };
        assert_eq!(intro(&b).map(|r| r.1).as_deref(), Some("true"));
        a.put_setting("shortcut_overrides", "{\"x\":2}")
            .expect("put");
        a.put_setting("intro_done", "false").expect("put");
        sync_shared(&a, &b).expect("sync");
        let rows = b.setting_rows().expect("rows");
        let get = |k: &str| rows.iter().find(|(r, _)| r == k).map(|(_, v)| v.clone());
        assert_eq!(get("shortcut_overrides").as_deref(), Some("{\"x\":2}"));
        assert_eq!(
            get("intro_done").as_deref(),
            Some("true"),
            "seeded keys are not synced again"
        );
    }
}
