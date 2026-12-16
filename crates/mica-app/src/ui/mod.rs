//! Main window: top bar, sidebar, router, and the grid screens (Home, Explore, Search,
//! Channel). The watch page is in `watch.rs`. Plan §4, DESIGN.md §5, layout from
//! design/mica.html.

use std::cell::{Cell, OnceCell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};

use mica_yt::YtError;
use mica_yt::feed::{ChannelPage, VideoItem, WatchPage};
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject, Sel};
use objc2::{
    AnyThread, ClassType, DefinedClass, MainThreadOnly, Message, define_class, msg_send, sel,
};
use objc2_app_kit::*;
use objc2_foundation::*;

use crate::fonts::font;
use crate::icons;
use crate::images::{self, CACHE_BYTES, Lru, Surface};
use crate::theme::*;
use crate::{data, guard, state};
use mica_core::settings::{SearchHistoryPaused, SearchSuggestionsOnline};

pub(crate) mod restyle;
mod shelf;
mod skeleton;
mod thumbs;
mod views;
mod widgets;

use thumbs::*;
pub(crate) use views::*;
pub(crate) use widgets::*;

const CARD_ID: &str = "card";
const SHELF_ID: &str = "shorts-shelf";
const CHIP_BAR_H: f64 = 56.0;

/// Search filters (plan §4 `SearchVC`): name, YouTube's filter code, or the line saying
/// when it arrives.
pub(crate) const SEARCH_FILTERS: [(&str, Result<Option<&str>, &str>); 9] = [
    ("All", Ok(None)),
    ("Videos", Ok(Some("EgIQAQ=="))),
    (
        "Channels",
        Err("Channel results arrive later in this build"),
    ),
    (
        "Playlists",
        Err("Playlist results arrive later in this build"),
    ),
    (
        "Unwatched",
        Err("Unwatched needs History, which arrives later in this build"),
    ),
    ("Under 4 minutes", Ok(Some("EgIYAQ=="))),
    ("4–20 minutes", Ok(Some("EgIYAw=="))),
    ("Over 20 minutes", Ok(Some("EgIYAg=="))),
    ("This week", Ok(Some("EgIIAw=="))),
];
const CHIPS: [&str; 10] = [
    "All",
    "Music",
    "Podcasts",
    "Live",
    "Mixes",
    "Cooking",
    "Travel",
    "Recently uploaded",
    "Watched",
    "New to you",
];

#[derive(Clone, Copy)]
pub(crate) enum Side {
    /// Name, icon, kept in the collapsed rail.
    Item(&'static str, &'static str, bool),
    Header(&'static str),
    Rule,
}

pub(crate) const SIDE: [Side; 19] = [
    Side::Item("Home", icons::HOME, true),
    Side::Item("Shorts", icons::SHORTS, true),
    Side::Item("Subscriptions", icons::SUBS, true),
    Side::Rule,
    Side::Header("You"),
    Side::Item("History", icons::HISTORY, true),
    Side::Item("Playlists", icons::PLAYLISTS, true),
    Side::Item("Watch later", icons::WATCH_LATER, true),
    Side::Item("Downloads", icons::DOWNLOADS, true),
    Side::Rule,
    Side::Header("Explore"),
    Side::Item("Trending", icons::TRENDING, false),
    Side::Item("Music", icons::MUSIC, false),
    Side::Item("Gaming", icons::GAMING, false),
    Side::Item("News", icons::NEWS, false),
    Side::Rule,
    Side::Item("Settings", icons::SETTINGS, false),
    Side::Item("Help", icons::HELP, false),
    Side::Rule,
];

/// Whether the sidebar editor hides this destination (Home, Settings and Help always show).
fn side_hidden(name: &str) -> bool {
    use mica_core::settings as s;
    match name {
        "Shorts" => !state::get::<s::SidebarShowShorts>(),
        "Subscriptions" => !state::get::<s::SidebarShowSubscriptions>(),
        "History" => !state::get::<s::SidebarShowHistory>(),
        "Playlists" => !state::get::<s::SidebarShowPlaylists>(),
        "Watch later" => !state::get::<s::SidebarShowWatchLater>(),
        "Downloads" => !state::get::<s::SidebarShowDownloads>(),
        "Trending" | "Music" | "Gaming" | "News" => !state::get::<s::SidebarShowExplore>(),
        _ => false,
    }
}

/// The destination a sidebar setting key (`shorts`, `watch_later`, ...) stands for.
pub(crate) fn sidebar_name(key: &str) -> Option<&'static str> {
    mica_core::sidebar::GROUPS
        .iter()
        .flat_map(|g| g.iter().copied())
        .find(|n| n.to_lowercase().replace(' ', "_") == key)
}

pub(crate) fn sidebar_pinned(name: &str) -> bool {
    use mica_core::settings as s;
    match name {
        "Shorts" => state::get::<s::SidebarPinShorts>(),
        "Subscriptions" => state::get::<s::SidebarPinSubscriptions>(),
        "History" => state::get::<s::SidebarPinHistory>(),
        "Playlists" => state::get::<s::SidebarPinPlaylists>(),
        "Watch later" => state::get::<s::SidebarPinWatchLater>(),
        "Downloads" => state::get::<s::SidebarPinDownloads>(),
        _ => false,
    }
}

/// `SIDE` indices in the order the sidebar shows them: movable items keep their group's
/// slots but take the saved order and pins.
fn side_order() -> Vec<usize> {
    let mut idx: Vec<usize> = (0..SIDE.len()).collect();
    let order = state::get::<mica_core::settings::SidebarOrder>();
    for group in mica_core::sidebar::GROUPS {
        let slots: Vec<usize> = group.iter().filter_map(|n| side_index(n)).collect();
        let shown = mica_core::sidebar::arrange(group, &order, sidebar_pinned);
        for (slot, name) in slots.iter().zip(shown) {
            if let Some(k) = side_index(name) {
                idx[*slot] = k;
            }
        }
    }
    idx
}

fn side_index(name: &str) -> Option<usize> {
    SIDE.iter()
        .position(|e| matches!(e, Side::Item(n, ..) if *n == name))
}

/// Where the main window is. Back and forward keep only these values; screens are
/// rebuilt from them (plan §4 "Navigation"), so history depth costs no views.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Route {
    Home,
    /// A sidebar destination by index into [`SIDE`].
    Page(usize),
    Search(String),
    Channel(String),
    Watch(String),
    /// The Shorts player, starting at this video (the feed is in `shorts`).
    Shorts(String),
    /// A local playlist (Watch later is a sidebar page).
    Playlist(String),
}

impl Route {
    /// The sidebar row to highlight.
    fn nav(&self) -> Option<usize> {
        match self {
            Route::Home => Some(0),
            Route::Page(i) => Some(*i),
            Route::Playlist(_) => side_index("Playlists"),
            _ => None,
        }
    }
}

pub struct Ivars {
    pub(crate) window: OnceCell<Retained<NSWindow>>,
    /// Rebuilt whole when the theme changes (every view takes its colours at build time).
    v: RefCell<Option<Rc<Views>>>,
    pub(crate) route: RefCell<Route>,
    back: RefCell<Vec<Visit>>,
    fwd: RefCell<Vec<Visit>>,
    /// Scroll offset to restore once the screen reached by Back or Forward has loaded.
    pending_y: Cell<Option<f64>>,
    filter: Cell<usize>,
    swipe_x: Cell<f64>,
    swipe_monitor: OnceCell<Retained<AnyObject>>,
    items: RefCell<Vec<VideoItem>>,
    pub(crate) generation: Cell<u64>,
    cache: RefCell<Lru<Rc<Surface>>>,
    inflight: RefCell<HashSet<String>>,
    /// Views outside the grid waiting for a thumbnail (watch page, Up next).
    pub(crate) waiting: RefCell<HashMap<String, Vec<Retained<NSView>>>>,
    collapsed: Cell<bool>,
    /// Whether the rail was showing at the last layout.
    rail_shown: Cell<bool>,
    chip: Cell<usize>,
    /// Bumped per keystroke so a late online answer for older text is dropped.
    suggest_seq: Cell<u64>,
    /// The channel on screen (channel page or watch page), for Subscribe.
    pub(crate) channel_row: RefCell<Option<mica_store::ChannelRow>>,
    /// The loaded channel header, kept so a look change can redraw it without a request.
    head_page: RefCell<Option<ChannelPage>>,
    pub(crate) watch: RefCell<Option<crate::watch::WatchViews>>,
    pub(crate) history: RefCell<Option<crate::history::HistoryViews>>,
    /// The watch page's large image, outside the LRU.
    pinned: RefCell<Vec<Rc<Surface>>>,
    toast_seq: Cell<u64>,
    pub(crate) grid_kind: Cell<crate::pages::GridKind>,
    /// Playlist ids by card index while the Playlists screen shows.
    pub(crate) playlist_ids: RefCell<Vec<String>>,
    empty_line: Cell<&'static str>,
    /// Home's topic channels not loaded yet.
    more_topics: RefCell<Vec<data::HomeSource>>,
    fetching_more: Cell<bool>,
    /// Shorts for Home's shelf, kept across Home reloads.
    pub(crate) shelf: RefCell<Vec<VideoItem>>,
    pub(crate) shelf_loading: Cell<bool>,
    /// Where the shelf sat at the last reload; a change (columns changed) reloads the grid.
    pub(crate) shelf_slot_seen: Cell<Option<usize>>,
}

