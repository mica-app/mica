//! Main window: top bar, sidebar, chip bar and the Home grid (plan §4, DESIGN.md §5).

use std::cell::{Cell, OnceCell, RefCell};
use std::collections::HashSet;

use mica_yt::SearchItem;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject, Sel};
use objc2::{AnyThread, ClassType, DefinedClass, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::*;
use objc2_core_foundation::CFRetained;
use objc2_core_graphics::CGImage;
use objc2_foundation::*;

use crate::images::{self, CACHE_BYTES, Lru};
use crate::theme::*;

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
    /// Name, SF Symbol, kept in the collapsed rail, search query (Explore items).
    Item(&'static str, &'static str, bool, Option<&'static str>),
    Header(&'static str),
    Rule,
}

const SIDE: [Side; 19] = [
    Side::Item("Home", "house", true, None),
    Side::Item("Shorts", "play.square.stack", true, None),
    Side::Item("Subscriptions", "rectangle.stack", true, None),
    Side::Rule,
    Side::Header("You"),
    Side::Item("History", "clock.arrow.circlepath", true, None),
    Side::Item("Playlists", "list.bullet", true, None),
    Side::Item("Watch later", "clock", true, None),
    Side::Item("Downloads", "arrow.down.to.line", true, None),
    Side::Rule,
    Side::Header("Explore"),
    Side::Item("Trending", "flame", false, Some("trending")),
    Side::Item("Music", "music.note", false, Some("music")),
    Side::Item("Gaming", "gamecontroller", false, Some("gaming")),
    Side::Item("News", "newspaper", false, Some("news")),
    Side::Rule,
    Side::Item("Settings", "gearshape", false, None),
    Side::Item("Help", "questionmark.circle", false, None),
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
            layout_card(self);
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
            self.setView(&build_card(self.mtm()));
        }

        #[unsafe(method(setSelected:))]
        fn set_selected(&self, selected: bool) {
            let _: () = unsafe { msg_send![super(self), setSelected: selected] };
            if let Some(l) = thumb(&self.view()).and_then(|t| t.layer()) {
                l.setBorderWidth(if selected { 2.0 } else { 0.0 });
            }
        }
    }
);

