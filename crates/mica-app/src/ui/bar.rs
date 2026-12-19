//! The floating bar on the left (Home, Shorts, Subscriptions, Library, Search, and Settings
//! below a line) and the Back pill. Glass is drawn, not live blur: a translucent fill, a
//! light edge and a soft shadow, all from `pal()` (docs/ui-build-2.md "Material"). Sizes
//! are from `#bar` and `#bk` of docs/design/ui-build-2.html.

use super::*;

/// Where the content starts: cards sit 136 pt from the window edge, clear of the bar (the
/// grid adds `PAD` itself).
pub(crate) const CONTENT_X: f64 = 136.0 - PAD;

const BAR_X: f64 = 12.0;
const BAR_W: f64 = 104.0;
const BAR_PAD: f64 = 8.0;
const ITEM_W: f64 = BAR_W - 2.0 * BAR_PAD;
const ITEM_H: f64 = 66.0;
const RULE_H: f64 = 13.0;
/// Back docks above the bar: same width and glass, 10 pt gap.
const BACK_H: f64 = 46.0;
const BACK_GAP: f64 = 10.0;

/// Name, icon. Order is the bar's order; index 5 sits below the line.
pub(crate) const DESTS: [(&str, &str); 6] = [
    ("Home", icons::HOME),
    ("Shorts", icons::SHORTS),
    ("Subscriptions", icons::SUBS),
    ("Library", icons::LIBRARY),
    ("Search", icons::SEARCH),
    ("Settings", icons::SETTINGS),
];

/// Height of the bar with `n` destinations.
fn bar_h(n: usize, item_h: f64) -> f64 {
    2.0 * BAR_PAD + n as f64 * item_h + RULE_H
}

/// Settings > Home can take Shorts out of the bar.
fn dest_shown(name: &str) -> bool {
    name != "Shorts" || state::get::<mica_core::settings::SidebarShowShorts>()
}

pub(crate) struct BarItem {
    host: Retained<FlipView>,
    icon: Retained<FlipView>,
    label: Retained<NSTextField>,
    hit: Retained<NSButton>,
    badge: Retained<NSTextField>,
}

/// The profile button below Settings: the person's initial in a circle and the name.
pub(crate) struct ProfileItem {
    host: Retained<FlipView>,
    icon: Retained<FlipView>,
    label: Retained<NSTextField>,
    hit: Retained<NSButton>,
    /// Which profile the circle and name show now.
    shown: RefCell<Option<crate::profiles::Profile>>,
}

pub(crate) struct NavBar {
    pub(crate) profile: ProfileItem,
    pub(crate) root: Retained<FlipView>,
    items: Vec<BarItem>,
    rule: Retained<FlipView>,
    pub(crate) back: Retained<NSButton>,
    /// Docked under the bar: ask again and swap in what changed (⌘R does the same).
    pub(crate) refresh: Retained<NSButton>,
    /// In Refresh's place on the video page: stop the video and go Home.
    pub(crate) close: Retained<NSButton>,
}

/// Fill of the glass: `soft` nearly opaque, so cards moving under the bar do not show.
fn glass() -> Retained<NSColor> {
    color_a(pal().soft, 0.92)
}

fn style_glass(v: &NSView, radius: f64) {
    v.setWantsLayer(true);
    if let Some(l) = v.layer() {
        l.setBackgroundColor(Some(&glass().CGColor()));
        l.setCornerRadius(radius);
        l.setBorderWidth(1.0);
        l.setBorderColor(Some(&color_a(pal().ink, 0.15).CGColor()));
        l.setMasksToBounds(false);
        l.setShadowColor(Some(&color(pal().bg).CGColor()));
        l.setShadowOpacity(0.5);
        l.setShadowRadius(20.0);
        l.setShadowOffset(NSSize::new(0.0, -10.0));
    }
}

