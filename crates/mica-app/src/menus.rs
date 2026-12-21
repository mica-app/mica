//! The menu bar, generated from the command registry (technical plan §4, DESIGN.md
//! principle 4). Every item asks the registry whether it is available in `validateMenuItem:`.
//! A command whose feature is not built yet stays in its menu, disabled.

use std::collections::HashMap;

use mica_core::commands::{COMMANDS, Keymap, MENUS, UiState, find};
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, Sel};
use objc2::{MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::*;
use objc2_foundation::*;

use crate::guard;
use crate::sleep::{self, Timer};

/// Commands that do something in this build; the rest are shown dimmed.
const IMPLEMENTED: &[&str] = &[
    "app.settings",
    "app.lock_in",
    "app.profiles",
    "app.incognito",
    "space.new",
    "space.close",
    "space.reopen",
    "space.next",
    "space.previous",
    "view.command_bar",
    "view.customize",
    "view.theme",
    "view.theme_store",
    "file.new_playlist",
    "file.export",
    "file.import",
    "file.import_google",
    "file.sync_youtube",
    "edit.search",
    "view.sidebar",
    "view.reload",
    "view.full_screen",
    "go.back",
    "go.forward",
    "go.home",
    "go.shorts",
    "go.subscriptions",
    "go.history",
    "go.playlists",
    "go.watch_later",
    "go.downloads",
    "go.viewing_time",
    "video.watch_later",
    "video.copy_link",
    "video.download",
    "window.minimize",
    "help.shortcuts",
    "help.intro",
    "help.error_log",
    "playback.play_pause",
    "playback.back_10",
    "playback.forward_10",
    "playback.slower",
    "playback.faster",
    "playback.sleep_off",
    "playback.sleep_end",
    "playback.sleep_15",
    "playback.sleep_30",
    "playback.sleep_60",
    "playback.mute",
    "playback.pip",
    "playback.captions",
    "playback.transcript",
    "playback.chat",
    "playback.cinema",
    "playback.fill_screen",
    "playback.zoom_fill",
    "playback.copy_text",
    "playback.stats",
    "playback.audio_only",
    "playback.theatre",
    "playback.full_screen_video",
];

/// Place a `go.*` command opens: History, Watch later and Playlists are Library tabs.
/// Downloads stays dimmed until it works.
pub(crate) fn destination(id: &str) -> Option<&'static str> {
    Some(match id {
        "go.home" => "Home",
        "go.shorts" => "Shorts",
        "go.subscriptions" => "Subscriptions",
        "go.history" => "History",
        "go.playlists" => "Playlists",
        "go.watch_later" => "Watch later",
        "go.downloads" => "Downloads",
        "go.viewing_time" => "Viewing time",
        _ => return None,
    })
}

/// Mark a command as done so the menu enables it (the ⌘K bar and Customize drawer call this).
pub fn is_implemented(id: &str) -> bool {
    IMPLEMENTED.contains(&id)
}

fn title(id: &str) -> &'static str {
    mica_core::commands::find(id).map_or("", |c| c.title)
}

