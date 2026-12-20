//! Right-click menus on video cards and rows and on playlist cards. One local monitor
//! finds what is under the pointer; the native menu is built when it opens, so it costs
//! nothing until then. The menu runs its own event loop, so nothing is borrowed while it
//! is up and the chosen action runs after it has closed.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ptr::NonNull;
use std::rc::Rc;

use mica_store::WATCH_LATER;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{DefinedClass, MainThreadOnly, define_class, msg_send, sel};

use super::*;
use crate::playlists as pl;

/// One line of a menu.
pub(crate) enum Entry {
    Item {
        title: String,
        on: bool,
        act: Rc<dyn Fn()>,
    },
    Sub {
        title: String,
        items: Vec<Entry>,
    },
    Sep,
}

impl Entry {
    pub(crate) fn item(title: String, on: bool, f: impl Fn() + 'static) -> Entry {
        Entry::Item {
            title,
            on,
            act: Rc::new(f),
        }
    }

    #[cfg(feature = "test-hooks")]
    fn titles(list: &[Entry], out: &mut Vec<String>) {
        for e in list {
            match e {
                Entry::Item { title, .. } => out.push(title.clone()),
                Entry::Sub { title, items } => {
                    out.push(format!("{title} >"));
                    Entry::titles(items, out);
                }
                Entry::Sep => out.push("-".into()),
            }
        }
    }
}

struct PickIvars(Cell<isize>);

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "MicaCtxPick"]
    #[ivars = PickIvars]
    struct MenuTarget;

    unsafe impl NSObjectProtocol for MenuTarget {}

    impl MenuTarget {
        #[unsafe(method(picked:))]
        fn picked(&self, item: &NSMenuItem) {
            self.ivars().0.set(item.tag());
        }
    }
);

fn build(
    mtm: MainThreadMarker,
    list: &[Entry],
    target: &MenuTarget,
    acts: &mut Vec<Rc<dyn Fn()>>,
) -> Retained<NSMenu> {
    let m = NSMenu::new(mtm);
    m.setAutoenablesItems(false);
    for e in list {
        let item = match e {
            Entry::Sep => NSMenuItem::separatorItem(mtm),
            Entry::Item { title, on, act } => {
                // SAFETY: a plain item whose action is a method of `target`.
                let it = unsafe {
                    NSMenuItem::initWithTitle_action_keyEquivalent(
                        mtm.alloc(),
                        &NSString::from_str(title),
                        Some(sel!(picked:)),
                        ns_string!(""),
                    )
                };
                // SAFETY: the target outlives the menu (held by `popup`).
                unsafe { it.setTarget(Some(target)) };
                it.setTag(acts.len() as isize);
                acts.push(act.clone());
                it.setState(if *on {
                    NSControlStateValueOn
                } else {
                    NSControlStateValueOff
                });
                it
            }
            Entry::Sub { title, items } => {
                // SAFETY: an item without an action; it only opens its submenu.
                let it = unsafe {
                    NSMenuItem::initWithTitle_action_keyEquivalent(
                        mtm.alloc(),
                        &NSString::from_str(title),
                        None,
                        ns_string!(""),
                    )
                };
                it.setSubmenu(Some(&build(mtm, items, target, acts)));
                it
            }
        };
        m.addItem(&item);
    }
    m
}

/// The tag of the first item titled `title`, looking into submenus.
#[cfg(feature = "test-hooks")]
fn find_tag(menu: &NSMenu, title: &str) -> Option<isize> {
    for i in 0..menu.numberOfItems() {
        let Some(it) = menu.itemAtIndex(i) else {
            continue;
        };
        if it.action().is_some() && it.title().to_string() == title {
            return Some(it.tag());
        }
        if let Some(found) = it.submenu().and_then(|sub| find_tag(&sub, title)) {
            return Some(found);
        }
    }
    None
}

