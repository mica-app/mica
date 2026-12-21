//! The online theme store: a calm sheet over the main window with a grid of theme cards
//! (each drawn from the theme's own colours, no pictures), search, a style filter, install,
//! apply and remove. The index and the theme files come from the repository's `themes/`
//! folder (mica-core `themestore`, host and path on the network allowlist) with an ETag
//! cache; without network the installed themes and the last index still work.

use std::cell::{Cell, RefCell};

use mica_core::http::{Body, Fetched, HttpError, THEME_PREFIX};
use mica_core::themestore::{self as store, Entry, ThemeFile};
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::*;
use objc2_foundation::*;

use crate::guard;
use crate::theme::{color, color_a, pal};
use crate::ui::{FlipView, attributed, flip, label, rect, text_button, wrapping};

const PANEL_W: f64 = 820.0;
const PAD: f64 = 24.0;
const GAP: f64 = 14.0;
const CARD_H: f64 = 196.0;
const ALL: &str = "All styles";

/// What a card shows, for a store entry or an installed theme alike.
struct Card {
    id: String,
    name: String,
    author: String,
    text: String,
    /// Dark bg, dark ink, light bg, light ink.
    preview: [u32; 4],
    accent: u32,
}

pub struct Ivars {
    entries: RefCell<Vec<Entry>>,
    query: RefCell<String>,
    tag: RefCell<String>,
    status: RefCell<String>,
    /// The theme being fetched.
    busy: RefCell<Option<String>>,
    panel: RefCell<Option<Retained<FlipView>>>,
    field: RefCell<Option<Retained<NSSearchField>>>,
    tagged: Cell<bool>,
}

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[name = "MicaThemeStore"]
    #[ivars = Ivars]
    pub struct Overlay;

    impl Overlay {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }

        #[unsafe(method(acceptsFirstResponder))]
        fn accepts_first_responder(&self) -> bool {
            true
        }

        #[unsafe(method(acceptsFirstMouse:))]
        fn accepts_first_mouse(&self, _e: Option<&NSEvent>) -> bool {
            true
        }

        #[unsafe(method(cancelOperation:))]
        fn cancel(&self, _s: Option<&AnyObject>) {
            guard(close)
        }

        /// A click on the dimmed area outside the sheet closes it; inside, nothing.
        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, e: &NSEvent) {
            guard(|| {
                let p = self.convertPoint_fromView(e.locationInWindow(), None);
                let inside = self
                    .ivars()
                    .panel
                    .borrow()
                    .as_ref()
                    .is_some_and(|v| {
                        let f = v.frame();
                        p.x >= f.origin.x
                            && p.x <= f.origin.x + f.size.width
                            && p.y >= f.origin.y
                            && p.y <= f.origin.y + f.size.height
                    });
                if !inside {
                    close();
                }
            })
        }

        #[unsafe(method(done:))]
        fn done(&self, _s: Option<&AnyObject>) {
            guard(close)
        }

        #[unsafe(method(search:))]
        fn search(&self, f: Option<&NSSearchField>) {
            guard(|| {
                if let Some(f) = f {
                    *self.ivars().query.borrow_mut() = f.stringValue().to_string();
                    self.relist();
                }
            })
        }

        #[unsafe(method(tag:))]
        fn tag(&self, b: Option<&NSPopUpButton>) {
            guard(|| {
                if let Some(t) = b.and_then(|b| b.titleOfSelectedItem()) {
                    *self.ivars().tag.borrow_mut() = t.to_string();
                    self.relist();
                }
            })
        }

        #[unsafe(method(install:))]
        fn install(&self, b: Option<&NSButton>) {
            guard(|| {
                if let Some(id) = b.and_then(|b| b.identifier()) {
                    self.fetch_theme(&id.to_string());
                }
            })
        }

        #[unsafe(method(apply:))]
        fn apply(&self, b: Option<&NSButton>) {
            guard(|| {
                let Some(id) = b.and_then(|b| b.identifier()).map(|s| s.to_string()) else {
                    return;
                };
                let s = crate::state::settings();
                if let Some(f) = store::installed(&s).into_iter().find(|f| f.id == id) {
                    store::apply(&s, &f);
                    changed();
                }
                // The window restyles on the settings change; `refresh` follows it.
                self.relist();
            })
        }

        #[unsafe(method(remove:))]
        fn remove(&self, b: Option<&NSButton>) {
            guard(|| {
                if let Some(id) = b.and_then(|b| b.identifier()) {
                    store::remove(&crate::state::settings(), &id.to_string());
                    changed();
                    self.relist();
                }
            })
        }
    }
);

