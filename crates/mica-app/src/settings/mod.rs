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
use crate::theme::{color, color_a, pal, tokens};
use crate::ui::{FlipView, flip, label, pill_button, rect, wrapping};

mod look_card;

const NAV_W: f64 = 220.0;
const ROW_H: f64 = 64.0;

/// The `sparkles` mark that flags a key setting or a tab that holds one.
fn key_mark(mtm: MainThreadMarker, x: f64, y: f64, tint: u32) -> Retained<NSImageView> {
    let v = NSImageView::new(mtm);
    v.setFrame(rect(x, y, 16.0, 16.0));
    let img = NSImage::imageWithSystemSymbolName_accessibilityDescription(
        ns_string!("sparkles"),
        Some(ns_string!("Key setting")),
    );
    v.setImage(img.as_deref());
    v.setContentTintColor(Some(&color(tint)));
    v.setAccessibilityLabel(Some(ns_string!("Key setting")));
    v
}

#[derive(Clone, PartialEq)]
enum View {
    Pane(Pane),
    Search(String),
}

/// Rows a pane shows before "Show more" (plan §21).
const VISIBLE_ROWS: usize = 7;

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
    expanded: Cell<bool>,
    window: OnceCell<Retained<NSWindow>>,
    view: RefCell<View>,
    flash: RefCell<Option<&'static str>>,
    field: OnceCell<Retained<NSSearchField>>,
    scroll: OnceCell<Retained<NSScrollView>>,
    nav: RefCell<Vec<Retained<NSButton>>>,
    rows: RefCell<HashMap<&'static str, Retained<FlipView>>>,
    labels: RefCell<HashMap<&'static str, Retained<NSTextField>>>,
    matches: RefCell<Vec<&'static SettingSpec>>,
    closing: Cell<bool>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "MicaSettingsController"]
    #[ivars = Ivars]
    pub struct Controller;

    unsafe impl NSObjectProtocol for Controller {}

    unsafe impl NSWindowDelegate for Controller {
        #[unsafe(method(windowWillClose:))]
        fn will_close(&self, _n: &NSNotification) {
            guard(|| {
                self.ivars().closing.set(true);
                self.stop_capture();
                if let Some(w) = self.ivars().window.get() {
                    w.setDelegate(None);
                }
                // Freed on the next turn of the run loop, not inside its own callback.
                dispatch2::DispatchQueue::main().exec_async(|| {
                    guard(|| {
                        CURRENT.with(|c| {
                            let mut c = c.borrow_mut();
                            if c.as_ref().is_some_and(|x| x.ivars().closing.get()) {
                                *c = None;
                            }
                        })
                    })
                });
            })
        }

        #[unsafe(method(windowDidResize:))]
        fn did_resize(&self, _n: &NSNotification) {
            guard(|| self.render())
        }
    }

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
                if let (View::Search(_), Some(s)) = (&*self.ivars().view.borrow(), first) {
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
                *self.ivars().view.borrow_mut() = if q.trim().is_empty() {
                    View::Pane(Pane::General)
                } else {
                    View::Search(q)
                };
                if let Some(w) = self.ivars().window.get() {
                    w.setTitle(ns_string!("Settings"));
                }
                self.restyle_nav();
                self.render();
            })
        }
    }

    impl Controller {
        #[unsafe(method(paneClicked:))]
        fn pane_clicked(&self, sender: Option<&NSButton>) {
            guard(|| {
                let Some(p) = sender.and_then(|b| Pane::ALL.get(b.tag() as usize)) else {
                    return;
                };
                self.open(*p, None);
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

        #[unsafe(method(showMore:))]
        fn show_more(&self, _s: Option<&AnyObject>) {
            guard(|| {
                self.ivars().expanded.set(true);
                self.render();
            })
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
}

/// Open the window (or bring it forward), on `pane` and flashing `row` when given.
/// Recolour the open Settings window in place after a theme, light or dark, accent or
/// text size change (`old` and `old_scale` are the values before it).
pub(crate) fn restyle(mtm: MainThreadMarker, old: crate::theme::Palette, old_scale: f64) {
    CURRENT.with(|c| {
        let Some(c) = c.borrow().clone() else { return };
        let Some(w) = c.ivars().window.get() else {
            return;
        };
        w.setBackgroundColor(Some(&color(pal().bg)));
        if let Some(v) = w.contentView() {
            crate::ui::restyle::restyle(mtm, &[&v], old, old_scale);
        }
        c.restyle_nav();
        crate::gallery::refresh_all();
    });
}

pub fn show(mtm: MainThreadMarker, pane: Option<Pane>, row: Option<&'static str>) {
    let ctl = CURRENT.with(|c| {
        let mut c = c.borrow_mut();
        if c.as_ref().is_some_and(|x| x.ivars().closing.get()) {
            *c = None;
        }
        c.get_or_insert_with(|| Controller::new(mtm)).clone()
    });
    if let Some(p) = pane {
        ctl.open(p, row);
    }
    if let Some(w) = ctl.ivars().window.get() {
        if std::env::var_os("MICA_TEST_WINDOW").is_some() {
            w.orderBack(None);
        } else {
            w.makeKeyAndOrderFront(None);
        }
    }
}

/// Opens at a pane and search from `MICA_TEST_SETTINGS=pane` for hidden screenshot runs.
#[cfg(any(debug_assertions, feature = "test-hooks"))]
pub fn test_open(mtm: MainThreadMarker) {
    let Ok(v) = std::env::var("MICA_TEST_SETTINGS") else {
        return;
    };
    let pane = Pane::ALL
        .into_iter()
        .find(|p| p.title().eq_ignore_ascii_case(&v));
    show(mtm, pane.or(Some(Pane::General)), None);
    if let Some(w) = CURRENT
        .with(|c| c.borrow().clone())
        .and_then(|c| c.ivars().window.get().cloned())
    {
        println!("MICA_SETTINGS_WINDOW_ID={}", w.windowNumber());
    }
    if pane.is_none()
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
            window: OnceCell::new(),
            view: RefCell::new(View::Pane(Pane::General)),
            flash: RefCell::new(None),
            field: OnceCell::new(),
            scroll: OnceCell::new(),
            nav: RefCell::new(Vec::new()),
            rows: RefCell::new(HashMap::new()),
            labels: RefCell::new(HashMap::new()),
            matches: RefCell::new(Vec::new()),
            closing: Cell::new(false),
            expanded: Cell::new(false),
            capturing: Cell::new(None),
            key_monitor: RefCell::new(None),
            key_message: RefCell::new(String::new()),
        });
        let this: Retained<Self> = unsafe { msg_send![super(this), init] };
        this.build(mtm);
        this
    }

    fn build(&self, mtm: MainThreadMarker) {
        let style = NSWindowStyleMask::Titled
            | NSWindowStyleMask::Closable
            | NSWindowStyleMask::Miniaturizable
            | NSWindowStyleMask::Resizable;
        let window = unsafe {
            NSWindow::initWithContentRect_styleMask_backing_defer(
                NSWindow::alloc(mtm),
                rect(0.0, 0.0, 900.0, 660.0),
                style,
                NSBackingStoreType::Buffered,
                false,
            )
        };
        unsafe { window.setReleasedWhenClosed(false) };
        window.setTitle(ns_string!("Settings"));
        crate::hover::attach(mtm, &window);
        window.setContentMinSize(NSSize::new(720.0, 520.0));
        window.setDelegate(Some(ProtocolObject::from_ref(self)));
        window.setContentView(Some(&*self.chrome(mtm)));
        if !window.setFrameAutosaveName(ns_string!("MicaSettings")) {
            window.center();
        }
        if std::env::var_os("MICA_TEST_WINDOW").is_some() {
            window.setLevel(-2147483623 - 1);
            println!("MICA_SETTINGS_WINDOW_ID={}", window.windowNumber());
        }
        let _ = self.ivars().window.set(window);
        self.restyle_nav();
        self.render();
    }

    /// The sidebar with its search field and the scrolling content area.
    fn chrome(&self, mtm: MainThreadMarker) -> Retained<NSView> {
        let p = pal();
        let root = flip(mtm, Some(p.bg), 0.0);
        root.setFrame(rect(0.0, 0.0, 900.0, 660.0));
        let nav = flip(mtm, Some(p.soft), 0.0);
        nav.setFrame(rect(0.0, 0.0, NAV_W, 660.0));
        nav.setAutoresizingMask(NSAutoresizingMaskOptions::ViewHeightSizable);
        let field = NSSearchField::new(mtm);
        field.setFrame(rect(12.0, 12.0, NAV_W - 24.0, 28.0));
        field.setPlaceholderString(Some(ns_string!("Search settings")));
        field.setAccessibilityLabel(Some(ns_string!("Search settings")));
        unsafe { field.setDelegate(Some(ProtocolObject::from_ref(self))) };
        nav.addSubview(&field);
        let mut buttons = Vec::new();
        for (i, pane) in Pane::ALL.into_iter().enumerate() {
            let b = crate::ui::text_button(mtm, "", Some(self.as_ref()), sel!(paneClicked:));
            b.setFrame(rect(8.0, 52.0 + i as f64 * 38.0, NAV_W - 16.0, 34.0));
            b.setTag(i as isize);
            b.setWantsLayer(true);
            if let Some(l) = b.layer() {
                l.setCornerRadius(10.0);
            }
            let tile = tokens::TILES.get(i).copied();
            let t = flip(mtm, tile.map(|t| t.fill), 6.0);
            t.setFrame(rect(8.0, 5.0, 24.0, 24.0));
            let glyph = tile.map_or(0xFFFFFF, |t| t.glyph);
            let ic = icons::view(mtm, pane_icon(pane), 16.0, &color(glyph).CGColor());
            ic.setFrameOrigin(NSPoint::new(4.0, 4.0));
            t.addSubview(&ic);
            b.addSubview(&t);
            let l = label(mtm, pane.title(), 14.0, false, p.ink);
            l.setFrame(rect(40.0, 5.0, NAV_W - 70.0, 24.0));
            b.addSubview(&l);
            if spec::in_pane(pane).any(|s| s.is_key) {
                b.addSubview(&key_mark(mtm, NAV_W - 40.0, 9.0, p.acc));
            }
            b.setAccessibilityLabel(Some(&NSString::from_str(pane.title())));
            b.setAccessibilityRole(Some(unsafe { NSAccessibilityRadioButtonRole }));
            nav.addSubview(&b);
            buttons.push(b);
        }
        *self.ivars().nav.borrow_mut() = buttons;
        root.addSubview(&nav);

        let scroll = NSScrollView::new(mtm);
        scroll.setFrame(rect(NAV_W, 0.0, 680.0, 660.0));
        scroll.setAutoresizingMask(
            NSAutoresizingMaskOptions::ViewWidthSizable
                | NSAutoresizingMaskOptions::ViewHeightSizable,
        );
        scroll.setHasVerticalScroller(true);
        scroll.setDrawsBackground(false);
        scroll.setAccessibilityLabel(Some(ns_string!("Settings")));
        root.addSubview(&scroll);
        let _ = self.ivars().field.set(field);
        let _ = self.ivars().scroll.set(scroll);
        Retained::into_super(root)
    }

    /// Selected pane filled with the accent, as DESIGN.md says.
    fn restyle_nav(&self) {
        let p = pal();
        let sel = match &*self.ivars().view.borrow() {
            View::Pane(p) => Pane::ALL.iter().position(|x| x == p),
            View::Search(_) => None,
        };
        for (i, b) in self.ivars().nav.borrow().iter().enumerate() {
            let on = Some(i) == sel;
            if let Some(l) = b.layer() {
                l.setBackgroundColor(on.then(|| color(p.acc).CGColor()).as_deref());
            }
            if let Some(t) = b
                .subviews()
                .iter()
                .find_map(|v| v.downcast::<NSTextField>().ok())
            {
                t.setTextColor(Some(&color(if on { p.on_acc } else { p.ink })));
            }
            if let Some(m) = b
                .subviews()
                .iter()
                .find_map(|v| v.downcast::<NSImageView>().ok())
            {
                m.setContentTintColor(Some(&color(if on { p.on_acc } else { p.acc })));
            }
        }
    }

    fn open(&self, pane: Pane, row: Option<&'static str>) {
        *self.ivars().view.borrow_mut() = View::Pane(pane);
        // A row past the seventh opens the pane already expanded, so it can be found.
        let past = row.is_some_and(|id| {
            spec::in_pane(pane)
                .position(|s| s.id == id)
                .is_some_and(|i| i >= VISIBLE_ROWS)
        });
        self.ivars().expanded.set(past);
        if let Some(f) = self.ivars().field.get() {
            f.setStringValue(ns_string!(""));
        }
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
        if let Some(w) = self.ivars().window.get() {
            w.setTitle(&NSString::from_str(pane.title()));
        }
    }

    /// Rebuild the content area for the current view at the current width.
    fn render(&self) {
        let (Some(scroll), Some(window)) = (self.ivars().scroll.get(), self.ivars().window.get())
        else {
            return;
        };
        let mtm = self.mtm();
        let p = pal();
        let w = scroll.frame().size.width;
        let cw = (w - 48.0).clamp(300.0, 720.0);
        let x0 = ((w - cw) / 2.0).max(24.0);
        self.ivars().rows.borrow_mut().clear();
        self.ivars().labels.borrow_mut().clear();
        let doc = flip(mtm, None, 0.0);
        let mut y = 24.0;
        let view = self.ivars().view.borrow().clone();
        match view {
            View::Pane(pane) => {
                let t = label(mtm, pane.title(), 20.0, true, p.ink);
                t.setFrame(rect(x0, y, cw, 32.0));
                t.setAccessibilityRole(Some(unsafe { NSAccessibilityStaticTextRole }));
                doc.addSubview(&t);
                y += 44.0;
                if pane == Pane::Shortcuts {
                    y = self.shortcuts(mtm, &doc, x0, y, cw);
                } else {
                    if pane == Pane::Appearance {
                        let (card, h) = look_card::Card::build(mtm, cw);
                        card.setFrame(rect(x0, y, cw, h));
                        doc.addSubview(&card);
                        y += h + 28.0;
                        let g = crate::gallery::build(mtm, cw, 420.0);
                        g.setFrame(rect(x0, y, cw, 420.0));
                        doc.addSubview(&g);
                        self.ivars().rows.borrow_mut().insert("themes", g);
                        y += 444.0;
                    }
                    let all: Vec<_> = spec::in_pane(pane)
                        .filter(|s| s.control != Control::Themes)
                        .collect();
                    let hidden = if self.ivars().expanded.get() {
                        0
                    } else {
                        all.len().saturating_sub(VISIBLE_ROWS)
                    };
                    let rows = &all[..all.len() - hidden];
                    y = self.card(mtm, &doc, rows, x0, y, cw);
                    if hidden > 0 {
                        let more = pill_button(
                            mtm,
                            &format!("Show more ({hidden})"),
                            Some(self.as_ref()),
                            sel!(showMore:),
                            false,
                        );
                        more.setFrame(rect(x0, y - 8.0, 180.0, 34.0));
                        more.setAccessibilityLabel(Some(&NSString::from_str(&format!(
                            "Show {hidden} more settings"
                        ))));
                        doc.addSubview(&more);
                        y += 48.0;
                    }
                }
            }
            View::Search(q) => {
                let found = spec::search(&q);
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
                let mut last = None;
                for (i, s) in found.iter().enumerate() {
                    if last != Some(s.pane) {
                        last = Some(s.pane);
                        y += if i == 0 { 0.0 } else { 12.0 };
                        let h = label(mtm, s.pane.title(), 12.0, true, p.mute);
                        h.setFrame(rect(x0, y, cw, 16.0));
                        doc.addSubview(&h);
                        y += 22.0;
                    }
                    let b = flip(mtm, Some(p.soft), 12.0);
                    b.setFrame(rect(x0, y, cw, 56.0));
                    let t = label(mtm, s.title, 14.0, true, p.ink);
                    t.setFrame(rect(16.0, 10.0, cw - 32.0, 18.0));
                    let d = label(mtm, s.description, 12.0, false, p.mute);
                    d.setFrame(rect(16.0, 30.0, cw - 32.0, 16.0));
                    b.addSubview(&t);
                    b.addSubview(&d);
                    let click =
                        crate::ui::text_button(mtm, "", Some(self.as_ref()), sel!(matchClicked:));
                    click.setFrame(rect(0.0, 0.0, cw, 56.0));
                    click.setTag(i as isize);
                    click.setAccessibilityLabel(Some(&NSString::from_str(&format!(
                        "{}, {}",
                        s.title,
                        s.pane.title()
                    ))));
                    b.addSubview(&click);
                    doc.addSubview(&b);
                    y += 64.0;
                }
            }
        }
        doc.setFrame(rect(
            0.0,
            0.0,
            w,
            (y + 24.0).max(scroll.frame().size.height),
        ));
        scroll.setDocumentView(Some(&doc));
        window.setBackgroundColor(Some(&color(p.bg)));
    }

    /// One grouped card of setting rows; returns the next y.
    fn card(
        &self,
        mtm: MainThreadMarker,
        doc: &FlipView,
        rows: &[&'static SettingSpec],
        x: f64,
        y: f64,
        w: f64,
    ) -> f64 {
        let p = pal();
        let card = flip(mtm, Some(p.soft), 12.0);
        card.setFrame(rect(x, y, w, rows.len() as f64 * ROW_H));
        for (i, s) in rows.iter().enumerate() {
            let r = flip(mtm, None, 0.0);
            r.setFrame(rect(0.0, i as f64 * ROW_H, w, ROW_H));
            self.row(mtm, &r, s, w);
            if i > 0 {
                let sep = flip(mtm, Some(p.line), 0.0);
                sep.setFrame(rect(16.0, 0.0, w - 32.0, 1.0));
                r.addSubview(&sep);
            }
            card.addSubview(&r);
            self.ivars().rows.borrow_mut().insert(s.id, r);
        }
        doc.addSubview(&card);
        y + rows.len() as f64 * ROW_H + 24.0
    }

    fn row(&self, mtm: MainThreadMarker, r: &FlipView, s: &'static SettingSpec, w: f64) {
        let p = pal();
        let later = s.availability != Availability::Now;
        let ctl_w = match s.control {
            Control::Choice(_) => 190.0,
            Control::Stepper { .. } => 96.0,
            Control::Button(_) => 96.0,
            _ => 52.0,
        };
        let text_w = w - ctl_w - 48.0;
        let t = label(mtm, s.title, 14.0, true, p.ink);
        let tx = if s.is_key { 38.0 } else { 16.0 };
        t.setFrame(rect(tx, 8.0, text_w - (tx - 16.0), 24.0));
        if s.is_key {
            let m = key_mark(mtm, 16.0, 12.0, p.acc);
            if later {
                m.setAlphaValue(0.6);
            }
            r.addSubview(&m);
        }
        let desc = match s.availability.note() {
            Some(n) => format!("{} {n}.", s.description),
            None if s.id == "clear_cache" => format!("Cache: {}. {}", cache_size(), s.description),
            None => s.description.to_owned(),
        };
        let d = wrapping(mtm, &desc, 12.0, false, p.mute, 2);
        d.setFrame(rect(16.0, 34.0, text_w, 28.0));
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
                sw.setFrame(rect(cx + ctl_w - 38.0, 17.0, 38.0, 22.0));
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
                    rect(cx, 15.0, ctl_w, 26.0),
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
                st.setFrame(rect(cx + ctl_w - 19.0, 15.0, 19.0, 28.0));
                st.setMinValue(min as f64);
                st.setMaxValue(max as f64);
                let n = cur.and_then(|v| v.as_u64()).unwrap_or(min as u64);
                st.setIntegerValue(n as isize);
                unsafe { st.setTarget(me) };
                unsafe { st.setAction(Some(sel!(controlChanged:))) };
                let l = label(mtm, &n.to_string(), 14.0, false, p.ink);
                l.setAlignment(NSTextAlignment::Right);
                l.setFrame(rect(cx, 19.0, ctl_w - 28.0, 18.0));
                r.addSubview(&l);
                self.ivars().labels.borrow_mut().insert(s.id, l);
                Retained::into_super(st)
            }
            Control::Button(title) => {
                let b = pill_button(mtm, title, me, sel!(buttonClicked:), false);
                b.setFrame(rect(cx, 13.0, ctl_w, 34.0));
                Retained::into_super(b)
            }
            Control::Shortcuts | Control::Themes => return,
        };
        ctl.setIdentifier(Some(&id));
        ctl.setAccessibilityLabel(Some(&NSString::from_str(s.title)));
        ctl.setAccessibilityHelp(Some(&NSString::from_str(s.description)));
        if later {
            ctl.setEnabled(false);
            ctl.setAlphaValue(0.6);
        }
        r.addSubview(&ctl);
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
        let note = wrapping(mtm, &msg, 12.0, false, p.mute, 2);
        note.setFrame(rect(x, y - 8.0, w - 130.0, 34.0));
        doc.addSubview(&note);
        let all = pill_button(mtm, "Reset all", me, sel!(resetAllKeys:), false);
        all.setFrame(rect(x + w - 110.0, y - 8.0, 110.0, 32.0));
        doc.addSubview(&all);
        let y = y + 36.0;
        let card = flip(mtm, Some(p.soft), 12.0);
        card.setFrame(rect(x, y, w, COMMANDS.len() as f64 * ROW));
        for (i, c) in COMMANDS.iter().enumerate() {
            let top = i as f64 * ROW;
            let strip = flip(mtm, None, 8.0);
            strip.setFrame(rect(0.0, top, w, ROW));
            card.addSubview(&strip);
            self.ivars().rows.borrow_mut().insert(c.id, strip);
            let t = label(mtm, c.title, 14.0, false, p.ink);
            t.setFrame(rect(16.0, top + 9.0, w * 0.34, 26.0));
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
            k.setFrame(rect(w * 0.36, top + 9.0, w * 0.22, 26.0));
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
        y + COMMANDS.len() as f64 * ROW + 24.0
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
                .downcast_ref::<NSButton>()
                .map(|b| Value::Bool(b.state() == NSControlStateValueOn)),
            Control::Choice(opts) => c
                .downcast_ref::<NSPopUpButton>()
                .and_then(|p| opts.get(p.indexOfSelectedItem() as usize))
                .map(|(v, _)| Value::from(*v)),
            Control::Stepper { .. } => Some(Value::from(c.integerValue().max(0) as u64)),
            _ => None,
        };
        let Some(value) = value else { return };
        if !write_setting(key, &value) {
            return;
        }
        if key == "layout_preset" {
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
                    mica_core::look::reset(crate::state::settings());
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
                    crate::state::write(|s| s.delete_history(None));
                    crate::picstore::clear();
                }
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

/// Save the look to a file the user picks.
fn export_look(mtm: MainThreadMarker) {
    let panel = NSSavePanel::savePanel(mtm);
    panel.setNameFieldStringValue(ns_string!("My Mica look.json"));
    if panel.runModal() != NSModalResponseOK {
        return;
    }
    let Some(path) = panel.URL().and_then(|u| u.path()).map(|p| p.to_string()) else {
        return;
    };
    let file = mica_core::look::export(crate::state::settings());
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
    if panel.runModal() != NSModalResponseOK {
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
        alert.runModal();
        return false;
    }
    let bright = crate::background::picture_brightness(&path).unwrap_or(60);
    mica_core::surface::apply_picture(crate::state::settings(), &path, bright);
    true
}

/// Load a look file the user picks; says so if it is not one.
fn import_look(mtm: MainThreadMarker) {
    let panel = NSOpenPanel::openPanel(mtm);
    panel.setCanChooseDirectories(false);
    panel.setAllowsMultipleSelection(false);
    if panel.runModal() != NSModalResponseOK {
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
        .map(|v| mica_core::look::import(crate::state::settings(), &v));
    let (title, detail) = match result {
        Some(Ok(n)) => ("Look imported", format!("{n} settings were applied.")),
        Some(Err(e)) => ("Could not import", e.to_string()),
        None => ("Could not import", "The file could not be read.".to_owned()),
    };
    let alert = NSAlert::new(mtm);
    alert.setMessageText(&NSString::from_str(title));
    alert.setInformativeText(&NSString::from_str(&detail));
    alert.runModal();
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
    alert.runModal() == NSAlertSecondButtonReturn
}

/// "12 MB" for the HTTP cache; "0 MB" when the store cannot be read.
fn cache_size() -> String {
    let bytes = crate::state::read_now(|s| s.cache_bytes()).unwrap_or(0);
    format!("{} MB", (bytes + 500_000) / 1_000_000)
}

pub(crate) fn export(mtm: MainThreadMarker) {
    let panel = NSSavePanel::savePanel(mtm);
    panel.setNameFieldStringValue(ns_string!("Mica export.json"));
    if panel.runModal() != NSModalResponseOK {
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
