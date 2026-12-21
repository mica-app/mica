//! Home: the large picture and the sideways rows, fed by `home::plan` and `home::hero`.
//! Stored content shows in the first frame; fresh lists update in place. Rows and Hero
//! only draw what they are given; everything fetched is fetched here, one source at a time.

use super::hero::{Hero, HeroItem};
use super::rows::{Rows, Section};
use super::*;
use crate::home;
use std::collections::HashSet;

const FIELD_H: f64 = 8.0;

/// Home's lists as they were when a video opened, so coming back needs no new requests
/// (each return used to fetch and parse every source again, which put 10 MB of transient
/// heap on the memory reading and the network on the main thread's path).
struct Kept {
    at: std::time::Instant,
    input: home::Input,
    feeds: Vec<Vec<VideoItem>>,
    loaded: HashSet<String>,
}

/// Rows built in one turn of the run loop when a page is built from nothing.
const ROWS_AT_ONCE: usize = 1;
const KEEP_FOR: std::time::Duration = std::time::Duration::from_secs(10 * 60);

thread_local!(static ROWS_WAITING: RefCell<Vec<Section>> = const { RefCell::new(Vec::new()) });
thread_local!(static ROW_BUILD: std::cell::Cell<u64> = const { std::cell::Cell::new(0) });
thread_local!(static KEPT: RefCell<Option<Kept>> = const { RefCell::new(None) });

pub(crate) struct HomeUi {
    pub(super) rows: Rows,
    hero: Rc<RefCell<Hero>>,
    input: home::Input,
    /// Progress and "N min left" for each carry-on video, in the same order.
    carry_meta: Vec<(f64, String)>,
    /// Feeds of the sources loaded so far; the length row mixes them.
    feeds: Vec<Vec<VideoItem>>,
    /// The large picture and the glass search bar over its top.
    header: Retained<FlipView>,
    search: searchbar::SearchBar,
    chips: Retained<FlipView>,
    chip_btns: Vec<Retained<NSButton>>,
    skeleton: Option<Retained<NSView>>,
    /// Section id and its video ids as last handed to the rows, for in-place updates.
    shown: Vec<(String, Vec<String>)>,
    hero_ids: Vec<String>,
    /// A fresh answer has arrived, so a stored page that is still on its way is dropped.
    pub(crate) fresh: bool,
    layout_pending: bool,
    /// A refresh is under way: the first source to answer replaces the old lists.
    reload: bool,
    /// The categories' videos from before the refresh, put back if it fails.
    before: Vec<(String, Vec<VideoItem>)>,
    /// What the mixed row has shown since launch: after a refresh it comes last.
    mix_seen: HashSet<String>,
    /// What this person watches: every category row is ordered by it.
    taste: mica_core::personal::Taste,
    /// Categories whose row holds real videos (or was tried); the rest are skeleton rows
    /// until they come near the screen.
    loaded: HashSet<String>,
    /// One category request at a time.
    loading: bool,
    /// Failed requests per category: one retry, then the row goes.
    tries: std::collections::HashMap<String, u8>,
    /// Each category's whole answer, for Refresh.
    pools: std::collections::HashMap<String, home::Pool>,
    /// The personal rows' answers: pool, the turn they were shown at, what they show.
    ppools: std::collections::HashMap<String, (home::Pool, usize, Vec<VideoItem>)>,
    /// Keys of the personal rows in the order they appear.
    personal_order: Vec<String>,
    /// Videos already watched, left out of personal rows and Shorts.
    watched: HashSet<String>,
    /// Shorts from the history's channels and subjects, by source, and the generic feed.
    shorts_srcs: std::collections::HashMap<String, Vec<VideoItem>>,
    shorts_order: Vec<String>,
    shorts_generic: Vec<VideoItem>,
    shorts_turn: usize,
    /// Refresh and remove buttons at the end of each category's heading.
    cat_tools: Vec<(String, Retained<FlipView>)>,
    card: Option<ImportCard>,
}

/// The quiet card under the large picture while a profile has no history.
struct ImportCard {
    view: Retained<FlipView>,
    title: Retained<NSTextField>,
    line: Retained<NSTextField>,
    buttons: [Retained<NSButton>; 2],
    close: Retained<NSButton>,
}

const CARD_H: f64 = 64.0;
const CARD_GAP: f64 = 12.0;

/// Rows the person removed last: for Undo.
struct Removed {
    name: String,
    at: usize,
    was_off: bool,
    items: Vec<VideoItem>,
    pool: Option<home::Pool>,
}

thread_local! {
    static REMOVED: RefCell<Option<Removed>> = const { RefCell::new(None) };
    static UNDO_BAR: RefCell<Option<Retained<FlipView>>> = const { RefCell::new(None) };
    static UNDO_SEQ: Cell<u64> = const { Cell::new(0) };
    static UNDO_ACTION: RefCell<Option<Box<dyn FnOnce()>>> = const { RefCell::new(None) };
}

/// The categories Home shows now: the list without the ones turned off.
fn home_names() -> Vec<String> {
    use mica_core::{
        categories as c,
        settings::{HomeCategories, HomeCategoriesOff},
    };
    c::active(
        &c::parse(&state::get::<HomeCategories>()),
        &c::parse(&state::get::<HomeCategoriesOff>()),
    )
}

fn ids(items: &[VideoItem]) -> Vec<String> {
    items.iter().map(|v| v.id.clone()).collect()
}

impl Delegate {
    /// Show Home: build the views once, a skeleton until something is there to draw.
    pub(super) fn home_open(&self) {
        if let Some(ui) = self.ivars().home.borrow().as_ref() {
            // Back within a moment of leaving: the very same page, where it was.
            ui.rows.view().setHidden(ui.reload && ui.skeleton.is_some());
            if let Some(s) = &ui.skeleton {
                s.setHidden(false);
            }
            return;
        }
        let mtm = self.mtm();
        let v = self.views();
        let rows = Rows::new(mtm);
        let hero = Rc::new(RefCell::new(Hero::new(mtm)));
        rows.on_open(Rc::new(|id| crate::with_app(|d| d.home_open_video(id))));
        rows.on_heading(Rc::new(|t| {
            let t = t.to_owned();
            crate::with_app(move |d| {
                if t == "length" {
                    return;
                }
                if let Some(c) = t.strip_prefix("channel:") {
                    d.navigate(Route::Channel(c.to_owned()));
                    return;
                }
                // A topic page if there is one; any other category is its search.
                if data::TOPICS.iter().any(|x| x.0 == t) || SIDE.contains(&t.as_str()) {
                    d.go_named(&t);
                } else {
                    d.navigate(Route::Search(t));
                }
            })
        }));
        {
            let h = hero.clone();
            hero.borrow().on_pick(Rc::new(move |i| {
                if let Ok(mut h) = h.try_borrow_mut() {
                    h.select(i);
                }
            }));
        }
        hero.borrow()
            .on_play(Rc::new(|id| crate::with_app(|d| d.home_open_video(id))));
        hero.borrow().on_restart(Rc::new(|id| {
            let id = id.to_owned();
            crate::with_app(move |d| {
                let first = id.clone();
                state::write(move |s| s.save_progress(&first, 0.0, 0.0));
                d.home_open_video(&id);
            })
        }));
        let header = flip(mtm, None, 0.0);
        header.addSubview(hero.borrow().view());
        let search = searchbar::build(mtm, self.target(), None, "Search YouTube");
        searchdrop::attach(mtm, &search, searchdrop::Mode::Home);
        header.addSubview(&search.root);
        // The scroll view's clip view paints a panel by default; the stone must show through.
        rows.scroll_view().contentView().setDrawsBackground(false);
        // The scroll bar lies over the page and never takes a lane from the large picture.
        rows.scroll_view()
            .setScrollerStyle(NSScrollerStyle::Overlay);
        // The unified toolbar would otherwise push the page 52 pt down from the top.
        rows.scroll_view()
            .setAutomaticallyAdjustsContentInsets(false);
        rows.scroll_view().setContentInsets(NSEdgeInsets {
            top: 0.0,
            left: 0.0,
            bottom: 0.0,
            right: 0.0,
        });
        let chips = flip(mtm, None, 0.0);
        let chip_btns = home::LENGTHS
            .iter()
            .enumerate()
            .map(|(i, (name, _))| {
                let b = text_button(mtm, name, self.target(), sel!(homeLength:));
                b.setTag(i as NSInteger);
                b.setWantsLayer(true);
                // SAFETY: framework constants, only read.
                b.setAccessibilityRole(Some(unsafe { NSAccessibilityRadioButtonRole }));
                b.setAccessibilityLabel(Some(&NSString::from_str(&if i == 0 {
                    "Any length".to_owned()
                } else {
                    (*name).to_owned()
                })));
                chips.addSubview(&b);
                b
            })
            .collect();
        v.root.addSubview_positioned_relativeTo(
            rows.view(),
            NSWindowOrderingMode::Below,
            Some(&v.bar.root),
        );
        let (w, h) = self.home_size();
        let sk = skeleton::home(mtm, w, h);
        sk.setFrame(rect(CONTENT_X, 0.0, w, h));
        v.root.addSubview_positioned_relativeTo(
            &sk,
            NSWindowOrderingMode::Below,
            Some(&v.bar.root),
        );
        *self.ivars().home.borrow_mut() = Some(HomeUi {
            rows,
            hero,
            input: home::Input::default(),
            carry_meta: Vec::new(),
            feeds: Vec::new(),
            header,
            search,
            chips,
            chip_btns,
            skeleton: Some(sk),
            shown: Vec::new(),
            hero_ids: Vec::new(),
            fresh: false,
            layout_pending: false,
            reload: false,
            before: Vec::new(),
            mix_seen: HashSet::new(),
            taste: Default::default(),
            loaded: HashSet::new(),
            loading: false,
            tries: Default::default(),
            pools: Default::default(),
            ppools: Default::default(),
            personal_order: Vec::new(),
            watched: HashSet::new(),
            shorts_srcs: Default::default(),
            shorts_order: Vec::new(),
            shorts_generic: Vec::new(),
            shorts_turn: 0,
            cat_tools: Vec::new(),
            card: None,
        });
        v.scroll.setHidden(true);
        self.home_import_card();
        #[cfg(any(debug_assertions, feature = "test-hooks"))]
        if let Some(i) = std::env::var("MICA_TEST_HOME_LENGTH")
            .ok()
            .and_then(|s| s.parse::<usize>().ok())
        {
            crate::runtime().spawn(async move {
                tokio::time::sleep(std::time::Duration::from_secs(10)).await;
                crate::on_main(move |d| d.home_set_length(i));
            });
        }
        #[cfg(any(debug_assertions, feature = "test-hooks"))]
        if let Some(y) = std::env::var("MICA_TEST_HOME_SCROLL")
            .ok()
            .and_then(|s| s.parse::<f64>().ok())
        {
            crate::runtime().spawn(async move {
                tokio::time::sleep(std::time::Duration::from_secs(9)).await;
                crate::on_main(move |d| {
                    if let Some(ui) = d.ivars().home.borrow().as_ref() {
                        let sv = ui.rows.scroll_view();
                        let clip = sv.contentView();
                        clip.scrollToPoint(NSPoint::new(0.0, y));
                        sv.reflectScrolledClipView(&clip);
                    }
                })
            });
        }
        // The skeleton covers the page until its rows are in: the first layout and the chip
        // styling follow in the next pass, so the click's own turn stays short.
        crate::next_turn(|d| {
            d.home_layout_now();
            d.home_style_chips();
        });
        // `MICA_TEST_HOME_CAT=add:Football;refresh:Music;remove:Football;undo`, 4 s apart.
        #[cfg(any(debug_assertions, feature = "test-hooks"))]
        if let Ok(spec) = std::env::var("MICA_TEST_HOME_CAT") {
            crate::runtime().spawn(async move {
                tokio::time::sleep(std::time::Duration::from_secs(8)).await;
                for st in spec.split(';').map(str::to_owned) {
                    crate::on_main(move |d| {
                        let (c, a) = st.split_once(':').unwrap_or((&st, ""));
                        match c {
                            "add" => d.home_add_named(a),
                            "refresh" => d.home_cat_refresh(a),
                            "remove" => d.home_cat_remove(a),
                            "undo" => d.home_cat_undo(),
                            _ => {}
                        }
                    });
                    tokio::time::sleep(std::time::Duration::from_secs(4)).await;
                }
            });
        }
        #[cfg(any(debug_assertions, feature = "test-hooks"))]
        if std::env::var_os("MICA_TEST_DUMP").is_some() {
            crate::runtime().spawn(async {
                tokio::time::sleep(std::time::Duration::from_secs(8)).await;
                crate::on_main(|d| {
                    fn walk(v: &NSView, depth: usize) {
                        let f = v.frame();
                        let bg = v.layer().and_then(|l| l.backgroundColor()).is_some();
                        if bg && f.size.width > 300.0 {
                            eprintln!(
                                "dump {depth} {} {:?} bg",
                                v.class().name().to_str().unwrap_or("?"),
                                f
                            );
                        }
                        for s in v.subviews().iter() {
                            walk(&s, depth + 1);
                        }
                    }
                    if let Some(ui) = d.ivars().home.borrow().as_ref() {
                        eprintln!(
                            "dump chips frame={:?} hidden={} has_super={}",
                            ui.chips.frame(),
                            ui.chips.isHidden(),
                            unsafe { ui.chips.superview() }.is_some()
                        );
                    }
                    walk(&d.views().root, 0);
                });
            });
        }
    }