/// Run a command from a menu, the ⌘K bar or a key.
pub fn run(mtm: MainThreadMarker, id: &str) {
    use mica_core::spec::Pane;
    let none: Option<&AnyObject> = None;
    // A locked app does nothing but minimise, full screen and quit.
    if crate::lockin::app_locked() && !matches!(id, "window.minimize" | "view.full_screen") {
        return;
    }
    if let Some(name) = destination(id) {
        crate::with_app(|d| d.go_named(name));
        return;
    }
    match id {
        "app.settings" => crate::settings::show(mtm, None, None),
        "app.lock_in" => crate::settings::show_section(mtm, crate::settings::Section::Lock),
        "app.profiles" => crate::settings::show_section(mtm, crate::settings::Section::Profiles),
        "file.export" => crate::settings::export(mtm),
        "file.sync_youtube" => crate::ytsync::sync_now_manual(),
        "space.new" => crate::with_app(|d| d.space_new()),
        "space.close" => crate::with_app(|d| d.space_close_current()),
        "space.reopen" => crate::with_app(|d| d.space_reopen()),
        "space.next" => crate::with_app(|d| d.space_step(1)),
        "space.previous" => crate::with_app(|d| d.space_step(-1)),
        "view.command_bar" => crate::palette::toggle(mtm),
        "view.customize" => crate::customize::toggle(mtm),
        "view.theme_store" => crate::themestore::toggle(mtm),
        "view.theme" => crate::settings::show(mtm, Some(Pane::Appearance), Some("themes")),
        "help.shortcuts" => crate::settings::show(mtm, Some(Pane::Shortcuts), None),
        "help.intro" => crate::startup::replay_intro(mtm),
        "playback.play_pause" => crate::playback::act(crate::keys::Act::PlayPause),
        "playback.back_10" => crate::playback::act(crate::keys::Act::Seek(-10)),
        "playback.forward_10" => crate::playback::act(crate::keys::Act::Seek(10)),
        "playback.slower" => crate::playback::act(crate::keys::Act::Speed(-1)),
        "playback.faster" => crate::playback::act(crate::keys::Act::Speed(1)),
        "playback.sleep_off" => crate::playback::set_sleep(mtm, Timer::Off, title(id)),
        "playback.sleep_end" => crate::playback::set_sleep(mtm, Timer::EndOfVideo, title(id)),
        "playback.sleep_15" => crate::playback::set_sleep(mtm, sleep::after_minutes(15), title(id)),
        "playback.sleep_30" => crate::playback::set_sleep(mtm, sleep::after_minutes(30), title(id)),
        "playback.sleep_60" => crate::playback::set_sleep(mtm, sleep::after_minutes(60), title(id)),
        "playback.mute" => crate::playback::act(crate::keys::Act::Mute),
        "playback.pip" => crate::playback::toggle_pip(),
        "playback.captions" => crate::playback::toggle_captions(),
        "playback.transcript" => crate::transcript::toggle(mtm),
        "playback.chat" => crate::chat::toggle(),
        "playback.cinema" => crate::cinema::toggle(),
        "playback.fill_screen" => crate::playback::act(crate::keys::Act::Fill),
        "playback.zoom_fill" => crate::playback::act(crate::keys::Act::ZoomFill),
        "playback.copy_text" => crate::playback::act(crate::keys::Act::CopyText),
        "playback.stats" => crate::playback::act(crate::keys::Act::Stats),
        "playback.audio_only" => crate::playback::toggle_audio_only(),
        "playback.theatre" => crate::playback::act(crate::keys::Act::Theatre),
        "playback.full_screen_video" => crate::playback::act(crate::keys::Act::Full),
        "window.minimize" => {
            if let Some(w) = NSApplication::sharedApplication(mtm).keyWindow() {
                w.performMiniaturize(none);
            }
        }
        "view.full_screen" => {
            // Mica's own window, even with the Cmd-K bar or a dialog in front.
            if let Some(w) = crate::with_app_ref(|d| d.views().root.window()).flatten() {
                w.toggleFullScreen(none);
            }
        }
        other => {
            let action: Option<Sel> = match other {
                "edit.search" => Some(sel!(focusSearch:)),
                "app.incognito" => Some(sel!(toggleIncognito:)),
                "file.new_playlist" => Some(sel!(newPlaylist:)),
                "file.import" => Some(sel!(importSubscriptions:)),
                "file.import_google" => Some(sel!(importGoogleAccount:)),
                "view.sidebar" => Some(sel!(toggleSidebar:)),
                "view.reload" => Some(sel!(refreshPage:)),
                "go.back" => Some(sel!(goBack:)),
                "go.forward" => Some(sel!(goForward:)),
                "video.watch_later" => Some(sel!(saveWatchLater:)),
                "video.copy_link" => Some(sel!(copyLink:)),
                "video.download" => Some(sel!(downloadVideo:)),
                "help.error_log" => Some(sel!(showLog:)),
                _ => None,
            };
            if let Some(a) = action {
                crate::with_app(|d| {
                    let _: () = unsafe { msg_send![d, performSelector: a, withObject: none] };
                });
            }
        }
    }
}

/// `"cmd+shift+,"` as AppKit's key and modifier mask; `None` for a key that needs no
/// modifier (those fire only outside text fields, so they cannot be menu shortcuts).
fn key_equivalent(keys: &str) -> Option<(String, NSEventModifierFlags)> {
    let parts: Vec<&str> = keys.split('+').collect();
    let (key, mods) = parts.split_last()?;
    let mut mask = NSEventModifierFlags::empty();
    for m in mods {
        mask |= match *m {
            "cmd" => NSEventModifierFlags::Command,
            "shift" => NSEventModifierFlags::Shift,
            "alt" => NSEventModifierFlags::Option,
            "ctrl" => NSEventModifierFlags::Control,
            _ => return None,
        };
    }
    let key: &str = match (*key, mask.contains(NSEventModifierFlags::Shift)) {
        ("tab", true) => "\u{19}",
        ("tab", false) => "\t",
        _ => key,
    };
    mask.intersects(NSEventModifierFlags::Command | NSEventModifierFlags::Control)
        .then(|| (key.to_string(), mask))
}

