//! mica-yt: Mica's own Innertube client (technical plan §2, §6).
//! Client definitions and request shapes follow yt-dlp's public YouTube extractor;
//! rustypipe (GPL-3.0, https://codeberg.org/ThetaDev/rustypipe) is the reference for the
//! response models, not a dependency.

pub mod chat;
pub mod error;
pub mod extractor;
pub mod feed;
pub mod hls;
pub mod innertube;
pub mod rss;
pub mod search_params;
pub mod sidx;
pub mod storyboard;
pub mod timedtext;

pub use error::YtError;
pub use extractor::{Attempt, DownloadSource, Extractor, Master, Playable, Route, RouteKind};
pub use innertube::set_region;
pub use innertube::{ClientDef, Endpoint, Innertube, PlayerResponse, SearchItem};