    /// The Home bar's field, for / and ⌘F.
    pub(crate) fn home_search_field(&self) -> Option<Retained<NSTextField>> {
        self.ivars()
            .home
            .borrow()
            .as_ref()
            .map(|u| u.search.field.clone())
    }

    /// Leaving Home: hide it at once and take it apart half a second later (the teardown
    /// does not belong in the frames of the animation); coming straight back reuses it.
    pub(super) fn home_leave(&self, next: &Route) {
        if !matches!(next, Route::Watch(_) | Route::Shorts(_)) {
            KEPT.take();
        }
        let Some(ui) = self
            .ivars()
            .home
            .borrow()
            .as_ref()
            .map(|u| u.rows.view().retain())
        else {
            return;
        };
        ui.setHidden(true);
        let block = block2::RcBlock::new(|_t: std::ptr::NonNull<NSTimer>| {
            crate::with_app(|d| {
                let now = d.ivars().route.borrow().clone();
                if now != Route::Home {
                    d.home_close_for(&now);
                }
            });
        });
        // SAFETY: the block only touches main-thread state.
        unsafe { NSTimer::scheduledTimerWithTimeInterval_repeats_block(0.5, false, &block) };
    }

    /// Take Home apart. Going to a video keeps its lists for the way back.
    fn home_close_for(&self, next: &Route) {
        let video = matches!(next, Route::Watch(_) | Route::Shorts(_));
        if video
            && state::may_remember()
            && let Some(ui) = self.ivars().home.borrow_mut().as_mut()
            && ui.fresh
        {
            let kept = Kept {
                at: std::time::Instant::now(),
                input: std::mem::take(&mut ui.input),
                feeds: std::mem::take(&mut ui.feeds),
                // A row still waiting for its videos (its request was cut off) is asked
                // again on the way back; it must not count as loaded.
                loaded: std::mem::take(&mut ui.loaded)
                    .into_iter()
                    .filter(|n| {
                        ui.input
                            .topics
                            .iter()
                            .any(|t| t.0 == *n && !is_placeholder(&t.1))
                    })
                    .collect(),
            };
            KEPT.set(Some(kept));
        }
        self.home_close();
    }

    /// Show the lists kept when a video opened, if they are recent. True when it did.
    pub(super) fn home_restore_kept(&self) -> bool {
        let Some(k) = KEPT.take().filter(|k| k.at.elapsed() < KEEP_FOR) else {
            return false;
        };
        {
            let mut g = self.ivars().home.borrow_mut();
            let Some(ui) = g.as_mut() else { return false };
            ui.input = k.input;
            ui.feeds = k.feeds;
            ui.loaded = k.loaded;
            ui.fresh = true;
        }
        // The page's shell is on screen in this turn; its rows follow in the next ones.
        let generation = self.ivars().generation.get();
        crate::next_turn(move |d| {
            if generation == d.ivars().generation.get() {
                d.home_apply();
                d.home_load_store_lists();
                d.home_check_visible();
            }
        });
        true
    }

    /// A profile switch: take Home apart and forget what it kept for the way back, what is
    /// waiting to be built and the Undo for the old profile's removed rows.
    pub(super) fn home_reset_for_profile(&self) {
        KEPT.set(None);
        ROWS_WAITING.with_borrow_mut(Vec::clear);
        REMOVED.with_borrow_mut(|r| *r = None);
        UNDO_ACTION.with_borrow_mut(|a| *a = None);
        UNDO_SEQ.set(UNDO_SEQ.get() + 1);
        if let Some(bar) = UNDO_BAR.with_borrow_mut(Option::take) {
            bar.removeFromSuperview();
        }
        self.home_close();
    }

    pub(super) fn home_close(&self) {
        ROW_BUILD.set(ROW_BUILD.get() + 1);
        let ui = self.ivars().home.borrow_mut().take();
        if let Some(ui) = ui {
            ui.rows.view().removeFromSuperview();
            if let Some(s) = &ui.skeleton {
                s.removeFromSuperview();
            }
        }
    }

    /// Show the import card when this profile has no history yet and it was not closed.
    fn home_import_card(&self) {
        if state::get::<mica_core::settings::HomeImportDismissed>() || !state::may_remember() {
            return;
        }
        state::with_store(
            |s| Ok(s.history_profile(1)?.is_empty()),
            |d, empty| {
                if empty == Some(true) {
                    d.home_import_card_show();
                }
            },
        );
    }

    fn home_import_card_show(&self) {
        let mtm = self.mtm();
        {
            let mut g = self.ivars().home.borrow_mut();
            let Some(ui) = g.as_mut() else { return };
            if ui.card.is_some() {
                return;
            }
            let view = flip(mtm, Some(pal().soft), 14.0);
            let title = label(mtm, "Bring your YouTube with you", 15.0, true, pal().ink);
            let line = label(
                mtm,
                "Import your subscriptions and history and Home starts to fit you.",
                13.0,
                false,
                pal().mute,
            );
            let google = pill_button(
                mtm,
                "Import from Google",
                self.target(),
                sel!(importGoogleAccount:),
                true,
            );
            let file = pill_button(
                mtm,
                "Import a Takeout file",
                self.target(),
                sel!(importSubscriptions:),
                false,
            );
            let close = text_button(mtm, "", self.target(), sel!(homeImportDismiss:));
            close.setImage(
                NSImage::imageWithSystemSymbolName_accessibilityDescription(
                    &NSString::from_str("xmark"),
                    Some(&NSString::from_str("Hide this")),
                )
                .as_deref(),
            );
            close.setContentTintColor(Some(&color_a(pal().ink, 0.7)));
            close.setToolTip(Some(&NSString::from_str("Hide this")));
            close.setAccessibilityLabel(Some(&NSString::from_str("Hide this")));
            for v in [&title, &line] {
                view.addSubview(v);
            }
            for b in [&google, &file, &close] {
                view.addSubview(b);
            }
            ui.header.addSubview(&view);
            ui.card = Some(ImportCard {
                view,
                title,
                line,
                buttons: [google, file],
                close,
            });
        }
        self.home_layout_now();
    }

    pub(crate) fn home_import_dismissed(&self) {
        state::settings().set::<mica_core::settings::HomeImportDismissed>(true);
        if let Some(c) = self
            .ivars()
            .home
            .borrow_mut()
            .as_mut()
            .and_then(|u| u.card.take())
        {
            c.view.removeFromSuperview();
        }
        self.home_layout_now();
    }