thread_local! {
    static OPEN: RefCell<Option<Retained<Overlay>>> = const { RefCell::new(None) };
}

/// Open the store over the main window (or close it if it is open).
pub fn toggle(mtm: MainThreadMarker) {
    if OPEN.with(|o| o.borrow().is_some()) {
        return close();
    }
    let Some(root) =
        crate::with_app_ref(|d| d.ivars().window.get().and_then(|w| w.contentView())).flatten()
    else {
        return;
    };
    let o = Overlay::alloc(mtm).set_ivars(Ivars {
        entries: RefCell::new(Vec::new()),
        query: RefCell::new(String::new()),
        tag: RefCell::new(ALL.to_owned()),
        status: RefCell::new("Loading themes…".to_owned()),
        busy: RefCell::new(None),
        panel: RefCell::new(None),
        field: RefCell::new(None),
        tagged: Cell::new(false),
    });
    // SAFETY: `init` on a freshly allocated object of this class.
    let o: Retained<Overlay> = unsafe { msg_send![super(o), init] };
    o.setFrame(root.bounds());
    o.setAutoresizingMask(
        NSAutoresizingMaskOptions::ViewWidthSizable | NSAutoresizingMaskOptions::ViewHeightSizable,
    );
    o.setWantsLayer(true);
    if let Some(l) = o.layer() {
        l.setBackgroundColor(Some(&color_a(0x000000, 0.5).CGColor()));
    }
    o.setAccessibilityLabel(Some(ns_string!("Browse themes")));
    root.addSubview(&o);
    if let Some(entries) = store::cached_index(&crate::state::settings())
        .and_then(|(_, body)| store::parse_index(&body).ok())
    {
        *o.ivars().entries.borrow_mut() = entries;
        o.ivars().status.borrow_mut().clear();
    }
    o.build();
    if let Some(w) = o.window()
        && let Some(f) = o.ivars().field.borrow().as_ref()
    {
        w.makeFirstResponder(Some(f));
    }
    OPEN.with(|c| *c.borrow_mut() = Some(o));
    load_index();
}

pub fn close() {
    if let Some(o) = OPEN.with(|c| c.borrow_mut().take()) {
        o.removeFromSuperview();
    }
}

/// Redraw in the current palette after a theme change (called from the settings restyle).
pub fn refresh() {
    let Some(o) = OPEN.with(|c| c.borrow().clone()) else {
        return;
    };
    if o.window().is_none() {
        return close();
    }
    o.build();
}

/// Other views that list themes follow an install, apply or removal.
fn changed() {
    crate::customize::redraw_open();
    crate::gallery::refresh_all();
}

fn with_open(f: impl FnOnce(&Overlay)) {
    if let Some(o) = OPEN.with(|c| c.borrow().clone()) {
        f(&o);
    }
}

/// The index, from the cache at once and then from the network with the cached ETag.
fn load_index() {
    let s = crate::state::settings();
    let etag = store::cached_index(&s).map(|c| c.0);
    crate::runtime().spawn(async move {
        let r = fetch("index.json", etag.as_deref()).await;
        crate::on_main(move |_| {
            with_open(|o| o.index_arrived(r));
        });
    });
}

async fn fetch(name: &str, etag: Option<&str>) -> Result<Fetched, HttpError> {
    #[cfg(any(debug_assertions, feature = "test-hooks"))]
    if let Some(dir) = std::env::var_os("MICA_TEST_THEMES_DIR") {
        return std::fs::read(std::path::Path::new(&dir).join(name))
            .map(|bytes| Fetched::Body {
                bytes,
                etag: Some("test".into()),
            })
            .map_err(|_| HttpError::Offline);
    }
    let http = crate::state::http().ok_or(HttpError::Offline)?;
    http.get_if_changed(
        &format!("https://raw.githubusercontent.com{THEME_PREFIX}{name}"),
        Body::Themes,
        etag,
    )
    .await
}

