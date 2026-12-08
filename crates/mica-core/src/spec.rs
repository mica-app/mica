//! The static table of every user-facing setting (technical plan §4, "Search across all
//! panes"). The Settings window builds its panes from it, its search and the ⌘K bar search
//! it, and the tests keep it in step with [`crate::settings`].

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pane {
    General,
    Playback,
    Downloads,
    Addons,
    Privacy,
    Appearance,
    Shortcuts,
    Advanced,
}

impl Pane {
    /// Sidebar order; also the order of `tiles` in design/tokens.json.
    pub const ALL: [Pane; 8] = [
        Pane::General,
        Pane::Playback,
        Pane::Downloads,
        Pane::Addons,
        Pane::Privacy,
        Pane::Appearance,
        Pane::Shortcuts,
        Pane::Advanced,
    ];

    pub fn title(self) -> &'static str {
        match self {
            Pane::General => "General",
            Pane::Playback => "Playback",
            Pane::Downloads => "Downloads",
            Pane::Addons => "Add-ons",
            Pane::Privacy => "Privacy",
            Pane::Appearance => "Appearance",
            Pane::Shortcuts => "Shortcuts",
            Pane::Advanced => "Advanced",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Control {
    /// One of several stored string values: `(value, label)`.
    Choice(&'static [(&'static str, &'static str)]),
    Toggle,
    Stepper {
        min: u8,
        max: u8,
    },
    /// A button with this label; the row's `id` says what it does.
    Button(&'static str),
    /// The rebindable shortcut list (drawn by the Shortcuts pane).
    Shortcuts,
}

/// Whether the control can act in this build (the no-dead-controls rule).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Availability {
    Now,
    Playback,
    Downloads,
}

impl Availability {
    pub fn note(self) -> Option<&'static str> {
        match self {
            Availability::Now => None,
            Availability::Playback => Some("Arrives with playback"),
            Availability::Downloads => Some("Arrives with downloads"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SettingSpec {
    /// Stable id, used as the accessibility identifier and in ⌘K.
    pub id: &'static str,
    pub pane: Pane,
    pub title: &'static str,
    pub description: &'static str,
    pub keywords: &'static [&'static str],
    pub control: Control,
    /// The settings key this row edits; `None` for buttons and the shortcut list.
    pub key: Option<&'static str>,
    pub availability: Availability,
}

use Availability::{Downloads as Dl, Now, Playback as Pb};
use Control::{Button, Choice, Stepper, Toggle};
use Pane::*;

macro_rules! row {
    ($id:literal, $pane:expr, $title:literal, $desc:literal, $kw:expr, $ctl:expr, $key:expr, $av:expr) => {
        SettingSpec {
            id: $id,
            pane: $pane,
            title: $title,
            description: $desc,
            keywords: $kw,
            control: $ctl,
            key: $key,
            availability: $av,
        }
    };
}

const QUALITY: Control = Choice(&[
    ("auto", "Auto"),
    ("p1080", "1080p"),
    ("p720", "720p"),
    ("p480", "480p"),
]);

pub const SPECS: &[SettingSpec] = &[
    row!(
        "launch_animation",
        General,
        "Launch animation",
        "A short moment with the Mica mark while the app starts.",
        &["splash", "startup", "intro", "animation"],
        Choice(&[
            ("off", "Off"),
            ("quick", "Quick"),
            ("cinematic", "Cinematic")
        ]),
        Some("launch_animation"),
        Now
    ),
    row!(
        "replay_intro",
        General,
        "Replay the intro",
        "Run the first-launch setup again.",
        &["welcome", "setup", "onboarding"],
        Button("Replay"),
        None,
        Now
    ),
    row!(
        "open_on",
        General,
        "Open on",
        "The screen Mica shows when it starts.",
        &["start", "startup", "home", "launch"],
        Choice(&[
            ("home", "Home"),
            ("subscriptions", "Subscriptions"),
            ("watch_later", "Watch later"),
            ("last", "Where I left off"),
        ]),
        Some("open_on"),
        Now
    ),
    row!(
        "region",
        General,
        "Language and region",
        "Decides what Trending and Explore show.",
        &["language", "locale", "country", "gl", "hl"],
        Choice(&[
            ("system", "Same as this Mac"),
            ("US", "United States"),
            ("GB", "United Kingdom"),
            ("CA", "Canada"),
            ("AU", "Australia"),
            ("IN", "India"),
            ("DE", "Germany"),
            ("FR", "France"),
            ("JP", "Japan"),
            ("BR", "Brazil"),
        ]),
        Some("region"),
        Now
    ),
    row!(
        "shorts_on_home",
        General,
        "Shorts on Home",
        "How many Shorts appear among your videos.",
        &["short", "vertical", "reels"],
        Choice(&[("show", "Show"), ("fewer", "Fewer"), ("hide", "Hide")]),
        Some("shorts_on_home"),
        Now
    ),
    row!(
        "autoplay",
        Playback,
        "Autoplay next video",
        "Keep playing from Up next when a video ends.",
        &["queue", "continue", "next"],
        Toggle,
        Some("autoplay"),
        Pb
    ),
    row!(
        "resume_playback",
        Playback,
        "Resume where you left off",
        "Start a video from the point you stopped.",
        &["progress", "continue", "position"],
        Toggle,
        Some("resume_playback"),
        Pb
    ),
    row!(
        "default_quality",
        Playback,
        "Default quality",
        "The picture size Mica asks for first.",
        &["resolution", "1080", "720", "hd", "video quality"],
        QUALITY,
        Some("default_quality"),
        Pb
    ),
    row!(
        "captions_default",
        Playback,
        "Captions on by default",
        "Show captions whenever a video has them.",
        &["subtitles", "cc"],
        Toggle,
        Some("captions_default"),
        Pb
    ),
    row!(
        "download_quality",
        Downloads,
        "Download quality",
        "The picture size saved for offline viewing.",
        &["resolution", "offline", "save"],
        QUALITY,
        Some("download_quality"),
        Dl
    ),
    row!(
        "download_audio_only",
        Downloads,
        "Audio only",
        "Save just the sound, for music and talks.",
        &["music", "podcast", "m4a"],
        Toggle,
        Some("download_audio_only"),
        Dl
    ),
    row!(
        "addon_sponsorblock",
        Addons,
        "Skip sponsor segments",
        "Skip paid promotions that viewers have marked.",
        &["sponsorblock", "ads", "skip"],
        Toggle,
        Some("addon_sponsorblock"),
        Pb
    ),
    row!(
        "addon_dislikes",
        Addons,
        "Show dislike counts",
        "Estimated dislikes from the Return YouTube Dislike project. Contacts that service.",
        &["ryd", "return youtube dislike", "votes", "likes"],
        Toggle,
        Some("addon_dislikes"),
        Now
    ),
    row!(
        "addon_dearrow",
        Addons,
        "Clickbait filter",
        "Replace clickbait titles and thumbnails with community ones (DeArrow). Contacts that service.",
        &["dearrow", "titles", "thumbnails", "clickbait"],
        Toggle,
        Some("addon_dearrow"),
        Now
    ),
    row!(
        "search_suggestions_online",
        Privacy,
        "Suggest searches as you type",
        "Sends what you type to YouTube.",
        &["autocomplete", "suggestions", "network", "typing"],
        Toggle,
        Some("search_suggestions_online"),
        Now
    ),
    row!(
        "history_paused",
        Privacy,
        "Pause watch history",
        "Stop recording the videos you watch.",
        &["history", "tracking", "incognito"],
        Toggle,
        Some("history_paused"),
        Now
    ),
    row!(
        "search_history_paused",
        Privacy,
        "Pause search history",
        "Stop remembering what you search for.",
        &["history", "searches", "incognito"],
        Toggle,
        Some("search_history_paused"),
        Now
    ),
    row!(
        "theme",
        Appearance,
        "Theme",
        "The overall look: Cinema, Paper or Classic.",
        &["cinema", "paper", "classic", "colours", "palette"],
        Choice(&[
            ("cinema", "Cinema"),
            ("paper", "Paper"),
            ("classic", "Classic")
        ]),
        Some("theme"),
        Now
    ),
    row!(
        "appearance",
        Appearance,
        "Light or dark",
        "Follow the Mac, or stay light or dark.",
        &["dark mode", "light mode", "system", "night"],
        Choice(&[
            ("system", "Same as this Mac"),
            ("light", "Light"),
            ("dark", "Dark")
        ]),
        Some("appearance"),
        Now
    ),
    row!(
        "accent",
        Appearance,
        "Accent colour",
        "Used for the selected item, links and focus.",
        &["colour", "color", "highlight", "amber", "teal", "blue"],
        Choice(&[
            ("amber", "Amber"),
            ("highlighter", "Highlighter"),
            ("blue", "Blue"),
            ("teal", "Teal"),
            ("green", "Green"),
            ("yellow", "Yellow"),
        ]),
        Some("accent"),
        Now
    ),
    row!(
        "font",
        Appearance,
        "Font",
        "Inter, the system font, or Atkinson Hyperlegible for low vision.",
        &["typeface", "atkinson", "inter", "dyslexia", "accessibility"],
        Choice(&[
            ("inter", "Inter"),
            ("system", "System"),
            ("atkinson", "Atkinson Hyperlegible")
        ]),
        Some("font"),
        Now
    ),
    row!(
        "text_size",
        Appearance,
        "Text size",
        "Base size in points, 12 to 18.",
        &["font size", "bigger", "smaller", "zoom", "accessibility"],
        Stepper { min: 12, max: 18 },
        Some("text_size"),
        Now
    ),
    row!(
        "density",
        Appearance,
        "Density",
        "How much space sits between things.",
        &["compact", "roomy", "spacing"],
        Choice(&[
            ("compact", "Compact"),
            ("regular", "Regular"),
            ("roomy", "Roomy")
        ]),
        Some("density"),
        Now
    ),
    row!(
        "videos_per_row",
        Appearance,
        "Videos per row",
        "How many thumbnails fit across, 3 to 5.",
        &["grid", "columns", "thumbnails"],
        Stepper { min: 3, max: 5 },
        Some("videos_per_row"),
        Now
    ),
    row!(
        "layout_preset",
        Appearance,
        "Layout",
        "Lean, Browse or Focus.",
        &["preset", "sidebar", "home"],
        Choice(&[("lean", "Lean"), ("browse", "Browse"), ("focus", "Focus")]),
        Some("layout_preset"),
        Now
    ),
    row!(
        "app_icon",
        Appearance,
        "App icon",
        "The icon Mica shows in the Dock while it runs.",
        &["dock", "logo", "mark"],
        Choice(&[
            ("reel_less", "Reel-less"),
            ("sheet", "Sheet"),
            ("frame", "Frame"),
            ("flake", "Flake"),
            ("paper", "Paper"),
            ("mono", "Mono"),
        ]),
        Some("app_icon"),
        Now
    ),
    row!(
        "memory_meter",
        Appearance,
        "Memory meter",
        "Show how much memory Mica uses at the foot of the sidebar.",
        &["ram", "footprint", "sidebar"],
        Toggle,
        Some("memory_meter"),
        Now
    ),
    row!(
        "shortcuts",
        Shortcuts,
        "Keyboard shortcuts",
        "Change the keys for any command. Conflicts are refused.",
        &["keys", "hotkeys", "bindings", "rebind"],
        Control::Shortcuts,
        None,
        Now
    ),
    row!(
        "export_everything",
        Advanced,
        "Export everything",
        "Save your subscriptions, playlists, history and settings to one file.",
        &["backup", "takeout", "json", "save"],
        Button("Export…"),
        None,
        Now
    ),
    row!(
        "clear_cache",
        Advanced,
        "Clear cache",
        "Delete saved thumbnails and feeds. Your data stays.",
        &["storage", "disk", "thumbnails", "free space"],
        Button("Clear"),
        None,
        Now
    ),
];

pub fn find(id: &str) -> Option<&'static SettingSpec> {
    SPECS.iter().find(|s| s.id == id)
}

pub fn in_pane(pane: Pane) -> impl Iterator<Item = &'static SettingSpec> {
    SPECS.iter().filter(move |s| s.pane == pane)
}

/// Rows matching every word of `query` (case-insensitive) in the title, description,
/// keywords or pane name, in table order. An empty query matches nothing.
pub fn search(query: &str) -> Vec<&'static SettingSpec> {
    let words: Vec<String> = query.split_whitespace().map(str::to_lowercase).collect();
    if words.is_empty() {
        return Vec::new();
    }
    SPECS
        .iter()
        .filter(|s| {
            let hay = format!(
                "{} {} {} {}",
                s.title,
                s.description,
                s.keywords.join(" "),
                s.pane.title()
            )
            .to_lowercase();
            words.iter().all(|w| hay.contains(w))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::{ALL_KEYS, default_value, valid_value};
    use serde_json::Value;
    use std::collections::HashSet;

    /// Stored but not shown as a row: state the app writes itself.
    const INTERNAL: &[&str] = &[
        "sidebar_collapsed",
        "focus_mode",
        "intro_done",
        "import_pending_path",
    ];

    #[test]
    fn ids_are_unique_and_titles_sentence_case() {
        let mut ids = HashSet::new();
        for s in SPECS {
            assert!(ids.insert(s.id), "duplicate id {}", s.id);
            assert!(s.title.chars().next().is_some_and(char::is_uppercase));
            assert!(!s.description.is_empty());
        }
    }

    #[test]
    fn every_setting_has_a_row_or_is_internal() {
        let keys: HashSet<_> = SPECS.iter().filter_map(|s| s.key).collect();
        for k in ALL_KEYS {
            assert!(
                keys.contains(k) || INTERNAL.contains(k),
                "setting {k} has no row"
            );
        }
        for k in &keys {
            assert!(ALL_KEYS.contains(k), "row for unknown setting {k}");
        }
    }

    #[test]
    fn controls_match_what_the_setting_stores() {
        for s in SPECS {
            match (s.control, s.key) {
                (Control::Choice(opts), Some(k)) => {
                    let d = default_value(k).expect("default");
                    assert!(
                        opts.iter().any(|(v, _)| d == *v),
                        "{k}: default not among options"
                    );
                    for (v, _) in opts {
                        assert!(valid_value(k, &Value::from(*v)), "{k}: {v} is not valid");
                    }
                }
                (Control::Toggle, Some(k)) => assert!(valid_value(k, &Value::Bool(true)), "{k}"),
                (Control::Stepper { min, max }, Some(k)) => {
                    assert!(min < max);
                    let d = default_value(k).and_then(|v| v.as_u64()).expect("number");
                    assert!((min as u64..=max as u64).contains(&d), "{k}");
                }
                (Control::Button(_) | Control::Shortcuts, None) => {}
                _ => panic!("{}: control and key disagree", s.id),
            }
        }
    }

    #[test]
    fn every_pane_has_rows() {
        for p in Pane::ALL {
            assert!(in_pane(p).next().is_some(), "{p:?} is empty");
        }
    }

    #[test]
    fn search_finds_by_title_keyword_and_pane() {
        let ids = |q| search(q).iter().map(|s| s.id).collect::<Vec<_>>();
        assert!(ids("sponsor").contains(&"addon_sponsorblock"));
        assert!(ids("DARK").contains(&"appearance"));
        assert!(ids("privacy suggest").contains(&"search_suggestions_online"));
        assert!(ids("   ").is_empty());
        assert!(ids("zzzz").is_empty());
    }
}