    /// One row: the words on the left, the two buttons and the close mark on the right.
    fn layout_card(c: &ImportCard, w: f64, y: f64) {
        let cw = w - PAD * 2.0;
        c.view.setFrame(rect(PAD, y, cw, CARD_H));
        let mut x = cw - 14.0 - 28.0;
        c.close.setFrame(rect(x, (CARD_H - 28.0) / 2.0, 28.0, 28.0));
        for b in c.buttons.iter().rev() {
            let bw = b.attributedTitle().size().width.ceil() + 32.0;
            x -= 8.0 + bw;
            b.setFrame(rect(x, (CARD_H - 36.0) / 2.0, bw, 36.0));
        }
        let tw = (x - 16.0 - 20.0).max(60.0);
        c.title.setFrame(rect(20.0, 11.0, tw, 20.0));
        c.line.setFrame(rect(20.0, 33.0, tw, 18.0));
    }

    fn home_size(&self) -> (f64, f64) {
        let s = self.views().root.bounds().size;
        ((s.width - CONTENT_X).max(100.0), s.height)
    }

    /// Frame now; the heavy layout once per frame however many resize events come.
    pub(crate) fn home_layout(&self) {
        let (w, h) = self.home_size();
        let mut g = self.ivars().home.borrow_mut();
        let Some(ui) = g.as_mut() else { return };
        ui.rows.view().setFrame(rect(CONTENT_X, 0.0, w, h));
        if let Some(s) = &ui.skeleton {
            s.setFrame(rect(CONTENT_X, 0.0, w, h));
        }
        if !std::mem::replace(&mut ui.layout_pending, true) {
            drop(g);
            crate::on_main(|d| d.home_layout_now());
        }
    }

    fn home_layout_now(&self) {
        let (w, h) = self.home_size();
        let mut g = self.ivars().home.borrow_mut();
        let Some(ui) = g.as_mut() else { return };
        ui.layout_pending = false;
        ui.rows
            .scroll_view()
            .setScrollerStyle(NSScrollerStyle::Overlay);
        let thin = thin();
        let hh = if thin { 0.0 } else { Hero::height_for(w, h) };
        ui.hero.borrow().view().setHidden(thin);
        ui.hero.borrow().layout(w, hh);
        ui.hero.borrow().view().setFrame(rect(0.0, 0.0, w, hh));
        ui.search.place(0.0, w);
        let mut head_h = hh + FIELD_H;
        if let Some(c) = &ui.card {
            Self::layout_card(c, w, head_h);
            head_h += CARD_H + CARD_GAP;
        }
        ui.header.setFrame(rect(0.0, 0.0, w, head_h));
        ui.rows.set_header(&ui.header, head_h);
        Self::size_chips(ui);
    }

    /// Size the length buttons and set them in the heading line of their row. (Passing them
    /// as `Section::accessory` left them at the origin, so they are placed here instead.)
    /// With nothing to carry on the large button says Play and Start over goes.
    fn hero_labels(hero: &Rc<RefCell<Hero>>, carrying: bool) {
        if carrying {
            return;
        }
        fn walk(v: &NSView) {
            for s in v.subviews().iter() {
                if let Some(b) = s.downcast_ref::<NSButton>() {
                    let t = b.attributedTitle().string().to_string();
                    if t == "Carry on" {
                        b.setAttributedTitle(&attributed("Play", 14.0, true, pal().bg));
                    } else if t == "Start over" {
                        b.setHidden(true);
                    }
                }
                walk(&s);
            }
        }
        walk(hero.borrow().view());
    }

    fn size_chips(ui: &HomeUi) {
        let mut x = 0.0;
        for b in &ui.chip_btns {
            let w = b.attributedTitle().size().width.ceil() + 26.0;
            b.setFrame(rect(x, 0.0, w, 34.0));
            x += w + 6.0;
        }
        let title = "How long have you got?";
        let Some(doc) = ui.rows.scroll_view().documentView() else {
            return;
        };
        doc.addSubview(&ui.chips);
        let head = doc.subviews().iter().find_map(|v| {
            let b = v.downcast_ref::<NSButton>()?;
            (b.attributedTitle().string().to_string() == title).then(|| v.frame())
        });
        match head {
            Some(hf) => {
                let tw = attributed(title, 20.0, true, pal().ink).size().width;
                ui.chips.setHidden(false);
                ui.chips
                    .setFrame(rect(hf.origin.x + tw + 36.0, hf.origin.y - 1.0, x, 34.0));
            }
            None => ui.chips.setHidden(true),
        }
        // Each category's buttons sit right of its heading.
        for (name, tools) in &ui.cat_tools {
            let hf = doc.subviews().iter().find_map(|v| {
                let b = v.downcast_ref::<NSButton>()?;
                (b.attributedTitle().string().to_string() == *name).then(|| v.frame())
            });
            doc.addSubview(tools);
            match hf {
                Some(hf) => {
                    let tw = attributed(name, 20.0, true, pal().ink).size().width;
                    tools.setHidden(false);
                    let f = tools.frame();
                    tools.setFrame(rect(
                        hf.origin.x + tw + super::rows::NAME_TO_ICONS,
                        hf.origin.y - 1.0,
                        f.size.width,
                        34.0,
                    ));
                }
                None => tools.setHidden(true),
            }
        }
    }

    /// Make the refresh and remove buttons for new category rows and drop the others'.
    fn home_sync_tools(&self) {
        let mtm = self.mtm();
        let mut g = self.ivars().home.borrow_mut();
        let Some(ui) = g.as_mut() else { return };
        let names: Vec<String> = ui.input.topics.iter().map(|t| t.0.clone()).collect();
        ui.cat_tools.retain(|(n, v)| {
            let keep = names.contains(n);
            if !keep {
                v.removeFromSuperview();
            }
            keep
        });
        for n in names {
            if ui.cat_tools.iter().any(|(x, _)| *x == n) {
                continue;
            }
            let v = flip(mtm, None, 0.0);
            v.setIdentifier(Some(&NSString::from_str(&format!("topic:{n}"))));
            // Buttons ICON_W wide: the two pictures (about 10 pt of ink each) sit SPACE apart.
            let mut x = 0.0;
            for (sym, tip, act) in [
                (
                    "arrow.clockwise",
                    format!("Show other {n} videos"),
                    sel!(homeCatRefresh:),
                ),
                (
                    "xmark",
                    format!("Remove {n} from Home"),
                    sel!(homeCatRemove:),
                ),
            ] {
                let b = text_button(mtm, "", self.target(), act);
                let img = NSImage::imageWithSystemSymbolName_accessibilityDescription(
                    &NSString::from_str(sym),
                    Some(&NSString::from_str(&tip)),
                );
                let side = super::rows::ICON_W;
                b.setImage(img.as_deref());
                b.setContentTintColor(Some(&color_a(pal().ink, 0.7)));
                b.setIdentifier(Some(&NSString::from_str(&n)));
                b.setToolTip(Some(&NSString::from_str(&tip)));
                b.setAccessibilityLabel(Some(&NSString::from_str(&tip)));
                b.setFrame(rect(x, 0.0, side, 32.0));
                v.addSubview(&b);
                x += side;
            }
            v.setFrame(rect(0.0, 0.0, x, 32.0));
            ui.cat_tools.push((n, v));
        }
    }

    fn home_style_chips(&self) {
        let g = self.ivars().home.borrow();
        let Some(ui) = g.as_ref() else { return };
        for (i, b) in ui.chip_btns.iter().enumerate() {
            let on = home::LENGTHS[i].1 == ui.input.minutes;
            let (fg, bg) = if on {
                (pal().bg, pal().ink)
            } else {
                (pal().ink, pal().soft)
            };
            b.setAttributedTitle(&attributed(home::LENGTHS[i].0, 13.0, on, fg));
            b.setAccessibilitySelected(on);
            if let Some(l) = b.layer() {
                l.setCornerRadius(12.0);
                l.setBackgroundColor(Some(&color(bg).CGColor()));
            }
        }
    }

    /// A length button was pressed: only that row changes, from the lists in memory.
    pub(crate) fn home_set_length(&self, i: usize) {
        let Some((_, minutes)) = home::LENGTHS.get(i) else {
            return;
        };
        {
            let mut g = self.ivars().home.borrow_mut();
            let Some(ui) = g.as_mut() else { return };
            ui.input.minutes = *minutes;
        }
        self.home_style_chips();
        self.home_apply();
    }

    /// Open a video from Home: a Short plays in the Shorts player over Home's Shorts.
    pub(crate) fn home_open_video(&self, id: &str) {
        let (found, shorts) = {
            let g = self.ivars().home.borrow();
            let Some(ui) = g.as_ref() else { return };
            let i = &ui.input;
            let all = i
                .carry_on
                .iter()
                .chain(&i.fresh)
                .chain(&i.mix)
                .chain(&i.shorts)
                .chain(i.topics.iter().flat_map(|t| &t.1));
            (
                all.into_iter().find(|v| v.id == id).cloned(),
                i.shorts.clone(),
            )
        };
        if found.as_ref().is_some_and(|v| v.short) {
            crate::shorts::set_feed(shorts);
            self.navigate(Route::Shorts(id.to_owned()));
        } else {
            if let Some(v) = found {
                self.seed_watch(v);
            }
            self.navigate(Route::Watch(id.to_owned()));
        }
    }

    /// Test hook: click the first video of the first row, as a person would.
    #[cfg(feature = "test-hooks")]
    pub(crate) fn home_test_click_first(&self) {
        let id = {
            let g = self.ivars().home.borrow();
            let Some(ui) = g.as_ref() else { return };
            let i = &ui.input;
            i.fresh
                .iter()
                .chain(&i.mix)
                .chain(i.topics.iter().flat_map(|t| &t.1))
                .find(|v| !v.short)
                .map(|v| v.id.clone())
        };
        if let Some(id) = id {
            self.home_open_video(&id);
        }
    }