fn cards_of_installed(files: &[ThemeFile]) -> Vec<Card> {
    files
        .iter()
        .map(|f| Card {
            id: f.id.clone(),
            name: f.name.clone(),
            author: f.author.clone(),
            text: format!("Version {}", f.version),
            preview: [f.dark.bg, f.dark.ink, f.light.bg, f.light.ink],
            accent: f.accent_colours().0,
        })
        .collect()
}

impl Overlay {
    fn index_arrived(&self, r: Result<Fetched, HttpError>) {
        let s = crate::state::settings();
        match r {
            Ok(Fetched::NotModified) => self.ivars().status.borrow_mut().clear(),
            Ok(Fetched::Body { bytes, etag }) => match store::parse_index(&bytes) {
                Ok(entries) => {
                    if let Some(e) = etag {
                        store::save_index_cache(&s, &e, &bytes);
                    }
                    *self.ivars().entries.borrow_mut() = entries;
                    self.ivars().status.borrow_mut().clear();
                    self.ivars().tagged.set(false);
                }
                Err(e) => {
                    eprintln!("mica: theme list refused: {e}");
                    *self.ivars().status.borrow_mut() = "The theme list could not be read.".into();
                }
            },
            Err(_) => {
                let have = !self.ivars().entries.borrow().is_empty();
                *self.ivars().status.borrow_mut() = if have {
                    "Offline: showing the list from your last visit.".into()
                } else {
                    "Can't reach the theme list right now. Your installed themes still work.".into()
                };
            }
        }
        self.build();
    }

    fn fetch_theme(&self, id: &str) {
        let Some(e) = self
            .ivars()
            .entries
            .borrow()
            .iter()
            .find(|e| e.id == id)
            .cloned()
        else {
            return;
        };
        *self.ivars().busy.borrow_mut() = Some(id.to_owned());
        self.ivars().status.borrow_mut().clear();
        self.relist();
        crate::runtime().spawn(async move {
            let r = fetch(&e.file(), None).await;
            crate::on_main(move |_| {
                with_open(|o| o.theme_arrived(&e, r));
            });
        });
    }

    fn theme_arrived(&self, e: &Entry, r: Result<Fetched, HttpError>) {
        *self.ivars().busy.borrow_mut() = None;
        let msg = match r {
            Ok(Fetched::Body { bytes, .. }) => match store::validate(&bytes) {
                Ok(f) if f.id == e.id => match store::install(&crate::state::settings(), &f) {
                    Ok(()) => {
                        changed();
                        String::new()
                    }
                    Err(err) => format!("{} was not installed: {err}", e.name),
                },
                Ok(_) => format!(
                    "{} was not installed: the file is for another theme.",
                    e.name
                ),
                Err(err) => format!("{} was not installed: {err}", e.name),
            },
            Ok(Fetched::NotModified) => String::new(),
            Err(_) => format!("{} could not be downloaded. Check your connection.", e.name),
        };
        *self.ivars().status.borrow_mut() = msg;
        self.relist();
    }

    /// Rebuild the list under the header, keeping the search field and its focus.
    fn relist(&self) {
        self.build();
    }

    fn tags(&self) -> Vec<String> {
        let mut t: Vec<String> = self
            .ivars()
            .entries
            .borrow()
            .iter()
            .flat_map(|e| e.tags.clone())
            .collect();
        t.sort();
        t.dedup();
        t
    }