pub struct Ivars {
    window: OnceCell<Retained<NSWindow>>,
    v: OnceCell<Views>,
    items: RefCell<Vec<SearchItem>>,
    generation: Cell<u64>,
    query: RefCell<String>,
    cache: RefCell<Lru<CFRetained<CGImage>>>,
    inflight: RefCell<HashSet<String>>,
    collapsed: Cell<bool>,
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
            self.build();
            if std::env::var_os("MICA_NO_SEARCH").is_none() { self.search(DEFAULT_QUERY.into()); }
        }

        #[unsafe(method(applicationShouldTerminateAfterLastWindowClosed:))]
        fn last_window_closed(&self, _app: &NSApplication) -> bool {
            true
        }
    }

    unsafe impl NSWindowDelegate for Delegate {
        #[unsafe(method(windowDidResize:))]
        fn did_resize(&self, _n: &NSNotification) {
            self.relayout();
        }
    }

    unsafe impl NSControlTextEditingDelegate for Delegate {
        #[unsafe(method(controlTextDidBeginEditing:))]
        fn begin_editing(&self, _n: &NSNotification) {
            self.pill_focus(true);
        }

        #[unsafe(method(controlTextDidEndEditing:))]
        fn end_editing(&self, _n: &NSNotification) {
            self.pill_focus(false);
        }
    }

    unsafe impl NSTextFieldDelegate for Delegate {}

    unsafe impl NSCollectionViewDataSource for Delegate {
        #[unsafe(method(collectionView:numberOfItemsInSection:))]
        fn number_of_items(&self, _cv: &NSCollectionView, _section: NSInteger) -> NSInteger {
            self.ivars().items.borrow().len() as NSInteger
        }

        #[unsafe(method_id(collectionView:itemForRepresentedObjectAtIndexPath:))]
        fn item_for(
            &self,
            cv: &NSCollectionView,
            path: &NSIndexPath,
        ) -> Retained<NSCollectionViewItem> {
            let item = cv.makeItemWithIdentifier_forIndexPath(&NSString::from_str(CARD_ID), path);
            let i = path.item() as usize;
            let video = self.ivars().items.borrow().get(i).cloned();
            if let Some(video) = video {
                self.configure(&item.view(), &video);
            }
            item
        }
    }

    unsafe impl NSCollectionViewDelegateFlowLayout for Delegate {
        #[unsafe(method(collectionView:layout:sizeForItemAtIndexPath:))]
        fn size_for(&self, cv: &NSCollectionView, _l: &NSCollectionViewLayout, _p: &NSIndexPath) -> NSSize {
            let col = col_width(cv.frame().size.width);
            NSSize::new(col, card_height(col))
        }
    }

    unsafe impl NSCollectionViewDelegate for Delegate {
        #[unsafe(method(collectionView:didSelectItemsAtIndexPaths:))]
        fn did_select(&self, _cv: &NSCollectionView, paths: &NSSet<NSIndexPath>) {
            for p in paths.iter() {
                let i = p.item() as usize;
                if let Some(v) = self.ivars().items.borrow().get(i) {
                    // shortcut: the watch page is the next milestone; until then a click logs.
                    println!("mica: open video {}", v.video_id);
                }
            }
        }
    }

    impl Delegate {
        #[unsafe(method(toggleSidebar:))]
        fn toggle_sidebar(&self, _s: Option<&AnyObject>) {
            let c = &self.ivars().collapsed;
            c.set(!c.get());
            self.relayout();
        }

        #[unsafe(method(runSearch:))]
        fn run_search(&self, _s: Option<&AnyObject>) {
            let v = self.views();
            let q = v.field.stringValue().to_string().trim().to_owned();
            if !q.is_empty() {
                self.select_nav(0);
                self.search(q);
            }
        }

        #[unsafe(method(navClicked:))]
        fn nav_clicked(&self, sender: Option<&NSButton>) {
            if let Some(b) = sender {
                self.select_nav(b.tag() as usize);
            }
        }

        #[unsafe(method(chipClicked:))]
        fn chip_clicked(&self, sender: Option<&NSButton>) {
            let Some(i) = sender.map(|b| b.tag() as usize) else { return };
            self.ivars().chip.set(i);
            self.style_chips();
            self.search(if i == 0 { DEFAULT_QUERY.into() } else { CHIPS[i].to_lowercase() });
        }

        #[unsafe(method(retry:))]
        fn retry(&self, _s: Option<&AnyObject>) {
            let q = self.ivars().query.borrow().clone();
            self.search(q);
        }

        #[unsafe(method(notYet:))]
        fn not_yet(&self, _s: Option<&AnyObject>) {
            println!("mica: not built yet");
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
        if std::env::var_os("MICA_NO_TOOLBAR").is_none() {
            window.setToolbar(Some(&toolbar));
            window.setToolbarStyle(NSWindowToolbarStyle::Unified);
        }
        window.setContentMinSize(NSSize::new(1000.0, 640.0));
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
        self.relayout();

        if test {
            // Test windows never pop up or take focus (AGENTS.md rule 2): sit below the
            // desktop, never activate, and print the id for `screencapture -l`.
            window.setLevel(-2147483623 - 1); // kCGDesktopWindowLevel - 1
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
            "line.3.horizontal",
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
        let go = icon_button(mtm, "magnifyingglass", "Search", t, sel!(runSearch:));
        go.setWantsLayer(true);
        if let Some(l) = go.layer() {
            l.setBackgroundColor(Some(&color(SOFT).CGColor()));
        }
        let divider = flip(mtm, Some(LINE), 0.0);
        pill.addSubview(&field);
        pill.addSubview(&go);
        pill.addSubview(&divider);
        let downloads = icon_button(mtm, "arrow.down.to.line", "Downloads", t, sel!(notYet:));
        let customize = icon_button(mtm, "slider.horizontal.3", "Customize", t, sel!(notYet:));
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
                Side::Item(text, symbol, _, _) => {
                    let icon = NSImageView::new(mtm);
                    icon.setImage(symbol_image(symbol, 15.0).as_deref());
                    icon.setContentTintColor(Some(&color(INK)));
                    row.addSubview(&icon);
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
        side_scroll.setHasVerticalScroller(true);
        side_scroll.setAutohidesScrollers(true);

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
        let collapsed = self.ivars().collapsed.get();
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
        let pw = (w - 2.0 * (lx + 170.0)).min(620.0);
        v.pill.setFrame(rect((w - pw) / 2.0, 8.0, pw, 40.0));
        v.field.setFrame(rect(16.0, 11.0, pw - 64.0 - 24.0, 18.0));
        v.go.setFrame(rect(pw - 64.0, 0.0, 64.0, 40.0));
        if let Some(d) = v.pill.subviews().iter().nth(2) {
            d.setFrame(rect(pw - 65.0, 0.0, 1.0, 40.0));
        }

        // Sidebar.
        let mut y = 4.0;
        let nav = self.ivars().nav.get();
        for (i, (row, entry)) in v.side.iter().zip(SIDE).enumerate() {
            let subs = row.subviews();
            let sub = |k: usize| subs.iter().nth(k);
            match entry {
                Side::Item(_, _, in_rail, _) => {
                    let visible = !collapsed || in_rail;
                    row.setHidden(!visible);
                    if !visible {
                        continue;
                    }
                    let (icon, text, hit) = (sub(0).unwrap(), sub(1).unwrap(), sub(2).unwrap());
                    let text = text.downcast::<NSTextField>().ok();
                    if let Some(t) = &text {
                        t.setFont(Some(&font(if collapsed { 10.0 } else { 14.0 }, i == nav)));
                        t.sizeToFit();
                    }
                    let th = text.as_ref().map_or(18.0, |t| t.frame().size.height);
                    if collapsed {
                        row.setFrame(rect(4.0, y, RAIL - 8.0, 68.0));
                        icon.setFrame(rect((RAIL - 8.0 - 22.0) / 2.0, 14.0, 22.0, 22.0));
                        if let Some(t) = &text {
                            t.setAlignment(NSTextAlignment::Center);
                            t.setFrame(rect(0.0, 42.0, RAIL - 8.0, th));
                        }
                        hit.setFrame(rect(0.0, 0.0, RAIL - 8.0, 68.0));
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
        v.grid.reloadData();
    }

    fn select_nav(&self, i: usize) {
        self.ivars().nav.set(i);
        let v = self.views();
        for (k, row) in v.side.iter().enumerate() {
            if let Side::Item(..) = SIDE[k] {
                row.setWantsLayer(true);
                if let Some(l) = row.layer() {
                    let fill = if k == i {
                        Some(color(SOFT).CGColor())
                    } else {
                        None
                    };
                    l.setBackgroundColor(fill.as_deref());
                }
            }
        }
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
                // shortcut: only Home and Explore have screens yet; the rest say so.
                self.ivars()
                    .generation
                    .set(self.ivars().generation.get() + 1);
                self.ivars().items.borrow_mut().clear();
                v.chip_bar.setHidden(true);
                self.relayout();
                self.show_status(&format!("{name} is not built yet."), false);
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
    fn search(&self, q: String) {
        let generation = self.ivars().generation.get() + 1;
        self.ivars().generation.set(generation);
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
            }
            Err(e) => {
                eprintln!("mica: search failed: {e}");
                self.show_status("Couldn't load videos. Check your connection.", true);
            }
        }
    }

    fn configure(&self, view: &NSView, v: &SearchItem) {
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

    fn load_thumb(&self, id: &str, max_px: i32) {
        let Some(url) = images::thumb_url(id) else {
            return;
        };
        if !self.ivars().inflight.borrow_mut().insert(id.to_owned()) {
            return;
        }
        let Some(yt) = crate::yt() else { return };
        let id = id.to_owned();
        crate::runtime().spawn(async move {
            let img = match yt.yt.get_image(&url).await {
                Ok(bytes) => tokio::task::spawn_blocking(move || images::decode(&bytes, max_px))
                    .await
                    .ok()
                    .flatten(),
                Err(e) => {
                    eprintln!("mica: thumbnail {id}: {e}");
                    None
                }
            };
            crate::on_main(move |d| d.on_thumb(id, img));
        });
    }

    fn on_thumb(&self, id: String, img: Option<CFRetained<CGImage>>) {
        let settled = {
            let mut f = self.ivars().inflight.borrow_mut();
            f.remove(&id);
            f.is_empty()
        };
        if settled {
            release_free_memory();
        }
        let Some(img) = img else { return };
        let cost = images::cost(&img);
        self.ivars()
            .cache
            .borrow_mut()
            .put(id.clone(), img.clone(), cost);
        let grid = &self.views().grid;
        let items = self.ivars().items.borrow();
        for (i, v) in items.iter().enumerate() {
            if v.video_id != id {
                continue;
            }
            let path = NSIndexPath::indexPathForItem_inSection(i as NSInteger, 0);
            if let Some(item) = grid.itemAtIndexPath(&path) {
                if let Some(t) = thumb(&item.view()) {
                    set_image(&t, Some(&img));
                }
            }
        }
    }
}

const TITLE_2_LINES: f64 = 38.0;

/// Hand freed malloc pages back to the system once a burst of work (search JSON,
/// thumbnail bodies) is done; without this they stay dirty and count against the
/// idle RAM gate.
fn release_free_memory() {
    unsafe extern "C" {
        fn malloc_zone_pressure_relief(zone: *mut std::ffi::c_void, goal: usize) -> usize;
    }
    // SAFETY: a null zone means "all zones"; goal 0 means "as much as possible".
    let freed = unsafe { malloc_zone_pressure_relief(std::ptr::null_mut(), 0) };
    if std::env::var_os("MICA_TEST_WINDOW").is_some() {
        println!("mica: released {} KB", freed / 1024);
    }
}

/// Card column width for a grid of `grid_w` points: 3 across (DESIGN.md §4).
fn col_width(grid_w: f64) -> f64 {
    ((grid_w - 2.0 * PAD - 2.0 * GAP_X) / 3.0)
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

fn set_image(view: &NSView, img: Option<&CGImage>) {
    if let Some(l) = view.layer() {
        // SAFETY: a CGImage is a valid `contents` object for CALayer (toll-free CF object).
        let obj = img.map(|i| unsafe { &*(i as *const CGImage as *const AnyObject) });
        unsafe { l.setContents(obj) };
    }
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

fn font(size: f64, strong: bool) -> Retained<NSFont> {
    let weight = unsafe {
        if strong {
            NSFontWeightSemibold
        } else {
            NSFontWeightRegular
        }
    };
    NSFont::systemFontOfSize_weight(size, weight)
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

fn symbol_image(name: &str, size: f64) -> Option<Retained<NSImage>> {
    let img = NSImage::imageWithSystemSymbolName_accessibilityDescription(
        &NSString::from_str(name),
        None,
    )?;
    let cfg = NSImageSymbolConfiguration::configurationWithPointSize_weight(size, unsafe {
        NSFontWeightRegular
    });
    img.imageWithSymbolConfiguration(&cfg)
}

fn icon_button(
    mtm: MainThreadMarker,
    symbol: &str,
    a11y: &str,
    target: Option<&AnyObject>,
    action: Sel,
) -> Retained<NSButton> {
    let b = match symbol_image(symbol, 16.0) {
        Some(img) => unsafe {
            NSButton::buttonWithImage_target_action(&img, target, Some(action), mtm)
        },
        None => unsafe {
            NSButton::buttonWithTitle_target_action(
                &NSString::from_str(a11y),
                target,
                Some(action),
                mtm,
            )
        },
    };
    b.setBordered(false);
    b.setContentTintColor(Some(&color(INK)));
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