/// One menu entry: the registry command and where it sits.
#[derive(Debug, PartialEq)]
pub struct Entry {
    pub id: &'static str,
    pub title: &'static str,
    /// Submenu titles between the top menu and the item.
    pub groups: &'static [&'static str],
    pub keys: Option<String>,
}

/// Entries of one top menu, in registry order. Titles come from the command's last menu
/// path part, which is how the menu words them (`Settings…`).
#[cfg(test)]
pub fn entries(top: &str) -> Vec<Entry> {
    entries_with(top, &Keymap::default())
}

/// [`entries`] with the user's key changes.
pub fn entries_with(top: &str, keymap: &Keymap) -> Vec<Entry> {
    COMMANDS
        .iter()
        .filter(|c| c.menu[0] == top)
        .map(|c| Entry {
            id: c.id,
            title: c.menu[c.menu.len() - 1],
            groups: &c.menu[1..c.menu.len() - 1],
            keys: keymap
                .keys(c)
                .into_iter()
                .find(|k| key_equivalent(k).is_some()),
        })
        .collect()
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "MicaMenuTarget"]
    pub struct MenuTarget;

    unsafe impl NSObjectProtocol for MenuTarget {}

    unsafe impl NSMenuItemValidation for MenuTarget {
        #[unsafe(method(validateMenuItem:))]
        fn validate(&self, item: &NSMenuItem) -> bool {
            guard(|| {
                let Some(id) = item.identifier().map(|i| i.to_string()) else {
                    return true;
                };
                let Some(c) = find(&id) else { return true };
                is_implemented(&id) && (c.available)(&state())
            })
        }
    }

    impl MenuTarget {
        #[unsafe(method(runCommand:))]
        fn run_command(&self, item: &NSMenuItem) {
            guard(|| {
                if let Some(id) = item.identifier() {
                    run(self.mtm(), &id.to_string());
                }
            })
        }
    }
);

fn state() -> UiState {
    let mut s = UiState::default();
    crate::with_app(|d| s = d.ui_state());
    s
}

thread_local! {
    static TARGET: std::cell::OnceCell<Retained<MenuTarget>> = const { std::cell::OnceCell::new() };
}

/// Rebuild the menu bar after a shortcut changed.
pub fn refresh(mtm: MainThreadMarker) {
    NSApplication::sharedApplication(mtm).setMainMenu(Some(&main_menu(mtm)));
}

