//! Home: the large picture and the sideways rows, fed by `home::plan` and `home::hero`.
//! Stored content shows in the first frame; fresh lists update in place. Rows and Hero
//! only draw what they are given; everything fetched is fetched here, one source at a time.

use super::hero::{Hero, HeroItem};
use super::rows::{Rows, Section};
use super::*;
use crate::home;
use std::collections::HashSet;

const FIELD_H: f64 = 44.0;

pub(crate) struct HomeUi {
    rows: Rows,
    hero: Rc<RefCell<Hero>>,
    input: home::Input,
    /// Progress and "N min left" for each carry-on video, in the same order.
    carry_meta: Vec<(f64, String)>,
    /// Feeds of the sources loaded so far; the length row mixes them.
    feeds: Vec<Vec<VideoItem>>,
    /// The large picture and, under it, the field that adds a category.
    header: Retained<FlipView>,
    field: Retained<NSTextField>,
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
    /// Categories whose row holds real videos (or was tried); the rest are skeleton rows
    /// until they come near the screen.
    loaded: HashSet<String>,
    /// One category request at a time.
    loading: bool,
    box_: Retained<FlipView>,
}

fn ids(items: &[VideoItem]) -> Vec<String> {
    items.iter().map(|v| v.id.clone()).collect()
}

impl Delegate {
    /// Show Home: build the views once, a skeleton until something is there to draw.
    pub(super) fn home_open(&self) {
        if self.ivars().home.borrow().is_some() {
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
        // A rounded tile in the page's own colours, until the glass search bar replaces it.
        let box_ = flip(mtm, Some(pal().soft), 14.0);
        if let Some(l) = box_.layer() {
            l.setBorderWidth(1.0);
            l.setBorderColor(Some(&color_a(pal().ink, 0.15).CGColor()));
        }
        let field = NSTextField::new(mtm);
        field.setPlaceholderAttributedString(Some(&attributed(
            "Find a category for Home",
            14.0,
            false,
            pal().mute,
        )));
        field.setAccessibilityLabel(Some(ns_string!("Find a category for Home")));
        field.setFont(Some(&font(14.0, false)));
        field.setTextColor(Some(&color(pal().ink)));
        field.setBordered(false);
        field.setDrawsBackground(false);
        field.setFocusRingType(NSFocusRingType::None);
        // SAFETY: the delegate outlives the field; `homeAddCategory:` is one of its methods.
        unsafe {
            field.setTarget(self.target());
            field.setAction(Some(sel!(homeAddCategory:)));
        }
        box_.addSubview(&field);
        header.addSubview(&box_);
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
            field,
            chips,
            chip_btns,
            skeleton: Some(sk),
            shown: Vec::new(),
            hero_ids: Vec::new(),
            fresh: false,
            layout_pending: false,
            reload: false,
            loaded: HashSet::new(),
            loading: false,
            box_,
        });
        v.scroll.setHidden(true);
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
        self.home_layout_now();
        self.home_style_chips();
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

    /// Leaving Home frees its views and pictures.
    pub(super) fn home_close(&self) {
        let ui = self.ivars().home.borrow_mut().take();
        if let Some(ui) = ui {
            ui.rows.view().removeFromSuperview();
            if let Some(s) = &ui.skeleton {
                s.removeFromSuperview();
            }
        }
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
        let hh = Hero::height_for(w, h);
        ui.hero.borrow().layout(w, hh);
        ui.hero.borrow().view().setFrame(rect(0.0, 0.0, w, hh));
        let bw = 340.0_f64.min(w - 2.0 * PAD);
        ui.box_.setFrame(rect(PAD, hh + 2.0, bw, 36.0));
        ui.field.setFrame(rect(14.0, 9.0, bw - 28.0, 18.0));
        ui.header.setFrame(rect(0.0, 0.0, w, hh + FIELD_H));
        ui.rows.set_header(&ui.header, hh + FIELD_H);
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
        let (is_short, shorts) = {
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
            let short = all
                .into_iter()
                .find(|v| v.id == id)
                .is_some_and(|v| v.short);
            (short, i.shorts.clone())
        };
        if is_short {
            crate::shorts::set_feed(shorts);
            self.navigate(Route::Shorts(id.to_owned()));
        } else {
            self.navigate(Route::Watch(id.to_owned()));
        }
    }

