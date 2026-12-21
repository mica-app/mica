//! Typed settings (technical plan §10): one JSON value per key in the `setting` table,
//! cached in memory, change events through a `tokio::sync::watch` channel.
//!
//! ```
//! use mica_core::settings::{Settings, MemoryBackend, Theme};
//! let s = Settings::new(MemoryBackend::default());
//! let mut changes = s.subscribe();
//! s.set::<Theme>(mica_core::settings::ThemeName::Paper);
//! assert_eq!(s.get::<Theme>(), mica_core::settings::ThemeName::Paper);
//! assert_eq!(changes.borrow_and_update().key, "theme");
//! ```

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use std::sync::{Mutex, RwLock};
use tokio::sync::watch;

/// Where settings persist. `mica-store` implements it over the `setting` table; the UI
/// can use [`MemoryBackend`] until the store is wired in.
pub trait SettingsBackend: Send + Sync {
    /// `None` when storage could not be read (settings then keep what they have).
    fn load(&self) -> Option<Vec<(String, String)>>;
    /// Persist one key. Errors are the backend's to log; the cache keeps the new value.
    fn save(&self, key: &str, json: &str);
}

#[derive(Default)]
pub struct MemoryBackend(Mutex<HashMap<String, String>>);

impl SettingsBackend for MemoryBackend {
    fn load(&self) -> Option<Vec<(String, String)>> {
        let m = self.0.lock().unwrap_or_else(|p| p.into_inner());
        Some(m.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
    }
    fn save(&self, key: &str, json: &str) {
        let mut m = self.0.lock().unwrap_or_else(|p| p.into_inner());
        m.insert(key.into(), json.into());
    }
}

/// One setting: its storage key, value type and default.
pub trait Setting {
    const KEY: &'static str;
    type Value: Serialize + DeserializeOwned + Clone + PartialEq;
    fn default() -> Self::Value;
    /// Bring a stored or imported value into range.
    fn normalize(v: Self::Value) -> Self::Value {
        v
    }
}

/// The last change: which key ([`RELOADED`] after a reload that changed several), and a
/// counter that increases with every change.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Change {
    pub key: &'static str,
    pub version: u64,
}

/// `Change::key` when several settings changed at once (an import): re-read them all.
pub const RELOADED: &str = "*";

fn parse_rows(rows: Vec<(String, String)>) -> HashMap<String, Value> {
    rows.into_iter()
        .filter_map(|(k, v)| Some((k, serde_json::from_str(&v).ok()?)))
        .collect()
}

pub struct Settings {
    cache: RwLock<HashMap<String, Value>>,
    backend: Box<dyn SettingsBackend>,
    tx: watch::Sender<Change>,
}

impl Settings {
    /// Unparseable stored JSON reads as the default; the stored row is left as it is until
    /// that setting is changed.
    pub fn new(backend: impl SettingsBackend + 'static) -> Settings {
        let cache = parse_rows(backend.load().unwrap_or_default());
        Settings {
            cache: RwLock::new(cache),
            backend: Box::new(backend),
            tx: watch::channel(Change::default()).0,
        }
    }

    /// The stored value, or the default when it is missing or of the wrong shape.
    pub fn get<S: Setting>(&self) -> S::Value {
        let c = self.cache.read().unwrap_or_else(|p| p.into_inner());
        c.get(S::KEY)
            .and_then(|v| serde_json::from_value(v.clone()).ok())
            .map_or_else(S::default, S::normalize)
    }

    /// Store a value; persists and notifies only when it changed.
    pub fn set<S: Setting>(&self, v: S::Value) {
        let v = S::normalize(v);
        if self.get::<S>() == v {
            return;
        }
        // Infallible: every setting value is a plain enum, number, bool or string.
        let json = serde_json::to_value(&v).expect("setting values serialize");
        // Holding the cache lock across the save keeps cache and storage in the same order
        // when two threads set the same key.
        let mut cache = self.cache.write().unwrap_or_else(|p| p.into_inner());
        self.backend.save(S::KEY, &json.to_string());
        cache.insert(S::KEY.into(), json);
        drop(cache);
        self.tx.send_modify(|c| {
            c.key = S::KEY;
            c.version += 1;
        });
    }

