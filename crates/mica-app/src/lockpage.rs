//! What a lock looks like: the calm page that covers the window for a whole-app lock, the
//! notice that takes the place of a locked page or part of a page, and the locked card in
//! Settings. All are one view, [`LockPanel`], that says plainly what is locked and until
//! when and holds the Unlock button (a wait of a minute with a countdown, or Touch ID or
//! password through `lockin`). Texts refresh once a second from the lock's tick.

use std::cell::RefCell;

use mica_core::lock::{self, Lock, What};
use objc2::rc::{Retained, Weak};
use objc2::runtime::AnyObject;
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::*;
use objc2_foundation::*;

use crate::guard;
use crate::lockin;
use crate::theme::{color, pal};
use crate::ui::{
    Delegate, announce, attributed, content_x, label, rect, text_button, text_height, wrapping,
};

/// Where a notice for a whole page starts, under the search bar.
const TOP: f64 = 84.0;
/// Height of a notice inside a page (Up next column, comments).
pub(crate) const INLINE_H: f64 = 150.0;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    /// In place of a locked page.
    Page(What),
    /// In place of a part of a page.
    Inline(What),
    /// The whole-app page.
    Cover,
    /// The locked card in Settings.
    Card,
}

pub struct Ivars {
    kind: Kind,
    icon: Retained<NSImageView>,
    title: Retained<NSTextField>,
    big: Retained<NSTextField>,
    line: Retained<NSTextField>,
    button: Retained<NSButton>,
    hint: Retained<NSTextField>,
}

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[name = "MicaLockPanel"]
    #[ivars = Ivars]
    pub struct LockPanel;

    impl LockPanel {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }

        #[unsafe(method(layout))]
        fn layout(&self) {
            let _: () = unsafe { msg_send![super(self), layout] };
            self.arrange(self.bounds().size.width, Some(self.bounds().size.height));
        }

        #[unsafe(method(unlockClicked:))]
        fn unlock_clicked(&self, _s: Option<&AnyObject>) {
            guard(|| {
                lockin::press_unlock();
                refresh_all();
            })
        }
    }
);

thread_local! {
    static PANELS: RefCell<Vec<Weak<LockPanel>>> = const { RefCell::new(Vec::new()) };
    static NOTICE: RefCell<Option<Retained<LockPanel>>> = const { RefCell::new(None) };
    static COVER: RefCell<Option<Retained<LockPanel>>> = const { RefCell::new(None) };
    static HIDDEN: RefCell<Vec<Retained<NSView>>> = const { RefCell::new(Vec::new()) };
}

fn thing(w: What) -> &'static str {
    match w {
        What::Shorts => "Shorts are",
        What::Rows => "Suggestions on Home are",
        What::Next => "Up next is",
        What::Comments => "Comments are",
        What::App => "Mica is",
    }
}

/// "14:30" or "tomorrow 00:00" for a wall time in ms.
fn clock(ms: i64) -> String {
    let date = NSDate::dateWithTimeIntervalSince1970(ms as f64 / 1000.0);
    let f = NSDateFormatter::new();
    f.setDateStyle(NSDateFormatterStyle::NoStyle);
    f.setTimeStyle(NSDateFormatterStyle::ShortStyle);
    let t = f.stringFromDate(&date).to_string();
    if NSCalendar::currentCalendar().isDateInToday(&date) {
        t
    } else {
        format!("tomorrow {t}")
    }
}

fn until_text(info: &lockin::Info) -> String {
    match info.ends_ms {
        Some(ms) => format!("until {}", clock(ms)),
        None => "until you unlock it".into(),
    }
}

fn left_text(info: &lockin::Info) -> String {
    match info.left_ms {
        Some(ms) if ms >= 3_600_000 => {
            format!("{} h {} min left", ms / 3_600_000, ms % 3_600_000 / 60_000)
        }
        Some(ms) => format!("{} min left", ms.div_ceil(60_000)),
        None => "Until you unlock it".into(),
    }
}