    /// Refresh in place: ask again, keep what is on screen, swap rows that changed and move
    /// the large picture on.
    pub(crate) fn home_refresh(&self) {
        {
            let mut g = self.ivars().home.borrow_mut();
            let Some(ui) = g.as_mut() else { return };
            ui.input.hero_pick += 1;
            ui.reload = true;
            ui.fresh = true;
            ui.loaded.clear();
        }
        self.home_apply();
        self.load_home();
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
                ui.input.topics.retain(|t| t.0 != name);
                ui.input.topics.push((name.clone(), items.clone()));
                Self::order_topics(&mut ui.input.topics);
            }
            if in_mix {
                if std::mem::take(&mut ui.reload) {
                    ui.feeds.clear();
                }
                ui.feeds.push(items);
            }
            ui.input.mix = shorts_filtered(data::interleave(ui.feeds.clone()), mode);
            ui.input.mix.clone()
        };
        self.store_page("home", &mix);
        self.home_apply();
    }

    /// Topic rows in the order of the categories setting; a removed category's row goes.
    fn order_topics(topics: &mut Vec<(String, Vec<VideoItem>)>) {
        let list =
            mica_core::categories::parse(&state::get::<mica_core::settings::HomeCategories>());
        topics.retain(|t| list.contains(&t.0));
        topics.sort_by_key(|t| list.iter().position(|n| *n == t.0));
    }

    /// Add what the person typed as a category row, or show the one already there.
    pub(crate) fn home_add_category(&self) {
        let typed = {
            let g = self.ivars().home.borrow();
            let Some(ui) = g.as_ref() else { return };
            let t = ui.field.stringValue().to_string();
            ui.field.setStringValue(ns_string!(""));
            t
        };
        let mut list =
            mica_core::categories::parse(&state::get::<mica_core::settings::HomeCategories>());
        let before = list.len();
        match mica_core::categories::add(&mut list, &typed) {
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

    pub(crate) fn home_shorts(&self, generation: u64, r: Result<Vec<VideoItem>, YtError>) {
        if generation != self.ivars().generation.get() {
            return;
        }
        match r {
            Ok(items) => {
                if let Some(ui) = self.ivars().home.borrow_mut().as_mut() {
                    ui.input.shorts = items;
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
        }
        self.show_error(e);
    }

    /// Plan the rows and hand over only what changed.
    fn home_apply(&self) {
        let mut g = self.ivars().home.borrow_mut();
        let Some(ui) = g.as_mut() else { return };
        Self::size_chips(ui);
        let plan = home::plan(&ui.input);
        let hero = home::hero(&ui.input);
        if plan.is_empty() && hero.is_none() {
            return;
        }
        let first = ui.skeleton.is_some();
        if let Some(s) = ui.skeleton.take() {
            s.removeFromSuperview();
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
                ui.hero.borrow_mut().set(items);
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
        let new_shown: Vec<(String, Vec<String>)> = sections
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
            ui.rows.set_sections(sections);
            let clip = scroll.contentView();
            clip.scrollToPoint(NSPoint::new(0.0, y));
            scroll.reflectScrolledClipView(&clip);
        }
        ui.shown = new_shown;
        Self::size_chips(ui);
        Self::size_chips(ui);
        if first {
            fade_in(ui.rows.view());
        }
        crate::startup::home_ready();
        crate::pages::report_start_time();
        crate::release_free_memory_soon();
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
            mica_core::categories::parse(&state::get::<mica_core::settings::HomeCategories>())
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
        // Someone with no subscriptions has their first category for the mix.
        let eager: Vec<String> = if channels {
            Vec::new()
        } else {
            categories.iter().take(1).cloned().collect()
        };
        let first: Vec<data::HomeSource> = if channels {
            sources.into_iter().take(2).collect()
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
                let r = data::search("#shorts").await.map(|f| {
                    f.shorts
                        .into_iter()
                        .chain(f.videos.into_iter().filter(|v| v.short))
                        .take(12)
                        .collect::<Vec<_>>()
                });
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
            let r = data::search(&name).await.map(|f| f.videos);
            crate::on_main(move |d| d.home_category_loaded(generation, name, r));
        });
    }

    fn home_category_loaded(
        &self,
        generation: u64,
        name: String,
        r: Result<Vec<VideoItem>, YtError>,
    ) {
        if generation != self.ivars().generation.get() {
            return;
        }
        if let Some(ui) = self.ivars().home.borrow_mut().as_mut() {
            ui.loading = false;
        }
        match r {
            Ok(items) => self.home_source(generation, Some(name), false, Ok(items)),
            Err(e) => {
                eprintln!("mica: Home category: {}", data::err_kind(&e));
                // The row goes quietly; refresh tries it again.
                if let Some(ui) = self.ivars().home.borrow_mut().as_mut() {
                    ui.input.topics.retain(|t| t.0 != name);
                }
                self.home_apply();
            }
        }
        self.home_check_visible();
    }
}

fn placeholders(name: &str) -> Vec<VideoItem> {
    (0..6)
        .map(|i| VideoItem {
            id: format!("ph:{name}:{i}"),
            ..VideoItem::default()
        })
        .collect()
}
