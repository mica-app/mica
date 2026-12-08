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
use crate::{data, guard};

/// The current page's generation, readable from background tasks so a thumbnail for a
/// page the user has left is dropped before it is decoded (review G-3).
static GENERATION: AtomicU64 = AtomicU64::new(0);

const CARD_ID: &str = "card";
const CHIP_BAR_H: f64 = 56.0;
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
}

impl Route {
    /// The sidebar row to highlight.
    fn nav(&self) -> Option<usize> {
        match self {
            Route::Home => Some(0),
            Route::Page(i) => Some(*i),
            _ => None,
        }
    }
}

define_class!(
    /// Flipped (top-left origin) plain view; layer-backed when it needs a fill.
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[name = "MicaFlipView"]
    pub struct FlipView;

    impl FlipView {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }
    }
);

define_class!(
    /// The window's content view: mouse buttons 4 and 5 and swipes go back and forward.
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[name = "MicaRootView"]
    pub struct RootView;

    impl RootView {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }

        #[unsafe(method(otherMouseUp:))]
        fn other_mouse_up(&self, event: &NSEvent) {
            guard(|| match event.buttonNumber() {
                3 => crate::with_app(|d| d.go(-1)),
                4 => crate::with_app(|d| d.go(1)),
                _ => {}
            })
        }

        #[unsafe(method(swipeWithEvent:))]
        fn swipe(&self, event: &NSEvent) {
            guard(|| {
                let dx = event.deltaX();
                if dx > 0.0 {
                    crate::with_app(|d| d.go(-1));
                } else if dx < 0.0 {
                    crate::with_app(|d| d.go(1));
                }
            })
        }
    }
);

define_class!(
    /// Flipped view that never takes mouse events, so an icon inside a button or row
    /// lets the click through.
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[name = "MicaIconView"]
    pub struct IconView;

    impl IconView {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }

        #[unsafe(method(hitTest:))]
        fn hit_test(&self, _point: NSPoint) -> *mut NSView {
            std::ptr::null_mut()
        }
    }
);

define_class!(
    /// The video grid: Return opens the selected card (arrow keys only move).
    #[unsafe(super(NSCollectionView))]
    #[thread_kind = MainThreadOnly]
    #[name = "MicaGridView"]
    pub struct GridView;

    impl GridView {
        #[unsafe(method(keyDown:))]
        fn key_down(&self, event: &NSEvent) {
            guard(|| {
                // 36 Return, 76 Enter.
                if matches!(event.keyCode(), 36 | 76) {
                    let sel = self.selectionIndexPaths();
                    if let Some(p) = sel.anyObject() {
                        let i = p.item() as usize;
                        crate::with_app(|d| d.open_card(i));
                        return;
                    }
                }
                let _: () = unsafe { msg_send![super(self), keyDown: event] };
            })
        }
    }
);

define_class!(
    /// A card's root view: re-lays out its subviews whenever the grid resizes it.
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[name = "MicaCardView"]
    pub struct CardView;

    impl CardView {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }

        #[unsafe(method(resizeSubviewsWithOldSize:))]
        fn resize_subviews(&self, _old: NSSize) {
            guard(|| layout_card(self))
        }
    }
);

define_class!(
    /// One video card. Subviews by index: 0 thumbnail (badge inside), 1 avatar, 2 title,
    /// 3 channel, 4 meta, 5 channel link (transparent button over the channel name).
    #[unsafe(super(NSCollectionViewItem))]
    #[thread_kind = MainThreadOnly]
    #[name = "MicaCardItem"]
    pub struct CardItem;

    impl CardItem {
        #[unsafe(method(loadView))]
        fn load_view(&self) {
            guard(|| self.setView(&build_card(self.mtm())))
        }

        #[unsafe(method(setSelected:))]
        fn set_selected(&self, selected: bool) {
            guard(|| {
                let _: () = unsafe { msg_send![super(self), setSelected: selected] };
                if let Some(l) = thumb(&self.view()).and_then(|t| t.layer()) {
                    l.setBorderWidth(if selected { 2.0 } else { 0.0 });
                }
            })
        }

        /// Images belong to the LRU, not the cells (plan §9 "Reuse").
        #[unsafe(method(prepareForReuse))]
        fn prepare_for_reuse(&self) {
            guard(|| {
                let _: () = unsafe { msg_send![super(self), prepareForReuse] };
                if let Some(t) = thumb(&self.view()) {
                    set_image(&t, None);
                }
            })
        }
    }
);

pub struct Ivars {
    pub(crate) window: OnceCell<Retained<NSWindow>>,
    v: OnceCell<Views>,
    pub(crate) route: RefCell<Route>,
    back: RefCell<Vec<Route>>,
    fwd: RefCell<Vec<Route>>,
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
    /// shortcut: in memory until mica-store's `search_history` lands; feeds suggestions.
    searches: RefCell<Vec<String>>,
    pub(crate) watch: RefCell<Option<crate::watch::WatchViews>>,
    toast_seq: Cell<u64>,
    /// Home's topic channels not loaded yet.
    more_topics: RefCell<Vec<&'static str>>,
    fetching_more: Cell<bool>,
}

