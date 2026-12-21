//! Library screens from the store (Subscriptions, History, Watch later, Playlists and a
//! playlist), the Downloads empty state, Help, and the sidebar memory meter
//! (docs/ui-build-1.md, plan §4 screens table).

use mica_store::{HistoryRow, PlaylistRow, VideoRow, WATCH_LATER};
use mica_yt::feed::VideoItem;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::*;
use objc2_foundation::{NSObject, NSObjectProtocol, NSPoint, NSSize, NSString, ns_string};

use crate::state;
use crate::theme::*;
use crate::ui::{
    Delegate, Route, attributed, flip, label, pill_button, rect, text_button, wrapping,
};

/// What the grid shows; playlist cards open a playlist, everything else a video.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum GridKind {
    #[default]
    Videos,
    Playlists,
    /// 9:16 cards, five across (DESIGN.md "Shorts row").
    Shorts,
}

pub(crate) fn item_from_row(v: &VideoRow) -> VideoItem {
    VideoItem {
        id: v.id.clone(),
        title: v.title.clone(),
        channel: v.channel_title.clone().unwrap_or_default(),
        channel_id: v.channel_id.clone(),
        length: v.duration_s.map(clock),
        views: v.views.clone(),
        short: v.is_short,
        ..Default::default()
    }
}

/// A stored page's card back as an item, and the other way for storing.
pub(crate) fn item_from_page(p: mica_store::PageItem) -> VideoItem {
    VideoItem {
        id: p.id,
        title: p.title,
        channel: p.channel,
        channel_id: p.channel_id,
        avatar: p.avatar,
        length: p.length,
        views: p.views,
        published: p.published,
        thumbnail: p.thumbnail,
        live: p.live,
        short: p.short,
    }
}

/// YouTube's topic chips from the account import, kept as a stored page for Home's subjects.
pub(crate) fn topics_page(topics: &[String]) -> Vec<mica_store::PageItem> {
    topics
        .iter()
        .enumerate()
        .map(|(i, t)| mica_store::PageItem {
            id: format!("topic{i}"),
            title: t.clone(),
            ..Default::default()
        })
        .collect()
}

pub(crate) fn page_from_item(v: &VideoItem) -> mica_store::PageItem {
    mica_store::PageItem {
        id: v.id.clone(),
        title: v.title.clone(),
        channel: v.channel.clone(),
        channel_id: v.channel_id.clone(),
        avatar: v.avatar.clone(),
        length: v.length.clone(),
        views: v.views.clone(),
        published: v.published.clone(),
        thumbnail: v.thumbnail.clone(),
        live: v.live,
        short: v.short,
    }
}

pub(crate) fn item_from_history(h: &HistoryRow) -> VideoItem {
    VideoItem {
        id: h.video_id.clone(),
        title: h.title.clone(),
        channel: h.channel.clone(),
        published: Some(watched_ago(h.watched_at, now_ms())),
        ..Default::default()
    }
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}

/// "Watched 3 days ago" from milliseconds since 1970.
fn watched_ago(at: i64, now: i64) -> String {
    let mins = (now - at).max(0) / 60_000;
    let (n, unit) = match mins {
        0 => return "Watched just now".into(),
        1..60 => (mins, "minute"),
        60..1440 => (mins / 60, "hour"),
        _ => (mins / 1440, "day"),
    };
    format!("Watched {n} {unit}{} ago", if n == 1 { "" } else { "s" })
}

fn clock(s: i64) -> String {
    let (h, m, s) = (s / 3600, s / 60 % 60, s % 60);
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

fn fmt_bytes(b: u64) -> String {
    const KB: u64 = 1024;
    const MB: u64 = 1024 * KB;
    const GB: u64 = 1024 * MB;
    if b >= GB {
        format!("{:.1} GB", b as f64 / GB as f64)
    } else if b >= MB {
        format!("{} MB", b / MB)
    } else if b >= KB {
        format!("{} KB", b / KB)
    } else {
        format!("{b} B")
    }
}

fn short_title(title: &str) -> String {
    const MAX_CHARS: usize = 42;
    let mut chars = title.chars();
    let head: String = chars.by_ref().take(MAX_CHARS).collect();
    if chars.next().is_some() {
        format!("{head}…")
    } else {
        head
    }
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "MicaDownloadsTarget"]
    struct DownloadsTarget;

    unsafe impl NSObjectProtocol for DownloadsTarget {}

    impl DownloadsTarget {
        #[unsafe(method(manageDownloads:))]
        fn manage_downloads(&self, sender: Option<&NSButton>) {
            crate::guard(|| {
                let Some(b) = sender else { return };
                crate::with_app(|d| d.downloads_menu(b));
            });
        }
    }
);

thread_local! {
    static DL_TARGET: std::cell::RefCell<Option<Retained<DownloadsTarget>>> =
        const { std::cell::RefCell::new(None) };
}

fn downloads_target(mtm: MainThreadMarker) -> Retained<DownloadsTarget> {
    DL_TARGET.with_borrow_mut(|slot| {
        slot.get_or_insert_with(|| {
            let obj = DownloadsTarget::alloc(mtm);
            // SAFETY: `init` on a freshly allocated NSObject subclass.
            unsafe { msg_send![obj, init] }
        })
        .clone()
    })
}

const TITLE_Y: f64 = 58.0;
const TITLE_H: f64 = 44.0;
const ROW_Y: f64 = 106.0;
const TABS_Y: f64 = 112.0;
const CHIP_TAB_H: f64 = 38.0;
const AVATAR: f64 = 72.0;
const CHANNEL_CELL: f64 = 92.0;
const CHANNEL_ROW_H: f64 = 104.0;

