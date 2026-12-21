//! The Settings window (technical plan §4): its own NSWindow, built on open and freed on
//! close. Panes and search are generated from `mica_core::spec::SPECS`; rows write through
//! `mica_core::Settings`, so the main window follows by its own settings subscription.

use std::cell::{Cell, OnceCell, RefCell};
use std::collections::HashMap;

use mica_core::commands::COMMANDS;
use mica_core::spec::{self, Availability, Control, Pane, SettingSpec};
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::*;
use objc2_foundation::*;
use serde_json::Value;

use crate::guard;
use crate::icons;
use crate::theme::{color, color_a, pal};
use crate::ui::{FlipView, flip, label, pill_button, rect, wrapping};
use profiles_card::{run_alert, run_panel};

mod home_card;
mod lock_card;
mod look_card;
pub(crate) mod profiles_card;

const ROW_H: f64 = 64.0;
const PAD: f64 = crate::theme::PAD;
/// Top of the heading, of the pills and of the scrolling content, under the search bar.
const HEAD_Y: f64 = 84.0;
const PILL_Y: f64 = 136.0;
const BODY_Y: f64 = 184.0;
const COL_GAP: f64 = 20.0;

/// The sections of the page, in order of the pills.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Section {
    Home,
    Look,
    Lock,
    Profiles,
    Playback,
    Downloads,
    Privacy,
    Shortcuts,
    More,
}

const SECTIONS: [(Section, &str); 9] = [
    (Section::Home, "Home"),
    (Section::Look, "Look"),
    (Section::Lock, "Lock in"),
    (Section::Profiles, "Profiles"),
    (Section::Playback, "Playback"),
    (Section::Downloads, "Downloads"),
    (Section::Privacy, "Privacy"),
    (Section::Shortcuts, "Shortcuts"),
    (Section::More, "More"),
];

impl Section {
    /// The panes whose rows the section shows, in order.
    fn panes(self) -> &'static [Pane] {
        match self {
            Section::Home | Section::Lock | Section::Profiles => &[],
            Section::Look => &[Pane::Appearance],
            Section::Playback => &[Pane::Playback],
            Section::Downloads => &[Pane::Downloads],
            Section::Privacy => &[Pane::Privacy],
            Section::Shortcuts => &[Pane::Shortcuts],
            Section::More => &[Pane::General, Pane::Addons, Pane::Advanced],
        }
    }

    /// A section with nothing to show (all its rows wait for a feature) has no pill.
    fn has_rows(self) -> bool {
        matches!(
            self,
            Section::Home | Section::Look | Section::Lock | Section::Profiles | Section::Shortcuts
        ) || self.panes().iter().any(|p| spec::in_pane(*p).any(shown))
    }

    fn of(p: Pane) -> Section {
        match p {
            Pane::Appearance => Section::Look,
            Pane::Playback => Section::Playback,
            Pane::Downloads => Section::Downloads,
            Pane::Privacy => Section::Privacy,
            Pane::Shortcuts => Section::Shortcuts,
            Pane::General | Pane::Addons | Pane::Advanced => Section::More,
        }
    }
}

/// Rows that do something today. The others keep their stored value and their spec entry
/// but are not shown, on the page or in search, until they work.
fn shown(s: &SettingSpec) -> bool {
    // The old sidebar and top bar are gone, and Home has rows instead of chips: their
    // rows do nothing in the new frame (the stored values stay).
    let gone = [
        "sidebar",
        "toolbar",
        "chips_bar",
        "narrow_sidebar",
        "background",
    ];
    // The Look card sets the surface, colour, picture and strength, and the surface sets
    // light or dark; the old theme, accent and layout presets are not read by the Stone
    // look; Home's rows have their own list; these three did nothing.
    let replaced = [
        "theme",
        "accent",
        "appearance",
        "layout_preset",
        "videos_per_row",
        "home_topics",
        "home_continue",
        "show_progress",
        "transparency",
        "shorts_on_home",
    ];
    s.availability == Availability::Now
        && (s.id != "smooth_motion" || crate::picture::smooth_supported())
        && s.control != Control::Themes
        && (s.id != "daily_limit_custom"
            || crate::state::get::<mica_core::settings::DailyLimit>() == "custom")
        && (s.id == "sidebar_badges" || !gone.iter().any(|g| s.id.starts_with(g)))
        && !replaced.contains(&s.id)
}

enum View {
    Section(Section),
    Search(String),
}

/// A switch with an outline, so its off state shows on light glass too.
pub(super) fn contrast_switch(sw: &NSSwitch) {
    sw.setWantsLayer(true);
    if let Some(l) = sw.layer() {
        l.setCornerRadius(11.0);
        l.setBorderWidth(1.0);
        l.setBorderColor(Some(&color_a(pal().ink, 0.45).CGColor()));
    }
}

/// The page's content grew or shrank in place: the scroll area follows.
pub(super) fn fit_document() {
    CURRENT.with(|c| {
        let Some(c) = c.borrow().clone() else { return };
        let Some(sc) = c.ivars().scroll.get() else {
            return;
        };
        let Some(doc) = sc.documentView() else { return };
        let bottom = doc
            .subviews()
            .iter()
            .map(|v| v.frame().origin.y + v.frame().size.height)
            .fold(0.0, f64::max);
        let f = doc.frame();
        doc.setFrame(rect(
            0.0,
            0.0,
            f.size.width,
            (bottom + 40.0).max(sc.frame().size.height),
        ));
    });
}

/// Write one setting from a control: a layout preset also sets its group, and the network
/// policy follows. False if the value was refused.
pub(crate) fn write_setting(key: &str, value: &Value) -> bool {
    let s = crate::state::settings();
    if !s.set_raw(key, value.clone()) {
        eprintln!("mica: setting {key} rejected the value from its control");
        return false;
    }
    if matches!(key, "theme" | "appearance" | "accent") {
        // A hand change leaves the gallery theme; its own colours stop applying.
        s.set_raw(mica_core::themes::KEY, Value::from(""));
    }
    if key == "layout_preset"
        && let Some(name) = value.as_str()
    {
        for (k, v) in spec::preset(name) {
            s.set_raw(k, v);
        }
        s.notify_all();
    }
    crate::state::follow_settings();
    true
}

pub struct Ivars {
    /// Index into `COMMANDS` of the shortcut waiting for its new keys.
    capturing: Cell<Option<usize>>,
    key_monitor: RefCell<Option<Retained<AnyObject>>>,
    key_message: RefCell<String>,
    host: OnceCell<Retained<FlipView>>,
    /// The section shown before a search, for when the search is cleared.
    last: Cell<Section>,
    heading: OnceCell<Retained<NSTextField>>,
    pills: RefCell<Vec<Retained<NSButton>>>,
    bar: OnceCell<crate::ui::searchbar::SearchBar>,
    view: RefCell<View>,
    flash: RefCell<Option<&'static str>>,
    field: OnceCell<Retained<NSTextField>>,
    scroll: OnceCell<Retained<NSScrollView>>,
    rows: RefCell<HashMap<&'static str, Retained<FlipView>>>,
    labels: RefCell<HashMap<&'static str, Retained<NSTextField>>>,
    matches: RefCell<Vec<&'static SettingSpec>>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "MicaSettingsController"]
    #[ivars = Ivars]
    pub struct Controller;

    unsafe impl NSObjectProtocol for Controller {}

    unsafe impl NSTextFieldDelegate for Controller {}

    unsafe impl NSSearchFieldDelegate for Controller {}