pub(super) fn build(mtm: MainThreadMarker, target: Option<&AnyObject>) -> NavBar {
    let root = flip(mtm, None, 0.0);
    style_glass(&root, 26.0);
    // SAFETY: framework constants, only read.
    root.setAccessibilityRole(Some(unsafe { NSAccessibilityToolbarRole }));
    root.setAccessibilityLabel(Some(ns_string!("Main")));
    let mut items = Vec::new();
    for (i, (name, _)) in DESTS.iter().enumerate() {
        let host = flip(mtm, None, 19.0);
        let icon = flip(mtm, None, 0.0);
        let label = label(mtm, name, 10.5, false, pal().mute);
        label.setAlignment(NSTextAlignment::Center);
        let hit = text_button(mtm, "", target, sel!(barClicked:));
        hit.setTransparent(true);
        hit.setTag(i as NSInteger);
        hit.setAccessibilityLabel(Some(&NSString::from_str(name)));
        hit.setToolTip(Some(&NSString::from_str(name)));
        let badge = label_badge(mtm);
        for v in [&*icon as &NSView, &label, &badge, &hit] {
            host.addSubview(v);
        }
        root.addSubview(&host);
        items.push(BarItem {
            host,
            icon,
            label,
            hit,
            badge,
        });
    }
    let rule = flip(mtm, Some(pal().ink), 0.0);
    if let Some(l) = rule.layer() {
        l.setOpacity(0.15);
    }
    root.addSubview(&rule);
    let profile = {
        let host = flip(mtm, None, 19.0);
        let icon = flip(mtm, None, 0.0);
        let label = label(mtm, "", 10.5, false, pal().mute);
        label.setAlignment(NSTextAlignment::Center);
        let switcher = crate::settings::profiles_card::target(mtm);
        let hit = text_button(mtm, "", Some(&switcher), sel!(profileMenu:));
        hit.setTransparent(true);
        hit.setToolTip(Some(ns_string!("Switch profile")));
        for v in [&*icon as &NSView, &label, &hit] {
            host.addSubview(v);
        }
        host.setHidden(true);
        root.addSubview(&host);
        ProfileItem {
            host,
            icon,
            label,
            hit,
            shown: RefCell::new(None),
        }
    };

    let back = text_button(mtm, "", target, sel!(goBack:));
    style_glass(&back, BACK_H / 2.0);
    let arrow = icons::view(mtm, icons::BACK, 18.0, &color(pal().ink).CGColor());
    arrow.setFrameOrigin(NSPoint::new(22.0, 14.0));
    back.addSubview(&arrow);
    let text = label_ink(mtm, "Back");
    text.setFrame(rect(46.0, 14.0, 50.0, 18.0));
    back.addSubview(&text);
    back.setAccessibilityLabel(Some(ns_string!("Back")));
    back.setToolTip(Some(ns_string!("Back (⌘[)")));
    back.setHidden(true);
    let refresh = text_button(mtm, "", target, sel!(refreshPage:));
    style_glass(&refresh, BACK_H / 2.0);
    let spin = icons::view(mtm, icons::REFRESH, 18.0, &color(pal().ink).CGColor());
    spin.setFrameOrigin(NSPoint::new(12.0, 14.0));
    refresh.addSubview(&spin);
    let rtext = label_ink(mtm, "Refresh");
    rtext.setFont(Some(&font(13.0, true)));
    rtext.setFrame(rect(36.0, 14.0, 62.0, 18.0));
    refresh.addSubview(&rtext);
    refresh.setAccessibilityLabel(Some(ns_string!("Refresh")));
    refresh.setToolTip(Some(ns_string!("Refresh (⌘R)")));
    let close = text_button(mtm, "", target, sel!(closeVideo:));
    style_glass(&close, BACK_H / 2.0);
    let cross = icons::view(
        mtm,
        crate::playicons::CLOSE,
        18.0,
        &color(pal().ink).CGColor(),
    );
    cross.setFrameOrigin(NSPoint::new(20.0, 14.0));
    close.addSubview(&cross);
    let ctext = label_ink(mtm, "Close");
    ctext.setFrame(rect(44.0, 14.0, 50.0, 18.0));
    close.addSubview(&ctext);
    close.setAccessibilityLabel(Some(ns_string!("Close the video")));
    close.setToolTip(Some(ns_string!("Close the video and go Home")));
    close.setHidden(true);
    NavBar {
        profile,
        root,
        items,
        rule,
        back,
        refresh,
        close,
    }
}

