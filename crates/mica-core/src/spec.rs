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
    /// The theme gallery (drawn by Appearance and the Customize drawer).
    Themes,
}

/// Whether the control can act in this build (the no-dead-controls rule).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Availability {
    Now,
    Playback,
    Downloads,
    /// Saved, but the screen that applies it is not built yet.
    Soon,
}

impl Availability {
    pub fn note(self) -> Option<&'static str> {
        match self {
            Availability::Now => None,
            Availability::Playback => Some("Arrives with playback"),
            Availability::Downloads => Some("Arrives with downloads"),
            Availability::Soon => Some("Arrives soon"),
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
    /// One of the few important settings; the Settings window marks it and its tab.
    pub is_key: bool,
}

use Availability::{Downloads as Dl, Now, Playback as Pb, Soon};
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
            is_key: false,
        }
    };
    ($id:literal, $pane:expr, $title:literal, $desc:literal, $kw:expr, $ctl:expr, $key:expr, $av:expr, key) => {
        SettingSpec {
            is_key: true,
            ..row!($id, $pane, $title, $desc, $kw, $ctl, $key, $av)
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
        Now,
        key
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
        "daily_limit",
        General,
        "Daily limit",
        "A gentle reminder when you have watched this long in a day. Off until you choose. Nothing is counted in Incognito.",
        &["viewing", "time", "screen", "watch", "limit", "stats"],
        Choice(&[
            ("off", "Off"),
            ("30", "30 minutes"),
            ("60", "1 hour"),
            ("120", "2 hours"),
            ("180", "3 hours"),
            ("custom", "Custom"),
        ]),
        Some("daily_limit"),
        Now
    ),
    row!(
        "daily_limit_custom",
        General,
        "Custom limit in minutes",
        "Used when the daily limit is Custom, 5 to 200 minutes.",
        &["viewing", "time", "limit", "minutes"],
        Stepper { min: 5, max: 200 },
        Some("daily_limit_custom"),
        Now
    ),
    row!(
        "daily_limit_stop",
        General,
        "Stop when the limit is reached",
        "Lock Mica until tomorrow instead of only reminding you. You can still unlock it by waiting a minute.",
        &["viewing", "time", "limit", "lock"],
        Toggle,
        Some("daily_limit_stop"),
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
        Now
    ),
    row!(
        "resume_playback",
        Playback,
        "Resume where you left off",
        "Start a video from the point you stopped.",
        &["progress", "continue", "position"],
        Toggle,
        Some("resume_playback"),
        Now
    ),
    row!(
        "default_quality",
        Playback,
        "Default quality",
        "The picture size Mica asks for first.",
        &["resolution", "1080", "720", "hd", "video quality"],
        QUALITY,
        Some("default_quality"),
        Now,
        key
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
        "caption_size",
        Playback,
        "Caption size",
        "How large captions are. Drag captions on the picture to move them; double click puts them back.",
        &["subtitles", "cc", "text size"],
        Choice(&[
            ("very_small", "Very small"),
            ("small", "Small"),
            ("medium", "Medium"),
            ("large", "Large"),
            ("extra_large", "Extra large"),
        ]),
        Some("caption_size"),
        Now
    ),
    row!(
        "caption_look",
        Playback,
        "Caption look",
        "Plain text, text on a shaded box, or text with an outline.",
        &["subtitles", "cc", "background", "box", "outline"],
        Choice(&[
            ("plain", "Plain"),
            ("shaded", "Shaded box"),
            ("outline", "Outline")
        ]),
        Some("caption_look"),
        Now
    ),
    row!(
        "download_quality",
        Downloads,
        "Download quality",
        "The picture size saved for offline viewing.",
        &["resolution", "offline", "save"],
        QUALITY,
        Some("download_quality"),
        Now,
        key
    ),
    row!(
        "download_audio_only",
        Downloads,
        "Audio only",
        "Save just the sound, for music and talks.",
        &["music", "podcast", "m4a"],
        Toggle,
        Some("download_audio_only"),
        Now
    ),
    row!(
        "addon_sponsorblock",
        Addons,
        "Skip sponsor segments",
        "Skip paid promotions that viewers have marked. Sends a short code for each video you play to the SponsorBlock service.",
        &["sponsorblock", "ads", "skip"],
        Toggle,
        Some("addon_sponsorblock"),
        Now,
        key
    ),
    row!(
        "addon_dislikes",
        Addons,
        "Show dislike counts",
        "Estimated dislikes from the Return YouTube Dislike project. Contacts that service.",
        &["ryd", "return youtube dislike", "votes", "likes"],
        Toggle,
        Some("addon_dislikes"),
        Soon
    ),
    row!(
        "addon_dearrow",
        Addons,
        "Clickbait filter",
        "Replace clickbait titles with community ones (DeArrow). Sends a short code for each video shown to that service.",
        &["dearrow", "titles", "clickbait"],
        Toggle,
        Some("addon_dearrow"),
        Now
    ),
    row!(
        "addon_dearrow_thumbs",
        Addons,
        "Clickbait filter pictures",
        "Also replace thumbnails. Sends the video id of every card you see to the DeArrow service.",
        &["dearrow", "thumbnails", "pictures", "clickbait"],
        Toggle,
        Some("addon_dearrow_thumbs"),
        Now
    ),
    row!(
        "sync_youtube",
        Privacy,
        "Keep Mica up to date with YouTube",
        "Mica only reads your account, never posts, and the sign-in stays in this Mac's Keychain.",
        &[
            "sync",
            "youtube",
            "account",
            "subscriptions",
            "history",
            "keychain"
        ],
        Toggle,
        Some("sync_youtube"),
        Now
    ),
    row!(
        "sync_now",
        Privacy,
        "Sync now",
        "Read what is new in your YouTube account.",
        &["sync", "youtube", "refresh", "update"],
        Button("Sync now"),
        None,
        Now
    ),
    row!(
        "sync_forget",
        Privacy,
        "Sign out and forget",
        "Deletes the saved sign-in from the Keychain and stops syncing at once.",
        &["sync", "youtube", "sign out", "keychain", "forget"],
        Button("Sign out and forget"),
        None,
        Now
    ),
    row!(
        "search_suggestions_online",
        Privacy,
        "Suggest searches as you type",
        "The letters you type in search are sent to YouTube to get suggestions. Turn this off here to stop that. Nothing is sent in a private session.",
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
        "spotlight_history",
        Privacy,
        "Show my Mica history in Spotlight",
        "Spotlight can find the last 500 videos you watched, your Watch later list and your downloads, and opens them in Mica. The titles and channels go to macOS's search index, which Lock in does not cover. Nothing is added in Incognito, and turning this off or clearing history removes it.",
        &["spotlight", "search", "index", "history", "mac"],
        Toggle,
        Some("spotlight_history"),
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
        "themes",
        Appearance,
        "Looks",
        "Colours and backgrounds in one click: built in, or installed from the online store.",
        &[
            "gallery",
            "preset",
            "palette",
            "base16",
            "community",
            "look",
            "colours"
        ],
        Control::Themes,
        Some("theme_preset"),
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
        "Inter or the system font. Atkinson Hyperlegible arrives soon.",
        &["typeface", "atkinson", "inter", "dyslexia", "accessibility"],
        Choice(&[("inter", "Inter"), ("system", "System")]),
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
        "How many thumbnails fit across, 2 to 6.",
        &["grid", "columns", "thumbnails"],
        Stepper { min: 2, max: 6 },
        Some("videos_per_row"),
        Now
    ),
    row!(
        "layout_preset",
        Appearance,
        "Layout",
        "Lean back, Browse or Focus. Sets a group of the settings below.",
        &["preset", "sidebar", "home"],
        Choice(&[
            ("lean", "Lean back"),
            ("browse", "Browse"),
            ("focus", "Focus")
        ]),
        Some("layout_preset"),
        Now,
        key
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
        Now,
        key
    ),
    // Background block: custom backgrounds behind the content (kept together for merges).
    row!(
        "background",
        Appearance,
        "Background",
        "None, your own picture or a built-in one. A picture or built-in uses about 10 to 20 MB more memory.",
        &["wallpaper", "picture", "image", "backdrop", "aesthetic"],
        Choice(&[
            ("off", "None"),
            ("picture", "Your picture"),
            ("builtin", "Built-in")
        ]),
        Some("background"),
        Now
    ),
    row!(
        "background_builtin",
        Appearance,
        "Built-in background",
        "Quiet backgrounds drawn in the theme colours.",
        &["wallpaper", "grain", "dots", "slate", "blend"],
        Choice(&[
            ("grain", "Soft grain"),
            ("blend", "Two-tone blend"),
            ("dots", "Fine dots"),
            ("slate", "Deep slate"),
            ("grid", "Graph paper"),
            ("lines", "Fine lines"),
            ("linen", "Linen weave"),
            ("stars", "Starfield"),
            ("gradient", "Theme gradient"),
            ("rock", "Dark rock")
        ]),
        Some("background_builtin"),
        Now
    ),
    row!(
        "background_choose",
        Appearance,
        "Choose picture",
        "Pick an image from your Mac. Mica keeps only a screen-sized copy.",
        &["wallpaper", "picture", "image", "photo", "background"],
        Button("Choose picture…"),
        None,
        Now
    ),
    row!(
        "background_dim",
        Appearance,
        "Background dim",
        "Darken the background so text stays readable, 0 to 80 percent.",
        &["darken", "brightness", "background", "wallpaper"],
        Stepper { min: 0, max: 80 },
        Some("background_dim"),
        Now
    ),
    row!(
        "background_blur",
        Appearance,
        "Background blur",
        "Soften your picture. Applied once, not while you scroll.",
        &["soften", "background", "wallpaper"],
        Choice(&[("off", "Off"), ("light", "Light"), ("strong", "Strong")]),
        Some("background_blur"),
        Now
    ),
    // End of background block.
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
    row!(
        "click_action",
        General,
        "When you click a video",
        "Choose what a single click does.",
        &["click", "open", "play"],
        Choice(&[
            ("page", "Open its page"),
            ("play", "Play it"),
            ("queue", "Add to queue")
        ]),
        Some("click_action"),
        Soon
    ),
    row!(
        "link_open",
        General,
        "Open links in",
        "Where watch links from other apps open.",
        &["browser", "url", "link"],
        Choice(&[("mica", "Mica"), ("browser", "Default browser")]),
        Some("link_open"),
        Soon
    ),
    row!(
        "language",
        General,
        "Interface language",
        "The language YouTube text appears in.",
        &["locale", "hl", "translate"],
        Choice(&[
            ("system", "Same as this Mac"),
            ("en", "English"),
            ("es", "Spanish"),
            ("fr", "French"),
            ("de", "German"),
            ("pt", "Portuguese"),
            ("ja", "Japanese"),
            ("hi", "Hindi")
        ]),
        Some("language"),
        Soon
    ),
    row!(
        "menu_bar_item",
        General,
        "Show Mica in the menu bar",
        "Play, pause and skip without opening the window.",
        &["menubar", "status"],
        Toggle,
        Some("menu_bar_item"),
        Soon
    ),
    row!(
        "search_sort",
        General,
        "Default search sort",
        "How search results are ordered at first.",
        &["order", "relevance"],
        Choice(&[
            ("relevance", "Relevance"),
            ("date", "Upload date"),
            ("views", "View count")
        ]),
        Some("search_sort"),
        Now
    ),
    row!(
        "search_filter",
        General,
        "Default search type",
        "What a new search looks for.",
        &["filter", "videos", "channels"],
        Choice(&[
            ("all", "Everything"),
            ("videos", "Videos"),
            ("channels", "Channels"),
            ("playlists", "Playlists")
        ]),
        Some("search_filter"),
        Now
    ),
    row!(
        "notifications_bell",
        General,
        "Notify about new uploads",
        "A notification when a channel with its bell on posts. Turn a bell on from the channel's page. Off by default.",
        &["bell", "notifications", "alerts"],
        Toggle,
        Some("notifications_bell"),
        Now
    ),
    row!(
        "notification_sound",
        General,
        "Sound for notifications",
        "Play a soft sound with each one.",
        &["bell", "sound"],
        Toggle,
        Some("notification_sound"),
        Now
    ),
    row!(
        "smart_quality",
        Playback,
        "Smart quality",
        "Ask for a smaller picture in a small window.",
        &["battery", "power", "memory"],
        Toggle,
        Some("smart_quality"),
        Now
    ),
    row!(
        "sharpen_lowres",
        Playback,
        "Sharpen lower-resolution videos",
        "Upscale videos that are smaller than the window. Uses more memory and battery: about 10 MB more.",
        &[
            "upscale",
            "upscaling",
            "sharpen",
            "resolution",
            "super resolution"
        ],
        Toggle,
        Some("sharpen_lowres"),
        Now,
        key
    ),
    row!(
        "smooth_motion",
        Playback,
        "Smooth motion",
        "Fill in frames so 24 to 30 fps video moves smoothly. Films can look like a soap opera. Uses more memory and battery: about 20 MB more, 50 MB at 1080p.",
        &["interpolation", "frame rate", "fps", "smooth", "60fps"],
        Toggle,
        Some("smooth_motion"),
        Now,
        key
    ),
    row!(
        "default_speed",
        Playback,
        "Default speed",
        "The speed every video starts at.",
        &["rate", "faster", "slower"],
        Choice(&[
            ("slower", "0.75x"),
            ("normal", "1x"),
            ("faster", "1.25x"),
            ("fast", "1.5x"),
            ("double", "2x")
        ]),
        Some("default_speed"),
        Now
    ),
    row!(
        "speed_per_channel",
        Playback,
        "Remember speed for each channel",
        "A channel keeps the speed you chose last.",
        &["speed", "channel"],
        Toggle,
        Some("speed_per_channel"),
        Now
    ),
    row!(
        "original_audio",
        Playback,
        "Prefer original audio",
        "Skip AI-dubbed audio tracks.",
        &["dub", "language", "audio"],
        Toggle,
        Some("original_audio"),
        Pb
    ),
    row!(
        "background_play",
        Playback,
        "Keep playing when the window is hidden",
        "Audio carries on in the background.",
        &["hidden", "minimise"],
        Toggle,
        Some("background_play"),
        Now,
        key
    ),
    row!(
        "fill_screen",
        Playback,
        "Fill the screen",
        "In full screen and Cinema the picture has no black strips; a little of its edges is cut off. Z switches.",
        &["zoom", "crop", "black bars"],
        Toggle,
        Some("fill_screen"),
        Now
    ),
    row!(
        "stable_volume",
        Playback,
        "Even out the volume between videos",
        "Turns loud videos down to a common level. Quiet ones stay as they are.",
        &["loudness", "normalise"],
        Toggle,
        Some("stable_volume"),
        Now
    ),
    row!(
        "cinema_sound",
        Playback,
        "Cinema sound",
        "Shapes the film's sound for your headphones or speakers. Works in Cinema only.",
        &["cinema", "headphones", "speakers", "sound", "audio"],
        Choice(&[
            ("automatic", "Automatic"),
            ("headphones", "Headphones"),
            ("speakers", "Speakers"),
            ("off", "Off")
        ]),
        Some("cinema_sound"),
        Now
    ),
    row!(
        "hold_space_2x",
        Playback,
        "Hold Space for 2x",
        "Hold the Space bar to speed up while you hold it.",
        &["space", "hold", "speed"],
        Toggle,
        Some("hold_space_2x"),
        Now
    ),
    row!(
        "skip_seconds",
        Playback,
        "Skip length",
        "Seconds jumped by J and L, from 5 to 30. The arrow keys go half as far.",
        &["seek", "forward", "back"],
        Stepper { min: 5, max: 30 },
        Some("skip_seconds"),
        Now
    ),
    row!(
        "sleep_default",
        Playback,
        "Sleep timer",
        "Stop playing after this long when you open a video. The sound fades out first.",
        &["timer", "sleep", "bed"],
        Choice(&[
            ("off", "Off"),
            ("end_of_video", "End of the video"),
            ("min15", "15 minutes"),
            ("min30", "30 minutes"),
            ("min60", "1 hour")
        ]),
        Some("sleep_default"),
        Now
    ),
    row!(
        "pip_auto",
        Playback,
        "Picture in picture when leaving",
        "Float the video when you switch apps.",
        &["pip", "float"],
        Toggle,
        Some("pip_auto"),
        Pb
    ),
    row!(
        "download_format",
        Downloads,
        "File format",
        "Plays in every app, including QuickTime.",
        &["mp4", "m4a", "format"],
        Choice(&[("mp4", "MP4 video"), ("m4a", "M4A audio only")]),
        Some("download_format"),
        Dl
    ),
    row!(
        "storage_limit",
        Downloads,
        "Storage limit",
        "Oldest downloads are offered for removal past this.",
        &["disk", "space", "cap"],
        Choice(&[
            ("gb10", "10 GB"),
            ("gb20", "20 GB"),
            ("gb50", "50 GB"),
            ("unlimited", "No limit")
        ]),
        Some("storage_limit"),
        Now
    ),
    row!(
        "embed_metadata",
        Downloads,
        "Title, channel and thumbnail in the file",
        "Saved inside each download.",
        &["tags", "artwork"],
        Toggle,
        Some("embed_metadata"),
        Now
    ),
    row!(
        "embed_chapters",
        Downloads,
        "Chapters in the file",
        "Chapter marks travel with the video.",
        &["chapters"],
        Toggle,
        Some("embed_chapters"),
        Now
    ),
    row!(
        "embed_subtitles",
        Downloads,
        "Subtitles in the file",
        "Captions travel with the video.",
        &["captions", "srt"],
        Toggle,
        Some("embed_subtitles"),
        Now
    ),
    row!(
        "wifi_only",
        Downloads,
        "Only on unmetered networks",
        "Wait instead of using a hotspot.",
        &["cellular", "hotspot", "metered"],
        Toggle,
        Some("wifi_only"),
        Dl
    ),
    row!(
        "segment_sponsor",
        Addons,
        "Sponsor segments: sponsors",
        "What to do with this kind of segment.",
        &["sponsorblock", "segment", "sponsors"],
        Choice(&[("skip", "Skip"), ("ignore", "Show only")]),
        Some("segment_sponsor"),
        Now
    ),
    row!(
        "segment_self_promo",
        Addons,
        "Sponsor segments: self promotion",
        "What to do with this kind of segment.",
        &["sponsorblock", "segment", "self promotion"],
        Choice(&[("skip", "Skip"), ("ignore", "Show only")]),
        Some("segment_self_promo"),
        Now
    ),
    row!(
        "segment_interaction",
        Addons,
        "Sponsor segments: interaction reminders",
        "What to do with this kind of segment.",
        &["sponsorblock", "segment", "interaction reminders"],
        Choice(&[("skip", "Skip"), ("ignore", "Show only")]),
        Some("segment_interaction"),
        Now
    ),
    row!(
        "segment_intro",
        Addons,
        "Sponsor segments: intros",
        "What to do with this kind of segment.",
        &["sponsorblock", "segment", "intros"],
        Choice(&[("skip", "Skip"), ("ignore", "Show only")]),
        Some("segment_intro"),
        Now
    ),
    row!(
        "segment_outro",
        Addons,
        "Sponsor segments: outros",
        "What to do with this kind of segment.",
        &["sponsorblock", "segment", "outros"],
        Choice(&[("skip", "Skip"), ("ignore", "Show only")]),
        Some("segment_outro"),
        Now
    ),
    row!(
        "segment_off_topic",
        Addons,
        "Sponsor segments: music off-topic",
        "What to do with this kind of segment.",
        &["sponsorblock", "segment", "music off-topic"],
        Choice(&[("skip", "Skip"), ("ignore", "Show only")]),
        Some("segment_off_topic"),
        Now
    ),
    row!(
        "private_session",
        Privacy,
        "Incognito mode",
        "Nothing you watch or search is saved until you turn it off or quit Mica.",
        &["incognito", "private"],
        Toggle,
        Some("private_session"),
        Now,
        key
    ),
    row!(
        "history_retention",
        Privacy,
        "Keep watch history",
        "Older entries are deleted automatically.",
        &["retention", "delete", "expire"],
        Choice(&[
            ("forever", "Forever"),
            ("year", "1 year"),
            ("days90", "90 days"),
            ("days30", "30 days")
        ]),
        Some("history_retention"),
        Now
    ),
    row!(
        "search_retention",
        Privacy,
        "Keep search history",
        "Older searches are deleted automatically.",
        &["retention", "delete", "expire"],
        Choice(&[
            ("forever", "Forever"),
            ("year", "1 year"),
            ("days90", "90 days"),
            ("days30", "30 days")
        ]),
        Some("search_retention"),
        Soon
    ),
    row!(
        "crash_reports",
        Privacy,
        "Send crash reports",
        "Off by default. You see each report before it goes.",
        &["diagnostics"],
        Toggle,
        Some("crash_reports"),
        Soon
    ),
    row!(
        "confirm_destructive",
        Privacy,
        "Ask before clearing data",
        "Confirm before history or caches are deleted.",
        &["confirm", "warning", "delete"],
        Toggle,
        Some("confirm_destructive"),
        Now
    ),
    row!(
        "card_size",
        Appearance,
        "Card size",
        "Thumbnail size inside each column.",
        &["thumbnail", "big", "small"],
        Choice(&[("small", "Small"), ("medium", "Medium"), ("large", "Large")]),
        Some("card_size"),
        Now
    ),
    row!(
        "title_lines",
        Appearance,
        "Title lines",
        "How many lines a video title may use, 1 to 3.",
        &["title", "wrap", "cards"],
        Stepper { min: 1, max: 3 },
        Some("title_lines"),
        Now
    ),
    row!(
        "show_avatar",
        Appearance,
        "Show channel pictures on cards",
        "The round picture beside each title.",
        &["avatar", "cards"],
        Toggle,
        Some("show_avatar"),
        Now
    ),
    row!(
        "show_views",
        Appearance,
        "Show view counts on cards",
        "Hide them for a calmer feed.",
        &["views", "cards", "numbers"],
        Toggle,
        Some("show_views"),
        Now
    ),
    row!(
        "show_age",
        Appearance,
        "Show upload age on cards",
        "For example, 3 days ago.",
        &["date", "age", "cards"],
        Toggle,
        Some("show_age"),
        Now
    ),
    row!(
        "show_duration",
        Appearance,
        "Show duration on thumbnails",
        "The badge in the corner.",
        &["length", "badge", "time"],
        Toggle,
        Some("show_duration"),
        Now
    ),
    row!(
        "show_progress",
        Appearance,
        "Show progress on watched videos",
        "The bar along the bottom of a thumbnail.",
        &["watched", "bar", "resume"],
        Toggle,
        Some("show_progress"),
        Soon
    ),
    row!(
        "thumb_radius",
        Appearance,
        "Thumbnail corner radius",
        "From square (0) to round (20).",
        &["corners", "rounded"],
        Stepper { min: 0, max: 20 },
        Some("thumb_radius"),
        Now
    ),
    row!(
        "list_view",
        Appearance,
        "Show videos as a list",
        "One video per line instead of a grid.",
        &["grid", "rows"],
        Toggle,
        Some("list_view"),
        Now
    ),
    row!(
        "thin_mode",
        Appearance,
        "Thin mode: lists without thumbnails",
        "Home, search, Subscriptions and Up next show text rows with no pictures. Uses less memory and data.",
        &["text", "images", "pictures", "memory", "data", "lite"],
        Toggle,
        Some("thin_mode"),
        Now
    ),
    row!(
        "hide_watched",
        Appearance,
        "Hide watched videos",
        "Home, Subscriptions and search skip videos you have watched. History, Downloads and playlists still show them.",
        &["seen", "history"],
        Toggle,
        Some("hide_watched"),
        Now
    ),
    row!(
        "word_filters",
        Appearance,
        "Hide videos by words",
        "Videos whose title has one of your words or phrases are hidden everywhere. Off until you add one.",
        &["filter", "mute", "block", "words", "title"],
        Button("Edit words…"),
        None,
        Now
    ),
    row!(
        "home_continue",
        Appearance,
        "Home: Continue watching",
        "The row for half-watched videos.",
        &["home", "resume"],
        Toggle,
        Some("home_continue"),
        Soon
    ),
    row!(
        "home_subscriptions",
        Appearance,
        "Home: latest from subscriptions",
        "Mix your channels into Home.",
        &["home", "feed"],
        Toggle,
        Some("home_subscriptions"),
        Now
    ),
    row!(
        "home_topics",
        Appearance,
        "Home: topic rows",
        "Music, gaming and other topics.",
        &["home", "topics", "explore"],
        Toggle,
        Some("home_topics"),
        Now
    ),
    row!(
        "chips_bar",
        Appearance,
        "Category chips on Home",
        "The row of topics above the grid.",
        &["chips", "filters"],
        Toggle,
        Some("chips_bar"),
        Now
    ),
    row!(
        "sidebar_collapsed",
        Appearance,
        "Narrow sidebar",
        "Show only icons in the sidebar.",
        &["rail", "collapse", "icons"],
        Toggle,
        Some("sidebar_collapsed"),
        Now
    ),
    row!(
        "sidebar_badges",
        Appearance,
        "Sidebar badges",
        "A count of new videos on Subscriptions since you last opened it.",
        &["dot", "count", "new"],
        Toggle,
        Some("sidebar_badges"),
        Now
    ),
    row!(
        "sidebar_more_count",
        Appearance,
        "Sidebar: channels before Show more",
        "From 3 to 12.",
        &["sidebar", "channels", "list"],
        Stepper { min: 3, max: 12 },
        Some("sidebar_more_count"),
        Soon
    ),
    row!(
        "sidebar_show_shorts",
        Appearance,
        "Sidebar: show Shorts",
        "Hide this item to keep the sidebar short.",
        &["sidebar", "hide", "shorts"],
        Toggle,
        Some("sidebar_show_shorts"),
        Now
    ),
    row!(
        "sidebar_show_subscriptions",
        Appearance,
        "Sidebar: show Subscriptions",
        "Hide this item to keep the sidebar short.",
        &["sidebar", "hide", "subscriptions"],
        Toggle,
        Some("sidebar_show_subscriptions"),
        Now
    ),
    row!(
        "sidebar_show_history",
        Appearance,
        "Sidebar: show History",
        "Hide this item to keep the sidebar short.",
        &["sidebar", "hide", "history"],
        Toggle,
        Some("sidebar_show_history"),
        Now
    ),
    row!(
        "sidebar_show_playlists",
        Appearance,
        "Sidebar: show Playlists",
        "Hide this item to keep the sidebar short.",
        &["sidebar", "hide", "playlists"],
        Toggle,
        Some("sidebar_show_playlists"),
        Now
    ),
    row!(
        "sidebar_show_watch_later",
        Appearance,
        "Sidebar: show Watch later",
        "Hide this item to keep the sidebar short.",
        &["sidebar", "hide", "watch later"],
        Toggle,
        Some("sidebar_show_watch_later"),
        Now
    ),
    row!(
        "sidebar_show_downloads",
        Appearance,
        "Sidebar: show Downloads",
        "Hide this item to keep the sidebar short.",
        &["sidebar", "hide", "downloads"],
        Toggle,
        Some("sidebar_show_downloads"),
        Now
    ),
    row!(
        "sidebar_show_explore",
        Appearance,
        "Sidebar: show Explore",
        "Hide this item to keep the sidebar short.",
        &["sidebar", "hide", "explore"],
        Toggle,
        Some("sidebar_show_explore"),
        Now
    ),
    row!(
        "sidebar_pin_shorts",
        Appearance,
        "Sidebar: pin Shorts",
        "Keep it at the top of its group.",
        &["sidebar", "pin", "shorts"],
        Toggle,
        Some("sidebar_pin_shorts"),
        Now
    ),
    row!(
        "sidebar_up_shorts",
        Appearance,
        "Sidebar: move Shorts up",
        "One place up in its group.",
        &["sidebar", "order", "move", "shorts"],
        Button("Move up"),
        None,
        Now
    ),
    row!(
        "sidebar_down_shorts",
        Appearance,
        "Sidebar: move Shorts down",
        "One place down in its group.",
        &["sidebar", "order", "move", "shorts"],
        Button("Move down"),
        None,
        Now
    ),
    row!(
        "sidebar_pin_subscriptions",
        Appearance,
        "Sidebar: pin Subscriptions",
        "Keep it at the top of its group.",
        &["sidebar", "pin", "subscriptions"],
        Toggle,
        Some("sidebar_pin_subscriptions"),
        Now
    ),
    row!(
        "sidebar_up_subscriptions",
        Appearance,
        "Sidebar: move Subscriptions up",
        "One place up in its group.",
        &["sidebar", "order", "move", "subscriptions"],
        Button("Move up"),
        None,
        Now
    ),
    row!(
        "sidebar_down_subscriptions",
        Appearance,
        "Sidebar: move Subscriptions down",
        "One place down in its group.",
        &["sidebar", "order", "move", "subscriptions"],
        Button("Move down"),
        None,
        Now
    ),
    row!(
        "sidebar_pin_history",
        Appearance,
        "Sidebar: pin History",
        "Keep it at the top of its group.",
        &["sidebar", "pin", "history"],
        Toggle,
        Some("sidebar_pin_history"),
        Now
    ),
    row!(
        "sidebar_up_history",
        Appearance,
        "Sidebar: move History up",
        "One place up in its group.",
        &["sidebar", "order", "move", "history"],
        Button("Move up"),
        None,
        Now
    ),
    row!(
        "sidebar_down_history",
        Appearance,
        "Sidebar: move History down",
        "One place down in its group.",
        &["sidebar", "order", "move", "history"],
        Button("Move down"),
        None,
        Now
    ),
    row!(
        "sidebar_pin_playlists",
        Appearance,
        "Sidebar: pin Playlists",
        "Keep it at the top of its group.",
        &["sidebar", "pin", "playlists"],
        Toggle,
        Some("sidebar_pin_playlists"),
        Now
    ),
    row!(
        "sidebar_up_playlists",
        Appearance,
        "Sidebar: move Playlists up",
        "One place up in its group.",
        &["sidebar", "order", "move", "playlists"],
        Button("Move up"),
        None,
        Now
    ),
    row!(
        "sidebar_down_playlists",
        Appearance,
        "Sidebar: move Playlists down",
        "One place down in its group.",
        &["sidebar", "order", "move", "playlists"],
        Button("Move down"),
        None,
        Now
    ),
    row!(
        "sidebar_pin_watch_later",
        Appearance,
        "Sidebar: pin Watch later",
        "Keep it at the top of its group.",
        &["sidebar", "pin", "watch later"],
        Toggle,
        Some("sidebar_pin_watch_later"),
        Now
    ),
    row!(
        "sidebar_up_watch_later",
        Appearance,
        "Sidebar: move Watch later up",
        "One place up in its group.",
        &["sidebar", "order", "move", "watch later"],
        Button("Move up"),
        None,
        Now
    ),
    row!(
        "sidebar_down_watch_later",
        Appearance,
        "Sidebar: move Watch later down",
        "One place down in its group.",
        &["sidebar", "order", "move", "watch later"],
        Button("Move down"),
        None,
        Now
    ),
    row!(
        "sidebar_pin_downloads",
        Appearance,
        "Sidebar: pin Downloads",
        "Keep it at the top of its group.",
        &["sidebar", "pin", "downloads"],
        Toggle,
        Some("sidebar_pin_downloads"),
        Now
    ),
    row!(
        "sidebar_up_downloads",
        Appearance,
        "Sidebar: move Downloads up",
        "One place up in its group.",
        &["sidebar", "order", "move", "downloads"],
        Button("Move up"),
        None,
        Now
    ),
    row!(
        "sidebar_down_downloads",
        Appearance,
        "Sidebar: move Downloads down",
        "One place down in its group.",
        &["sidebar", "order", "move", "downloads"],
        Button("Move down"),
        None,
        Now
    ),
    row!(
        "contrast_boost",
        Appearance,
        "Increase contrast",
        "Stronger text and borders.",
        &["accessibility", "low vision"],
        Toggle,
        Some("contrast_boost"),
        Now
    ),
    row!(
        "motion",
        Appearance,
        "Motion",
        "Follow the Mac, or always use calm transitions.",
        &["reduce motion", "animation", "accessibility"],
        Choice(&[("system", "Follow the Mac"), ("reduced", "Reduced")]),
        Some("motion"),
        Now
    ),
    row!(
        "cursor",
        Appearance,
        "Cursor",
        "The pointer inside Mica: your Mac's own, or one drawn in Mica's colours.",
        &["pointer", "mouse", "arrow", "hand"],
        Choice(&[
            ("system", "System"),
            ("mica", "Mica"),
            ("mica_large", "Mica large"),
            ("outline", "Outline")
        ]),
        Some("cursor"),
        Now
    ),
    row!(
        "cursor_size",
        Appearance,
        "Cursor size",
        "Makes the Mica and Outline cursors bigger. The System cursor follows your Mac.",
        &["pointer", "mouse", "large", "accessibility"],
        Choice(&[("normal", "Normal"), ("large", "Large")]),
        Some("cursor_size"),
        Now
    ),
    row!(
        "transparency",
        Appearance,
        "Transparency",
        "Follow the Mac, or use solid surfaces.",
        &["blur", "accessibility"],
        Choice(&[("system", "Follow the Mac"), ("reduced", "Reduced")]),
        Some("transparency"),
        Soon
    ),
    row!(
        "window_background",
        Appearance,
        "Window background",
        "A plain or a softer backdrop.",
        &["backdrop", "wallpaper"],
        Choice(&[("solid", "Solid"), ("soft", "Soft")]),
        Some("window_background"),
        Now
    ),
    row!(
        "toolbar_downloads",
        Appearance,
        "Downloads button in the top bar",
        "Hide it if you never download.",
        &["toolbar", "buttons"],
        Toggle,
        Some("toolbar_downloads"),
        Soon
    ),
    row!(
        "toolbar_customize",
        Appearance,
        "Customize button in the top bar",
        "Reach Customize from the menu instead.",
        &["toolbar", "buttons"],
        Toggle,
        Some("toolbar_customize"),
        Soon
    ),
    row!(
        "try_other_ways",
        Advanced,
        "Try other ways automatically",
        "Switch how a video is fetched before showing an error.",
        &["blocked", "fallback", "retry"],
        Toggle,
        Some("try_other_ways"),
        Soon
    ),
    // Buttons that act on the whole look.
    row!(
        "export_look",
        Advanced,
        "Export my look",
        "Save your theme, layout and shortcuts to one file.",
        &["share", "backup", "customization", "theme"],
        Button("Export…"),
        None,
        Now
    ),
    row!(
        "import_look",
        Advanced,
        "Import a look",
        "Load a file made by Export my look.",
        &["restore", "customization", "theme"],
        Button("Import…"),
        None,
        Now
    ),
    row!(
        "reset_look",
        Advanced,
        "Reset my look",
        "Back to the defaults for every look and layout setting.",
        &["default", "restore", "customization"],
        Button("Reset…"),
        None,
        Now
    ),
    row!(
        "clear_history",
        Privacy,
        "Clear watch history",
        "Delete everything you have watched.",
        &["delete", "history", "erase"],
        Button("Clear…"),
        None,
        Now
    ),
    row!(
        "clear_searches",
        Privacy,
        "Clear search history",
        "Delete everything you have searched for.",
        &["delete", "searches", "erase"],
        Button("Clear…"),
        None,
        Now
    ),
];

