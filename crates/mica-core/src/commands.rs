//! The command registry (technical plan §2, DESIGN.md principle 4: every action three
//! ways). Each command has a menu entry, default keys (rebinds live in the `shortcut`
//! table) and an availability check. The ⌘K bar lists every command, so a command with
//! no default keys is still reachable from the keyboard.

/// The screen in front, as far as commands care.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Screen {
    #[default]
    Home,
    Shorts,
    Subscriptions,
    Explore,
    Search,
    Channel,
    Watch,
    History,
    Playlists,
    Playlist,
    WatchLater,
    Downloads,
    Help,
}

/// What availability checks look at. The app fills it in on every change of screen,
/// selection or focus.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct UiState {
    pub screen: Screen,
    /// A video is selected (a focused card) or open (the watch page).
    pub has_video: bool,
    /// The watch page is playing something (false until playback exists).
    pub playing: bool,
    /// The open video is a live stream or a replay with a chat.
    pub has_chat: bool,
    pub can_go_back: bool,
    pub can_go_forward: bool,
}

#[derive(Debug, Clone, Copy)]
pub struct Command {
    /// Stable id, also the `shortcut.command_id` key.
    pub id: &'static str,
    /// Sentence case, as shown in menus and ⌘K.
    pub title: &'static str,
    /// Menu bar path, top menu first: `["View", "Theatre mode"]`.
    pub menu: &'static [&'static str],
    /// Default keys, e.g. `"cmd+k"`, `"shift+."`, `"space"`. Single keys without a
    /// modifier only fire when no text field has focus.
    pub keys: &'static [&'static str],
    pub available: fn(&UiState) -> bool,
}

fn always(_: &UiState) -> bool {
    true
}
fn has_video(s: &UiState) -> bool {
    s.has_video
}
fn playing(s: &UiState) -> bool {
    s.screen == Screen::Watch && s.playing
}
fn chat(s: &UiState) -> bool {
    s.screen == Screen::Watch && s.has_chat
}
fn on_watch(s: &UiState) -> bool {
    s.screen == Screen::Watch
}
fn back(s: &UiState) -> bool {
    s.can_go_back
}
fn forward(s: &UiState) -> bool {
    s.can_go_forward
}

/// Top-level menus in menu-bar order.
pub const MENUS: &[&str] = &[
    "Mica", "File", "Edit", "View", "Go", "Video", "Playback", "Window", "Help",
];

macro_rules! c {
    ($id:literal, $title:literal, [$($m:literal),+], [$($k:literal),*], $a:expr) => {
        Command { id: $id, title: $title, menu: &[$($m),+], keys: &[$($k),*], available: $a }
    };
}