    fn build(&self) {
        let iv = self.ivars();
        let mtm = self.mtm();
        let p = pal();
        let had_focus = iv
            .field
            .borrow()
            .as_ref()
            .is_some_and(|f| f.currentEditor().is_some());
        if let Some(old) = iv.panel.take() {
            old.removeFromSuperview();
        }
        let b = self.bounds();
        let w = PANEL_W.min(b.size.width - 48.0).max(420.0);
        let h = (b.size.height - 96.0).clamp(320.0, 660.0);
        let panel = flip(mtm, Some(p.bg), 16.0);
        panel.setFrame(rect(
            ((b.size.width - w) / 2.0).floor(),
            ((b.size.height - h) / 2.0).floor(),
            w,
            h,
        ));
        if let Some(l) = panel.layer() {
            l.setBorderWidth(1.0);
            l.setBorderColor(Some(&color(p.line).CGColor()));
        }
        self.addSubview(&panel);

        let title = label(mtm, "Browse themes", 20.0, true, p.ink);
        title.setFrame(rect(PAD, 20.0, w - 160.0, 28.0));
        panel.addSubview(&title);
        let done = text_button(mtm, "Done", Some(self), sel!(done:));
        done.setAttributedTitle(&attributed("Done", 14.0, true, p.ink));
        done.setFrame(rect(w - PAD - 60.0, 20.0, 60.0, 28.0));
        done.setAccessibilityLabel(Some(ns_string!("Close theme store")));
        panel.addSubview(&done);

        let field = NSSearchField::new(mtm);
        field.setFrame(rect(PAD, 62.0, 280.0, 28.0));
        field.setPlaceholderString(Some(ns_string!("Search themes")));
        field.setAccessibilityLabel(Some(ns_string!("Search themes")));
        field.setStringValue(&NSString::from_str(&iv.query.borrow()));
        // SAFETY: the overlay outlives its fields.
        unsafe {
            field.setTarget(Some(self.as_ref()));
            field.setAction(Some(sel!(search:)));
        }
        panel.addSubview(&field);
        *iv.field.borrow_mut() = Some(field.clone());

        let tags = self.tags();
        let mut x = PAD + 292.0;
        if !tags.is_empty() {
            let pop = NSPopUpButton::initWithFrame_pullsDown(
                NSPopUpButton::alloc(mtm),
                rect(x, 62.0, 150.0, 28.0),
                false,
            );
            pop.addItemWithTitle(&NSString::from_str(ALL));
            for t in &tags {
                pop.addItemWithTitle(&NSString::from_str(t));
            }
            pop.selectItemWithTitle(&NSString::from_str(&iv.tag.borrow()));
            pop.setAccessibilityLabel(Some(ns_string!("Style")));
            // SAFETY: the overlay outlives its controls.
            unsafe {
                pop.setTarget(Some(self.as_ref()));
                pop.setAction(Some(sel!(tag:)));
            }
            panel.addSubview(&pop);
            x += 162.0;
        }
        let status = iv.status.borrow().clone();
        if !status.is_empty() {
            let l = label(mtm, &status, 12.0, false, p.mute);
            l.setFrame(rect(x, 66.0, (w - PAD - x).max(120.0), 20.0));
            panel.addSubview(&l);
        }

        let top = 108.0;
        let scroll = NSScrollView::new(mtm);
        scroll.setFrame(rect(0.0, top, w, h - top));
        scroll.setHasVerticalScroller(true);
        scroll.setDrawsBackground(false);
        scroll.setAccessibilityLabel(Some(ns_string!("Themes")));
        let dw = w - 16.0;
        let doc = flip(mtm, None, 0.0);
        let end = self.fill(mtm, &doc, dw);
        doc.setFrame(rect(0.0, 0.0, dw, end));
        scroll.setDocumentView(Some(&doc));
        panel.addSubview(&scroll);
        *iv.panel.borrow_mut() = Some(panel);
        if had_focus && let Some(w) = self.window() {
            w.makeFirstResponder(Some(&field));
            if let Some(ed) = field.currentEditor() {
                ed.setSelectedRange(NSRange::new(field.stringValue().length(), 0));
            }
        }
    }

