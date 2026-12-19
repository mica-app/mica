//! The row of spaces along the top of the window, and the swap between spaces. The state
//! and rules are in `spaces.rs`; the shown space lives in the window's own state, and a
//! swap only moves it into its `Space` and the next one out again.
//!
//! One space: a small + beside the traffic lights. Two or more: a slim row, one pill per
//! space (icon and title, the shown one white), an x on hover, then the +.

use std::cell::{Cell, RefCell};

use super::*;
use crate::spaces::{self, Space, Video};

/// What the row takes from the top of the page when two or more spaces are open.
pub(super) const ROW_H: f64 = 40.0;
const PILL_H: f64 = 26.0;
const PILL_Y: f64 = 13.0;
const GAP: f64 = 6.0;
const PILL_MAX: f64 = 220.0;
const PILL_MIN: f64 = 40.0;
const ICON: f64 = 14.0;
/// Left of the row: clear of the traffic lights.
const LEFT: f64 = 84.0;
/// In the window's own full screen there are no traffic lights.
const LEFT_FULL: f64 = 16.0;
const RIGHT: f64 = 12.0;

struct PillIvars {
    index: Cell<usize>,
    close: RefCell<Option<Retained<NSButton>>>,
}

define_class!(
    /// One pill: shows its x while the pointer is over it; a middle click closes it.
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[name = "MicaSpacePill"]
    #[ivars = PillIvars]
    struct SpacePill;

    impl SpacePill {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }

        #[unsafe(method(updateTrackingAreas))]
        fn update_tracking_areas(&self) {
            for t in self.trackingAreas().iter() {
                self.removeTrackingArea(&t);
            }
            // SAFETY: the owner is this view, which outlives its tracking area.
            let ta = unsafe {
                NSTrackingArea::initWithRect_options_owner_userInfo(
                    NSTrackingArea::alloc(),
                    NSRect::ZERO,
                    NSTrackingAreaOptions::MouseEnteredAndExited
                        | NSTrackingAreaOptions::ActiveInKeyWindow
                        | NSTrackingAreaOptions::InVisibleRect,
                    Some(self),
                    None,
                )
            };
            self.addTrackingArea(&ta);
        }

        #[unsafe(method(mouseEntered:))]
        fn mouse_entered(&self, _e: &NSEvent) {
            self.show_close(true);
        }

        #[unsafe(method(mouseExited:))]
        fn mouse_exited(&self, _e: &NSEvent) {
            self.show_close(false);
        }

        #[unsafe(method(otherMouseUp:))]
        fn other_mouse_up(&self, e: &NSEvent) {
            guard(|| {
                if e.buttonNumber() == 2 {
                    let i = self.ivars().index.get();
                    crate::with_app(|d| d.space_close_at(i));
                }
            })
        }
    }
);

impl SpacePill {
    fn show_close(&self, on: bool) {
        if let Some(b) = self.ivars().close.borrow().as_ref() {
            b.setHidden(!on);
        }
    }
}

struct Pill {
    host: Retained<SpacePill>,
    icon: Retained<NSView>,
    label: Retained<NSTextField>,
    hit: Retained<NSButton>,
    close: Retained<NSButton>,
}

pub(crate) struct Row {
    host: Retained<FlipView>,
    plus: Retained<NSButton>,
    pills: RefCell<Vec<Pill>>,
}

fn route_icon(r: &Route) -> &'static str {
    match r {
        Route::Home => icons::HOME,
        Route::Search(_) => icons::SEARCH,
        Route::Channel(_) => icons::SUBS,
        Route::Watch(_) => crate::playicons::PLAY,
        Route::Shorts(_) => icons::SHORTS,
        Route::Playlist(_) => icons::PLAYLISTS,
        Route::Settings => icons::SETTINGS,
        Route::Page(i) => match SIDE[*i] {
            "Shorts" => icons::SHORTS,
            "Subscriptions" => icons::SUBS,
            "History" => icons::HISTORY,
            "Playlists" => icons::PLAYLISTS,
            "Downloads" => icons::DOWNLOADS,
            "Music" => icons::MUSIC,
            "Gaming" => icons::GAMING,
            "News" => icons::NEWS,
            "Help" => icons::HELP,
            _ => icons::WATCH_LATER,
        },
    }
}