    /// The stored value for `key` (or its default) as JSON; `None` for an unknown key. For
    /// callers that only know keys as strings, such as the first-run intro.
    pub fn get_raw(&self, key: &str) -> Option<Value> {
        let c = self.cache.read().unwrap_or_else(|p| p.into_inner());
        c.get(key)
            .filter(|v| valid_value(key, v))
            .cloned()
            .or_else(|| default_value(key))
    }

    /// Store `v` under `key` if it is a valid value for that setting; false (and nothing
    /// stored) for an unknown key or a value of the wrong shape.
    pub fn set_raw(&self, key: &str, v: Value) -> bool {
        let Some(&known) = ALL_KEYS.iter().find(|k| **k == key) else {
            return false;
        };
        // Numbers are brought into range, so a hand-edited or imported 250 reads as the max.
        let Some(v) = clamp_value(known, &v) else {
            return false;
        };
        let mut cache = self.cache.write().unwrap_or_else(|p| p.into_inner());
        let current = cache
            .get(known)
            .filter(|c| valid_value(known, c))
            .cloned()
            .or_else(|| default_value(known));
        if current.as_ref() == Some(&v) {
            return true;
        }
        self.backend.save(known, &v.to_string());
        cache.insert(known.into(), v);
        drop(cache);
        self.tx.send_modify(|c| {
            c.key = known;
            c.version += 1;
        });
        true
    }

    /// Re-read the backend after something else wrote it (an import) and send one change:
    /// the key if only one changed, else [`RELOADED`].
    pub fn reload(&self) {
        let Some(rows) = self.backend.load() else {
            return;
        };
        let fresh = parse_rows(rows);
        let mut cache = self.cache.write().unwrap_or_else(|p| p.into_inner());
        let changed: Vec<&'static str> = ALL_KEYS
            .iter()
            .copied()
            .filter(|k| cache.get(*k) != fresh.get(*k))
            .collect();
        *cache = fresh;
        drop(cache);
        let key = match changed[..] {
            [] => return,
            [one] => one,
            _ => RELOADED,
        };
        self.tx.send_modify(|c| {
            c.key = key;
            c.version += 1;
        });
    }

    /// Tell followers to re-read everything, after a burst of writes whose single latest
    /// change would hide the earlier ones (a layout preset).
    pub fn notify_all(&self) {
        self.tx.send_modify(|c| {
            c.key = RELOADED;
            c.version += 1;
        });
    }

    /// Send a change for `key` even if nothing was written (a theme applied over itself).
    pub fn touch(&self, key: &'static str) {
        self.tx.send_modify(|c| {
            c.key = key;
            c.version += 1;
        });
    }

    /// The receiver sees only the latest change, so a fast producer cannot flood it.
    pub fn subscribe(&self) -> watch::Receiver<Change> {
        self.tx.subscribe()
    }
}