    /// Refresh: the skeleton shows in the same frame as the click, and the new page replaces
    /// it when the first answer is in, with another large picture. The old rows wait behind
    /// it in case there is no answer.
    pub(crate) fn home_refresh(&self) {
        {
            let mut g = self.ivars().home.borrow_mut();
            let Some(ui) = g.as_mut() else { return };
            ui.input.hero_pick += 1;
            if ui.reload {
                return;
            }
            ui.reload = true;
            ui.fresh = true;
            ui.loaded.clear();
            ui.tries.clear();
            ui.before = ui.input.topics.clone();
            let shown = ui.input.mix.iter().take(home::ROW_N * 2);
            let shown: Vec<String> = shown.map(|v| v.id.clone()).collect();
            ui.mix_seen.extend(shown);
            for (name, items) in &mut ui.input.topics {
                *items = placeholders(name);
            }
            ui.rows.view().setHidden(true);
            let clip = ui.rows.scroll_view().contentView();
            clip.scrollToPoint(NSPoint::new(0.0, 0.0));
            ui.rows.scroll_view().reflectScrolledClipView(&clip);
        }
        self.home_cover();
        self.load_home();
        // No answer at all: the old page comes back.
        let generation = self.ivars().generation.get();
        crate::runtime().spawn(async move {
            tokio::time::sleep(std::time::Duration::from_secs(15)).await;
            crate::on_main(move |d| {
                if generation == d.ivars().generation.get() {
                    d.home_refresh_failed();
                }
            });
        });
    }

    /// Put the loading shapes over Home.
    fn home_cover(&self) {
        let (w, h) = self.home_size();
        let sk = skeleton::home(self.mtm(), w, h);
        sk.setFrame(rect(CONTENT_X, 0.0, w, h));
        let v = self.views();
        v.root.addSubview_positioned_relativeTo(
            &sk,
            NSWindowOrderingMode::Below,
            Some(&v.bar.root),
        );
        if let Some(ui) = self.ivars().home.borrow_mut().as_mut()
            && let Some(old) = ui.skeleton.replace(sk)
        {
            old.removeFromSuperview();
        }
    }

    /// A refresh that brought nothing: show what was there before it.
    fn home_refresh_failed(&self) {
        {
            let mut g = self.ivars().home.borrow_mut();
            let Some(ui) = g.as_mut() else { return };
            if !std::mem::take(&mut ui.reload) {
                return;
            }
            ui.input.topics = std::mem::take(&mut ui.before);
            ui.loaded = ui
                .input
                .topics
                .iter()
                .filter(|t| !is_placeholder(&t.1))
                .map(|t| t.0.clone())
                .collect();
        }
        self.home_apply();
        self.toast("Couldn't refresh. Try again.");
    }

    pub(crate) fn home_fresh(&self) -> bool {
        self.ivars().home.borrow().as_ref().is_some_and(|u| u.fresh)
    }

    // ---- Data in ----

    /// Carry on and new-since-last-time come from the store; no request.
    pub(crate) fn home_load_store_lists(&self) {
        let generation = self.ivars().generation.get();
        state::with_store(
            |s| Ok((s.carry_on(8)?, s.new_feed_items(30)?)),
            move |d, r| {
                if generation != d.ivars().generation.get() {
                    return;
                }
                let Some((carry, fresh)) = r else { return };
                {
                    let mut g = d.ivars().home.borrow_mut();
                    let Some(ui) = g.as_mut() else { return };
                    ui.carry_meta = carry
                        .iter()
                        .map(|(_, pos, dur)| {
                            let left = ((dur - pos).max(0.0) / 60.0).ceil() as i64;
                            (
                                if *dur > 0.0 {
                                    (pos / dur).clamp(0.0, 1.0)
                                } else {
                                    0.0
                                },
                                format!("{left} min left"),
                            )
                        })
                        .collect();
                    ui.input.carry_on = carry
                        .iter()
                        .map(|(v, _, _)| crate::pages::item_from_row(v))
                        .collect();
                    ui.input.fresh = fresh.iter().map(crate::pages::item_from_row).collect();
                }
                d.home_apply();
            },
        );
    }

    /// The stored Home page, or a fresh feed of one source.
    pub(crate) fn home_set_mix(&self, items: Vec<VideoItem>, stored: bool) {
        {
            let mut g = self.ivars().home.borrow_mut();
            let Some(ui) = g.as_mut() else { return };
            if stored && ui.fresh {
                return;
            }
            ui.fresh |= !stored;
            ui.input.mix = items;
        }
        self.home_apply();
    }

    /// One source loaded. A topic source also makes its topic row.
    pub(crate) fn home_source(
        &self,
        generation: u64,
        topic: Option<String>,
        in_mix: bool,
        r: Result<Vec<VideoItem>, YtError>,
    ) {
        if generation != self.ivars().generation.get() {
            return;
        }
        let items = match r {
            Ok(v) => v,
            Err(e) => {
                eprintln!("mica: Home source: {}", data::err_kind(&e));
                let empty = self
                    .ivars()
                    .home
                    .borrow()
                    .as_ref()
                    .is_some_and(|u| u.shown.is_empty() && u.input.mix.is_empty());
                if empty {
                    self.home_failed(&e);
                } else if in_mix {
                    self.home_refresh_failed();
                }
                return;
            }
        };
        let mode = state::get::<mica_core::settings::ShortsOnHome>();
        let mix = {
            let mut g = self.ivars().home.borrow_mut();
            let Some(ui) = g.as_mut() else { return };
            ui.fresh = true;
            if let Some(name) = topic {
                ui.loaded.insert(name.clone());
                let mut pool = home::Pool::renew(ui.pools.get(&name), items.clone());
                let first = pool.take(home::ROW_N);
                ui.pools.insert(name.clone(), pool);
                ui.input.topics.retain(|t| t.0 != name);
                ui.input.topics.push((name.clone(), first));
                Self::order_topics(&mut ui.input.topics);
            }
            if in_mix {
                if std::mem::take(&mut ui.reload) {
                    ui.feeds.clear();
                    ui.before.clear();
                }
                let mut items = items;
                if items.iter().all(|v| ui.mix_seen.contains(&v.id)) {
                    ui.mix_seen.clear();
                }
                items.sort_by_key(|v| ui.mix_seen.contains(&v.id));
                ui.feeds.push(items);
            }
            // Hide is applied by `home::plan`, so turning it off brings the Shorts back.
            let mode = if mode == mica_core::settings::ShortsMode::Hide {
                mica_core::settings::ShortsMode::Show
            } else {
                mode
            };
            ui.input.mix = shorts_filtered(data::interleave(ui.feeds.clone()), mode);
            ui.input.mix.clone()
        };
        crate::timed("store page", || self.store_page("home", &mix));
        crate::timed("home apply", || self.home_apply());
    }

    /// Topic rows in the order of the categories setting; a removed category's row goes.
    fn order_topics(topics: &mut Vec<(String, Vec<VideoItem>)>) {
        let list = home_names();
        topics.retain(|t| list.contains(&t.0));
        topics.sort_by_key(|t| list.iter().position(|n| *n == t.0));
    }

    /// Add `typed` as a category row (the ⌘K bar and the field both come here).
    pub(crate) fn home_add_named(&self, typed: &str) {
        if *self.ivars().route.borrow() != Route::Home {
            self.navigate(Route::Home);
        }
        let mut list =
            mica_core::categories::parse(&state::get::<mica_core::settings::HomeCategories>());
        let before = list.len();
        match mica_core::categories::add(&mut list, typed) {
            Err(line) => self.toast(line),
            Ok(name) => {
                if list.len() > before {
                    state::settings().set::<mica_core::settings::HomeCategories>(
                        mica_core::categories::join(&list),
                    );
                }
                let have = self
                    .ivars()
                    .home
                    .borrow()
                    .as_ref()
                    .is_some_and(|u| u.input.topics.iter().any(|t| t.0 == name));
                if have {
                    self.home_scroll_to(&name);
                    return;
                }
                let generation = self.ivars().generation.get();
                let n = name.clone();
                crate::runtime().spawn(async move {
                    let r = data::search(&n).await.map(|f| f.videos);
                    crate::on_main(move |d| {
                        d.home_source(generation, Some(n.clone()), false, r);
                        d.home_scroll_to(&n);
                    });
                });
            }
        }
    }

    /// Scroll Home so the row titled `title` is at the top.
    fn home_scroll_to(&self, title: &str) {
        let g = self.ivars().home.borrow();
        let Some(ui) = g.as_ref() else { return };
        let sv = ui.rows.scroll_view();
        let Some(doc) = sv.documentView() else { return };
        let y = doc.subviews().iter().find_map(|v| {
            let b = v.downcast_ref::<NSButton>()?;
            (b.attributedTitle().string().to_string() == title).then(|| v.frame().origin.y)
        });
        if let Some(y) = y {
            let clip = sv.contentView();
            clip.scrollToPoint(NSPoint::new(0.0, (y - 24.0).max(0.0)));
            sv.reflectScrolledClipView(&clip);
        }
    }

    async fn fetch_shorts() -> Result<Vec<VideoItem>, YtError> {
        data::search("#shorts").await.map(|f| {
            f.shorts
                .into_iter()
                .chain(f.videos.into_iter().filter(|v| v.short))
                .take(12)
                .collect::<Vec<_>>()
        })
    }

    /// The Shorts switch changed: rows lose or regain their Shorts at once; the Shorts row
    /// is fetched if it was never loaded because Shorts were off at launch.
    pub(crate) fn home_shorts_changed(&self) {
        let hide = state::get::<mica_core::settings::ShortsOnHome>()
            == mica_core::settings::ShortsMode::Hide;
        let need = self
            .ivars()
            .home
            .borrow()
            .as_ref()
            .is_some_and(|u| u.input.shorts.len() < 4);
        if hide || !need {
            self.home_apply();
            return;
        }
        let generation = self.ivars().generation.get();
        crate::runtime().spawn(async move {
            let r = Self::fetch_shorts().await;
            crate::on_main(move |d| d.home_shorts(generation, r));
        });
    }

    pub(crate) fn home_shorts(&self, generation: u64, r: Result<Vec<VideoItem>, YtError>) {
        if generation != self.ivars().generation.get() {
            return;
        }
        match r {
            Ok(items) => {
                if let Some(ui) = self.ivars().home.borrow_mut().as_mut() {
                    ui.shorts_generic = items;
                    Self::combine_shorts(ui);
                }
                self.home_apply();
            }
            Err(e) => eprintln!("mica: Home Shorts: {}", data::err_kind(&e)),
        }
    }