fn style_glass(v: &NSView, radius: f64, on: bool) {
    v.setWantsLayer(true);
    if let Some(l) = v.layer() {
        let fill = if on {
            color(pal().ink)
        } else {
            color_a(pal().soft, 0.92)
        };
        l.setBackgroundColor(Some(&fill.CGColor()));
        l.setCornerRadius(radius);
        l.setBorderWidth(if on { 0.0 } else { 1.0 });
        l.setBorderColor(Some(&color_a(pal().ink, 0.15).CGColor()));
    }
}

fn clone_visits(v: &[Visit]) -> Vec<Visit> {
    v.iter()
        .map(|x| Visit {
            route: x.route.clone(),
            y: x.y,
        })
        .collect()
}

impl Delegate {
    /// The row's views, in the window's outer view above the page. Built again with the
    /// look (every view takes its colours when it is built).
    pub(super) fn build_spaces_row(&self, shell: &FlipView) {
        let mtm = self.mtm();
        if let Some(old) = self.ivars().spaces_row.take() {
            old.host.removeFromSuperview();
        }
        let host = flip(mtm, None, 0.0);
        // SAFETY: framework constants, only read.
        host.setAccessibilityRole(Some(unsafe { NSAccessibilityTabGroupRole }));
        host.setAccessibilityLabel(Some(ns_string!("Spaces")));
        let plus = text_button(mtm, "", self.target(), sel!(spaceNew:));
        style_glass(&plus, PILL_H / 2.0, false);
        let cross = icons::view(mtm, icons::PLUS, 14.0, &color(pal().ink).CGColor());
        cross.setFrameOrigin(NSPoint::new((PILL_H - 14.0) / 2.0, (PILL_H - 14.0) / 2.0));
        plus.addSubview(&cross);
        plus.setToolTip(Some(ns_string!("New space (⌘T)")));
        plus.setAccessibilityLabel(Some(ns_string!("New space")));
        host.addSubview(&plus);
        shell.addSubview(&host);
        *self.ivars().spaces_row.borrow_mut() = Some(Row {
            host,
            plus,
            pills: RefCell::new(Vec::new()),
        });
        self.spaces_sync();
    }

    /// Rows the open spaces take from the top of the page now.
    fn spaces_inset(&self) -> f64 {
        if spaces::with(|s| s.len()) >= 2 && !crate::playback::is_full_screen() {
            ROW_H
        } else {
            0.0
        }
    }

    /// Place the page under the row and the row over it. Called first by `relayout`.
    pub(crate) fn spaces_layout(&self) {
        let Some(shell) = self.ivars().shell.get() else {
            return;
        };
        let Some(v) = self.ivars().v.borrow().clone() else {
            return;
        };
        let NSSize {
            width: w,
            height: h,
        } = shell.bounds().size;
        let inset = self.spaces_inset();
        v.root.setFrame(rect(0.0, inset, w, (h - inset).max(0.0)));
        let g = self.ivars().spaces_row.borrow();
        let Some(row) = g.as_ref() else { return };
        let full_video = crate::playback::is_full_screen();
        row.host.setHidden(full_video);
        row.host.setFrame(rect(0.0, 0.0, w, ROW_H));
        let window_full = self
            .ivars()
            .window
            .get()
            .is_some_and(|w| w.styleMask().contains(NSWindowStyleMask::FullScreen));
        let left = if window_full { LEFT_FULL } else { LEFT };
        let pills = row.pills.borrow();
        let n = pills.len();
        let plus_w = PILL_H;
        let room = (w - left - RIGHT - plus_w - GAP).max(0.0);
        let pw = if n == 0 {
            0.0
        } else {
            ((room - GAP * (n as f64 - 1.0)) / n as f64).clamp(PILL_MIN, PILL_MAX)
        };
        let mut x = left;
        for p in pills.iter() {
            p.host.setFrame(rect(x, PILL_Y, pw, PILL_H));
            let text = pw >= 70.0;
            p.label.setHidden(!text);
            p.icon.setFrameOrigin(NSPoint::new(
                if text { 10.0 } else { (pw - ICON) / 2.0 },
                (PILL_H - ICON) / 2.0,
            ));
            p.label.setFrame(rect(
                10.0 + ICON + 6.0,
                (PILL_H - 16.0) / 2.0,
                (pw - 10.0 - ICON - 6.0 - 26.0).max(0.0),
                16.0,
            ));
            p.hit.setFrame(rect(0.0, 0.0, pw, PILL_H));
            p.close
                .setFrame(rect(pw - 22.0, (PILL_H - 18.0) / 2.0, 18.0, 18.0));
            x += pw + GAP;
        }
        let plus_x = if n == 0 { left } else { x };
        // Alone, the + sits by the traffic lights, vertically with them.
        row.plus.setFrame(rect(plus_x, PILL_Y, plus_w, PILL_H));
    }