fn label_ink(mtm: MainThreadMarker, text: &str) -> Retained<NSTextField> {
    label(mtm, text, 14.0, true, pal().ink)
}

/// Two or three characters ("12", "99+") need more room than one.
fn badge_width(text: &str) -> f64 {
    18.0 + 6.0 * text.chars().count().saturating_sub(1) as f64
}

/// The count of new videos on Subscriptions.
fn label_badge(mtm: MainThreadMarker) -> Retained<NSTextField> {
    let b = label(mtm, "", 11.0, true, pal().on_acc);
    b.setAlignment(NSTextAlignment::Center);
    b.setDrawsBackground(true);
    b.setBackgroundColor(Some(&color(pal().acc)));
    b.setWantsLayer(true);
    if let Some(l) = b.layer() {
        l.setCornerRadius(9.0);
        l.setMasksToBounds(true);
    }
    b.setHidden(true);
    b.setAccessibilityElement(false);
    b
}

impl Delegate {
    /// ⌘R and the Refresh button: ask again and change only what is different. A playing
    /// video is never restarted; after an error the page loads as new.
    pub(crate) fn refresh(&self) {
        let route = self.ivars().route.borrow().clone();
        if !self.views().retry.isHidden() {
            self.show(route);
            return;
        }
        match route {
            // The video goes on; what is suggested beside it changes.
            Route::Watch(_) => self.refresh_up_next(),
            Route::Shorts(_) => {}
            Route::Home => {
                // Synced: YouTube's own suggestions, fresh. The run reloads Home itself.
                if !crate::ytsync::refresh_home() {
                    self.home_refresh();
                }
            }
            // Pages from the internet show their skeleton at once; lists on this Mac are
            // there in the same frame, so they only change what is different.
            r @ (Route::Search(_) | Route::Channel(_)) => self.show(r),
            r if r.can_refresh() => {
                self.ivars().refreshing.set(true);
                self.show(r);
                self.ivars().refreshing.set(false);
            }
            _ => {}
        }
    }

    /// A bar item was chosen by mouse, keyboard or VoiceOver.
    pub(super) fn open_bar(&self, i: usize) {
        match DESTS[i].0 {
            "Home" => self.navigate(Route::Home),
            "Search" => self.open_search(),
            "Settings" => crate::settings::show(self.mtm(), None, None),
            "Library" => self.go_named(self.library_tab()),
            name => self.go_named(name),
        }
    }