    fn home_failed(&self, e: &YtError) {
        if let Some(ui) = self.ivars().home.borrow_mut().as_mut()
            && let Some(s) = ui.skeleton.take()
        {
            s.removeFromSuperview();
            ui.reload = false;
            ui.rows.view().setHidden(false);
        }
        self.show_error(e);
    }

    /// Plan the rows and hand over only what changed.
    fn home_apply(&self) {
        self.home_sync_tools();
        let mut g = self.ivars().home.borrow_mut();
        let Some(ui) = g.as_mut() else { return };
        // Lists from this Mac arrive first; the skeleton of a refresh waits for the videos.
        if ui.reload && ui.skeleton.is_some() {
            return;
        }
        Self::size_chips(ui);
        // Home keeps its depth: with fewer categories, the ones left get a second line.
        let names: Vec<String> = ui.input.topics.iter().map(|t| t.0.clone()).collect();
        let lists = home::Lists::load();
        ui.input.hide_shorts = state::get::<mica_core::settings::ShortsOnHome>()
            == mica_core::settings::ShortsMode::Hide;
        ui.input.keep = lists.keep;
        ui.input.more = home::extra_lines(&names, &lists.fav)
            .into_iter()
            .filter_map(|(n, k)| {
                let items = ui.pools.get(&n)?.slice(home::ROW_N, home::ROW_N * k);
                (!items.is_empty()).then_some((n, items))
            })
            .collect();
        crate::playlists::drop_hidden_home(&mut ui.input);
        crate::watched::drop_watched_home(&mut ui.input);
        let plan = crate::timed("home plan", || home::plan(&ui.input));
        let hero = home::hero(&ui.input).filter(|_| !thin());
        if plan.is_empty() && hero.is_none() {
            return;
        }
        let first = ui.skeleton.is_some();
        if let Some(s) = ui.skeleton.take() {
            s.removeFromSuperview();
            ui.rows.view().setHidden(false);
        }
        self.show_status("", false);
        // The large picture: only when its videos changed.
        if let Some(h) = hero {
            let mut all = vec![h.item];
            all.extend(h.others);
            let hero_ids: Vec<String> = ids(&all);
            if hero_ids != ui.hero_ids {
                let items = all
                    .into_iter()
                    .enumerate()
                    .map(|(i, video)| {
                        let meta = h.carrying.then(|| ui.carry_meta.get(i)).flatten();
                        HeroItem {
                            video,
                            progress: meta.map(|m| m.0),
                            left: meta.map(|m| m.1.clone()),
                        }
                    })
                    .collect();
                crate::timed("hero set", || ui.hero.borrow_mut().set(items));
                ui.hero_ids = hero_ids;
                Self::hero_labels(&ui.hero, h.carrying);
            }
        }
        let sections: Vec<Section> = plan
            .iter()
            .map(|r| Section {
                id: r.id.clone(),
                title: r.title.clone(),
                short: r.short,
                heading_target: r.heading_target.clone(),
                items: r.items.clone(),
                footer: r.footer.map(String::from),
                accessory: None,
            })
            .collect();
        let mut new_shown: Vec<(String, Vec<String>)> = sections
            .iter()
            .map(|s| (s.id.clone(), ids(&s.items)))
            .collect();
        if new_shown == ui.shown {
            return;
        }
        let same_rows = new_shown
            .iter()
            .map(|s| &s.0)
            .eq(ui.shown.iter().map(|s| &s.0));
        if same_rows {
            // Only the rows that differ are touched: a longer list adds its new cards, any
            // other change goes through `update_section` (kept cards slide, new ones fade).
            let animate = !crate::startup::reduce_motion();
            for ((s, row), old) in sections.into_iter().zip(&plan).zip(&ui.shown) {
                let now = ids(&s.items);
                if now == old.1 {
                    continue;
                }
                if now.starts_with(&old.1) && !old.1.is_empty() {
                    ui.rows.append(&s.id, &s.items[old.1.len()..]);
                } else {
                    ui.rows
                        .update_section(&s.id, s.items, row.empty.map(String::from), animate);
                }
            }
        } else {
            let scroll = ui.rows.scroll_view().retain();
            let y = scroll.contentView().bounds().origin.y;
            // A page built from nothing starts with a few rows; the others follow, a few
            // per turn, so no turn of the run loop is long.
            let mut sections = sections;
            let rest = sections.split_off(sections.len().min(ROWS_AT_ONCE));
            let built = sections.len();
            crate::timed("set sections", || ui.rows.set_sections(sections));
            let build = ROW_BUILD.get() + 1;
            ROW_BUILD.set(build);
            if !rest.is_empty() {
                // Views are not Send: the waiting rows sit here, the closure carries a number.
                ROWS_WAITING.with_borrow_mut(|w| *w = rest);
                crate::next_turn(move |d| d.home_more_rows(build));
            }
            new_shown.truncate(built);
            let clip = scroll.contentView();
            clip.scrollToPoint(NSPoint::new(0.0, y));
            scroll.reflectScrolledClipView(&clip);
        }
        ui.shown = new_shown;
        Self::size_chips(ui);
        if first {
            fade_in(ui.rows.view());
        }
        crate::startup::home_ready();
        crate::pages::report_start_time();
        crate::release_free_memory_soon();
    }

    /// The next few rows of a page being built, then the ones after them.
    fn home_more_rows(&self, build: u64) {
        // Another full build since (or the page was closed): these rows are stale.
        if build != ROW_BUILD.get() {
            return;
        }
        let mut rest = ROWS_WAITING.with_borrow_mut(std::mem::take);
        let later = rest.split_off(rest.len().min(ROWS_AT_ONCE));
        {
            let mut g = self.ivars().home.borrow_mut();
            let Some(ui) = g.as_mut() else { return };
            let ids: Vec<(String, Vec<String>)> =
                rest.iter().map(|s| (s.id.clone(), ids(&s.items))).collect();
            ui.rows.add_sections(rest);
            ui.shown.extend(ids);
        }
        if !later.is_empty() {
            ROWS_WAITING.with_borrow_mut(|w| *w = later);
            crate::next_turn(move |d| d.home_more_rows(build));
        }
    }

    /// Home's first screen: the large picture's sources and Shorts. Category rows start as
    /// skeleton rows and load one at a time when they come near the screen.
    pub(crate) fn load_home_view(&self, sources: Vec<data::HomeSource>) {
        let generation = self.ivars().generation.get();
        let channels = sources
            .first()
            .is_some_and(|s| matches!(s, data::HomeSource::Channel(_)));
        let topics_wanted = state::get::<mica_core::settings::HomeTopics>() || !channels;
        let shorts_on = state::get::<mica_core::settings::ShortsOnHome>()
            != mica_core::settings::ShortsMode::Hide;
        let categories = if topics_wanted {
            home_names()
        } else {
            Vec::new()
        };
        {
            let mut g = self.ivars().home.borrow_mut();
            if let Some(ui) = g.as_mut() {
                for name in &categories {
                    if !ui.input.topics.iter().any(|t| t.0 == *name) {
                        ui.input.topics.push((name.clone(), placeholders(name)));
                    }
                }
                Self::order_topics(&mut ui.input.topics);
            }
        }
        self.home_load_personal();
        let turn = self
            .ivars()
            .home
            .borrow()
            .as_ref()
            .map_or(0, |u| u.input.hero_pick);
        // Someone with no subscriptions has their first category for the mix.
        let eager: Vec<String> = if channels {
            Vec::new()
        } else {
            // Each refresh starts with the next category, so the mix is about something else.
            let n = categories.len().max(1);
            categories
                .iter()
                .cycle()
                .skip(turn % n)
                .take(if turn == 0 { 1 } else { 2.min(n) })
                .cloned()
                .collect()
        };
        let first: Vec<data::HomeSource> = if channels {
            // And with the next two subscriptions.
            let n = sources.len().max(1);
            let next = sources.iter().cycle().skip(turn * 2 % n).take(2.min(n));
            next.cloned().collect()
        } else {
            Vec::new()
        };
        crate::runtime().spawn(async move {
            for src in &first {
                let r = data::home_videos(src).await;
                crate::on_main(move |d| d.home_source(generation, None, true, r));
            }
            for name in eager {
                let r = data::search(&name).await.map(|f| f.videos);
                crate::on_main(move |d| d.home_source(generation, Some(name), true, r));
            }
            if shorts_on {
                let r = Self::fetch_shorts().await;
                crate::on_main(move |d| d.home_shorts(generation, r));
            }
            crate::on_main(|d| d.home_check_visible());
        });
    }

    /// Load the next category row that is about to scroll into view (within two and a half
    /// screens of the top of what is shown), one request at a time.
    pub(crate) fn home_check_visible(&self) {
        let generation = self.ivars().generation.get();
        let name = {
            let mut g = self.ivars().home.borrow_mut();
            let Some(ui) = g.as_mut() else { return };
            if ui.loading || ui.skeleton.is_some() {
                return;
            }
            let sv = ui.rows.scroll_view();
            let clip = sv.contentView().bounds();
            let limit = clip.origin.y + clip.size.height * 2.5;
            let Some(doc) = sv.documentView() else { return };
            let found = ui.input.topics.iter().find_map(|(name, _)| {
                if ui.loaded.contains(name) {
                    return None;
                }
                let y = doc.subviews().iter().find_map(|v| {
                    let b = v.downcast_ref::<NSButton>()?;
                    (b.attributedTitle().string().to_string() == *name).then(|| v.frame().origin.y)
                })?;
                (y < limit).then(|| name.clone())
            });
            if let Some(n) = &found {
                ui.loading = true;
                ui.loaded.insert(n.clone());
            }
            found
        };
        let Some(name) = name else { return };
        crate::runtime().spawn(async move {
            // A request that never answers must not hold the other rows back.
            let r =
                match tokio::time::timeout(std::time::Duration::from_secs(20), data::search(&name))
                    .await
                {
                    Ok(r) => r.map(|f| f.videos),
                    Err(_) => Err(YtError::Timeout),
                };
            crate::on_main(move |d| d.home_category_loaded(generation, name, r));
        });
    }