    /// Alone and in a low window the bar's top is as high as the traffic lights: the +
    /// then keeps above it, smaller. Called at the end of `relayout`, when the bar is placed.
    pub(crate) fn spaces_place_plus(&self) {
        let Some(v) = self.ivars().v.borrow().clone() else {
            return;
        };
        let g = self.ivars().spaces_row.borrow();
        let Some(row) = g.as_ref() else { return };
        if !row.pills.borrow().is_empty() {
            return;
        }
        let top = v.bar.root.frame().origin.y + v.root.frame().origin.y;
        let hidden = v.bar.root.isHidden();
        let mut f = row.plus.frame();
        if !hidden && top < PILL_Y + PILL_H + 4.0 {
            f.size = NSSize::new(22.0, 22.0);
            f.origin.y = (top - 24.0).max(2.0);
        } else {
            f.size = NSSize::new(PILL_H, PILL_H);
            f.origin.y = PILL_Y;
        }
        row.plus.setFrame(f);
        if let Some(l) = row.plus.layer() {
            l.setCornerRadius(f.size.height / 2.0);
        }
        for c in row.plus.subviews().iter() {
            c.setFrameOrigin(NSPoint::new(
                (f.size.width - 14.0) / 2.0,
                (f.size.height - 14.0) / 2.0,
            ));
        }
    }

    /// The pills match the spaces: built again, they are at most twelve small views.
    pub(crate) fn spaces_sync(&self) {
        let mtm = self.mtm();
        let g = self.ivars().spaces_row.borrow();
        let Some(row) = g.as_ref() else { return };
        for p in row.pills.borrow_mut().drain(..) {
            p.host.removeFromSuperview();
        }
        let (items, cur): (Vec<(String, Route)>, usize) = spaces::with(|s| {
            (
                s.list
                    .iter()
                    .map(|sp| (sp.title.clone(), sp.route.clone()))
                    .collect(),
                s.cur,
            )
        });
        if items.len() >= 2 {
            let mut pills = row.pills.borrow_mut();
            for (i, (title, route)) in items.iter().enumerate() {
                pills.push(self.make_pill(mtm, &row.host, i, title, route, i == cur));
            }
        }
        // The + goes last in the stacking order, over nothing.
        row.plus.removeFromSuperview();
        row.host.addSubview(&row.plus);
        drop(g);
        self.spaces_layout();
    }

