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
use mica_core::settings::SearchHistoryPaused;

mod bar;
mod ctxmenu;
#[cfg(any(debug_assertions, feature = "test-hooks"))]
mod demo;
pub(crate) mod filter;
pub(crate) mod hero;
mod home_view;
pub(crate) mod motion;
mod netback;
mod profile_switch;
pub(crate) mod restyle;
pub(crate) mod rows;
pub(crate) mod searchbar;
pub(crate) mod searchdrop;
mod shelf;
pub(crate) mod skeleton;
mod spaces_row;
#[cfg(feature = "test-hooks")]
mod spacing;
mod thumbs;
mod views;
mod widgets;

use bar::{CONTENT_X, fade_in};

/// Left edge of the content area, right of the bar.
pub(crate) fn content_x() -> f64 {
    CONTENT_X
}
pub(crate) use ctxmenu::{Entry, note as note_item, popup};
pub(crate) use thumbs::thin;
use thumbs::*;
pub(crate) use views::*;
pub(crate) use widgets::*;

thread_local!(static PENDING_ROUTE: RefCell<Option<Route>> = const { RefCell::new(None) });

struct Paging {
    generation: u64,
    /// A search (else a topic page) continues with this token.
    search: bool,
    token: Option<String>,
    busy: bool,
}

thread_local! {
    static PAGING: RefCell<Option<Paging>> = const { RefCell::new(None) };
}

thread_local! {
    /// The card pressed on a saved list, opened when the button comes up unless a drag began.
    static PRESSED: Cell<Option<usize>> = const { Cell::new(None) };
    static DRAG_FROM: Cell<Option<usize>> = const { Cell::new(None) };
}

/// Remember where the list on screen continues (`None` when it has no next page).
pub(crate) fn set_paging(generation: u64, search: bool, token: Option<String>) {
    PAGING.with_borrow_mut(|p| {
        *p = token.map(|t| Paging {
            generation,
            search,
            token: Some(t),
            busy: false,
        })
    });
}

const CARD_ID: &str = "card";
const SHELF_ID: &str = "shorts-shelf";

/// Every place a command or the bar can open, by name. `Route::Page` holds an index into
/// this list, so saved routes and command ids keep their meaning. Index 0 is Home.
pub(crate) const SIDE: [&str; 13] = [
    "Home",
    "Shorts",
    "Subscriptions",
    "Carry on",
    "Watch later",
    "History",
    "Playlists",
    "Music",
    "Gaming",
    "News",
    "Help",
    "Downloads",
    "Viewing time",
];

/// The tabs of Library, in order.
pub(crate) const LIBRARY_TABS: [&str; 6] = [
    "Carry on",
    "Watch later",
    "History",
    "Playlists",
    "Downloads",
    "Viewing time",
];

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

/// The destination a sidebar setting key (`shorts`, `watch_later`, ...) stands for.
pub(crate) fn sidebar_name(key: &str) -> Option<&'static str> {
    mica_core::sidebar::GROUPS
        .iter()
        .flat_map(|g| g.iter().copied())
        .find(|n| n.to_lowercase().replace(' ', "_") == key)
}

fn side_index(name: &str) -> Option<usize> {
    SIDE.iter().position(|n| *n == name)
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
    /// Settings, a page in this window (see `settings`).
    Settings,
}

impl Route {
    /// The bar item to highlight (index into `bar::DESTS`).
    fn nav(&self) -> Option<usize> {
        match self {
            Route::Home => Some(0),
            Route::Shorts(_) => Some(1),
            Route::Page(i) => match SIDE[*i] {
                "Shorts" => Some(1),
                "Subscriptions" => Some(2),
                "Carry on" | "Watch later" | "History" | "Playlists" | "Downloads"
                | "Viewing time" => Some(3),
                _ => None,
            },
            Route::Playlist(_) => Some(3),
            Route::Search(_) => Some(4),
            Route::Settings => Some(5),
            _ => None,
        }
    }

    /// Pages that load a list and can load it again (not a video, not Help).
    pub(crate) fn can_refresh(&self) -> bool {
        match self {
            Route::Watch(_) | Route::Shorts(_) | Route::Settings => false,
            Route::Page(i) => SIDE[*i] != "Help",
            _ => true,
        }
    }

    /// Back is shown only where the bar is not enough to get out: a video, a channel,
    /// a list or search results.
    pub(crate) fn wants_back(&self) -> bool {
        matches!(
            self,
            Route::Watch(_) | Route::Channel(_) | Route::Playlist(_) | Route::Search(_)
        )
    }
}