    /// The sections of cards; returns the height used.
    fn fill(&self, mtm: MainThreadMarker, doc: &FlipView, dw: f64) -> f64 {
        let iv = self.ivars();
        let p = pal();
        let s = crate::state::settings();
        let q = iv.query.borrow().trim().to_lowercase();
        let tag = iv.tag.borrow().clone();
        let have = store::installed(&s);
        let applied = store::applied_id(&s);
        let busy = iv.busy.borrow().clone();
        let mut y = 4.0;
        let section = |y: &mut f64, title: &str| {
            let l = label(mtm, title, 14.0, true, p.ink);
            l.setFrame(rect(PAD, *y, dw - 2.0 * PAD, 22.0));
            doc.addSubview(&l);
            *y += 30.0;
        };
        let mine: Vec<Card> = cards_of_installed(&have)
            .into_iter()
            .filter(|c| q.is_empty() || c.name.to_lowercase().contains(&q))
            .collect();
        if !mine.is_empty() {
            section(&mut y, "Installed");
            y = self.grid(mtm, doc, dw, y, &mine, |id| {
                if applied.as_deref() == Some(id) {
                    [
                        ("Applied", None, false),
                        ("Remove", Some(sel!(remove:)), false),
                    ]
                } else {
                    [
                        ("Apply", Some(sel!(apply:)), true),
                        ("Remove", Some(sel!(remove:)), false),
                    ]
                }
            });
        }
        let entries: Vec<Card> = iv
            .entries
            .borrow()
            .iter()
            .filter(|e| {
                (tag == ALL || e.tags.contains(&tag))
                    && (q.is_empty()
                        || e.name.to_lowercase().contains(&q)
                        || e.author.to_lowercase().contains(&q)
                        || e.description.to_lowercase().contains(&q))
            })
            .map(|e| Card {
                id: e.id.clone(),
                name: e.name.clone(),
                author: e.author.clone(),
                text: e.description.clone(),
                preview: e.preview,
                accent: store::ACCENTS
                    .iter()
                    .find(|a| a.0 == e.accent)
                    .map_or(store::ACCENTS[0].1, |a| a.1),
            })
            .collect();
        if !entries.is_empty() {
            section(&mut y, "All themes");
            y = self.grid(mtm, doc, dw, y, &entries, |id| {
                let done = have.iter().any(|f| f.id == id);
                let now = busy.as_deref() == Some(id);
                [
                    if now {
                        ("Installing…", None, false)
                    } else if done {
                        ("Installed", None, false)
                    } else {
                        ("Install", Some(sel!(install:)), true)
                    },
                    ("", None, false),
                ]
            });
        } else if iv.entries.borrow().is_empty() && mine.is_empty() && iv.status.borrow().is_empty()
        {
            let l = label(mtm, "Loading themes…", 13.0, false, p.mute);
            l.setFrame(rect(PAD, y, dw - 2.0 * PAD, 20.0));
            doc.addSubview(&l);
            y += 30.0;
        } else if mine.is_empty() && !iv.entries.borrow().is_empty() {
            let l = label(mtm, "No themes match.", 13.0, false, p.mute);
            l.setFrame(rect(PAD, y, dw - 2.0 * PAD, 20.0));
            doc.addSubview(&l);
            y += 30.0;
        }
        y + PAD
    }