    /// The Library tab shown last, else Carry on.
    fn library_tab(&self) -> &'static str {
        self.ivars().library_tab.get()
    }

    pub(super) fn layout_bar(&self, v: &Views, w: f64, h: f64) {
        let b = &v.bar;
        let hidden = self.ivars().bar_hidden.get();
        b.root.setHidden(hidden);
        let who = crate::settings::profiles_card::bar_profile();
        let shown = DESTS.iter().filter(|d| dest_shown(d.0)).count();
        let n = shown + usize::from(who.is_some());
        // A low window squeezes the items (down to 56) so the whole bar stays on screen.
        let ih = ((h - 46.0 - 2.0 * BAR_PAD - RULE_H) / n as f64).clamp(56.0, ITEM_H);
        let d = (ITEM_H - ih) / 2.0;
        let bar_h = bar_h(n, ih);
        // Never above the window's traffic lights.
        let y = ((h - bar_h) / 2.0).max(34.0);
        b.root.setFrame(rect(BAR_X, y, BAR_W, bar_h));
        let mut iy = BAR_PAD;
        for (i, it) in b.items.iter().enumerate() {
            it.host.setHidden(!dest_shown(DESTS[i].0));
            if !dest_shown(DESTS[i].0) {
                continue;
            }
            if i == DESTS.len() - 1 {
                b.rule
                    .setFrame(rect(BAR_PAD + 14.0, iy + 6.0, ITEM_W - 28.0, 1.0));
                iy += RULE_H;
            }
            it.host.setFrame(rect(BAR_PAD, iy, ITEM_W, ih));
            it.icon
                .setFrame(rect((ITEM_W - 23.0) / 2.0, 12.0 - d, 23.0, 23.0));
            it.label.setFrame(rect(0.0, 40.0 - d, ITEM_W, 16.0));
            it.hit.setFrame(rect(0.0, 0.0, ITEM_W, ih));
            let w = badge_width(&it.badge.stringValue().to_string());
            it.badge.setFrame(rect(ITEM_W - 13.0 - w, 7.0 - d, w, 18.0));
            iy += ih;
        }
        let pi = &b.profile;
        pi.host.setHidden(who.is_none());
        pi.host.setFrame(rect(BAR_PAD, iy, ITEM_W, ih));
        pi.icon
            .setFrame(rect((ITEM_W - 26.0) / 2.0, 10.0 - d, 26.0, 26.0));
        pi.label.setFrame(rect(0.0, 40.0 - d, ITEM_W, 16.0));
        pi.hit.setFrame(rect(0.0, 0.0, ITEM_W, ih));
        self.paint_profile(who);
        let route = self.ivars().route.borrow().clone();
        b.back.setHidden(!route.wants_back());
        // Above the bar when there is room, else beside its top.
        let room = y - BACK_GAP - BACK_H;
        b.back.setFrame(if room >= 6.0 {
            rect(BAR_X, room, BAR_W, BACK_H)
        } else {
            rect(BAR_X + BAR_W + 8.0, 10.0, BAR_W, BACK_H)
        });
        let _ = w;
        // The Refresh button docks under the bar on every page that can ask again.
        // Beside the bar, under Back, when a low window leaves no room below it.
        let below = y + bar_h + BACK_GAP;
        b.refresh.setFrame(if below + BACK_H + 6.0 <= h {
            rect(BAR_X, below, BAR_W, BACK_H)
        } else {
            rect(BAR_X + BAR_W + 8.0, 10.0 + BACK_H + 8.0, BAR_W, BACK_H)
        });
        b.refresh.setHidden(hidden || !route.can_refresh());
        b.close.setFrame(b.refresh.frame());
        // The memory reading sits under Refresh, or goes when a low window has no room for it.
        let my = y + bar_h + BACK_GAP + BACK_H + 12.0;
        v.meter.setFrame(rect(BAR_X, my, BAR_W, 16.0));
        v.meter
            .setAlphaValue(if my + 20.0 <= h { 1.0 } else { 0.0 });
        b.close
            .setHidden(hidden || !matches!(route, Route::Watch(_)));
    }

    /// The circle and name of the profile in use, redrawn only when they changed.
    fn paint_profile(&self, who: Option<crate::profiles::Profile>) {
        let pi = &self.views().bar.profile;
        if *pi.shown.borrow() == who {
            return;
        }
        let Some(p) = who else { return };
        for old in pi.icon.subviews().iter() {
            old.removeFromSuperview();
        }
        pi.icon.addSubview(&crate::settings::profiles_card::avatar(
            self.mtm(),
            &p,
            26.0,
        ));
        pi.label.setStringValue(&NSString::from_str(&p.name));
        pi.label.setTextColor(Some(&color(pal().mute)));
        let said = format!("Profile: {}. Switch profile", p.name);
        pi.hit
            .setAccessibilityLabel(Some(&NSString::from_str(&said)));
        *pi.shown.borrow_mut() = Some(p);
    }

    /// The list of profiles changed: show the right button and lay the bar out again.
    pub(crate) fn refresh_profile_item(&self) {
        *self.views().bar.profile.shown.borrow_mut() = None;
        self.relayout();
    }

    #[cfg(feature = "test-hooks")]
    pub(crate) fn profile_button(&self) -> Option<Retained<NSButton>> {
        let b = &self.views().bar.profile;
        (!b.host.isHidden()).then(|| b.hit.clone())
    }

    /// Selected item white with black text, the rest quiet; the count on Subscriptions.
    pub(super) fn style_bar(&self) {
        let v = self.views();
        let on = self.ivars().route.borrow().nav();
        let new = if state::get::<mica_core::settings::SidebarBadges>() {
            self.ivars().subs_new.get()
        } else {
            0
        };
        for (i, it) in v.bar.items.iter().enumerate() {
            let sel = on == Some(i);
            let (fg, fill) = if sel {
                (pal().bg, Some(pal().ink))
            } else {
                (pal().mute, None)
            };
            it.host.setWantsLayer(true);
            if let Some(l) = it.host.layer() {
                l.setBackgroundColor(fill.map(|c| color(c).CGColor()).as_deref());
            }
            for old in it.icon.subviews().iter() {
                old.removeFromSuperview();
            }
            it.icon.addSubview(&icons::view(
                self.mtm(),
                DESTS[i].1,
                23.0,
                &color(fg).CGColor(),
            ));
            it.label.setFont(Some(&font(10.5, sel)));
            it.label.setTextColor(Some(&color(fg)));
            it.hit.setAccessibilitySelected(sel);
            let count = (DESTS[i].0 == "Subscriptions" && new > 0).then_some(new);
            it.badge.setHidden(count.is_none());
            if let Some(n) = count {
                it.badge.setStringValue(&NSString::from_str(&if n > 99 {
                    "99+".into()
                } else {
                    n.to_string()
                }));
                let (tc, bc) = if sel {
                    (pal().ink, pal().bg)
                } else {
                    (pal().on_acc, pal().acc)
                };
                let (w, mut f) = (
                    badge_width(&it.badge.stringValue().to_string()),
                    it.badge.frame(),
                );
                f.origin.x += f.size.width - w;
                f.size.width = w;
                it.badge.setFrame(f);
                it.badge.setTextColor(Some(&color(tc)));
                it.badge.setBackgroundColor(Some(&color(bc)));
            }
            let said = match count {
                Some(n) => format!("{}, {n} new", DESTS[i].0),
                None => DESTS[i].0.to_owned(),
            };
            it.hit
                .setAccessibilityLabel(Some(&NSString::from_str(&said)));
        }
        *v.bar.profile.shown.borrow_mut() = None;
        self.paint_profile(crate::settings::profiles_card::bar_profile());
        // Back's fill and edge follow the palette too.
        if let Some(l) = v.bar.back.layer() {
            l.setBackgroundColor(Some(&glass().CGColor()));
        }
    }

    /// Recount the new videos behind the Subscriptions item (off the main thread).
    pub(crate) fn refresh_subs_new(&self) {
        state::with_store(
            |s| Ok(s.new_feed_count()? as usize),
            |d, n| {
                let n = n.unwrap_or(0);
                if d.ivars().subs_new.replace(n) != n && d.built() {
                    d.style_bar();
                }
            },
        );
    }
}

/// Fade a freshly shown area in with opacity only, on Core Animation's own thread. No
/// completion block, so nothing calls back into the app. Reduce Motion cuts instead.
pub(crate) fn fade_in(v: &NSView) {
    if crate::startup::reduce_motion() || std::env::var_os("MICA_TEST_NO_FADE").is_some() {
        return;
    }
    v.setWantsLayer(true);
    let Some(l) = v.layer() else { return };
    // The motion system's entrance: 260 ms on its one curve, fade with 8 px.
    super::motion::animate(&l, "opacity", 0.0, 1.0, super::motion::CHANGE_SECS);
    super::motion::animate(
        &l,
        "transform.translation.y",
        8.0,
        0.0,
        super::motion::CHANGE_SECS,
    );
}