pub(crate) struct Views {
    pub(crate) root: Retained<RootView>,
    top: Retained<FlipView>,
    menu: Retained<NSButton>,
    logo: Retained<NSImageView>,
    name: Retained<NSTextField>,
    home: Retained<NSButton>,
    pill: Retained<FlipView>,
    field: Retained<NSTextField>,
    go: Retained<NSButton>,
    suggest: Retained<FlipView>,
    downloads: Retained<NSButton>,
    customize: Retained<NSButton>,
    side_scroll: Retained<NSScrollView>,
    side_doc: Retained<FlipView>,
    side: Vec<Retained<FlipView>>,
    chip_bar: Retained<FlipView>,
    chips: Vec<Retained<NSButton>>,
    filters: Retained<FlipView>,
    filter_chips: Vec<Retained<NSButton>>,
    pub(crate) head: Retained<FlipView>,
    pub(crate) scroll: Retained<NSScrollView>,
    grid: Retained<GridView>,
    layout: Retained<NSCollectionViewFlowLayout>,
    pub(crate) watch_scroll: Retained<NSScrollView>,
    status: Retained<NSTextField>,
    retry: Retained<NSButton>,
    toast: Retained<NSTextField>,
    pub(crate) meter: Retained<NSTextField>,
    browser: Retained<NSButton>,
    another: Retained<NSButton>,
    show_log: Retained<NSButton>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "MicaDelegate"]
    #[ivars = Ivars]
    pub struct Delegate;

    unsafe impl NSObjectProtocol for Delegate {}

    unsafe impl NSApplicationDelegate for Delegate {
        #[unsafe(method(applicationDidFinishLaunching:))]
        fn did_finish_launching(&self, _n: &NSNotification) {
            guard(|| {
                self.build();
                #[cfg(any(debug_assertions, feature = "test-hooks"))]
                if let Ok(spec) = std::env::var("MICA_TEST_SET") {
                    test_settings_later(spec);
                }
                #[cfg(any(debug_assertions, feature = "test-hooks"))]
                let start = std::env::var("MICA_TEST_ROUTE").ok().and_then(|r| test_route(&r));
                #[cfg(not(any(debug_assertions, feature = "test-hooks")))]
                let start = None;
                let first = start.or_else(|| {
                    use mica_core::settings::{OpenOn, StartScreen};
                    let name = match state::get::<OpenOn>() {
                        StartScreen::Subscriptions => "Subscriptions",
                        StartScreen::WatchLater => "Watch later",
                        _ => return None,
                    };
                    side_index(name).map(Route::Page)
                });
                self.navigate(first.unwrap_or(Route::Home));
                if let Some(w) = self.ivars().window.get() {
                    crate::startup::begin(self.mtm(), w);
                }
                #[cfg(any(debug_assertions, feature = "test-hooks"))]
                {
                    crate::settings::test_open(self.mtm());
                    crate::palette::test_open(self.mtm());
                    crate::customize::test_open(self.mtm());
                }
            })
        }

        /// Queued settings and history writes reach the disk before quitting (a quit right
        /// after the intro could lose its last choices).
        #[unsafe(method(applicationWillTerminate:))]
        fn will_terminate(&self, _n: &NSNotification) {
            guard(|| {
                if let Some(s) = crate::startup::store()
                    && s.flush().is_err()
                {
                    eprintln!("mica: some changes may not have been saved");
                }
            })
        }

        #[unsafe(method(applicationShouldTerminateAfterLastWindowClosed:))]
        fn last_window_closed(&self, _app: &NSApplication) -> bool {
            true
        }
    }

    unsafe impl NSWindowDelegate for Delegate {
        #[unsafe(method(windowDidResize:))]
        fn did_resize(&self, _n: &NSNotification) {
            guard(|| {
                self.relayout();
                if let Some(v) = self.ivars().v.borrow().as_ref() {
                    crate::background::resized(&v.root);
                }
            })
        }
    }

    unsafe impl NSControlTextEditingDelegate for Delegate {
        #[unsafe(method(controlTextDidBeginEditing:))]
        fn begin_editing(&self, _n: &NSNotification) {
            guard(|| {
                self.pill_focus(true);
                self.update_suggestions();
            })
        }

        #[unsafe(method(controlTextDidChange:))]
        fn text_changed(&self, _n: &NSNotification) {
            guard(|| self.update_suggestions())
        }

        #[unsafe(method(controlTextDidEndEditing:))]
        fn end_editing(&self, _n: &NSNotification) {
            guard(|| {
                self.pill_focus(false);
                self.views().suggest.setHidden(true);
            })
        }

        /// Down arrow moves into the suggestions; Escape closes them.
        #[unsafe(method(control:textView:doCommandBySelector:))]
        fn do_command(&self, _c: &NSControl, _t: &NSTextView, cmd: Sel) -> bool {
            guard(|| {
                let v = self.views();
                if cmd == sel!(cancelOperation:) && !v.suggest.isHidden() {
                    v.suggest.setHidden(true);
                    return true;
                }
                if cmd == sel!(moveDown:) && !v.suggest.isHidden() {
                    if let (Some(first), Some(w)) =
                        (v.suggest.subviews().firstObject(), self.ivars().window.get())
                    {
                        w.makeFirstResponder(Some(&first));
                    }
                    return true;
                }
                false
            })
        }
    }

    unsafe impl NSTextFieldDelegate for Delegate {}

    unsafe impl NSCollectionViewDataSource for Delegate {
        #[unsafe(method(collectionView:numberOfItemsInSection:))]
        fn number_of_items(&self, _cv: &NSCollectionView, _section: NSInteger) -> NSInteger {
            guard(|| {
                let slot = self.shelf_slot();
                self.ivars().shelf_slot_seen.set(slot);
                (self.ivars().items.borrow().len() + usize::from(slot.is_some())) as NSInteger
            })
        }

        #[unsafe(method_id(collectionView:itemForRepresentedObjectAtIndexPath:))]
        fn item_for(
            &self,
            cv: &NSCollectionView,
            path: &NSIndexPath,
        ) -> Retained<NSCollectionViewItem> {
            guard(|| {
                let ci = path.item() as usize;
                let Some(i) = self.video_index(ci) else {
                    let item = cv
                        .makeItemWithIdentifier_forIndexPath(&NSString::from_str(SHELF_ID), path);
                    self.fill_shelf(&item.view(), cv.frame().size.width - 2.0 * PAD);
                    return item;
                };
                let item = cv.makeItemWithIdentifier_forIndexPath(&NSString::from_str(CARD_ID), path);
                let video = self.ivars().items.borrow().get(i).cloned();
                if let Some(video) = video {
                    self.configure(&item.view(), &video, i);
                }
                self.more_home(i);
                item
            })
        }
    }

    unsafe impl NSCollectionViewDelegateFlowLayout for Delegate {
        #[unsafe(method(collectionView:layout:sizeForItemAtIndexPath:))]
        fn size_for(&self, cv: &NSCollectionView, _l: &NSCollectionViewLayout, p: &NSIndexPath) -> NSSize {
            guard(|| {
                let w = cv.frame().size.width;
                if self.shelf_slot() == Some(p.item() as usize) {
                    return NSSize::new((w - 2.0 * PAD).max(160.0), shelf::shelf_height());
                }
                if self.ivars().grid_kind.get() == crate::pages::GridKind::Shorts {
                    let col = short_width(w);
                    return NSSize::new(col, short_height(col));
                }
                let col = col_width(w);
                NSSize::new(col, card_height(col))
            })
        }
    }

    unsafe impl NSCollectionViewDelegate for Delegate {
        /// A click opens the video; arrow keys only move the selection (Return opens).
        #[unsafe(method(collectionView:didSelectItemsAtIndexPaths:))]
        fn did_select(&self, _cv: &NSCollectionView, paths: &NSSet<NSIndexPath>) {
            guard(|| {
                let app = NSApplication::sharedApplication(self.mtm());
                let clicked = app.currentEvent().is_some_and(|e| {
                    matches!(e.r#type(), NSEventType::LeftMouseDown | NSEventType::LeftMouseUp)
                });
                if let (true, Some(p)) = (clicked, paths.anyObject()) {
                    self.open_card_slot(p.item() as usize);
                }
            })
        }
    }

    impl Delegate {
        #[unsafe(method(toggleSidebar:))]
        fn toggle_sidebar(&self, _s: Option<&AnyObject>) {
            guard(|| {
                let c = &self.ivars().collapsed;
                c.set(!c.get());
                self.relayout();
            })
        }

        #[unsafe(method(runSearch:))]
        fn run_search(&self, _s: Option<&AnyObject>) {
            guard(|| {
                let v = self.views();
                let q = v.field.stringValue().to_string().trim().to_owned();
                if !q.is_empty() {
                    v.suggest.setHidden(true);
                    self.ivars().filter.set(0);
                    self.navigate(Route::Search(q));
                }
            })
        }

        #[unsafe(method(pickSuggestion:))]
        fn pick_suggestion(&self, sender: Option<&NSButton>) {
            guard(|| {
                let Some(b) = sender else { return };
                let q = b.title().to_string();
                self.views().field.setStringValue(&NSString::from_str(&q));
                self.views().suggest.setHidden(true);
                self.navigate(Route::Search(q));
            })
        }

        #[unsafe(method(navClicked:))]
        fn nav_clicked(&self, sender: Option<&NSButton>) {
            guard(|| {
                let Some(i) = sender.map(|b| b.tag() as usize) else { return };
                if matches!(SIDE[i], Side::Item("Settings", ..)) {
                    crate::settings::show(self.mtm(), Some(mica_core::spec::Pane::General), None);
                    return;
                }
                self.navigate(if i == 0 { Route::Home } else { Route::Page(i) });
            })
        }

        #[unsafe(method(chipClicked:))]
        fn chip_clicked(&self, sender: Option<&NSButton>) {
            guard(|| {
                let Some(i) = sender.map(|b| b.tag() as usize) else { return };
                self.ivars().chip.set(i);
                self.style_chips();
                self.next_generation();
                self.ivars().items.borrow_mut().clear();
                self.views().grid.reloadData();
                self.load_home();
            })
        }

        #[unsafe(method(filterClicked:))]
        fn filter_clicked(&self, sender: Option<&NSButton>) {
            guard(|| {
                let Some(i) = sender.map(|b| b.tag() as usize) else { return };
                if SEARCH_FILTERS.get(i).is_none_or(|f| f.1.is_err()) {
                    return;
                }
                self.ivars().filter.set(i);
                let r = self.ivars().route.borrow().clone();
                self.show(r);
            })
        }

        #[unsafe(method(openShelfShort:))]
        fn open_shelf_short_action(&self, sender: Option<&NSButton>) {
            guard(|| {
                if let Some(b) = sender {
                    self.open_shelf_short(b.tag() as usize);
                }
            })
        }

        #[unsafe(method(openChannelOfCard:))]
        fn open_channel_of_card(&self, sender: Option<&NSButton>) {
            guard(|| {
                let Some(i) = sender.map(|b| b.tag() as usize) else { return };
                let id = self.ivars().items.borrow().get(i).and_then(|v| v.channel_id.clone());
                if let Some(id) = id {
                    self.navigate(Route::Channel(id));
                }
            })
        }

        #[unsafe(method(retry:))]
        fn retry(&self, _s: Option<&AnyObject>) {
            guard(|| {
                let r = self.ivars().route.borrow().clone();
                self.show(r);
            })
        }

        #[unsafe(method(goBack:))]
        fn go_back(&self, _s: Option<&AnyObject>) {
            guard(|| self.go(-1))
        }

        #[unsafe(method(goForward:))]
        fn go_forward(&self, _s: Option<&AnyObject>) {
            guard(|| self.go(1))
        }

        #[unsafe(method(focusSearch:))]
        fn focus_search(&self, _s: Option<&AnyObject>) {
            guard(|| {
                if let Some(w) = self.ivars().window.get() {
                    w.makeFirstResponder(Some(&self.views().field));
                }
            })
        }

        #[unsafe(method(showDownloads:))]
        fn show_downloads(&self, _s: Option<&AnyObject>) {
            guard(|| {
                if let Some(i) = side_index("Downloads") {
                    self.navigate(Route::Page(i));
                }
            })
        }

        #[unsafe(method(openWatchTarget:))]
        fn open_watch_target(&self, sender: Option<&NSButton>) {
            guard(|| {
                if let Some(id) = sender.and_then(|b| b.identifier()) {
                    let id = id.to_string();
                    if let Some(c) = id.strip_prefix("channel:") {
                        self.navigate(Route::Channel(c.into()));
                    } else {
                        self.navigate(Route::Watch(id));
                    }
                }
            })
        }

        #[unsafe(method(toggleSubscribe:))]
        fn toggle_subscribe(&self, sender: Option<&NSButton>) {
            guard(|| {
                let (Some(row), Some(b)) =
                    (self.ivars().channel_row.borrow().clone(), sender.map(|b| b.retain()))
                else {
                    self.toast("Couldn't save that. Try again.");
                    return;
                };
                let now = b.tag() == 1; // tag 1 = subscribed
                let b = dispatch2::MainThreadBound::new(b, self.mtm());
                let id = row.id.clone();
                state::with_store(
                    move |s| {
                        if now { s.unsubscribe(&id) } else { s.subscribe(&row, "mica") }?;
                        Ok(!now)
                    },
                    move |d, r| match r {
                        Some(on) => {
                            style_subscribe(b.get(d.mtm()), on);
                            d.toast(if on { "Subscribed" } else { "Unsubscribed" });
                        }
                        None => d.toast("Couldn't save that. Try again."),
                    },
                );
            })
        }

        #[unsafe(method(saveWatchLater:))]
        fn save_watch_later(&self, _s: Option<&AnyObject>) {
            guard(|| {
                let Some(row) = self.watch_video_row() else {
                    self.toast("Couldn't save that. Try again.");
                    return;
                };
                state::with_store(
                    move |s| s.add_to_playlist(mica_store::WATCH_LATER, &row),
                    |d, r| d.toast(if r.is_some() { "Saved to Watch later" } else { "Couldn't save that. Try again." }),
                );
            })
        }

        #[unsafe(method(replayIntro:))]
        fn replay_intro(&self, _s: Option<&AnyObject>) {
            guard(|| crate::startup::replay_intro(self.mtm()))
        }

        /// The block screen's way out: the same page on youtube.com.
        #[unsafe(method(openInBrowser:))]
        fn open_in_browser(&self, _s: Option<&AnyObject>) {
            guard(|| {
                let url = web_url(&self.ivars().route.borrow());
                let opened = NSURL::URLWithString(&NSString::from_str(&url))
                    .is_some_and(|u| NSWorkspace::sharedWorkspace().openURL(&u));
                if !opened {
                    self.toast("Couldn't open the browser.");
                }
            })
        }

        #[unsafe(method(toggleHistoryPause:))]
        fn toggle_history_pause(&self, _s: Option<&AnyObject>) {
            guard(|| {
                use mica_core::settings::HistoryPaused;
                let on = !state::get::<HistoryPaused>();
                state::settings().set::<HistoryPaused>(on);
                self.toast(if on { "History paused" } else { "History on" });
                let r = self.ivars().route.borrow().clone();
                self.show(r);
            })
        }

        /// Subscriptions → Import: pick a file, show the counts, then write.
        #[unsafe(method(importSubscriptions:))]
        fn import_subscriptions(&self, _s: Option<&AnyObject>) {
            guard(|| {
                let Some(path) = crate::pages::choose_import_file(self.mtm()) else { return };
                crate::runtime().spawn(async move {
                    let plan = tokio::task::spawn_blocking(move || {
                        mica_store::import::import_subscriptions(&path)
                    })
                    .await;
                    crate::on_main(move |d| {
                        let mtm = d.mtm();
                        let plan = match plan {
                            Ok(Ok(p)) => p,
                            Ok(Err(mica_store::StoreError::Import(msg))) => {
                                crate::pages::tell(mtm, "Couldn't import that file", &msg);
                                return;
                            }
                            _ => {
                                crate::pages::tell(mtm, "Couldn't import that file", "Try another file.");
                                return;
                            }
                        };
                        if !crate::pages::confirm_import(mtm, &plan) {
                            return;
                        }
                        state::with_store(
                            move |s| s.subscribe_all(&plan.channels, plan.source),
                            |d, r| {
                                match r {
                                    Some(n) => d.toast(&format!(
                                        "Added {n} channel{}",
                                        if n == 1 { "" } else { "s" }
                                    )),
                                    None => d.toast("Couldn't save the subscriptions. Try again."),
                                }
                                let route = d.ivars().route.borrow().clone();
                                d.show(route);
                            },
                        );
                    });
                });
            })
        }

        #[unsafe(method(historySearch:))]
        fn history_search(&self, sender: Option<&NSSearchField>) {
            guard(|| {
                let q = sender.map(|f| f.stringValue().to_string());
                self.show_history(q);
            })
        }

        #[unsafe(method(clearHistory:))]
        fn clear_history(&self, _s: Option<&AnyObject>) {
            guard(|| {
                if crate::pages::confirm_clear_history(self.mtm()) {
                    state::with_store(
                        |s| s.delete_history(None),
                        |d, r| {
                            d.toast(if r.is_some() { "History cleared" } else { "Couldn't clear history. Try again." });
                            let route = d.ivars().route.borrow().clone();
                            d.show(route);
                        },
                    );
                }
            })
        }

        #[unsafe(method(showCustomize:))]
        fn show_customize(&self, _s: Option<&AnyObject>) {
            guard(|| crate::customize::toggle(self.mtm()))
        }

        #[unsafe(method(showLog:))]
        fn show_log(&self, _s: Option<&AnyObject>) {
            guard(|| {
                if let Some(i) = side_index("Help") {
                    self.navigate(Route::Page(i));
                }
            })
        }

        #[unsafe(method(laterNote:))]
        fn later_note(&self, sender: Option<&NSButton>) {
            guard(|| {
                if let Some(t) = sender.and_then(|b| b.toolTip()) {
                    self.toast(&t.to_string());
                }
            })
        }

        #[unsafe(method(copyLink:))]
        fn copy_link(&self, _s: Option<&AnyObject>) {
            guard(|| self.copy_watch_link())
        }

        #[unsafe(method(moreComments:))]
        fn more_comments(&self, _s: Option<&AnyObject>) {
            guard(|| self.load_more_comments())
        }
    }
);