fn what_list(info: &lockin::Info) -> String {
    let names: Vec<&str> = lock::ALL
        .iter()
        .filter(|(w, _)| info.what.contains(w))
        .map(|(_, n)| *n)
        .collect();
    names.join(", ")
}

fn set(l: &NSTextField, text: &str) {
    if l.stringValue().to_string() != text {
        l.setStringValue(&NSString::from_str(text));
    }
}

impl LockPanel {
    pub(crate) fn build(mtm: MainThreadMarker, kind: Kind) -> Retained<LockPanel> {
        let p = pal();
        let icon = NSImageView::new(mtm);
        icon.setImage(
            NSImage::imageWithSystemSymbolName_accessibilityDescription(
                &NSString::from_str("lock"),
                Some(&NSString::from_str("Locked")),
            )
            .as_deref(),
        );
        icon.setContentTintColor(Some(&color(p.ink)));
        icon.setImageScaling(NSImageScaling::ScaleProportionallyUpOrDown);
        let (ts, bs) = match kind {
            Kind::Inline(_) => (16.0, 13.0),
            Kind::Card => (20.0, 14.0),
            Kind::Page(_) => (28.0, 15.0),
            Kind::Cover => (34.0, 15.0),
        };
        let title = label(mtm, "", ts, true, p.ink);
        title.setAccessibilityRole(Some(unsafe { NSAccessibilityStaticTextRole }));
        let big = wrapping(mtm, "", bs + 9.0, true, p.ink, 0);
        let line = wrapping(mtm, "", bs, false, p.mute, 0);
        let hint = wrapping(mtm, "", bs - 1.0, false, p.mute, 0);
        let button = text_button(mtm, "Unlock", None, sel!(unlockClicked:));
        button.setWantsLayer(true);
        if let Some(l) = button.layer() {
            l.setCornerRadius(18.0);
            l.setBackgroundColor(Some(&color(p.ink).CGColor()));
        }
        let this = Self::alloc(mtm).set_ivars(Ivars {
            kind,
            icon,
            title,
            big,
            line,
            button,
            hint,
        });
        // SAFETY: `init` on a freshly allocated object of this class.
        let this: Retained<Self> = unsafe { msg_send![super(this), init] };
        let iv = this.ivars();
        // SAFETY: the panel outlives its own button.
        unsafe { iv.button.setTarget(Some(this.as_ref())) };
        for v in [
            iv.icon.as_ref() as &NSView,
            iv.title.as_ref(),
            iv.big.as_ref(),
            iv.line.as_ref(),
            iv.hint.as_ref(),
            iv.button.as_ref(),
        ] {
            this.addSubview(v);
        }
        PANELS.with_borrow_mut(|v| v.push(Weak::new(&this)));
        this.refresh();
        this
    }

    fn centered(&self) -> bool {
        matches!(self.ivars().kind, Kind::Page(_) | Kind::Cover)
    }

    /// Lay the lines out for width `w`; with a height, the group is centred in it (a
    /// page). Returns the height the group needs.
    pub(crate) fn arrange(&self, w: f64, h: Option<f64>) -> f64 {
        let iv = self.ivars();
        let centered = self.centered();
        let (pad, icon, gap) = match iv.kind {
            Kind::Inline(_) => (0.0, 22.0, 8.0),
            Kind::Card => (24.0, 24.0, 10.0),
            _ => (20.0, 38.0, 14.0),
        };
        let tw = if centered {
            (w - 2.0 * pad).min(520.0)
        } else {
            w - 2.0 * pad
        };
        let align = if centered {
            NSTextAlignment::Center
        } else {
            NSTextAlignment::Left
        };
        for l in [&iv.title, &iv.big, &iv.line, &iv.hint] {
            l.setAlignment(align);
        }
        let bw = iv.button.attributedTitle().size().width.ceil() + 40.0;
        let mut items: Vec<(&NSView, f64, f64, f64)> = vec![(iv.icon.as_ref(), icon, icon, gap)];
        fn add<'a>(
            items: &mut Vec<(&'a NSView, f64, f64, f64)>,
            v: &'a NSTextField,
            tw: f64,
            gap_after: f64,
        ) {
            if !v.stringValue().to_string().is_empty() {
                let th = text_height(v, tw).ceil();
                items.push((v.as_ref(), th, tw, gap_after));
            }
        }
        add(&mut items, &iv.title, tw, 6.0);
        add(&mut items, &iv.big, tw, 6.0);
        add(&mut items, &iv.line, tw, gap + 6.0);
        items.push((iv.button.as_ref(), 36.0, bw, 8.0));
        add(&mut items, &iv.hint, tw, 0.0);
        let total: f64 =
            items.iter().map(|i| i.1 + i.3).sum::<f64>() - items.last().map_or(0.0, |i| i.3);
        let mut y = match (h, iv.kind) {
            (Some(h), Kind::Page(_) | Kind::Cover) => ((h - total) / 2.0).max(8.0) - 20.0,
            _ => pad.min(8.0),
        }
        .max(0.0);
        for (v, vh, vw, after) in items {
            let x = if centered { (w - vw) / 2.0 } else { pad };
            v.setFrame(rect(x, y, vw, vh));
            y += vh + after;
        }
        total + 2.0 * pad.min(8.0)
    }