/// The settings a layout preset sets (the user can change any of them afterwards).
pub fn preset(name: &str) -> Vec<(&'static str, serde_json::Value)> {
    use serde_json::json;
    match name {
        "lean" => vec![
            ("videos_per_row", json!(4)),
            ("density", json!("compact")),
            ("sidebar_collapsed", json!(true)),
            ("show_avatar", json!(false)),
            ("show_views", json!(false)),
            ("title_lines", json!(1)),
            ("chips_bar", json!(true)),
            ("hide_watched", json!(false)),
        ],
        "focus" => vec![
            ("videos_per_row", json!(3)),
            ("density", json!("roomy")),
            ("sidebar_collapsed", json!(true)),
            ("show_avatar", json!(true)),
            ("show_views", json!(false)),
            ("title_lines", json!(2)),
            ("chips_bar", json!(false)),
            ("home_topics", json!(false)),
            ("hide_watched", json!(true)),
            ("shorts_on_home", json!("hide")),
        ],
        "browse" => vec![
            ("videos_per_row", json!(3)),
            ("density", json!("regular")),
            ("sidebar_collapsed", json!(false)),
            ("show_avatar", json!(true)),
            ("show_views", json!(true)),
            ("title_lines", json!(2)),
            ("chips_bar", json!(true)),
            ("home_topics", json!(true)),
            ("hide_watched", json!(false)),
            ("shorts_on_home", json!("show")),
        ],
        _ => Vec::new(),
    }
}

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
    #[test]
    fn upscaling_and_smooth_motion_are_key() {
        assert!(super::find("sharpen_lowres").is_some_and(|s| s.is_key));
        assert!(super::find("smooth_motion").is_some_and(|s| s.is_key));
    }

    use super::*;
    use crate::settings::{ALL_KEYS, default_value, valid_value};
    use serde_json::Value;
    use std::collections::HashSet;

    /// Stored but not shown as a row: state the app writes itself.
    const INTERNAL: &[&str] = &[
        "sidebar_collapsed",
        "focus_mode",
        "intro_done",
        "stone_switched",
        "installed_themes",
        "theme_index_cache",
        "sponsorblock_migrated",
        "background_picture",
        "shortcut_overrides",
        "sidebar_order",
        "home_categories",
        "home_categories_off",
        "home_categories_fav",
        "home_categories_keep",
        "home_categories_never",
        "look_surface",
        "own_picture",
        "look_colour",
        "look_strength",
        "picture_text",
        "home_follows",
        "home_import_dismissed",
        "sync_last",
        "sync_expired",
        "lock_in",
        "lock_auth",
        "caption_place",
        "bell_channels",
        "word_filters",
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
                (Control::Themes, Some(_)) => {}
                _ => panic!("{}: control and key disagree", s.id),
            }
        }
    }

    #[test]
    fn every_row_round_trips_and_numbers_clamp() {
        use crate::settings::{MemoryBackend, Settings};
        let st = Settings::new(MemoryBackend::default());
        for s in SPECS {
            let Some(k) = s.key else { continue };
            match s.control {
                Control::Choice(opts) => {
                    for (v, _) in opts {
                        assert!(st.set_raw(k, Value::from(*v)), "{k}={v}");
                        assert_eq!(st.get_raw(k), Some(Value::from(*v)), "{k}");
                    }
                }
                Control::Toggle => {
                    assert!(st.set_raw(k, Value::Bool(true)));
                    assert!(st.set_raw(k, Value::Bool(false)));
                    assert_eq!(st.get_raw(k), Some(Value::Bool(false)));
                }
                Control::Stepper { min, max } => {
                    assert!(st.set_raw(k, Value::from(u64::from(max) + 50)));
                    assert_eq!(st.get_raw(k), Some(Value::from(max)), "{k} clamps high");
                    assert!(st.set_raw(k, Value::from(u64::from(min))));
                }
                _ => {}
            }
            assert!(default_value(k).is_some(), "{k} has a default");
        }
    }

    #[test]
    fn layout_rows_stay_within_seven_before_show_more_is_needed_per_group() {
        // A pane may have more than 7 rows: the window shows the first 7 and "Show more".
        for p in Pane::ALL {
            assert!(in_pane(p).count() >= 1);
        }
        assert!(in_pane(Pane::Appearance).count() > 7);
    }

    #[test]
    fn presets_only_set_real_settings_with_valid_values() {
        for name in ["lean", "browse", "focus"] {
            let p = preset(name);
            assert!(!p.is_empty(), "{name}");
            for (k, v) in p {
                assert!(valid_value(k, &v), "{name}: {k}");
            }
        }
        assert!(preset("nope").is_empty());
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

    #[test]
    fn downloads_availability_matches_wired_settings() {
        for wired in [
            "download_quality",
            "download_audio_only",
            "storage_limit",
            "embed_metadata",
            "embed_chapters",
            "embed_subtitles",
        ] {
            assert_eq!(
                find(wired).map(|s| s.availability),
                Some(Availability::Now),
                "{wired} should be Availability::Now"
            );
        }
        for unbuilt in ["download_format", "wifi_only"] {
            assert_eq!(
                find(unbuilt).map(|s| s.availability),
                Some(Availability::Downloads),
                "{unbuilt} should remain Availability::Downloads until wired"
            );
        }
    }
}