/// `MICA_TEST_SET=theme=paper,appearance=light,...` changes settings 5 s after launch,
/// to check they apply live.
#[cfg(any(debug_assertions, feature = "test-hooks"))]
fn test_settings_later(spec: String) {
    use mica_core::settings::*;
    crate::runtime().spawn(async move {
        tokio::time::sleep(std::time::Duration::from_secs(5)).await;
        // One change at a time: the settings channel keeps only the latest key.
        for kv in spec.split(',').map(str::to_owned).collect::<Vec<_>>() {
            tokio::time::sleep(std::time::Duration::from_millis(600)).await;
            crate::on_main(move |_| {
                let s = state::settings();
                let Some((k, v)) = kv.split_once('=') else {
                    return;
                };
                let j = serde_json::Value::String(v.into());
                let n = v.parse::<u8>().ok();
                match k {
                    "theme" => serde_json::from_value(j).map(|x| s.set::<Theme>(x)).is_ok(),
                    "appearance" => serde_json::from_value(j)
                        .map(|x| s.set::<Appearance>(x))
                        .is_ok(),
                    "accent" => serde_json::from_value(j)
                        .map(|x| s.set::<Accent>(x))
                        .is_ok(),
                    "density" => serde_json::from_value(j)
                        .map(|x| s.set::<Density>(x))
                        .is_ok(),
                    "videos_per_row" => n.map(|x| s.set::<VideosPerRow>(x)).is_some(),
                    other => s.set_raw(other, n.map_or(j, serde_json::Value::from)),
                };
            });
        }
    });
}

/// `MICA_TEST_ROUTE=watch:<id>|channel:<id>|search:<q>` opens a screen in a test window.
#[cfg(any(debug_assertions, feature = "test-hooks"))]
fn test_route(s: &str) -> Option<Route> {
    let (kind, arg) = s.split_once(':')?;
    Some(match kind {
        "watch" if data::valid_video_id(arg) => Route::Watch(arg.into()),
        "shorts" if data::valid_video_id(arg) => Route::Shorts(arg.into()),
        "channel" if data::valid_channel_id(arg) => Route::Channel(arg.into()),
        "search" => Route::Search(arg.into()),
        "page" => Route::Page(side_index(arg)?),
        _ => return None,
    })
}