    fn home_category_loaded(
        &self,
        generation: u64,
        name: String,
        r: Result<Vec<VideoItem>, YtError>,
    ) {
        // Whatever the answer, this request is over: the next row may be asked for. (It used
        // to be reset only for the current page, so a request cut off by leaving Home kept
        // every later row waiting for good.)
        let stale = generation != self.ivars().generation.get();
        let retry = {
            let mut g = self.ivars().home.borrow_mut();
            let Some(ui) = g.as_mut() else { return };
            ui.loading = false;
            if stale || r.is_err() {
                // Its row still shows the skeleton: not loaded until it has an answer.
                ui.loaded.remove(&name);
            }
            let failed = r.is_err() && !stale;
            let n = if failed {
                let n = ui.tries.entry(name.clone()).or_insert(0);
                *n += 1;
                *n
            } else {
                0
            };
            failed && n <= 1
        };
        if stale {
            self.home_check_visible();
            return;
        }
        match r {
            Ok(mut items) => {
                // Generic category feeds lead with what fits this person: their channels,
                // their subjects; the rest keeps YouTube's order behind them.
                if let Some(ui) = self.ivars().home.borrow().as_ref()
                    && !ui.taste.is_empty()
                {
                    let t = &ui.taste;
                    items.sort_by(|a, b| {
                        t.score(&b.title, &b.channel)
                            .total_cmp(&t.score(&a.title, &a.channel))
                    });
                }
                self.home_source(generation, Some(name), false, Ok(items))
            }
            Err(e) => {
                eprintln!("mica: Home category: {}", data::err_kind(&e));
                if retry {
                    // One more try in a moment; a second failure removes the row.
                    crate::runtime().spawn(async move {
                        tokio::time::sleep(std::time::Duration::from_secs(3)).await;
                        crate::on_main(move |d| {
                            if generation == d.ivars().generation.get() {
                                d.home_check_visible();
                            }
                        });
                    });
                    return;
                }
                if let Some(ui) = self.ivars().home.borrow_mut().as_mut() {
                    ui.loaded.insert(name.clone());
                    if mica_core::categories::has(&ui.input.keep, &name) {
                        if let Some(t) = ui.input.topics.iter_mut().find(|t| t.0 == name) {
                            t.1.clear();
                        }
                    } else {
                        ui.input.topics.retain(|t| t.0 != name);
                    }
                }
                self.home_apply();
            }
        }
        self.home_check_visible();
    }
}

fn is_placeholder(items: &[VideoItem]) -> bool {
    items.first().is_some_and(|v| v.id.starts_with("ph:"))
}

fn placeholders(name: &str) -> Vec<VideoItem> {
    (0..6)
        .map(|i| VideoItem {
            id: format!("ph:{name}:{i}"),
            ..VideoItem::default()
        })
        .collect()
}

// ---- Category rows on Home: refresh, remove with Undo, follow the settings ----

/// A stored personal page is asked for again after this long.
const PICK_FRESH_MS: i64 = 6 * 3_600_000;
/// Shorts sources asked for at most (channels first), and Shorts kept in the shelf.
const SHORTS_SOURCES: usize = 3;
const SHORTS_SHELF: usize = 12;

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |t| t.as_millis() as i64)
}

/// One personal row's source answered: the answer, tried twice, `Err` when both failed.
async fn fetch_pick(
    kind: mica_core::personal::PickKind,
    seeds: Vec<String>,
) -> Result<Vec<VideoItem>, YtError> {
    use mica_core::personal::PickKind;
    // A subject with watched videos about it: what YouTube lists beside those videos,
    // most-shared first; a plain search only when there are none or they give nothing.
    if matches!(kind, PickKind::Subject(_)) && !seeds.is_empty() {
        let mut count: std::collections::HashMap<String, (usize, VideoItem)> =
            std::collections::HashMap::new();
        for id in &seeds {
            let ask = tokio::time::timeout(std::time::Duration::from_secs(15), data::watch(id));
            if let Ok(Ok(page)) = ask.await {
                for v in page.related.into_iter().filter(|v| !v.short) {
                    count.entry(v.id.clone()).or_insert((0, v)).0 += 1;
                }
            }
        }
        if count.len() >= 4 {
            let mut v: Vec<(usize, VideoItem)> = count.into_values().collect();
            v.sort_by_key(|(n, _)| std::cmp::Reverse(*n));
            return Ok(v.into_iter().map(|(_, v)| v).collect());
        }
    }
    let mut last = YtError::Timeout;
    for attempt in 0..2 {
        if attempt > 0 {
            tokio::time::sleep(std::time::Duration::from_secs(2)).await;
        }
        let ask = async {
            match &kind {
                PickKind::Channel(id) => {
                    data::home_videos(&data::HomeSource::Channel(id.clone())).await
                }
                PickKind::Subject(q) => data::search(q).await.map(|f| f.videos),
            }
        };
        match tokio::time::timeout(std::time::Duration::from_secs(20), ask).await {
            Ok(Ok(v)) if !v.is_empty() => return Ok(v),
            Ok(Ok(_)) => last = YtError::Parse("empty".into()),
            Ok(Err(e)) => last = e,
            Err(_) => last = YtError::Timeout,
        }
    }
    Err(last)
}

/// A Shorts source's answer: its Shorts, only the channel's own when it is a channel.
async fn fetch_shorts_source(
    src: &mica_core::personal::ShortsSource,
) -> Result<Vec<VideoItem>, YtError> {
    let f = data::search(&src.query).await?;
    let own = |v: &VideoItem| {
        src.channel
            .as_ref()
            .is_none_or(|c| v.channel.eq_ignore_ascii_case(c))
    };
    Ok(f.shorts
        .into_iter()
        .chain(f.videos.into_iter().filter(|v| v.short))
        .filter(own)
        .take(8)
        .collect())
}

struct PickStore {
    taste: mica_core::personal::Taste,
    plan: mica_core::personal::HomePlan,
    pages: Vec<(String, Option<mica_store::StoredPage>)>,
    watched: HashSet<String>,
    account: Option<mica_store::StoredPage>,
    /// YouTube's own home feed for the synced account and its topic chips with their
    /// videos; empty unless syncing is on and has read them.
    live: Option<mica_store::StoredPage>,
    live_chips: Vec<(String, Vec<mica_store::PageItem>)>,
}

impl Delegate {
    /// Rows made from what this person watches: "Picked for you" from the account import,
    /// "More from <channel>" for the channels watched most and a row for each subject their
    /// titles share. Stored answers show at once; anything missing or older than six hours
    /// is fetched in the background, one at a time, and its row appears when it arrives. A
    /// row that cannot be fetched is simply not there (never a skeleton). The Shorts shelf
    /// leans on the same history. Nothing here runs while private or with history paused.
    pub(crate) fn home_load_personal(&self) {
        if !state::get::<mica_core::settings::HomeFollows>() || !state::may_remember() {
            if let Some(ui) = self.ivars().home.borrow_mut().as_mut() {
                ui.input.personal.clear();
                ui.personal_order.clear();
                ui.shorts_srcs.clear();
                ui.shorts_order.clear();
                Self::combine_shorts(ui);
            }
            return;
        }
        let generation = self.ivars().generation.get();
        let turn = self
            .ivars()
            .home
            .borrow()
            .as_ref()
            .map_or(0, |u| u.input.hero_pick);
        state::with_store(
            move |s| {
                let now = now_ms();
                let hist = s.history_profile(1500)?;
                let watched = hist.iter().map(|h| h.video_id.clone()).collect();
                let watches: Vec<mica_core::personal::Watch> = hist
                    .into_iter()
                    .map(|h| mica_core::personal::Watch {
                        id: h.video_id,
                        title: h.title,
                        channel: h.channel,
                        channel_id: h.channel_id,
                        at: h.watched_at,
                        short: h.is_short,
                    })
                    .collect();
                let synced = crate::ytsync::live_home_wanted();
                let live = if synced {
                    s.page_get(crate::ytsync::LIVE_HOME)?
                } else {
                    None
                };
                let mut live_chips = Vec::new();
                if live.is_some()
                    && let Some(labels) = s.page_get(crate::ytsync::LIVE_CHIPS)?
                {
                    for (i, label) in labels.items.iter().enumerate() {
                        if let Some(p) = s.page_get(&crate::ytsync::live_chip_key(i))? {
                            live_chips.push((label.title.clone(), p.items));
                        }
                    }
                }
                // Topic rows come from the chips' own feeds when synced; the plain
                // searches only serve the old imported copy.
                let chips: Vec<String> = if live_chips.is_empty() {
                    s.page_get("account:topics")?
                        .map(|p| p.items.into_iter().map(|i| i.title).collect())
                        .unwrap_or_default()
                } else {
                    Vec::new()
                };
                let plan = mica_core::personal::plan(&watches, &chips, now, turn);
                let taste = mica_core::personal::Taste::from_history(&watches, now);
                let mut pages = Vec::new();
                let keys = plan
                    .rows
                    .iter()
                    .map(|p| &p.key)
                    .chain(plan.shorts.iter().take(SHORTS_SOURCES).map(|p| &p.key));
                for k in keys {
                    pages.push((k.clone(), s.page_get(&format!("home:pick:{k}"))?));
                }
                Ok(PickStore {
                    taste,
                    plan,
                    pages,
                    watched,
                    account: s.page_get("account:for_you")?,
                    live,
                    live_chips,
                })
            },
            move |d, r| {
                if generation != d.ivars().generation.get() {
                    return;
                }
                let Some(r) = r else { return };
                d.home_personal_loaded(generation, turn, r);
            },
        );
    }