pub const COMMANDS: &[Command] = &[
    c!(
        "app.settings",
        "Settings",
        ["Mica", "Settings…"],
        ["cmd+,"],
        always
    ),
    c!("app.lock_in", "Lock in", ["Mica", "Lock in…"], [], always),
    c!(
        "app.profiles",
        "Profiles",
        ["Mica", "Profiles…"],
        [],
        always
    ),
    c!(
        "app.incognito",
        "Incognito mode",
        ["File", "Incognito mode"],
        ["cmd+shift+n"],
        always
    ),
    c!(
        "file.new_playlist",
        "New playlist",
        ["File", "New playlist"],
        ["cmd+n"],
        always
    ),
    c!(
        "space.new",
        "New space",
        ["File", "New space"],
        ["cmd+t"],
        always
    ),
    c!(
        "space.close",
        "Close space",
        ["File", "Close space"],
        [],
        always
    ),
    c!(
        "space.reopen",
        "Reopen closed space",
        ["File", "Reopen closed space"],
        ["cmd+shift+t"],
        always
    ),
    c!(
        "file.import",
        "Import a file (Takeout, subscriptions)",
        ["File", "Import a file (Takeout, subscriptions)…"],
        ["cmd+shift+i"],
        always
    ),
    c!(
        "file.import_google",
        "Import from Google account",
        ["File", "Import from Google account…"],
        [],
        always
    ),
    c!(
        "file.sync_youtube",
        "Sync with YouTube now",
        ["File", "Sync with YouTube now"],
        [],
        always
    ),
    c!(
        "file.export",
        "Export everything",
        ["File", "Export everything…"],
        [],
        always
    ),
    c!(
        "edit.search",
        "Search",
        ["Edit", "Find", "Search YouTube"],
        ["/", "cmd+f"],
        always
    ),
    c!(
        "view.command_bar",
        "Command bar",
        ["View", "Command bar"],
        ["cmd+k"],
        always
    ),
    c!(
        "view.sidebar",
        "Show or hide sidebar",
        ["View", "Show sidebar"],
        ["ctrl+cmd+s"],
        always
    ),
    c!(
        "view.customize",
        "Customize",
        ["View", "Customize…"],
        ["cmd+shift+,"],
        always
    ),
    c!("view.theme", "Theme", ["View", "Theme…"], [], always),
    c!(
        "view.theme_store",
        "Browse themes",
        ["View", "Browse themes…"],
        [],
        always
    ),
    c!(
        "view.focus_mode",
        "Focus mode",
        ["View", "Focus mode"],
        [],
        always
    ),
    c!(
        "view.reload",
        "Reload",
        ["View", "Reload"],
        ["cmd+r"],
        always
    ),
    c!(
        "view.full_screen",
        "Full screen",
        ["View", "Enter full screen"],
        ["ctrl+cmd+f"],
        always
    ),
    c!("go.back", "Back", ["Go", "Back"], ["cmd+["], back),
    c!(
        "go.forward",
        "Forward",
        ["Go", "Forward"],
        ["cmd+]"],
        forward
    ),
    c!("go.home", "Home", ["Go", "Home"], ["cmd+1"], always),
    c!("go.shorts", "Shorts", ["Go", "Shorts"], ["cmd+2"], always),
    c!(
        "go.subscriptions",
        "Subscriptions",
        ["Go", "Subscriptions"],
        ["cmd+3"],
        always
    ),
    c!(
        "go.history",
        "History",
        ["Go", "History"],
        ["cmd+y"],
        always
    ),
    c!(
        "go.playlists",
        "Playlists",
        ["Go", "Playlists"],
        ["cmd+5"],
        always
    ),
    c!(
        "go.watch_later",
        "Watch later",
        ["Go", "Watch later"],
        ["cmd+6"],
        always
    ),
    c!(
        "go.downloads",
        "Downloads",
        ["Go", "Downloads"],
        ["cmd+alt+l"],
        always
    ),
    c!(
        "go.viewing_time",
        "Viewing time",
        ["Go", "Viewing time"],
        [],
        always
    ),
    c!(
        "video.watch_later",
        "Save to Watch later",
        ["Video", "Save to Watch later"],
        ["q"],
        has_video
    ),
    c!(
        "video.add_to_queue",
        "Add to queue",
        ["Video", "Add to queue"],
        ["shift+q"],
        has_video
    ),
    c!(
        "video.add_to_playlist",
        "Add to playlist",
        ["Video", "Add to playlist…"],
        [],
        has_video
    ),
    c!(
        "video.copy_link",
        "Copy link",
        ["Video", "Copy link"],
        ["cmd+shift+c"],
        has_video
    ),
    c!(
        "video.subscribe",
        "Subscribe to channel",
        ["Video", "Subscribe"],
        [],
        has_video
    ),
    c!(
        "video.not_interested",
        "Not interested",
        ["Video", "Not interested"],
        [],
        has_video
    ),
    c!(
        "video.hide_channel",
        "Hide this channel",
        ["Video", "Hide this channel"],
        [],
        has_video
    ),
    c!(
        "video.download",
        "Download",
        ["Video", "Download…"],
        [],
        has_video
    ),
    c!(
        "playback.play_pause",
        "Play or pause",
        ["Playback", "Play or pause"],
        ["k", "space"],
        playing
    ),
    c!(
        "playback.back_10",
        "Skip back",
        ["Playback", "Skip back"],
        ["j", "left"],
        playing
    ),
    c!(
        "playback.forward_10",
        "Skip forward",
        ["Playback", "Skip forward"],
        ["l", "right"],
        playing
    ),
    c!(
        "playback.prev_chapter",
        "Previous chapter",
        ["Playback", "Previous chapter"],
        ["alt+left"],
        playing
    ),
    c!(
        "playback.next_chapter",
        "Next chapter",
        ["Playback", "Next chapter"],
        ["alt+right"],
        playing
    ),
    c!(
        "playback.slower",
        "Slower",
        ["Playback", "Speed", "Slower"],
        ["shift+,"],
        playing
    ),
    c!(
        "playback.faster",
        "Faster",
        ["Playback", "Speed", "Faster"],
        ["shift+."],
        playing
    ),
    c!(
        "playback.sleep_off",
        "Sleep timer off",
        ["Playback", "Sleep timer", "Off"],
        [],
        playing
    ),
    c!(
        "playback.sleep_end",
        "Sleep at the end of the video",
        ["Playback", "Sleep timer", "End of this video"],
        [],
        playing
    ),
    c!(
        "playback.sleep_15",
        "Sleep in 15 minutes",
        ["Playback", "Sleep timer", "15 minutes"],
        [],
        playing
    ),
    c!(
        "playback.sleep_30",
        "Sleep in 30 minutes",
        ["Playback", "Sleep timer", "30 minutes"],
        [],
        playing
    ),
    c!(
        "playback.sleep_60",
        "Sleep in 1 hour",
        ["Playback", "Sleep timer", "1 hour"],
        [],
        playing
    ),
    c!(
        "playback.mute",
        "Mute",
        ["Playback", "Mute"],
        ["m"],
        playing
    ),
    c!(
        "playback.captions",
        "Captions",
        ["Playback", "Captions"],
        ["c"],
        playing
    ),
    c!(
        "playback.transcript",
        "Transcript",
        ["Playback", "Transcript"],
        [],
        playing
    ),
    c!(
        "playback.chat",
        "Show chat",
        ["Playback", "Show chat"],
        [],
        chat
    ),
    c!(
        "playback.pip",
        "Picture in picture",
        ["Playback", "Picture in picture"],
        ["p"],
        playing
    ),
    c!(
        "playback.cinema",
        "Cinema",
        ["Playback", "Cinema"],
        ["g"],
        playing
    ),
    c!(
        "playback.fill_screen",
        "Fill the screen",
        ["Playback", "Fill the screen"],
        ["z"],
        playing
    ),
    c!(
        "playback.zoom_fill",
        "Zoom to fill",
        ["Playback", "Zoom to fill"],
        [],
        playing
    ),
    c!(
        "playback.copy_text",
        "Copy text from frame",
        ["Playback", "Copy text from frame"],
        [],
        playing
    ),
    c!(
        "playback.stats",
        "Stats overlay",
        ["Playback", "Stats overlay"],
        ["cmd+shift+s"],
        playing
    ),
    c!(
        "playback.audio_only",
        "Audio only",
        ["Playback", "Audio only"],
        ["a"],
        playing
    ),
    c!(
        "playback.theatre",
        "Theatre mode",
        ["View", "Theatre mode"],
        ["t"],
        on_watch
    ),
    c!(
        "playback.full_screen_video",
        "Full screen video",
        ["Playback", "Full screen video"],
        ["f"],
        playing
    ),
    c!(
        "space.next",
        "Next space",
        ["Window", "Next space"],
        ["ctrl+tab"],
        always
    ),
    c!(
        "space.previous",
        "Previous space",
        ["Window", "Previous space"],
        ["ctrl+shift+tab"],
        always
    ),
    c!(
        "window.minimize",
        "Minimize",
        ["Window", "Minimize"],
        ["cmd+m"],
        always
    ),
    c!(
        "help.shortcuts",
        "Keyboard shortcuts",
        ["Help", "Keyboard shortcuts"],
        ["?"],
        always
    ),
    c!(
        "help.intro",
        "Replay the intro",
        ["Help", "Replay the intro"],
        [],
        always
    ),
    c!(
        "help.error_log",
        "Error log",
        ["Help", "Error log"],
        [],
        always
    ),
    c!(
        "help.features",
        "Everything in Mica",
        ["Help", "Everything in Mica"],
        [],
        always
    ),
];