/// Pages with a title row (and tabs or a row of channels) above their grid.
pub(crate) fn has_head(side_index: usize) -> bool {
    let n = crate::ui::SIDE[side_index];
    n == "Subscriptions" || crate::ui::LIBRARY_TABS.contains(&n)
}

fn tag_of(v: &NSView, id: &str) -> bool {
    v.identifier().is_some_and(|i| i.to_string() == id)
}

fn tagged(head: &NSView, id: &str) -> Option<Retained<NSView>> {
    head.subviews().iter().find(|v| tag_of(v, id))
}

fn identify(v: &NSView, id: &str) {
    v.setIdentifier(Some(&NSString::from_str(id)));
}

/// A file chosen in an open panel, or `None` if the user cancelled.
pub(crate) fn choose_import_file(mtm: objc2::MainThreadMarker) -> Option<std::path::PathBuf> {
    let p = NSOpenPanel::openPanel(mtm);
    p.setCanChooseFiles(true);
    p.setCanChooseDirectories(false);
    p.setAllowsMultipleSelection(false);
    p.setMessage(Some(&NSString::from_str(
        "Choose a Google Takeout file (subscriptions.csv, watch-history.json/.html, search-history.json) or an OPML file.",
    )));
    if crate::settings::profiles_card::run_panel(&p) != NSModalResponseOK {
        return None;
    }
    p.URL()?
        .path()
        .map(|s| std::path::PathBuf::from(s.to_string()))
}

/// Ask before writing a detected Takeout/OPML file (subscriptions, watch history or searches).
pub(crate) fn confirm_detected_import(
    mtm: objc2::MainThreadMarker,
    detected: &mica_store::import::DetectedImport,
) -> bool {
    use mica_store::import::DetectedImport;
    let (heading, summary, ok) = match detected {
        DetectedImport::Subscriptions(plan) => {
            let n = plan.channels.len();
            let mut parts = vec![format!("{n} channel{}", if n == 1 { "" } else { "s" })];
            if plan.skipped > 0 {
                parts.push(format!("{} skipped", plan.skipped));
            }
            if plan.duplicates > 0 {
                parts.push(format!("{} listed twice", plan.duplicates));
            }
            ("Import these subscriptions?", parts.join(", "), n > 0)
        }
        DetectedImport::History(plan) => {
            let n = plan.entries.len();
            let mut parts = vec![format!(
                "{n} watched video{}",
                if n == 1 { "" } else { "s" }
            )];
            if plan.skipped > 0 {
                parts.push(format!("{} skipped", plan.skipped));
            }
            if plan.duplicates > 0 {
                parts.push(format!("{} duplicates", plan.duplicates));
            }
            ("Import this watch history?", parts.join(", "), n > 0)
        }
        DetectedImport::Searches(plan) => {
            let n = plan.queries.len();
            let mut parts = vec![format!("{n} search{}", if n == 1 { "" } else { "es" })];
            if plan.skipped > 0 {
                parts.push(format!("{} skipped", plan.skipped));
            }
            if plan.duplicates > 0 {
                parts.push(format!("{} duplicates", plan.duplicates));
            }
            ("Import this search history?", parts.join(", "), n > 0)
        }
    };
    if !ok {
        return false;
    }
    let a = NSAlert::new(mtm);
    a.setMessageText(&NSString::from_str(heading));
    a.setInformativeText(&NSString::from_str(&summary));
    a.addButtonWithTitle(&NSString::from_str("Import"));
    a.addButtonWithTitle(&NSString::from_str("Cancel"));
    crate::settings::profiles_card::run_alert(&a) == NSAlertFirstButtonReturn
}

/// One plain sentence in a sheet-less alert.
pub(crate) fn tell(mtm: objc2::MainThreadMarker, title: &str, text: &str) {
    let a = NSAlert::new(mtm);
    a.setMessageText(&NSString::from_str(title));
    a.setInformativeText(&NSString::from_str(text));
    crate::settings::profiles_card::run_alert(&a);
}

/// Ask before clearing history; it cannot be undone.
pub(crate) fn confirm_clear_history(mtm: objc2::MainThreadMarker) -> bool {
    let a = NSAlert::new(mtm);
    a.setMessageText(&NSString::from_str("Clear all watch history?"));
    a.setInformativeText(&NSString::from_str(
        "This removes every video from History on this Mac. It can't be undone.",
    ));
    a.addButtonWithTitle(&NSString::from_str("Clear history"));
    a.addButtonWithTitle(&NSString::from_str("Cancel"));
    crate::settings::profiles_card::run_alert(&a) == NSAlertFirstButtonReturn
}

impl Delegate {
    /// Whether this route has a title row above its grid.
    pub(crate) fn page_head(&self, r: &Route) -> bool {
        match r {
            Route::Page(i) => has_head(*i),
            Route::Search(_) | Route::Playlist(_) => true,
            _ => false,
        }
    }

    pub(crate) fn page_head_height(&self, r: &Route) -> f64 {
        match r {
            Route::Page(i) if crate::ui::SIDE[*i] == "Subscriptions" => ROW_Y + CHANNEL_ROW_H + 8.0,
            Route::Page(_) => TABS_Y + CHIP_TAB_H + 18.0,
            Route::Search(_) if !self.ivars().search_channels.borrow().is_empty() => {
                ROW_Y + CHANNEL_ROW_H + 8.0
            }
            _ => TITLE_Y + TITLE_H + 12.0,
        }
    }