    fn home_personal_loaded(&self, generation: u64, turn: usize, r: PickStore) {
        let now = now_ms();
        let mut stale_rows = Vec::new();
        let mut stale_shorts = Vec::new();
        {
            let mut g = self.ivars().home.borrow_mut();
            let Some(ui) = g.as_mut() else { return };
            ui.watched = r.watched;
            let live_on = r.live.is_some();
            let live_keys: Vec<String> = if live_on {
                std::iter::once("account2".to_owned())
                    .chain((0..r.live_chips.len()).map(|i| format!("chip{i}")))
                    .collect()
            } else {
                Vec::new()
            };
            ui.personal_order = std::iter::once("account".to_owned())
                .chain(live_keys)
                .chain(r.plan.rows.iter().map(|p| p.key.clone()))
                .collect();
            // Rows no longer picked go; rows that stay keep what they show until new answers.
            let order = ui.personal_order.clone();
            ui.input
                .personal
                .retain(|row| order.iter().any(|k| row.0 == format!("personal:{k}")));
            ui.taste = r.taste.clone();
            if let Some(page) = r.live {
                // YouTube's own suggestions for this account: shown as they came, in their
                // order, with no taste filter (they are already personal).
                let clean = |items: Vec<mica_store::PageItem>| -> Vec<VideoItem> {
                    let mut v: Vec<VideoItem> = items
                        .into_iter()
                        .map(crate::pages::item_from_page)
                        .filter(|v| !v.short && (v.length.is_some() || v.live))
                        .collect();
                    crate::playlists::drop_hidden(&mut v);
                    v
                };
                let mut items = clean(page.items);
                let rest = items.split_off(items.len().min(home::ROW_N));
                Self::set_personal_row(ui, "account", "Picked for you", None, items);
                let mut more = rest;
                more.truncate(home::ROW_N);
                Self::set_personal_row(ui, "account2", "More for you", None, more);
                for (i, (label, items)) in r.live_chips.into_iter().enumerate() {
                    let mut items = clean(items);
                    items.truncate(home::ROW_N);
                    Self::set_personal_row(ui, &format!("chip{i}"), &label, None, items);
                }
            } else if let Some(page) = r.account {
                let mut items: Vec<VideoItem> = page
                    .items
                    .into_iter()
                    .map(crate::pages::item_from_page)
                    // Shorts saved by an earlier import (they have no length) stay out.
                    .filter(|v| !v.short && (v.length.is_some() || v.live))
                    .collect();
                crate::playlists::drop_hidden(&mut items);
                // YouTube's own home feed, as it was at import, carries plenty that has
                // nothing to do with this person: keep what fits their history first.
                let t = &ui.taste;
                if !t.is_empty() {
                    items.sort_by(|a, b| {
                        t.score(&b.title, &b.channel)
                            .total_cmp(&t.score(&a.title, &a.channel))
                    });
                    // Only channels this person watches: with a long history, everyday title
                    // words ("video", "official") would let anything in.
                    items.retain(|v| t.knows_channel(&v.channel));
                    if items.len() < 4 {
                        // Too little of it fits: no row beats a row of strangers' videos.
                        items.clear();
                    }
                }
                items.truncate(home::ROW_N);
                Self::set_personal_row(ui, "account", "Picked for you", None, items);
            } else {
                ui.input.personal.retain(|row| row.0 != "personal:account");
            }
            for pick in &r.plan.rows {
                let page = r
                    .pages
                    .iter()
                    .find(|p| p.0 == pick.key)
                    .and_then(|p| p.1.as_ref());
                if page.is_none_or(|p| now - p.stored_at > PICK_FRESH_MS) {
                    stale_rows.push(pick.clone());
                }
                if let Some(page) = page {
                    let items = page
                        .items
                        .iter()
                        .cloned()
                        .map(crate::pages::item_from_page)
                        .collect();
                    Self::show_pick(ui, pick, items, turn);
                }
            }
            for src in r.plan.shorts.iter().take(SHORTS_SOURCES) {
                let page = r
                    .pages
                    .iter()
                    .find(|p| p.0 == src.key)
                    .and_then(|p| p.1.as_ref());
                if page.is_none_or(|p| now - p.stored_at > PICK_FRESH_MS) {
                    stale_shorts.push(src.clone());
                }
                if let Some(page) = page {
                    let items = page
                        .items
                        .iter()
                        .cloned()
                        .map(crate::pages::item_from_page)
                        .collect();
                    ui.shorts_srcs.insert(src.key.clone(), items);
                }
            }
            ui.shorts_order = r
                .plan
                .shorts
                .iter()
                .take(SHORTS_SOURCES)
                .map(|s| s.key.clone())
                .collect();
            ui.shorts_srcs.retain(|k, _| ui.shorts_order.contains(k));
            ui.shorts_turn = turn;
            Self::combine_shorts(ui);
        }
        self.home_apply();
        if stale_rows.is_empty() && stale_shorts.is_empty() {
            return;
        }
        crate::runtime().spawn(async move {
            for pick in stale_rows {
                let Ok(items) = fetch_pick(pick.kind.clone(), pick.seeds.clone()).await else {
                    eprintln!("mica: Home personal row not available");
                    continue;
                };
                let rows: Vec<_> = items
                    .iter()
                    .take(40)
                    .map(crate::pages::page_from_item)
                    .collect();
                let key = format!("home:pick:{}", pick.key);
                state::write(move |s| s.page_put(&key, &rows));
                crate::on_main(move |d| {
                    if generation != d.ivars().generation.get() {
                        return;
                    }
                    if let Some(ui) = d.ivars().home.borrow_mut().as_mut() {
                        Self::show_pick(ui, &pick, items, turn);
                    }
                    d.home_apply();
                });
            }
            for src in stale_shorts {
                let Ok(items) = fetch_shorts_source(&src).await else {
                    continue;
                };
                if items.is_empty() {
                    continue;
                }
                let rows: Vec<_> = items.iter().map(crate::pages::page_from_item).collect();
                let key = format!("home:pick:{}", src.key);
                state::write(move |s| s.page_put(&key, &rows));
                crate::on_main(move |d| {
                    if generation != d.ivars().generation.get() {
                        return;
                    }
                    if let Some(ui) = d.ivars().home.borrow_mut().as_mut()
                        && ui.shorts_order.contains(&src.key)
                    {
                        ui.shorts_srcs.insert(src.key.clone(), items);
                        Self::combine_shorts(ui);
                    }
                    d.home_apply();
                });
            }
        });
    }

    /// Put (or replace) a personal row, keeping the rows in the order they were picked.
    fn set_personal_row(
        ui: &mut HomeUi,
        key: &str,
        title: &str,
        target: Option<String>,
        items: Vec<VideoItem>,
    ) {
        let id = format!("personal:{key}");
        ui.input.personal.retain(|r| r.0 != id);
        // Rows the person said they are not interested in stay away.
        if mica_core::categories::has(&home::Lists::load().never, title) {
            return;
        }
        // A row of one or two cards looks broken: four at least.
        if items.len() < 4 {
            return;
        }
        ui.input
            .personal
            .push((id, title.to_owned(), target, items));
        let order = ui.personal_order.clone();
        ui.input.personal.sort_by_key(|r| {
            order
                .iter()
                .position(|k| r.0 == format!("personal:{k}"))
                .unwrap_or(usize::MAX)
        });
    }

    /// An answer for a picked row: the videos not watched yet (unless that leaves too few),
    /// eight at a time; each Refresh shows the next eight.
    fn show_pick(
        ui: &mut HomeUi,
        pick: &mica_core::personal::Pick,
        items: Vec<VideoItem>,
        turn: usize,
    ) {
        let mut items: Vec<VideoItem> = items.into_iter().filter(|v| !v.short).collect();
        crate::playlists::drop_hidden(&mut items);
        let fresh: Vec<VideoItem> = items
            .iter()
            .filter(|v| !ui.watched.contains(&v.id))
            .cloned()
            .collect();
        if fresh.len() >= 4 {
            items = fresh;
        }
        let shown = match ui.ppools.get_mut(&pick.key) {
            Some((pool, at, shown)) => {
                pool.merge(items);
                if *at != turn {
                    *shown = pool.take(home::ROW_N);
                    *at = turn;
                }
                shown.clone()
            }
            None => {
                let mut pool = home::Pool::renew(None, items);
                let shown = pool.take(home::ROW_N);
                ui.ppools
                    .insert(pick.key.clone(), (pool, turn, shown.clone()));
                shown
            }
        };
        let target = match &pick.kind {
            mica_core::personal::PickKind::Channel(id) => Some(format!("channel:{id}")),
            mica_core::personal::PickKind::Subject(s) => Some(s.clone()),
        };
        Self::set_personal_row(ui, &pick.key, &pick.title, target, shown);
    }

    /// The Shorts shelf: Shorts from the channels and subjects in the history first,
    /// alternating, then the generic feed only to fill what is left.
    fn combine_shorts(ui: &mut HomeUi) {
        let lists: Vec<Vec<VideoItem>> = ui
            .shorts_order
            .iter()
            .filter_map(|k| ui.shorts_srcs.get(k))
            .map(|l| {
                let mut l: Vec<VideoItem> = l
                    .iter()
                    .filter(|v| !ui.watched.contains(&v.id))
                    .cloned()
                    .collect();
                if !l.is_empty() {
                    let by = (ui.shorts_turn * 4) % l.len();
                    l.rotate_left(by);
                }
                l
            })
            .collect();
        let mut out = data::interleave(lists);
        out.truncate(SHORTS_SHELF);
        let have: HashSet<String> = out.iter().map(|v| v.id.clone()).collect();
        let fill = ui.shorts_generic.iter().filter(|v| !have.contains(&v.id));
        out.extend(fill.take(SHORTS_SHELF - out.len()).cloned());
        ui.input.shorts = out;
    }
}

impl Delegate {
    /// The list or the off marks changed: rows come and go, the others stay as they are.
    pub(crate) fn home_categories_changed(&self) {
        let names = home_names();
        {
            let mut g = self.ivars().home.borrow_mut();
            let Some(ui) = g.as_mut() else { return };
            ui.input.topics.retain(|t| names.contains(&t.0));
            ui.loaded.retain(|n| names.contains(n));
            ui.pools.retain(|n, _| names.contains(n));
            for n in &names {
                if !ui.input.topics.iter().any(|t| t.0 == *n) {
                    ui.input.topics.push((n.clone(), placeholders(n)));
                }
            }
            Self::order_topics(&mut ui.input.topics);
        }
        self.home_apply();
        self.home_check_visible();
    }