impl Delegate {
    pub fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(Ivars {
            window: OnceCell::new(),
            v: RefCell::new(None),
            route: RefCell::new(Route::Home),
            back: RefCell::new(Vec::new()),
            fwd: RefCell::new(Vec::new()),
            pending_y: Cell::new(None),
            filter: Cell::new(0),
            swipe_x: Cell::new(0.0),
            swipe_monitor: OnceCell::new(),
            items: RefCell::new(Vec::new()),
            generation: Cell::new(0),
            cache: RefCell::new(Lru::new(CACHE_BYTES)),
            inflight: RefCell::new(HashSet::new()),
            waiting: RefCell::new(HashMap::new()),
            collapsed: Cell::new(false),
            rail_shown: Cell::new(false),
            chip: Cell::new(0),
            suggest_seq: Cell::new(0),
            channel_row: RefCell::new(None),
            head_page: RefCell::new(None),
            watch: RefCell::new(None),
            history: RefCell::new(None),
            pinned: RefCell::new(Vec::new()),
            toast_seq: Cell::new(0),
            grid_kind: Cell::new(crate::pages::GridKind::Videos),
            playlist_ids: RefCell::new(Vec::new()),
            empty_line: Cell::new("No videos here."),
            more_topics: RefCell::new(Vec::new()),
            fetching_more: Cell::new(false),
            shelf: RefCell::new(Vec::new()),
            shelf_loading: Cell::new(false),
            shelf_slot_seen: Cell::new(None),
        });
        // SAFETY: the superclass implements this method with this signature.
        unsafe { msg_send![super(this), init] }
    }

    /// What the command registry's availability checks look at.
    pub(crate) fn ui_state(&self) -> mica_core::commands::UiState {
        use mica_core::commands::Screen;
        let route = self.ivars().route.borrow();
        let screen = match &*route {
            Route::Home => Screen::Home,
            Route::Search(_) => Screen::Search,
            Route::Channel(_) => Screen::Channel,
            Route::Watch(_) => Screen::Watch,
            Route::Shorts(_) => Screen::Shorts,
            Route::Playlist(_) => Screen::Playlist,
            Route::Page(i) => match SIDE[*i] {
                Side::Item("Shorts", ..) => Screen::Shorts,
                Side::Item("Subscriptions", ..) => Screen::Subscriptions,
                Side::Item("History", ..) => Screen::History,
                Side::Item("Playlists", ..) => Screen::Playlists,
                Side::Item("Watch later", ..) => Screen::WatchLater,
                Side::Item("Downloads", ..) => Screen::Downloads,
                Side::Item("Help", ..) => Screen::Help,
                _ => Screen::Explore,
            },
        };
        mica_core::commands::UiState {
            screen,
            has_video: screen == Screen::Watch,
            playing: screen == Screen::Watch && crate::playback::has_player(),
            can_go_back: !self.ivars().back.borrow().is_empty(),
            can_go_forward: !self.ivars().fwd.borrow().is_empty(),
        }
    }

    /// Go to a sidebar destination by name.
    pub(crate) fn go_named(&self, name: &str) {
        if let Some(i) = side_index(name) {
            self.navigate(if i == 0 { Route::Home } else { Route::Page(i) });
        }
    }

    pub(crate) fn views(&self) -> Rc<Views> {
        self.ivars()
            .v
            .borrow()
            .clone()
            .unwrap_or_else(|| crate::fatal("views used before the window was built"))
    }

    pub(crate) fn sync_background(&self) {
        if let Some(v) = self.ivars().v.borrow().as_ref() {
            crate::background::sync(&v.root);
        }
    }

    pub(crate) fn apply_background(
        &self,
        key: crate::background::Key,
        img: Option<objc2_core_foundation::CFRetained<objc2_core_graphics::CGImage>>,
    ) {
        crate::background::apply(key, img);
    }

    fn built(&self) -> bool {
        self.ivars().v.borrow().is_some()
    }

    /// Theme, appearance and accent from settings into the palette and AppKit's
    /// appearance (so text fields, scrollers and menus match).
    fn apply_theme(&self) {
        use mica_core::settings::{Accent, Appearance, AppearanceMode, Theme};
        let app = NSApplication::sharedApplication(self.mtm());
        let mode = state::get::<Appearance>();
        let name = match mode {
            // SAFETY: framework constants, only read.
            AppearanceMode::Dark => Some(unsafe { NSAppearanceNameDarkAqua }),
            // SAFETY: framework constants, only read.
            AppearanceMode::Light => Some(unsafe { NSAppearanceNameAqua }),
            AppearanceMode::System => None,
        };
        app.setAppearance(name.and_then(NSAppearance::appearanceNamed).as_deref());
        let dark = match mode {
            AppearanceMode::Dark => true,
            AppearanceMode::Light => false,
            AppearanceMode::System => app
                .effectiveAppearance()
                .name()
                .to_string()
                .contains("Dark"),
        };
        crate::theme::set_palette(crate::theme::adjust(
            crate::theme::resolve(state::get::<Theme>(), dark, state::get::<Accent>()),
            state::get::<mica_core::settings::ContrastBoost>(),
            state::get::<mica_core::settings::Backdrop>()
                == mica_core::settings::WindowBackground::Soft,
        ));
        mica_yt::set_region(
            Some(state::get::<mica_core::settings::Region>()).filter(|r| r != "system"),
        );
        crate::theme::set_density(state::get::<mica_core::settings::Density>());
        crate::fonts::set_prefs(
            state::get::<mica_core::settings::TextSize>(),
            state::get::<mica_core::settings::Font>(),
        );
    }

    /// Follow settings live: re-read them whenever one changes.
    fn watch_settings(&self) {
        let mut rx = state::settings().subscribe();
        crate::runtime().spawn(async move {
            while rx.changed().await.is_ok() {
                let key = rx.borrow_and_update().key;
                crate::on_main(move |d| d.on_setting(key));
            }
        });
    }

    fn on_setting(&self, key: &str) {
        #[cfg(any(debug_assertions, feature = "test-hooks"))]
        let t0 = std::time::Instant::now();
        self.apply_setting(key);
        #[cfg(any(debug_assertions, feature = "test-hooks"))]
        {
            let handler = t0.elapsed();
            self.views().root.layoutSubtreeIfNeeded();
            self.views().root.displayIfNeeded();
            eprintln!(
                "mica: timing setting={key} handler={:.1}ms painted={:.1}ms",
                handler.as_secs_f64() * 1e3,
                t0.elapsed().as_secs_f64() * 1e3
            );
        }
    }

    fn apply_setting(&self, key: &str) {
        state::follow_settings();
        match key {
            "region" => {
                self.rebuild();
                let r = self.ivars().route.borrow().clone();
                self.show(r);
            }
            "addon_dearrow" => self.views().grid.reloadData(),
            "theme" | "appearance" | "accent" | "text_size" => self.restyle_in_place(),
            "theme_preset" => {
                let (old, scale) = (pal(), crate::fonts::scale());
                if crate::background::active() != crate::background::showing() {
                    self.rebuild();
                    crate::settings::restyle(self.mtm(), old, scale);
                } else {
                    self.restyle_in_place();
                }
                self.views().grid.reloadData();
            }
            "font" | "contrast_boost" | "window_background" | "chips_bar" | "background"
            | "background_builtin" | "background_picture" | "background_dim"
            | "background_blur" | "*" => self.rebuild(),
            "shorts_on_home" => {
                self.load_shelf();
                if *self.ivars().route.borrow() == Route::Home {
                    self.views().grid.reloadData();
                }
            }
            "history_retention" => self.prune_history(),
            "app_icon" => crate::appicon::apply(self.mtm()),
            "memory_meter" => self.update_memory_meter(),
            k if k.starts_with("sidebar_show_")
                || k.starts_with("sidebar_pin_")
                || k == "sidebar_order" =>
            {
                self.relayout()
            }
            "show_avatar" | "show_views" | "show_age" | "show_duration" | "thumb_radius"
            | "title_lines" => {
                self.views().grid.reloadData();
                self.views().layout.invalidateLayout();
            }
            "density" | "videos_per_row" | "card_size" | "list_view" => {
                self.apply_theme();
                self.views().layout.setMinimumLineSpacing(gap_y());
                self.relayout();
            }
            "sidebar_collapsed" => {
                self.ivars()
                    .collapsed
                    .set(state::get::<mica_core::settings::SidebarCollapsed>());
                self.relayout();
            }
            _ => {}
        }
    }

    /// Recolour and re-font the built views instead of building them again; a missing
    /// window or an active background picture falls back to `rebuild`.
    fn restyle_in_place(&self) {
        let (old, old_scale) = (pal(), crate::fonts::scale());
        let Some(v) = self.ivars().v.borrow().clone() else {
            return self.rebuild();
        };
        self.apply_theme();
        if let Some(w) = self.ivars().window.get() {
            w.setBackgroundColor(Some(&color(pal().bg)));
        }
        restyle::restyle(self.mtm(), &[&v.root], old, old_scale);
        crate::settings::restyle(self.mtm(), old, old_scale);
        crate::background::sync(&v.root);
        self.style_nav();
        self.style_chips();
        self.style_filters();
        v.layout.setMinimumLineSpacing(gap_y());
        self.relayout();
        v.layout.invalidateLayout();
    }

    /// Build every view again in the current palette and show the same screen.
    fn rebuild(&self) {
        self.apply_theme();
        let Some(window) = self.ivars().window.get() else {
            return;
        };
        let old = self.views();
        let (status, retry, y) = (
            old.status.stringValue(),
            old.retry.isHidden(),
            old.scroll.contentView().bounds().origin.y,
        );
        let v = Rc::new(self.build_views(self.mtm()));
        window.setBackgroundColor(Some(&color(pal().bg)));
        window.setContentView(Some(&v.root));
        crate::background::sync(&v.root);
        *self.ivars().v.borrow_mut() = Some(v);
        // Flip the remembered rail state so the next layout restyles the new nav rows.
        self.ivars().rail_shown.set(!self.ivars().rail_shown.get());
        self.style_chips();
        self.style_filters();
        let r = self.ivars().route.borrow().clone();
        if !self.keeps_data(&r) {
            self.show(r);
            return;
        }
        // Look settings only repaint: the items and cached images stay, no request is made.
        let v = self.views();
        v.chip_bar
            .setHidden(!matches!(r, Route::Home) || !state::get::<mica_core::settings::ChipsBar>());
        v.filters.setHidden(!matches!(r, Route::Search(_)));
        match &r {
            Route::Channel(_) => {
                if let Some(page) = self.ivars().head_page.borrow().as_ref() {
                    crate::channel::fill_head(self, page);
                }
                v.head.setHidden(false);
            }
            Route::Page(i) if crate::pages::has_head(*i) => {
                self.subscriptions_head();
                v.head.setHidden(false);
            }
            _ => v.head.setHidden(true),
        }
        if let Route::Search(q) = &r {
            v.field.setStringValue(&NSString::from_str(q));
        }
        v.scroll.setHidden(false);
        self.show_status(&status.to_string(), !retry);
        self.style_nav();
        self.relayout();
        v.grid.reloadData();
        self.ivars().pending_y.set(Some(y));
        self.restore_scroll();
    }

    /// Screens that are only a grid of the loaded items, so a palette change can keep them.
    fn keeps_data(&self, r: &Route) -> bool {
        match r {
            Route::Home | Route::Search(_) | Route::Playlist(_) => true,
            Route::Channel(_) => self.ivars().head_page.borrow().is_some(),
            Route::Page(i) => {
                crate::pages::has_head(*i)
                    || matches!(SIDE[*i], Side::Item(n, ..)
                        if n == "Trending" || data::TOPICS.iter().any(|t| t.0 == n))
            }
            _ => false,
        }
    }

    pub(crate) fn target(&self) -> Option<&AnyObject> {
        Some(self.as_ref())
    }

    fn build(&self) {
        let mtm = self.mtm();
        let app = NSApplication::sharedApplication(mtm);
        // Test hooks exist only in debug builds or with `--features test-hooks`, never in
        // a release bundle (security review).
        let test = cfg!(any(debug_assertions, feature = "test-hooks"))
            && std::env::var_os("MICA_TEST_WINDOW").is_some();
        app.setActivationPolicy(if test {
            NSApplicationActivationPolicy::Accessory
        } else {
            NSApplicationActivationPolicy::Regular
        });
        self.apply_theme();
        crate::appicon::apply(mtm);
        self.ivars()
            .collapsed
            .set(state::get::<mica_core::settings::SidebarCollapsed>());
        app.setMainMenu(Some(&crate::menus::main_menu(mtm)));

        let style = NSWindowStyleMask::Titled
            | NSWindowStyleMask::Closable
            | NSWindowStyleMask::Miniaturizable
            | NSWindowStyleMask::Resizable
            | NSWindowStyleMask::FullSizeContentView;
        // SAFETY: a fresh window; released-when-closed is turned off just below.
        let window = unsafe {
            NSWindow::initWithContentRect_styleMask_backing_defer(
                NSWindow::alloc(mtm),
                NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(1440.0, 900.0)),
                style,
                NSBackingStoreType::Buffered,
                false,
            )
        };
        // SAFETY: the window is owned by `Ivars::window`, not released by AppKit.
        unsafe { window.setReleasedWhenClosed(false) };
        window.setTitle(ns_string!("Mica"));
        window.setTitleVisibility(NSWindowTitleVisibility::Hidden);
        window.setTitlebarAppearsTransparent(true);
        // An empty unified toolbar makes the title bar 52 pt tall, which centres the
        // traffic lights on the 56 pt top bar.
        let toolbar = NSToolbar::initWithIdentifier(NSToolbar::alloc(mtm), ns_string!("main"));
        window.setToolbar(Some(&toolbar));
        window.setToolbarStyle(NSWindowToolbarStyle::Unified);
        // Plan §4 / review E-4: small enough for split view on a 13-inch MacBook.
        window.setContentMinSize(NSSize::new(720.0, 480.0));
        window.setBackgroundColor(Some(&color(pal().bg)));
        window.setDelegate(Some(ProtocolObject::from_ref(self)));

        let v = self.build_views(mtm);
        window.setContentView(Some(&v.root));
        crate::background::sync(&v.root);
        // SAFETY: all three views live in this window's view tree.
        unsafe {
            window.setInitialFirstResponder(Some(&v.field));
            v.field.setNextKeyView(Some(&v.grid));
            v.grid.setNextKeyView(Some(&v.field));
        }
        *self.ivars().v.borrow_mut() = Some(Rc::new(v));
        let _ = self.ivars().window.set(window.clone());
        self.style_chips();
        self.style_filters();
        self.watch_swipes();
        crate::hover::attach(mtm, &window);
        self.watch_settings();
        self.start_memory_meter();

        if test {
            // Test windows never pop up or take focus (AGENTS.md rule 2): sit below the
            // desktop, never activate, and print the id for `screencapture -l`.
            window.setLevel(-2147483623 - 1); // kCGDesktopWindowLevel - 1
            // `MICA_TEST_SIZE=720x480` checks layouts at other sizes without a resize drag.
            if let Some((w, h)) = std::env::var("MICA_TEST_SIZE")
                .ok()
                .and_then(|s| {
                    s.split_once('x')
                        .map(|(w, h)| (w.parse().ok(), h.parse().ok()))
                })
                .and_then(|(w, h)| w.zip(h))
            {
                window.setContentSize(NSSize::new(w, h));
            }
            window.orderBack(None);
            println!("MICA_WINDOW_ID={}", window.windowNumber());
        } else {
            window.center();
            window.makeKeyAndOrderFront(None);
            #[allow(deprecated)]
            app.activateIgnoringOtherApps(true);
        }
    }

    fn build_views(&self, mtm: MainThreadMarker) -> Views {
        let t = self.target();
        // SAFETY: `init` on a freshly allocated object of this class.
        let root: Retained<RootView> = unsafe { msg_send![RootView::alloc(mtm), init] };
        root.setWantsLayer(true);
        if let Some(l) = root.layer() {
            l.setBackgroundColor(Some(&color(pal().bg).CGColor()));
        }

        // Top bar.
        let top = flip(mtm, None, 0.0);
        crate::background::soften(&top, pal().bg);
        let menu = icon_button(
            mtm,
            icons::MENU,
            "Show or hide sidebar",
            t,
            sel!(toggleSidebar:),
        );
        let logo = NSImageView::new(mtm);
        logo.setImage(logo_image().as_deref());
        logo.setImageScaling(NSImageScaling::ScaleProportionallyUpOrDown);
        logo.setAccessibilityLabel(Some(ns_string!("Mica")));
        let name = label(mtm, "Mica", 18.0, true, pal().ink);
        // Clicking the logo or name goes Home; sidebar index 0 is Home.
        let home = text_button(mtm, "", t, sel!(navClicked:));
        home.setTransparent(true);
        home.setTag(0);
        home.setAccessibilityLabel(Some(ns_string!("Home")));
        let pill = flip(mtm, Some(pal().bg), 20.0);
        if let Some(l) = pill.layer() {
            l.setBorderWidth(1.0);
            l.setBorderColor(Some(&color(pal().line).CGColor()));
            l.setMasksToBounds(true);
        }
        let field = NSTextField::new(mtm);
        field.setBordered(false);
        field.setDrawsBackground(false);
        field.setFocusRingType(NSFocusRingType::None);
        field.setFont(Some(&font(14.0, false)));
        field.setTextColor(Some(&color(pal().ink)));
        field.setPlaceholderAttributedString(Some(&attributed("Search", 14.0, false, pal().mute)));
        field.setAccessibilityLabel(Some(ns_string!("Search YouTube")));
        // SAFETY: the delegate (target and text-field delegate) outlives the field, and
        // `runSearch:` is one of its methods.
        unsafe {
            field.setTarget(t);
            field.setAction(Some(sel!(runSearch:)));
            field.setDelegate(Some(ProtocolObject::from_ref(self)));
        }
        let go = icon_button(mtm, icons::SEARCH, "Search", t, sel!(runSearch:));
        go.setWantsLayer(true);
        if let Some(l) = go.layer() {
            l.setBackgroundColor(Some(&color(pal().soft).CGColor()));
        }
        let divider = flip(mtm, Some(pal().line), 0.0);
        pill.addSubview(&field);
        pill.addSubview(&go);
        pill.addSubview(&divider);
        let suggest = flip(mtm, Some(pal().soft), 12.0);
        suggest.setHidden(true);
        // SAFETY: framework constants, only read.
        suggest.setAccessibilityRole(Some(unsafe { NSAccessibilityListRole }));
        suggest.setAccessibilityLabel(Some(ns_string!("Search suggestions")));
        let downloads = icon_button(mtm, icons::DOWNLOADS, "Downloads", t, sel!(showDownloads:));
        let customize = icon_button(mtm, icons::CUSTOMIZE, "Customize", t, sel!(showCustomize:));
        for v in [
            &*menu as &NSView,
            &logo,
            &name,
            &home,
            &pill,
            &downloads,
            &customize,
        ] {
            top.addSubview(v);
        }

        // Sidebar.
        let side_doc = flip(mtm, Some(pal().bg), 0.0);
        crate::background::soften(&side_doc, pal().bg);
        let mut side = Vec::new();
        for (i, entry) in SIDE.iter().enumerate() {
            let row = flip(mtm, None, 10.0);
            match *entry {
                Side::Item(text, svg, _) => {
                    // The fill is still rounded; labels in the rail may overhang it.
                    if let Some(l) = row.layer() {
                        l.setMasksToBounds(false);
                    }
                    row.addSubview(&icons::view(mtm, svg, 20.0, &color(pal().ink).CGColor()));
                    row.addSubview(&label(mtm, text, 14.0, false, pal().ink));
                    let hit = text_button(mtm, "", t, sel!(navClicked:));
                    hit.setTransparent(true);
                    hit.setTag(i as NSInteger);
                    hit.setAccessibilityLabel(Some(&NSString::from_str(text)));
                    row.addSubview(&hit);
                }
                Side::Header(text) => row.addSubview(&label(mtm, text, 15.0, true, pal().ink)),
                Side::Rule => {
                    row.setWantsLayer(true);
                    if let Some(l) = row.layer() {
                        l.setBackgroundColor(Some(&color(pal().line).CGColor()));
                    }
                }
            }
            side_doc.addSubview(&row);
            side.push(row);
        }
        let side_scroll = NSScrollView::new(mtm);
        side_scroll.setDocumentView(Some(&side_doc));
        side_scroll.setDrawsBackground(false);
        // The unified toolbar would otherwise inset the rail 16 pt and show the background as a bar.
        side_scroll.setAutomaticallyAdjustsContentInsets(false);
        side_scroll.setContentInsets(objc2_foundation::NSEdgeInsets {
            top: 0.0,
            left: 0.0,
            bottom: 0.0,
            right: 0.0,
        });
        // No scroller: it would take 15 pt of the 72 pt rail; wheel and trackpad still scroll.
        side_scroll.setHasVerticalScroller(false);

        // Chip bar (Home only).
        let chip_bar = flip(mtm, Some(pal().bg), 0.0);
        crate::background::soften(&chip_bar, pal().bg);
        // SAFETY: framework constants, only read.
        chip_bar.setAccessibilityRole(Some(unsafe { NSAccessibilityRadioGroupRole }));
        chip_bar.setAccessibilityLabel(Some(ns_string!("Topics")));
        let chips: Vec<_> = CHIPS
            .iter()
            .enumerate()
            .map(|(i, c)| {
                let b = text_button(mtm, c, t, sel!(chipClicked:));
                b.setWantsLayer(true);
                if let Some(l) = b.layer() {
                    l.setCornerRadius(8.0);
                }
                b.setTag(i as NSInteger);
                // SAFETY: framework constants, only read.
                b.setAccessibilityRole(Some(unsafe { NSAccessibilityRadioButtonRole }));
                chip_bar.addSubview(&b);
                b
            })
            .collect();

        // Search filters (Search only).
        let filters = flip(mtm, Some(pal().bg), 0.0);
        crate::background::soften(&filters, pal().bg);
        filters.setHidden(true);
        // SAFETY: framework constants, only read.
        filters.setAccessibilityRole(Some(unsafe { NSAccessibilityRadioGroupRole }));
        filters.setAccessibilityLabel(Some(ns_string!("Search filters")));
        let filter_chips: Vec<_> = SEARCH_FILTERS
            .iter()
            .enumerate()
            .map(|(i, (name, kind))| {
                let b = text_button(mtm, name, t, sel!(filterClicked:));
                b.setWantsLayer(true);
                if let Some(l) = b.layer() {
                    l.setCornerRadius(8.0);
                }
                b.setTag(i as NSInteger);
                // SAFETY: framework constants, only read.
                b.setAccessibilityRole(Some(unsafe { NSAccessibilityRadioButtonRole }));
                b.setAccessibilityLabel(Some(&NSString::from_str(name)));
                if let Err(when) = kind {
                    dim(&b, when);
                }
                filters.addSubview(&b);
                b
            })
            .collect();

        // Channel header (Channel only), filled in `fill_head`.
        let head = flip(mtm, Some(pal().bg), 0.0);
        crate::background::soften(&head, pal().bg);

        // Grid.
        let layout = NSCollectionViewFlowLayout::new(mtm);
        layout.setMinimumInteritemSpacing(GAP_X);
        layout.setMinimumLineSpacing(gap_y());
        layout.setSectionInset(NSEdgeInsets {
            top: 12.0,
            left: PAD,
            bottom: 40.0,
            right: PAD,
        });
        // SAFETY: `init` on a freshly allocated object of this class.
        let grid: Retained<GridView> = unsafe { msg_send![GridView::alloc(mtm), init] };
        grid.setCollectionViewLayout(Some(&layout));
        // SAFETY: `CardItem` is an NSCollectionViewItem subclass; the delegate (data source
        // and delegate) outlives the grid.
        unsafe {
            grid.registerClass_forItemWithIdentifier(
                Some(CardItem::class()),
                &NSString::from_str(CARD_ID),
            );
            grid.registerClass_forItemWithIdentifier(
                Some(ShelfItem::class()),
                &NSString::from_str(SHELF_ID),
            );
            grid.setDataSource(Some(ProtocolObject::from_ref(self)));
            grid.setDelegate(Some(ProtocolObject::from_ref(self)));
        }
        grid.setSelectable(true);
        grid.setBackgroundColors(Some(&NSArray::from_retained_slice(&[
            crate::background::panel(pal().bg),
        ])));
        grid.setAccessibilityLabel(Some(ns_string!("Videos")));
        let scroll = NSScrollView::new(mtm);
        scroll.setDocumentView(Some(&grid));
        scroll.setHasVerticalScroller(true);
        scroll.setBackgroundColor(&color(pal().bg));
        scroll.setDrawsBackground(!crate::background::active());

        let watch_scroll = NSScrollView::new(mtm);
        watch_scroll.setHasVerticalScroller(true);
        watch_scroll.setBackgroundColor(&color(pal().bg));
        watch_scroll.setHidden(true);

        let status = label(mtm, "", 14.0, false, pal().mute);
        status.setAlignment(NSTextAlignment::Center);
        let retry = pill_button(mtm, "Try again", t, sel!(retry:), false);
        retry.setHidden(true);
        let toast = label(mtm, "", 14.0, true, pal().bg);
        toast.setAlignment(NSTextAlignment::Center);
        toast.setDrawsBackground(true);
        toast.setBackgroundColor(Some(&color(pal().ink)));
        toast.setWantsLayer(true);
        if let Some(l) = toast.layer() {
            l.setCornerRadius(18.0);
            l.setMasksToBounds(true);
        }
        toast.setHidden(true);
        let meter = label(mtm, "", 12.0, false, pal().mute);
        meter.setAccessibilityLabel(Some(ns_string!("Memory used by Mica")));
        let browser = pill_button(mtm, "Open in browser", t, sel!(openInBrowser:), false);
        browser.setHidden(true);
        let another = pill_button(mtm, "Try another way", t, sel!(laterNote:), true);
        dim(
            &another,
            "Other ways to reach YouTube arrive with playback in the next build",
        );
        another.setHidden(true);
        let show_log = pill_button(mtm, "Show log", t, sel!(showLog:), false);
        show_log.setHidden(true);

        for v in [
            &*top as &NSView,
            &side_scroll,
            &chip_bar,
            &filters,
            &head,
            &scroll,
            &watch_scroll,
            &status,
            &retry,
            &suggest,
            &toast,
            &meter,
            &browser,
            &another,
            &show_log,
        ] {
            root.addSubview(v);
        }
        Views {
            root,
            top,
            menu,
            logo,
            name,
            home,
            pill,
            field,
            go,
            suggest,
            downloads,
            customize,
            side_scroll,
            side_doc,
            side,
            chip_bar,
            chips,
            filters,
            filter_chips,
            head,
            scroll,
            grid,
            layout,
            watch_scroll,
            status,
            retry,
            toast,
            meter,
            browser,
            another,
            show_log,
        }
    }

    pub(crate) fn relayout(&self) {
        let Some(v) = self.ivars().v.borrow().clone() else {
            return;
        };
        let NSSize {
            width: w,
            height: h,
        } = v.root.bounds().size;
        let collapsed = self.rail(w);
        if collapsed != self.ivars().rail_shown.replace(collapsed) {
            self.style_nav();
        }
        let sw = if collapsed { RAIL } else { SIDEBAR };

        self.refresh_skeleton();
        // Top bar: controls start after the traffic lights.
        v.top.setFrame(rect(0.0, 0.0, w, TOP_BAR));
        let lx = 80.0;
        v.menu.setFrame(rect(lx, 8.0, 40.0, 40.0));
        v.logo.setFrame(rect(lx + 52.0, 13.0, 30.0, 30.0));
        v.name.sizeToFit();
        let nh = v.name.frame().size.height;
        v.name
            .setFrame(rect(lx + 90.0, (TOP_BAR - nh) / 2.0, 60.0, nh));
        v.home.setFrame(rect(lx + 52.0, 8.0, 98.0, 40.0));
        v.customize.setFrame(rect(w - 16.0 - 40.0, 8.0, 40.0, 40.0));
        v.downloads.setFrame(rect(w - 16.0 - 84.0, 8.0, 40.0, 40.0));
        let pw = (w - 2.0 * (lx + 170.0)).clamp(200.0, 620.0);
        let px = (w - pw) / 2.0;
        v.pill.setFrame(rect(px, 8.0, pw, 40.0));
        v.field.setFrame(rect(16.0, 11.0, pw - 54.0 - 24.0, 18.0));
        v.go.setFrame(rect(pw - 54.0, 0.0, 54.0, 40.0));
        if let Some(i) = v.go.subviews().iter().next() {
            i.setFrameOrigin(NSPoint::new(17.0, 10.0));
        }
        if let Some(d) = v.pill.subviews().iter().nth(2) {
            d.setFrame(rect(pw - 55.0, 0.0, 1.0, 40.0));
        }
        let rows = v.suggest.subviews().count() as f64;
        v.suggest
            .setFrame(rect(px, 52.0, pw - 64.0, rows * 36.0 + 12.0));

        // Sidebar.
        let mut y = 4.0;
        for (row, entry) in side_order().into_iter().map(|k| (&v.side[k], SIDE[k])) {
            let subs = row.subviews();
            let sub = |k: usize| subs.iter().nth(k);
            match entry {
                Side::Item(name, _, in_rail) => {
                    let visible = (!collapsed || in_rail) && !side_hidden(name);
                    row.setHidden(!visible);
                    if !visible {
                        continue;
                    }
                    let (Some(icon), Some(text), Some(hit)) = (sub(0), sub(1), sub(2)) else {
                        continue;
                    };
                    let text = text.downcast::<NSTextField>().ok();
                    let th = text.as_ref().map_or(18.0, |t| t.frame().size.height);
                    if collapsed {
                        // The label may be wider than the row (it is not clipped, see
                        // `build_views`): centre it on the whole rail.
                        row.setFrame(rect(2.0, y, RAIL - 4.0, 68.0));
                        icon.setFrame(rect((RAIL - 4.0 - 20.0) / 2.0, 14.0, 20.0, 20.0));
                        if let Some(t) = &text {
                            t.setAlignment(NSTextAlignment::Center);
                            t.setFrame(rect(-2.0, 42.0, RAIL, th));
                        }
                        hit.setFrame(rect(0.0, 0.0, RAIL - 4.0, 68.0));
                        y += 68.0;
                    } else {
                        row.setFrame(rect(12.0, y, SIDEBAR - 24.0, 40.0));
                        icon.setFrame(rect(12.0, 10.0, 20.0, 20.0));
                        if let Some(t) = &text {
                            t.setAlignment(NSTextAlignment::Left);
                            t.setFrame(rect(48.0, (40.0 - th) / 2.0, SIDEBAR - 24.0 - 60.0, th));
                        }
                        hit.setFrame(rect(0.0, 0.0, SIDEBAR - 24.0, 40.0));
                        y += 40.0;
                    }
                }
                Side::Header(name) => {
                    row.setHidden(collapsed || (name == "Explore" && side_hidden("Trending")));
                    if !collapsed && !(name == "Explore" && side_hidden("Trending")) {
                        row.setFrame(rect(12.0, y, SIDEBAR - 24.0, 34.0));
                        if let Some(t) = sub(0) {
                            t.setFrame(rect(12.0, 8.0, SIDEBAR - 48.0, 20.0));
                        }
                        y += 34.0;
                    }
                }
                Side::Rule => {
                    row.setHidden(collapsed);
                    if !collapsed {
                        row.setFrame(rect(12.0, y + 12.0, SIDEBAR - 24.0, 1.0));
                        y += 25.0;
                    }
                }
            }
        }
        v.side_scroll.setFrame(rect(0.0, TOP_BAR, sw, h - TOP_BAR));
        let clip = v.side_scroll.contentSize();
        v.side_doc
            .setFrame(rect(0.0, 0.0, clip.width, y.max(clip.height)));

        // Content: chips or channel header above the grid, or the watch page.
        let cw = w - sw;
        let route = self.ivars().route.borrow().clone();
        let above = match route {
            Route::Home if !state::get::<mica_core::settings::ChipsBar>() => 0.0,
            Route::Home | Route::Search(_) => CHIP_BAR_H,
            Route::Channel(_) => crate::channel::head_height(&v.head, cw),
            Route::Page(i) if crate::pages::has_head(i) => crate::pages::HEAD_H,
            _ => 0.0,
        };
        for (bar, chips) in [(&v.chip_bar, &v.chips), (&v.filters, &v.filter_chips)] {
            bar.setFrame(rect(sw, TOP_BAR, cw, CHIP_BAR_H));
            let mut x = PAD;
            for c in chips {
                let tw = c.attributedTitle().size().width.ceil();
                c.setFrame(rect(x, 12.0, tw + 24.0, CHIP_H));
                x += tw + 24.0 + 12.0;
            }
        }
        v.head.setFrame(rect(sw, TOP_BAR, cw, above));
        if matches!(route, Route::Channel(_)) {
            crate::channel::layout_head(&v.head, cw);
        }
        let ch = h - TOP_BAR - above;
        v.scroll.setFrame(rect(sw, TOP_BAR + above, cw, ch));
        v.layout.invalidateLayout();
        if self.shelf_slot() != self.ivars().shelf_slot_seen.get() {
            v.grid.reloadData();
        }
        self.size_cache(cw, ch);
        v.watch_scroll.setFrame(rect(sw, TOP_BAR, cw, h - TOP_BAR));
        if !v.watch_scroll.isHidden() {
            if crate::shorts::active() {
                crate::shorts::relayout(v.watch_scroll.contentSize());
            } else {
                self.layout_watch();
            }
            self.layout_history();
        }
        v.status.setFrame(rect(
            sw + PAD,
            TOP_BAR + above + ch / 3.0,
            cw - 2.0 * PAD,
            20.0,
        ));
        v.meter.setFrame(rect(24.0, h - 32.0, SIDEBAR - 48.0, 18.0));
        // The error row: [Try another way] [Try again] [Open in browser] [Show log], the
        // visible ones centred.
        let row: Vec<&NSButton> = [&v.another, &v.retry, &v.browser, &v.show_log]
            .into_iter()
            .map(|b| &**b)
            .filter(|b| !b.isHidden())
            .collect();
        let widths: Vec<f64> = row
            .iter()
            .map(|b| b.attributedTitle().size().width.ceil() + 32.0)
            .collect();
        let total = widths.iter().sum::<f64>() + 8.0 * widths.len().saturating_sub(1) as f64;
        let mut bx = sw + (cw - total) / 2.0;
        for (b, w) in row.iter().zip(widths) {
            b.setFrame(rect(bx, TOP_BAR + above + ch / 3.0 + 36.0, w, 36.0));
            bx += w + 8.0;
        }
    }

    /// The rail shows when the user collapsed the sidebar or the window is 760 pt or
    /// narrower (the prototype's breakpoint).
    fn rail(&self, window_w: f64) -> bool {
        self.ivars().collapsed.get() || window_w <= 760.0
    }

    /// Fonts and fills for the nav rows; only on navigation or rail changes, never per
    /// resize step (review G-9).
    fn style_nav(&self) {
        let nav = self.ivars().route.borrow().nav();
        let rail = self.ivars().rail_shown.get();
        for (k, row) in self.views().side.iter().enumerate() {
            if !matches!(SIDE[k], Side::Item(..)) {
                continue;
            }
            let on = nav == Some(k);
            row.setWantsLayer(true);
            if let Some(l) = row.layer() {
                let fill = on.then(|| color(pal().soft).CGColor());
                l.setBackgroundColor(fill.as_deref());
            }
            if let Some(t) = row
                .subviews()
                .iter()
                .nth(1)
                .and_then(|t| t.downcast::<NSTextField>().ok())
            {
                t.setFont(Some(&font(if rail { 10.0 } else { 14.0 }, on)));
                t.sizeToFit();
                if rail && t.frame().size.width > RAIL - 2.0 {
                    t.setFont(Some(&font(9.0, on)));
                    t.sizeToFit();
                }
            }
            if let Some(hit) = row.subviews().iter().nth(2) {
                hit.setAccessibilitySelected(on);
            }
        }
    }

    // ---- Router ----

    /// Go to `route`, remembering where we were (back) and clearing forward.
    /// Navigate with the main window raised first (the caller may be Settings or the ⌘K bar).
    pub(crate) fn navigate_front(&self, route: Route) {
        if let Some(w) = self.ivars().window.get()
            && std::env::var_os("MICA_TEST_WINDOW").is_none()
        {
            w.makeKeyAndOrderFront(None);
        }
        self.navigate(route);
    }

    pub(crate) fn navigate(&self, route: Route) {
        let y = self.scroll_y();
        let prev = self.ivars().route.replace(route.clone());
        if self.built() && prev != route {
            push_capped(
                &mut self.ivars().back.borrow_mut(),
                Visit { route: prev, y },
            );
            self.ivars().fwd.borrow_mut().clear();
        }
        self.ivars().pending_y.set(None);
        self.show(route);
    }

    /// -1 back, +1 forward; the screen comes back at the scroll offset it was left at.
    pub(crate) fn go(&self, step: i32) {
        let (from, to) = if step < 0 {
            (&self.ivars().back, &self.ivars().fwd)
        } else {
            (&self.ivars().fwd, &self.ivars().back)
        };
        let Some(visit) = from.borrow_mut().pop() else {
            return;
        };
        let y = self.scroll_y();
        let cur = self.ivars().route.replace(visit.route.clone());
        push_capped(&mut to.borrow_mut(), Visit { route: cur, y });
        self.ivars().pending_y.set(Some(visit.y));
        self.show(visit.route);
    }

    fn active_scroll(&self) -> Retained<NSScrollView> {
        let v = self.views();
        if v.watch_scroll.isHidden() {
            v.scroll.clone()
        } else {
            v.watch_scroll.clone()
        }
    }

    fn scroll_y(&self) -> f64 {
        if self.built() {
            self.active_scroll().contentView().bounds().origin.y
        } else {
            0.0
        }
    }

    /// Apply the offset saved for Back or Forward, once the content is there.
    pub(crate) fn restore_scroll(&self) {
        let Some(y) = self.ivars().pending_y.take() else {
            return;
        };
        let s = self.active_scroll();
        if let Some(doc) = s.documentView() {
            doc.layoutSubtreeIfNeeded();
        }
        let clip = s.contentView();
        clip.scrollToPoint(NSPoint::new(0.0, y));
        s.reflectScrolledClipView(&clip);
    }

    /// Two-finger horizontal swipe goes back or forward when the system setting allows
    /// it, like Safari (plan §4 "Navigation").
    fn watch_swipes(&self) {
        let block = block2::RcBlock::new(|e: std::ptr::NonNull<NSEvent>| -> *mut NSEvent {
            // SAFETY: AppKit passes a valid event for the monitor's duration.
            let ev = unsafe { e.as_ref() };
            guard(|| crate::with_app(|d| d.on_scroll(ev)));
            e.as_ptr()
        });
        // SAFETY: the handler returns the event it was given (never null), as required.
        let m = unsafe {
            NSEvent::addLocalMonitorForEventsMatchingMask_handler(NSEventMask::ScrollWheel, &block)
        };
        if let Some(m) = m {
            let _ = self.ivars().swipe_monitor.set(m);
        }
    }

    fn on_scroll(&self, e: &NSEvent) {
        if !e.hasPreciseScrollingDeltas() || !NSEvent::isSwipeTrackingFromScrollEventsEnabled() {
            return;
        }
        let x = &self.ivars().swipe_x;
        let phase = e.phase();
        if phase.contains(NSEventPhase::Began) {
            x.set(0.0);
        } else if phase.contains(NSEventPhase::Changed) {
            if e.scrollingDeltaY().abs() < e.scrollingDeltaX().abs() {
                x.set(x.get() + e.scrollingDeltaX());
            }
        } else if phase.contains(NSEventPhase::Ended) {
            match swipe_step(x.replace(0.0)) {
                0 => {}
                step => self.go(step),
            }
        }
    }

    /// Build the screen for `route`. The previous screen's data and images go: only the
    /// route values stay in the back list.
    fn show(&self, route: Route) {
        *self.ivars().route.borrow_mut() = route.clone();
        let v = self.views();
        self.next_generation();
        self.ivars().items.borrow_mut().clear();
        self.ivars().grid_kind.set(crate::pages::GridKind::Videos);
        self.ivars().playlist_ids.borrow_mut().clear();
        self.set_empty_line("No videos here.");
        v.grid.reloadData();
        if crate::shorts::active() {
            v.watch_scroll.setHasVerticalScroller(true);
            v.watch_scroll
                .setVerticalScrollElasticity(NSScrollElasticity::Automatic);
        }
        crate::shorts::stop();
        self.close_watch();
        v.browser.setHidden(true);
        v.another.setHidden(true);
        v.show_log.setHidden(true);
        crate::channel::clear_head(&v.head);
        self.ivars().head_page.take();
        self.purge_images();
        v.chip_bar.setHidden(
            !matches!(route, Route::Home) || !state::get::<mica_core::settings::ChipsBar>(),
        );
        v.filters.setHidden(!matches!(route, Route::Search(_)));
        v.head.setHidden(!match &route {
            Route::Channel(_) => true,
            Route::Page(i) => crate::pages::has_head(*i),
            _ => false,
        });
        v.scroll.setHidden(false);
        if !matches!(route, Route::Search(_)) {
            v.field.setStringValue(ns_string!(""));
        }
        self.style_nav();
        self.relayout();
        match route {
            Route::Home => self.load_home(),
            Route::Search(q) => {
                v.field.setStringValue(&NSString::from_str(&q));
                self.remember_search(&q);
                self.style_filters();
                let params = SEARCH_FILTERS[self.ivars().filter.get()].1.ok().flatten();
                self.load_grid(
                    async move { data::search_with(&q, params).await.map(|f| f.videos) },
                );
            }
            Route::Channel(id) => self.load_channel(id),
            Route::Watch(id) => {
                v.scroll.setHidden(true);
                self.load_watch(id);
            }
            Route::Shorts(id) => {
                v.scroll.setHidden(true);
                crate::shorts::open(self, &id);
            }
            Route::Page(i) => self.show_page(i),
            Route::Playlist(id) => self.load_playlist(id, "This playlist is empty."),
        }
    }

    fn show_page(&self, i: usize) {
        let Side::Item(name, ..) = SIDE[i] else {
            return;
        };
        if self.show_library(name) {
            return;
        }
        let topic = data::TOPICS.iter().find(|(n, _)| *n == name).map(|t| t.1);
        if let Some(id) = topic {
            self.load_grid(async move { data::topic(id).await.map(|f| f.videos) });
        } else if name == "Trending" {
            // shortcut: YouTube removed its Trending page in 2025; a "trending" search
            // stands in until Explore gets its own source.
            self.load_grid(async { data::search("trending").await.map(|f| f.videos) });
        } else {
            // Milestone B builds these screens.
            self.show_status(&format!("{name} arrives later in this build."), false);
        }
    }

    /// Home: the latest from subscribed channels, else the topic channels (spec "Data");
    /// a chip browses or searches its topic.
    fn load_home(&self) {
        let chip = self.ivars().chip.get();
        self.ivars().more_topics.borrow_mut().clear();
        self.prune_history();
        if chip > 0 {
            let name = CHIPS[chip];
            // Chips that are topic channels browse them; the rest search.
            if let Some((_, id)) = data::TOPICS.iter().find(|(n, _)| *n == name) {
                self.load_grid(async move { data::topic(id).await.map(|f| f.videos) });
            } else {
                let q = name.to_lowercase();
                self.load_grid(async move { data::search(&q).await.map(|f| f.videos) });
            }
            return;
        }
        let generation = self.ivars().generation.get();
        self.show_status("Loading videos…", false);
        self.show_stored_page("home", generation);
        state::with_store(
            |s| s.subscriptions(),
            move |d, subs| {
                if generation != d.ivars().generation.get() {
                    return;
                }
                if subs.as_ref().is_some_and(|s| !s.is_empty()) {
                    // Keeps "new since last time" and Subscriptions by date current.
                    crate::feedsync::refresh(|_, _| {});
                }
                use mica_core::settings::{HomeSubscriptions, HomeTopics};
                let sources: Vec<data::HomeSource> = match subs {
                    Some(subs) if !subs.is_empty() && state::get::<HomeSubscriptions>() => subs
                        .into_iter()
                        .map(|c| data::HomeSource::Channel(c.id))
                        .collect(),
                    _ if state::get::<HomeTopics>() || !state::get::<HomeSubscriptions>() => {
                        data::TOPICS
                            .iter()
                            .map(|t| data::HomeSource::Topic(t.1))
                            .collect()
                    }
                    _ => Vec::new(),
                };
                d.load_home_from(sources);
            },
        );
    }

    /// The stored list for `route` on screen at once, if there is one; the fresh load
    /// replaces it in place. Nothing is read back while private or paused.
    pub(crate) fn show_stored_page(&self, route: &'static str, generation: u64) {
        if !state::may_remember() {
            return;
        }
        state::with_store(
            move |s| s.page_get(route),
            move |d, page| {
                let Some(page) = page.flatten().filter(|p| !p.items.is_empty()) else {
                    return;
                };
                // A fresh answer that came first wins.
                if generation != d.ivars().generation.get() || !d.ivars().items.borrow().is_empty()
                {
                    return;
                }
                let items = page
                    .items
                    .into_iter()
                    .map(crate::pages::item_from_page)
                    .collect();
                d.show_videos(generation, Ok(items));
            },
        );
    }

    /// Keep the loaded list as the stored page for `route`.
    pub(crate) fn store_page(&self, route: &'static str, items: &[VideoItem]) {
        if !state::may_remember() || items.is_empty() {
            return;
        }
        let rows: Vec<_> = items.iter().map(crate::pages::page_from_item).collect();
        state::write(move |s| s.page_put(route, &rows));
    }

    /// Delete history older than the "Keep watch history" setting.
    fn prune_history(&self) {
        use mica_core::settings::{HistoryRetention, Retention};
        let days: i64 = match state::get::<HistoryRetention>() {
            Retention::Forever => return,
            Retention::Year => 365,
            Retention::Days90 => 90,
            Retention::Days30 => 30,
        };
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as i64);
        state::write(move |s| s.prune_history(now - days * 86_400_000));
    }

    /// Two sources first; the rest load as the grid nears its end. Each page parse leaves
    /// 2–3 MB of malloc residue (open bug), so five at launch broke the idle gate (50 MB).
    pub(crate) fn load_home_from(&self, mut sources: Vec<data::HomeSource>) {
        let rest = sources.split_off(sources.len().min(2));
        *self.ivars().more_topics.borrow_mut() = rest;
        let shorts = state::get::<mica_core::settings::ShortsOnHome>();
        self.load_shelf();
        self.load_grid(async move {
            let mut feeds = Vec::new();
            let mut last_err = None;
            for src in &sources {
                match data::home_videos(src).await {
                    Ok(v) => feeds.push(v),
                    Err(e) => {
                        eprintln!("mica: Home source: {}", data::err_kind(&e));
                        last_err = Some(e);
                    }
                }
            }
            match (feeds.is_empty(), last_err) {
                (true, Some(e)) => Err(e),
                _ => Ok(shorts_filtered(data::interleave(feeds), shorts)),
            }
        });
    }

    /// Append the next topic channel to Home when the grid nears its end.
    fn more_home(&self, shown: usize) {
        let near_end = shown + 6 >= self.ivars().items.borrow().len();
        if !near_end
            || self.ivars().fetching_more.get()
            || *self.ivars().route.borrow() != Route::Home
        {
            return;
        }
        let next = {
            let mut m = self.ivars().more_topics.borrow_mut();
            (!m.is_empty()).then(|| m.remove(0))
        };
        let Some(src) = next else { return };
        self.ivars().fetching_more.set(true);
        let generation = self.ivars().generation.get();
        crate::runtime().spawn(async move {
            let r = data::home_videos(&src).await;
            crate::on_main(move |d| d.on_more(generation, r));
        });
    }

    fn on_more(&self, generation: u64, r: Result<Vec<VideoItem>, YtError>) {
        self.ivars().fetching_more.set(false);
        if generation != self.ivars().generation.get() {
            return;
        }
        match r {
            Ok(more) => {
                {
                    let mut items = self.ivars().items.borrow_mut();
                    let seen: HashSet<String> = items.iter().map(|v| v.id.clone()).collect();
                    items.extend(more.into_iter().filter(|v| !seen.contains(&v.id)));
                }
                self.views().grid.reloadData();
                crate::release_free_memory_soon();
            }
            Err(e) => eprintln!("mica: more for Home: {}", data::err_kind(&e)),
        }
    }

    /// Run `fetch` on the runtime and show its videos in the grid; dropped if the user
    /// has moved on.
    fn load_grid(
        &self,
        fetch: impl Future<Output = Result<Vec<VideoItem>, YtError>> + Send + 'static,
    ) {
        let generation = self.ivars().generation.get();
        self.show_status("Loading videos…", false);
        crate::runtime().spawn(async move {
            slow_net().await;
            let r = fetch.await;
            crate::on_main(move |d| d.on_videos(generation, r));
        });
    }

    pub(crate) fn on_videos(&self, generation: u64, r: Result<Vec<VideoItem>, YtError>) {
        if generation != self.ivars().generation.get() {
            return;
        }
        crate::startup::home_ready();
        if *self.ivars().route.borrow() == Route::Home {
            crate::pages::report_start_time();
        }
        if *self.ivars().route.borrow() == Route::Home
            && self.ivars().chip.get() == 0
            && let Ok(items) = &r
        {
            self.store_page("home", items);
        }
        if state::get::<mica_core::settings::HideWatched>()
            && let Ok(items) = r
        {
            state::with_store(
                |s| s.history(5000),
                move |d, seen| {
                    let seen: std::collections::HashSet<String> = seen
                        .unwrap_or_default()
                        .into_iter()
                        .map(|h| h.video_id)
                        .collect();
                    let items = items
                        .into_iter()
                        .filter(|v| !seen.contains(&v.id))
                        .collect();
                    d.show_videos(generation, Ok(items));
                },
            );
            return;
        }
        self.show_videos(generation, r);
    }

    fn show_videos(&self, generation: u64, r: Result<Vec<VideoItem>, YtError>) {
        if generation != self.ivars().generation.get() {
            return;
        }
        match r {
            Ok(items) => {
                let empty = items.is_empty();
                *self.ivars().items.borrow_mut() = items;
                self.views().grid.reloadData();
                let line = self.ivars().empty_line.get();
                self.show_status(if empty { line } else { "" }, false);
                self.restore_scroll();
                crate::release_free_memory_soon();
            }
            Err(e) => self.show_error(&e),
        }
    }

    fn load_channel(&self, id: String) {
        let generation = self.ivars().generation.get();
        crate::channel::clear_head(&self.views().head);
        self.show_status("Loading channel…", false);
        crate::runtime().spawn(async move {
            slow_net().await;
            let r = data::channel(&id).await;
            crate::on_main(move |d| d.on_channel(generation, r));
        });
    }

    fn on_channel(&self, generation: u64, r: Result<ChannelPage, YtError>) {
        if generation != self.ivars().generation.get() {
            return;
        }
        match r {
            Ok(mut page) => {
                let mut videos = std::mem::take(&mut page.feed.videos);
                // The channel's own cards carry no channel name or avatar.
                for v in videos.iter_mut().filter(|v| v.channel.is_empty()) {
                    v.channel = page.title.clone();
                    v.avatar = page.avatar.clone();
                }
                crate::channel::fill_head(self, &page);
                *self.ivars().head_page.borrow_mut() = Some(page);
                self.relayout();
                self.on_videos(generation, Ok(videos));
            }
            Err(e) => self.show_error(&e),
        }
    }

    fn load_watch(&self, id: String) {
        let generation = self.ivars().generation.get();
        self.show_status("Loading video…", false);
        crate::runtime().spawn(async move {
            let r = data::watch(&id).await;
            crate::on_main(move |d| d.on_watch(generation, r));
        });
    }

    fn on_watch(&self, generation: u64, r: Result<WatchPage, YtError>) {
        if generation != self.ivars().generation.get() {
            return;
        }
        match r {
            Ok(page) => {
                self.show_status("", false);
                if state::may_remember() {
                    let row = video_row(&page);
                    state::write(move |s| s.add_history(&row, 0.0));
                }
                self.open_watch(page);
                self.restore_scroll();
            }
            Err(e) => self.show_error(&e),
        }
    }

    pub(crate) fn open_card(&self, i: usize) {
        if self.open_playlist_card(i) {
            return;
        }
        let item = self.ivars().items.borrow().get(i).cloned();
        if let Some(v) = item {
            let all = self.ivars().grid_kind.get() == crate::pages::GridKind::Shorts;
            if v.short || all {
                let feed: Vec<_> = self
                    .ivars()
                    .items
                    .borrow()
                    .iter()
                    .filter(|x| all || x.short)
                    .cloned()
                    .collect();
                crate::shorts::set_feed(feed);
                self.navigate(Route::Shorts(v.id));
                return;
            }
            self.navigate(Route::Watch(v.id));
        }
    }

    // ---- Search suggestions ----

    fn remember_search(&self, q: &str) {
        if state::get::<SearchHistoryPaused>() || !state::may_remember() {
            return;
        }
        let q = q.to_owned();
        state::write(move |s| s.record_search(&q));
    }

    /// Past searches starting with what is typed, then YouTube's suggestions when the
    /// user has switched them on (Settings → Privacy; off by default).
    fn update_suggestions(&self) {
        let typed = self.views().field.stringValue().to_string();
        let local = state::read_now(|s| s.recent_searches(typed.trim(), 8)).unwrap_or_default();
        self.show_suggestions(merge_suggestions(local.clone(), Vec::new(), &typed));
        let seq = self.ivars().suggest_seq.get() + 1;
        self.ivars().suggest_seq.set(seq);
        if typed.trim().is_empty() || !state::get::<SearchSuggestionsOnline>() {
            return;
        }
        crate::runtime().spawn(async move {
            let online = data::online_suggestions(typed.trim()).await;
            crate::on_main(move |d| {
                if d.ivars().suggest_seq.get() == seq {
                    d.show_suggestions(merge_suggestions(local, online, &typed));
                }
            });
        });
    }

    fn show_suggestions(&self, matches: Vec<String>) {
        let v = self.views();
        for old in v.suggest.subviews().iter() {
            old.removeFromSuperview();
        }
        for (i, q) in matches.iter().enumerate() {
            let b = text_button(self.mtm(), q, self.target(), sel!(pickSuggestion:));
            b.setAttributedTitle(&attributed(q, 14.0, false, pal().ink));
            b.setAlignment(NSTextAlignment::Left);
            b.setFrame(rect(16.0, 6.0 + i as f64 * 36.0, 400.0, 36.0));
            v.suggest.addSubview(&b);
        }
        v.suggest.setHidden(matches.is_empty());
        self.relayout();
    }

    /// A short line at the bottom of the window for 3 s, also read by VoiceOver.
    pub(crate) fn toast(&self, text: &str) {
        let v = self.views();
        v.toast.setStringValue(&NSString::from_str(text));
        let w = v.toast.attributedStringValue().size().width.ceil() + 40.0;
        let NSSize { width, height } = v.root.bounds().size;
        v.toast
            .setFrame(rect((width - w) / 2.0, height - 72.0, w, 36.0));
        v.toast.setHidden(false);
        announce(&v.toast, text);
        let shown = self.ivars().toast_seq.get() + 1;
        self.ivars().toast_seq.set(shown);
        crate::runtime().spawn(async move {
            tokio::time::sleep(std::time::Duration::from_secs(3)).await;
            crate::on_main(move |d| {
                if d.ivars().toast_seq.get() == shown {
                    d.views().toast.setHidden(true);
                }
            });
        });
    }

    // ---- Chips, status ----

    fn style_filters(&self) {
        let on = self.ivars().filter.get();
        for (i, c) in self.views().filter_chips.iter().enumerate() {
            let (fg, bg) = if i == on {
                (pal().bg, pal().ink)
            } else {
                (pal().ink, pal().soft)
            };
            c.setAttributedTitle(&attributed(SEARCH_FILTERS[i].0, 14.0, true, fg));
            c.setAccessibilitySelected(i == on);
            if let Some(l) = c.layer() {
                l.setBackgroundColor(Some(&color(bg).CGColor()));
            }
        }
    }

    fn style_chips(&self) {
        let on = self.ivars().chip.get();
        for (i, c) in self.views().chips.iter().enumerate() {
            let (fg, bg) = if i == on {
                (pal().bg, pal().ink)
            } else {
                (pal().ink, pal().soft)
            };
            c.setAttributedTitle(&attributed(CHIPS[i], 14.0, true, fg));
            c.setAccessibilitySelected(i == on);
            if let Some(l) = c.layer() {
                l.setBackgroundColor(Some(&color(bg).CGColor()));
            }
        }
    }

    fn pill_focus(&self, on: bool) {
        if let Some(l) = self.views().pill.layer() {
            l.setBorderColor(Some(
                &color(if on { pal().acc } else { pal().line }).CGColor(),
            ));
        }
    }

    pub(crate) fn show_status(&self, text: &str, retry: bool) {
        let v = self.views();
        // Grid loads show placeholder cards instead of a line of text.
        let grid_load = text.starts_with("Loading") && text != "Loading video…";
        if grid_load {
            self.show_skeleton();
        } else {
            self.hide_skeleton();
        }
        v.status.setStringValue(&NSString::from_str(text));
        v.status.setHidden(text.is_empty() || grid_load);
        v.retry.setHidden(!retry);
        if retry {
            announce(&v.status, text);
        }
    }

    /// One plain line and a retry button (DESIGN.md "Empty and error states").
    fn show_error(&self, e: &YtError) {
        eprintln!("mica: {}", data::err_kind(e));
        let line = match e {
            YtError::RateLimited => "YouTube is asking Mica to slow down. Try again in a minute.",
            YtError::BotCheck(_) => {
                "YouTube wants to check this connection. Try again, or open it in your browser."
            }
            _ => "Couldn't load this page. Check your connection.",
        };
        let blocked = matches!(e, YtError::BotCheck(_));
        let v = self.views();
        v.browser.setHidden(!blocked);
        v.another.setHidden(!blocked);
        v.show_log.setHidden(false);
        self.show_status(line, true);
        self.relayout();
        let entry = mica_store::ErrorEntry {
            at: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_millis() as i64),
            kind: data::err_kind(e).into(),
            route: Some(route_kind(&self.ivars().route.borrow()).into()),
            video_id: match &*self.ivars().route.borrow() {
                Route::Watch(id) if state::may_remember() => Some(id.clone()),
                _ => None,
            },
            detail: None,
        };
        state::write(move |s| s.log_error(entry));
    }

    /// The one line shown when the current screen's grid comes back empty.
    pub(crate) fn set_empty_line(&self, line: &'static str) {
        self.ivars().empty_line.set(line);
    }

    pub(crate) fn rail_now(&self) -> bool {
        self.ivars().rail_shown.get()
    }

    /// [`Self::load_grid`] with the line to show if it comes back empty.
    pub(crate) fn load_grid_with(
        &self,
        empty: &'static str,
        fetch: impl Future<Output = Result<Vec<VideoItem>, YtError>> + Send + 'static,
    ) {
        self.set_empty_line(empty);
        self.load_grid(fetch);
    }

    /// Start a new page: thumbnails still loading for the old one are dropped.
    pub(crate) fn next_generation(&self) -> u64 {
        let g = self.ivars().generation.get() + 1;
        self.ivars().generation.set(g);
        GENERATION.store(g, Ordering::Release);
        self.ivars().inflight.borrow_mut().clear();
        self.ivars().waiting.borrow_mut().clear();
        g
    }
}