    fn make_pill(
        &self,
        mtm: MainThreadMarker,
        host: &FlipView,
        i: usize,
        title: &str,
        route: &Route,
        on: bool,
    ) -> Pill {
        let (fg, mute) = if on {
            (pal().bg, pal().bg)
        } else {
            (pal().ink, pal().mute)
        };
        let pill: Retained<SpacePill> = {
            let this = SpacePill::alloc(mtm).set_ivars(PillIvars {
                index: Cell::new(i),
                close: RefCell::new(None),
            });
            // SAFETY: `init` on a freshly allocated object of this class.
            unsafe { msg_send![super(this), init] }
        };
        style_glass(&pill, PILL_H / 2.0, on);
        let icon = icons::view(mtm, route_icon(route), ICON, &color(mute).CGColor());
        let text = label(mtm, title, 13.0, on, if on { fg } else { mute });
        text.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
        text.setAccessibilityElement(false);
        let hit = text_button(mtm, "", self.target(), sel!(spaceClicked:));
        hit.setTransparent(true);
        hit.setTag(i as NSInteger);
        let said = if title.is_empty() { "Space" } else { title };
        hit.setToolTip(Some(&NSString::from_str(said)));
        hit.setAccessibilityLabel(Some(&NSString::from_str(said)));
        // SAFETY: framework constants, only read.
        hit.setAccessibilityRole(Some(unsafe { NSAccessibilityRadioButtonRole }));
        hit.setAccessibilitySelected(on);
        let close = text_button(mtm, "", self.target(), sel!(spaceClose:));
        close.setTag(i as NSInteger);
        let x = icons::view(mtm, crate::playicons::CLOSE, 10.0, &color(fg).CGColor());
        x.setFrameOrigin(NSPoint::new(4.0, 4.0));
        close.addSubview(&x);
        close.setToolTip(Some(ns_string!("Close space (⌘W)")));
        close.setAccessibilityLabel(Some(&NSString::from_str(&format!("Close {said}"))));
        close.setHidden(true);
        for v in [&*icon as &NSView, &text, &hit, &close] {
            pill.addSubview(v);
        }
        *pill.ivars().close.borrow_mut() = Some(close.clone());
        host.addSubview(&pill);
        Pill {
            host: pill,
            icon,
            label: text,
            hit,
            close,
        }
    }

    // ---- What the shown space is ----

    fn space_title_now(&self) -> String {
        let route = self.ivars().route.borrow().clone();
        match &route {
            Route::Watch(id) => {
                let loaded = self
                    .ivars()
                    .watch
                    .borrow()
                    .as_ref()
                    .filter(|w| w.page.id == *id)
                    .map(|w| w.page.title.clone());
                loaded.unwrap_or_else(|| {
                    let old = spaces::with(|s| s.list[s.cur].title.clone());
                    if old.is_empty() {
                        "Video".to_owned()
                    } else {
                        old
                    }
                })
            }
            Route::Channel(_) => self
                .ivars()
                .head_page
                .borrow()
                .as_ref()
                .map_or_else(|| spaces::plain_title(&route), |p| p.title.clone()),
            _ => spaces::plain_title(&route),
        }
    }

    /// The page changed (a route, a loaded title): the shown space's pill says so.
    pub(crate) fn space_retitle(&self) {
        let route = self.ivars().route.borrow().clone();
        let title = self.space_title_now();
        let changed = spaces::with(|s| {
            let cur = s.cur;
            let sp = &mut s.list[cur];
            let changed = sp.title != title || sp.route != route;
            sp.title = title;
            sp.route = route;
            changed
        });
        if changed {
            self.spaces_sync();
            self.spaces_persist();
        }
    }

    fn space_y(&self, route: &Route) -> f64 {
        if matches!(route, Route::Home) {
            return self.ivars().home.borrow().as_ref().map_or(0.0, |ui| {
                ui.rows.scroll_view().contentView().bounds().origin.y
            });
        }
        self.scroll_y()
    }

    /// Move the shown space into its `Space`: the page, history, scroll and the video's
    /// place, paused at once.
    fn space_save(&self) {
        let route = self.ivars().route.borrow().clone();
        let y = self.space_y(&route);
        let back = std::mem::take(&mut *self.ivars().back.borrow_mut());
        let fwd = std::mem::take(&mut *self.ivars().fwd.borrow_mut());
        let left = match &route {
            Route::Watch(id) => crate::playback::space_leave(id),
            _ => None,
        };
        let title = self.space_title_now();
        let tab = self.ivars().library_tab.get();
        spaces::with(|s| {
            let cur = s.cur;
            let sp = &mut s.list[cur];
            sp.route = route;
            sp.back = back;
            sp.fwd = fwd;
            sp.y = y;
            if !title.is_empty() {
                sp.title = title;
            }
            sp.library_tab = tab.to_owned();
            sp.fresh = false;
            sp.video = left.as_ref().map(|l| Video {
                pos: l.pos,
                playing: l.playing,
            });
            sp.stream = left.and_then(|l| l.stream);
            s.trim_streams(cur);
        });
    }