    /// The title row, tabs and channel row follow the width.
    pub(crate) fn layout_page_head(&self, cw: f64) {
        let head = self.views().head.clone();
        let inner = cw - 2.0 * PAD;
        let mut right = cw - PAD;
        for id in [
            "action", "action2", "action3", "chip0", "chip1", "chip2", "chip3",
        ] {
            if let Some(b) = tagged(&head, id) {
                let w = b.frame().size.width;
                b.setFrame(rect(right - w, TITLE_Y + 4.0, w, 36.0));
                right -= w + 8.0;
            }
        }
        if let Some(t) = tagged(&head, "title") {
            let room = if right < cw - PAD {
                right - PAD
            } else {
                inner - 240.0
            };
            t.setFrame(rect(PAD, TITLE_Y, room.max(120.0), TITLE_H));
        }
        // History's controls share the row with the tabs, right-aligned.
        right = cw - PAD;
        for (id, fixed) in [
            ("hctl-clear", 0.0),
            ("hctl-pause", 0.0),
            ("hctl-search", 220.0),
        ] {
            if let Some(b) = tagged(&head, id) {
                let w = if fixed > 0.0 {
                    fixed
                } else {
                    b.downcast_ref::<NSButton>()
                        .map_or(80.0, |b| b.attributedTitle().size().width.ceil() + 32.0)
                };
                let h = if fixed > 0.0 { 28.0 } else { 36.0 };
                b.setFrame(rect(right - w, TABS_Y + (CHIP_TAB_H - h) / 2.0, w, h));
                right -= w + 8.0;
            }
        }
        if let Some(r) = tagged(&head, "channels") {
            r.setFrame(rect(0.0, ROW_Y, cw, CHANNEL_ROW_H));
        }
    }

    fn page_title(&self, title: &str) {
        let head = self.views().head.clone();
        crate::channel::clear_head(&head);
        let t = label(self.mtm(), title, 34.0, true, pal().ink);
        identify(&t, "title");
        t.setAccessibilityLabel(Some(&NSString::from_str(title)));
        head.addSubview(&t);
        self.layout_page_head(head.frame().size.width);
    }

    /// Library: the title and the tabs, the open one in white.
    fn library_head(&self, current: &str) {
        let mtm = self.mtm();
        self.page_title("Library");
        let head = self.views().head.clone();
        let tabs = flip(mtm, None, 0.0);
        identify(&tabs, "tabs");
        // SAFETY: framework constants, only read.
        tabs.setAccessibilityRole(Some(unsafe { NSAccessibilityRadioGroupRole }));
        tabs.setAccessibilityLabel(Some(ns_string!("Library")));
        let mut x = 0.0;
        for (i, name) in crate::ui::LIBRARY_TABS.iter().enumerate() {
            let on = *name == current;
            let b = text_button(mtm, name, self.target(), sel!(libraryTab:));
            b.setTag(i as isize);
            let (fg, bg) = if on {
                (pal().bg, pal().ink)
            } else {
                (pal().ink, pal().soft)
            };
            b.setAttributedTitle(&attributed(name, 14.0, on, fg));
            b.setWantsLayer(true);
            if let Some(l) = b.layer() {
                l.setCornerRadius(13.0);
                l.setBackgroundColor(Some(&color(bg).CGColor()));
            }
            // SAFETY: framework constants, only read.
            b.setAccessibilityRole(Some(unsafe { NSAccessibilityRadioButtonRole }));
            b.setAccessibilityLabel(Some(&NSString::from_str(name)));
            b.setAccessibilitySelected(on);
            let w = b.attributedTitle().size().width.ceil() + 32.0;
            b.setFrame(rect(x, 0.0, w, CHIP_TAB_H));
            tabs.addSubview(&b);
            x += w + 8.0;
        }
        tabs.setFrame(rect(PAD, TABS_Y, x, CHIP_TAB_H));
        head.addSubview(&tabs);
        self.layout_page_head(head.frame().size.width);
    }

    /// A button at the right of the title row, `slot` counting from the right.
    fn head_action(&self, title: &str, sel: objc2::runtime::Sel, slot: &str, primary: bool) {
        let b = pill_button(self.mtm(), title, self.target(), sel, primary);
        identify(&b, slot);
        b.setFrameSize(NSSize::new(
            b.attributedTitle().size().width.ceil() + 32.0,
            36.0,
        ));
        self.views().head.addSubview(&b);
    }

    /// A playlist of the person's: its name, and play, rename and delete.
    fn playlist_head(&self, id: &str) {
        let name = if id == WATCH_LATER {
            "Watch later".to_owned()
        } else {
            crate::playlists::title_of(id).unwrap_or_else(|| "Playlist".into())
        };
        self.page_title(&name);
        self.head_action("Play all", sel!(playlistPlay:), "action3", true);
        if id != WATCH_LATER {
            self.head_action("Rename", sel!(playlistRename:), "action2", false);
            self.head_action("Delete", sel!(playlistDelete:), "action", false);
        }
        self.layout_page_head(self.views().head.frame().size.width);
    }

    /// Subscriptions: the title, the import buttons and the row of channel pictures.
    pub(crate) fn subscriptions_head(&self) {
        self.page_title("Subscriptions");
        self.head_action(
            "Import from Google",
            sel!(importGoogleAccount:),
            "action2",
            true,
        );
        let import = pill_button(
            self.mtm(),
            "Import file",
            self.target(),
            sel!(importSubscriptions:),
            false,
        );
        import.setToolTip(Some(&NSString::from_str(
            "Import subscriptions.csv, watch-history.json/.html, search-history.json or OPML",
        )));
        identify(&import, "action");
        import.setFrameSize(NSSize::new(
            import.attributedTitle().size().width.ceil() + 32.0,
            36.0,
        ));
        self.views().head.addSubview(&import);
        self.layout_page_head(self.views().head.frame().size.width);
        let generation = self.ivars().generation.get();
        state::with_store(
            |s| s.subscriptions(),
            move |d, subs| {
                if generation != d.ivars().generation.get() {
                    return;
                }
                let chans: Vec<(String, String, Option<String>)> = subs
                    .unwrap_or_default()
                    .into_iter()
                    .map(|c| (c.id, c.title, c.avatar_url))
                    .collect();
                d.channel_row(&chans);
            },
        );
    }