/// `MICA_TEST_SLOW_NET_MS=n` holds every grid and channel load for n ms, so a screenshot can
/// catch the skeleton. Test builds only.
async fn slow_net() {
    #[cfg(any(debug_assertions, feature = "test-hooks"))]
    if let Some(ms) = std::env::var("MICA_TEST_SLOW_NET_MS")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
    {
        tokio::time::sleep(std::time::Duration::from_millis(ms)).await;
    }
}

/// Home's Shorts setting: hide them all, or keep one in four.
fn shorts_filtered(items: Vec<VideoItem>, mode: mica_core::settings::ShortsMode) -> Vec<VideoItem> {
    use mica_core::settings::ShortsMode;
    let mut n = 0;
    items
        .into_iter()
        .filter(|v| {
            if !v.short || mode == ShortsMode::Show {
                return true;
            }
            n += 1;
            mode == ShortsMode::Fewer && n % 4 == 1
        })
        .collect()
}

/// A place in back/forward history and how far down it was scrolled.
#[derive(Debug, PartialEq)]
struct Visit {
    route: Route,
    y: f64,
}

/// Back and forward keep at most 100 visits each.
const HISTORY_CAP: usize = 100;

/// A finished two-finger swipe of `dx` points: right goes back (-1), left forward (+1).
fn swipe_step(dx: f64) -> i32 {
    const MIN: f64 = 120.0;
    if dx > MIN {
        -1
    } else if dx < -MIN {
        1
    } else {
        0
    }
}