/// Show a menu at `at` (in `view`'s coordinates); the chosen action runs once it closed.
pub(crate) fn popup(mtm: MainThreadMarker, list: &[Entry], view: &NSView, at: NSPoint) {
    // A menu shows even from a hidden test window, so tests print it.
    #[cfg(feature = "test-hooks")]
    if (std::env::var_os("MICA_TEST_WINDOW").is_some()
        || std::env::var_os("MICA_TEST_PICK").is_some())
        && std::env::var_os("MICA_TEST_CHOOSE").is_none()
    {
        let mut out = Vec::new();
        Entry::titles(list, &mut out);
        eprintln!("test: menu {out:?}");
        // MICA_TEST_PICK=<title>: run that item as if it was chosen.
        if let Ok(pick) = std::env::var("MICA_TEST_PICK") {
            let target = MenuTarget::alloc(mtm).set_ivars(PickIvars(Cell::new(-1)));
            // SAFETY: `init` on a freshly allocated object of this class.
            let target: Retained<MenuTarget> = unsafe { msg_send![super(target), init] };
            let mut acts = Vec::new();
            let menu = build(mtm, list, &target, &mut acts);
            // Each item's tag is its place in `acts`, also inside submenus.
            if let Some(tag) = find_tag(&menu, &pick)
                && let Some(act) = usize::try_from(tag).ok().and_then(|i| acts.get(i))
            {
                eprintln!("test: picked {pick:?}");
                act();
            }
        }
        return;
    }
    let target = MenuTarget::alloc(mtm).set_ivars(PickIvars(Cell::new(-1)));
    // SAFETY: `init` on a freshly allocated object of this class.
    let target: Retained<MenuTarget> = unsafe { msg_send![super(target), init] };
    let mut acts = Vec::new();
    let menu = build(mtm, list, &target, &mut acts);
    // Test builds: MICA_TEST_CHOOSE=<title> picks that item from the real, open menu.
    #[cfg(feature = "test-hooks")]
    if let Ok(want) = std::env::var("MICA_TEST_CHOOSE") {
        let m = menu.clone();
        let block = block2::RcBlock::new(move |_t: std::ptr::NonNull<NSTimer>| {
            for i in 0..m.numberOfItems() {
                if m.itemAtIndex(i)
                    .is_some_and(|it| it.title().to_string() == want)
                {
                    eprintln!("test: choosing {want:?} from the open menu");
                    m.performActionForItemAtIndex(i);
                    break;
                }
            }
            m.cancelTracking();
        });
        // SAFETY: a one-shot timer that also fires while the menu tracks.
        let t = unsafe { NSTimer::timerWithTimeInterval_repeats_block(0.4, false, &block) };
        unsafe {
            objc2_foundation::NSRunLoop::currentRunLoop()
                .addTimer_forMode(&t, objc2_foundation::NSRunLoopCommonModes)
        };
    }
    menu.popUpMenuPositioningItem_atLocation_inView(None, at, Some(view));
    let i = target.ivars().0.get();
    if let Some(act) = usize::try_from(i).ok().and_then(|i| acts.get(i)).cloned() {
        // Run the choice on the next turn of the run loop, once the menu has fully closed:
        // a dialog (NSAlert) opened while AppKit is still finishing the menu's screen update
        // raises an exception, which took Mica down on "New profile…".
        // The main queue runs in every run-loop mode, also while AppKit still tracks the
        // click that opened the menu (a default-mode timer could wait there).
        PENDING.with_borrow_mut(|p| *p = Some(act));
        crate::on_main(|_| {
            if let Some(act) = PENDING.with_borrow_mut(Option::take) {
                act();
            }
        });
    }
}

thread_local! {
    /// The chosen menu action, run once the menu has closed.
    static PENDING: RefCell<Option<Rc<dyn Fn()>>> = const { RefCell::new(None) };
    static MONITOR: RefCell<Option<Retained<AnyObject>>> = const { RefCell::new(None) };
    static SEEN: RefCell<HashMap<String, VideoItem>> = RefCell::new(HashMap::new());
}

/// A profile switch: the rows noted from the old profile's History and video pages.
pub(crate) fn reset() {
    SEEN.with_borrow_mut(HashMap::clear);
}

#[cfg(test)]
pub(crate) fn test_fill() {
    SEEN.with_borrow_mut(|s| {
        s.insert("a".into(), VideoItem::default());
    });
}

#[cfg(test)]
pub(crate) fn test_holds() -> bool {
    SEEN.with_borrow(|s| !s.is_empty())
}

/// Remember a row of the video page or History, which carries no list of its own.
pub(crate) fn note(v: &VideoItem) {
    SEEN.with_borrow_mut(|s| {
        if s.len() > 600 {
            s.clear();
        }
        s.insert(v.id.clone(), v.clone());
    });
}