    /// A category's refresh button: other videos in that row only.
    pub(crate) fn home_cat_refresh(&self, name: &str) {
        let generation = self.ivars().generation.get();
        let (batch, old) = {
            let mut g = self.ivars().home.borrow_mut();
            let Some(ui) = g.as_mut() else { return };
            let batch = match ui.pools.get_mut(name) {
                Some(p) if p.unseen() >= home::ROW_N / 2 => Some(p.take(home::ROW_N)),
                _ => None,
            };
            let Some(t) = ui.input.topics.iter_mut().find(|t| t.0 == name) else {
                return;
            };
            if batch.is_none() && is_placeholder(&t.1) {
                return;
            }
            let old = if batch.is_none() {
                std::mem::replace(&mut t.1, placeholders(name))
            } else {
                Vec::new()
            };
            (batch, old)
        };
        match batch {
            Some(items) => self.home_cat_show(name, items),
            None => {
                // The answer is used up: the row shows its loading shapes while it asks again.
                self.home_apply();
                let n = name.to_owned();
                crate::runtime().spawn(async move {
                    let r = data::search(&n).await.map(|f| f.videos);
                    crate::on_main(move |d| d.home_cat_refreshed(generation, n, old, r));
                });
            }
        }
    }

    fn home_cat_refreshed(
        &self,
        generation: u64,
        name: String,
        old: Vec<VideoItem>,
        r: Result<Vec<VideoItem>, YtError>,
    ) {
        if generation != self.ivars().generation.get() {
            return;
        }
        match r {
            Ok(items) => {
                let batch = {
                    let mut g = self.ivars().home.borrow_mut();
                    let Some(ui) = g.as_mut() else { return };
                    let p = ui.pools.entry(name.clone()).or_default();
                    p.merge(items);
                    p.take(home::ROW_N)
                };
                self.home_cat_show(&name, if batch.is_empty() { old } else { batch });
            }
            Err(e) => {
                eprintln!("mica: Home category refresh: {}", data::err_kind(&e));
                self.home_cat_show(&name, old);
                self.toast("Couldn't refresh. Try again.");
            }
        }
    }

    fn home_cat_show(&self, name: &str, items: Vec<VideoItem>) {
        if items.is_empty() {
            return;
        }
        {
            let mut g = self.ivars().home.borrow_mut();
            let Some(ui) = g.as_mut() else { return };
            if let Some(t) = ui.input.topics.iter_mut().find(|t| t.0 == name) {
                t.1 = items;
            }
        }
        self.home_apply();
    }

    /// Always keep, favourite or never show a category (right-click menu). Never can be undone.
    pub(crate) fn home_cat_mark(&self, name: &str, mark: home::Mark) {
        let before = home::Lists::load();
        let mut now = before.clone();
        let text = now.apply(name, mark);
        now.save();
        self.home_categories_changed();
        if mark == home::Mark::Never {
            self.toast_undo(
                &format!("{name} will not show again"),
                Box::new(move || {
                    before.save();
                    crate::with_app(|d| d.home_categories_changed());
                }),
            );
        } else {
            self.toast(&text);
        }
    }

    /// Remove a category the person made; Undo brings it back where it was.
    pub(crate) fn home_cat_remove(&self, name: &str) {
        use mica_core::settings::{HomeCategories, HomeCategoriesOff};
        let mut list = mica_core::categories::parse(&state::get::<HomeCategories>());
        let Some(at) = mica_core::categories::remove(&mut list, name) else {
            return;
        };
        let mut off = mica_core::categories::parse(&state::get::<HomeCategoriesOff>());
        let was_off = off.iter().any(|o| o.eq_ignore_ascii_case(name));
        mica_core::categories::set_off(&list, &mut off, name, false);
        let (items, pool) = {
            let mut g = self.ivars().home.borrow_mut();
            let Some(ui) = g.as_mut() else { return };
            let items = ui
                .input
                .topics
                .iter()
                .find(|t| t.0 == name)
                .map(|t| t.1.clone())
                .unwrap_or_default();
            (items, ui.pools.get(name).cloned())
        };
        state::settings().set::<HomeCategoriesOff>(mica_core::categories::join(&off));
        state::settings().set::<HomeCategories>(mica_core::categories::join(&list));
        REMOVED.with(|r| {
            *r.borrow_mut() = Some(Removed {
                name: name.to_owned(),
                at,
                was_off,
                items,
                pool,
            })
        });
        self.home_categories_changed();
        self.undo_bar_show(&format!("Removed {name}"), sel!(homeCatUndo:));
    }

    pub(crate) fn home_cat_undo(&self) {
        use mica_core::settings::{HomeCategories, HomeCategoriesOff};
        let Some(r) = REMOVED.with(|r| r.borrow_mut().take()) else {
            return;
        };
        self.undo_bar_hide();
        let mut list = mica_core::categories::parse(&state::get::<HomeCategories>());
        mica_core::categories::insert_at(&mut list, &r.name, r.at);
        if !list.contains(&r.name) {
            self.toast("Home has 20 categories. Remove one to add another.");
            return;
        }
        state::settings().set::<HomeCategories>(mica_core::categories::join(&list));
        if r.was_off {
            let mut off = mica_core::categories::parse(&state::get::<HomeCategoriesOff>());
            off.push(r.name.clone());
            state::settings().set::<HomeCategoriesOff>(mica_core::categories::join(&off));
        }
        if let Some(ui) = self.ivars().home.borrow_mut().as_mut()
            && !r.was_off
            && !r.items.iter().any(|v| v.id.starts_with("ph:"))
            && !r.items.is_empty()
        {
            ui.input.topics.push((r.name.clone(), r.items));
            ui.loaded.insert(r.name.clone());
            if let Some(p) = r.pool {
                ui.pools.insert(r.name.clone(), p);
            }
        }
        self.home_categories_changed();
    }

    /// "Removed X   Undo", low and centred like the toast, for six seconds.
    fn undo_bar_show(&self, text: &str, undo: objc2::runtime::Sel) {
        self.undo_bar_hide();
        let mtm = self.mtm();
        let p = pal();
        let bar = flip(mtm, None, 0.0);
        searchbar::glass_layer(&bar, 22.0);
        let l = label(mtm, text, 14.0, false, p.ink);
        let lw = attributed(text, 14.0, false, p.ink).size().width.ceil();
        l.setFrame(rect(20.0, 12.0, lw + 4.0, 20.0));
        let b = pill_button(mtm, "Undo", self.target(), undo, false);
        b.setAttributedTitle(&attributed("Undo", 13.0, true, p.ink));
        b.setAccessibilityLabel(Some(&NSString::from_str(&format!("{text}. Undo"))));
        b.setFrame(rect(lw + 36.0, 6.0, 64.0, 32.0));
        bar.addSubview(&l);
        bar.addSubview(&b);
        let w = lw + 36.0 + 64.0 + 8.0;
        let size = self.views().root.bounds().size;
        bar.setFrame(rect((size.width - w) / 2.0, size.height - 72.0, w, 44.0));
        self.views().root.addSubview(&bar);
        announce(&bar, text);
        if let (Some(layer), false) = (bar.layer(), crate::startup::reduce_motion()) {
            motion::animate(&layer, "opacity", 0.0, 1.0, motion::CHANGE_SECS);
        }
        UNDO_BAR.with(|u| *u.borrow_mut() = Some(bar));
        let seq = UNDO_SEQ.with(|s| {
            s.set(s.get() + 1);
            s.get()
        });
        crate::runtime().spawn(async move {
            tokio::time::sleep(std::time::Duration::from_secs(6)).await;
            crate::on_main(move |d| {
                if UNDO_SEQ.with(Cell::get) == seq {
                    d.undo_bar_hide();
                    REMOVED.with(|r| r.borrow_mut().take());
                }
            });
        });
    }

    /// A removal's line with an Undo that runs `undo` once.
    pub(crate) fn toast_undo(&self, text: &str, undo: Box<dyn FnOnce()>) {
        UNDO_ACTION.with(|u| *u.borrow_mut() = Some(undo));
        self.undo_bar_show(text, sel!(undoToast:));
    }

    pub(crate) fn run_toast_undo(&self) {
        self.undo_bar_hide();
        if let Some(f) = UNDO_ACTION.with(|u| u.borrow_mut().take()) {
            f();
        }
    }

    /// The video with this id, from whatever Home holds.
    pub(crate) fn home_item(&self, id: &str) -> Option<VideoItem> {
        let g = self.ivars().home.borrow();
        let i = &g.as_ref()?.input;
        i.carry_on
            .iter()
            .chain(&i.fresh)
            .chain(&i.mix)
            .chain(&i.shorts)
            .chain(i.topics.iter().chain(&i.more).flat_map(|t| &t.1))
            .chain(i.personal.iter().flat_map(|p| &p.3))
            .find(|v| v.id == id)
            .cloned()
    }

    /// The video under a view in Home's large picture.
    pub(crate) fn home_hero_video(&self, v: &NSView) -> Option<VideoItem> {
        let g = self.ivars().home.borrow();
        let h = g.as_ref()?.hero.borrow();
        h.video_under(v)
    }

    /// Take a hidden video out of everything Home holds, then draw again.
    pub(crate) fn home_drop_video(&self, id: &str) {
        {
            let mut g = self.ivars().home.borrow_mut();
            let Some(ui) = g.as_mut() else { return };
            let keep = |v: &VideoItem| v.id != id;
            let i = &mut ui.input;
            for l in [&mut i.carry_on, &mut i.fresh, &mut i.mix, &mut i.shorts] {
                l.retain(keep);
            }
            for t in i.topics.iter_mut().chain(i.more.iter_mut()) {
                t.1.retain(keep);
            }
            for p in &mut i.personal {
                p.3.retain(keep);
            }
            ui.feeds.iter_mut().for_each(|f| f.retain(keep));
            ui.pools.values_mut().for_each(|p| p.drop_video(id));
        }
        self.home_apply();
    }

    fn undo_bar_hide(&self) {
        if let Some(b) = UNDO_BAR.with(|u| u.borrow_mut().take()) {
            b.removeFromSuperview();
        }
    }
}