    unsafe impl NSControlTextEditingDelegate for Controller {
        #[unsafe(method(control:textView:doCommandBySelector:))]
        fn do_command(&self, _c: &NSControl, _t: &NSTextView, cmd: objc2::runtime::Sel) -> bool {
            guard(|| {
                if cmd != sel!(insertNewline:) {
                    return false;
                }
                let first = self.ivars().matches.borrow().first().copied();
                // (the borrow must end before `open` writes the view: it panicked on Enter)
                let searching = matches!(&*self.ivars().view.borrow(), View::Search(_));
                if let (true, Some(s)) = (searching, first) {
                    self.open(s.pane, Some(s.id));
                }
                true
            })
        }

        #[unsafe(method(controlTextDidChange:))]
        fn text_changed(&self, _n: &NSNotification) {
            guard(|| {
                let q = self.ivars().field.get().map(|f| f.stringValue().to_string());
                let q = q.unwrap_or_default();
                let empty = q.trim().is_empty();
                if let Some(b) = self.ivars().bar.get() {
                    b.set_clear_visible(!empty);
                }
                let back = match &*self.ivars().view.borrow() {
                    View::Section(s) => *s,
                    View::Search(_) => self.ivars().last.get(),
                };
                *self.ivars().view.borrow_mut() = if empty {
                    View::Section(back)
                } else {
                    View::Search(q)
                };
                self.restyle_nav();
                self.render();
            })
        }
    }

    impl Controller {
        #[unsafe(method(sectionClicked:))]
        fn section_clicked(&self, sender: Option<&NSButton>) {
            guard(|| {
                let Some((s, _)) = sender.and_then(|b| SECTIONS.get(b.tag() as usize)) else {
                    return;
                };
                self.clear_search();
                self.open_section(*s, None);
            })
        }

        #[unsafe(method(searchClear:))]
        fn search_clear(&self, _s: Option<&AnyObject>) {
            guard(|| {
                self.clear_search();
                self.render();
            })
        }

        #[unsafe(method(matchClicked:))]
        fn match_clicked(&self, sender: Option<&NSButton>) {
            guard(|| {
                let spec = sender
                    .and_then(|b| self.ivars().matches.borrow().get(b.tag() as usize).copied());
                if let Some(s) = spec {
                    self.open(s.pane, Some(s.id));
                }
            })
        }

        #[unsafe(method(controlChanged:))]
        fn control_changed(&self, sender: Option<&NSControl>) {
            guard(|| {
                if let Some(c) = sender {
                    self.apply(c);
                }
            })
        }

        #[unsafe(method(buttonClicked:))]
        fn button_clicked(&self, sender: Option<&NSButton>) {
            guard(|| {
                if let Some(id) = sender.and_then(|b| b.identifier()) {
                    self.press(&id.to_string());
                }
            })
        }

        #[unsafe(method(rebindClicked:))]
        fn rebind_clicked(&self, sender: Option<&NSButton>) {
            guard(|| {
                if let Some(i) = sender.map(|b| b.tag() as usize) {
                    self.start_capture(i);
                }
            })
        }

        #[unsafe(method(resetKey:))]
        fn reset_key(&self, sender: Option<&NSButton>) {
            guard(|| {
                if let Some(c) = sender.and_then(|b| COMMANDS.get(b.tag() as usize)) {
                    let mut m = crate::state::keymap();
                    m.reset(c.id);
                    self.save_keys(&m, String::new());
                }
            })
        }

        #[unsafe(method(resetAllKeys:))]
        fn reset_all_keys(&self, _s: Option<&AnyObject>) {
            guard(|| {
                let mut m = crate::state::keymap();
                m.reset_all();
                self.save_keys(&m, "All shortcuts are back to their defaults.".into());
            })
        }

        #[unsafe(method(browseThemes:))]
        fn browse_themes(&self, _s: Option<&AnyObject>) {
            guard(|| crate::themestore::toggle(self.mtm()))
        }

        #[unsafe(method(refreshCache:))]
        fn refresh_cache(&self, _s: Option<&AnyObject>) {
            guard(|| self.render())
        }

        #[unsafe(method(endFlash:))]
        fn end_flash(&self, _s: Option<&AnyObject>) {
            guard(|| {
                let id = self.ivars().flash.borrow_mut().take();
                if let Some(v) = id.and_then(|i| self.ivars().rows.borrow().get(i).cloned())
                    && let Some(l) = v.layer()
                {
                    l.setBackgroundColor(None);
                }
            })
        }
    }
);