    /// Search results: the query as the title, matching channels above the videos.
    fn search_head(&self, q: &str) {
        self.page_title(q);
        self.head_action("Filters", sel!(searchFilters:), "action", false);
        for (i, (name, _)) in crate::searchfilter::chips(crate::searchfilter::options_for(q))
            .into_iter()
            .enumerate()
        {
            let b = pill_button(
                self.mtm(),
                &format!("{name}  ×"),
                self.target(),
                sel!(searchChip:),
                false,
            );
            b.setTag(i as isize);
            identify(&b, &format!("chip{i}"));
            b.setAccessibilityLabel(Some(&NSString::from_str(&format!("Remove filter {name}"))));
            b.setFrameSize(NSSize::new(
                b.attributedTitle().size().width.ceil() + 32.0,
                36.0,
            ));
            self.views().head.addSubview(&b);
        }
        self.layout_page_head(self.views().head.frame().size.width);
        let chans: Vec<_> = self
            .ivars()
            .search_channels
            .borrow()
            .iter()
            .map(|c| (c.id.clone(), c.title.clone(), c.avatar.clone()))
            .collect();
        if !chans.is_empty() {
            self.channel_row(&chans);
        }
    }

    /// Channels found by the search on screen; the head grows to hold their row.
    pub(crate) fn set_search_channels(
        &self,
        generation: u64,
        channels: Vec<mica_yt::feed::ChannelItem>,
    ) {
        if generation != self.ivars().generation.get() {
            return;
        }
        *self.ivars().search_channels.borrow_mut() = channels;
        let r = self.ivars().route.borrow().clone();
        if let Route::Search(q) = r {
            self.search_head(&q);
            self.relayout();
        }
    }

    /// A sideways row of 72 pt channel pictures with their names; each opens the channel.
    /// The right-click menu of a channel in Subscriptions: its bell.
    fn bell_menu(&self, channel_id: &str) -> Retained<NSMenu> {
        let mtm = self.mtm();
        let menu = NSMenu::new(mtm);
        let item = unsafe {
            menu.addItemWithTitle_action_keyEquivalent(
                ns_string!("Notify about new uploads"),
                Some(sel!(toggleBell:)),
                ns_string!(""),
            )
        };
        unsafe { item.setTarget(self.target()) };
        // SAFETY: a string is a fine represented object.
        unsafe { item.setRepresentedObject(Some(&NSString::from_str(channel_id))) };
        if crate::notify::is_belled(channel_id) {
            item.setState(NSControlStateValueOn);
        }
        menu
    }

    fn channel_row(&self, chans: &[(String, String, Option<String>)]) {
        if chans.is_empty() {
            return;
        }
        let mtm = self.mtm();
        let subscriptions = matches!(&*self.ivars().route.borrow(), Route::Page(i) if crate::ui::SIDE[*i] == "Subscriptions");
        let head = self.views().head.clone();
        if let Some(old) = tagged(&head, "channels") {
            old.removeFromSuperview();
        }
        let scroll = NSScrollView::new(mtm);
        identify(&scroll, "channels");
        scroll.setDrawsBackground(false);
        scroll.setHasHorizontalScroller(false);
        scroll.setHasVerticalScroller(false);
        scroll.setAccessibilityLabel(Some(ns_string!("Channels")));
        let doc = flip(mtm, None, 0.0);
        for (i, (id, title, avatar)) in chans.iter().enumerate() {
            let x = PAD + i as f64 * (CHANNEL_CELL + 10.0);
            let pic = flip(mtm, Some(crate::ui::avatar_hue(title)), 24.0);
            pic.setFrame(rect(x + (CHANNEL_CELL - AVATAR) / 2.0, 6.0, AVATAR, AVATAR));
            match avatar {
                Some(url) if !crate::ui::thin() => self.image_into(&pic, url, url, 160),
                _ => {
                    let initial = title.chars().next().map(String::from).unwrap_or_default();
                    let l = label(mtm, &initial, 28.0, true, pal().ink);
                    l.setAlignment(NSTextAlignment::Center);
                    l.setFrame(rect(0.0, 16.0, AVATAR, 36.0));
                    pic.addSubview(&l);
                }
            }
            let name = label(mtm, title, 12.5, false, pal().ink);
            name.setAlignment(NSTextAlignment::Center);
            name.setFrame(rect(x, 6.0 + AVATAR + 9.0, CHANNEL_CELL, 18.0));
            let hit = text_button(mtm, "", self.target(), sel!(openWatchTarget:));
            hit.setTransparent(true);
            hit.setIdentifier(Some(&NSString::from_str(&format!("channel:{id}"))));
            hit.setAccessibilityLabel(Some(&NSString::from_str(title)));
            hit.setFrame(rect(x, 0.0, CHANNEL_CELL, CHANNEL_ROW_H));
            if subscriptions {
                // SAFETY: a plain menu on a main-thread view.
                unsafe { hit.setMenu(Some(&self.bell_menu(id))) };
            }
            for v in [&*pic as &NSView, &name, &hit] {
                doc.addSubview(v);
            }
        }
        let total = PAD * 2.0 + chans.len() as f64 * (CHANNEL_CELL + 10.0);
        doc.setFrame(rect(0.0, 0.0, total, CHANNEL_ROW_H));
        scroll.setDocumentView(Some(&doc));
        head.addSubview(&scroll);
        self.layout_page_head(head.frame().size.width);
    }