pub fn main_menu(mtm: MainThreadMarker) -> Retained<NSMenu> {
    let target = TARGET.with(|t| {
        t.get_or_init(|| unsafe { msg_send![MenuTarget::alloc(mtm), init] })
            .clone()
    });
    let item = |title: &str, action: Option<Sel>, key: &str| unsafe {
        NSMenuItem::initWithTitle_action_keyEquivalent(
            NSMenuItem::alloc(mtm),
            &NSString::from_str(title),
            action,
            &NSString::from_str(key),
        )
    };
    let bar = NSMenu::new(mtm);
    let keymap = crate::state::keymap();
    for top in MENUS {
        let menu = NSMenu::initWithTitle(NSMenu::alloc(mtm), &NSString::from_str(top));
        menu.setAutoenablesItems(true);
        let mut groups: HashMap<&[&str], Retained<NSMenu>> = HashMap::new();
        let entries = entries_with(top, &keymap);
        if entries.is_empty() {
            continue;
        }
        for e in &entries {
            let host = if e.groups.is_empty() {
                menu.clone()
            } else {
                groups
                    .entry(e.groups)
                    .or_insert_with(|| {
                        let sub = NSMenu::initWithTitle(
                            NSMenu::alloc(mtm),
                            &NSString::from_str(e.groups[e.groups.len() - 1]),
                        );
                        sub.setAutoenablesItems(true);
                        let holder = item(e.groups[e.groups.len() - 1], None, "");
                        holder.setSubmenu(Some(&sub));
                        menu.addItem(&holder);
                        sub
                    })
                    .clone()
            };
            let (key, mask) = e
                .keys
                .as_deref()
                .and_then(key_equivalent)
                .unwrap_or((String::new(), NSEventModifierFlags::empty()));
            let mi = item(e.title, Some(sel!(runCommand:)), &key);
            mi.setKeyEquivalentModifierMask(mask);
            mi.setIdentifier(Some(&NSString::from_str(e.id)));
            unsafe { mi.setTarget(Some(&target)) };
            host.addItem(&mi);
        }
        // Standard items that are not registry commands: they act on the responder chain.
        let standard: &[(&str, Sel, &str)] = match *top {
            "Mica" => &[
                ("Hide Mica", sel!(hide:), "h"),
                ("Quit Mica", sel!(terminate:), "q"),
            ],
            "Edit" => &[
                ("Undo", sel!(undo:), "z"),
                ("Cut", sel!(cut:), "x"),
                ("Copy", sel!(copy:), "c"),
                ("Paste", sel!(paste:), "v"),
                ("Select all", sel!(selectAll:), "a"),
            ],
            "Window" => &[("Close", sel!(closeSpaceOrWindow:), "w")],
            _ => &[],
        };
        if !standard.is_empty() {
            menu.addItem(&NSMenuItem::separatorItem(mtm));
        }
        for (t, a, k) in standard {
            menu.addItem(&item(t, Some(*a), k));
        }
        let holder = item(top, None, "");
        holder.setSubmenu(Some(&menu));
        bar.addItem(&holder);
    }
    bar
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn every_command_is_in_exactly_one_menu() {
        let mut seen = HashSet::new();
        for top in MENUS {
            for e in entries(top) {
                assert!(seen.insert(e.id), "{} appears twice", e.id);
            }
        }
        for c in COMMANDS {
            assert!(
                seen.contains(c.id),
                "{} has no menu entry (menu {:?})",
                c.id,
                c.menu
            );
        }
    }

    #[test]
    fn implemented_commands_exist() {
        for id in IMPLEMENTED {
            assert!(find(id).is_some(), "{id} is not a command");
        }
        for c in COMMANDS {
            if c.id.starts_with("go.") && !matches!(c.id, "go.back" | "go.forward") {
                assert!(destination(c.id).is_some(), "{} has no destination", c.id);
            }
        }
    }

    #[test]
    fn settings_and_intro_are_where_the_owner_expects() {
        let mica = entries("Mica");
        assert_eq!(mica[0].title, "Settings…");
        assert_eq!(mica[0].keys.as_deref(), Some("cmd+,"));
        assert!(entries("Help").iter().any(|e| e.id == "help.intro"));
    }

    #[test]
    fn a_rebound_key_reaches_the_menu() {
        let mut m = Keymap::default();
        m.rebind("go.home", "cmd+8").expect("free");
        let home = entries_with("Go", &m)
            .into_iter()
            .find(|e| e.id == "go.home");
        assert_eq!(home.and_then(|e| e.keys).as_deref(), Some("cmd+8"));
        m.clear("go.home");
        let home = entries_with("Go", &m)
            .into_iter()
            .find(|e| e.id == "go.home");
        assert_eq!(home.map(|e| e.keys), Some(None));
    }

    #[test]
    fn plain_keys_are_not_menu_shortcuts() {
        assert!(key_equivalent("space").is_none());
        assert!(key_equivalent("shift+.").is_none());
        let (k, m) = key_equivalent("cmd+shift+i").expect("shortcut");
        assert_eq!(k, "i");
        assert!(m.contains(NSEventModifierFlags::Command | NSEventModifierFlags::Shift));
    }

    #[test]
    fn newly_wired_commands_are_implemented_and_unbuilt_stay_disabled() {
        for id in [
            "file.new_playlist",
            "file.import",
            "video.watch_later",
            "video.download",
            "playback.play_pause",
            "playback.back_10",
            "playback.forward_10",
            "playback.slower",
            "playback.faster",
            "playback.mute",
            "playback.audio_only",
            "playback.theatre",
            "playback.full_screen_video",
            "help.shortcuts",
            "help.error_log",
        ] {
            assert!(is_implemented(id), "{id} should be implemented");
        }
        for id in [
            "view.focus_mode",
            "video.add_to_queue",
            "video.add_to_playlist",
            "video.subscribe",
            "video.not_interested",
            "video.hide_channel",
            "playback.prev_chapter",
            "playback.next_chapter",
            "help.features",
        ] {
            assert!(!is_implemented(id), "{id} should stay disabled");
        }
    }
}
