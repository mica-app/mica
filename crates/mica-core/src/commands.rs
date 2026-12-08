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
    c!(
        "file.new_playlist",
        "New playlist",
        ["File", "New playlist"],
        ["cmd+n"],
        always
    ),
    c!(
        "file.import",
        "Import subscriptions",
        ["File", "Import subscriptions…"],
        ["cmd+shift+i"],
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
        "go.explore",
        "Explore",
        ["Go", "Explore"],
        ["cmd+4"],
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
        "Back 10 seconds",
        ["Playback", "Back 10 seconds"],
        ["j", "left"],
        playing
    ),
    c!(
        "playback.forward_10",
        "Forward 10 seconds",
        ["Playback", "Forward 10 seconds"],
        ["l", "right"],
        playing
    ),
    c!(
        "playback.prev_chapter",
        "Previous chapter",
        ["Playback", "Previous chapter"],
        ["p"],
        playing
    ),
    c!(
        "playback.next_chapter",
        "Next chapter",
        ["Playback", "Next chapter"],
        ["n"],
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
