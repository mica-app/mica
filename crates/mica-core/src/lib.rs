//! mica-core (technical plan §2): the runtime, the one HTTP client with the host allowlist,
//! typed settings and the command registry. Builds and tests without AppKit.

pub mod addons;
pub mod categories;
pub mod commands;
pub mod downloads;
pub mod filter;
pub mod http;
pub mod lock;
pub mod look;
pub mod looks;
pub mod loudness;
pub mod personal;
pub mod privacy;
pub mod runtime;
pub mod searchbox;
pub mod settings;
pub mod sidebar;
pub mod spec;
pub mod surface;
pub mod themes;
pub mod themestore;
pub mod words;

pub use http::{Body, Http, HttpError};
pub use settings::{Setting, Settings, SettingsBackend};