fn push_capped(list: &mut Vec<Visit>, r: Visit) {
    if list.len() >= HISTORY_CAP {
        list.remove(0);
    }
    list.push(r);
}

/// A route's kind for the error log (no ids or search text).
fn route_kind(r: &Route) -> &'static str {
    match r {
        Route::Home => "home",
        Route::Page(_) => "page",
        Route::Search(_) => "search",
        Route::Channel(_) => "channel",
        Route::Watch(_) => "watch",
        Route::Shorts(_) => "shorts",
        Route::Playlist(_) => "playlist",
    }
}

/// The youtube.com page for a route (ids are validated where routes are made).
fn web_url(r: &Route) -> String {
    match r {
        Route::Watch(id) => format!("https://www.youtube.com/watch?v={id}"),
        Route::Shorts(id) => format!("https://www.youtube.com/shorts/{id}"),
        Route::Channel(id) => format!("https://www.youtube.com/channel/{id}"),
        Route::Search(q) => format!(
            "https://www.youtube.com/results?search_query={}",
            data::percent_encode(q)
        ),
        _ => "https://www.youtube.com/".into(),
    }
}

/// What the store keeps of a watch page's video.
pub(crate) fn video_row(p: &WatchPage) -> mica_store::VideoRow {
    mica_store::VideoRow {
        id: p.id.clone(),
        title: p.title.clone(),
        channel_id: p.channel_id.clone(),
        channel_title: Some(p.channel.clone()),
        views: p.views.clone(),
        thumb_url: images::thumb_url(&p.id),
        ..Default::default()
    }
}

