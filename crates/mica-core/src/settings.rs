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
    /// Every stored `(key, JSON text)` pair.
    fn load(&self) -> Vec<(String, String)>;
    /// Persist one key. Errors are the backend's to log; the cache keeps the new value.
    fn save(&self, key: &str, json: &str);
}

#[derive(Default)]
pub struct MemoryBackend(Mutex<HashMap<String, String>>);

impl SettingsBackend for MemoryBackend {
    fn load(&self) -> Vec<(String, String)> {
        let m = self.0.lock().unwrap_or_else(|p| p.into_inner());
        m.iter().map(|(k, v)| (k.clone(), v.clone())).collect()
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
}

/// The last change: which key, and a counter that increases with every change.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Change {
    pub key: &'static str,
    pub version: u64,
}

pub struct Settings {
    cache: RwLock<HashMap<String, Value>>,
    backend: Box<dyn SettingsBackend>,
    tx: watch::Sender<Change>,
}

impl Settings {
    /// Load every stored value into the cache. Unparseable JSON is ignored (that key reads
    /// as its default).
    pub fn new(backend: impl SettingsBackend + 'static) -> Settings {
        let cache = backend
            .load()
            .into_iter()
            .filter_map(|(k, v)| Some((k, serde_json::from_str(&v).ok()?)))
            .collect();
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
            .unwrap_or_else(S::default)
    }

    /// Store a value; persists and notifies only when it changed.
    pub fn set<S: Setting>(&self, v: S::Value) {
        if self.get::<S>() == v {
            return;
        }
        // Infallible: every setting value is a plain enum, number, bool or string.
        let json = serde_json::to_value(&v).expect("setting values serialize");
        self.backend.save(S::KEY, &json.to_string());
        self.cache
            .write()
            .unwrap_or_else(|p| p.into_inner())
            .insert(S::KEY.into(), json);
        self.tx.send_modify(|c| {
            c.key = S::KEY;
            c.version += 1;
        });
    }

    /// Change events; the receiver sees the latest change (a fast producer cannot flood).
    pub fn subscribe(&self) -> watch::Receiver<Change> {
        self.tx.subscribe()
    }
}

macro_rules! settings {
    ($( $(#[$m:meta])* $name:ident: $ty:ty = $key:literal, $default:expr; )*) => {
        $(
            $(#[$m])*
            pub struct $name;
            impl Setting for $name {
                const KEY: &'static str = $key;
                type Value = $ty;
                fn default() -> $ty { $default }
            }
        )*
        /// Every setting key, for search and export.
        pub const ALL_KEYS: &[&str] = &[$($key),*];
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
    Font: FontName = "font", FontName::Inter;
    /// Base text size in points, 12–18.
    TextSize: u8 = "text_size", 14;
    Density: DensityName = "density", DensityName::Regular;
    /// 3, 4 or 5.
    VideosPerRow: u8 = "videos_per_row", 3;
    ShortsOnHome: ShortsMode = "shorts_on_home", ShortsMode::Show;
    LaunchAnimation: LaunchStyle = "launch_animation", LaunchStyle::Quick;
    OpenOn: StartScreen = "open_on", StartScreen::Home;
    MemoryMeter: bool = "memory_meter", true;
    SidebarCollapsed: bool = "sidebar_collapsed", false;
    FocusMode: bool = "focus_mode", false;
    HistoryPaused: bool = "history_paused", false;
    SearchHistoryPaused: bool = "search_history_paused", false;
    /// The first-run intro has been completed or skipped.
    IntroDone: bool = "intro_done", false;
    SponsorSkip: bool = "addon_sponsorblock", true;
    DislikeCounts: bool = "addon_dislikes", false;
    ClickbaitFilter: bool = "addon_dearrow", false;
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[derive(Default, Clone)]
    struct Shared(Arc<MemoryBackend>);
    impl SettingsBackend for Shared {
        fn load(&self) -> Vec<(String, String)> {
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
        assert_eq!(b.load(), vec![("accent".into(), "\"teal\"".into())]);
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
}