    /// Texts from the current lock.
    pub(crate) fn refresh(&self) {
        let iv = self.ivars();
        let Some(info) = lockin::info() else { return };
        let until = until_text(&info);
        match iv.kind {
            Kind::Page(w) | Kind::Inline(w) => {
                set(&iv.title, &format!("{} locked", thing(w)));
                set(&iv.big, "");
                set(
                    &iv.line,
                    &format!("{}. You asked Mica to do this.", cap(&until)),
                );
            }
            Kind::Cover => {
                set(&iv.title, "Mica is locked");
                set(&iv.big, &left_text(&info));
                set(
                    &iv.line,
                    &format!("{}. You asked Mica to do this.", cap(&until)),
                );
            }
            Kind::Card => {
                set(&iv.title, &format!("Locked in {until}"));
                set(&iv.big, "");
                let left = if info.left_ms.is_some() {
                    format!("\n{}", left_text(&info))
                } else {
                    String::new()
                };
                set(&iv.line, &format!("{}{left}", what_list(&info)));
            }
        }
        let (button, hint) = match (lockin::wait_left(), lockin::asking()) {
            (Some(s), _) => (
                format!("Unlocking in {s} s. Cancel"),
                "Click to stay locked.".to_string(),
            ),
            (None, true) => (
                "Waiting for Touch ID or password".into(),
                "Answer the system's prompt.".into(),
            ),
            (None, false) if lockin::device_failed() => (
                "Unlock".into(),
                "Touch ID or password didn't work. Waiting a minute does.".into(),
            ),
            (None, false) if lockin::via_device() => (
                "Unlock".into(),
                "Touch ID or your Mac password unlocks at once. Waiting a minute works too.".into(),
            ),
            (None, false) => (
                "Unlock".into(),
                "Unlocking takes a minute. You can cancel while you wait.".into(),
            ),
        };
        let p = pal();
        iv.button
            .setAttributedTitle(&attributed(&button, 14.0, true, p.bg));
        iv.button
            .setAccessibilityLabel(Some(&NSString::from_str(&button)));
        set(&iv.hint, &hint);
        self.setNeedsLayout(true);
    }
}

/// One plain line for places too small for a notice: "Comments are locked until 14:30."
pub(crate) fn plain(w: What) -> String {
    match lockin::info() {
        Some(i) => format!("{} locked {}.", thing(w), until_text(&i)),
        None => format!("{} locked.", thing(w)),
    }
}

fn cap(s: &str) -> String {
    let mut c = s.chars();
    c.next()
        .map(|f| f.to_uppercase().collect::<String>() + c.as_str())
        .unwrap_or_default()
}

/// Update every visible lock view (called each second while a lock is on).
pub(crate) fn refresh_all() {
    let live: Vec<Retained<LockPanel>> = PANELS.with_borrow_mut(|v| {
        v.retain(|w| w.load().is_some());
        v.iter().filter_map(Weak::load).collect()
    });
    for p in live {
        p.refresh();
    }
}