pub(crate) struct Views {
    pub(crate) root: Retained<RootView>,
    top: Retained<FlipView>,
    menu: Retained<NSButton>,
    logo: Retained<NSImageView>,
    name: Retained<NSTextField>,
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
    pub(crate) head: Retained<FlipView>,
    scroll: Retained<NSScrollView>,
    grid: Retained<GridView>,
    layout: Retained<NSCollectionViewFlowLayout>,
    pub(crate) watch_scroll: Retained<NSScrollView>,
    status: Retained<NSTextField>,
    retry: Retained<NSButton>,
    toast: Retained<NSTextField>,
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
                let start = std::env::var("MICA_TEST_ROUTE").ok().and_then(|r| test_route(&r));
                self.navigate(start.unwrap_or(Route::Home));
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
            guard(|| self.relayout())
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
            guard(|| self.ivars().items.borrow().len() as NSInteger)
        }

        #[unsafe(method_id(collectionView:itemForRepresentedObjectAtIndexPath:))]
        fn item_for(
            &self,
            cv: &NSCollectionView,
            path: &NSIndexPath,
        ) -> Retained<NSCollectionViewItem> {
            guard(|| {
                let item = cv.makeItemWithIdentifier_forIndexPath(&NSString::from_str(CARD_ID), path);
                let i = path.item() as usize;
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
        fn size_for(&self, cv: &NSCollectionView, _l: &NSCollectionViewLayout, _p: &NSIndexPath) -> NSSize {
            guard(|| {
                let col = col_width(cv.frame().size.width);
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
                    self.open_card(p.item() as usize);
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

/// `MICA_TEST_ROUTE=watch:<id>|channel:<id>|search:<q>` opens a screen in a test window.
fn test_route(s: &str) -> Option<Route> {
    let (kind, arg) = s.split_once(':')?;
    Some(match kind {
        "watch" => Route::Watch(arg.into()),
        "channel" => Route::Channel(arg.into()),
        "search" => Route::Search(arg.into()),
        _ => return None,
    })
}

impl Delegate {
    pub fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(Ivars {
            window: OnceCell::new(),
            v: OnceCell::new(),
            route: RefCell::new(Route::Home),
            back: RefCell::new(Vec::new()),
            fwd: RefCell::new(Vec::new()),
            items: RefCell::new(Vec::new()),
            generation: Cell::new(0),
            cache: RefCell::new(Lru::new(CACHE_BYTES)),
            inflight: RefCell::new(HashSet::new()),
            waiting: RefCell::new(HashMap::new()),
            collapsed: Cell::new(false),
            rail_shown: Cell::new(false),
            chip: Cell::new(0),
            searches: RefCell::new(Vec::new()),
            watch: RefCell::new(None),
            toast_seq: Cell::new(0),
            more_topics: RefCell::new(Vec::new()),
            fetching_more: Cell::new(false),
        });
        unsafe { msg_send![super(this), init] }
    }

    pub(crate) fn views(&self) -> &Views {
        self.ivars()
            .v
            .get()
            .unwrap_or_else(|| crate::fatal("views used before the window was built"))
    }

    pub(crate) fn target(&self) -> Option<&AnyObject> {
        Some(self.as_ref())
    }

    fn build(&self) {
        let mtm = self.mtm();
        let app = NSApplication::sharedApplication(mtm);
        let test = std::env::var_os("MICA_TEST_WINDOW").is_some();
        app.setActivationPolicy(if test {
            NSApplicationActivationPolicy::Accessory
        } else {
            NSApplicationActivationPolicy::Regular
        });
        app.setAppearance(
            NSAppearance::appearanceNamed(unsafe { NSAppearanceNameDarkAqua }).as_deref(),
        );
        app.setMainMenu(Some(&main_menu(mtm)));

        let style = NSWindowStyleMask::Titled
            | NSWindowStyleMask::Closable
            | NSWindowStyleMask::Miniaturizable
            | NSWindowStyleMask::Resizable
            | NSWindowStyleMask::FullSizeContentView;
        let window = unsafe {
            NSWindow::initWithContentRect_styleMask_backing_defer(
                NSWindow::alloc(mtm),
                NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(1440.0, 900.0)),
                style,
                NSBackingStoreType::Buffered,
                false,
            )
        };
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
        window.setBackgroundColor(Some(&color(BG)));
        window.setDelegate(Some(ProtocolObject::from_ref(self)));

        let v = self.build_views(mtm);
        window.setContentView(Some(&v.root));
        unsafe {
            window.setInitialFirstResponder(Some(&v.field));
            v.field.setNextKeyView(Some(&v.grid));
            v.grid.setNextKeyView(Some(&v.field));
        }
        let _ = self.ivars().v.set(v);
        let _ = self.ivars().window.set(window.clone());
        self.style_chips();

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
        let root: Retained<RootView> = unsafe { msg_send![RootView::alloc(mtm), init] };
        root.setWantsLayer(true);
        if let Some(l) = root.layer() {
            l.setBackgroundColor(Some(&color(BG).CGColor()));
        }

        // Top bar.
        let top = flip(mtm, None, 0.0);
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
        let name = label(mtm, "Mica", 18.0, true, INK);
        let pill = flip(mtm, Some(BG), 20.0);
        if let Some(l) = pill.layer() {
            l.setBorderWidth(1.0);
            l.setBorderColor(Some(&color(LINE).CGColor()));
        }
        let field = NSTextField::new(mtm);
        field.setBordered(false);
        field.setDrawsBackground(false);
        field.setFocusRingType(NSFocusRingType::None);
        field.setFont(Some(&font(14.0, false)));
        field.setTextColor(Some(&color(INK)));
        field.setPlaceholderAttributedString(Some(&attributed("Search", 14.0, false, MUTE)));
        field.setAccessibilityLabel(Some(ns_string!("Search YouTube")));
        unsafe {
            field.setTarget(t);
            field.setAction(Some(sel!(runSearch:)));
            field.setDelegate(Some(ProtocolObject::from_ref(self)));
        }
        let go = icon_button(mtm, icons::SEARCH, "Search", t, sel!(runSearch:));
        go.setWantsLayer(true);
        if let Some(l) = go.layer() {
            l.setBackgroundColor(Some(&color(SOFT).CGColor()));
        }
        let divider = flip(mtm, Some(LINE), 0.0);
        pill.addSubview(&field);
        pill.addSubview(&go);
        pill.addSubview(&divider);
        let suggest = flip(mtm, Some(SOFT), 12.0);
        suggest.setHidden(true);
        suggest.setAccessibilityRole(Some(unsafe { NSAccessibilityListRole }));
        suggest.setAccessibilityLabel(Some(ns_string!("Search suggestions")));
        let downloads = icon_button(mtm, icons::DOWNLOADS, "Downloads", t, sel!(showDownloads:));
        // The Customize drawer is milestone B; until then the button says so (no dead buttons).
        let customize = icon_button(mtm, icons::CUSTOMIZE, "Customize", t, sel!(retry:));
        dim(&customize, "Customize arrives later in this build");
        for v in [
            &*menu as &NSView,
            &logo,
            &name,
            &pill,
            &downloads,
            &customize,
        ] {
            top.addSubview(v);
        }

        // Sidebar.
        let side_doc = flip(mtm, Some(BG), 0.0);
        let mut side = Vec::new();
        for (i, entry) in SIDE.iter().enumerate() {
            let row = flip(mtm, None, 10.0);
            match *entry {
                Side::Item(text, svg, _) => {
                    row.addSubview(&icons::view(mtm, svg, 20.0, &color(INK).CGColor()));
                    row.addSubview(&label(mtm, text, 14.0, false, INK));
                    let hit = text_button(mtm, "", t, sel!(navClicked:));
                    hit.setTransparent(true);
                    hit.setTag(i as NSInteger);
                    hit.setAccessibilityLabel(Some(&NSString::from_str(text)));
                    row.addSubview(&hit);
                }
                Side::Header(text) => row.addSubview(&label(mtm, text, 15.0, true, INK)),
                Side::Rule => {
                    row.setWantsLayer(true);
                    if let Some(l) = row.layer() {
                        l.setBackgroundColor(Some(&color(LINE).CGColor()));
                    }
                }
            }
            side_doc.addSubview(&row);
            side.push(row);
        }
        let side_scroll = NSScrollView::new(mtm);
        side_scroll.setDocumentView(Some(&side_doc));
        side_scroll.setDrawsBackground(false);
        // No scroller: it would take 15 pt of the 72 pt rail; wheel and trackpad still scroll.
        side_scroll.setHasVerticalScroller(false);

        // Chip bar (Home only).
        let chip_bar = flip(mtm, Some(BG), 0.0);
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
                chip_bar.addSubview(&b);
                b
            })
            .collect();

        // Channel header (Channel only), filled in `show_channel`.
        let head = flip(mtm, Some(BG), 0.0);

        // Grid.
        let layout = NSCollectionViewFlowLayout::new(mtm);
        layout.setMinimumInteritemSpacing(GAP_X);
        layout.setMinimumLineSpacing(GAP_Y);
        layout.setSectionInset(NSEdgeInsets {
            top: 12.0,
            left: PAD,
            bottom: 40.0,
            right: PAD,
        });
        let grid: Retained<GridView> = unsafe { msg_send![GridView::alloc(mtm), init] };
        grid.setCollectionViewLayout(Some(&layout));
        unsafe {
            grid.registerClass_forItemWithIdentifier(
                Some(CardItem::class()),
                &NSString::from_str(CARD_ID),
            );
            grid.setDataSource(Some(ProtocolObject::from_ref(self)));
            grid.setDelegate(Some(ProtocolObject::from_ref(self)));
        }
        grid.setSelectable(true);
        grid.setBackgroundColors(Some(&NSArray::from_retained_slice(&[color(BG)])));
        grid.setAccessibilityLabel(Some(ns_string!("Videos")));
        let scroll = NSScrollView::new(mtm);
        scroll.setDocumentView(Some(&grid));
        scroll.setHasVerticalScroller(true);
        scroll.setBackgroundColor(&color(BG));

        let watch_scroll = NSScrollView::new(mtm);
        watch_scroll.setHasVerticalScroller(true);
        watch_scroll.setBackgroundColor(&color(BG));
        watch_scroll.setHidden(true);

        let status = label(mtm, "", 14.0, false, MUTE);
        status.setAlignment(NSTextAlignment::Center);
        let retry = pill_button(mtm, "Try again", t, sel!(retry:), false);
        retry.setHidden(true);
        let toast = label(mtm, "", 14.0, true, BG);
        toast.setAlignment(NSTextAlignment::Center);
        toast.setDrawsBackground(true);
        toast.setBackgroundColor(Some(&color(INK)));
        toast.setWantsLayer(true);
        if let Some(l) = toast.layer() {
            l.setCornerRadius(18.0);
            l.setMasksToBounds(true);
        }
        toast.setHidden(true);

        for v in [
            &*top as &NSView,
            &side_scroll,
            &chip_bar,
            &head,
            &scroll,
            &watch_scroll,
            &status,
            &retry,
            &suggest,
            &toast,
        ] {
            root.addSubview(v);
        }
        Views {
            root,
            top,
            menu,
            logo,
            name,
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
            head,
            scroll,
            grid,
            layout,
            watch_scroll,
            status,
            retry,
            toast,
        }
    }

    pub(crate) fn relayout(&self) {
        let Some(v) = self.ivars().v.get() else {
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

        // Top bar: controls start after the traffic lights.
        v.top.setFrame(rect(0.0, 0.0, w, TOP_BAR));
        let lx = 80.0;
        v.menu.setFrame(rect(lx, 8.0, 40.0, 40.0));
        v.logo.setFrame(rect(lx + 52.0, 13.0, 30.0, 30.0));
        v.name.sizeToFit();
        let nh = v.name.frame().size.height;
        v.name
            .setFrame(rect(lx + 90.0, (TOP_BAR - nh) / 2.0, 60.0, nh));
        v.customize.setFrame(rect(w - 16.0 - 40.0, 8.0, 40.0, 40.0));
        v.downloads.setFrame(rect(w - 16.0 - 84.0, 8.0, 40.0, 40.0));
        let pw = (w - 2.0 * (lx + 170.0)).clamp(200.0, 620.0);
        let px = (w - pw) / 2.0;
        v.pill.setFrame(rect(px, 8.0, pw, 40.0));
        v.field.setFrame(rect(16.0, 11.0, pw - 64.0 - 24.0, 18.0));
        v.go.setFrame(rect(pw - 64.0, 0.0, 64.0, 40.0));
        if let Some(d) = v.pill.subviews().iter().nth(2) {
            d.setFrame(rect(pw - 65.0, 0.0, 1.0, 40.0));
        }
        let rows = v.suggest.subviews().count() as f64;
        v.suggest
            .setFrame(rect(px, 52.0, pw - 64.0, rows * 36.0 + 12.0));

        // Sidebar.
        let mut y = 4.0;
        for (row, entry) in v.side.iter().zip(SIDE) {
            let subs = row.subviews();
            let sub = |k: usize| subs.iter().nth(k);
            match entry {
                Side::Item(_, _, in_rail) => {
                    let visible = !collapsed || in_rail;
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
                        row.setFrame(rect(2.0, y, RAIL - 4.0, 68.0));
                        icon.setFrame(rect((RAIL - 4.0 - 20.0) / 2.0, 14.0, 20.0, 20.0));
                        if let Some(t) = &text {
                            t.setAlignment(NSTextAlignment::Center);
                            t.setFrame(rect(0.0, 42.0, RAIL - 4.0, th));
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
                Side::Header(_) => {
                    row.setHidden(collapsed);
                    if !collapsed {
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
            Route::Home => CHIP_BAR_H,
            Route::Channel(_) => 148.0,
            _ => 0.0,
        };
        v.chip_bar.setFrame(rect(sw, TOP_BAR, cw, CHIP_BAR_H));
        let mut x = PAD;
        for c in &v.chips {
            let tw = c.attributedTitle().size().width.ceil();
            c.setFrame(rect(x, 12.0, tw + 24.0, CHIP_H));
            x += tw + 24.0 + 12.0;
        }
        v.head.setFrame(rect(sw, TOP_BAR, cw, above));
        crate::channel::layout_head(&v.head, cw);
        let ch = h - TOP_BAR - above;
        v.scroll.setFrame(rect(sw, TOP_BAR + above, cw, ch));
        v.layout.invalidateLayout();
        v.watch_scroll.setFrame(rect(sw, TOP_BAR, cw, h - TOP_BAR));
        if !v.watch_scroll.isHidden() {
            self.layout_watch();
        }
        v.status.setFrame(rect(
            sw + PAD,
            TOP_BAR + above + ch / 3.0,
            cw - 2.0 * PAD,
            20.0,
        ));
        v.retry.setFrame(rect(
            sw + cw / 2.0 - 60.0,
            TOP_BAR + above + ch / 3.0 + 36.0,
            120.0,
            36.0,
        ));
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
                let fill = on.then(|| color(SOFT).CGColor());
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
            }
            if let Some(hit) = row.subviews().iter().nth(2) {
                hit.setAccessibilitySelected(on);
            }
        }
    }

    // ---- Router ----

    /// Go to `route`, remembering where we were (back) and clearing forward.
    pub(crate) fn navigate(&self, route: Route) {
        let prev = self.ivars().route.replace(route.clone());
        if self.ivars().v.get().is_some() && prev != route {
            self.ivars().back.borrow_mut().push(prev);
            self.ivars().fwd.borrow_mut().clear();
        }
        self.show(route);
    }

    /// -1 back, +1 forward.
    pub(crate) fn go(&self, step: i32) {
        let (from, to) = if step < 0 {
            (&self.ivars().back, &self.ivars().fwd)
        } else {
            (&self.ivars().fwd, &self.ivars().back)
        };
        let Some(r) = from.borrow_mut().pop() else {
            return;
        };
        let cur = self.ivars().route.replace(r.clone());
        to.borrow_mut().push(cur);
        self.show(r);
    }

    /// Build the screen for `route`. The previous screen's data and images go: only the
    /// route values stay in the back list.
    fn show(&self, route: Route) {
        *self.ivars().route.borrow_mut() = route.clone();
        let v = self.views();
        self.next_generation();
        self.ivars().items.borrow_mut().clear();
        v.grid.reloadData();
        self.close_watch();
        v.chip_bar.setHidden(!matches!(route, Route::Home));
        v.head.setHidden(!matches!(route, Route::Channel(_)));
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
                self.load_grid(async move { data::search(&q).await.map(|f| f.videos) });
            }
            Route::Channel(id) => self.load_channel(id),
            Route::Watch(id) => {
                v.scroll.setHidden(true);
                self.load_watch(id);
            }
            Route::Page(i) => self.show_page(i),
        }
    }

    fn show_page(&self, i: usize) {
        let Side::Item(name, ..) = SIDE[i] else {
            return;
        };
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

    /// Home: the topic channels until subscriptions exist (spec "Data"); a chip runs a
    /// search for its topic.
    fn load_home(&self) {
        let chip = self.ivars().chip.get();
        self.ivars().more_topics.borrow_mut().clear();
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
        // Two topics first; the rest load as the grid nears its end. Each topic page
        // parse leaves 2–3 MB of malloc residue (open bug), so five at launch broke the
        // idle gate (50 MB).
        let (first, rest) = data::TOPICS.split_at(2);
        self.ivars()
            .more_topics
            .borrow_mut()
            .extend(rest.iter().map(|t| t.1));
        let first: Vec<&'static str> = first.iter().map(|t| t.1).collect();
        self.load_grid(async move {
            let mut feeds = Vec::new();
            let mut last_err = None;
            for id in first {
                match data::topic(id).await {
                    Ok(f) => feeds.push(f.videos),
                    Err(e) => last_err = Some(e),
                }
            }
            match (feeds.is_empty(), last_err) {
                (true, Some(e)) => Err(e),
                _ => Ok(data::interleave(feeds)),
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
        let Some(id) = next else { return };
        self.ivars().fetching_more.set(true);
        let generation = self.ivars().generation.get();
        crate::runtime().spawn(async move {
            let r = data::topic(id).await;
            crate::on_main(move |d| d.on_more(generation, r.map(|f| f.videos)));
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
            Err(e) => eprintln!("mica: more for Home: {e}"),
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
            let r = fetch.await;
            crate::on_main(move |d| d.on_videos(generation, r));
        });
    }

    fn on_videos(&self, generation: u64, r: Result<Vec<VideoItem>, YtError>) {
        if generation != self.ivars().generation.get() {
            return;
        }
        match r {
            Ok(items) => {
                let empty = items.is_empty();
                *self.ivars().items.borrow_mut() = items;
                self.views().grid.reloadData();
                self.show_status(if empty { "No videos here." } else { "" }, empty);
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
                let videos = std::mem::take(&mut page.feed.videos);
                crate::channel::fill_head(self, &page);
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
                self.open_watch(page);
            }
            Err(e) => self.show_error(&e),
        }
    }

    pub(crate) fn open_card(&self, i: usize) {
        let id = self.ivars().items.borrow().get(i).map(|v| v.id.clone());
        if let Some(id) = id {
            self.navigate(Route::Watch(id));
        }
    }

    // ---- Search suggestions ----

    fn remember_search(&self, q: &str) {
        let mut s = self.ivars().searches.borrow_mut();
        s.retain(|x| !x.eq_ignore_ascii_case(q));
        s.insert(0, q.to_owned());
        s.truncate(50);
    }

    /// Past searches that start with what is typed (plan §4: suggestions also come from
    /// YouTube; that source is an open bug until its host is allowed).
    fn update_suggestions(&self) {
        let v = self.views();
        let typed = v.field.stringValue().to_string().to_lowercase();
        let matches = suggestions(&self.ivars().searches.borrow(), &typed);
        for old in v.suggest.subviews().iter() {
            old.removeFromSuperview();
        }
        for (i, q) in matches.iter().enumerate() {
            let b = text_button(self.mtm(), q, self.target(), sel!(pickSuggestion:));
            b.setAttributedTitle(&attributed(q, 14.0, false, INK));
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

    fn style_chips(&self) {
        let on = self.ivars().chip.get();
        for (i, c) in self.views().chips.iter().enumerate() {
            let (fg, bg) = if i == on { (BG, INK) } else { (INK, SOFT) };
            c.setAttributedTitle(&attributed(CHIPS[i], 14.0, true, fg));
            c.setAccessibilitySelected(i == on);
            if let Some(l) = c.layer() {
                l.setBackgroundColor(Some(&color(bg).CGColor()));
            }
        }
    }

    fn pill_focus(&self, on: bool) {
        if let Some(l) = self.views().pill.layer() {
            l.setBorderColor(Some(&color(if on { ACC } else { LINE }).CGColor()));
        }
    }

    pub(crate) fn show_status(&self, text: &str, retry: bool) {
        let v = self.views();
        v.status.setStringValue(&NSString::from_str(text));
        v.status.setHidden(text.is_empty());
        v.retry.setHidden(!retry);
        if retry {
            announce(&v.status, text);
        }
    }

    /// One plain line and a retry button (DESIGN.md "Empty and error states").
    fn show_error(&self, e: &YtError) {
        eprintln!("mica: {e}");
        let line = match e {
            YtError::RateLimited => "YouTube is asking Mica to slow down. Try again in a minute.",
            YtError::BotCheck(_) => "YouTube wants to check this connection.",
            _ => "Couldn't load this page. Check your connection.",
        };
        self.show_status(line, true);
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

    // ---- Cards and thumbnails ----

    fn configure(&self, view: &NSView, v: &VideoItem, index: usize) {
        let subs = view.subviews();
        let sub = |k: usize| subs.iter().nth(k);
        let (Some(thumb), Some(avatar), Some(title), Some(channel), Some(meta), Some(link)) =
            (sub(0), sub(1), sub(2), sub(3), sub(4), sub(5))
        else {
            return;
        };
        let img = self.ivars().cache.borrow_mut().get(&v.id);
        set_image(&thumb, img.as_deref());
        if img.is_none()
            && let Some(url) = images::thumb_url(&v.id)
        {
            let w = view.frame().size.width.max(320.0);
            self.load_thumb(&v.id, url, (w * 1.5) as i32);
        }
        if let Some(badge) = thumb
            .subviews()
            .iter()
            .next()
            .and_then(|b| b.downcast::<NSTextField>().ok())
        {
            let text = if v.live {
                Some("Live")
            } else {
                v.length.as_deref()
            };
            badge.setHidden(text.is_none());
            badge.setStringValue(&NSString::from_str(text.unwrap_or("")));
        }
        if let Some(l) = avatar.layer() {
            l.setBackgroundColor(Some(&color(avatar_hue(&v.channel)).CGColor()));
        }
        let meta_text = join([v.views.as_deref(), v.published.as_deref()], " · ");
        for (field, text) in [
            (title, v.title.as_str()),
            (channel, v.channel.as_str()),
            (meta, meta_text.as_str()),
        ] {
            if let Ok(f) = field.downcast::<NSTextField>() {
                f.setStringValue(&NSString::from_str(text));
            }
        }
        if let Ok(b) = link.downcast::<NSButton>() {
            b.setTag(index as NSInteger);
            b.setHidden(v.channel_id.is_none());
            b.setAccessibilityLabel(Some(&NSString::from_str(&format!("Open {}", v.channel))));
        }
        let length = v.length.as_deref().or(v.live.then_some("live"));
        let a11y = join(
            [
                Some(v.title.as_str()),
                Some(v.channel.as_str()),
                length,
                Some(&meta_text),
            ],
            ", ",
        );
        view.setAccessibilityLabel(Some(&NSString::from_str(&a11y)));
        // VoiceOver reads "row 2, column 3" (plan §4 Accessibility).
        let cols = cols_for(self.views().grid.frame().size.width);
        view.setAccessibilityRowIndexRange(NSRange::new(index / cols, 1));
        view.setAccessibilityColumnIndexRange(NSRange::new(index % cols, 1));
        layout_card(view);
    }

    /// Show the image at `url` (cached under `key`) in `view`, outside the grid.
    pub(crate) fn thumb_into(&self, view: &NSView, key: &str, url: &str, max_px: i32) {
        if let Some(img) = self.ivars().cache.borrow_mut().get(key) {
            set_image(view, Some(&img));
            return;
        }
        self.ivars()
            .waiting
            .borrow_mut()
            .entry(key.to_owned())
            .or_default()
            .push(view.retain());
        self.load_thumb(key, url.to_owned(), max_px);
    }

    /// Fetch and decode one thumbnail with at most 6 in flight; a page the user has left
    /// is dropped before its bytes are decoded (review G-3).
    fn load_thumb(&self, id: &str, url: String, max_px: i32) {
        if !self.ivars().inflight.borrow_mut().insert(id.to_owned()) {
            return;
        }
        let Some(yt) = crate::yt() else { return };
        let (id, generation) = (id.to_owned(), self.ivars().generation.get());
        let current = move || GENERATION.load(Ordering::Acquire) == generation;
        crate::runtime().spawn(async move {
            let img = async {
                let _permit = crate::thumb_permits().acquire().await.ok()?;
                if !current() {
                    return None;
                }
                let bytes = yt
                    .yt
                    .get_image(&url)
                    .await
                    .inspect_err(|e| eprintln!("mica: thumbnail {id}: {e}"))
                    .ok()?;
                if !current() {
                    return None;
                }
                tokio::task::spawn_blocking(move || images::decode(&bytes, max_px))
                    .await
                    .ok()?
            }
            .await;
            crate::on_main(move |d| d.on_thumb(generation, id, img));
        });
    }

    fn on_thumb(&self, generation: u64, id: String, img: Option<Surface>) {
        if generation != self.ivars().generation.get() {
            if let Some(img) = img {
                img.purge();
            }
            return;
        }
        let settled = {
            let mut f = self.ivars().inflight.borrow_mut();
            f.remove(&id);
            f.is_empty()
        };
        if settled {
            crate::release_free_memory_soon();
        }
        let Some(img) = img else { return };
        let img = Rc::new(img);
        let cost = img.bytes();
        let evicted = self
            .ivars()
            .cache
            .borrow_mut()
            .put(id.clone(), img.clone(), cost);
        for old in evicted {
            if Rc::strong_count(&old) == 1 {
                old.purge();
            }
        }
        if let Some(views) = self.ivars().waiting.borrow_mut().remove(&id) {
            for v in views {
                set_image(&v, Some(&img));
            }
        }
        let grid = &self.views().grid;
        let items = self.ivars().items.borrow();
        for (i, v) in items.iter().enumerate() {
            if v.id != id {
                continue;
            }
            let path = NSIndexPath::indexPathForItem_inSection(i as NSInteger, 0);
            if let Some(t) = grid
                .itemAtIndexPath(&path)
                .and_then(|item| thumb(&item.view()))
            {
                set_image(&t, Some(&img));
            }
        }
    }
}

/// Up to 8 past searches starting with `typed` (case-insensitive), most recent first.
fn suggestions(past: &[String], typed: &str) -> Vec<String> {
    if typed.is_empty() {
        return past.iter().take(8).cloned().collect();
    }
    past.iter()
        .filter(|q| q.to_lowercase().starts_with(typed) && q.to_lowercase() != typed)
        .take(8)
        .cloned()
        .collect()
}

pub(crate) fn join<'a>(parts: impl IntoIterator<Item = Option<&'a str>>, sep: &str) -> String {
    parts
        .into_iter()
        .flatten()
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(sep)
}

/// A muted placeholder colour per channel until avatars load.
pub(crate) fn avatar_hue(channel: &str) -> u32 {
    let h = channel
        .bytes()
        .fold(0usize, |a, b| a.wrapping_mul(31).wrapping_add(b as usize));
    AVATARS[h % AVATARS.len()]
}

/// Post a VoiceOver announcement (plan §4 "Announcements").
pub(crate) fn announce(view: &NSView, text: &str) {
    let info = NSDictionary::<NSString, AnyObject>::from_slices(
        &[unsafe { NSAccessibilityAnnouncementKey }],
        &[NSString::from_str(text).as_ref()],
    );
    unsafe {
        NSAccessibilityPostNotificationWithUserInfo(
            view,
            NSAccessibilityAnnouncementRequestedNotification,
            Some(&info),
        )
    };
}

const TITLE_2_LINES: f64 = 38.0;

/// Columns for a grid `grid_w` points wide: 3 from 860, 2 from 520, else 1 (plan §4,
/// the prototype's rule).
fn cols_for(grid_w: f64) -> usize {
    if grid_w >= 860.0 {
        3
    } else if grid_w >= 520.0 {
        2
    } else {
        1
    }
}

fn col_width(grid_w: f64) -> f64 {
    let n = cols_for(grid_w) as f64;
    ((grid_w - 2.0 * PAD - (n - 1.0) * GAP_X) / n)
        .floor()
        .max(160.0)
}

/// Position a card's subviews for its current width (see `CardItem` for the order).
fn layout_card(view: &NSView) {
    let w = view.frame().size.width;
    let th = (w * 9.0 / 16.0).round();
    let subs = view.subviews();
    let sub = |k: usize| subs.iter().nth(k);
    let (Some(thumb), Some(avatar), Some(title), Some(channel), Some(meta), Some(link)) =
        (sub(0), sub(1), sub(2), sub(3), sub(4), sub(5))
    else {
        return;
    };
    thumb.setFrame(rect(0.0, 0.0, w, th));
    if let Some(badge) = thumb
        .subviews()
        .iter()
        .next()
        .and_then(|b| b.downcast::<NSTextField>().ok())
    {
        badge.sizeToFit();
        let bw = badge.frame().size.width + 10.0;
        badge.setFrame(rect(w - 8.0 - bw, th - 8.0 - 20.0, bw, 20.0));
    }
    avatar.setFrame(rect(0.0, th + 12.0, 36.0, 36.0));
    let tw = w - 48.0 - 8.0;
    let mut y = th + 12.0;
    let h = text_height(&title, tw).min(TITLE_2_LINES);
    title.setFrame(rect(48.0, y, tw, h));
    y += h + 4.0;
    // On a channel's own page the cards carry no channel name: the meta line moves up.
    let named = channel
        .downcast_ref::<NSTextField>()
        .map(|c| c.attributedStringValue().size().width.ceil().min(tw))
        .filter(|w| *w > 0.0);
    channel.setFrame(rect(48.0, y, tw, 18.0));
    link.setFrame(rect(48.0, y, named.unwrap_or(0.0), 18.0));
    meta.setFrame(rect(
        48.0,
        if named.is_some() { y + 18.0 } else { y },
        tw,
        18.0,
    ));
}

/// Height a wrapping label needs at width `w`.
pub(crate) fn text_height(label: &NSView, w: f64) -> f64 {
    label
        .downcast_ref::<NSTextField>()
        .and_then(|t| t.cell())
        .map_or(19.0, |c| {
            c.cellSizeForBounds(rect(0.0, 0.0, w, 100_000.0)).height
        })
}

fn card_height(w: f64) -> f64 {
    (w * 9.0 / 16.0).round() + 12.0 + TITLE_2_LINES + 4.0 + 36.0
}

pub(crate) fn rect(x: f64, y: f64, w: f64, h: f64) -> NSRect {
    NSRect::new(NSPoint::new(x, y), NSSize::new(w, h))
}

fn thumb(card: &NSView) -> Option<Retained<NSView>> {
    card.subviews().iter().next()
}

pub(crate) fn set_image(view: &NSView, img: Option<&Surface>) {
    if let Some(l) = view.layer() {
        // SAFETY: an IOSurface is a valid `contents` object for CALayer.
        unsafe { l.setContents(img.map(Surface::as_contents)) };
    }
}

pub fn icon_host(mtm: MainThreadMarker) -> Retained<NSView> {
    let v: Retained<IconView> = unsafe { msg_send![IconView::alloc(mtm), init] };
    Retained::into_super(v)
}

pub(crate) fn flip(mtm: MainThreadMarker, bg: Option<u32>, radius: f64) -> Retained<FlipView> {
    let v: Retained<FlipView> = unsafe { msg_send![FlipView::alloc(mtm), init] };
    if bg.is_some() || radius > 0.0 {
        v.setWantsLayer(true);
        if let Some(l) = v.layer() {
            if let Some(bg) = bg {
                l.setBackgroundColor(Some(&color(bg).CGColor()));
            }
            l.setCornerRadius(radius);
            l.setMasksToBounds(radius > 0.0);
        }
    }
    v
}

pub(crate) fn label(
    mtm: MainThreadMarker,
    text: &str,
    size: f64,
    strong: bool,
    ink: u32,
) -> Retained<NSTextField> {
    let l = NSTextField::labelWithString(&NSString::from_str(text), mtm);
    l.setFont(Some(&font(size, strong)));
    l.setTextColor(Some(&color(ink)));
    l.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
    l
}

/// A label that wraps onto as many lines as it needs (or `max_lines`, 0 = no limit).
pub(crate) fn wrapping(
    mtm: MainThreadMarker,
    text: &str,
    size: f64,
    strong: bool,
    ink: u32,
    max_lines: isize,
) -> Retained<NSTextField> {
    let l = label(mtm, text, size, strong, ink);
    l.setUsesSingleLineMode(false);
    l.setLineBreakMode(NSLineBreakMode::ByWordWrapping);
    l.setMaximumNumberOfLines(max_lines);
    if let Some(c) = l.cell() {
        c.setTruncatesLastVisibleLine(max_lines > 0);
        c.setWraps(true);
    }
    l
}

pub(crate) fn attributed(
    text: &str,
    size: f64,
    strong: bool,
    ink: u32,
) -> Retained<NSAttributedString> {
    let f = font(size, strong);
    let c = color(ink);
    let keys = unsafe { [NSFontAttributeName, NSForegroundColorAttributeName] };
    let vals: [&AnyObject; 2] = [f.as_ref(), c.as_ref()];
    let attrs = NSDictionary::from_slices(&keys, &vals);
    unsafe {
        NSAttributedString::initWithString_attributes(
            NSAttributedString::alloc(),
            &NSString::from_str(text),
            Some(&attrs),
        )
    }
}

/// The Reel-less mark at 2x its 30 pt size. A PNG rendered from
/// design/icons/mica-mark.svg, because drawing that SVG (drop-shadow filters) loads
/// CoreImage and Metal into the process: +11 MB footprint, measured 2026-12-06.
fn logo_image() -> Option<Retained<NSImage>> {
    let png = NSData::with_bytes(include_bytes!("../assets/mica-mark-60.png"));
    let img = NSImage::initWithData(NSImage::alloc(), &png)?;
    img.setSize(NSSize::new(30.0, 30.0));
    Some(img)
}

pub(crate) fn text_button(
    mtm: MainThreadMarker,
    title: &str,
    target: Option<&AnyObject>,
    action: Sel,
) -> Retained<NSButton> {
    let b = unsafe {
        NSButton::buttonWithTitle_target_action(
            &NSString::from_str(title),
            target,
            Some(action),
            mtm,
        )
    };
    b.setBordered(false);
    b
}

/// A rounded pill button: `primary` is `ink` on `bg` (Subscribe), else `soft`.
pub(crate) fn pill_button(
    mtm: MainThreadMarker,
    title: &str,
    target: Option<&AnyObject>,
    action: Sel,
    primary: bool,
) -> Retained<NSButton> {
    let b = text_button(mtm, title, target, action);
    let (fg, bg) = if primary { (BG, INK) } else { (INK, SOFT) };
    b.setAttributedTitle(&attributed(title, 14.0, true, fg));
    b.setWantsLayer(true);
    if let Some(l) = b.layer() {
        l.setCornerRadius(18.0);
        l.setBackgroundColor(Some(&color(bg).CGColor()));
    }
    b
}

/// A control for a feature that arrives later: dimmed, and its tooltip and VoiceOver
/// help say when (spec "Controls for features that arrive later").
/// Pressing it shows that line as a toast, so it never silently does nothing.
pub(crate) fn dim(b: &NSButton, when: &str) {
    b.setAlphaValue(0.6);
    b.setToolTip(Some(&NSString::from_str(when)));
    b.setAccessibilityHelp(Some(&NSString::from_str(when)));
    unsafe { b.setAction(Some(sel!(laterNote:))) };
}

/// A 40 × 40 borderless button showing one of Mica's icons (DESIGN.md §4: icon buttons
/// in the top bar are at least 40 pt).
fn icon_button(
    mtm: MainThreadMarker,
    svg: &str,
    a11y: &str,
    target: Option<&AnyObject>,
    action: Sel,
) -> Retained<NSButton> {
    let b = text_button(mtm, "", target, action);
    let icon = icons::view(mtm, svg, 20.0, &color(INK).CGColor());
    icon.setFrameOrigin(NSPoint::new(10.0, 10.0));
    b.addSubview(&icon);
    b.setAccessibilityLabel(Some(&NSString::from_str(a11y)));
    b.setToolTip(Some(&NSString::from_str(a11y)));
    b
}

fn build_card(mtm: MainThreadMarker) -> Retained<NSView> {
    let card: Retained<CardView> = unsafe { msg_send![CardView::alloc(mtm), init] };
    card.setAccessibilityElement(true);
    card.setAccessibilityRole(Some(unsafe { NSAccessibilityCellRole }));
    let th = flip(mtm, Some(SOFT), CARD_RADIUS);
    if let Some(l) = th.layer() {
        l.setContentsGravity(unsafe { objc2_quartz_core::kCAGravityResizeAspectFill });
        l.setBorderColor(Some(&color(ACC).CGColor()));
    }
    th.addSubview(&badge(mtm));
    let avatar = flip(mtm, Some(SOFT), 18.0);
    let title = wrapping(mtm, "", 14.0, true, INK, 2);
    let channel = label(mtm, "", 13.0, false, MUTE);
    let meta = label(mtm, "", 13.0, false, MUTE);
    let link = text_button(mtm, "", None, sel!(openChannelOfCard:));
    link.setTransparent(true);
    for v in [&*th as &NSView, &avatar, &title, &channel, &meta, &link] {
        card.addSubview(v);
    }
    Retained::into_super(card)
}

/// Duration badge: fixed colours, it sits on video (DESIGN.md §2).
pub(crate) fn badge(mtm: MainThreadMarker) -> Retained<NSTextField> {
    let badge = label(mtm, "", 12.0, true, BADGE_INK);
    badge.setAlignment(NSTextAlignment::Center);
    badge.setDrawsBackground(true);
    badge.setBackgroundColor(Some(&color_a(BADGE_BG.0, BADGE_BG.1)));
    badge.setWantsLayer(true);
    if let Some(l) = badge.layer() {
        l.setCornerRadius(5.0);
        l.setMasksToBounds(true);
    }
    badge
}

fn main_menu(mtm: MainThreadMarker) -> Retained<NSMenu> {
    let bar = NSMenu::new(mtm);
    let item = |title: &str, action: Option<Sel>, key: &str| unsafe {
        NSMenuItem::initWithTitle_action_keyEquivalent(
            NSMenuItem::alloc(mtm),
            &NSString::from_str(title),
            action,
            &NSString::from_str(key),
        )
    };
    let sub = |title: &str, items: &[(&str, Sel, &str)]| {
        let m = NSMenu::initWithTitle(NSMenu::alloc(mtm), &NSString::from_str(title));
        for (t, a, k) in items {
            m.addItem(&item(t, Some(*a), k));
        }
        let top = item(title, None, "");
        top.setSubmenu(Some(&m));
        bar.addItem(&top);
    };
    sub(
        "Mica",
        &[
            ("Hide Mica", sel!(hide:), "h"),
            ("Quit Mica", sel!(terminate:), "q"),
        ],
    );
    sub(
        "Edit",
        &[
            ("Undo", sel!(undo:), "z"),
            ("Cut", sel!(cut:), "x"),
            ("Copy", sel!(copy:), "c"),
            ("Paste", sel!(paste:), "v"),
            ("Select all", sel!(selectAll:), "a"),
            ("Search", sel!(focusSearch:), "f"),
        ],
    );
    sub(
        "View",
        &[("Show or hide sidebar", sel!(toggleSidebar:), "s")],
    );
    sub(
        "Go",
        &[
            ("Back", sel!(goBack:), "["),
            ("Forward", sel!(goForward:), "]"),
        ],
    );
    sub(
        "Window",
        &[
            ("Minimize", sel!(performMiniaturize:), "m"),
            ("Close", sel!(performClose:), "w"),
        ],
    );
    bar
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
    fn suggestions_match_prefix_recent_first() {
        let past = vec![
            "rust talks".to_string(),
            "Rust tutorial".into(),
            "jazz".into(),
        ];
        assert_eq!(suggestions(&past, "ru"), ["rust talks", "Rust tutorial"]);
        assert_eq!(suggestions(&past, "jazz"), Vec::<String>::new());
        assert_eq!(suggestions(&past, "").len(), 3);
    }

    #[test]
    fn test_routes_parse() {
        assert_eq!(test_route("watch:abc"), Some(Route::Watch("abc".into())));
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