pub struct Ivars {
    pub(crate) window: OnceCell<Retained<NSWindow>>,
    /// The window's content view: the page (`v.root`) under the row of spaces.
    shell: OnceCell<Retained<FlipView>>,
    spaces_row: RefCell<Option<spaces_row::Row>>,
    /// Rebuilt whole when the theme changes (every view takes its colours at build time).
    v: RefCell<Option<Rc<Views>>>,
    pub(crate) route: RefCell<Route>,
    back: RefCell<Vec<Visit>>,
    fwd: RefCell<Vec<Visit>>,
    /// Scroll offset to restore once the screen reached by Back or Forward has loaded.
    pending_y: Cell<Option<f64>>,
    swipe_x: Cell<f64>,
    swipe_monitor: OnceCell<Retained<AnyObject>>,
    pub(crate) items: RefCell<Vec<VideoItem>>,
    /// What the clicked card already told us about the video being opened.
    pub(crate) watch_seed: RefCell<Option<VideoItem>>,
    /// The page's search bar filter: the text and the `items` indexes it keeps.
    pub(crate) filter_q: RefCell<String>,
    pub(crate) filter_ix: RefCell<Vec<usize>>,
    pub(crate) page_search: RefCell<Option<searchbar::SearchBar>>,
    pub(crate) generation: Cell<u64>,
    cache: RefCell<Lru<Rc<Surface>>>,
    inflight: RefCell<HashSet<String>>,
    /// Views outside the grid waiting for a thumbnail (watch page, Up next).
    pub(crate) waiting: RefCell<HashMap<String, Vec<Retained<NSView>>>>,
    /// The bar is hidden by View > Show sidebar.
    bar_hidden: Cell<bool>,
    /// Videos in Subscriptions that have not been seen yet.
    pub(crate) subs_new: Cell<usize>,
    /// Set while `refresh` re-runs a page: nothing is cleared, hidden or faded.
    pub(crate) refreshing: Cell<bool>,
    /// The Library tab opened last, for the Library item of the bar.
    pub(crate) library_tab: Cell<&'static str>,
    /// Channels matching the search on screen, for the row above its results.
    pub(crate) home: RefCell<Option<home_view::HomeUi>>,
    pub(crate) search_channels: RefCell<Vec<mica_yt::feed::ChannelItem>>,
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
    pub(crate) bar: bar::NavBar,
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
    incognito: Retained<NSButton>,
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
                crate::lockin::load(self);
                crate::notify::install();
                crate::downloads::load_cache();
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
                let initial = PENDING_ROUTE.take().or(first).unwrap_or(Route::Home);
                self.navigate(initial);
                self.spaces_restore();
                #[cfg(any(debug_assertions, feature = "test-hooks"))]
                test_tour();
                #[cfg(feature = "test-hooks")]
                ctxmenu::test_run();
                if let Some(w) = self.ivars().window.get() {
                    crate::startup::begin(self.mtm(), w);
                }
                crate::ytsync::begin();
                crate::spotlight::replace();
                // A locked app loads nothing, so the opening animation would wait for a
                // Home that never comes: the calm page replaces it at once.
                if crate::lockin::app_locked() {
                    crate::launch::dismiss();
                }
                #[cfg(any(debug_assertions, feature = "test-hooks"))]
                {
                    crate::settings::test_open(self.mtm());
                    if let Ok(spec) = std::env::var("MICA_TEST_SEARCH") {
                        searchdrop::test_script(spec);
                    }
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
                self.spaces_persist_now();
                crate::stats::flush();
                if let Some(s) = crate::startup::store()
                    && s.flush().is_err()
                {
                    eprintln!("mica: some changes may not have been saved");
                }
                // A profile left by a switch finishes its last writes first.
                crate::startup::wait_closed(std::time::Duration::from_secs(3));
            })
        }

        #[unsafe(method(applicationShouldTerminateAfterLastWindowClosed:))]
        fn last_window_closed(&self, _app: &NSApplication) -> bool {
            // Closing the window keeps the app (and the sound) going while Background
            // play is on and something plays; otherwise it quits.
            !crate::playback::keeps_playing()
        }

        #[unsafe(method(applicationShouldHandleReopen:hasVisibleWindows:))]
        fn should_reopen(&self, _app: &NSApplication, visible: bool) -> bool {
            guard(|| {
                if !visible
                    && std::env::var_os("MICA_TEST_WINDOW").is_none()
                    && let Some(w) = self.ivars().window.get()
                {
                    w.makeKeyAndOrderFront(None);
                    crate::playback::window_hidden(false);
                }
                true
            })
        }

        /// Spotlight opening one of our items, or a web Handoff arriving from another device.
        #[unsafe(method(application:continueUserActivity:restorationHandler:))]
        fn continue_activity(
            &self,
            _app: &NSApplication,
            activity: &objc2_foundation::NSUserActivity,
            _restore: &AnyObject,
        ) -> bool {
            guard(|| {
                crate::spotlight::opened_link(activity)
                    .is_some_and(|link| self.open_intake_str(&link))
            })
        }

        #[unsafe(method(application:openURLs:))]
        fn open_urls(&self, _app: &NSApplication, urls: &NSArray<NSURL>) {
            guard(|| {
                for url in urls.iter() {
                    if let Some(s) = url.absoluteString() {
                        self.open_intake_str(&s.to_string());
                    }
                }
            })
        }
    }

    unsafe impl NSWindowDelegate for Delegate {
        #[unsafe(method(windowWillClose:))]
        fn will_close(&self, _n: &NSNotification) {
            guard(|| crate::playback::window_hidden(true))
        }

        /// In full screen macOS paints the empty toolbar as a solid strip over the top of the
        /// page (the search bar was under it, owner, 2026-12-16), and it has no window
        /// buttons to place there.
        #[unsafe(method(windowWillEnterFullScreen:))]
        fn will_enter_full_screen(&self, _n: &NSNotification) {
            guard(|| self.show_toolbar(false))
        }

        #[unsafe(method(windowWillExitFullScreen:))]
        fn will_exit_full_screen(&self, _n: &NSNotification) {
            guard(|| {
                self.show_toolbar(true);
                crate::playback::window_left_full();
            })
        }

        #[unsafe(method(windowDidResize:))]
        fn did_resize(&self, _n: &NSNotification) {
            guard(|| {
                self.relayout();
                crate::playback::full_resized();
                if let Some(v) = self.ivars().v.borrow().as_ref() {
                    crate::background::resized(&v.root);
                }
            })
        }
    }

    unsafe impl NSControlTextEditingDelegate for Delegate {
        #[unsafe(method(controlTextDidChange:))]
        fn text_changed(&self, _n: &NSNotification) {
            guard(|| self.filter_text_changed())
        }
    }

    unsafe impl NSTextFieldDelegate for Delegate {}

    unsafe impl NSCollectionViewDataSource for Delegate {
        #[unsafe(method(collectionView:numberOfItemsInSection:))]
        fn number_of_items(&self, _cv: &NSCollectionView, _section: NSInteger) -> NSInteger {
            guard(|| {
                let slot = self.shelf_slot();
                self.ivars().shelf_slot_seen.set(slot);
                (self.shown_count() + usize::from(slot.is_some())) as NSInteger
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
                let video = self.unfiltered_index(i).and_then(|i| self.ivars().items.borrow().get(i).cloned());
                if let Some(video) = video {
                    let at = self.unfiltered_index(i).unwrap_or(i);
                    self.configure(&item.view(), &video, at);
                }
                self.more_page(i);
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
                    if self.is_saved_list() {
                        // A press may start a drag; the card opens when the button comes up.
                        PRESSED.set(Some(p.item() as usize));
                    } else {
                        self.open_card_slot(p.item() as usize);
                    }
                }
            })
        }
    }

    impl Delegate {
        #[unsafe(method(collectionView:canDragItemsAtIndexPaths:withEvent:))]
        fn can_drag(&self, _cv: &NSCollectionView, _p: &NSSet<NSIndexPath>, _e: &NSEvent) -> bool {
            guard(|| self.reorderable())
        }

        #[unsafe(method(collectionView:pasteboardWriterForItemAtIndexPath:))]
        fn drag_writer(
            &self,
            _cv: &NSCollectionView,
            p: &NSIndexPath,
        ) -> *mut NSString {
            guard(|| {
                PRESSED.set(None);
                DRAG_FROM.set(Some(p.item() as usize));
                Retained::autorelease_return(NSString::from_str("mica-card"))
            })
        }

        #[unsafe(method(collectionView:validateDrop:proposedIndexPath:dropOperation:))]
        unsafe fn drag_validate(
            &self,
            _cv: &NSCollectionView,
            _info: &ProtocolObject<dyn NSDraggingInfo>,
            _path: *mut *mut NSIndexPath,
            op: std::ptr::NonNull<NSCollectionViewDropOperation>,
        ) -> NSDragOperation {
            guard(|| {
                // SAFETY: AppKit passes a valid pointer for the call.
                unsafe { *op.as_ptr() = NSCollectionViewDropOperation::Before };
                NSDragOperation::Move
            })
        }

        #[unsafe(method(collectionView:acceptDrop:indexPath:dropOperation:))]
        fn drag_accept(
            &self,
            _cv: &NSCollectionView,
            _info: &ProtocolObject<dyn NSDraggingInfo>,
            p: &NSIndexPath,
            _op: NSCollectionViewDropOperation,
        ) -> bool {
            guard(|| {
                let (Some(from), Route::Playlist(_) | Route::Page(_)) =
                    (DRAG_FROM.take(), self.ivars().route.borrow().clone())
                else {
                    return false;
                };
                self.reorder_card(from, p.item() as usize)
            })
        }

        /// View > Show sidebar: hide or show the bar.
        #[unsafe(method(toggleSidebar:))]
        fn toggle_sidebar(&self, _s: Option<&AnyObject>) {
            guard(|| {
                let c = &self.ivars().bar_hidden;
                c.set(!c.get());
                self.relayout();
            })
        }

        #[unsafe(method(homeLength:))]
        fn home_length(&self, sender: Option<&NSButton>) {
            guard(|| {
                if let Some(i) = sender.map(|b| b.tag() as usize) {
                    self.home_set_length(i);
                }
            })
        }

        #[unsafe(method(homeCatRefresh:))]
        fn home_cat_refresh_clicked(&self, sender: Option<&NSButton>) {
            guard(|| {
                if let Some(n) = sender.and_then(|b| b.identifier()) {
                    self.home_cat_refresh(&n.to_string());
                }
            })
        }

        #[unsafe(method(homeCatRemove:))]
        fn home_cat_remove_clicked(&self, sender: Option<&NSButton>) {
            guard(|| {
                if let Some(n) = sender.and_then(|b| b.identifier()) {
                    self.home_cat_remove(&n.to_string());
                }
            })
        }

        #[unsafe(method(undoToast:))]
        fn undo_toast_clicked(&self, _sender: Option<&AnyObject>) {
            guard(|| self.run_toast_undo())
        }

        #[unsafe(method(homeImportDismiss:))]
        fn home_import_dismiss(&self, _sender: Option<&AnyObject>) {
            guard(|| self.home_import_dismissed())
        }

        #[unsafe(method(homeCatUndo:))]
        fn home_cat_undo_clicked(&self, _sender: Option<&AnyObject>) {
            guard(|| self.home_cat_undo())
        }

        #[unsafe(method(libraryTab:))]
        fn library_tab_clicked(&self, sender: Option<&NSButton>) {
            guard(|| {
                let Some(i) = sender.map(|b| b.tag() as usize) else { return };
                if let Some(name) = LIBRARY_TABS.get(i) {
                    self.go_named(name);
                }
            })
        }

        #[unsafe(method(spaceClicked:))]
        fn space_clicked(&self, sender: Option<&NSButton>) {
            guard(|| {
                if let Some(b) = sender {
                    self.space_goto(b.tag() as usize);
                }
            })
        }

        #[unsafe(method(spaceClose:))]
        fn space_close_clicked(&self, sender: Option<&NSButton>) {
            guard(|| {
                if let Some(b) = sender {
                    self.space_close_at(b.tag() as usize);
                }
            })
        }

        #[unsafe(method(spaceNew:))]
        fn space_new_clicked(&self, _s: Option<&AnyObject>) {
            guard(|| self.space_new())
        }

        /// ⌘W: the shown space; with one left, or in any other window, the window closes.
        #[unsafe(method(closeSpaceOrWindow:))]
        fn close_space_or_window(&self, _s: Option<&AnyObject>) {
            guard(|| {
                let key = NSApplication::sharedApplication(self.mtm()).keyWindow();
                let ours = self.ivars().window.get();
                match (key, ours) {
                    (Some(k), Some(o)) if *k == **o => self.space_close_current(),
                    (Some(k), _) => k.performClose(None),
                    (None, _) => self.space_close_current(),
                }
            })
        }

        #[unsafe(method(barClicked:))]
        fn bar_clicked(&self, sender: Option<&NSButton>) {
            guard(|| {
                let Some(i) = sender.map(|b| b.tag() as usize) else { return };
                self.open_bar(i);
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
            guard(|| self.refresh())
        }

        #[unsafe(method(refreshPage:))]
        fn refresh_page(&self, _s: Option<&AnyObject>) {
            guard(|| self.refresh())
        }

        #[unsafe(method(closeVideo:))]
        fn close_video(&self, _s: Option<&AnyObject>) {
            guard(|| {
                // Stopped first, so it does not move to the corner.
                crate::playback::stop();
                self.navigate(Route::Home);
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

        /// / and ⌘F: the cursor goes into the page's search bar.
        #[unsafe(method(focusSearch:))]
        fn focus_search(&self, _s: Option<&AnyObject>) {
            guard(|| self.open_search())
        }

        #[unsafe(method(searchClear:))]
        fn search_clear(&self, _s: Option<&AnyObject>) {
            guard(|| searchdrop::clear(self))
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

        /// The bell: on the channel page (a button, tag 1 = on) or in Subscriptions'
        /// right-click menu (a menu item whose represented object is the channel id).
        #[unsafe(method(toggleBell:))]
        fn toggle_bell(&self, sender: Option<&AnyObject>) {
            guard(|| {
                let Some(sender) = sender else { return };
                let (id, now) = if let Some(b) = sender.downcast_ref::<NSButton>() {
                    let id = b.identifier().map(|i| i.to_string());
                    (id.and_then(|i| i.strip_prefix("bell:").map(String::from)), b.tag() == 1)
                } else if let Some(m) = sender.downcast_ref::<NSMenuItem>() {
                    let id = m
                        .representedObject()
                        .and_then(|o| o.downcast::<NSString>().ok())
                        .map(|s| s.to_string());
                    (id, m.state() == NSControlStateValueOn)
                } else {
                    return;
                };
                let Some(id) = id else { return };
                crate::notify::set_bell(&id, !now);
                if let Some(b) = sender.downcast_ref::<NSButton>() {
                    style_bell(b, !now);
                } else if let Some(m) = sender.downcast_ref::<NSMenuItem>() {
                    m.setState(if now { NSControlStateValueOff } else { NSControlStateValueOn });
                }
                self.toast(if now {
                    "Notifications off for this channel"
                } else {
                    "We'll tell you about new uploads"
                });
            })
        }

        #[unsafe(method(saveWatchLater:))]
        fn save_watch_later(&self, _s: Option<&AnyObject>) {
            guard(|| {
                let Some(row) = self.watch_video_row() else {
                    self.toast("Couldn't save that. Try again.");
                    return;
                };
                crate::playlists::toggle_later(self, &row);
            })
        }

        #[unsafe(method(downloadVideo:))]
        fn download_video(&self, _s: Option<&AnyObject>) {
            guard(|| {
                if crate::playback::is_live() {
                    self.toast("Live streams can't be downloaded while they're live.");
                    return;
                }
                let Some(row) = self.watch_video_row() else {
                    self.toast("Couldn't download that. Try again.");
                    return;
                };
                crate::downloads::start(self, &row);
            })
        }

        #[unsafe(method(paste:))]
        fn paste_url(&self, _s: Option<&AnyObject>) {
            guard(|| {
                if crate::lockin::app_locked() {
                    return;
                }
                let Some(key) = NSApplication::sharedApplication(self.mtm()).keyWindow() else {
                    return;
                };
                let Some(ours) = self.ivars().window.get() else {
                    return;
                };
                if *key != **ours {
                    return;
                }
                let editing = key
                    .firstResponder()
                    .and_then(|r| r.downcast::<NSText>().ok())
                    .is_some_and(|t| t.isEditable() && !t.isHiddenOrHasHiddenAncestor());
                if editing {
                    return;
                }
                let pb = NSPasteboard::generalPasteboard();
                // SAFETY: framework constant, only read.
                let Some(text) = pb.stringForType(unsafe { NSPasteboardTypeString }) else {
                    return;
                };
                let s = text.to_string();
                if !self.open_intake_str(&s) && !s.trim().is_empty() {
                    self.toast("Clipboard doesn't contain a YouTube link.");
                }
            })
        }

        #[unsafe(method(addToPlaylist:))]
        fn add_to_playlist_clicked(&self, sender: Option<&NSButton>) {
            guard(|| {
                let (Some(row), Some(b)) = (self.watch_video_row(), sender) else { return };
                let list = crate::playlists::playlist_entries(&row);
                popup(self.mtm(), &list, b, NSPoint::new(0.0, b.bounds().size.height + 4.0));
            })
        }

        #[unsafe(method(newPlaylist:))]
        fn new_playlist_clicked(&self, _s: Option<&AnyObject>) {
            guard(|| crate::playlists::new_playlist(self, None))
        }

        #[unsafe(method(searchFilters:))]
        fn search_filters_clicked(&self, s: Option<&NSButton>) {
            guard(|| {
                if let Some(b) = s {
                    self.search_filters_menu(b);
                }
            })
        }

        #[unsafe(method(searchChip:))]
        fn search_chip_clicked(&self, s: Option<&NSButton>) {
            guard(|| {
                if let Some(b) = s {
                    self.search_chip_removed(b.tag() as usize);
                }
            })
        }

        #[unsafe(method(playlistPlay:))]
        fn playlist_play_clicked(&self, _s: Option<&AnyObject>) {
            guard(|| {
                let first = self.ivars().items.borrow().iter().find(|v| !v.short).cloned();
                if let Some(v) = first {
                    crate::playlists::note_open(self);
                    self.seed_watch(v.clone());
                    self.navigate(Route::Watch(v.id));
                }
            })
        }

        #[unsafe(method(playlistRename:))]
        fn playlist_rename_clicked(&self, _s: Option<&AnyObject>) {
            guard(|| {
                let r = self.ivars().route.borrow().clone();
                if let Route::Playlist(id) = r {
                    crate::playlists::rename(self, &id);
                }
            })
        }

        #[unsafe(method(playlistDelete:))]
        fn playlist_delete_clicked(&self, _s: Option<&AnyObject>) {
            guard(|| {
                let r = self.ivars().route.borrow().clone();
                if let Route::Playlist(id) = r {
                    crate::playlists::delete(self, &id);
                }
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

        #[unsafe(method(toggleIncognito:))]
        fn toggle_incognito(&self, _s: Option<&AnyObject>) {
            guard(|| {
                use mica_core::settings::PrivateSession;
                let on = !state::get::<PrivateSession>();
                state::settings().set::<PrivateSession>(on);
                crate::data::clear_visitor();
                crate::spotlight::changed();
                self.sync_incognito();
                self.toast(if on {
                    "Incognito on — nothing is saved"
                } else {
                    "Incognito off"
                });
                if matches!(*self.ivars().route.borrow(), Route::Home) {
                    self.show(Route::Home);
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

        /// Import subscriptions, watch history or search history from a Takeout/OPML file.
        #[unsafe(method(importSubscriptions:))]
        fn import_subscriptions(&self, _s: Option<&AnyObject>) {
            guard(|| {
                let Some(path) = crate::pages::choose_import_file(self.mtm()) else { return };
                crate::runtime().spawn(async move {
                    let detected = tokio::task::spawn_blocking(move || {
                        mica_store::import::import_any_file(&path)
                    })
                    .await;
                    crate::on_main(move |d| {
                        let mtm = d.mtm();
                        let detected = match detected {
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
                        if !crate::pages::confirm_detected_import(mtm, &detected) {
                            return;
                        }
                        use mica_store::import::DetectedImport;
                        match detected {
                            DetectedImport::Subscriptions(plan) => {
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
                            }
                            DetectedImport::History(plan) => {
                                state::with_store(
                                    move |s| s.import_history_all(&plan.entries),
                                    |d, r| {
                                        match r {
                                            Some(n) => d.toast(&format!(
                                                "Imported {n} watched video{}",
                                                if n == 1 { "" } else { "s" }
                                            )),
                                            None => d.toast("Couldn't save the watch history. Try again."),
                                        }
                                        let route = d.ivars().route.borrow().clone();
                                        d.show(route);
                                    },
                                );
                            }
                            DetectedImport::Searches(plan) => {
                                state::with_store(
                                    move |s| s.import_searches_all(&plan.queries),
                                    |d, r| {
                                        match r {
                                            Some(n) => d.toast(&format!(
                                                "Imported {n} search{}",
                                                if n == 1 { "" } else { "es" }
                                            )),
                                            None => d.toast("Couldn't save the search history. Try again."),
                                        }
                                        let route = d.ivars().route.borrow().clone();
                                        d.show(route);
                                    },
                                );
                            }
                        }
                    });
                });
            })
        }

        /// One-time Google account sign-in to import subscriptions, history, Watch later and Home feed.
        #[unsafe(method(importGoogleAccount:))]
        fn import_google_account(&self, _s: Option<&AnyObject>) {
            guard(|| {
                let mtm = self.mtm();
                crate::google_import::show(
                    mtm,
                    std::rc::Rc::new(move |json: String| {
                        // History parts saved in the background stay silent; the end says so.
                        let quiet =
                            json.contains("\"batch\":true") && !json.contains("\"announce\":true");
                        // Home reloads when the first part and the last are in, not on every
                        // history part in between (it kept refreshing under the person).
                        let reload = !quiet || json.contains("\"last\":true");
                        crate::runtime().spawn(async move {
                            let plan = tokio::task::spawn_blocking(move || {
                                mica_store::import::parse_account_import_json(&json)
                            })
                            .await;
                            crate::on_main(move |d| {
                                let plan = match plan {
                                    Ok(Ok(p)) => p,
                                    Ok(Err(e)) => {
                                        d.toast(&format!("Import failed: {e}"));
                                        return;
                                    }
                                    Err(_) => {
                                        d.toast("Couldn't read the imported account data.");
                                        return;
                                    }
                                };
                                let page_items: Vec<mica_store::PageItem> = plan
                                    .home_videos
                                    .iter()
                                    .map(|v| {
                        let mut item = crate::pages::item_from_row(v);
                        item.avatar = plan.home_avatars.get(&v.id).cloned();
                        crate::pages::page_from_item(&item)
                    })
                                    .collect();
                                let topics = crate::pages::topics_page(&plan.home_topics);
                                state::with_store(
                                    move |s| {
                                        let (subs, hist, wl) = s.import_account_all(
                                            &plan.channels,
                                            &plan.history,
                                            &plan.watch_later,
                                        )?;
                                        let home_n = page_items.len();
                                        if !page_items.is_empty() {
                                            s.page_put("account:for_you", &page_items)?;
                                        }
                                        if !topics.is_empty() {
                                            s.page_put("account:topics", &topics)?;
                                        }
                                        Ok((subs, hist, wl, home_n))
                                    },
                                    move |d, r| {
                                        match r {
                                            Some((subs, hist, wl, home_n)) => {
                                                let mut parts = Vec::new();
                                                if subs > 0 {
                                                    parts.push(format!("{subs} channels"));
                                                }
                                                if hist > 0 {
                                                    parts.push(format!("{hist} history"));
                                                }
                                                if wl > 0 {
                                                    parts.push(format!("{wl} Watch later"));
                                                }
                                                if home_n > 0 {
                                                    parts.push(format!("{home_n} Home picks"));
                                                }
                                                let msg = if parts.is_empty() {
                                                    "Everything from this account is already in Mica.".to_owned()
                                                } else {
                                                    format!("Imported {}", parts.join(", "))
                                                };
                                                if !quiet {
                                                    d.toast(&msg);
                                                }
                                                if !reload {
                                                    return;
                                                }
                                                crate::feedsync::refresh(|d, _| d.refresh_in_place());
                                                d.refresh_in_place();
                                            }
                                            None => d.toast("Couldn't save the imported account data."),
                                        }
                                    },
                                );
                            });
                        });
                    }),
                );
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
                    crate::picstore::clear();
                    crate::macsub::clear_files();
                    state::with_store(
                        |s| s.delete_history(None),
                        |d, r| {
                            crate::spotlight::forget();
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

        #[unsafe(method(toggleDescription:))]
        fn toggle_description_action(&self, _s: Option<&AnyObject>) {
            guard(|| self.toggle_description())
        }

        #[unsafe(method(readMore:))]
        fn read_more_action(&self, sender: Option<&NSButton>) {
            guard(|| {
                if let Some(b) = sender {
                    self.read_more(b);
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

        #[unsafe(method(openReplies:))]
        fn open_replies(&self, s: Option<&NSButton>) {
            guard(|| {
                if let Some(b) = s {
                    self.toggle_replies(b)
                }
            })
        }

        #[unsafe(method(moreReplies:))]
        fn more_replies_action(&self, s: Option<&NSButton>) {
            guard(|| {
                if let Some(b) = s {
                    self.more_replies(b)
                }
            })
        }

        #[unsafe(method(sortComments:))]
        fn sort_comments_action(&self, s: Option<&NSButton>) {
            guard(|| {
                if let Some(b) = s {
                    self.sort_comments(b)
                }
            })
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
            crate::on_main(move |d| {
                let s = state::settings();
                let Some((k, v)) = kv.split_once('=') else {
                    return;
                };
                let j = serde_json::Value::String(v.into());
                let n = v.parse::<u8>().ok();
                match k {
                    "hide_watched" => {
                        s.set::<HideWatched>(v == "on");
                        true
                    }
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
                    "filter" => {
                        d.filter_test(v);
                        true
                    }
                    "look_surface" => mica_core::surface::apply_surface(&s, v),
                    "look_colour" => mica_core::surface::apply_colour(&s, v),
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
        "page" if arg == "Home" => Route::Home,
        "page" if arg == "Settings" => Route::Settings,
        "page" => Route::Page(side_index(arg)?),
        _ => return None,
    })
}

/// `MICA_TEST_TOUR=<s>=<route>,...`: goes to each route (`home`, `settings`, or what
/// `MICA_TEST_ROUTE` takes) that many seconds after launch, logging "tour <route>".
#[cfg(any(debug_assertions, feature = "test-hooks"))]
fn test_tour() {
    let Ok(spec) = std::env::var("MICA_TEST_TOUR") else {
        return;
    };
    for step in spec.split(',') {
        let Some((secs, name)) = step.split_once('=') else {
            continue;
        };
        let route = match name {
            "home" => Some(Route::Home),
            "settings" => Some(Route::Settings),
            other => test_route(other),
        };
        let (Ok(secs), Some(route)) = (secs.parse::<u64>(), route) else {
            continue;
        };
        let name = name.to_owned();
        crate::runtime().spawn(async move {
            tokio::time::sleep(std::time::Duration::from_secs(secs)).await;
            crate::on_main(move |d| {
                eprintln!("tour {name}");
                d.navigate(route)
            });
        });
    }
}

impl Delegate {
    pub fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(Ivars {
            window: OnceCell::new(),
            shell: OnceCell::new(),
            spaces_row: RefCell::new(None),
            v: RefCell::new(None),
            route: RefCell::new(Route::Home),
            back: RefCell::new(Vec::new()),
            fwd: RefCell::new(Vec::new()),
            pending_y: Cell::new(None),
            swipe_x: Cell::new(0.0),
            swipe_monitor: OnceCell::new(),
            items: RefCell::new(Vec::new()),
            watch_seed: RefCell::new(None),
            filter_q: RefCell::new(String::new()),
            filter_ix: RefCell::new(Vec::new()),
            page_search: RefCell::new(None),
            generation: Cell::new(0),
            cache: RefCell::new(Lru::new(CACHE_BYTES)),
            inflight: RefCell::new(HashSet::new()),
            waiting: RefCell::new(HashMap::new()),
            bar_hidden: Cell::new(false),
            subs_new: Cell::new(0),
            refreshing: Cell::new(false),
            library_tab: Cell::new("Carry on"),
            home: RefCell::new(None),
            search_channels: RefCell::new(Vec::new()),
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
            Route::Settings => Screen::Help,
            Route::Page(i) => match SIDE[*i] {
                "Shorts" => Screen::Shorts,
                "Subscriptions" => Screen::Subscriptions,
                "History" => Screen::History,
                "Playlists" => Screen::Playlists,
                "Watch later" | "Carry on" => Screen::WatchLater,
                "Downloads" => Screen::Downloads,
                "Help" => Screen::Help,
                _ => Screen::Explore,
            },
        };
        mica_core::commands::UiState {
            screen,
            has_video: screen == Screen::Watch,
            playing: screen == Screen::Watch && crate::playback::has_player(),
            has_chat: crate::chat::has_chat(),
            can_go_back: !self.ivars().back.borrow().is_empty(),
            can_go_forward: !self.ivars().fwd.borrow().is_empty(),
        }
    }

    /// Go to a place by name (a command, the ⌘K bar or a menu item asks for it).
    pub(crate) fn refresh_if_downloads(&self) {
        let is_dl = matches!(
            *self.ivars().route.borrow(),
            Route::Page(i) if SIDE[i] == "Downloads"
        );
        if is_dl {
            self.load_downloads();
        }
    }

    pub(crate) fn go_named(&self, name: &str) {
        if name == "Settings" {
            crate::settings::show(self.mtm(), None, None);
        } else if let Some(i) = side_index(name) {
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
        let profile = crate::profiles::epoch();
        crate::runtime().spawn(async move {
            while rx.changed().await.is_ok() {
                if crate::profiles::epoch() != profile {
                    break;
                }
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
            "addon_dearrow" | "addon_dearrow_thumbs" => self.views().grid.reloadData(),
            "theme" | "appearance" | "accent" | "text_size" => self.restyle_in_place(),
            "theme_preset" | "look_surface" | "look_colour" | "look_strength" | "picture_text" => {
                let (old, scale) = (pal(), crate::fonts::scale());
                if crate::background::active() != crate::background::showing() {
                    self.rebuild();
                    crate::settings::restyle(self.mtm(), old, scale);
                } else {
                    self.restyle_in_place();
                }
                if key != "theme_preset" {
                    crate::background::cross_fade(&self.views().root);
                }
                self.views().grid.reloadData();
            }
            "font" | "contrast_boost" | "window_background" | "background"
            | "background_builtin" | "background_picture" | "background_dim"
            | "background_blur" | "*" => self.rebuild(),
            "sidebar_show_shorts" => self.relayout(),
            "shorts_on_home" => {
                if *self.ivars().route.borrow() == Route::Home {
                    self.home_shorts_changed();
                }
                self.load_shelf();
                if *self.ivars().route.borrow() == Route::Home {
                    self.views().grid.reloadData();
                }
            }
            "hide_watched" => {
                let r = self.ivars().route.borrow().clone();
                if self.hides_watched_here() || r == Route::Home {
                    self.show(r);
                }
            }
            "history_retention" => self.prune_history(),
            "private_session" => {
                crate::data::clear_visitor();
                self.sync_incognito();
                if matches!(*self.ivars().route.borrow(), Route::Home) {
                    self.show(Route::Home);
                }
            }
            "app_icon" => crate::appicon::apply(self.mtm()),
            "memory_meter" => self.update_memory_meter(),
            "show_avatar" | "show_views" | "show_age" | "show_duration" | "thumb_radius"
            | "title_lines" => {
                self.views().grid.reloadData();
                self.views().layout.invalidateLayout();
            }
            "thin_mode" => self.rebuild(),
            "density" | "videos_per_row" | "card_size" | "list_view" => {
                self.apply_theme();
                self.views().layout.setMinimumLineSpacing(gap_y());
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
        self.home_close();
        let v = Rc::new(self.build_views(self.mtm()));
        window.setBackgroundColor(Some(&color(pal().bg)));
        if let Some(shell) = self.ivars().shell.get() {
            old.root.removeFromSuperview();
            shell.addSubview_positioned_relativeTo(&v.root, NSWindowOrderingMode::Below, None);
            v.root.setAutoresizingMask(
                NSAutoresizingMaskOptions::ViewWidthSizable
                    | NSAutoresizingMaskOptions::ViewHeightSizable,
            );
            v.root.setFrame(shell.bounds());
        }
        crate::background::sync(&v.root);
        *self.ivars().v.borrow_mut() = Some(v);
        if let Some(shell) = self.ivars().shell.get() {
            self.build_spaces_row(shell);
        }
        let r = self.ivars().route.borrow().clone();
        if !self.keeps_data(&r) {
            self.show(r);
            return;
        }
        // Look settings only repaint: the items and cached images stay, no request is made.
        let v = self.views();
        match &r {
            Route::Channel(_) => {
                if let Some(page) = self.ivars().head_page.borrow().as_ref() {
                    crate::channel::fill_head(self, page);
                }
                v.head.setHidden(false);
            }
            _ if self.page_head(&r) => v.head.setHidden(false),
            _ => v.head.setHidden(true),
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
            Route::Search(_) | Route::Playlist(_) => true,
            Route::Channel(_) => self.ivars().head_page.borrow().is_some(),
            Route::Page(i) => {
                crate::pages::has_head(*i) || data::TOPICS.iter().any(|t| t.0 == SIDE[*i])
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
        let shell = flip(mtm, None, 0.0);
        window.setContentView(Some(&shell));
        shell.addSubview(&v.root);
        v.root.setAutoresizingMask(
            NSAutoresizingMaskOptions::ViewWidthSizable
                | NSAutoresizingMaskOptions::ViewHeightSizable,
        );
        v.root.setFrame(shell.bounds());
        crate::background::sync(&v.root);
        window.setInitialFirstResponder(Some(&v.grid));
        *self.ivars().v.borrow_mut() = Some(Rc::new(v));
        let _ = self.ivars().shell.set(shell.clone());
        let _ = self.ivars().window.set(window.clone());
        self.build_spaces_row(&shell);
        self.watch_swipes();
        crate::hover::attach(mtm, &window);
        self.watch_settings();
        self.start_memory_meter();

        // `MICA_TEST_REFRESH=1`: refresh the page 10 s after launch, as ⌘R does.
        #[cfg(any(debug_assertions, feature = "test-hooks"))]
        if std::env::var_os("MICA_TEST_REFRESH").is_some() {
            crate::runtime().spawn(async {
                tokio::time::sleep(std::time::Duration::from_secs(10)).await;
                crate::on_main(|d| d.refresh());
            });
        }
        // `MICA_TEST_NAV=1`: go to each place and back 20 times; the timing marks go to stderr.
        #[cfg(any(debug_assertions, feature = "test-hooks"))]
        if std::env::var_os("MICA_TEST_NAV").is_some() {
            crate::runtime().spawn(async {
                tokio::time::sleep(std::time::Duration::from_secs(6)).await;
                for _ in 0..20 {
                    for name in [
                        "Shorts",
                        "Subscriptions",
                        "Carry on",
                        "Watch later",
                        "History",
                        "Playlists",
                        "Music",
                        "Home",
                    ] {
                        crate::on_main(move |d| d.go_named(name));
                        tokio::time::sleep(std::time::Duration::from_millis(450)).await;
                        crate::on_main(|d| d.go(-1));
                        tokio::time::sleep(std::time::Duration::from_millis(450)).await;
                    }
                }
                eprintln!("mica: nav test done");
            });
        }
        // `MICA_TEST_STEPS=8:card,14:back,20:channel:UC...`: timed navigations by script.
        #[cfg(feature = "test-hooks")]
        if let Ok(steps) = std::env::var("MICA_TEST_STEPS") {
            for step in steps.split(',').map(str::to_owned) {
                let Some((at, what)) = step.split_once(':') else {
                    continue;
                };
                let (at, what) = (at.parse::<u64>().unwrap_or(0), what.to_owned());
                crate::runtime().spawn(async move {
                    tokio::time::sleep(std::time::Duration::from_millis(at * 1000)).await;
                    crate::on_main(move |d| match what.as_str() {
                        "card" => d.home_test_click_first(),
                        "back" => d.go(-1),
                        "desc" => d.toggle_description(),
                        "pip" => crate::playback::toggle_pip(),
                        "cinema" => crate::cinema::toggle(),
                        "replies" | "newest" | "top" | "scrollend" => d.test_comments(&what),
                        // The parts of full screen a hidden window can show.
                        "full" | "window" => {
                            let on = what == "window";
                            d.show_toolbar(on);
                            if let Some(w) = d.ivars().window.get() {
                                let (x, y) = if on { (1200.0, 760.0) } else { (1470.0, 924.0) };
                                w.setContentSize(NSSize::new(x, y));
                            }
                        }
                        // `dl:ID` / `dla:ID` (sound only): start a download; `dlstat:ID`: log it.
                        other if other.starts_with("dl:") || other.starts_with("dla:") => {
                            let (audio, id) = other
                                .split_once(':')
                                .map_or((false, ""), |(k, id)| (k == "dla", id));
                            state::settings().set::<mica_core::settings::DownloadAudioOnly>(audio);
                            crate::downloads::start(
                                d,
                                &mica_store::VideoRow {
                                    id: id.into(),
                                    ..Default::default()
                                },
                            );
                        }
                        other if other.starts_with("dlstat:") => {
                            eprintln!(
                                "mica: dl-test {other} {:?}",
                                crate::downloads::status(&other[7..])
                            );
                        }
                        "refresh" => d.refresh(),
                        "audit" => d.test_audit(),
                        "spacing" => d.test_spacing(),
                        other if other.starts_with("themes:") => {
                            crate::themestore::test_step(d.mtm(), &other[7..])
                        }
                        other if other.starts_with("settings:") => {
                            crate::settings::test_section(d.mtm(), &other[9..])
                        }
                        other if other.starts_with("mark:") => d.test_mark(other),
                        "captions" => crate::playback::toggle_captions(),
                        // `stats`, `zoomfill`, `copytext`, `pinch:1.8` (a pinch to that factor),
                        // `pan:40;-20`, `zoomreset`: the player features of 1.1.
                        "stats" | "zoomfill" | "copytext" | "zoomreset" => {
                            crate::playback::test_feature(what.as_str())
                        }
                        other if other.starts_with("pinch:") || other.starts_with("pan:") => {
                            crate::playback::test_feature(other)
                        }
                        "chat" => crate::chat::toggle(),
                        "chatlog" => crate::chat::test_log(),
                        other if other.starts_with("cseek:") => {
                            crate::playback::seek_to(other[6..].parse().unwrap_or(0.0))
                        }
                        "mac" => crate::macsub::toggle(),
                        w if crate::soundtrack::is_step(w) => crate::soundtrack::test_step(w),
                        other if other.starts_with("trans:") => {
                            crate::transcript::test_step(d.mtm(), other)
                        }
                        w @ ("trtoggle" | "trstate") => crate::translate::test_step(w),
                        other if other.starts_with("cap") => crate::captions::test_step(other),
                        // `wheel:600:500:-300`: a scroll wheel turned over that spot.
                        other if other.starts_with("wheel:") => d.test_wheel(other),
                        "switches" => d.test_switches(),
                        // `space:new|next|prev|close|reopen|goto:N|bg:watch:ID|state`, and
                        // `key:ctrl+tab`: a real key event, through the menu and the monitors.
                        other if other.starts_with("space:") => d.test_space(&other[6..]),
                        other if other.starts_with("key:") => d.test_key(&other[4..]),
                        // `shot:/path.png`: the window's content as drawn, without the screen.
                        other if other.starts_with("shot:") => d.test_shot(&other[5..]),
                        // `intro:<script>` runs in the first-run film's page.
                        a if a.starts_with("intro:") => crate::intro::run_script(&a[6..]),
                        "replay" => crate::startup::replay_intro(d.mtm()),
                        other if other.starts_with("profile-") => {
                            crate::settings::profiles_card::test_step(d, other)
                        }
                        // `statsdemo`: fourteen days of made-up watch time for the Viewing time page.
                        "statsdemo" => crate::stats::test_seed(),
                        other if other.starts_with("statstoday:") => {
                            crate::stats::test_today(other[11..].parse().unwrap_or(0));
                        }
                        // `set:thin_mode=true`: change a setting as its Settings control does.
                        other if other.starts_with("set:") => {
                            if let Some((k, v)) = other[4..].split_once('=')
                                && let Ok(v) = serde_json::from_str(v)
                            {
                                crate::settings::write_setting(k, &v);
                            }
                        }
                        // `click:600:300`, `rclick:600:300`: real mouse events, from the top left.
                        other if other.contains("click:") => d.test_click(other),
                        other => {
                            if let Some(r) = test_route(other) {
                                d.navigate(r);
                            }
                        }
                    });
                });
            }
        }
        #[cfg(any(debug_assertions, feature = "test-hooks"))]
        if let Ok(mode) = std::env::var("MICA_TEST_HOME") {
            // Later, so the network client exists when the pictures are asked for.
            crate::runtime().spawn(async move {
                tokio::time::sleep(std::time::Duration::from_secs(3)).await;
                crate::on_main(move |d| demo::open(d.mtm(), &mode));
            });
        }
        if test {
            // Test windows never pop up or take focus (AGENTS.md rule 2): sit below the
            // desktop, never activate, and print the id for `screencapture -l`.
            window.setLevel(crate::TEST_LEVEL);
            window.setIgnoresMouseEvents(true);
            crate::end_test_copy_in_time();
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

    fn show_toolbar(&self, on: bool) {
        if let Some(t) = self.ivars().window.get().and_then(|w| w.toolbar()) {
            t.setVisible(on);
        }
    }

    #[cfg(feature = "test-hooks")]
    fn test_wheel(&self, spec: &str) {
        use objc2_core_graphics::{CGEvent, CGScrollEventUnit};
        let p: Vec<f64> = spec
            .split(':')
            .skip(1)
            .filter_map(|v| v.parse().ok())
            .collect();
        let (Some(content), &[x, y, dy]) = (
            self.ivars().window.get().and_then(|w| w.contentView()),
            p.as_slice(),
        ) else {
            return;
        };
        let hit = content.hitTest(NSPoint::new(x, content.bounds().size.height - y));
        let offset = || {
            let g = self.ivars().home.borrow();
            g.as_ref()
                .map(|u| u.rows.scroll_view().contentView().bounds().origin.y)
        };
        let before = offset();
        if let Some(e) =
            CGEvent::new_scroll_wheel_event2(None, CGScrollEventUnit::Pixel, 1, dy as i32, 0, 0)
                .and_then(|c| NSEvent::eventWithCGEvent(&c))
            && let Some(v) = &hit
        {
            v.scrollWheel(&e);
        }
        let name = hit.map(|v| v.class().name());
        // The scroll monitor does not see this event: ask for the next rows as it would.
        crate::on_main(|d| d.home_check_visible());
        eprintln!("wheel: over {name:?} page {before:?} -> {:?}", offset());
    }

    /// Flip every switch on the page as a click does, and say which did not stick.
    #[cfg(feature = "test-hooks")]
    fn test_switches(&self) {
        fn walk(v: &NSView, out: &mut Vec<Retained<NSSwitch>>) {
            for s in v.subviews().iter().filter(|s| !s.isHidden()) {
                match s.downcast_ref::<NSSwitch>() {
                    Some(w) => out.push(w.retain()),
                    None => walk(&s, out),
                }
            }
        }
        let mut all = Vec::new();
        walk(&self.views().root, &mut all);
        for w in all.iter().filter(|w| w.isEnabled()) {
            let key = w.identifier().map(|i| i.to_string()).unwrap_or_default();
            let read = || state::settings().get_raw(&key);
            let before = read();
            w.setState(isize::from(w.state() == 0));
            // SAFETY: the switch's own action on its own target.
            unsafe { w.sendAction_to(w.action(), w.target().as_deref()) };
            let ok = read().is_some() && read() != before;
            eprintln!(
                "switch: {} {key} {before:?} -> {:?}",
                if ok { "ok" } else { "DEAD" },
                read()
            );
        }
    }

    /// Every control on screen must be what a click on its middle reaches.
    #[cfg(feature = "test-hooks")]
    fn test_audit(&self) {
        fn walk(v: &NSView, out: &mut Vec<Retained<NSControl>>) {
            for s in v.subviews().iter().filter(|s| !s.isHidden()) {
                if let Some(c) = s.downcast_ref::<NSControl>()
                    && c.downcast_ref::<NSTextField>().is_none()
                    && c.isEnabled()
                    && c.action().is_some()
                {
                    out.push(c.retain());
                }
                walk(&s, out);
            }
        }
        let Some(content) = self.ivars().window.get().and_then(|w| w.contentView()) else {
            return;
        };
        let mut all = Vec::new();
        walk(&content, &mut all);
        let (mut seen, mut dead) = (0, 0);
        for c in &all {
            let r = c.visibleRect();
            let b = c.bounds();
            // Scrolled away or cut off: not on screen.
            if r.size.width < b.size.width * 0.9 || r.size.height < b.size.height * 0.9 {
                continue;
            }
            seen += 1;
            let mid = NSPoint::new(b.size.width / 2.0, b.size.height / 2.0);
            let hit = content.hitTest(c.convertPoint_toView(mid, None));
            if hit.is_none() || c.downcast_ref::<NSScroller>().is_some() {
                continue;
            }
            if !hit.as_ref().is_some_and(|h| h.isDescendantOf(c)) {
                dead += 1;
                eprintln!(
                    "audit: DEAD {:?} {:?} {:?} under {:?}",
                    c.accessibilityLabel().map(|l| l.to_string()),
                    c.action(),
                    c.convertRect_toView(b, None),
                    hit.map(|h| h.class().name())
                );
            }
        }
        let route = self.ivars().route.borrow().clone();
        eprintln!("audit: {route:?} {seen} controls, {dead} dead");
    }

    #[cfg(feature = "test-hooks")]
    fn test_shot(&self, path: &str) {
        let Some(content) = self.ivars().window.get().and_then(|w| w.contentView()) else {
            return;
        };
        let b = content.bounds();
        let Some(rep) = content.bitmapImageRepForCachingDisplayInRect(b) else {
            return;
        };
        content.cacheDisplayInRect_toBitmapImageRep(b, &rep);
        // SAFETY: plain PNG encoding of a bitmap.
        let png = unsafe {
            rep.representationUsingType_properties(NSBitmapImageFileType::PNG, &NSDictionary::new())
        };
        if let Some(png) = png {
            let _ = std::fs::write(path, png.to_vec());
        }
    }

    #[cfg(feature = "test-hooks")]
    fn test_click(&self, spec: &str) {
        let mut p = spec
            .split(':')
            .skip(1)
            .filter_map(|v| v.parse::<f64>().ok());
        let (Some(w), Some(x), Some(y)) = (self.ivars().window.get(), p.next(), p.next()) else {
            return;
        };
        let Some(content) = w.contentView() else {
            return;
        };
        let at = NSPoint::new(x, content.bounds().size.height - y);
        let event = |k| {
            NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(
                k, at, NSEventModifierFlags::empty(), 0.0, w.windowNumber(), None, 0, 1, 1.0,
            )
        };
        let app = NSApplication::sharedApplication(self.mtm());
        if spec.starts_with('r') {
            if let Some(e) = event(NSEventType::RightMouseDown) {
                app.sendEvent(&e);
            }
            return;
        }
        // A window that is not in front does not pass clicks on, so hand it to the view.
        let mut hit = content.hitTest(at);
        // A word inside a button passes its clicks up to the button.
        // SAFETY: property read on the main thread.
        if let Some(b) = hit
            .as_ref()
            .filter(|v| v.downcast_ref::<NSTextField>().is_some())
            .and_then(|v| unsafe { v.superview() })
            .filter(|v| v.downcast_ref::<NSButton>().is_some())
        {
            hit = Some(b);
        }
        eprintln!(
            "test: click on {:?}",
            hit.as_ref().map(|v| v.class().name())
        );
        if let Some(b) = hit.as_ref().and_then(|v| v.downcast_ref::<NSButton>()) {
            if let Some(e) = event(NSEventType::LeftMouseDown) {
                searchdrop::pressed(&e);
            }
            // SAFETY: the button's own action on its own target.
            let sent = unsafe { b.sendAction_to(b.action(), b.target().as_deref()) };
            eprintln!("test: button sent {sent}");
            return;
        }
        if let Some(s) = hit.as_ref().and_then(|v| v.downcast_ref::<NSSwitch>()) {
            s.setState(i64::from(s.state() == 0) as isize);
            // SAFETY: the switch's own action on its own target.
            let sent = unsafe { s.sendAction_to(s.action(), s.target().as_deref()) };
            eprintln!("test: switch sent {sent}");
            return;
        }
        // Cards take a real event; other views get the press directly, because a window that
        // is not in front does not pass it on.
        if hit
            .as_ref()
            .is_some_and(|v| v.downcast_ref::<FlipView>().is_some())
        {
            for k in [NSEventType::LeftMouseDown, NSEventType::LeftMouseUp] {
                if let Some(e) = event(k) {
                    app.postEvent_atStart(&e, false);
                }
            }
            return;
        }
        if let (Some(v), Some(down), Some(up)) = (
            hit,
            event(NSEventType::LeftMouseDown),
            event(NSEventType::LeftMouseUp),
        ) {
            app.postEvent_atStart(&up, false);
            v.mouseDown(&down);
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

        let bar = bar::build(mtm, t);

        // Channel header (Channel only), filled in `fill_head`.
        let head = flip(mtm, None, 0.0);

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
        // SAFETY: a framework constant, only read.
        grid.registerForDraggedTypes(&NSArray::from_slice(&[unsafe { NSPasteboardTypeString }]));
        grid.setDraggingSourceOperationMask_forLocal(NSDragOperation::Move, true);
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
        watch_scroll.setDrawsBackground(!crate::background::active());
        watch_scroll.setHidden(true);

        let status = label(mtm, "", 14.0, false, pal().mute);
        status.setAlignment(NSTextAlignment::Center);
        let retry = pill_button(mtm, "Retry", t, sel!(retry:), false);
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
        meter.setAlignment(NSTextAlignment::Center);
        let counts = ns_string!(
            "Memory used by Mica itself. The video decoder is a separate system process and is not counted."
        );
        meter.setToolTip(Some(counts));
        meter.setAccessibilityLabel(Some(counts));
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
        let incognito = text_button(mtm, "Incognito · Turn off", t, sel!(toggleIncognito:));
        incognito.setToolTip(Some(ns_string!(
            "Nothing you watch or search is saved. Click or press ⌘⇧N to turn off."
        )));
        Self::style_incognito_pill(&incognito);
        incognito.setHidden(!state::get::<mica_core::settings::PrivateSession>());

        for v in [
            &head as &NSView,
            &scroll,
            &watch_scroll,
            &status,
            &retry,
            &toast,
            &meter,
            &browser,
            &another,
            &show_log,
            &bar.root,
            &bar.back,
            &bar.refresh,
            &bar.close,
            &incognito,
        ] {
            root.addSubview(v);
        }
        Views {
            root,
            bar,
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
            incognito,
        }
    }

    pub(crate) fn relayout(&self) {
        self.spaces_layout();
        let Some(v) = self.ivars().v.borrow().clone() else {
            return;
        };
        let NSSize {
            width: w,
            height: h,
        } = v.root.bounds().size;
        self.refresh_skeleton();
        self.layout_bar(&v, w, h);
        crate::corner::relayout();
        let sw = CONTENT_X;
        let cw = w - sw;
        let route = self.ivars().route.borrow().clone();
        let top = self.filter_bar_sync(sw, cw);
        if matches!(route, Route::Settings) {
            crate::settings::layout(sw, cw, h);
        }
        let above = match &route {
            Route::Channel(_) => crate::channel::head_height(&v.head, cw),
            r if self.page_head(r) => self.page_head_height(r),
            _ => 0.0,
        };
        v.head.setFrame(rect(sw, top, cw, above));
        if matches!(route, Route::Channel(_)) {
            crate::channel::layout_head(&v.head, cw);
        } else if self.page_head(&route) {
            self.layout_page_head(cw);
        }
        let ch = h - top - above;
        v.scroll.setFrame(rect(sw, top + above, cw, ch));
        v.layout.invalidateLayout();
        if matches!(route, Route::Home) {
            self.home_layout();
        } else if self.shelf_slot() != self.ivars().shelf_slot_seen.get() {
            v.grid.reloadData();
        }
        self.size_cache(cw, ch);
        let wy = top + above;
        v.watch_scroll.setFrame(rect(sw, wy, cw, h - wy));
        if !v.watch_scroll.isHidden() {
            if crate::shorts::active() {
                crate::shorts::relayout(v.watch_scroll.contentSize());
            } else {
                self.layout_watch();
            }
            self.layout_history();
            self.layout_stats();
        }
        self.spaces_place_plus();
        let iw = v.incognito.attributedTitle().size().width.ceil() + 32.0;
        v.incognito.setFrame(rect(w - iw - 20.0, 14.0, iw, 36.0));
        v.status
            .setFrame(rect(sw + PAD, top + above + ch / 3.0, cw - 2.0 * PAD, 20.0));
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
            b.setFrame(rect(bx, top + above + ch / 3.0 + 36.0, w, 36.0));
            bx += w + 8.0;
        }
    }

    fn style_incognito_pill(b: &NSButton) {
        b.setAttributedTitle(&attributed("Incognito · Turn off", 13.0, true, pal().ink));
        b.setWantsLayer(true);
        if let Some(l) = b.layer() {
            l.setBackgroundColor(Some(&color_a(pal().soft, 0.92).CGColor()));
            l.setCornerRadius(18.0);
            l.setBorderWidth(1.0);
            l.setBorderColor(Some(&color_a(pal().ink, 0.15).CGColor()));
            l.setMasksToBounds(false);
            l.setShadowColor(Some(&color(pal().bg).CGColor()));
            l.setShadowOpacity(0.5);
            l.setShadowRadius(20.0);
            l.setShadowOffset(NSSize::new(0.0, -10.0));
        }
    }

    fn sync_incognito(&self) {
        if let Some(v) = self.ivars().v.borrow().as_ref() {
            v.incognito
                .setHidden(!state::get::<mica_core::settings::PrivateSession>());
            self.relayout();
        }
    }

    fn style_nav(&self) {
        self.style_bar();
        if let Some(v) = self.ivars().v.borrow().as_ref() {
            Self::style_incognito_pill(&v.incognito);
        }
    }

    // ---- Router ----

    /// Build the page that is open again, after its data changed elsewhere.
    /// New data arrived in the background: Home updates its rows where they are (a full
    /// reload threw the person back to the top while they scrolled); other pages reload.
    pub(crate) fn refresh_in_place(&self) {
        let route = self.ivars().route.borrow().clone();
        match route {
            Route::Home => {
                self.home_load_store_lists();
                self.home_load_personal();
            }
            Route::Page(_) => self.show(route),
            _ => {}
        }
    }

    pub(crate) fn reload_page(&self) {
        let route = self.ivars().route.borrow().clone();
        self.show(route);
    }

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

    /// The one place that decides whether a place may open (a lock goes here).
    fn may_open(&self, _route: &Route) -> bool {
        !crate::lockin::app_locked()
    }

    /// Build the current place again (a lock ended).
    pub(crate) fn reshow(&self) {
        let route = self.ivars().route.borrow().clone();
        self.show(route);
    }

    pub(crate) fn navigate(&self, route: Route) {
        if !self.may_open(&route) {
            return;
        }
        // A page opened while the launch animation still runs ends it, so the page is
        // never drawn under it.
        crate::launch::dismiss();
        #[cfg(any(debug_assertions, feature = "test-hooks"))]
        let t0 = std::time::Instant::now();
        #[cfg(any(debug_assertions, feature = "test-hooks"))]
        let kind = route_kind(&route);
        crate::navprobe::click(route_kind(&route));
        self.navigate_now(route);
        #[cfg(any(debug_assertions, feature = "test-hooks"))]
        eprintln!(
            "mica: timing navigate={kind} main_thread={:.1}ms",
            t0.elapsed().as_secs_f64() * 1e3
        );
    }

    fn navigate_now(&self, route: Route) {
        if let Route::Watch(id) = &route {
            self.seed_from_screen(id);
        }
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
        if crate::lockin::app_locked() {
            return;
        }
        let Some(visit) = from.borrow_mut().pop() else {
            return;
        };
        #[cfg(any(debug_assertions, feature = "test-hooks"))]
        let t0 = std::time::Instant::now();
        crate::navprobe::click("back");
        let y = self.scroll_y();
        let cur = self.ivars().route.replace(visit.route.clone());
        push_capped(&mut to.borrow_mut(), Visit { route: cur, y });
        self.ivars().pending_y.set(Some(visit.y));
        self.show(visit.route);
        #[cfg(any(debug_assertions, feature = "test-hooks"))]
        eprintln!(
            "mica: timing navigate=back main_thread={:.1}ms",
            t0.elapsed().as_secs_f64() * 1e3
        );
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
        ctxmenu::install();
    }

    fn on_scroll(&self, e: &NSEvent) {
        if matches!(*self.ivars().route.borrow(), Route::Home) {
            crate::on_main(|d| d.home_check_visible());
        }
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
    pub(crate) fn show(&self, route: Route) {
        crate::lockpage::clear_notice();
        // A locked place is not built: a notice says so, and nothing is requested.
        let locked = crate::lockin::blocked(&route);
        if locked == Some(mica_core::lock::What::App) {
            return;
        }
        crate::timed("settings leave", crate::settings::leave);
        *self.ivars().route.borrow_mut() = route.clone();
        self.space_retitle();
        let v = self.views();
        let refreshing = self.ivars().refreshing.get();
        self.next_generation();
        if !refreshing {
            self.filter_reset();
            self.ivars().items.borrow_mut().clear();
        }
        self.ivars().grid_kind.set(crate::pages::GridKind::Videos);
        self.ivars().playlist_ids.borrow_mut().clear();
        self.set_empty_line("No videos here.");
        if !refreshing {
            crate::timed("grid reload", || v.grid.reloadData());
        }
        if crate::shorts::active() {
            v.watch_scroll.setHasVerticalScroller(true);
            v.watch_scroll
                .setVerticalScrollElasticity(NSScrollElasticity::Automatic);
        }
        crate::shorts::stop();
        if matches!(route, Route::Watch(_) | Route::Shorts(_)) {
            crate::timed("close watch", || self.close_watch());
        } else {
            crate::timed("close watch", || self.close_watch_soon());
        }
        v.browser.setHidden(true);
        v.another.setHidden(true);
        v.show_log.setHidden(true);
        if !refreshing {
            crate::channel::clear_head(&v.head);
            self.ivars().head_page.take();
            crate::timed("purge images", || self.purge_images());
        }
        self.ivars().search_channels.borrow_mut().clear();
        let route_now = route.clone();
        if matches!(route, Route::Home) && locked.is_none() {
            crate::timed("home open", || self.home_open());
        } else {
            self.home_leave(&route_now);
        }
        v.head
            .setHidden(!(matches!(route, Route::Channel(_)) || self.page_head(&route)));
        v.scroll
            .setHidden(matches!(route_now, Route::Home | Route::Settings));
        self.style_nav();
        self.refresh_subs_new();
        crate::timed("relayout", || self.relayout());
        if let Some(what) = locked {
            v.scroll.setHidden(true);
            v.status.setHidden(true);
            crate::lockpage::show_page_notice(self, what);
            return;
        }
        match route {
            Route::Home => crate::timed("load home", || self.load_home()),
            Route::Search(q) => {
                self.remember_search(&q);
                self.load_search(q);
            }
            Route::Channel(id) => self.load_channel(id),
            Route::Watch(id) => {
                v.scroll.setHidden(true);
                self.open_watch_shell(&id);
                self.load_watch(id);
            }
            Route::Shorts(id) => {
                v.scroll.setHidden(true);
                crate::shorts::open(self, &id);
            }
            Route::Page(i) => self.show_page(i),
            Route::Playlist(id) => {
                self.fill_head_for(&Route::Playlist(id.clone()));
                self.load_playlist(id, "This playlist is empty.")
            }
            Route::Settings => crate::timed("settings enter", || crate::settings::enter(self)),
        }
        if !refreshing {
            if !matches!(route_now, Route::Home) {
                fade_in(&v.scroll);
            }
            fade_in(&v.head);
            fade_in(&v.watch_scroll);
        }
    }

    fn show_page(&self, i: usize) {
        let name = SIDE[i];
        if self.show_library(name) {
            return;
        }
        let topic = data::TOPICS.iter().find(|(n, _)| *n == name).map(|t| t.1);
        if let Some(id) = topic {
            let generation = self.ivars().generation.get();
            self.show_status("Loading videos…", false);
            crate::runtime().spawn(async move {
                slow_net().await;
                let r = data::topic(id).await;
                crate::on_main(move |d| match r {
                    Ok(f) => {
                        set_paging(generation, false, f.continuation.clone());
                        d.on_videos(generation, Ok(f.videos));
                    }
                    Err(e) => d.on_videos(generation, Err(e)),
                });
            });
        } else {
            self.show_status(&format!("{name} arrives later in this build."), false);
        }
    }

    /// Home: the latest from subscribed channels, else the topic channels (spec "Data").
    fn load_home(&self) {
        self.ivars().more_topics.borrow_mut().clear();
        crate::timed("prune history", || self.prune_history());
        let generation = self.ivars().generation.get();
        if crate::timed("restore kept", || self.home_restore_kept()) {
            return;
        }
        crate::timed("status", || self.show_status("Loading videos…", false));
        crate::timed("stored page", || self.show_stored_page("home", generation));
        crate::timed("store lists", || self.home_load_store_lists());
        state::with_store(
            |s| s.subscriptions(),
            move |d, subs| {
                if generation != d.ivars().generation.get() {
                    return;
                }
                if subs.as_ref().is_some_and(|s| !s.is_empty()) {
                    // Keeps "new since last time" and Subscriptions by date current.
                    crate::feedsync::refresh(|d, _| {
                        d.refresh_subs_new();
                        if *d.ivars().route.borrow() == Route::Home {
                            d.home_load_store_lists();
                        }
                    });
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
                if generation != d.ivars().generation.get()
                    || d.home_fresh()
                    || !d.ivars().items.borrow().is_empty()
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
        if *self.ivars().route.borrow() == Route::Home {
            self.load_home_view(sources);
            return;
        }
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

    /// A search or topic list loads its next page when the grid nears its end.
    fn more_page(&self, shown: usize) {
        if shown + 6 < self.ivars().items.borrow().len() {
            return;
        }
        let generation = self.ivars().generation.get();
        let job = PAGING.with_borrow_mut(|p| {
            let p = p
                .as_mut()
                .filter(|p| p.generation == generation && !p.busy)?;
            let t = p.token.take()?;
            p.busy = true;
            Some((p.search, t))
        });
        let Some((search, token)) = job else { return };
        crate::runtime().spawn(async move {
            let r = data::more(search, &token).await;
            crate::on_main(move |d| d.on_page_more(generation, token, r));
        });
    }

    fn on_page_more(
        &self,
        generation: u64,
        token: String,
        r: Result<mica_yt::feed::Feed, YtError>,
    ) {
        if generation != self.ivars().generation.get() {
            return;
        }
        match r {
            Ok(f) => {
                PAGING.with_borrow_mut(|p| {
                    if let Some(p) = p.as_mut() {
                        p.busy = false;
                        p.token = f.continuation.clone();
                    }
                });
                let mut videos = f.videos;
                videos.extend(f.playlists);
                crate::playlists::drop_hidden(&mut videos);
                if self.hides_watched_here() {
                    crate::watched::drop_watched(&mut videos);
                }
                let before = self.ivars().items.borrow().len();
                {
                    let mut items = self.ivars().items.borrow_mut();
                    let seen: HashSet<String> = items.iter().map(|v| v.id.clone()).collect();
                    let head = self.ivars().head_page.borrow();
                    items.extend(videos.into_iter().filter(|v| !seen.contains(&v.id)).map(
                        |mut v| {
                            if let (true, Some(h)) = (v.channel.is_empty(), head.as_ref()) {
                                v.channel = h.title.clone();
                                v.avatar = h.avatar.clone();
                            }
                            v
                        },
                    ));
                }
                self.views().grid.reloadData();
                // A page of nothing but watched videos would leave no scroll to ask for more.
                if self.ivars().items.borrow().len() == before {
                    self.more_page(before);
                }
                #[cfg(any(debug_assertions, feature = "test-hooks"))]
                eprintln!(
                    "mica: next page loaded, {} videos now",
                    self.ivars().items.borrow().len()
                );
            }
            Err(e) => {
                eprintln!("mica: next page: {}", data::err_kind(&e));
                // The same page is asked for again the next time the end comes near.
                PAGING.with_borrow_mut(|p| {
                    if let Some(p) = p.as_mut() {
                        p.busy = false;
                        p.token = Some(token);
                    }
                });
            }
        }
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
            Ok(mut more) => {
                crate::playlists::drop_hidden(&mut more);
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
        let r = r.map(|mut items| {
            if !self.is_saved_list() {
                crate::playlists::drop_hidden(&mut items);
            }
            items
        });
        if *self.ivars().route.borrow() == Route::Home {
            crate::pages::report_start_time();
        }
        if *self.ivars().route.borrow() == Route::Home
            && let Ok(items) = &r
        {
            self.store_page("home", items);
        }
        let r = r.map(|mut items| {
            if self.hides_watched_here() {
                crate::watched::drop_watched(&mut items);
            }
            #[cfg(feature = "test-hooks")]
            eprintln!("mica: on_videos keeps {} videos", items.len());
            items
        });
        self.show_videos(generation, r);
    }

    /// Hide watched applies to Subscriptions and search (Home filters its own lists).
    fn hides_watched_here(&self) -> bool {
        match &*self.ivars().route.borrow() {
            Route::Page(i) => SIDE[*i] == "Subscriptions",
            Route::Search(q) => {
                crate::searchfilter::options_for(q).kind
                    != Some(mica_yt::search_params::Kind::Playlist)
            }
            _ => false,
        }
    }

    fn show_videos(&self, generation: u64, r: Result<Vec<VideoItem>, YtError>) {
        if generation != self.ivars().generation.get() {
            return;
        }
        if *self.ivars().route.borrow() == Route::Home
            && let Ok(items) = r
        {
            self.home_set_mix(items, true);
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
        crate::channel::show_loading(self);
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
                set_paging(generation, false, page.feed.continuation.clone());
                crate::channel::fill_head(self, &page);
                *self.ivars().head_page.borrow_mut() = Some(page);
                self.space_retitle();
                self.relayout();
                fade_in(&self.views().head);
                self.on_videos(generation, Ok(videos));
            }
            Err(e) => self.show_error(&e),
        }
    }

    pub(crate) fn open_intake_str(&self, raw: &str) -> bool {
        let Some(intake) = crate::links::parse_intake(raw) else {
            return false;
        };
        if crate::lockin::app_locked() {
            return true;
        }
        let route = match intake {
            crate::links::Intake::Watch(id) => Route::Watch(id),
            crate::links::Intake::Short(id) => Route::Shorts(id),
            crate::links::Intake::Channel(id) => Route::Channel(id),
            crate::links::Intake::Search(q) => Route::Search(q),
            crate::links::Intake::PlayWatchLater => {
                self.play_watch_later();
                return true;
            }
        };
        if self.built() {
            self.navigate(route);
            if std::env::var_os("MICA_TEST_WINDOW").is_none()
                && let Some(w) = self.ivars().window.get()
            {
                w.makeKeyAndOrderFront(None);
            }
        } else {
            PENDING_ROUTE.set(Some(route));
        }
        true
    }

    /// Start the first video of Watch later (what "Play all" there does).
    fn play_watch_later(&self) {
        state::with_store(
            |s| s.playlist_items(mica_store::WATCH_LATER),
            |d, rows| match rows.and_then(|r| r.into_iter().find(|(v, _)| !v.is_short)) {
                Some((v, _)) => d.navigate(Route::Watch(v.id)),
                None => d.toast("Watch later has nothing to play."),
            },
        );
    }

    fn load_watch(&self, id: String) {
        let generation = self.ivars().generation.get();
        crate::runtime().spawn(async move {
            let r = data::watch(&id).await;
            crate::on_main(move |d| d.on_watch(generation, &id, r));
        });
    }

    fn on_watch(&self, generation: u64, id: &str, r: Result<WatchPage, YtError>) {
        if generation != self.ivars().generation.get() {
            return;
        }
        // YouTube answers a removed video with an empty page.
        let r = r.and_then(|p| {
            if p.title.is_empty() && p.related.is_empty() {
                Err(YtError::Removed(p.id))
            } else {
                Ok(p)
            }
        });
        let r = match r {
            Ok(page) => Ok(page),
            Err(_) if crate::downloads::local_file(id).is_some() => {
                let seed = self
                    .ivars()
                    .watch
                    .borrow()
                    .as_ref()
                    .filter(|w| w.page.id == id)
                    .map(|w| w.page.clone());
                Ok(crate::watch::offline_watch_page(id, seed.as_ref()))
            }
            Err(e) => Err(e),
        };
        match r {
            Ok(mut page) => {
                crate::lockin::strip_page(&mut page);
                self.show_status("", false);
                if state::may_remember() {
                    let row = video_row(&page);
                    state::write(move |s| s.add_history(&row, 0.0));
                }
                self.open_watch(page);
                self.space_retitle();
                self.restore_scroll();
            }
            Err(e) => {
                self.close_watch();
                self.show_error(&e);
            }
        }
    }

    pub(crate) fn open_card(&self, i: usize) {
        if self.open_playlist_card(i) {
            return;
        }
        crate::playlists::note_open(self);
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
            self.seed_watch(v.clone());
            self.navigate(Route::Watch(v.id));
        }
    }

    // ---- Search ----

    fn remember_search(&self, q: &str) {
        if state::get::<SearchHistoryPaused>() || !state::may_remember() {
            return;
        }
        let q = q.to_owned();
        state::write(move |s| s.record_search(&q));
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

    // ---- Status ----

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
        let line = error_line(e);
        let v = self.views();
        // A page you can open in a browser instead is offered wherever there is one.
        let page = !matches!(
            &*self.ivars().route.borrow(),
            Route::Page(_) | Route::Playlist(_)
        );
        v.browser
            .setHidden(!(page || matches!(e, YtError::BotCheck(_))));
        v.another.setHidden(true);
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
        thumbs::forget_failed_pictures();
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

/// The one plain line for a failed load: offline, YouTube changed, or too slow.
fn error_line(e: &YtError) -> &'static str {
    match e {
        YtError::Offline | YtError::Network(_) => "You're offline. Check your connection.",
        YtError::Timeout => "YouTube is too slow to answer right now.",
        YtError::RateLimited => "YouTube is asking Mica to slow down. Try again in a minute.",
        YtError::BotCheck(_) => "YouTube wants to check this connection. Open it in your browser.",
        YtError::Parse(_) | YtError::TooLarge | YtError::ClientRejected => {
            "YouTube changed something Mica doesn't understand yet."
        }
        YtError::Removed(_) => "This video isn't available any more.",
        YtError::Private => "This video is private.",
        _ => "Couldn't load this page.",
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
pub(crate) struct Visit {
    pub(crate) route: Route,
    pub(crate) y: f64,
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
        Route::Settings => "settings",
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
/// Fade a placeholder away (140 ms), then take it out of the window.
pub(crate) fn remove_after_fade(v: Retained<NSView>) {
    if crate::startup::reduce_motion() {
        v.removeFromSuperview();
        return;
    }
    crate::keyhud::set_opacity_in(&v, 0.0, motion::POINT_SECS);
    let block = block2::RcBlock::new(move |_t: std::ptr::NonNull<NSTimer>| {
        v.removeFromSuperview();
    });
    // SAFETY: the block only touches the view, on the main thread.
    unsafe {
        NSTimer::scheduledTimerWithTimeInterval_repeats_block(
            motion::POINT_SECS + 0.06,
            false,
            &block,
        );
    }
}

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
    // The bell beside it only makes sense for a channel you follow.
    // SAFETY: main-thread view tree read.
    if let Some(bell) = unsafe { b.superview() }.and_then(|p| {
        p.subviews().iter().find(|v| {
            v.identifier()
                .is_some_and(|i| i.to_string().starts_with("bell:"))
        })
    }) {
        bell.setHidden(!on);
    }
}

/// The channel page's bell button for `on` (tag 1 = notifications on).
pub(crate) fn style_bell(b: &NSButton, on: bool) {
    let (title, fg, bg) = if on {
        ("Notifications on", pal().bg, pal().ink)
    } else {
        ("Notify me", pal().ink, pal().soft)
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
    fn errors_have_plain_lines() {
        assert!(error_line(&YtError::Offline).contains("offline"));
        assert!(error_line(&YtError::Timeout).contains("too slow"));
        assert!(error_line(&YtError::Parse("x".into())).contains("changed"));
    }

    #[test]
    fn swipes_need_a_real_distance() {
        assert_eq!(swipe_step(200.0), -1);
        assert_eq!(swipe_step(-200.0), 1);
        assert_eq!(swipe_step(40.0), 0);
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