    /// The head for the screen being opened (Library tab, Subscriptions or search).
    pub(crate) fn fill_head_for(&self, r: &Route) {
        match r {
            Route::Page(i) => {
                let n = crate::ui::SIDE[*i];
                if n == "Subscriptions" {
                    self.subscriptions_head();
                } else if crate::ui::LIBRARY_TABS.contains(&n) {
                    self.library_head(n);
                }
            }
            Route::Search(q) => self.search_head(q),
            Route::Playlist(id) => self.playlist_head(id),
            _ => {}
        }
    }

    /// Search: videos and channels from one request.
    pub(crate) fn load_search(&self, q: String) {
        if q.trim().is_empty() {
            self.show_status("Type to search YouTube.", false);
            return;
        }
        let generation = self.ivars().generation.get();
        self.fill_head_for(&Route::Search(q.clone()));
        self.show_status("Loading videos…", false);
        let opts = crate::searchfilter::options_for(&q);
        crate::runtime().spawn(async move {
            let r = crate::data::search_with(&q, opts.params().as_deref()).await;
            crate::on_main(move |d| match r {
                Ok(mut f) => {
                    if generation != d.ivars().generation.get() {
                        return;
                    }
                    #[cfg(feature = "test-hooks")]
                    eprintln!(
                        "mica: search {q:?} params={:?}: {} videos, {} channels, {} playlists",
                        opts.params(),
                        f.videos.len(),
                        f.channels.len(),
                        f.playlists.len()
                    );
                    #[cfg(feature = "test-hooks")]
                    eprintln!(
                        "mica: search sample {:?}",
                        f.videos
                            .iter()
                            .chain(&f.playlists)
                            .take(30)
                            .map(|v| (&v.id, &v.length, &v.published))
                            .collect::<Vec<_>>()
                    );
                    crate::ui::set_paging(generation, true, f.continuation.clone());
                    let nothing = f.videos.is_empty()
                        && f.shorts.is_empty()
                        && f.channels.is_empty()
                        && f.playlists.is_empty();
                    let only_channels = f.videos.is_empty() && !f.channels.is_empty();
                    d.set_search_channels(generation, f.channels);
                    let empty_notice = nothing.then_some(f.notice.take()).flatten();
                    f.videos.extend(f.playlists);
                    d.on_videos(generation, Ok(f.videos));
                    if only_channels {
                        d.show_status("", false);
                    }
                    if let Some(notice) = empty_notice {
                        d.show_status(&notice, false);
                    }
                }
                Err(e) => d.on_videos(generation, Err(e)),
            });
        });
    }

    /// Search again with other sort and filters; they stay with this query.
    pub(crate) fn apply_search_options(&self, q: String, o: mica_yt::search_params::SearchOptions) {
        crate::searchfilter::set(&q, o);
        self.show(Route::Search(q));
    }

    pub(crate) fn search_filters_menu(&self, anchor: &NSButton) {
        let Route::Search(q) = self.ivars().route.borrow().clone() else {
            return;
        };
        let o = crate::searchfilter::options_for(&q);
        let entries = crate::searchfilter::menu(o, move |o| {
            let q = q.clone();
            crate::with_app(|d| d.apply_search_options(q, o));
        });
        crate::ui::popup(
            self.mtm(),
            &entries,
            anchor,
            NSPoint::new(0.0, anchor.bounds().size.height + 4.0),
        );
    }

    pub(crate) fn search_chip_removed(&self, i: usize) {
        let Route::Search(q) = self.ivars().route.borrow().clone() else {
            return;
        };
        let chips = crate::searchfilter::chips(crate::searchfilter::options_for(&q));
        if let Some((_, o)) = chips.get(i) {
            self.apply_search_options(q, *o);
        }
    }

    /// Places other than Home. Returns false for the ones
    /// this module does not build.
    pub(crate) fn show_library(&self, name: &str) -> bool {
        if let Some(tab) = crate::ui::LIBRARY_TABS.iter().find(|t| **t == name) {
            self.ivars().library_tab.set(tab);
            self.library_head(name);
        }
        match name {
            "Carry on" => self.load_carry_on(),
            "History" => self.show_history(None),
            "Viewing time" => self.show_stats(),
            "Watch later" => self.load_playlist(
                WATCH_LATER.into(),
                "Nothing saved yet. Open a video and choose Save to Watch later.",
            ),
            "Playlists" => {
                self.head_action("New playlist", sel!(newPlaylist:), "action", true);
                self.layout_page_head(self.views().head.frame().size.width);
                self.load_playlists()
            }
            "Downloads" => {
                let target = downloads_target(self.mtm());
                let t: &AnyObject = &target;
                let b = pill_button(
                    self.mtm(),
                    "Remove…",
                    Some(t),
                    sel!(manageDownloads:),
                    false,
                );
                identify(&b, "action");
                b.setFrameSize(NSSize::new(
                    b.attributedTitle().size().width.ceil() + 32.0,
                    36.0,
                ));
                b.setHidden(true);
                self.views().head.addSubview(&b);
                self.layout_page_head(self.views().head.frame().size.width);
                self.load_downloads()
            }
            "Subscriptions" => {
                self.subscriptions_head();
                self.load_subscriptions()
            }
            "Shorts" => {
                self.ivars().grid_kind.set(GridKind::Shorts);
                self.load_grid_with("No Shorts right now.", async {
                    crate::data::search("#shorts").await.map(|f| {
                        f.shorts
                            .into_iter()
                            .chain(f.videos.into_iter().filter(|v| v.short))
                            .collect()
                    })
                });
            }
            "Help" => self.show_help(),
            _ => return false,
        }
        true
    }

    /// Videos with a saved position that are not finished, newest first.
    fn load_carry_on(&self) {
        self.load_store(
            "Nothing to carry on. Videos you stop partway through appear here.",
            |s| {
                let mut seen = std::collections::HashSet::new();
                let mut out = Vec::new();
                for h in s.history(300)? {
                    if out.len() >= 40 {
                        break;
                    }
                    if seen.insert(h.video_id.clone()) && s.resume_position(&h.video_id)?.is_some()
                    {
                        out.push(item_from_history(&h));
                    }
                }
                Ok(out)
            },
        );
    }