thread_local! {
    static CURRENT: RefCell<Option<Retained<Controller>>> = const { RefCell::new(None) };
    static PENDING_SECTION: Cell<Option<Section>> = const { Cell::new(None) };
    static PENDING: Cell<Option<(Option<Pane>, Option<&'static str>)>> = const { Cell::new(None) };
}

/// Recolour the open Settings page in place after a theme, light or dark, accent or
/// text size change. (The page is a subview of the main window, which restyles it too;
/// this is for what a colour map cannot reach.)
pub(crate) fn restyle(_mtm: MainThreadMarker, _old: crate::theme::Palette, _old_scale: f64) {
    crate::themestore::refresh();
    CURRENT.with(|c| {
        let Some(c) = c.borrow().clone() else { return };
        c.restyle_nav();
        // The Home list's icons are tinted when built.
        if matches!(&*c.ivars().view.borrow(), View::Section(Section::Home)) {
            c.render();
        }
        crate::gallery::refresh_all();
    });
}

/// Open Settings in the main window, on `pane` and flashing `row` when given.
pub fn show(_mtm: MainThreadMarker, pane: Option<Pane>, row: Option<&'static str>) {
    PENDING.with(|p| p.set(Some((pane, row))));
    crate::with_app(|d| {
        if *d.ivars().route.borrow() == crate::ui::Route::Settings {
            enter(d);
        } else {
            d.navigate(crate::ui::Route::Settings);
        }
    });
}

/// Open Settings on a section that has no pane of rows (Home, Lock in).
pub(crate) fn show_section(mtm: MainThreadMarker, sec: Section) {
    PENDING_SECTION.with(|p| p.set(Some(sec)));
    show(mtm, None, None);
}

/// `settings:Privacy` test step: open Settings on a section by its name.
#[cfg(feature = "test-hooks")]
pub(crate) fn test_section(mtm: MainThreadMarker, name: &str) {
    if let Some((sec, _)) = SECTIONS.iter().find(|(_, n)| *n == name) {
        show_section(mtm, *sec);
    }
}

/// Right-click on a category row of Settings > Home.
pub(crate) fn home_menu(name: &str, act: Option<crate::home::Mark>) {
    match act {
        None => home_card::remove_named(name),
        Some(mark) => {
            let mut l = crate::home::Lists::load();
            l.apply(name, mark);
            l.save();
            rerender_home();
        }
    }
}

/// The Home section is built again after a change made outside the card, keeping its scroll.
pub(crate) fn rerender_home() {
    let Some(c) = CURRENT.with(|c| c.borrow().clone()) else {
        return;
    };
    if !matches!(&*c.ivars().view.borrow(), View::Section(Section::Home)) {
        return;
    }
    let y = c
        .ivars()
        .scroll
        .get()
        .map(|s| s.contentView().bounds().origin.y);
    c.render();
    if let (Some(y), Some(s)) = (y, c.ivars().scroll.get()) {
        s.contentView().scrollToPoint(NSPoint::new(0.0, y));
        s.reflectScrolledClipView(&s.contentView());
    }
}

/// A lock began or ended: the Lock in section shows the other card.
pub(crate) fn lock_changed() {
    let Some(c) = CURRENT.with(|c| c.borrow().clone()) else {
        return;
    };
    if matches!(&*c.ivars().view.borrow(), View::Section(Section::Lock)) {
        c.render();
    }
}

/// The list of profiles changed: the Profiles section shows it again.
pub(crate) fn profiles_changed() {
    let Some(c) = CURRENT.with(|c| c.borrow().clone()) else {
        return;
    };
    if matches!(&*c.ivars().view.borrow(), View::Section(Section::Profiles)) {
        c.render();
    }
}

/// The page opens (called by the router): built fresh, so nothing is kept from the last time.
pub(crate) fn enter(d: &crate::ui::Delegate) {
    let mtm = d.mtm();
    let root = d.views().root.clone();
    let ctl = CURRENT.with(|c| {
        c.borrow_mut()
            .get_or_insert_with(|| Controller::new(mtm))
            .clone()
    });
    let fresh = ctl
        .ivars()
        .host
        .get()
        .is_some_and(|h| unsafe { h.superview() }.is_none());
    if let (Some(h), true) = (ctl.ivars().host.get(), fresh) {
        root.addSubview(h);
    }
    d.relayout();
    let (pane, row) = PENDING.with(Cell::take).unwrap_or((None, None));
    if let Some(sec) = PENDING_SECTION.with(Cell::take) {
        ctl.clear_search();
        ctl.open_section(sec, None);
        return;
    }
    match pane {
        Some(p) => ctl.open(p, row),
        None if fresh => ctl.open_section(Section::Home, None),
        None => {}
    }
}

/// The page is left: its views, tile pictures and key monitor go.
pub(crate) fn leave() {
    let Some(c) = CURRENT.with(|c| c.borrow_mut().take()) else {
        return;
    };
    c.stop_capture();
    if let Some(h) = c.ivars().host.get() {
        h.removeFromSuperview();
    }
}

/// A profile switch: close the page and forget every card built for the old profile.
pub(crate) fn reset() {
    leave();
    home_card::reset();
    PENDING_SECTION.set(None);
    PENDING.set(None);
}

/// Place the page in the main window's content area (called by `relayout`).
pub(crate) fn layout(x: f64, w: f64, h: f64) {
    let Some(c) = CURRENT.with(|c| c.borrow().clone()) else {
        return;
    };
    c.layout(x, w, h);
}

/// Put the cursor in the page's search field (hidden-window tests).
#[cfg(any(debug_assertions, feature = "test-hooks"))]
pub(crate) fn focus_search_field(w: &NSWindow) {
    if let Some(c) = CURRENT.with(|c| c.borrow().clone())
        && let Some(f) = c.ivars().field.get()
    {
        w.makeFirstResponder(Some(f));
    }
}

/// Opens at a section or search from `MICA_TEST_SETTINGS=section` for hidden screenshot runs.
#[cfg(any(debug_assertions, feature = "test-hooks"))]
pub fn test_open(mtm: MainThreadMarker) {
    let Ok(v) = std::env::var("MICA_TEST_SETTINGS") else {
        return;
    };
    let section = SECTIONS
        .iter()
        .find(|(_, t)| t.eq_ignore_ascii_case(&v))
        .map(|(s, _)| *s);
    let pane = section.and_then(|s| s.panes().first().copied());
    match section {
        Some(sec) if pane.is_none() => show_section(mtm, sec),
        _ => show(mtm, pane.or(Some(Pane::Appearance)), None),
    }
    // `MICA_TEST_HOME_ACT`: steps on the Home card (see home_card::test_script).
    if let Ok(spec) = std::env::var("MICA_TEST_HOME_ACT")
        && let Some(c) = CURRENT.with(|c| c.borrow().clone())
        && let Some(doc) = c.ivars().scroll.get().and_then(|s| s.documentView())
        && let Some(card) = doc
            .subviews()
            .iter()
            .find_map(|v| v.downcast::<home_card::Card>().ok())
    {
        home_card::test_script(card, spec);
    }
    // `MICA_TEST_SETTINGS_END=1`: scroll to the end of the section after 5 s.
    if std::env::var_os("MICA_TEST_SETTINGS_END").is_some() {
        crate::runtime().spawn(async {
            tokio::time::sleep(std::time::Duration::from_secs(5)).await;
            crate::on_main(|_| {
                if let Some(c) = CURRENT.with(|c| c.borrow().clone())
                    && let Some(sc) = c.ivars().scroll.get()
                    && let Some(doc) = sc.documentView()
                {
                    let y = (doc.frame().size.height - sc.frame().size.height).max(0.0);
                    sc.contentView().scrollToPoint(NSPoint::new(0.0, y));
                    sc.reflectScrolledClipView(&sc.contentView());
                }
            });
        });
    }
    // `MICA_TEST_SHOT=path`: after 6 s, write the main window's picture there (a window under
    // the wallpaper cannot be photographed by screencapture).
    if let Ok(path) = std::env::var("MICA_TEST_SHOT") {
        crate::runtime().spawn(async move {
            tokio::time::sleep(std::time::Duration::from_secs(6)).await;
            crate::on_main(move |d| {
                let Some(view) = NSApplication::sharedApplication(d.mtm())
                    .windows()
                    .firstObject()
                    .and_then(|w| w.contentView())
                else {
                    return;
                };
                let bounds = view.bounds();
                let Some(rep) = view.bitmapImageRepForCachingDisplayInRect(bounds) else {
                    return;
                };
                view.cacheDisplayInRect_toBitmapImageRep(bounds, &rep);
                // SAFETY: plain PNG encoding of a bitmap made above.
                if let Some(png) = unsafe {
                    rep.representationUsingType_properties(
                        NSBitmapImageFileType::PNG,
                        &NSDictionary::new(),
                    )
                } {
                    let _ = std::fs::write(&path, png.to_vec());
                }
            });
        });
    }
    // `MICA_TEST_SETTINGS_LEAVE=seconds`: go back to Home after that long (memory checks).
    if let Some(n) = std::env::var("MICA_TEST_SETTINGS_LEAVE")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
    {
        crate::runtime().spawn(async move {
            tokio::time::sleep(std::time::Duration::from_secs(n)).await;
            crate::on_main(|d| d.navigate(crate::ui::Route::Home));
        });
    }
    if section.is_none()
        && let Some(c) = CURRENT.with(|c| c.borrow().clone())
    {
        if let Some(f) = c.ivars().field.get() {
            f.setStringValue(&NSString::from_str(&v));
        }
        *c.ivars().view.borrow_mut() = View::Search(v);
        c.restyle_nav();
        c.render();
    }
}

fn pane_icon(p: Pane) -> &'static str {
    match p {
        Pane::General => icons::SETTINGS,
        Pane::Playback => r#"<path d="M8 5l11 7-11 7z"/>"#,
        Pane::Downloads => icons::DOWNLOADS,
        Pane::Addons => {
            r#"<rect x="4" y="4" width="7" height="7" rx="1"/><rect x="13" y="4" width="7" height="7" rx="1"/><rect x="4" y="13" width="7" height="7" rx="1"/><path d="M16.5 13v7M13 16.5h7"/>"#
        }
        Pane::Privacy => {
            r#"<rect x="5" y="11" width="14" height="9" rx="2"/><path d="M8 11V8a4 4 0 018 0v3"/>"#
        }
        Pane::Appearance => r#"<circle cx="12" cy="12" r="8"/><path d="M12 4v16"/>"#,
        Pane::Shortcuts => {
            r#"<rect x="3" y="7" width="18" height="11" rx="2"/><path d="M7 11h.01M11 11h.01M15 11h.01M8 15h8"/>"#
        }
        Pane::Advanced => icons::CUSTOMIZE,
    }
}