    fn grid(
        &self,
        mtm: MainThreadMarker,
        doc: &FlipView,
        dw: f64,
        y: f64,
        cards: &[Card],
        buttons: impl Fn(&str) -> [(&'static str, Option<objc2::runtime::Sel>, bool); 2],
    ) -> f64 {
        let cols = (((dw - 2.0 * PAD + GAP) / (200.0 + GAP)).floor() as usize).clamp(1, 3);
        let cw = (dw - 2.0 * PAD - GAP * (cols as f64 - 1.0)) / cols as f64;
        for (i, c) in cards.iter().enumerate() {
            let (col, row) = (i % cols, i / cols);
            let v = self.card(mtm, c, cw, &buttons(&c.id));
            v.setFrame(rect(
                PAD + col as f64 * (cw + GAP),
                y + row as f64 * (CARD_H + GAP),
                cw,
                CARD_H,
            ));
            doc.addSubview(&v);
        }
        y + cards.len().div_ceil(cols) as f64 * (CARD_H + GAP) + 6.0
    }

    fn card(
        &self,
        mtm: MainThreadMarker,
        c: &Card,
        w: f64,
        buttons: &[(&'static str, Option<objc2::runtime::Sel>, bool); 2],
    ) -> Retained<FlipView> {
        let p = pal();
        let v = flip(mtm, Some(p.soft), 12.0);
        v.setAccessibilityLabel(Some(&NSString::from_str(&c.name)));
        let half = (w / 2.0).floor();
        for (i, (bg, ink)) in [(c.preview[0], c.preview[1]), (c.preview[2], c.preview[3])]
            .into_iter()
            .enumerate()
        {
            let x = i as f64 * half;
            let side = flip(mtm, Some(bg), 0.0);
            side.setFrame(rect(x, 0.0, if i == 0 { half } else { w - half }, 76.0));
            let aa = label(mtm, "Aa", 22.0, true, ink);
            aa.setFrame(rect(14.0, 14.0, 60.0, 30.0));
            side.addSubview(&aa);
            let bar = flip(mtm, Some(ink), 3.0);
            bar.setFrame(rect(14.0, 54.0, 44.0, 6.0));
            bar.setAlphaValue(0.5);
            side.addSubview(&bar);
            let dot = flip(mtm, Some(c.accent), 7.0);
            dot.setFrame(rect(side.frame().size.width - 30.0, 18.0, 14.0, 14.0));
            side.addSubview(&dot);
            v.addSubview(&side);
        }
        let name = label(mtm, &c.name, 14.0, true, p.ink);
        name.setFrame(rect(12.0, 84.0, w - 24.0, 20.0));
        v.addSubview(&name);
        let by = label(mtm, &format!("by {}", c.author), 12.0, false, p.mute);
        by.setFrame(rect(12.0, 104.0, w - 24.0, 16.0));
        v.addSubview(&by);
        let text = wrapping(mtm, &c.text, 12.0, false, p.mute, 2);
        text.setFrame(rect(12.0, 122.0, w - 24.0, 32.0));
        v.addSubview(&text);
        let mut x = 12.0;
        for (title, action, primary) in buttons.iter().filter(|b| !b.0.is_empty()) {
            let bw = if title.len() > 8 { 100.0 } else { 78.0 };
            let (fg, bg) = if *primary {
                (p.bg, p.ink)
            } else {
                (p.ink, p.hov)
            };
            let b = text_button(mtm, title, Some(self), action.unwrap_or(sel!(done:)));
            b.setAttributedTitle(&attributed(
                title,
                12.0,
                true,
                if action.is_none() { p.mute } else { fg },
            ));
            b.setFrame(rect(x, CARD_H - 36.0, bw, 26.0));
            b.setWantsLayer(true);
            if let Some(l) = b.layer() {
                l.setCornerRadius(13.0);
                l.setBackgroundColor(Some(
                    &color(if action.is_none() { p.line } else { bg }).CGColor(),
                ));
            }
            b.setIdentifier(Some(&NSString::from_str(&c.id)));
            b.setEnabled(action.is_some());
            b.setAccessibilityLabel(Some(&NSString::from_str(&format!("{title} {}", c.name))));
            v.addSubview(&b);
            x += bw + 8.0;
        }
        v
    }
}

/// `themes:store`, `themes:install:ID`, `themes:remove:ID`, `themes:search:text`,
/// `themes:close`: steps for hidden test runs.
#[cfg(feature = "test-hooks")]
pub fn test_step(mtm: MainThreadMarker, what: &str) {
    match what.split_once(':') {
        None if what == "store" => toggle(mtm),
        None => close(),
        Some(("install", id)) => with_open(|o| o.fetch_theme(id)),
        Some(("remove", id)) => {
            store::remove(&crate::state::settings(), id);
            changed();
            with_open(Overlay::relist);
        }
        Some(("search", q)) => with_open(|o| {
            *o.ivars().query.borrow_mut() = q.to_owned();
            o.relist();
        }),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn accent_table_matches_the_design_tokens() {
        for a in crate::theme::tokens::ACCENTS {
            let core = mica_core::themestore::ACCENTS
                .iter()
                .find(|c| c.0 == a.name)
                .unwrap_or_else(|| panic!("{} missing in mica-core", a.name));
            assert_eq!((core.1, core.2), (a.acc, a.on_acc), "{}", a.name);
        }
        assert_eq!(
            crate::theme::tokens::ACCENTS.len(),
            mica_core::themestore::ACCENTS.len()
        );
    }
}