    pub(crate) fn load_downloads(&self) {
        use mica_core::downloads::DownloadState;
        let generation = self.ivars().generation.get();
        self.set_empty_line("No downloads yet. Open a video and click Download.");
        self.show_status("Loading…", false);
        state::with_store(
            |s| {
                Ok(s.list_downloads_with_videos()?
                    .into_iter()
                    .map(|(dl, vid)| {
                        let mut item = vid.as_ref().map_or_else(
                            || VideoItem {
                                id: dl.video_id.clone(),
                                title: dl.video_id.clone(),
                                ..Default::default()
                            },
                            item_from_row,
                        );
                        let status = match DownloadState::parse(&dl.state) {
                            Some(DownloadState::Done) => {
                                if dl
                                    .part_paths
                                    .as_deref()
                                    .is_some_and(|p| !std::path::Path::new(p).is_file())
                                {
                                    "File missing".into()
                                } else if dl.bytes_total > 0 {
                                    format!(
                                        "Downloaded · {} · {}",
                                        dl.quality,
                                        fmt_bytes(dl.bytes_total as u64)
                                    )
                                } else {
                                    format!("Downloaded · {}", dl.quality)
                                }
                            }
                            Some(DownloadState::Queued) => "Queued".into(),
                            Some(DownloadState::Fetching | DownloadState::Joining) => {
                                if dl.bytes_total > 0 {
                                    let pct = (dl.bytes_done.saturating_mul(100) / dl.bytes_total)
                                        .clamp(0, 100);
                                    format!("Downloading {pct}%")
                                } else {
                                    "Downloading…".into()
                                }
                            }
                            Some(DownloadState::Paused) => "Paused".into(),
                            _ => "Failed".into(),
                        };
                        item.views = Some(status);
                        item
                    })
                    .collect::<Vec<_>>())
            },
            move |d, r| {
                if generation != d.ivars().generation.get() {
                    return;
                }
                match r {
                    Some(items) => {
                        if let Some(b) = tagged(&d.views().head, "action") {
                            b.setHidden(items.is_empty());
                        }
                        d.on_videos(generation, Ok(items));
                    }
                    None => d.show_status("Couldn't read your library. Try again.", true),
                }
            },
        );
    }

    fn downloads_menu(&self, anchor: &NSButton) {
        use mica_core::downloads::DownloadState;
        let items = self.ivars().items.borrow().clone();
        if items.is_empty() {
            self.toast("No downloads to remove.");
            return;
        }
        let mut entries = Vec::with_capacity(items.len() + 2);
        for item in &items {
            let id = item.id.clone();
            let title = short_title(&item.title);
            let active = matches!(
                crate::downloads::status(&id).map(|(s, _, _, _)| s),
                Some(DownloadState::Queued | DownloadState::Fetching | DownloadState::Joining)
            );
            if active {
                entries.push(crate::ui::Entry::item(
                    format!("Cancel “{title}”"),
                    false,
                    move || crate::downloads::cancel(&id),
                ));
            } else {
                entries.push(crate::ui::Entry::item(
                    format!("Remove “{title}”"),
                    false,
                    move || crate::downloads::remove(&id),
                ));
            }
        }
        entries.push(crate::ui::Entry::Sep);
        entries.push(crate::ui::Entry::item(
            "Remove all downloads".into(),
            false,
            crate::downloads::remove_all,
        ));
        crate::ui::popup(
            self.mtm(),
            &entries,
            anchor,
            NSPoint::new(0.0, anchor.bounds().size.height + 4.0),
        );
    }

    pub(crate) fn load_playlist(&self, id: String, empty: &'static str) {
        self.load_store(empty, move |s| {
            Ok(s.playlist_items(&id)?
                .iter()
                .map(|(v, _)| item_from_row(v))
                .collect())
        });
    }

    /// Playlist cards: the first video's thumbnail, the title, and the count.
    fn load_playlists(&self) {
        let generation = self.ivars().generation.get();
        self.show_status("Loading…", false);
        state::with_store(
            |s| {
                let lists: Vec<PlaylistRow> = s.playlists()?;
                let mut out = Vec::new();
                for p in lists {
                    let first = s
                        .playlist_items(&p.id)?
                        .into_iter()
                        .next()
                        .map(|(v, _)| v.id);
                    out.push((p, first));
                }
                Ok(out)
            },
            move |d, r| {
                if generation != d.ivars().generation.get() {
                    return;
                }
                let Some(lists) = r else {
                    d.show_status("Couldn't read your library. Try again.", true);
                    return;
                };
                *d.ivars().playlist_ids.borrow_mut() =
                    lists.iter().map(|(p, _)| p.id.clone()).collect();
                d.ivars().grid_kind.set(GridKind::Playlists);
                let items = lists
                    .into_iter()
                    .map(|(p, first)| VideoItem {
                        id: first.unwrap_or_default(),
                        title: p.title,
                        channel: format!(
                            "{} video{}",
                            p.count,
                            if p.count == 1 { "" } else { "s" }
                        ),
                        ..Default::default()
                    })
                    .collect();
                d.set_empty_line("No playlists yet.");
                d.on_videos(generation, Ok(items));
            },
        );
    }