/// The key combination of a key press as `cmd+shift+k`; `None` for a bare modifier.
fn keys_of(ev: &NSEvent) -> Option<String> {
    let f = ev.modifierFlags();
    let mut parts: Vec<String> = Vec::new();
    for (flag, name) in [
        (NSEventModifierFlags::Command, "cmd"),
        (NSEventModifierFlags::Shift, "shift"),
        (NSEventModifierFlags::Option, "alt"),
        (NSEventModifierFlags::Control, "ctrl"),
    ] {
        if f.contains(flag) {
            parts.push(name.to_owned());
        }
    }
    let key = match ev.keyCode() {
        49 => "space".to_owned(),
        123 => "left".to_owned(),
        124 => "right".to_owned(),
        125 => "down".to_owned(),
        126 => "up".to_owned(),
        _ => ev.charactersIgnoringModifiers()?.to_string().to_lowercase(),
    };
    if key.is_empty() || key.chars().any(char::is_control) {
        return None;
    }
    parts.push(key);
    Some(parts.join("+"))
}

/// `key+key` as the Mac shows it: ⌘⇧K.
pub(crate) fn pretty_keys(k: &str) -> String {
    k.split('+')
        .map(|p| match p {
            "cmd" => "⌘".into(),
            "shift" => "⇧".into(),
            "alt" => "⌥".into(),
            "ctrl" => "⌃".into(),
            "space" => "Space".into(),
            "left" => "←".into(),
            "right" => "→".into(),
            k => k.to_uppercase(),
        })
        .collect()
}