    /// Show space `i`: its history and tab go into the window's state and its page is
    /// built as Back builds one. A video starts where it was, paused or not.
    fn space_enter(&self, i: usize) {
        crate::launch::dismiss();
        let (route, back, fwd, y, tab, video, stream) = spaces::with(|s| {
            s.cur = i;
            let sp = &mut s.list[i];
            (
                sp.route.clone(),
                std::mem::take(&mut sp.back),
                std::mem::take(&mut sp.fwd),
                sp.y,
                sp.library_tab.clone(),
                sp.video.clone(),
                sp.stream.take(),
            )
        });
        *self.ivars().back.borrow_mut() = back;
        *self.ivars().fwd.borrow_mut() = fwd;
        if let Some(t) = LIBRARY_TABS.iter().find(|t| **t == tab) {
            self.ivars().library_tab.set(t);
        }
        self.ivars().watch_seed.take();
        if let (Route::Watch(id), Some(v)) = (&route, &video) {
            crate::playback::space_arrive(id, v.pos, v.playing, stream);
        }
        let at_top = matches!(route, Route::Home | Route::Settings) || y <= 0.0;
        self.ivars().pending_y.set((!at_top).then_some(y));
        // Player keys work at once: the focus is not left in a view that went away.
        if let Some(w) = self.ivars().window.get() {
            w.makeFirstResponder(None);
        }
        self.show(route.clone());
        if matches!(route, Route::Home) {
            self.space_home_scroll(y);
        }
        self.space_retitle();
        self.spaces_sync();
        self.relayout();
    }

    /// Home's rows scroll to `y` (the page may still be building: tried again next turn).
    fn space_home_scroll(&self, y: f64) {
        let go = move |d: &Delegate| {
            if let Some(ui) = d.ivars().home.borrow().as_ref() {
                let s = ui.rows.scroll_view();
                let clip = s.contentView();
                clip.scrollToPoint(NSPoint::new(0.0, y));
                s.reflectScrolledClipView(&clip);
            }
        };
        go(self);
        let go = move |d: &Delegate| {
            if let Some(ui) = d.ivars().home.borrow().as_ref() {
                let s = ui.rows.scroll_view();
                let clip = s.contentView();
                clip.scrollToPoint(NSPoint::new(0.0, y));
                s.reflectScrolledClipView(&clip);
            }
        };
        let generation = self.ivars().generation.get();
        crate::next_turn(move |d| {
            if generation == d.ivars().generation.get() {
                go(d);
            }
        });
    }

    fn space_prepare(&self) {
        crate::playback::leave_full_screen();
        crate::launch::dismiss();
    }

    // ---- What the person can do ----

    /// ⌘T and +: a new space on Home; what played is paused where it is.
    pub(crate) fn space_new(&self) {
        if !self.built() || crate::lockin::app_locked() {
            return;
        }
        if spaces::with(|s| s.full()) {
            self.toast("Twelve spaces are open, the most there can be");
            return;
        }
        self.space_prepare();
        self.space_save();
        spaces::with(|s| s.add(Space::new(Route::Home, "Home"), true));
        self.space_enter(spaces::with(|s| s.cur));
        self.spaces_persist();
    }

    /// Open `route` in a space behind the shown one: nothing of it loads until it is shown.
    pub(crate) fn space_background(&self, route: Route, title: &str) {
        if !self.built() || crate::lockin::app_locked() {
            return;
        }
        if !spaces::with(|s| s.add(Space::new(route, title), false)) {
            self.toast("Twelve spaces are open, the most there can be");
            return;
        }
        self.spaces_sync();
        self.relayout();
        self.spaces_persist();
    }

    /// Show space `i` (a click, or a step).
    pub(crate) fn space_goto(&self, i: usize) {
        if !self.built() || crate::lockin::app_locked() {
            return;
        }
        let (cur, n) = spaces::with(|s| (s.cur, s.len()));
        if i == cur || i >= n {
            return;
        }
        crate::spaces::mark_swap();
        self.space_prepare();
        self.space_save();
        self.space_enter(i);
        crate::spaces::report("page on screen (main thread done)");
        self.spaces_persist();
    }