    /// Subscriptions, newest first from the stored feed; until the first refresh has
    /// stored anything, the latest of each channel from the network.
    fn load_subscriptions(&self) {
        let generation = self.ivars().generation.get();
        crate::feedsync::refresh(|d, _| {
            d.refresh_subs_new();
        });
        state::with_store(
            |s| Ok((s.subscriptions()?, s.feed(300)?)),
            move |d, r| {
                if generation != d.ivars().generation.get() {
                    return;
                }
                let Some((subs, feed)) = r else {
                    d.show_status("Couldn't read your subscriptions. Try again.", true);
                    return;
                };
                if subs.is_empty() {
                    d.show_status("Subscribe to channels to see their new videos here.", false);
                    return;
                }
                d.set_empty_line("You're all caught up.");
                if !feed.is_empty() {
                    let items = feed.iter().map(|(v, _)| item_from_row(v)).collect();
                    d.on_videos(generation, Ok(items));
                    // Looking at them clears the count on the bar.
                    if state::may_remember() {
                        state::with_store(|s| s.mark_feed_seen(), |d, _| d.refresh_subs_new());
                    }
                    return;
                }
                d.load_home_from(
                    subs.into_iter()
                        .map(|c| crate::data::HomeSource::Channel(c.id))
                        .collect(),
                );
            },
        );
    }

    /// Fill the grid from the store; `empty` is the one line shown when there is nothing.
    fn load_store(
        &self,
        empty: &'static str,
        f: impl FnOnce(&mica_store::Store) -> Result<Vec<VideoItem>, mica_store::StoreError>
        + Send
        + 'static,
    ) {
        let generation = self.ivars().generation.get();
        self.set_empty_line(empty);
        self.show_status("Loading…", false);
        state::with_store(f, move |d, r| match r {
            Some(items) => d.on_videos(generation, Ok(items)),
            None => {
                if generation == d.ivars().generation.get() {
                    d.show_status("Couldn't read your library. Try again.", true);
                }
            }
        });
    }

    pub(crate) fn open_playlist_card(&self, i: usize) -> bool {
        if self.ivars().grid_kind.get() != GridKind::Playlists {
            return false;
        }
        let id = self.ivars().playlist_ids.borrow().get(i).cloned();
        if let Some(id) = id {
            self.navigate(Route::Playlist(id));
        }
        true
    }

    /// Help: replay the intro, the keyboard shortcuts, and the local error log.
    fn show_help(&self) {
        let mtm = self.mtm();
        let doc = flip(mtm, Some(pal().bg), 0.0);
        let mut y = 24.0;
        let w = 640.0;
        let mut add = |v: &NSView, h: f64, gap: f64| {
            v.setFrame(rect(PAD, y, w, h));
            doc.addSubview(v);
            y += h + gap;
        };
        add(&label(mtm, "Help", 24.0, true, pal().ink), 32.0, 16.0);
        let replay = pill_button(
            mtm,
            "Replay the intro",
            self.target(),
            sel!(replayIntro:),
            false,
        );
        add(&replay, 36.0, 28.0);
        replay.setFrameSize(objc2_foundation::NSSize::new(180.0, 36.0));
        add(
            &label(mtm, "Keyboard shortcuts", 20.0, true, pal().ink),
            28.0,
            8.0,
        );
        for (keys, what) in [
            ("⌘F", "Search"),
            ("⌘[  ⌘]", "Back and forward"),
            ("⌘S", "Show or hide the sidebar"),
            ("Arrow keys, Return", "Move in a grid and open a video"),
            ("⌘Q", "Quit"),
        ] {
            add(
                &label(mtm, &format!("{keys}    {what}"), 14.0, false, pal().ink),
                20.0,
                6.0,
            );
        }
        add(&flip(mtm, None, 0.0), 0.0, 20.0);
        add(&label(mtm, "Error log", 20.0, true, pal().ink), 28.0, 8.0);
        let log = wrapping(mtm, "Loading…", 13.0, false, pal().mute, 0);
        add(&log, 200.0, 0.0);
        doc.setFrame(rect(0.0, 0.0, w + 2.0 * PAD, y + 40.0));
        let v = self.views();
        v.scroll.setHidden(true);
        v.watch_scroll.setDocumentView(Some(&doc));
        v.watch_scroll.setHidden(false);
        let log = dispatch2::MainThreadBound::new(log, mtm);
        state::with_store(
            |s| s.errors(),
            move |d, r| {
                let text = match r {
                    Some(e) if e.is_empty() => "Nothing has gone wrong yet.".to_string(),
                    Some(e) => e
                        .iter()
                        .take(30)
                        .map(|e| {
                            let at = watched_ago(e.at, now_ms()).replacen("Watched ", "", 1);
                            format!("{at}: {}", e.kind)
                        })
                        .collect::<Vec<_>>()
                        .join("\n"),
                    None => "The error log could not be read.".into(),
                };
                let l = log.get(d.mtm());
                l.setStringValue(&NSString::from_str(&text));
            },
        );
    }

    // ---- Memory meter (sidebar footer) ----

    /// "Mica is using N MB", refreshed every 5 s while the window is visible (review
    /// O-10: no wake-ups while hidden), when the setting is on.
    pub(crate) fn start_memory_meter(&self) {
        crate::runtime().spawn(async {
            loop {
                tokio::time::sleep(std::time::Duration::from_secs(5)).await;
                crate::on_main(|d| d.update_memory_meter());
            }
        });
        self.update_memory_meter();
    }

    pub(crate) fn update_memory_meter(&self) {
        let on = state::get::<mica_core::settings::MemoryMeter>();
        let v = self.views();
        let visible = self
            .ivars()
            .window
            .get()
            .is_some_and(|w| w.occlusionState().contains(NSWindowOcclusionState::Visible));
        // The whole-app lock shows nothing but its own page.
        v.meter.setHidden(!on || crate::lockin::app_locked());
        if on && (visible || v.meter.stringValue().length() == 0) {
            let mb = footprint_bytes().map_or(0, |b| b / (1024 * 1024));
            v.meter
                .setStringValue(&NSString::from_str(&format!("{mb} MB")));
        }
    }
}