impl Controller {
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(Ivars {
            host: OnceCell::new(),
            last: Cell::new(Section::Home),
            heading: OnceCell::new(),
            pills: RefCell::new(Vec::new()),
            bar: OnceCell::new(),
            view: RefCell::new(View::Section(Section::Home)),
            flash: RefCell::new(None),
            field: OnceCell::new(),
            scroll: OnceCell::new(),
            rows: RefCell::new(HashMap::new()),
            labels: RefCell::new(HashMap::new()),
            matches: RefCell::new(Vec::new()),
            capturing: Cell::new(None),
            key_monitor: RefCell::new(None),
            key_message: RefCell::new(String::new()),
        });
        let this: Retained<Self> = unsafe { msg_send![super(this), init] };
        this.build(mtm);
        this
    }

    /// The page: the glass search bar, the heading, one line of pills and the scrolling
    /// panels. Nothing here is a window; it lives in the main window's content area.
    fn build(&self, mtm: MainThreadMarker) {
        let p = pal();
        let host = flip(mtm, None, 0.0);
        let me: Option<&AnyObject> = Some(self.as_ref());
        let bar = crate::ui::searchbar::build(mtm, me, None, "Search settings");
        // SAFETY: the controller outlives the field (both are freed together).
        unsafe { bar.field.setDelegate(Some(ProtocolObject::from_ref(self))) };
        host.addSubview(&bar.root);
        let heading = label(mtm, "Settings", 34.0, true, p.ink);
        heading.setAccessibilityRole(Some(unsafe { NSAccessibilityStaticTextRole }));
        host.addSubview(&heading);
        let mut pills = Vec::new();
        for (i, (_, title)) in SECTIONS.iter().enumerate() {
            let b = crate::ui::text_button(mtm, title, me, sel!(sectionClicked:));
            b.setTag(i as isize);
            b.setWantsLayer(true);
            if let Some(l) = b.layer() {
                l.setCornerRadius(17.0);
            }
            b.setAccessibilityLabel(Some(&NSString::from_str(title)));
            b.setAccessibilityRole(Some(unsafe { NSAccessibilityRadioButtonRole }));
            host.addSubview(&b);
            pills.push(b);
        }
        *self.ivars().pills.borrow_mut() = pills;
        let scroll = NSScrollView::new(mtm);
        scroll.setHasVerticalScroller(true);
        scroll.setDrawsBackground(false);
        scroll.contentView().setDrawsBackground(false);
        scroll.setScrollerStyle(NSScrollerStyle::Overlay);
        scroll.setAccessibilityLabel(Some(ns_string!("Settings")));
        host.addSubview(&scroll);
        let _ = self.ivars().field.set(bar.field.clone());
        let _ = self.ivars().bar.set(bar);
        let _ = self.ivars().heading.set(heading);
        let _ = self.ivars().scroll.set(scroll);
        let _ = self.ivars().host.set(host);
        self.restyle_nav();
    }

    fn layout(&self, x: f64, w: f64, h: f64) {
        let (Some(host), Some(bar), Some(head), Some(scroll)) = (
            self.ivars().host.get(),
            self.ivars().bar.get(),
            self.ivars().heading.get(),
            self.ivars().scroll.get(),
        ) else {
            return;
        };
        let old = scroll.frame().size.width;
        host.setFrame(rect(x, 0.0, w, h));
        bar.place(0.0, w);
        head.setFrame(rect(PAD, HEAD_Y, w - 2.0 * PAD, 44.0));
        let mut px = PAD;
        for (b, (sec, _)) in self.ivars().pills.borrow().iter().zip(SECTIONS) {
            b.setHidden(!sec.has_rows());
            if !sec.has_rows() {
                continue;
            }
            let bw = b.attributedTitle().size().width.ceil() + 34.0;
            b.setFrame(rect(px, PILL_Y, bw, 34.0));
            px += bw + 8.0;
        }
        scroll.setFrame(rect(0.0, BODY_Y, w, (h - BODY_Y).max(100.0)));
        if (old - w).abs() > 0.5 {
            self.render();
        }
    }

    /// The selected pill is filled with the text colour; the others are a faint wash.
    fn restyle_nav(&self) {
        let p = pal();
        let sel = match &*self.ivars().view.borrow() {
            View::Section(s) => SECTIONS.iter().position(|(x, _)| x == s),
            View::Search(_) => None,
        };
        for (i, b) in self.ivars().pills.borrow().iter().enumerate() {
            let on = Some(i) == sel;
            if let Some(l) = b.layer() {
                l.setBackgroundColor(Some(
                    &if on {
                        color(p.ink)
                    } else {
                        color_a(p.ink, 0.10)
                    }
                    .CGColor(),
                ));
            }
            b.setAttributedTitle(&crate::ui::attributed(
                SECTIONS[i].1,
                14.0,
                on,
                if on { p.bg } else { p.ink },
            ));
            // SAFETY: a plain string value.
            unsafe {
                b.setAccessibilityValue(Some(&NSString::from_str(if on { "selected" } else { "" })))
            };
        }
    }

    fn clear_search(&self) {
        if let Some(b) = self.ivars().bar.get() {
            b.field.setStringValue(ns_string!(""));
            b.set_clear_visible(false);
        }
        // (the borrow ends before the write: holding it across it panicked on Enter)
        let searching = matches!(&*self.ivars().view.borrow(), View::Search(_));
        if searching {
            let back = self.ivars().last.get();
            *self.ivars().view.borrow_mut() = View::Section(back);
        }
    }

    fn open_section(&self, s: Section, row: Option<&'static str>) {
        *self.ivars().view.borrow_mut() = View::Section(s);
        self.ivars().last.set(s);
        *self.ivars().flash.borrow_mut() = row;
        self.restyle_nav();
        self.render();
        if let (Some(id), Some(scroll)) = (row, self.ivars().scroll.get())
            && let Some(v) = self.ivars().rows.borrow().get(id)
        {
            let r = v.convertRect_toView(v.bounds(), scroll.documentView().as_deref());
            scroll
                .contentView()
                .scrollToPoint(NSPoint::new(0.0, (r.origin.y - 80.0).max(0.0)));
            scroll.reflectScrolledClipView(&scroll.contentView());
            if crate::launch::reduce_motion_enabled() {
                self.ivars().flash.borrow_mut().take();
            } else {
                if let Some(l) = v.layer() {
                    l.setBackgroundColor(Some(&color_a(pal().acc, 0.35).CGColor()));
                }
                unsafe { self.performSelector_withObject_afterDelay(sel!(endFlash:), None, 0.8) };
            }
        }
    }

    fn open(&self, pane: Pane, row: Option<&'static str>) {
        self.clear_search();
        self.open_section(Section::of(pane), row);
    }

    /// Rebuild the content under the pills at the current width, fading it in.
    fn render(&self) {
        let Some(scroll) = self.ivars().scroll.get() else {
            return;
        };
        let mtm = self.mtm();
        let p = pal();
        let w = scroll.frame().size.width;
        if w < 10.0 {
            return;
        }
        let cw = (w - 2.0 * PAD).clamp(300.0, 1280.0);
        let x0 = PAD;
        self.ivars().rows.borrow_mut().clear();
        self.ivars().labels.borrow_mut().clear();
        let doc = flip(mtm, None, 0.0);
        let mut y = 4.0;
        let view = match &*self.ivars().view.borrow() {
            View::Section(s) => View::Section(*s),
            View::Search(q) => View::Search(q.clone()),
        };
        match view {
            View::Section(sec) => {
                y = self.section(mtm, &doc, sec, x0, y, cw);
            }
            View::Search(q) => {
                let found: Vec<_> = spec::search(&q).into_iter().filter(|s| shown(s)).collect();
                *self.ivars().matches.borrow_mut() = found.clone();
                if found.is_empty() {
                    let l = label(
                        mtm,
                        &format!("No settings match “{}”", q.trim()),
                        14.0,
                        false,
                        p.mute,
                    );
                    l.setFrame(rect(x0, y, cw, 20.0));
                    doc.addSubview(&l);
                    y += 40.0;
                }
                // The real control of each result, in two columns where there is room.
                let cols = if cw >= 960.0 { 2 } else { 1 };
                let colw = (cw - COL_GAP * (cols as f64 - 1.0)) / cols as f64;
                let mut ys = vec![y; cols];
                for s in &found {
                    let c = (0..cols)
                        .min_by(|a, b| ys[*a].total_cmp(&ys[*b]))
                        .unwrap_or(0);
                    let x = x0 + c as f64 * (colw + COL_GAP);
                    ys[c] = self.card(mtm, &doc, &[*s], x, ys[c], colw) - 12.0;
                }
                y = ys.into_iter().fold(y, f64::max);
            }
        }
        doc.setFrame(rect(
            0.0,
            0.0,
            w,
            (y + 40.0).max(scroll.frame().size.height),
        ));
        doc.setWantsLayer(true);
        scroll.setDocumentView(Some(&doc));
        if let (Some(l), false) = (doc.layer(), crate::launch::reduce_motion_enabled()) {
            crate::ui::motion::animate(&l, "opacity", 0.0, 1.0, crate::ui::motion::CHANGE_SECS);
        }
    }

    /// The panels of one section: Look has its own card, Shortcuts its list, the rest
    /// are the panes' rows in glass panels, in two columns where there is room.
    fn section(
        &self,
        mtm: MainThreadMarker,
        doc: &FlipView,
        sec: Section,
        x0: f64,
        mut y: f64,
        cw: f64,
    ) -> f64 {
        if sec == Section::Shortcuts {
            return self.shortcuts(mtm, doc, x0, y + 6.0, cw);
        }
        if sec == Section::Home {
            let w = cw.min(720.0);
            let (card, h) = home_card::Card::build(mtm, w);
            card.setFrame(rect(x0, y, w, h));
            doc.addSubview(&card);
            return y + h + 28.0;
        }
        if sec == Section::Lock {
            let w = cw.min(720.0);
            let (card, h) = lock_card::Card::build(mtm, w);
            card.setFrame(rect(x0, y, w, h));
            doc.addSubview(&card);
            return y + h + 28.0;
        }
        if sec == Section::Profiles {
            let w = cw.min(720.0);
            let (card, h) = profiles_card::build(mtm, w);
            card.setFrame(rect(x0, y, w, h));
            doc.addSubview(&card);
            return y + h + 28.0;
        }
        if sec == Section::Look {
            let (card, h) = look_card::Card::build(mtm, cw);
            card.setFrame(rect(x0, y, cw, h));
            doc.addSubview(&card);
            y += h + 28.0;
            let t = label(mtm, "Themes", 16.0, true, pal().ink);
            t.setFrame(rect(x0, y, cw, 24.0));
            doc.addSubview(&t);
            let more =
                crate::ui::text_button(mtm, "Browse themes…", Some(self), sel!(browseThemes:));
            more.setAttributedTitle(&crate::ui::attributed(
                "Browse themes…",
                13.0,
                true,
                pal().ink,
            ));
            more.setFrame(rect(x0 + cw - 130.0, y, 130.0, 24.0));
            more.setAccessibilityLabel(Some(ns_string!("Browse online themes")));
            doc.addSubview(&more);
            y += 34.0;
            let g = crate::gallery::build(mtm, cw, 420.0);
            g.setFrame(rect(x0, y, cw, 420.0));
            doc.addSubview(&g);
            self.ivars().rows.borrow_mut().insert("themes", g);
            y += 444.0;
        }
        let cols = if cw >= 960.0 { 2 } else { 1 };
        let colw = (cw - COL_GAP * (cols as f64 - 1.0)) / cols as f64;
        // One pane with plenty of rows fills both columns: its rows are split in two panels.
        if let ([pane], 2) = (sec.panes(), cols) {
            let rows: Vec<_> = spec::in_pane(*pane).filter(|s| shown(s)).collect();
            if rows.len() >= 4 {
                self.pane_heading(mtm, doc, *pane, x0, y);
                let half = rows.len().div_ceil(2);
                let a = self.card(mtm, doc, &rows[..half], x0, y + 34.0, colw);
                let b = self.card(mtm, doc, &rows[half..], x0 + colw + COL_GAP, y + 34.0, colw);
                return self.caption_example(mtm, doc, sec, x0, a.max(b), cw);
            }
        }
        let mut ys = vec![y; cols];
        for pane in sec.panes() {
            // The shortest column takes the next panel.
            let c = (0..cols)
                .min_by(|a, b| ys[*a].total_cmp(&ys[*b]))
                .unwrap_or(0);
            let x = x0 + c as f64 * (colw + COL_GAP);
            ys[c] += self.pane_panel(mtm, doc, *pane, x, ys[c], colw);
        }
        let end = ys.into_iter().fold(y, f64::max);
        self.caption_example(mtm, doc, sec, x0, end, cw)
    }

    /// Settings > Playback shows what the caption choices look like; returns the new end.
    fn caption_example(
        &self,
        mtm: MainThreadMarker,
        doc: &FlipView,
        sec: Section,
        x: f64,
        y: f64,
        cw: f64,
    ) -> f64 {
        if sec != Section::Playback {
            return y;
        }
        let w = cw.min(720.0);
        let ex = crate::captions::example(mtm, w, (w * 9.0 / 16.0 * 0.62).round());
        let h = ex.frame().size.height;
        ex.setFrame(rect(x, y + 24.0, w, h));
        doc.addSubview(&ex);
        y + 24.0 + h
    }

    fn pane_heading(&self, mtm: MainThreadMarker, doc: &FlipView, pane: Pane, x: f64, y: f64) {
        let p = pal();
        let ic = icons::view(mtm, pane_icon(pane), 18.0, &color(p.ink).CGColor());
        ic.setFrameOrigin(NSPoint::new(x + 2.0, y + 4.0));
        doc.addSubview(&ic);
        let t = label(mtm, pane.title(), 16.0, true, p.ink);
        t.setFrame(rect(x + 30.0, y, 300.0, 24.0));
        doc.addSubview(&t);
    }

    /// A pane's heading and its glass panel of rows; returns the height used.
    fn pane_panel(
        &self,
        mtm: MainThreadMarker,
        doc: &FlipView,
        pane: Pane,
        x: f64,
        y: f64,
        w: f64,
    ) -> f64 {
        self.pane_heading(mtm, doc, pane, x, y);
        let rows: Vec<_> = spec::in_pane(pane).filter(|s| shown(s)).collect();
        self.card(mtm, doc, &rows, x, y + 34.0, w) - y
    }

    /// One glass panel of setting rows, with the same space above the first row as below
    /// the last; returns the next y.
    fn card(
        &self,
        mtm: MainThreadMarker,
        doc: &FlipView,
        rows: &[&'static SettingSpec],
        x: f64,
        y: f64,
        w: f64,
    ) -> f64 {
        const PAD_Y: f64 = 8.0;
        let p = pal();
        let card = flip(mtm, None, 0.0);
        crate::ui::searchbar::glass_layer(&card, 22.0);
        let mut yy = PAD_Y;
        for (i, s) in rows.iter().enumerate() {
            let r = flip(mtm, None, 0.0);
            let h = self.row(mtm, &r, s, w);
            r.setFrame(rect(0.0, yy, w, h));
            if i > 0 {
                let sep = flip(mtm, Some(p.line), 0.0);
                sep.setFrame(rect(16.0, 0.0, w - 32.0, 1.0));
                r.addSubview(&sep);
            }
            card.addSubview(&r);
            self.ivars().rows.borrow_mut().insert(s.id, r);
            yy += h;
        }
        card.setFrame(rect(x, y, w, yy + PAD_Y));
        doc.addSubview(&card);
        y + yy + PAD_Y + 24.0
    }

    /// One setting: title, the full description (it wraps, nothing is cut) and its control,
    /// centred. Returns the row's height.
    fn row(&self, mtm: MainThreadMarker, r: &FlipView, s: &'static SettingSpec, w: f64) -> f64 {
        let p = pal();
        let later = s.availability != Availability::Now;
        let ctl_w = match s.control {
            Control::Choice(_) => 190.0,
            Control::Stepper { .. } => 96.0,
            Control::Button(t) if t.len() > 12 => 168.0,
            Control::Button(_) => 96.0,
            _ => 52.0,
        };
        let text_w = w - ctl_w - 48.0;
        let t = label(mtm, s.title, 14.0, true, p.ink);
        let tx = 16.0;
        t.setFrame(rect(tx, 14.0, text_w - (tx - 16.0), 20.0));
        let desc = match s.availability.note() {
            Some(n) => format!("{} {n}.", s.description),
            None if s.id == "sync_now" => {
                format!("{} {}", crate::ytsync::status_line(), s.description)
            }
            None if s.id == "clear_cache" => format!("Cache: {}. {}", cache_size(), s.description),
            None => s.description.to_owned(),
        };
        let d = wrapping(mtm, &desc, 12.0, false, p.mute, 0);
        let dh = crate::ui::text_height(&d, text_w).ceil();
        d.setFrame(rect(16.0, 38.0, text_w, dh));
        let h = (52.0 + dh).max(ROW_H);
        let cy = h / 2.0;
        r.addSubview(&t);
        r.addSubview(&d);
        let cx = w - 16.0 - ctl_w;
        let me: Option<&AnyObject> = Some(self.as_ref());
        let id = NSString::from_str(s.id);
        let key = s.key;
        let cur = key.and_then(|k| crate::state::settings().get_raw(k));
        let ctl: Retained<NSControl> = match s.control {
            Control::Toggle => {
                let sw = NSSwitch::new(mtm);
                sw.setFrame(rect(cx + ctl_w - 38.0, cy - 11.0, 38.0, 22.0));
                contrast_switch(&sw);
                sw.setState(if cur.and_then(|v| v.as_bool()) == Some(true) {
                    NSControlStateValueOn
                } else {
                    NSControlStateValueOff
                });
                unsafe { sw.setTarget(me) };
                unsafe { sw.setAction(Some(sel!(controlChanged:))) };
                Retained::into_super(sw)
            }
            Control::Choice(opts) => {
                let pop = NSPopUpButton::initWithFrame_pullsDown(
                    NSPopUpButton::alloc(mtm),
                    rect(cx, cy - 13.0, ctl_w, 26.0),
                    false,
                );
                let sel_val = cur
                    .as_ref()
                    .and_then(|v| v.as_str())
                    .unwrap_or_default()
                    .to_owned();
                for (j, (v, l)) in opts.iter().enumerate() {
                    pop.addItemWithTitle(&NSString::from_str(l));
                    if *v == sel_val {
                        pop.selectItemAtIndex(j as isize);
                    }
                }
                unsafe { pop.setTarget(me) };
                unsafe { pop.setAction(Some(sel!(controlChanged:))) };
                Retained::into_super(Retained::into_super(pop))
            }
            Control::Stepper { min, max } => {
                let st = NSStepper::new(mtm);
                st.setFrame(rect(cx + ctl_w - 19.0, cy - 14.0, 19.0, 28.0));
                st.setMinValue(min as f64);
                st.setMaxValue(max as f64);
                let n = cur.and_then(|v| v.as_u64()).unwrap_or(min as u64);
                st.setIntegerValue(n as isize);
                unsafe { st.setTarget(me) };
                unsafe { st.setAction(Some(sel!(controlChanged:))) };
                let l = label(mtm, &n.to_string(), 14.0, false, p.ink);
                l.setAlignment(NSTextAlignment::Right);
                l.setFrame(rect(cx, cy - 9.0, ctl_w - 28.0, 18.0));
                r.addSubview(&l);
                self.ivars().labels.borrow_mut().insert(s.id, l);
                Retained::into_super(st)
            }
            Control::Button(title) => {
                let b = pill_button(mtm, title, me, sel!(buttonClicked:), false);
                b.setFrame(rect(cx, cy - 17.0, ctl_w, 34.0));
                Retained::into_super(b)
            }
            Control::Shortcuts | Control::Themes => return h,
        };
        ctl.setIdentifier(Some(&id));
        ctl.setAccessibilityLabel(Some(&NSString::from_str(s.title)));
        ctl.setAccessibilityHelp(Some(&NSString::from_str(s.description)));
        if later {
            ctl.setEnabled(false);
            ctl.setAlphaValue(0.6);
        }
        r.addSubview(&ctl);
        h
    }

    /// Every command with its keys, a Change button and, when changed, Reset.
    fn shortcuts(&self, mtm: MainThreadMarker, doc: &FlipView, x: f64, y: f64, w: f64) -> f64 {
        const ROW: f64 = 44.0;
        let p = pal();
        let keymap = crate::state::keymap();
        let me: Option<&AnyObject> = Some(self.as_ref());
        let msg = self.ivars().key_message.borrow().clone();
        let msg = if msg.is_empty() {
            "Click Change, then press the new keys. A combination another command uses is refused."
                .to_owned()
        } else {
            msg
        };
        let note = wrapping(mtm, &msg, 12.0, false, p.mute, 0);
        let nh = crate::ui::text_height(&note, w - 130.0).ceil().max(16.0);
        note.setFrame(rect(x, y + 8.0, w - 130.0, nh));
        doc.addSubview(&note);
        let all = pill_button(mtm, "Reset all", me, sel!(resetAllKeys:), false);
        all.setFrame(rect(x + w - 110.0, y, 110.0, 32.0));
        doc.addSubview(&all);
        let y = y + nh.max(32.0) + 20.0;
        // Commands that do nothing yet are not listed (their keys stay stored).
        let list: Vec<(usize, &mica_core::commands::Command)> = COMMANDS
            .iter()
            .enumerate()
            .filter(|(_, c)| crate::menus::is_implemented(c.id))
            .collect();
        let card = flip(mtm, None, 0.0);
        crate::ui::searchbar::glass_layer(&card, 22.0);
        card.setFrame(rect(x, y, w, list.len() as f64 * ROW + 16.0));
        for (n, (i, c)) in list.iter().copied().enumerate() {
            let top = 8.0 + n as f64 * ROW;
            let strip = flip(mtm, None, 8.0);
            strip.setFrame(rect(0.0, top, w, ROW));
            card.addSubview(&strip);
            self.ivars().rows.borrow_mut().insert(c.id, strip);
            let t = label(mtm, c.title, 14.0, false, p.ink);
            t.setFrame(rect(16.0, top + 13.0, w * 0.34, 18.0));
            let waiting = self.ivars().capturing.get() == Some(i);
            let keys = if waiting {
                "Press keys…".to_owned()
            } else {
                let k: Vec<_> = keymap.keys(c).iter().map(|k| pretty_keys(k)).collect();
                if k.is_empty() {
                    "None".to_owned()
                } else {
                    k.join("   ")
                }
            };
            let k = label(mtm, &keys, 14.0, true, if waiting { p.acc } else { p.mute });
            k.setAlignment(NSTextAlignment::Right);
            k.setFrame(rect(w * 0.36, top + 13.0, w * 0.22, 18.0));
            card.addSubview(&t);
            card.addSubview(&k);
            let change = pill_button(mtm, "Change", me, sel!(rebindClicked:), false);
            change.setFrame(rect(w - 16.0 - 76.0, top + 6.0, 76.0, 32.0));
            change.setTag(i as isize);
            change.setAccessibilityLabel(Some(&NSString::from_str(&format!(
                "Change the shortcut for {}",
                c.title
            ))));
            card.addSubview(&change);
            if keymap.is_changed(c.id) {
                let reset = pill_button(mtm, "Reset", me, sel!(resetKey:), false);
                reset.setFrame(rect(w - 16.0 - 76.0 - 8.0 - 64.0, top + 6.0, 64.0, 32.0));
                reset.setTag(i as isize);
                reset.setAccessibilityLabel(Some(&NSString::from_str(&format!(
                    "Reset the shortcut for {}",
                    c.title
                ))));
                card.addSubview(&reset);
            }
        }
        doc.addSubview(&card);
        y + list.len() as f64 * ROW + 16.0 + 24.0
    }

    fn save_keys(&self, m: &mica_core::commands::Keymap, message: String) {
        crate::state::save_keymap(m);
        crate::menus::refresh(self.mtm());
        *self.ivars().key_message.borrow_mut() = message;
        self.render();
    }

    /// Wait for the next key press and bind it to command `i`.
    fn start_capture(&self, i: usize) {
        self.stop_capture();
        self.ivars().capturing.set(Some(i));
        *self.ivars().key_message.borrow_mut() =
            "Press the new keys, or Escape to cancel.".to_owned();
        let block = block2::RcBlock::new(|e: std::ptr::NonNull<NSEvent>| -> *mut NSEvent {
            // SAFETY: AppKit passes a valid event for the monitor's duration.
            let ev = unsafe { e.as_ref() };
            let taken =
                guard(|| CURRENT.with(|c| c.borrow().as_ref().is_some_and(|ctl| ctl.captured(ev))));
            if taken {
                std::ptr::null_mut()
            } else {
                e.as_ptr()
            }
        });
        // SAFETY: the handler returns the event or null, both allowed.
        let m = unsafe {
            NSEvent::addLocalMonitorForEventsMatchingMask_handler(NSEventMask::KeyDown, &block)
        };
        *self.ivars().key_monitor.borrow_mut() = m;
        self.render();
    }

    fn stop_capture(&self) {
        self.ivars().capturing.set(None);
        if let Some(m) = self.ivars().key_monitor.borrow_mut().take() {
            // SAFETY: `m` came from addLocalMonitor and is removed once.
            unsafe { NSEvent::removeMonitor(&m) };
        }
    }

    /// A key went down while a shortcut waits for keys; true if it was used.
    fn captured(&self, ev: &NSEvent) -> bool {
        let Some(i) = self.ivars().capturing.get() else {
            return false;
        };
        if ev.keyCode() == 53 {
            self.stop_capture();
            *self.ivars().key_message.borrow_mut() = String::new();
            self.render();
            return true;
        }
        let Some(keys) = keys_of(ev) else {
            return true;
        };
        let mut m = crate::state::keymap();
        let message = match m.rebind(COMMANDS[i].id, &keys) {
            Ok(()) => format!("{} is now {}.", COMMANDS[i].title, pretty_keys(&keys)),
            Err(e) => format!("{}: {e}. Pick another.", pretty_keys(&keys)),
        };
        self.stop_capture();
        self.save_keys(&m, message);
        true
    }

    /// A control changed: write it, apply what has to be applied by hand.
    fn apply(&self, c: &NSControl) {
        let Some(s) = c.identifier().and_then(|i| spec::find(&i.to_string())) else {
            return;
        };
        let Some(key) = s.key else { return };
        let value = match s.control {
            Control::Toggle => c
                .downcast_ref::<NSSwitch>()
                .map(|b| Value::Bool(b.state() == NSControlStateValueOn)),
            Control::Choice(opts) => c
                .downcast_ref::<NSPopUpButton>()
                .and_then(|p| opts.get(p.indexOfSelectedItem() as usize))
                .map(|(v, _)| Value::from(*v)),
            Control::Stepper { .. } => Some(Value::from(c.integerValue().max(0) as u64)),
            _ => None,
        };
        let Some(value) = value else { return };
        if key == "sync_youtube" {
            crate::ytsync::switch_changed(value.as_bool() == Some(true));
            self.render();
            return;
        }
        if !write_setting(key, &value) {
            return;
        }
        if key.starts_with("caption_") {
            crate::captions::settings_changed();
        }
        if key == "spotlight_history" {
            crate::spotlight::replace();
        }
        if matches!(key, "layout_preset" | "daily_limit") {
            // The preset changed other rows: show their new values.
            self.render();
        }
        if let (Some(l), Some(n)) = (self.ivars().labels.borrow().get(s.id), value.as_u64()) {
            l.setStringValue(&NSString::from_str(&n.to_string()));
        }
    }

    fn press(&self, id: &str) {
        let mtm = self.mtm();
        match id {
            "replay_intro" => crate::startup::replay_intro(mtm),
            "export_everything" => export(mtm),
            "export_look" => export_look(mtm),
            "word_filters" => edit_word_filters(mtm),
            id if id.starts_with("sidebar_up_") || id.starts_with("sidebar_down_") => {
                move_sidebar(id);
            }
            "background_choose" => {
                choose_picture(mtm);
            }
            "import_look" => {
                import_look(mtm);
                crate::menus::refresh(mtm);
                self.render();
            }
            "reset_look" => {
                if confirm(
                    mtm,
                    "Reset your look?",
                    "Theme, layout, sidebar and shortcuts go back to their defaults. Your history and downloads stay.",
                ) {
                    mica_core::look::reset(&crate::state::settings());
                    crate::menus::refresh(mtm);
                    self.render();
                }
            }
            "clear_history" => {
                if confirm(
                    mtm,
                    "Clear watch history?",
                    "Everything you have watched is deleted from this Mac. This cannot be undone.",
                ) {
                    crate::state::with_store(
                        |s| s.delete_history(None),
                        |_, _| crate::spotlight::forget(),
                    );
                    crate::stats::reset();
                    crate::picstore::clear();
                    crate::macsub::clear_files();
                }
            }
            "sync_now" => {
                crate::ytsync::sync_now_manual();
                self.render();
            }
            "sync_forget" => {
                crate::ytsync::forget();
                self.render();
            }
            "clear_searches" => {
                if confirm(
                    mtm,
                    "Clear search history?",
                    "Everything you have searched for is deleted from this Mac. This cannot be undone.",
                ) {
                    crate::state::write(|s| s.clear_searches());
                }
            }
            "clear_cache" => {
                if !confirm(
                    mtm,
                    "Clear the cache?",
                    "Saved thumbnails and feeds are deleted. Your data stays.",
                ) {
                    return;
                }
                crate::state::write(|s| s.clear_http_cache());
                crate::picstore::clear();
                // The write runs on the store's thread; show the size once it has had a moment.
                unsafe {
                    self.performSelector_withObject_afterDelay(sel!(refreshCache:), None, 0.4)
                };
            }
            _ => {}
        }
    }
}