    /// Ctrl-Tab (1) and Ctrl-Shift-Tab (-1), round the ring.
    pub(crate) fn space_step(&self, step: i32) {
        let (cur, n) = spaces::with(|s| (s.cur, s.len()));
        if n < 2 {
            return;
        }
        let to = spaces::with(|s| s.step(cur, step));
        self.space_goto(to);
    }

    /// ⌘W: the shown space, or with one left the window as before.
    pub(crate) fn space_close_current(&self) {
        let (cur, n) = spaces::with(|s| (s.cur, s.len()));
        if n >= 2 {
            self.space_close_at(cur);
        } else if let Some(w) = self.ivars().window.get() {
            w.performClose(None);
        }
    }

    /// The x on a pill (or a middle click).
    pub(crate) fn space_close_at(&self, i: usize) {
        let (cur, n) = spaces::with(|s| (s.cur, s.len()));
        if n < 2 || i >= n {
            return;
        }
        if i == cur {
            self.space_prepare();
            self.space_save();
            if let Some(to) = spaces::with(|s| s.close(i)) {
                self.space_enter(to);
            }
        } else {
            spaces::with(|s| s.close(i));
            self.spaces_sync();
            self.relayout();
        }
        self.spaces_persist();
    }

    /// ⌘⇧T: the space closed last comes back as it was.
    pub(crate) fn space_reopen(&self) {
        if !self.built() || crate::lockin::app_locked() || !spaces::with(|s| s.can_reopen()) {
            return;
        }
        self.space_prepare();
        self.space_save();
        if spaces::with(|s| s.reopen()).is_some() {
            self.space_enter(spaces::with(|s| s.cur));
        }
        self.spaces_persist();
    }

    /// The shown space's live state copied into its `Space` (nothing is paused or moved).
    fn space_snapshot(&self) {
        let route = self.ivars().route.borrow().clone();
        let y = self.space_y(&route);
        let back = clone_visits(&self.ivars().back.borrow());
        let fwd = clone_visits(&self.ivars().fwd.borrow());
        let pos = match &route {
            Route::Watch(_) => crate::playback::with_player(|p| p.position()),
            _ => None,
        };
        let tab = self.ivars().library_tab.get();
        spaces::with(|s| {
            let sp = &mut s.list[s.cur];
            sp.route = route;
            sp.back = back;
            sp.fwd = fwd;
            sp.y = y;
            sp.library_tab = tab.to_owned();
            if let Some(pos) = pos {
                sp.video = Some(Video {
                    pos,
                    playing: false,
                });
            }
        });
    }

    /// The spaces as the text to store, or `None` when nothing is to be kept: a private
    /// session or remembering off (the one shared check), or a single space (launch is
    /// then as it always was).
    fn spaces_json(&self) -> Option<String> {
        if !self.built() || !state::may_remember() {
            return None;
        }
        self.space_snapshot();
        spaces::with(|s| (s.len() >= 2).then(|| spaces::to_json(s)))
    }

    /// Remember the spaces for the next launch, in this profile's own database.
    pub(crate) fn spaces_persist(&self) {
        if !self.built() || !state::may_remember() {
            return;
        }
        match self.spaces_json() {
            Some(json) => {
                spaces::set_stored(true);
                state::write(move |s| s.spaces_put(&json));
            }
            None if spaces::set_stored(false) => state::write(|s| s.spaces_clear()),
            None => {}
        }
    }

    /// Quitting: the spaces are in the database before the last flush.
    pub(crate) fn spaces_persist_now(&self) {
        let Some(store) = crate::startup::store() else {
            return;
        };
        let _ = match self.spaces_json() {
            Some(json) => store.spaces_put(&json),
            None if state::may_remember() => store.spaces_clear(),
            None => Ok(()),
        };
    }