/// A notice for a whole page (Shorts, Home's suggestions), over the content area.
pub(crate) fn show_page_notice(d: &Delegate, what: What) {
    clear_notice();
    let root = d.views().root.clone();
    let s = root.bounds().size;
    let panel = LockPanel::build(d.mtm(), Kind::Page(what));
    let top = if what == What::App { 0.0 } else { TOP };
    let x = if what == What::App { 0.0 } else { content_x() };
    panel.setFrame(rect(x, top, s.width - x, (s.height - top).max(100.0)));
    panel.setAutoresizingMask(
        NSAutoresizingMaskOptions::ViewWidthSizable | NSAutoresizingMaskOptions::ViewHeightSizable,
    );
    root.addSubview(&panel);
    announce(&panel, &format!("{} locked", thing(what)));
    NOTICE.with_borrow_mut(|n| *n = Some(panel));
}

pub(crate) fn clear_notice() {
    if let Some(p) = NOTICE.with_borrow_mut(Option::take) {
        p.removeFromSuperview();
    }
}

/// A small notice for a part of a page; the caller places it.
pub(crate) fn inline(mtm: MainThreadMarker, what: What) -> Retained<LockPanel> {
    LockPanel::build(mtm, Kind::Inline(what))
}

pub(crate) fn card(mtm: MainThreadMarker, w: f64) -> (Retained<LockPanel>, f64) {
    let p = LockPanel::build(mtm, Kind::Card);
    let h = p.arrange(w, None) + 16.0;
    p.setFrame(rect(0.0, 0.0, w, h));
    (p, h)
}

/// A lock began (or was found at startup): put away what it covers.
pub(crate) fn applied(d: &Delegate) {
    let Some(info) = lockin::info() else { return };
    if info.what.contains(&What::App) {
        cover(d);
        crate::playback::stop();
        crate::shorts::stop();
        crate::playback::end_held_now();
    }
    if info.what.contains(&What::Shorts) || info.what.contains(&What::App) {
        d.drop_shelf();
        crate::shorts::set_feed(Vec::new());
    }
    crate::settings::lock_changed();
}

/// A lock ended, by time or by unlocking: bring back what it covered.
pub(crate) fn released(d: &Delegate, l: &Lock) {
    uncover();
    clear_notice();
    refresh_all();
    let route = d.ivars().route.borrow().clone();
    let parts = l.covers(What::Next) || l.covers(What::Comments);
    let settings = route == crate::ui::Route::Settings;
    if settings {
        crate::settings::lock_changed();
    } else if l.whole_app()
        || lockin::route_lock(&route, &|w| l.covers(w)).is_some()
        || (matches!(route, crate::ui::Route::Watch(_)) && parts)
    {
        d.reshow();
    }
    d.toast("Unlocked");
}

/// The calm page over the window: the person's own background shows, everything else is
/// hidden until the lock ends. Quitting still works from the menu.
fn cover(d: &Delegate) {
    uncover();
    let root = d.views().root.clone();
    let panel = LockPanel::build(d.mtm(), Kind::Cover);
    let hidden: Vec<Retained<NSView>> = root.subviews().iter().filter(|v| !v.isHidden()).collect();
    for v in &hidden {
        v.setHidden(true);
    }
    HIDDEN.with_borrow_mut(|h| *h = hidden);
    panel.setFrame(root.bounds());
    panel.setAutoresizingMask(
        NSAutoresizingMaskOptions::ViewWidthSizable | NSAutoresizingMaskOptions::ViewHeightSizable,
    );
    root.addSubview(&panel);
    announce(&panel, "Mica is locked");
    COVER.with_borrow_mut(|c| *c = Some(panel));
}

fn uncover() {
    if let Some(p) = COVER.with_borrow_mut(Option::take) {
        p.removeFromSuperview();
    }
    for v in HIDDEN.with_borrow_mut(std::mem::take) {
        v.setHidden(false);
    }
}