/// A list of words and phrases, one per line, in a small editor; Save keeps it. Videos
/// whose title has one are hidden the next time a list loads.
fn edit_word_filters(mtm: MainThreadMarker) {
    use mica_core::settings::WordFilters;
    let a = NSAlert::new(mtm);
    a.setMessageText(ns_string!("Hide videos by words"));
    a.setInformativeText(ns_string!(
        "One word or phrase per line. A video whose title has one of them is hidden. Capital letters don't matter; whole words only."
    ));
    a.addButtonWithTitle(ns_string!("Save"));
    a.addButtonWithTitle(ns_string!("Cancel"));
    let scroll = NSScrollView::new(mtm);
    scroll.setFrame(rect(0.0, 0.0, 320.0, 140.0));
    scroll.setHasVerticalScroller(true);
    scroll.setBorderType(NSBorderType::BezelBorder);
    let text = NSTextView::new(mtm);
    text.setFrame(rect(0.0, 0.0, 320.0, 140.0));
    text.setRichText(false);
    text.setVerticallyResizable(true);
    text.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable);
    text.setString(&NSString::from_str(
        &mica_core::words::lines(&crate::state::get::<WordFilters>()).join("\n"),
    ));
    text.setAccessibilityLabel(Some(ns_string!("Words to hide")));
    scroll.setDocumentView(Some(&text));
    a.setAccessoryView(Some(&scroll));
    a.window().setInitialFirstResponder(Some(&text));
    if a.runModal() != NSAlertFirstButtonReturn {
        return;
    }
    let list = mica_core::words::lines(&text.string().to_string()).join("\n");
    crate::state::settings().set::<WordFilters>(list);
}

