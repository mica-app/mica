//! Main window: top bar, sidebar, chip bar and the Home grid (plan §4, DESIGN.md §5).

use std::cell::{Cell, OnceCell, RefCell};
use std::collections::HashSet;

use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};

use mica_yt::SearchItem;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject, Sel};
use objc2::{AnyThread, ClassType, DefinedClass, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::*;
use objc2_foundation::*;

use crate::fonts::font;
use crate::guard;
use crate::icons;
use crate::images::{self, CACHE_BYTES, Lru, Surface};
use crate::theme::*;

/// The grid's current generation, readable from background tasks so a thumbnail for a
/// page the user has left is dropped before it is decoded (review G-3).
static GENERATION: AtomicU64 = AtomicU64::new(0);

const DEFAULT_QUERY: &str = "music";
const CARD_ID: &str = "card";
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
enum Side {
    /// Name, icon, kept in the collapsed rail, search query (Explore items).
    Item(&'static str, &'static str, bool, Option<&'static str>),
    Header(&'static str),
    Rule,
}

const SIDE: [Side; 19] = [
    Side::Item("Home", icons::HOME, true, None),
    Side::Item("Shorts", icons::SHORTS, true, None),
    Side::Item("Subscriptions", icons::SUBS, true, None),
    Side::Rule,
    Side::Header("You"),
    Side::Item("History", icons::HISTORY, true, None),
    Side::Item("Playlists", icons::PLAYLISTS, true, None),
    Side::Item("Watch later", icons::WATCH_LATER, true, None),
    Side::Item("Downloads", icons::DOWNLOADS, true, None),
    Side::Rule,
    Side::Header("Explore"),
    Side::Item("Trending", icons::TRENDING, false, Some("trending")),
    Side::Item("Music", icons::MUSIC, false, Some("music")),
    Side::Item("Gaming", icons::GAMING, false, Some("gaming")),
    Side::Item("News", icons::NEWS, false, Some("news")),
    Side::Rule,
    Side::Item("Settings", icons::SETTINGS, false, None),
    Side::Item("Help", icons::HELP, false, None),
    Side::Rule,
];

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
    /// 3 channel, 4 meta.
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
    window: OnceCell<Retained<NSWindow>>,
    v: OnceCell<Views>,
    items: RefCell<Vec<SearchItem>>,
    generation: Cell<u64>,
    query: RefCell<String>,
    cache: RefCell<Lru<Rc<Surface>>>,
    inflight: RefCell<HashSet<String>>,
    collapsed: Cell<bool>,
    /// Whether the rail was showing at the last layout.
    rail_shown: Cell<bool>,
    nav: Cell<usize>,
    chip: Cell<usize>,
}

struct Views {
    top: Retained<FlipView>,
    menu: Retained<NSButton>,
    logo: Retained<NSImageView>,
    name: Retained<NSTextField>,
    pill: Retained<FlipView>,
    field: Retained<NSTextField>,
    go: Retained<NSButton>,
    downloads: Retained<NSButton>,
    customize: Retained<NSButton>,
    side_scroll: Retained<NSScrollView>,
    side_doc: Retained<FlipView>,
    side: Vec<Retained<FlipView>>,
    chip_bar: Retained<FlipView>,
    chips: Vec<Retained<NSButton>>,
    scroll: Retained<NSScrollView>,
    grid: Retained<NSCollectionView>,
    layout: Retained<NSCollectionViewFlowLayout>,
    status: Retained<NSTextField>,
    retry: Retained<NSButton>,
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
                self.search(DEFAULT_QUERY.into());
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
            guard(|| self.pill_focus(true))
        }

        #[unsafe(method(controlTextDidEndEditing:))]
        fn end_editing(&self, _n: &NSNotification) {
            guard(|| self.pill_focus(false))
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
        #[unsafe(method(collectionView:didSelectItemsAtIndexPaths:))]
        fn did_select(&self, _cv: &NSCollectionView, paths: &NSSet<NSIndexPath>) {
            guard(|| {
                for p in paths.iter() {
                    let i = p.item() as usize;
                    if let Some(v) = self.ivars().items.borrow().get(i) {
                        // shortcut: the watch page is milestone A; until then a click logs.
                        println!("mica: open video {}", v.video_id);
                    }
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
                self.style_nav();
                self.relayout();
            })
        }

        #[unsafe(method(runSearch:))]
        fn run_search(&self, _s: Option<&AnyObject>) {
            guard(|| {
                let v = self.views();
                let q = v.field.stringValue().to_string().trim().to_owned();
                if !q.is_empty() {
                    self.select_nav(0);
                    self.search(q);
                }
            })
        }

        #[unsafe(method(navClicked:))]
        fn nav_clicked(&self, sender: Option<&NSButton>) {
            guard(|| {
                if let Some(b) = sender {
                    self.select_nav(b.tag() as usize);
                }
            })
        }

        #[unsafe(method(chipClicked:))]
        fn chip_clicked(&self, sender: Option<&NSButton>) {
            guard(|| {
                let Some(i) = sender.map(|b| b.tag() as usize) else { return };
                self.ivars().chip.set(i);
                self.style_chips();
                self.search(if i == 0 { DEFAULT_QUERY.into() } else { CHIPS[i].to_lowercase() });
            })
        }

        #[unsafe(method(retry:))]
        fn retry(&self, _s: Option<&AnyObject>) {
            guard(|| {
                let q = self.ivars().query.borrow().clone();
                self.search(q);
            })
        }

        #[unsafe(method(showDownloads:))]
        fn show_downloads(&self, _s: Option<&AnyObject>) {
            guard(|| {
                if let Some(i) = SIDE.iter().position(|e| matches!(e, Side::Item("Downloads", ..))) {
                    self.select_nav(i);
                }
            })
        }
    }
);

impl Delegate {
    pub fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(Ivars {
            window: OnceCell::new(),
            v: OnceCell::new(),
            items: RefCell::new(Vec::new()),
            generation: Cell::new(0),
            query: RefCell::new(String::new()),
            cache: RefCell::new(Lru::new(CACHE_BYTES)),
            inflight: RefCell::new(HashSet::new()),
            collapsed: Cell::new(false),
            rail_shown: Cell::new(false),
            nav: Cell::new(0),
            chip: Cell::new(0),
        });
        unsafe { msg_send![super(this), init] }
    }

    fn views(&self) -> &Views {
        self.ivars().v.get().expect("built")
    }

    fn target(&self) -> Option<&AnyObject> {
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

        let root = flip(mtm, Some(BG), 0.0);
        window.setContentView(Some(&root));

        let v = self.build_views(mtm, &root);
        unsafe {
            window.setInitialFirstResponder(Some(&v.field));
            v.field.setNextKeyView(Some(&v.grid));
            v.grid.setNextKeyView(Some(&v.field));
        }
        let _ = self.ivars().v.set(v);
        let _ = self.ivars().window.set(window.clone());
        self.select_nav(0);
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

    fn build_views(&self, mtm: MainThreadMarker, root: &NSView) -> Views {
        let t = self.target();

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
        }
        unsafe { field.setDelegate(Some(ProtocolObject::from_ref(self))) };
        let go = icon_button(mtm, icons::SEARCH, "Search", t, sel!(runSearch:));
        go.setWantsLayer(true);
        if let Some(l) = go.layer() {
            l.setBackgroundColor(Some(&color(SOFT).CGColor()));
        }
        let divider = flip(mtm, Some(LINE), 0.0);
        pill.addSubview(&field);
        pill.addSubview(&go);
        pill.addSubview(&divider);
        let downloads = icon_button(mtm, icons::DOWNLOADS, "Downloads", t, sel!(showDownloads:));
        // The Customize drawer is milestone B; until then the button says so (no dead buttons).
        let customize = icon_button(mtm, icons::CUSTOMIZE, "Customize", t, sel!(retry:));
        customize.setEnabled(false);
        customize.setAlphaValue(0.4);
        customize.setToolTip(Some(ns_string!("Customize arrives later in this build")));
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
                Side::Item(text, svg, _, _) => {
                    row.addSubview(&icons::view(mtm, svg, 20.0, &color(INK).CGColor()));
                    row.addSubview(&label(mtm, text, 14.0, false, INK));
                    let hit = unsafe {
                        NSButton::buttonWithTitle_target_action(
                            ns_string!(""),
                            t,
                            Some(sel!(navClicked:)),
                            mtm,
                        )
                    };
                    hit.setBordered(false);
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

        // Chip bar.
        let chip_bar = flip(mtm, Some(BG), 0.0);
        let chips: Vec<_> = CHIPS
            .iter()
            .enumerate()
            .map(|(i, c)| {
                let b = unsafe {
                    NSButton::buttonWithTitle_target_action(
                        &NSString::from_str(c),
                        t,
                        Some(sel!(chipClicked:)),
                        mtm,
                    )
                };
                b.setBordered(false);
                b.setWantsLayer(true);
                if let Some(l) = b.layer() {
                    l.setCornerRadius(8.0);
                }
                b.setTag(i as NSInteger);
                chip_bar.addSubview(&b);
                b
            })
            .collect();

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
        let grid = NSCollectionView::new(mtm);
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

        let status = label(mtm, "", 14.0, false, MUTE);
        status.setAlignment(NSTextAlignment::Center);
        let retry = unsafe {
            NSButton::buttonWithTitle_target_action(
                ns_string!("Try again"),
                t,
                Some(sel!(retry:)),
                mtm,
            )
        };
        retry.setBordered(false);
        retry.setWantsLayer(true);
        if let Some(l) = retry.layer() {
            l.setCornerRadius(18.0);
            l.setBackgroundColor(Some(&color(SOFT).CGColor()));
        }
        retry.setAttributedTitle(&attributed("Try again", 14.0, true, INK));
        retry.setHidden(true);

        for v in [
            &*top as &NSView,
            &side_scroll,
            &chip_bar,
            &scroll,
            &status,
            &retry,
        ] {
            root.addSubview(v);
        }
        Views {
            top,
            menu,
            logo,
            name,
            pill,
            field,
            go,
            downloads,
            customize,
            side_scroll,
            side_doc,
            side,
            chip_bar,
            chips,
            scroll,
            grid,
            layout,
            status,
            retry,
        }
    }

    fn relayout(&self) {
        let Some(win) = self.ivars().window.get() else {
            return;
        };
        let Some(v) = self.ivars().v.get() else {
            return;
        };
        let Some(root) = win.contentView() else {
            return;
        };
        let NSSize {
            width: w,
            height: h,
        } = root.bounds().size;
        let collapsed = self.rail(w);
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
        v.pill.setFrame(rect((w - pw) / 2.0, 8.0, pw, 40.0));
        v.field.setFrame(rect(16.0, 11.0, pw - 64.0 - 24.0, 18.0));
        v.go.setFrame(rect(pw - 64.0, 0.0, 64.0, 40.0));
        if let Some(d) = v.pill.subviews().iter().nth(2) {
            d.setFrame(rect(pw - 65.0, 0.0, 1.0, 40.0));
        }

        // Sidebar.
        let mut y = 4.0;
        for (row, entry) in v.side.iter().zip(SIDE) {
            let subs = row.subviews();
            let sub = |k: usize| subs.iter().nth(k);
            match entry {
                Side::Item(_, _, in_rail, _) => {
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

        // Chips (sticky; overflow is clipped, see report).
        let cw = w - sw;
        v.chip_bar.setFrame(rect(sw, TOP_BAR, cw, 56.0));
        let mut x = PAD;
        for c in &v.chips {
            let tw = c.attributedTitle().size().width.ceil();
            c.setFrame(rect(x, 12.0, tw + 24.0, CHIP_H));
            x += tw + 24.0 + 12.0;
        }

        // Grid.
        let ch = h - TOP_BAR - 56.0;
        v.scroll.setFrame(rect(sw, TOP_BAR + 56.0, cw, ch));
        // Item size comes from the grid's own width at layout time (sizeForItemAtIndexPath),
        // because the clip narrows once the vertical scroller appears.
        v.layout.invalidateLayout();
        v.status.setFrame(rect(
            sw + PAD,
            TOP_BAR + 56.0 + ch / 3.0,
            cw - 2.0 * PAD,
            20.0,
        ));
        v.retry.setFrame(rect(
            sw + cw / 2.0 - 60.0,
            TOP_BAR + 56.0 + ch / 3.0 + 36.0,
            120.0,
            36.0,
        ));
        if collapsed != self.ivars().rail_shown.replace(collapsed) {
            self.style_nav();
        }
    }

    /// The rail shows when the user collapsed the sidebar or the window is 760 pt or
    /// narrower (the prototype's breakpoint).
    fn rail(&self, window_w: f64) -> bool {
        self.ivars().collapsed.get() || window_w <= 760.0
    }

    /// Fonts and fills for the nav rows; only on selection or rail changes, never per
    /// resize step (review G-9).
    fn style_nav(&self) {
        let nav = self.ivars().nav.get();
        let rail = self.ivars().rail_shown.get();
        for (k, row) in self.views().side.iter().enumerate() {
            if !matches!(SIDE[k], Side::Item(..)) {
                continue;
            }
            row.setWantsLayer(true);
            if let Some(l) = row.layer() {
                let fill = (k == nav).then(|| color(SOFT).CGColor());
                l.setBackgroundColor(fill.as_deref());
            }
            if let Some(t) = row
                .subviews()
                .iter()
                .nth(1)
                .and_then(|t| t.downcast::<NSTextField>().ok())
            {
                t.setFont(Some(&font(if rail { 10.0 } else { 14.0 }, k == nav)));
                t.sizeToFit();
            }
        }
        self.relayout();
    }

    fn select_nav(&self, i: usize) {
        self.ivars().nav.set(i);
        let v = self.views();
        self.style_nav();
        match SIDE[i] {
            Side::Item("Home", ..) => {
                v.chip_bar.setHidden(false);
                self.relayout();
            }
            Side::Item(_, _, _, Some(q)) => {
                v.chip_bar.setHidden(true);
                self.relayout();
                self.search(q.into());
            }
            Side::Item(name, ..) => {
                // shortcut: only Home and Explore have screens yet; milestones A and B
                // add the rest.
                self.next_generation();
                self.ivars().items.borrow_mut().clear();
                v.grid.reloadData();
                v.chip_bar.setHidden(true);
                self.relayout();
                self.show_status(&format!("{name} arrives later in this build."), false);
            }
            _ => {}
        }
    }

    fn style_chips(&self) {
        let on = self.ivars().chip.get();
        for (i, c) in self.views().chips.iter().enumerate() {
            let (fg, bg) = if i == on { (BG, INK) } else { (INK, SOFT) };
            c.setAttributedTitle(&attributed(CHIPS[i], 14.0, true, fg));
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

    fn show_status(&self, text: &str, retry: bool) {
        let v = self.views();
        v.status.setStringValue(&NSString::from_str(text));
        v.status.setHidden(text.is_empty());
        v.retry.setHidden(!retry);
    }

    /// Run a search on the tokio runtime; the result comes back on the main queue and is
    /// dropped if a newer request was made meanwhile.
    /// Start a new page of results: thumbnails still loading for the old one are dropped.
    fn next_generation(&self) -> u64 {
        let g = self.ivars().generation.get() + 1;
        self.ivars().generation.set(g);
        GENERATION.store(g, Ordering::Release);
        self.ivars().inflight.borrow_mut().clear();
        g
    }

    fn search(&self, q: String) {
        let generation = self.next_generation();
        *self.ivars().query.borrow_mut() = q.clone();
        self.ivars().items.borrow_mut().clear();
        self.views().grid.reloadData();
        self.show_status("Loading videos…", false);
        let Some(yt) = crate::yt() else {
            self.show_status("Mica couldn't start its network client.", true);
            return;
        };
        crate::runtime().spawn(async move {
            let r = yt.search(&q).await.map_err(|e| e.to_string());
            crate::on_main(move |d| d.on_results(generation, r));
        });
    }

    fn on_results(&self, generation: u64, r: Result<Vec<SearchItem>, String>) {
        if generation != self.ivars().generation.get() {
            return;
        }
        match r {
            Ok(items) => {
                let empty = items.is_empty();
                *self.ivars().items.borrow_mut() = items;
                self.views().grid.reloadData();
                self.show_status(if empty { "No videos found." } else { "" }, empty);
                crate::release_free_memory_soon();
            }
            Err(e) => {
                eprintln!("mica: search failed: {e}");
                self.show_status("Couldn't load videos. Check your connection.", true);
            }
        }
    }

    fn configure(&self, view: &NSView, v: &SearchItem, index: usize) {
        let subs = view.subviews();
        let sub = |k: usize| subs.iter().nth(k);
        let (Some(thumb), Some(avatar), Some(title), Some(channel), Some(meta)) =
            (sub(0), sub(1), sub(2), sub(3), sub(4))
        else {
            return;
        };
        let img = self.ivars().cache.borrow_mut().get(&v.video_id);
        set_image(&thumb, img.as_deref());
        if img.is_none() {
            let w = view.frame().size.width.max(320.0);
            self.load_thumb(&v.video_id, (w * 1.5) as i32);
        }
        // VoiceOver reads "row 2, column 3" (plan §4 Accessibility).
        let cols = cols_for(self.views().grid.frame().size.width);
        view.setAccessibilityRowIndexRange(NSRange::new(index / cols, 1));
        view.setAccessibilityColumnIndexRange(NSRange::new(index % cols, 1));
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
        let hue = v
            .channel
            .bytes()
            .fold(0usize, |a, b| a.wrapping_mul(31).wrapping_add(b as usize));
        if let Some(l) = avatar.layer() {
            l.setBackgroundColor(Some(&color(AVATARS[hue % AVATARS.len()]).CGColor()));
        }
        let meta_text = [v.views.as_deref(), v.published.as_deref()]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join(" · ");
        for (field, text) in [
            (title, v.title.as_str()),
            (channel, v.channel.as_str()),
            (meta, meta_text.as_str()),
        ] {
            if let Ok(f) = field.downcast::<NSTextField>() {
                f.setStringValue(&NSString::from_str(text));
            }
        }
        let length = v
            .length
            .as_deref()
            .unwrap_or(if v.live { "live" } else { "" });
        let a11y = [
            v.title.as_str(),
            v.channel.as_str(),
            length,
            meta_text.as_str(),
        ]
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(", ");
        view.setAccessibilityLabel(Some(&NSString::from_str(&a11y)));
        layout_card(view);
    }

    /// Fetch and decode one thumbnail with at most 6 in flight; a page the user has left
    /// is dropped before its bytes are decoded (review G-3).
    fn load_thumb(&self, id: &str, max_px: i32) {
        let Some(url) = images::thumb_url(id) else {
            return;
        };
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
            old.purge();
        }
        let grid = &self.views().grid;
        let items = self.ivars().items.borrow();
        for (i, v) in items.iter().enumerate() {
            if v.video_id != id {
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
    let (Some(thumb), Some(avatar), Some(title), Some(channel), Some(meta)) =
        (sub(0), sub(1), sub(2), sub(3), sub(4))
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
    let h = title
        .clone()
        .downcast::<NSTextField>()
        .ok()
        .and_then(|t| t.cell())
        .map_or(19.0, |c| {
            c.cellSizeForBounds(rect(0.0, 0.0, tw, 1000.0)).height
        })
        .min(TITLE_2_LINES);
    title.setFrame(rect(48.0, y, tw, h));
    y += h + 4.0;
    channel.setFrame(rect(48.0, y, tw, 18.0));
    meta.setFrame(rect(48.0, y + 18.0, tw, 18.0));
}

fn card_height(w: f64) -> f64 {
    (w * 9.0 / 16.0).round() + 12.0 + TITLE_2_LINES + 4.0 + 36.0
}

fn rect(x: f64, y: f64, w: f64, h: f64) -> NSRect {
    NSRect::new(NSPoint::new(x, y), NSSize::new(w, h))
}

fn thumb(card: &NSView) -> Option<Retained<NSView>> {
    card.subviews().iter().next()
}

fn set_image(view: &NSView, img: Option<&Surface>) {
    if let Some(l) = view.layer() {
        // SAFETY: an IOSurface is a valid `contents` object for CALayer.
        unsafe { l.setContents(img.map(Surface::as_contents)) };
    }
}

pub fn icon_host(mtm: MainThreadMarker) -> Retained<NSView> {
    let v: Retained<IconView> = unsafe { msg_send![IconView::alloc(mtm), init] };
    Retained::into_super(v)
}

fn flip(mtm: MainThreadMarker, bg: Option<u32>, radius: f64) -> Retained<FlipView> {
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

fn label(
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

fn attributed(text: &str, size: f64, strong: bool, ink: u32) -> Retained<NSAttributedString> {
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

/// A 40 × 40 borderless button showing one of Mica's icons (DESIGN.md §4: icon buttons
/// in the top bar are at least 40 pt).
fn icon_button(
    mtm: MainThreadMarker,
    svg: &str,
    a11y: &str,
    target: Option<&AnyObject>,
    action: Sel,
) -> Retained<NSButton> {
    let b = unsafe {
        NSButton::buttonWithTitle_target_action(ns_string!(""), target, Some(action), mtm)
    };
    b.setBordered(false);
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
    let badge = label(mtm, "", 12.0, true, BADGE_INK);
    badge.setAlignment(NSTextAlignment::Center);
    badge.setDrawsBackground(true);
    badge.setBackgroundColor(Some(&color_a(BADGE_BG.0, BADGE_BG.1)));
    badge.setWantsLayer(true);
    if let Some(l) = badge.layer() {
        l.setCornerRadius(5.0);
        l.setMasksToBounds(true);
    }
    th.addSubview(&badge);
    let avatar = flip(mtm, Some(SOFT), 18.0);
    let title = label(mtm, "", 14.0, true, INK);
    title.setUsesSingleLineMode(false);
    title.setLineBreakMode(NSLineBreakMode::ByWordWrapping);
    title.setMaximumNumberOfLines(2);
    if let Some(c) = title.cell() {
        c.setTruncatesLastVisibleLine(true);
    }
    let channel = label(mtm, "", 13.0, false, MUTE);
    let meta = label(mtm, "", 13.0, false, MUTE);
    for v in [&*th as &NSView, &avatar, &title, &channel, &meta] {
        card.addSubview(v);
    }
    Retained::into_super(card)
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
        ],
    );
    sub(
        "View",
        &[("Show or hide sidebar", sel!(toggleSidebar:), "s")],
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