/// A Subscribe button's look for `on` (tag 1 = subscribed): `ink` fill to subscribe,
/// `soft` once subscribed (DESIGN.md "Buttons").
pub(crate) fn style_subscribe(b: &NSButton, on: bool) {
    let (title, fg, bg) = if on {
        ("Subscribed", pal().ink, pal().soft)
    } else {
        ("Subscribe", pal().bg, pal().ink)
    };
    b.setTag(on as NSInteger);
    b.setAttributedTitle(&attributed(title, 14.0, true, fg));
    if let Some(l) = b.layer() {
        l.setBackgroundColor(Some(&color(bg).CGColor()));
    }
}

/// Show whether the channel on screen is subscribed, once the store answers.
pub(crate) fn sync_subscribe(b: &NSButton, channel_id: String) {
    let b = dispatch2::MainThreadBound::new(b.retain(), b.mtm());
    state::with_store(
        move |s| s.is_subscribed(&channel_id),
        move |d, r| {
            style_subscribe(b.get(d.mtm()), r.unwrap_or(false));
        },
    );
}

/// Past searches first, then online ones, without repeats or the typed text itself;
/// at most 10.
fn merge_suggestions(local: Vec<String>, online: Vec<String>, typed: &str) -> Vec<String> {
    let typed = typed.trim().to_lowercase();
    let mut seen = HashSet::new();
    local
        .into_iter()
        .chain(online)
        .filter(|q| {
            let k = q.trim().to_lowercase();
            k != typed && seen.insert(k)
        })
        .take(10)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn columns_follow_the_prototype() {
        assert_eq!(cols_for(1200.0), 3);
        assert_eq!(cols_for(860.0), 3);
        assert_eq!(cols_for(859.0), 2);
        assert_eq!(cols_for(520.0), 2);
        assert_eq!(cols_for(519.0), 1);
    }

    #[test]
    fn suggestions_put_history_first_without_repeats() {
        let local = vec!["rust talks".to_string(), "rust".into()];
        let online = vec!["Rust Talks".to_string(), "rust book".into()];
        assert_eq!(
            merge_suggestions(local, online, "Rust"),
            ["rust talks", "rust book"]
        );
        let many: Vec<String> = (0..20).map(|i| format!("q{i}")).collect();
        assert_eq!(merge_suggestions(many, vec![], "").len(), 10);
    }

    #[test]
    fn history_keeps_the_newest_hundred() {
        let mut l = Vec::new();
        for i in 0..150 {
            push_capped(
                &mut l,
                Visit {
                    route: Route::Page(i),
                    y: 0.0,
                },
            );
        }
        assert_eq!(l.len(), 100);
        assert_eq!(l[0].route, Route::Page(50));
        assert_eq!(l[99].route, Route::Page(149));
    }

    #[test]
    fn swipes_need_a_real_distance() {
        assert_eq!(swipe_step(200.0), -1);
        assert_eq!(swipe_step(-200.0), 1);
        assert_eq!(swipe_step(40.0), 0);
    }

    #[test]
    fn filters_without_data_say_when_they_arrive() {
        for (name, kind) in SEARCH_FILTERS {
            match kind {
                Ok(Some(p)) => assert!(p.ends_with("=="), "{name}"),
                Ok(None) => assert_eq!(name, "All"),
                Err(when) => assert!(when.contains("arrive"), "{name}"),
            }
        }
    }

    #[test]
    fn test_routes_parse() {
        assert_eq!(
            test_route("watch:dQw4w9WgXcQ"),
            Some(Route::Watch("dQw4w9WgXcQ".into()))
        );
        assert_eq!(test_route("watch:../x"), None);
        assert_eq!(test_route("channel:UCnot-an-id"), None);
        assert_eq!(test_route("search:a:b"), Some(Route::Search("a:b".into())));
        assert_eq!(test_route("nope"), None);
    }

    #[test]
    fn join_skips_missing_parts() {
        assert_eq!(
            join([Some("1M views"), None, Some("2 days ago")], " · "),
            "1M views · 2 days ago"
        );
    }
}