pub(crate) fn install() {
    if MONITOR.with_borrow(Option::is_some) {
        return;
    }
    let block = block2::RcBlock::new(|e: NonNull<NSEvent>| -> *mut NSEvent {
        // SAFETY: AppKit passes a valid event for the call.
        let ev = unsafe { e.as_ref() };
        let right = ev.r#type() == NSEventType::RightMouseDown
            || (ev.r#type() == NSEventType::LeftMouseDown
                && ev.modifierFlags().contains(NSEventModifierFlags::Control));
        crate::guard(|| super::searchdrop::pressed(ev));
        // Cmd-click and middle click on a video: a new space behind this one.
        let mods = ev.modifierFlags();
        let background = (ev.r#type() == NSEventType::LeftMouseDown
            && mods.contains(NSEventModifierFlags::Command)
            && !mods.contains(NSEventModifierFlags::Control))
            || (ev.r#type() == NSEventType::OtherMouseDown && ev.buttonNumber() == 2);
        if background
            && crate::guard(|| crate::with_app_ref(|d| d.open_hit_in_space(ev)).unwrap_or(false))
        {
            return std::ptr::null_mut();
        }
        if right && crate::guard(|| crate::with_app_ref(|d| d.context_menu(ev)).unwrap_or(false)) {
            return std::ptr::null_mut();
        }
        e.as_ptr()
    });
    // SAFETY: the handler returns the event, or null when the menu took it.
    let m = unsafe {
        NSEvent::addLocalMonitorForEventsMatchingMask_handler(
            NSEventMask::RightMouseDown | NSEventMask::LeftMouseDown | NSEventMask::OtherMouseDown,
            &block,
        )
    };
    MONITOR.with_borrow_mut(|x| *x = m);
}

enum Hit {
    Video(VideoItem),
    Playlist(String),
    /// A category of Home: its row heading, or its row in Settings > Home.
    Category(String),
    /// A row made from the person's history, by its title.
    Personal(String),
}

/// Where a video was found, which decides the removal line.
enum Ctx {
    Plain,
    History,
    List { id: String, title: String },
}

fn same(a: &NSView, b: &NSView) -> bool {
    std::ptr::eq(a, b)
}

impl Delegate {
    fn hit_at(&self, ev: &NSEvent) -> Option<Hit> {
        let win = self.ivars().window.get()?;
        if ev.windowNumber() != win.windowNumber() {
            return None;
        }
        let content = win.contentView()?;
        // SAFETY: reading the view tree on the main thread.
        let frame = unsafe { content.superview() }?;
        let p = frame.convertPoint_fromView(ev.locationInWindow(), None);
        let hit = content.hitTest(p)?;
        let grid = &self.views().grid;
        let mut cur = Some(hit.clone());
        while let Some(v) = cur {
            if same(&v, grid) {
                let gp = grid.convertPoint_fromView(ev.locationInWindow(), None);
                let ci = grid.indexPathForItemAtPoint(gp)?.item() as usize;
                return self.grid_hit(ci);
            }
            if let Some(id) = v.identifier() {
                let id = id.to_string();
                if let Some(name) = id.strip_prefix("topic:") {
                    let name = name.strip_suffix("#2").unwrap_or(name);
                    return Some(Hit::Category(name.to_owned()));
                }
                // A row made from this person's history: its heading carries the title.
                if id.starts_with("personal:")
                    && let Some(t) = v.accessibilityLabel()
                {
                    return Some(Hit::Personal(t.to_string()));
                }
                let id = id.rsplit('\t').next().unwrap_or("").to_owned();
                let found = SEEN
                    .with_borrow(|s| s.get(&id).cloned())
                    .or_else(|| self.home_item(&id));
                if let Some(v) = found {
                    return Some(Hit::Video(v));
                }
            }
            // SAFETY: reading the view tree on the main thread.
            cur = unsafe { v.superview() };
        }
        self.home_hero_video(&hit).map(Hit::Video)
    }

    fn grid_hit(&self, ci: usize) -> Option<Hit> {
        if self.ivars().grid_kind.get() == crate::pages::GridKind::Playlists {
            return self
                .ivars()
                .playlist_ids
                .borrow()
                .get(ci)
                .cloned()
                .map(Hit::Playlist);
        }
        let i = self
            .video_index(ci)
            .and_then(|k| self.unfiltered_index(k))?;
        self.ivars().items.borrow().get(i).cloned().map(Hit::Video)
    }

    fn ctx(&self) -> Ctx {
        let route = self.ivars().route.borrow().clone();
        match route {
            Route::Page(i) if SIDE[i] == "History" => Ctx::History,
            Route::Page(i) if SIDE[i] == "Watch later" => Ctx::List {
                id: WATCH_LATER.into(),
                title: "Watch later".into(),
            },
            Route::Playlist(id) if id != WATCH_LATER => Ctx::List {
                title: pl::title_of(&id).unwrap_or_default(),
                id,
            },
            _ => Ctx::Plain,
        }
    }

    /// Whether the screen is Watch later or one of the person's playlists.
    pub(crate) fn is_saved_list(&self) -> bool {
        matches!(self.ctx(), Ctx::List { .. })
    }

    /// Open a card from a menu, the way a click does.
    fn open_item(&self, v: VideoItem) {
        pl::note_open(self);
        if v.short {
            crate::shorts::set_feed(vec![v.clone()]);
            self.navigate(Route::Shorts(v.id));
        } else {
            self.seed_watch(v.clone());
            self.navigate(Route::Watch(v.id));
        }
    }

    fn video_entries(&self, v: &VideoItem, ctx: &Ctx) -> Vec<Entry> {
        let row = pl::row_from_item(v);
        let saved = pl::is_saved(&v.id);
        let mut out = Vec::new();
        {
            let v = v.clone();
            out.push(Entry::item("Open".into(), false, move || {
                let v = v.clone();
                crate::with_app(move |d| d.open_item(v))
            }));
        }
        {
            let v = v.clone();
            out.push(Entry::item("Open in new space".into(), false, move || {
                let v = v.clone();
                crate::with_app(move |d| d.space_background(Route::Watch(v.id), &v.title))
            }));
        }
        {
            let row = row.clone();
            out.push(Entry::item(
                if saved {
                    "Remove from Watch later"
                } else {
                    "Watch later"
                }
                .into(),
                false,
                move || crate::with_app(|d| pl::toggle_later(d, &row)),
            ));
        }
        out.push(Entry::Sub {
            title: "Add to playlist".into(),
            items: pl::playlist_entries(&row),
        });
        if let Some(c) = v.channel_id.clone() {
            out.push(Entry::item("Open channel".into(), false, move || {
                let c = c.clone();
                crate::with_app(move |d| d.navigate(Route::Channel(c)))
            }));
        }
        out.push(Entry::Sep);
        let url = watch_url(v);
        {
            let url = url.clone();
            out.push(Entry::item("Copy link".into(), false, move || {
                let pb = NSPasteboard::generalPasteboard();
                pb.clearContents();
                // SAFETY: framework constant, only read.
                pb.setString_forType(&NSString::from_str(&url), unsafe { NSPasteboardTypeString });
                crate::with_app(|d| d.toast("Link copied"));
            }));
        }
        out.push(Entry::item("Open in browser".into(), false, move || {
            if let Some(u) = NSURL::URLWithString(&NSString::from_str(&url)) {
                NSWorkspace::sharedWorkspace().openURL(&u);
            }
        }));
        out.push(Entry::Sep);
        {
            let v = v.clone();
            out.push(Entry::item("Not interested".into(), false, move || {
                crate::with_app(|d| pl::not_interested(d, &v))
            }));
        }
        match ctx {
            Ctx::History => {
                let id = v.id.clone();
                out.push(Entry::item(
                    "Remove from history".into(),
                    false,
                    move || crate::with_app(|d| pl::remove_from_history(d, &id)),
                ));
            }
            Ctx::List { id, title } => {
                let (id, title, vid) = (id.clone(), title.clone(), v.id.clone());
                out.push(Entry::item(
                    "Remove from this playlist".into(),
                    false,
                    move || crate::with_app(|d| pl::remove_from(d, &id, &title, &vid)),
                ));
            }
            Ctx::Plain => {}
        }
        out
    }

    fn playlist_menu(&self, id: &str) -> Vec<Entry> {
        let mk = |title: &str, f: fn(&Delegate, &str)| {
            let id = id.to_owned();
            Entry::item(title.into(), false, move || crate::with_app(|d| f(d, &id)))
        };
        vec![
            mk("Open", |d, id| d.navigate(Route::Playlist(id.into()))),
            mk("Rename…", pl::rename),
            mk("Delete…", pl::delete),
        ]
    }

    /// Keep, favourite, never show, remove: on Home's row heading or in Settings > Home.
    fn category_menu(&self, name: &str) -> Vec<Entry> {
        let lists = crate::home::Lists::load();
        let mark = |title: &str, on: bool, m: crate::home::Mark| {
            let name = name.to_owned();
            Entry::item(title.into(), on, move || {
                let name = name.clone();
                crate::with_app(move |d| d.category_mark(&name, m))
            })
        };
        let remove = {
            let name = name.to_owned();
            Entry::item("Remove category".into(), false, move || {
                let name = name.clone();
                crate::with_app(move |d| d.category_remove(&name))
            })
        };
        vec![
            mark(
                "Always keep on Home",
                mica_core::categories::has(&lists.keep, name),
                crate::home::Mark::Keep,
            ),
            mark(
                "Mark as favourite",
                mica_core::categories::has(&lists.fav, name),
                crate::home::Mark::Favourite,
            ),
            mark("Never show", false, crate::home::Mark::Never),
            Entry::Sep,
            remove,
        ]
    }

    /// The same action for the menu and the `mark` test step.
    pub(crate) fn category_mark(&self, name: &str, m: crate::home::Mark) {
        if *self.ivars().route.borrow() == Route::Settings {
            crate::settings::home_menu(name, Some(m));
        } else {
            self.home_cat_mark(name, m);
        }
    }

    pub(crate) fn category_remove(&self, name: &str) {
        if *self.ivars().route.borrow() == Route::Settings {
            crate::settings::home_menu(name, None);
        } else {
            self.home_cat_remove(name);
        }
    }

    /// `mark:Music:keep|fav|never|remove` test step: what choosing a menu line does.
    #[cfg(feature = "test-hooks")]
    pub(crate) fn test_mark(&self, spec: &str) {
        let p: Vec<&str> = spec.split(':').collect();
        let [_, name, what] = p[..] else { return };
        match what {
            "keep" => self.category_mark(name, crate::home::Mark::Keep),
            "fav" => self.category_mark(name, crate::home::Mark::Favourite),
            "never" => self.category_mark(name, crate::home::Mark::Never),
            "remove" => self.category_remove(name),
            _ => {}
        }
        eprintln!("mark: {name} {what} -> {:?}", crate::home::Lists::load());
    }

    /// A video under the pointer opens in a space behind this one; false when it is not a video.
    pub(crate) fn open_hit_in_space(&self, ev: &NSEvent) -> bool {
        match self.hit_at(ev) {
            Some(Hit::Video(v)) => {
                self.space_background(Route::Watch(v.id), &v.title);
                true
            }
            _ => false,
        }
    }

    /// Show the menu for what is under the pointer; false when there is nothing there.
    pub(crate) fn context_menu(&self, ev: &NSEvent) -> bool {
        let Some(hit) = self.hit_at(ev) else {
            return false;
        };
        let entries = match hit {
            Hit::Video(v) => {
                let ctx = self.ctx();
                self.video_entries(&v, &ctx)
            }
            Hit::Category(name) => self.category_menu(&name),
            Hit::Personal(title) => vec![Entry::item(
                "Not interested in this row".into(),
                false,
                move || {
                    let t = title.clone();
                    crate::with_app(move |d| d.category_mark(&t, crate::home::Mark::Never))
                },
            )],
            Hit::Playlist(id) if id != WATCH_LATER => self.playlist_menu(&id),
            Hit::Playlist(id) => vec![Entry::item("Open".into(), false, move || {
                let id = id.clone();
                crate::with_app(move |d| d.navigate(Route::Playlist(id)))
            })],
        };
        let root = self.views().root.clone();
        let at = root.convertPoint_fromView(ev.locationInWindow(), None);
        popup(self.mtm(), &entries, &root, at);
        true
    }

    /// Menu titles for a video, flattened (test hooks).
    #[cfg(feature = "test-hooks")]
    pub(crate) fn menu_titles(&self, v: &VideoItem) -> Vec<String> {
        let mut out = Vec::new();
        Entry::titles(&self.video_entries(v, &self.ctx()), &mut out);
        out
    }

    // ---- What a change does to the screen ----

    /// Whether the cards on screen can be dragged into a new order.
    pub(crate) fn reorderable(&self) -> bool {
        self.is_saved_list() || matches!(*self.ivars().route.borrow(), Route::Playlist(_))
    }

    pub(crate) fn reorder_card(&self, from: usize, to: usize) -> bool {
        let id = match self.ivars().route.borrow().clone() {
            Route::Playlist(id) => id,
            Route::Page(_) => WATCH_LATER.to_owned(),
            _ => return false,
        };
        pl::reorder(self, &id, from, to);
        true
    }

    /// A video was hidden: out of the grid on screen.
    pub(crate) fn items_drop(&self, id: &str) {
        let before = self.ivars().items.borrow().len();
        self.ivars().items.borrow_mut().retain(|v| v.id != id);
        if self.ivars().items.borrow().len() != before {
            self.filter_reset();
            self.views().grid.reloadData();
        }
    }

    /// The card at `from` was dropped in the gap `to`.
    pub(crate) fn items_move(&self, from: usize, to: usize) {
        {
            let mut items = self.ivars().items.borrow_mut();
            if from >= items.len() {
                return;
            }
            let v = items.remove(from);
            let at = if to > from { to - 1 } else { to }.min(items.len());
            items.insert(at, v);
        }
        self.views().grid.reloadData();
    }

    /// A list the video is in (or was) changed: the saved list on screen is read again.
    pub(crate) fn list_changed(&self, video: &str) {
        self.sync_save_pill(video);
        if self.is_saved_list() {
            self.reshow();
        }
    }

    pub(crate) fn history_changed(&self) {
        if matches!(self.ctx(), Ctx::History) {
            self.reshow();
        }
    }

    pub(crate) fn playlists_changed(&self) {
        let r = self.ivars().route.borrow().clone();
        let on_playlists = match &r {
            Route::Page(i) => SIDE[*i] == "Playlists",
            Route::Playlist(_) => true,
            _ => false,
        };
        if on_playlists {
            self.show(r);
        }
    }
}

fn watch_url(v: &VideoItem) -> String {
    if v.short {
        format!("https://www.youtube.com/shorts/{}", v.id)
    } else {
        format!("https://www.youtube.com/watch?v={}", v.id)
    }
}

/// `MICA_TEST_CTX=1`: seeds a playlist, Watch later and History from made-up videos,
/// then logs the menu titles and what each action did.
#[cfg(feature = "test-hooks")]
pub(crate) fn test_run() {
    if std::env::var_os("MICA_TEST_CTX").is_none() {
        return;
    }
    crate::runtime().spawn(async {
        tokio::time::sleep(std::time::Duration::from_secs(1)).await;
        crate::on_main(|d| {
            let Some(s) = crate::startup::store() else {
                return eprintln!("ctx: no store");
            };
            let v = |n: u32| mica_store::VideoRow {
                id: format!("test{n:07}"),
                title: format!("Sample video {n}"),
                channel_id: Some("UCtest00000000000000000a".into()),
                channel_title: Some("Sample channel".into()),
                duration_s: Some(300 + i64::from(n)),
                views: Some("1.2K views".into()),
                ..Default::default()
            };
            let id = s.create_playlist("Weekend mix").unwrap_or_default();
            for n in 1..=5 {
                let _ = s.add_to_playlist(&id, &v(n));
            }
            let _ = s.add_to_playlist(WATCH_LATER, &v(2));
            let _ = s.add_history(&v(3), 10.0);
            let open = id.clone();
            crate::runtime().spawn(async move {
                tokio::time::sleep(std::time::Duration::from_secs(8)).await;
                crate::on_main(move |d| d.navigate(Route::Playlist(open)));
            });
            let item = crate::pages::item_from_row(&v(1));
            eprintln!("ctx: menu {:?}", d.menu_titles(&item));
            pl::toggle_later(d, &v(1));
            crate::runtime().spawn(async move {
                tokio::time::sleep(std::time::Duration::from_secs(1)).await;
                crate::on_main(move |d| {
                    eprintln!("ctx: saved after toggle {}", pl::is_saved("test0000001"));
                    pl::toggle_later(d, &v(1));
                });
                tokio::time::sleep(std::time::Duration::from_secs(1)).await;
                crate::on_main(move |d| {
                    eprintln!(
                        "ctx: saved after second toggle {}",
                        pl::is_saved("test0000001")
                    );
                    pl::reorder(d, &id, 0, 4);
                    let id2 = id.clone();
                    crate::runtime().spawn(async move {
                        tokio::time::sleep(std::time::Duration::from_secs(1)).await;
                        crate::on_main(move |_| {
                            let id = id2;
                            let order: Vec<String> =
                                crate::state::read_now(|s| s.playlist_items(&id))
                                    .unwrap_or_default()
                                    .into_iter()
                                    .map(|x| x.0.id[10..].to_string())
                                    .collect();
                            eprintln!("ctx: order after dragging 1 to the gap before 5: {order:?}");
                        });
                    });
                });
            });
        });
    });
}