#[repr(C)]
struct Timebase {
    numer: u32,
    denom: u32,
}

/// Milliseconds since this process started (kernel start time, so dyld and Rust start-up
/// count too).
fn ms_since_start() -> Option<u64> {
    unsafe extern "C" {
        fn proc_pid_rusage(pid: i32, flavor: i32, buffer: *mut u64) -> i32;
        fn mach_absolute_time() -> u64;
        fn mach_timebase_info(info: *mut Timebase) -> i32;
    }
    let mut buf = [0u64; 32];
    let mut tb = Timebase { numer: 0, denom: 0 };
    // SAFETY: the buffer is larger than rusage_info_v2; `tb` is a valid out-pointer.
    let (r, now, t) = unsafe {
        (
            proc_pid_rusage(std::process::id() as i32, 2, buf.as_mut_ptr()),
            mach_absolute_time(),
            mach_timebase_info(&mut tb),
        )
    };
    // ri_proc_start_abstime: the 9th u64 after the 16-byte uuid.
    let start = buf[2 + 8];
    (r == 0 && t == 0 && tb.denom != 0 && now >= start)
        .then(|| (now - start) * u64::from(tb.numer) / u64::from(tb.denom) / 1_000_000)
}

/// `cargo xtask gate start`: when `MICA_GATE_START_FILE` is set, write the milliseconds
/// from process start to the first Home content, once.
pub(crate) fn report_start_time() {
    static DONE: std::sync::Once = std::sync::Once::new();
    let Some(path) = std::env::var_os("MICA_GATE_START_FILE") else {
        return;
    };
    DONE.call_once(|| match ms_since_start() {
        Some(ms) => {
            if std::fs::write(&path, ms.to_string()).is_err() {
                eprintln!("mica: could not write the start time");
            }
        }
        None => eprintln!("mica: start time unavailable"),
    });
}

/// The app's physical footprint, the number `footprint` and the RAM gates use.
pub(crate) fn footprint_bytes() -> Option<u64> {
    unsafe extern "C" {
        fn proc_pid_rusage(pid: i32, flavor: i32, buffer: *mut u64) -> i32;
    }
    // rusage_info_v2: 16-byte uuid, then u64 fields; ri_phys_footprint is the 8th.
    const RUSAGE_INFO_V2: i32 = 2;
    let mut buf = [0u64; 32];
    // SAFETY: the buffer is larger than rusage_info_v2 (19 u64 after the uuid).
    let r = unsafe { proc_pid_rusage(std::process::id() as i32, RUSAGE_INFO_V2, buf.as_mut_ptr()) };
    (r == 0).then_some(buf[2 + 7])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn start_time_is_plausible() {
        let ms = ms_since_start().expect("start time");
        assert!(ms < 600_000, "{ms}");
    }

    /// The meter must show what `footprint` (the tool the RAM gates use) reports.
    #[test]
    fn meter_matches_the_footprint_tool() {
        let mb = || footprint_bytes().expect("rusage") as f64 / 1_048_576.0;
        let before = mb();
        let out = std::process::Command::new("/usr/bin/footprint")
            .arg(std::process::id().to_string())
            .output()
            .expect("footprint runs");
        let text = String::from_utf8_lossy(&out.stdout);
        let mut it = text
            .split("Footprint: ")
            .nth(1)
            .map(|r| r.split_whitespace())
            .expect("footprint prints a size");
        let n: f64 = it.next().and_then(|n| n.parse().ok()).expect("a number");
        let tool = match it.next() {
            Some("KB") => n / 1024.0,
            Some("GB") => n * 1024.0,
            _ => n,
        };
        // Other tests allocate in parallel: the tool's sample falls between the two
        // readings taken around it.
        let after = mb();
        let (lo, hi) = (before.min(after) - 1.0, before.max(after) + 1.0);
        assert!(
            (lo..=hi).contains(&tool),
            "meter {before:.1}–{after:.1} MB vs footprint {tool:.1} MB"
        );
    }

    #[test]
    fn footprint_is_plausible() {
        let b = footprint_bytes().expect("rusage");
        assert!(b > 1024 * 1024 && b < 4 * 1024 * 1024 * 1024, "{b}");
    }

    #[test]
    fn watched_ago_reads_naturally() {
        let now = 10 * 86_400_000;
        assert_eq!(watched_ago(now, now), "Watched just now");
        assert_eq!(watched_ago(now - 60_000, now), "Watched 1 minute ago");
        assert_eq!(watched_ago(now - 3 * 3_600_000, now), "Watched 3 hours ago");
        assert_eq!(watched_ago(now - 2 * 86_400_000, now), "Watched 2 days ago");
    }

    #[test]
    fn rows_become_cards() {
        let v = VideoRow {
            id: "dQw4w9WgXcQ".into(),
            title: "t".into(),
            duration_s: Some(3735),
            channel_title: Some("c".into()),
            ..Default::default()
        };
        let i = item_from_row(&v);
        assert_eq!(i.length.as_deref(), Some("1:02:15"));
        assert_eq!(i.channel, "c");
    }

    #[test]
    fn bytes_and_titles_format_cleanly() {
        assert_eq!(fmt_bytes(500), "500 B");
        assert_eq!(fmt_bytes(4096), "4 KB");
        assert_eq!(fmt_bytes(42 * 1024 * 1024), "42 MB");
        assert_eq!(fmt_bytes(3 * 1024 * 1024 * 1024 / 2), "1.5 GB");
        assert_eq!(short_title("Short"), "Short");
        assert_eq!(
            short_title("A very long video title that should be truncated cleanly"),
            "A very long video title that should be tru…"
        );
    }
}