/// Save the look to a file the user picks.
fn export_look(mtm: MainThreadMarker) {
    let panel = NSSavePanel::savePanel(mtm);
    panel.setNameFieldStringValue(ns_string!("My Mica look.json"));
    if run_panel(&panel) != NSModalResponseOK {
        return;
    }
    let Some(path) = panel.URL().and_then(|u| u.path()).map(|p| p.to_string()) else {
        return;
    };
    let file = mica_core::look::export(&crate::state::settings());
    let saved = serde_json::to_vec_pretty(&file)
        .ok()
        .is_some_and(|b| std::fs::write(&path, b).is_ok());
    if !saved {
        eprintln!("mica: the look could not be saved");
    }
}

/// Let the user pick a picture for the background; only a readable image is kept.
pub(super) fn choose_picture(mtm: MainThreadMarker) -> bool {
    let panel = NSOpenPanel::openPanel(mtm);
    panel.setCanChooseDirectories(false);
    panel.setAllowsMultipleSelection(false);
    #[allow(deprecated)]
    panel.setAllowedFileTypes(Some(&NSArray::from_retained_slice(
        &["png", "jpg", "jpeg", "heic", "tiff", "gif", "webp"].map(NSString::from_str),
    )));
    if run_panel(&panel) != NSModalResponseOK {
        return false;
    }
    let Some(path) = panel.URL().and_then(|u| u.path()).map(|p| p.to_string()) else {
        return false;
    };
    if !mica_core::look::is_readable_image(&path) {
        let alert = NSAlert::new(mtm);
        alert.setMessageText(ns_string!("Could not use that picture"));
        alert.setInformativeText(ns_string!(
            "Choose a PNG, JPEG, HEIC, GIF, TIFF or WebP image."
        ));
        run_alert(&alert);
        return false;
    }
    let bright = crate::background::picture_brightness(&path).unwrap_or(60);
    mica_core::surface::apply_picture(&crate::state::settings(), &path, bright);
    true
}