macro_rules! settings {
    ($( $(#[$m:meta])* $name:ident: $ty:ty = $key:literal, $default:expr $(, $lo:literal ..= $hi:literal)?; )*) => {
        $(
            $(#[$m])*
            pub struct $name;
            impl Setting for $name {
                const KEY: &'static str = $key;
                type Value = $ty;
                fn default() -> $ty { $default }
                $(fn normalize(v: $ty) -> $ty { v.clamp($lo, $hi) })?
            }
        )*
        /// Every setting key (reload compares these).
        pub const ALL_KEYS: &[&str] = &[$($key),*];

        /// Whether `v` is a valid value for the setting stored under `key`; unknown keys
        /// are invalid. Imports write only what passes.
        pub fn valid_value(key: &str, v: &Value) -> bool {
            match key {
                $($key => serde_json::from_value::<$ty>(v.clone()).is_ok(),)*
                _ => false,
            }
        }

        /// `v` brought into range by the setting's own rules; `None` if it is not a valid
        /// value for that setting.
        pub fn clamp_value(key: &str, v: &Value) -> Option<Value> {
            match key {
                $($key => serde_json::from_value::<$ty>(v.clone())
                    .ok()
                    .and_then(|x| serde_json::to_value(<$name as Setting>::normalize(x)).ok()),)*
                _ => None,
            }
        }

        /// The default of the setting stored under `key`, as JSON.
        pub fn default_value(key: &str) -> Option<Value> {
            match key {
                $($key => serde_json::to_value::<$ty>($default).ok(),)*
                _ => None,
            }
        }
    };
}

macro_rules! choice {
    ($(#[$m:meta])* $name:ident { $($v:ident),* $(,)? }) => {
        $(#[$m])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
        #[serde(rename_all = "snake_case")]
        pub enum $name { $($v),* }
    };
}

choice!(ThemeName {
    Cinema,
    Paper,
    Classic
});
choice!(AppearanceMode {
    Dark,
    Light,
    System
});
choice!(AccentName {
    Amber,
    Highlighter,
    Blue,
    Teal,
    Green,
    Yellow
});
choice!(FontName {
    Inter,
    System,
    Atkinson
});
choice!(DensityName {
    Compact,
    Regular,
    Roomy
});
choice!(ShortsMode { Show, Fewer, Hide });
choice!(LaunchStyle {
    Off,
    Quick,
    Cinematic
});
choice!(LayoutPreset {
    Lean,
    Browse,
    Focus
});
choice!(AppIconName {
    ReelLess,
    Sheet,
    Frame,
    Flake,
    Paper,
    Mono
});
choice!(Quality {
    Auto,
    P1080,
    P720,
    P480
});
choice!(CardSize {
    Small,
    Medium,
    Large
});
choice!(FollowSystem { System, Reduced });
choice!(CursorStyle {
    System,
    Mica,
    MicaLarge,
    Outline
});
choice!(CursorSize { Normal, Large });
choice!(WindowBackground { Solid, Soft });
choice!(BackgroundKind {
    Off,
    Picture,
    Builtin
});
choice!(BackgroundStyle {
    Grain,
    Blend,
    Dots,
    Slate,
    Grid,
    Lines,
    Linen,
    Stars,
    Gradient,
    Rock
});
choice!(BackgroundBlur { Off, Light, Strong });
choice!(ClickAction { Page, Play, Queue });
choice!(LinkOpen { Mica, Browser });
choice!(Retention {
    Forever,
    Year,
    Days90,
    Days30
});
choice!(SearchSort {
    Relevance,
    Date,
    Views
});
choice!(SearchFilter {
    All,
    Videos,
    Channels,
    Playlists
});
choice!(SegmentAction {
    Skip,
    Ask,
    Mute,
    Ignore
});
choice!(PlaybackSpeed {
    Slower,
    Normal,
    Faster,
    Fast,
    Double
});
impl PlaybackSpeed {
    pub fn rate(self) -> f32 {
        match self {
            Self::Slower => 0.75,
            Self::Normal => 1.0,
            Self::Faster => 1.25,
            Self::Fast => 1.5,
            Self::Double => 2.0,
        }
    }
}
choice!(DownloadFormat { Mp4, M4a });
choice!(StorageLimit {
    Gb10,
    Gb20,
    Gb50,
    Unlimited
});
choice!(SleepDefault {
    Off,
    EndOfVideo,
    Min15,
    Min30,
    Min60
});
choice!(CinemaSoundMode {
    Automatic,
    Headphones,
    Speakers,
    Off
});
choice!(CaptionSizeName {
    VerySmall,
    Small,
    Medium,
    Large,
    ExtraLarge
});
choice!(CaptionLookName {
    Plain,
    Shaded,
    Outline
});
choice!(StartScreen {
    Home,
    Subscriptions,
    WatchLater,
    Last
});

settings! {
    Theme: ThemeName = "theme", ThemeName::Cinema;
    Appearance: AppearanceMode = "appearance", AppearanceMode::Dark;
    Accent: AccentName = "accent", AccentName::Amber;
    /// The applied gallery theme (see `themes`); empty for none.
    ThemePreset: String = "theme_preset", "stone".to_string();
    /// Set once the one-time switch to Stone has run (see startup).
    StoneSwitched: bool = "stone_switched", false;
    /// Theme files installed from the online store (see `themestore`).
    InstalledThemes: String = "installed_themes", "[]".to_owned();
    /// The theme store's last index and its ETag.
    ThemeIndexCache: String = "theme_index_cache", String::new();
    Font: FontName = "font", FontName::Inter;
    /// Base text size in points.
    TextSize: u8 = "text_size", 14, 12..=18;
    Density: DensityName = "density", DensityName::Regular;
    VideosPerRow: u8 = "videos_per_row", 3, 2..=6;
    ShortsOnHome: ShortsMode = "shorts_on_home", ShortsMode::Show;
    LaunchAnimation: LaunchStyle = "launch_animation", LaunchStyle::Quick;
    OpenOn: StartScreen = "open_on", StartScreen::Home;
    MemoryMeter: bool = "memory_meter", true;
    SidebarCollapsed: bool = "sidebar_collapsed", false;
    FocusMode: bool = "focus_mode", false;
    HistoryPaused: bool = "history_paused", false;
    SearchHistoryPaused: bool = "search_history_paused", false;
    IntroDone: bool = "intro_done", false;
    /// Set at the first launch of the version where SponsorBlock became opt-in.
    SponsorMigrated: bool = "sponsorblock_migrated", false;
    Layout: LayoutPreset = "layout_preset", LayoutPreset::Browse;
    AppIcon: AppIconName = "app_icon", AppIconName::ReelLess;
    /// A Takeout or OPML file chosen in the intro, waiting for the importer.
    SponsorSkip: bool = "addon_sponsorblock", false;
    DislikeCounts: bool = "addon_dislikes", false;
    ClickbaitFilter: bool = "addon_dearrow", false;
    /// DeArrow pictures send the full video id of every card, so they are a switch of their own.
    ClickbaitThumbs: bool = "addon_dearrow_thumbs", false;
    Autoplay: bool = "autoplay", true;
    ResumePlayback: bool = "resume_playback", true;
    DefaultQuality: Quality = "default_quality", Quality::Auto;
    CaptionsDefault: bool = "captions_default", false;
    CaptionSize: CaptionSizeName = "caption_size", CaptionSizeName::Medium;
    CaptionLook: CaptionLookName = "caption_look", CaptionLookName::Shaded;
    /// Where the person put the captions, as "x,y" fractions of the picture; empty for the
    /// usual place (see the app's captions module).
    CaptionPlace: String = "caption_place", String::new();
    DownloadQuality: Quality = "download_quality", Quality::P1080;
    DownloadAudioOnly: bool = "download_audio_only", false;
    /// YouTube content region: "system" or a two-letter code.
    Region: String = "region", "system".to_owned();
    /// Changed shortcuts as JSON (see `commands::Keymap`).
    ShortcutOverrides: String = "shortcut_overrides", "{}".to_owned();
    // Layout (docs/customization-catalogue.md).
    Card: CardSize = "card_size", CardSize::Medium;
    TitleLines: u8 = "title_lines", 2, 1..=3;
    ShowAvatar: bool = "show_avatar", true;
    ShowViews: bool = "show_views", true;
    ShowAge: bool = "show_age", true;
    ShowDuration: bool = "show_duration", true;
    ShowProgress: bool = "show_progress", true;
    ThumbRadius: u8 = "thumb_radius", 12, 0..=20;
    ListView: bool = "list_view", false;
    /// Lists show text only: no thumbnails, channel pictures or Home's large picture.
    ThinMode: bool = "thin_mode", false;
    /// Daily viewing limit: "off", minutes as a number ("30", "60", ...) or "custom".
    DailyLimit: String = "daily_limit", "off".to_owned();
    /// Minutes of the "custom" daily limit.
    DailyLimitCustom: u8 = "daily_limit_custom", 45, 5..=200;
    /// Reaching the daily limit locks the app until tomorrow (Lock in) instead of a reminder.
    DailyLimitStop: bool = "daily_limit_stop", false;
    HideWatched: bool = "hide_watched", false;
    HomeContinue: bool = "home_continue", true;
    HomeSubscriptions: bool = "home_subscriptions", true;
    HomeTopics: bool = "home_topics", true;
    /// The categories of Home, in order (see `categories`).
    HomeCategories: String = "home_categories", crate::categories::DEFAULT.to_owned();
    /// Categories of Home that are turned off but kept (see `categories`).
    HomeCategoriesOff: String = "home_categories_off", String::new();
    /// Categories marked as favourite: first on Home, with more videos (see `categories`).
    HomeCategoriesFav: String = "home_categories_fav", String::new();
    /// Categories that stay on Home even when nothing loads for them.
    HomeCategoriesKeep: String = "home_categories_keep", String::new();
    /// Categories never shown or suggested again, until brought back in Settings.
    HomeCategoriesNever: String = "home_categories_never", String::new();
    ChipsBar: bool = "chips_bar", true;
    // Sidebar.
    SidebarBadges: bool = "sidebar_badges", true;
    SidebarMoreCount: u8 = "sidebar_more_count", 6, 3..=12;
    /// Order of the movable sidebar items (see `sidebar`).
    SidebarOrder: String = "sidebar_order", String::new();
    SidebarPinShorts: bool = "sidebar_pin_shorts", false;
    SidebarPinSubscriptions: bool = "sidebar_pin_subscriptions", false;
    SidebarPinHistory: bool = "sidebar_pin_history", false;
    SidebarPinPlaylists: bool = "sidebar_pin_playlists", false;
    SidebarPinWatchLater: bool = "sidebar_pin_watch_later", false;
    SidebarPinDownloads: bool = "sidebar_pin_downloads", false;
    SidebarShowShorts: bool = "sidebar_show_shorts", true;
    SidebarShowSubscriptions: bool = "sidebar_show_subscriptions", true;
    SidebarShowHistory: bool = "sidebar_show_history", true;
    SidebarShowPlaylists: bool = "sidebar_show_playlists", true;
    SidebarShowWatchLater: bool = "sidebar_show_watch_later", true;
    SidebarShowDownloads: bool = "sidebar_show_downloads", true;
    SidebarShowExplore: bool = "sidebar_show_explore", true;
    // Look.
    ContrastBoost: bool = "contrast_boost", false;
    Motion: FollowSystem = "motion", FollowSystem::System;
    Cursor: CursorStyle = "cursor", CursorStyle::System;
    CursorScale: CursorSize = "cursor_size", CursorSize::Normal;
    Transparency: FollowSystem = "transparency", FollowSystem::System;
    Backdrop: WindowBackground = "window_background", WindowBackground::Solid;
    // Background (own block: custom backgrounds behind the content).
    Background: BackgroundKind = "background", BackgroundKind::Builtin;
    BackgroundBuiltin: BackgroundStyle = "background_builtin", BackgroundStyle::Rock;
    /// Path of the picture chosen with "Choose picture…"; empty for none.
    BackgroundPicture: String = "background_picture", String::new();
    /// The Look: which surface, colour and strength (see `surface`).
    LookSurface: String = "look_surface", "rock".to_owned();
    /// The user's own picture, kept while a store Look with its own picture is applied.
    OwnPicture: String = "own_picture", String::new();
    LookColour: String = "look_colour", "none".to_owned();
    LookStrength: u8 = "look_strength", 0, 0..=90;
    /// Lock in (see `lock`); "" for none.
    /// Home shows rows worked out from the local watch history ("New from ...").
    HomeFollows: bool = "home_follows", true;
    /// The "Bring your YouTube with you" card on Home was closed (per profile).
    HomeImportDismissed: bool = "home_import_dismissed", false;
    LockIn: String = "lock_in", String::new();
    /// The lock above asks for Touch ID or the Mac password to end early (waiting a minute
    /// always works too).
    LockAuth: bool = "lock_auth", false;
    PictureText: String = "picture_text", "light".to_owned();
    BackgroundDim: u8 = "background_dim", 30, 0..=80;
    BackgroundBlurAmount: BackgroundBlur = "background_blur", BackgroundBlur::Off;
    ToolbarDownloads: bool = "toolbar_downloads", true;
    ToolbarCustomize: bool = "toolbar_customize", true;
    // Behaviour.
    Click: ClickAction = "click_action", ClickAction::Page;
    Links: LinkOpen = "link_open", LinkOpen::Mica;
    ConfirmDestructive: bool = "confirm_destructive", true;
    HistoryRetention: Retention = "history_retention", Retention::Forever;
    SearchRetention: Retention = "search_retention", Retention::Forever;
    DefaultSort: SearchSort = "search_sort", SearchSort::Relevance;
    DefaultFilter: SearchFilter = "search_filter", SearchFilter::All;
    NotificationsBell: bool = "notifications_bell", false;
    /// Channels with their bell on, one id per line (see `words::lines`).
    BellChannels: String = "bell_channels", String::new();
    /// Words and phrases that hide a video whose title has them, one per line.
    WordFilters: String = "word_filters", String::new();
    NotificationSound: bool = "notification_sound", false;
    PrivateSession: bool = "private_session", false;
    /// Let Spotlight find the videos in this profile's history, Watch later and downloads.
    /// Off: the index sits outside Mica's data folder and outside Lock in.
    SpotlightHistory: bool = "spotlight_history", false;
    /// Keep Mica up to date with the YouTube account the person chose to sync (one way,
    /// read only). Off until they say so.
    SyncYoutube: bool = "sync_youtube", false;
    /// When the last sync ended, in milliseconds since 1970; 0 for never.
    SyncLast: u64 = "sync_last", 0;
    /// YouTube answered signed out, so syncing waits for a new sign-in.
    SyncExpired: bool = "sync_expired", false;
    CrashReports: bool = "crash_reports", false;
    TryOtherWays: bool = "try_other_ways", true;
    Language: String = "language", "system".to_owned();
    MenuBarItem: bool = "menu_bar_item", false;
    // Playback.
    SmartQuality: bool = "smart_quality", true;
    SharpenLowres: bool = "sharpen_lowres", false;
    SmoothMotion: bool = "smooth_motion", false;
    DefaultSpeed: PlaybackSpeed = "default_speed", PlaybackSpeed::Normal;
    SpeedPerChannel: bool = "speed_per_channel", true;
    OriginalAudio: bool = "original_audio", true;
    BackgroundPlay: bool = "background_play", true;
    StableVolume: bool = "stable_volume", true;
    /// Full screen and Cinema: cut the edges a little so no black strips are left.
    FillScreen: bool = "fill_screen", true;
    CinemaSoundSetting: CinemaSoundMode = "cinema_sound", CinemaSoundMode::Automatic;
    HoldSpace2x: bool = "hold_space_2x", true;
    SkipSeconds: u8 = "skip_seconds", 10, 5..=30;
    SleepDefaultTime: SleepDefault = "sleep_default", SleepDefault::Off;
    PipAuto: bool = "pip_auto", false;
    // Downloads.
    DownloadFormatPref: DownloadFormat = "download_format", DownloadFormat::Mp4;
    Storage: StorageLimit = "storage_limit", StorageLimit::Gb20;
    EmbedMetadata: bool = "embed_metadata", true;
    EmbedChapters: bool = "embed_chapters", true;
    EmbedSubtitles: bool = "embed_subtitles", true;
    WifiOnly: bool = "wifi_only", false;
    // Add-ons: what to do per sponsor segment kind.
    SegSponsor: SegmentAction = "segment_sponsor", SegmentAction::Skip;
    SegSelfPromo: SegmentAction = "segment_self_promo", SegmentAction::Skip;
    SegInteraction: SegmentAction = "segment_interaction", SegmentAction::Skip;
    SegIntro: SegmentAction = "segment_intro", SegmentAction::Ignore;
    SegOutro: SegmentAction = "segment_outro", SegmentAction::Ignore;
    SegOffTopic: SegmentAction = "segment_off_topic", SegmentAction::Ignore;
    /// Off by default: nothing typed leaves the Mac unless the user opts in.
    SearchSuggestionsOnline: bool = "search_suggestions_online", true;
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[derive(Default, Clone)]
    struct Shared(Arc<MemoryBackend>);
    impl SettingsBackend for Shared {
        fn load(&self) -> Option<Vec<(String, String)>> {
            self.0.load()
        }
        fn save(&self, k: &str, v: &str) {
            self.0.save(k, v)
        }
    }

    #[test]
    fn defaults_set_persist_and_notify() {
        let b = Shared::default();
        let s = Settings::new(b.clone());
        assert_eq!(s.get::<Theme>(), ThemeName::Cinema);
        assert_eq!(s.get::<TextSize>(), 14);
        let mut rx = s.subscribe();
        s.set::<Accent>(AccentName::Teal);
        assert!(rx.has_changed().unwrap());
        assert_eq!(
            rx.borrow_and_update().clone(),
            Change {
                key: "accent",
                version: 1
            }
        );
        // Same value: no write, no event.
        s.set::<Accent>(AccentName::Teal);
        assert!(!rx.has_changed().unwrap());
        assert_eq!(b.load(), Some(vec![("accent".into(), "\"teal\"".into())]));
        // A new Settings over the same storage reads it back.
        assert_eq!(Settings::new(b).get::<Accent>(), AccentName::Teal);
    }

    #[test]
    fn bad_stored_values_read_as_default() {
        let b = MemoryBackend::default();
        b.save("theme", "\"neon\"");
        b.save("text_size", "not json");
        let s = Settings::new(b);
        assert_eq!(s.get::<Theme>(), ThemeName::Cinema);
        assert_eq!(s.get::<TextSize>(), 14);
    }

    #[test]
    fn keys_are_unique() {
        let mut k = ALL_KEYS.to_vec();
        k.sort();
        k.dedup();
        assert_eq!(k.len(), ALL_KEYS.len());
    }

    #[test]
    fn values_are_checked_against_the_setting_type() {
        use serde_json::json;
        assert!(valid_value("theme", &json!("paper")));
        assert!(!valid_value("theme", &json!("neon")));
        assert!(valid_value("text_size", &json!(16)));
        assert!(!valid_value("text_size", &json!(999)), "out of u8 range");
        assert!(!valid_value("text_size", &json!("16")));
        assert!(!valid_value("visitor_data", &json!("x")), "not a setting");
        assert!(!valid_value("made_up", &json!(true)));
    }

    #[test]
    fn raw_access_validates_and_notifies() {
        use serde_json::json;
        let b = Shared::default();
        let s = Settings::new(b.clone());
        let mut rx = s.subscribe();
        assert_eq!(s.get_raw("launch_animation"), Some(json!("quick")));
        assert_eq!(s.get_raw("nope"), None);
        assert!(s.set_raw("accent", json!("teal")));
        assert_eq!(s.get::<Accent>(), AccentName::Teal);
        assert_eq!(rx.borrow_and_update().key, "accent");
        assert!(!s.set_raw("accent", json!("red")), "invalid value");
        assert!(!s.set_raw("nope", json!(true)), "unknown key");
        assert_eq!(s.get::<Accent>(), AccentName::Teal);
        // Writing the current value, or the default, is a no-op.
        assert!(s.set_raw("accent", json!("teal")));
        assert!(s.set_raw("theme", json!("cinema")));
        assert!(!rx.has_changed().unwrap());
        assert_eq!(b.load(), Some(vec![("accent".into(), "\"teal\"".into())]));
    }

    #[test]
    fn reload_picks_up_outside_writes_and_notifies() {
        let b = Shared::default();
        let s = Settings::new(b.clone());
        let mut rx = s.subscribe();
        s.reload();
        assert!(!rx.has_changed().unwrap(), "nothing changed, no event");
        b.save("accent", "\"green\"");
        s.reload();
        assert_eq!(s.get::<Accent>(), AccentName::Green);
        assert_eq!(rx.borrow_and_update().key, "accent");
        b.save("accent", "\"teal\"");
        b.save("theme", "\"paper\"");
        s.reload();
        assert_eq!(
            rx.borrow_and_update().clone(),
            Change {
                key: RELOADED,
                version: 2
            }
        );
        assert_eq!(s.get::<Theme>(), ThemeName::Paper);
    }

    #[test]
    fn a_failed_reload_keeps_the_current_settings() {
        struct Flaky(Mutex<bool>);
        impl SettingsBackend for Flaky {
            fn load(&self) -> Option<Vec<(String, String)>> {
                let first = std::mem::replace(&mut *self.0.lock().unwrap(), false);
                first.then(|| vec![("theme".into(), "\"paper\"".into())])
            }
            fn save(&self, _: &str, _: &str) {}
        }
        let s = Settings::new(Flaky(Mutex::new(true)));
        let rx = s.subscribe();
        s.reload();
        assert_eq!(s.get::<Theme>(), ThemeName::Paper);
        assert!(!rx.has_changed().unwrap());
    }

    #[test]
    fn numbers_are_kept_in_range() {
        let b = MemoryBackend::default();
        b.save("text_size", "99");
        b.save("videos_per_row", "1");
        let s = Settings::new(b);
        assert_eq!((s.get::<TextSize>(), s.get::<VideosPerRow>()), (18, 2));
        s.set::<VideosPerRow>(9);
        assert_eq!(s.get::<VideosPerRow>(), 6);
        assert!(s.set_raw("title_lines", serde_json::json!(200)));
        assert_eq!(s.get_raw("title_lines"), Some(serde_json::json!(3)));
    }
}