    /// At launch: bring back the spaces stored last time, if nothing has been opened yet.
    pub(crate) fn spaces_restore(&self) {
        if !state::may_remember() {
            return;
        }
        state::with_store(
            |s| s.spaces_get(),
            |d, json| {
                let Some(json) = json.flatten() else { return };
                spaces::set_stored(true);
                let pristine = spaces::with(|s| s.len() == 1)
                    && d.ivars().back.borrow().is_empty()
                    && d.ivars().fwd.borrow().is_empty();
                if !pristine || crate::lockin::app_locked() {
                    return;
                }
                let Some(found) = spaces::from_json(&json).filter(|s| s.len() >= 2) else {
                    return;
                };
                let cur = found.cur;
                spaces::replace(found);
                d.space_enter(cur);
            },
        );
    }

    #[cfg(feature = "test-hooks")]
    pub(crate) fn test_space(&self, what: &str) {
        match what {
            "new" => self.space_new(),
            "next" => self.space_step(1),
            "prev" => self.space_step(-1),
            "reopen" => self.space_reopen(),
            "close" => self.space_close_current(),
            "state" => {
                let (cur, list) = spaces::with(|s| {
                    (
                        s.cur,
                        s.list
                            .iter()
                            .map(|sp| spaces::route_code(&sp.route))
                            .collect::<Vec<_>>(),
                    )
                });
                let pl = crate::playback::with_player(|p| {
                    format!(
                        "playing={} pos={:.1} muted={}",
                        p.is_playing(),
                        p.position(),
                        p.muted()
                    )
                });
                eprintln!(
                    "test: spaces cur={cur} {list:?} player={pl:?} full={} cinema={}",
                    crate::playback::is_full_screen(),
                    crate::cinema::active()
                );
            }
            n => {
                if let Some(i) = n.strip_prefix("goto:").and_then(|v| v.parse().ok()) {
                    self.space_goto(i);
                } else if let Some(r) = n.strip_prefix("bg:").and_then(super::test_route) {
                    self.space_background(r, "Video");
                }
            }
        }
    }

    /// A real key event for `combo` (`cmd+t`, `ctrl+shift+tab`, `m`), sent as the keyboard would.
    #[cfg(feature = "test-hooks")]
    pub(crate) fn test_key(&self, combo: &str) {
        let Some(w) = self.ivars().window.get() else {
            return;
        };
        let mut flags = NSEventModifierFlags::empty();
        let mut key = combo;
        while let Some((m, rest)) = key.split_once('+') {
            if rest.is_empty() {
                break;
            }
            flags |= match m {
                "cmd" => NSEventModifierFlags::Command,
                "shift" => NSEventModifierFlags::Shift,
                "ctrl" => NSEventModifierFlags::Control,
                "alt" => NSEventModifierFlags::Option,
                _ => return,
            };
            key = rest;
        }
        let Some(code) = crate::playback::test_key_code(key) else {
            eprintln!("test: no key {key}");
            return;
        };
        let chars = match key {
            "space" => " ".to_owned(),
            "tab" => "\t".to_owned(),
            "esc" | "left" | "right" | "up" | "down" => String::new(),
            c => c.to_owned(),
        };
        let shifted = if flags.contains(NSEventModifierFlags::Shift) && key == "tab" {
            "\u{19}".to_owned()
        } else if flags.contains(NSEventModifierFlags::Shift) {
            chars.to_uppercase()
        } else {
            chars.clone()
        };
        let ev = NSEvent::keyEventWithType_location_modifierFlags_timestamp_windowNumber_context_characters_charactersIgnoringModifiers_isARepeat_keyCode(
            NSEventType::KeyDown,
            NSPoint::new(0.0, 0.0),
            flags,
            0.0,
            w.windowNumber(),
            None,
            &NSString::from_str(&shifted),
            &NSString::from_str(&shifted),
            false,
            code,
        );
        if let Some(ev) = ev {
            NSApplication::sharedApplication(self.mtm()).sendEvent(&ev);
        }
        let resp = w
            .firstResponder()
            .map(|r| r.class().name().to_string_lossy().into_owned())
            .unwrap_or_default();
        eprintln!("test: key {combo} responder={resp}");
    }
}