/// Load a look file the user picks; says so if it is not one.
fn import_look(mtm: MainThreadMarker) {
    let panel = NSOpenPanel::openPanel(mtm);
    panel.setCanChooseDirectories(false);
    panel.setAllowsMultipleSelection(false);
    if run_panel(&panel) != NSModalResponseOK {
        return;
    }
    let Some(path) = panel.URL().and_then(|u| u.path()).map(|p| p.to_string()) else {
        return;
    };
    // A look file is small; refuse anything large before reading it.
    let text = std::fs::metadata(&path)
        .ok()
        .filter(|m| m.len() <= 1_000_000)
        .and_then(|_| std::fs::read_to_string(&path).ok());
    let result = text
        .and_then(|t| serde_json::from_str(&t).ok())
        .map(|v| mica_core::look::import(&crate::state::settings(), &v));
    let (title, detail) = match result {
        Some(Ok(n)) => ("Look imported", format!("{n} settings were applied.")),
        Some(Err(e)) => ("Could not import", e.to_string()),
        None => ("Could not import", "The file could not be read.".to_owned()),
    };
    let alert = NSAlert::new(mtm);
    alert.setMessageText(&NSString::from_str(title));
    alert.setInformativeText(&NSString::from_str(&detail));
    run_alert(&alert);
}

/// Ask before deleting data, unless "Ask before clearing data" is off.
fn confirm(mtm: MainThreadMarker, title: &str, detail: &str) -> bool {
    if !crate::state::get::<mica_core::settings::ConfirmDestructive>() {
        return true;
    }
    let alert = NSAlert::new(mtm);
    alert.setMessageText(&NSString::from_str(title));
    alert.setInformativeText(&NSString::from_str(detail));
    alert.addButtonWithTitle(ns_string!("Cancel"));
    alert.addButtonWithTitle(ns_string!("Clear"));
    run_alert(&alert) == NSAlertSecondButtonReturn
}

/// "12 MB" for the HTTP cache; "0 MB" when the store cannot be read.
fn cache_size() -> String {
    let bytes = crate::state::read_now(|s| s.cache_bytes()).unwrap_or(0);
    format!("{} MB", (bytes + 500_000) / 1_000_000)
}

pub(crate) fn export(mtm: MainThreadMarker) {
    let panel = NSSavePanel::savePanel(mtm);
    panel.setNameFieldStringValue(ns_string!("Mica export.json"));
    if run_panel(&panel) != NSModalResponseOK {
        return;
    }
    let Some(path) = panel.URL().and_then(|u| u.path()).map(|p| p.to_string()) else {
        return;
    };
    let done = crate::state::read_now(|s| s.export_v1(env!("CARGO_PKG_VERSION")))
        .and_then(|e| serde_json::to_vec_pretty(&e).ok())
        .is_some_and(|b| std::fs::write(&path, b).is_ok());
    if !done {
        eprintln!("mica: export failed");
    }
}

/// "Move up" / "Move down" on a sidebar row: `sidebar_up_<key>` or `sidebar_down_<key>`.
fn move_sidebar(id: &str) {
    use mica_core::settings::SidebarOrder;
    let (delta, key) = match id.strip_prefix("sidebar_up_") {
        Some(k) => (-1, k),
        None => (1, id.trim_start_matches("sidebar_down_")),
    };
    let Some(name) = crate::ui::sidebar_name(key) else {
        return;
    };
    let s = crate::state::settings();
    let order = mica_core::sidebar::moved(
        &s.get::<SidebarOrder>(),
        name,
        delta,
        crate::ui::sidebar_pinned,
    );
    s.set::<SidebarOrder>(order);
}