pub fn find(id: &str) -> Option<&'static Command> {
    COMMANDS.iter().find(|c| c.id == id)
}

/// Commands available in this state (menus enable these; ⌘K lists these).
pub fn available(s: &UiState) -> impl Iterator<Item = &'static Command> + '_ {
    COMMANDS.iter().filter(move |c| (c.available)(s))
}

pub fn for_keys(keys: &str) -> Option<&'static Command> {
    COMMANDS.iter().find(|c| c.keys.contains(&keys))
}

/// Keys the system owns; rebinding to these would fight macOS.
const RESERVED: &[&str] = &[
    "cmd+q",
    "cmd+h",
    "cmd+w",
    "cmd+alt+h",
    "cmd+c",
    "cmd+v",
    "cmd+x",
    "cmd+z",
    "cmd+shift+z",
    "cmd+a",
    "cmd+m",
    "cmd+,",
];

/// The menu bar can only dispatch combinations whose modifiers include cmd or ctrl.
fn has_cmd_or_ctrl(keys: &str) -> bool {
    let mut parts: Vec<&str> = keys.split('+').collect();
    parts.pop();
    parts.iter().any(|p| *p == "cmd" || *p == "ctrl")
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum RebindError {
    #[error("no such command")]
    UnknownCommand,
    #[error("that is not a key combination")]
    BadKeys,
    #[error("macOS uses that combination")]
    Reserved,
    #[error("already used by {0}")]
    Conflict(&'static str),
}

/// A key combination as `"cmd+shift+k"`: modifiers in the order cmd, shift, alt, ctrl, then
/// the key. `None` if it is empty or has an unknown modifier.
pub fn normalize_keys(keys: &str) -> Option<String> {
    let parts: Vec<String> = keys.split('+').map(|p| p.trim().to_lowercase()).collect();
    let (key, mods) = parts.split_last()?;
    if key.is_empty()
        || mods
            .iter()
            .any(|m| !["cmd", "shift", "alt", "ctrl"].contains(&m.as_str()))
    {
        return None;
    }
    let mut out: Vec<&str> = ["cmd", "shift", "alt", "ctrl"]
        .into_iter()
        .filter(|m| mods.iter().any(|x| x == m))
        .collect();
    out.push(key);
    Some(out.join("+"))
}

/// The user's key changes laid over the registry's defaults (stored as one JSON object,
/// command id to keys, in the `shortcut_overrides` setting).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Keymap {
    overrides: std::collections::BTreeMap<String, Vec<String>>,
}

impl Keymap {
    /// Unreadable JSON, unknown commands and malformed keys are dropped, so a damaged
    /// setting never blocks a launch.
    pub fn from_json(json: &str) -> Keymap {
        let raw: std::collections::BTreeMap<String, Vec<String>> =
            serde_json::from_str(json).unwrap_or_default();
        let mut overrides = std::collections::BTreeMap::new();
        let mut used = std::collections::HashSet::new();
        for (id, keys) in raw {
            if find(&id).is_none() {
                continue;
            }
            let keys: Option<Vec<String>> = keys.iter().map(|k| normalize_keys(k)).collect();
            let Some(keys) = keys else { continue };
            if keys
                .iter()
                .any(|k| RESERVED.contains(&k.as_str()) || !has_cmd_or_ctrl(k) || used.contains(k))
            {
                continue;
            }
            used.extend(keys.iter().cloned());
            overrides.insert(id, keys);
        }
        Keymap { overrides }
    }

    pub fn to_json(&self) -> String {
        serde_json::to_string(&self.overrides).unwrap_or_else(|_| "{}".into())
    }

    /// The keys a command answers to now.
    pub fn keys(&self, c: &Command) -> Vec<String> {
        self.overrides
            .get(c.id)
            .cloned()
            .unwrap_or_else(|| c.keys.iter().map(|k| (*k).to_owned()).collect())
    }

    pub fn is_changed(&self, id: &str) -> bool {
        self.overrides.contains_key(id)
    }

    /// The command that already uses `keys`, other than `except`.
    pub fn owner(&self, keys: &str, except: &str) -> Option<&'static Command> {
        COMMANDS
            .iter()
            .find(|c| c.id != except && self.keys(c).iter().any(|k| k == keys))
    }

    /// Give `id` the single key combination `keys`. Refused for a combination another command
    /// uses, a reserved one, or one that is not a key combination.
    pub fn rebind(&mut self, id: &str, keys: &str) -> Result<(), RebindError> {
        let cmd = find(id).ok_or(RebindError::UnknownCommand)?;
        let keys = normalize_keys(keys).ok_or(RebindError::BadKeys)?;
        if !has_cmd_or_ctrl(&keys) {
            return Err(RebindError::BadKeys);
        }
        if RESERVED.contains(&keys.as_str()) {
            return Err(RebindError::Reserved);
        }
        if let Some(other) = self.owner(&keys, id) {
            return Err(RebindError::Conflict(other.title));
        }
        if cmd.keys.len() == 1 && cmd.keys[0] == keys {
            self.overrides.remove(id);
        } else {
            self.overrides.insert(id.to_owned(), vec![keys]);
        }
        Ok(())
    }

    /// Remove the key from a command (it stays in the menu and in ⌘K).
    pub fn clear(&mut self, id: &str) {
        if find(id).is_some() {
            self.overrides.insert(id.to_owned(), Vec::new());
        }
    }

    pub fn reset(&mut self, id: &str) {
        self.overrides.remove(id);
    }

    pub fn reset_all(&mut self) {
        self.overrides.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    const MODS: &[&str] = &["cmd", "shift", "alt", "ctrl"];

    #[test]
    fn every_command_has_a_menu_entry_and_a_keyboard_route() {
        for c in COMMANDS {
            assert!(
                MENUS.contains(&c.menu[0]),
                "{}: unknown menu {:?}",
                c.id,
                c.menu
            );
            assert!(c.menu.len() >= 2, "{}: needs a menu item", c.id);
        }
        // Keyboard route: default keys, or the ⌘K bar, which finds a command by its title.
        // So the bar needs a key and every keyless command a title of its own.
        assert!(find("view.command_bar").is_some_and(|c| c.keys.contains(&"cmd+k")));
        let mut titles = HashSet::new();
        for c in COMMANDS {
            assert!(
                titles.insert(c.title),
                "{}: title shared, ⌘K cannot tell them apart",
                c.id
            );
            assert!(
                !c.keys.is_empty() || !c.title.is_empty(),
                "{}: no keyboard route",
                c.id
            );
        }
    }

    #[test]
    fn ids_and_keys_are_unique_and_well_formed() {
        let mut ids = HashSet::new();
        let mut keys = HashSet::new();
        for c in COMMANDS {
            assert!(ids.insert(c.id), "duplicate id {}", c.id);
            let first = c.title.chars().next().unwrap();
            assert!(first.is_uppercase(), "{}: sentence case", c.id);
            for k in c.keys {
                assert!(keys.insert(*k), "{k} bound twice");
                let parts: Vec<&str> = k.split('+').collect();
                let (key, mods) = parts.split_last().unwrap();
                assert!(!key.is_empty(), "{k}");
                assert!(mods.iter().all(|m| MODS.contains(m)), "{k}");
            }
        }
    }

    #[test]
    fn rebinding_changes_keys_and_refuses_conflicts() {
        let mut m = Keymap::default();
        let home = find("go.home").expect("go.home");
        assert_eq!(m.keys(home), vec!["cmd+1"]);
        m.rebind("go.home", "Shift+Cmd+H")
            .expect("free combination");
        assert_eq!(m.keys(home), vec!["cmd+shift+h"]);
        assert!(m.is_changed("go.home"));
        // Another command's keys are refused, in either spelling.
        assert_eq!(
            m.rebind("go.shorts", "cmd+shift+h"),
            Err(RebindError::Conflict("Home"))
        );
        assert_eq!(
            m.rebind("go.shorts", "cmd+3"),
            Err(RebindError::Conflict("Subscriptions"))
        );
        // The freed default can be taken.
        assert!(m.rebind("go.shorts", "cmd+1").is_ok());
        assert_eq!(m.rebind("go.shorts", "cmd+q"), Err(RebindError::Reserved));
        assert_eq!(m.rebind("go.shorts", "bogus+x"), Err(RebindError::BadKeys));
        assert_eq!(m.rebind("go.shorts", "k"), Err(RebindError::BadKeys));
        assert_eq!(m.rebind("go.shorts", "shift+k"), Err(RebindError::BadKeys));
        assert_eq!(m.rebind("go.shorts", "cmd+c"), Err(RebindError::Reserved));
        assert_eq!(m.rebind("nope", "cmd+9"), Err(RebindError::UnknownCommand));
        m.reset("go.home");
        assert_eq!(
            m.keys(home),
            vec!["cmd+1"]
                .into_iter()
                .map(String::from)
                .collect::<Vec<_>>()
        );
    }

    #[test]
    fn rebinding_to_the_default_removes_the_override_and_json_round_trips() {
        let mut m = Keymap::default();
        m.rebind("go.home", "cmd+8").expect("free");
        m.rebind("go.home", "cmd+1").expect("own default");
        assert!(!m.is_changed("go.home"));
        m.rebind("go.shorts", "cmd+9").expect("free");
        m.clear("go.history");
        let back = Keymap::from_json(&m.to_json());
        assert_eq!(back, m);
        let find_cmd = |id| find(id).expect("command");
        assert!(back.keys(find_cmd("go.history")).is_empty());
        // Damaged settings are ignored.
        assert_eq!(Keymap::from_json("not json"), Keymap::default());
        assert_eq!(
            Keymap::from_json(r#"{"nope":["cmd+9"],"go.home":["bad+"]}"#),
            Keymap::default()
        );
    }

    #[test]
    fn availability() {
        let home = UiState::default();
        assert!(!(find("video.watch_later").unwrap().available)(&home));
        assert!(!(find("go.back").unwrap().available)(&home));
        let watch = UiState {
            screen: Screen::Watch,
            has_video: true,
            ..home
        };
        assert!((find("video.watch_later").unwrap().available)(&watch));
        assert!(!(find("playback.play_pause").unwrap().available)(&watch));
        assert!(available(&home).any(|c| c.id == "go.home"));
        assert_eq!(for_keys("cmd+k").map(|c| c.id), Some("view.command_bar"));
    }
}
