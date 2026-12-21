//! The Looks store: one calm sheet over the main window for every Look Mica has. Built-in
//! Looks (Stone and its surfaces, Cinema, Paper and Classic, the gallery themes, the first
//! eight store Looks) show at once and work offline; online Looks come from the repository's
//! `themes/` folder (mica-core `themestore`, host and path on the network allowlist) with an
//! ETag cache, and are installed with one click. A card is the Look drawn small: its
//! background (texture, gradient, or a small preview file, never the full picture) with a
//! mini window in its colours over it. Only the cards in view exist. A Look's picture is
//! cached per profile once installed, so it works offline.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::ptr::NonNull;

use block2::RcBlock;
use mica_core::http::{Body, Fetched, HttpError, THEME_PREFIX};
use mica_core::looks::{self, Kind, OWN, STYLES};
use mica_core::settings::{BackgroundStyle, ThemeName};
use mica_core::themestore::{self as store, Entry, ThemeFile};
use objc2::rc::{Retained, Weak};
use objc2::runtime::{AnyObject, Sel};
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::*;
use objc2_foundation::*;
use objc2_quartz_core::{CALayer, CATransaction};

use crate::guard;
use crate::theme::{Palette, color, color_a, pal};
use crate::ui::{FlipView, attributed, flip, label, rect, text_button, wrapping};

const MAX_W: f64 = 1000.0;
const PAD: f64 = 24.0;
const GAP: f64 = 16.0;
const HEADER_H: f64 = 38.0;
const TEXT_H: f64 = 112.0;
const ALL: &str = "All styles";
const SOURCES: [&str; 4] = ["All looks", "Built in", "Installed", "Online"];
/// How far a store picture fades on a card when the index does not say.
const DIM_GUESS: u8 = 35;
/// Opacity of the mini window's panels over a background (as in the app).
const PANEL: f64 = 0.72;
const THUMB_PX: i32 = 640;
const THUMBS_AT_ONCE: usize = 6;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Source {
    BuiltIn,
    Installed,
    Online,
}

impl Source {
    fn name(self) -> &'static str {
        match self {
            Source::BuiltIn => "Built in",
            Source::Installed => "Installed",
            Source::Online => "Online",
        }
    }
}

#[derive(Clone)]
enum Bg {
    Plain,
    Texture(BackgroundStyle),
    Gradient([u32; 3]),
    Surface(&'static str),
    /// A store picture: its preview file, found by the Look's id.
    Picture {
        id: String,
        file: Option<String>,
        dim: u8,
    },
    Own(String),
}

/// What a card shows, for a built-in, installed or online Look alike.
#[derive(Clone)]
struct Card {
    /// "stone-dunes", "store:harbor", or "own".
    id: String,
    name: String,
    text: String,
    style: String,
    source: Source,
    dark: Palette,
    light: Palette,
    /// Always dark (`true`) or always light (`false`), else it follows the app.
    only: Option<bool>,
    bg: Bg,
}

impl Card {
    fn palette(&self) -> Palette {
        match self.only.unwrap_or_else(|| pal().dark) {
            true => self.dark,
            false => self.light,
        }
    }

    fn matches(&self, q: &str) -> bool {
        q.is_empty()
            || self.name.to_lowercase().contains(q)
            || self.text.to_lowercase().contains(q)
            || looks::style_name(&self.style).to_lowercase().contains(q)
    }
}

#[derive(Clone)]
enum Item {
    Header(String, f64),
    /// Cards `a..b` of the shown list in a row starting at `y`.
    Row(f64, usize, usize),
}

pub struct Ivars {
    entries: RefCell<Vec<Entry>>,
    query: RefCell<String>,
    style: RefCell<String>,
    source: RefCell<String>,
    status: RefCell<String>,
    /// The Look being fetched.
    busy: RefCell<Option<String>>,
    panel: RefCell<Option<Retained<FlipView>>>,
    field: RefCell<Option<Retained<NSSearchField>>>,
    scroll: RefCell<Option<Retained<NSScrollView>>>,
    doc: RefCell<Option<Retained<FlipView>>>,
    shown: RefCell<Vec<Card>>,
    items: RefCell<Vec<Item>>,
    cols: Cell<usize>,
    cw: Cell<f64>,
    live: RefCell<HashMap<usize, Retained<FlipView>>>,
    thumbs_pending: RefCell<HashSet<String>>,
    observer: RefCell<Option<Retained<objc2::runtime::ProtocolObject<dyn NSObjectProtocol>>>>,
}

impl Drop for Ivars {
    fn drop(&mut self) {
        if let Some(o) = self.observer.take() {
            // SAFETY: the token came from addObserverForName on the default centre.
            unsafe { NSNotificationCenter::defaultCenter().removeObserver(o.as_ref()) };
        }
    }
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
                let inside = self.ivars().panel.borrow().as_ref().is_some_and(|v| {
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
                    self.relayout();
                }
            })
        }

        #[unsafe(method(style:))]
        fn style(&self, b: Option<&NSPopUpButton>) {
            guard(|| {
                if let Some(t) = b.and_then(|b| b.titleOfSelectedItem()) {
                    *self.ivars().style.borrow_mut() = t.to_string();
                    self.relayout();
                }
            })
        }

        #[unsafe(method(source:))]
        fn source(&self, b: Option<&NSPopUpButton>) {
            guard(|| {
                if let Some(t) = b.and_then(|b| b.titleOfSelectedItem()) {
                    *self.ivars().source.borrow_mut() = t.to_string();
                    self.relayout();
                }
            })
        }

        #[unsafe(method(install:))]
        fn install(&self, b: Option<&NSButton>) {
            guard(|| {
                if let Some(id) = b.and_then(|b| b.identifier()) {
                    self.install_look(&id.to_string());
                }
            })
        }

        #[unsafe(method(apply:))]
        fn apply(&self, b: Option<&NSButton>) {
            guard(|| {
                if let Some(id) = b.and_then(|b| b.identifier()) {
                    apply(&id.to_string());
                }
            })
        }

        #[unsafe(method(remove:))]
        fn remove(&self, b: Option<&NSButton>) {
            guard(|| {
                if let Some(id) = b.and_then(|b| b.identifier()) {
                    remove_look(&id.to_string());
                    self.relayout();
                }
            })
        }

        #[unsafe(method(choose:))]
        fn choose(&self, _b: Option<&NSButton>) {
            guard(|| {
                if crate::settings::choose_picture(self.mtm()) {
                    changed();
                    self.relayout();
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
        style: RefCell::new(ALL.to_owned()),
        source: RefCell::new(SOURCES[0].to_owned()),
        status: RefCell::new(String::new()),
        busy: RefCell::new(None),
        panel: RefCell::new(None),
        field: RefCell::new(None),
        scroll: RefCell::new(None),
        doc: RefCell::new(None),
        shown: RefCell::new(Vec::new()),
        items: RefCell::new(Vec::new()),
        cols: Cell::new(1),
        cw: Cell::new(300.0),
        live: RefCell::new(HashMap::new()),
        thumbs_pending: RefCell::new(HashSet::new()),
        observer: RefCell::new(None),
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
    o.setAccessibilityLabel(Some(ns_string!("Looks")));
    root.addSubview(&o);
    let s = crate::state::settings();
    let cached = store::cached_index(&s).and_then(|(_, body)| store::parse_index(&body).ok());
    *o.ivars().entries.borrow_mut() = cached.unwrap_or_default();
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

/// Redraw in the current palette after a settings change (called from the settings restyle).
pub fn refresh() {
    let Some(o) = OPEN.with(|c| c.borrow().clone()) else {
        return;
    };
    if o.window().is_none() {
        return close();
    }
    o.build();
}

/// Other views that show the current Look follow an install, apply or removal.
fn changed() {
    crate::state::follow_settings();
    crate::customize::redraw_open();
}

fn with_open(f: impl FnOnce(&Overlay)) {
    if let Some(o) = OPEN.with(|c| c.borrow().clone()) {
        f(&o);
    }
}

/// The folder of this profile's cached Look pictures and previews.
fn cache_dir() -> Option<PathBuf> {
    crate::startup::data_folder().map(|d| d.join("looks"))
}

fn thumb_file(id: &str) -> Option<PathBuf> {
    cache_dir().map(|d| d.join("thumbs").join(format!("{id}.jpg")))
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
    let body = if name.ends_with(".json") {
        Body::Themes
    } else {
        Body::ThemeImage
    };
    http.get_if_changed(
        &format!("https://raw.githubusercontent.com{THEME_PREFIX}{name}"),
        body,
        etag,
    )
    .await
}

async fn fetch_bytes(name: &str) -> Result<Vec<u8>, String> {
    match fetch(name, None).await {
        Ok(Fetched::Body { bytes, .. }) => Ok(bytes),
        Ok(Fetched::NotModified) => Err("the server sent nothing".into()),
        Err(HttpError::Offline) => Err("Check your connection.".into()),
        Err(e) => Err(e.to_string()),
    }
}

/// Download a Look's picture and its preview, check them, keep them in the cache, and work
/// out the softening that keeps text readable. Runs off the main thread.
async fn prepare(f: &ThemeFile, entry_thumb: Option<&str>) -> Result<Option<(String, u8)>, String> {
    let Some(img) = &f.image else { return Ok(None) };
    let dir = cache_dir().ok_or("there is no folder to keep it in")?;
    let bytes = fetch_bytes(img).await?;
    store::check_image(&bytes, img).map_err(|e| e.to_string())?;
    std::fs::create_dir_all(dir.join("thumbs")).map_err(|e| e.to_string())?;
    let path = dir.join(img);
    std::fs::write(&path, &bytes).map_err(|e| e.to_string())?;
    let fit = fit_picture(f, &path.to_string_lossy());
    if let Err(e) = &fit {
        let _ = std::fs::remove_file(&path);
        return Err(e.clone());
    }
    if let Some(t) = entry_thumb
        && let Ok(b) = fetch_bytes(t).await
        && store::check_thumb(&b).is_ok()
        && let Some(p) = thumb_file(&f.id)
    {
        let _ = std::fs::write(p, b);
    }
    fit.map(|d| Some((path.to_string_lossy().into_owned(), d)))
}

/// Decode the cached picture and find the softening that keeps `f`'s text readable.
fn fit_picture(f: &ThemeFile, path: &str) -> Result<u8, String> {
    let st = crate::background::picture_stats(path).ok_or("the picture could not be read")?;
    if st.banned > store::BANNED_MAX {
        return Err("the picture has colours Mica does not use".into());
    }
    f.fit_dim(st.p02, st.p98)
        .ok_or_else(|| "text would not be readable over the picture".into())
}

fn own_card() -> Card {
    let path = looks::own_picture(&crate::state::settings());
    let p = pal();
    Card {
        id: OWN.into(),
        name: "Your picture…".into(),
        text: "A picture from your Mac, softened so text stays readable.".into(),
        style: "mica".into(),
        source: Source::BuiltIn,
        dark: p,
        light: p,
        only: Some(p.dark),
        bg: path.map_or(Bg::Plain, Bg::Own),
    }
}

/// A Look's small picture from this Mac: the cached preview, else its cached full picture.
fn local_picture(id: &str, file: Option<&str>) -> Option<Picture> {
    let path = thumb_file(id).filter(|p| p.is_file()).or_else(|| {
        file.and_then(|f| cache_dir().map(|d| d.join(f)))
            .filter(|p| p.is_file())
    })?;
    crate::background::picture_thumb(&path.to_string_lossy(), THUMB_PX)
}

/// The current Look drawn small, for Settings.
pub fn current_preview(mtm: MainThreadMarker, w: f64, h: f64) -> Retained<FlipView> {
    let s = crate::state::settings();
    let id = looks::current_id(&s);
    let card = if let Some(sid) = id.strip_prefix(store::PRESET_PREFIX) {
        store::available(&s)
            .iter()
            .find(|f| f.id == sid)
            .map(|f| store_card(f, None, Source::Installed))
    } else if id == OWN {
        Some(own_card())
    } else {
        looks::find(&id).map(builtin_card)
    };
    let card = card.unwrap_or_else(own_card);
    let pic = match &card.bg {
        Bg::Picture { id, file, .. } => local_picture(id, file.as_deref()),
        Bg::Own(path) => crate::background::picture_thumb(path, THUMB_PX),
        _ => None,
    };
    draw(mtm, &card, w, h, 12.0, pic)
}

fn texture_of(name: &str) -> Option<BackgroundStyle> {
    serde_json::from_value(serde_json::Value::from(name)).ok()
}

fn mix(bg: u32, ink: u32, pct: u32) -> u32 {
    let ch =
        |s: u32| ((((bg >> s) & 255) * (100 - pct) + ((ink >> s) & 255) * pct + 50) / 100) << s;
    ch(16) | ch(8) | ch(0)
}

/// A palette from a Look's bg and ink the way the store Looks derive their other tokens.
fn derived(bg: u32, ink: u32, accent: &str, dark: bool) -> Palette {
    let (acc, on_acc) = store::ACCENTS
        .iter()
        .find(|a| a.0 == accent)
        .map_or((store::ACCENTS[0].1, store::ACCENTS[0].2), |a| (a.1, a.2));
    Palette {
        bg,
        ink,
        mute: mix(bg, ink, 76),
        line: mix(bg, ink, 16),
        soft: mix(bg, ink, 6),
        hov: mix(bg, ink, 11),
        acc,
        on_acc,
        dark,
    }
}

fn base_name(b: &str) -> ThemeName {
    match b {
        "paper" => ThemeName::Paper,
        "classic" => ThemeName::Classic,
        _ => ThemeName::Cinema,
    }
}

fn builtin_card(b: &looks::BuiltIn) -> Card {
    let (dark, light, only, bg) = match b.kind {
        Kind::Theme(t) => {
            let p = crate::theme::of_theme(t);
            let bg = if t.id == "stone" {
                Bg::Surface("rock")
            } else if t.grad != [0; 3] {
                Bg::Gradient(t.grad)
            } else {
                texture_of(t.background).map_or(Bg::Plain, Bg::Texture)
            };
            (p, p, Some(t.dark), bg)
        }
        Kind::Base(base) => {
            let pick = |dark| {
                crate::theme::palette(
                    base_name(base),
                    dark,
                    mica_core::settings::AccentName::Amber,
                )
            };
            (pick(true), pick(false), None, Bg::Plain)
        }
        Kind::Stone(sf) => {
            let k = mica_core::surface::colours(sf.id, "none", false);
            let p = Palette {
                bg: k.bg,
                ink: k.ink,
                mute: k.mute,
                line: k.line,
                soft: k.soft,
                hov: k.hov,
                acc: k.ink,
                on_acc: k.bg,
                dark: !k.light,
            };
            let bg = if mica_core::surface::has_picture(&sf) {
                Bg::Surface(sf.id)
            } else {
                Bg::Plain
            };
            (p, p, Some(!sf.light), bg)
        }
    };
    Card {
        id: b.id.clone(),
        name: b.name.clone(),
        text: b.description.clone(),
        style: b.style.to_owned(),
        source: Source::BuiltIn,
        dark,
        light,
        only,
        bg,
    }
}

fn store_card(f: &ThemeFile, e: Option<&Entry>, source: Source) -> Card {
    let bg = if let Some(i) = &f.image {
        Bg::Picture {
            id: f.id.clone(),
            file: Some(i.clone()),
            dim: f.dim,
        }
    } else if let Some(g) = f.gradient {
        Bg::Gradient(g)
    } else {
        f.background
            .as_deref()
            .and_then(texture_of)
            .map_or(Bg::Plain, Bg::Texture)
    };
    Card {
        id: format!("{}{}", store::PRESET_PREFIX, f.id),
        name: f.name.clone(),
        text: e.map_or_else(
            || "A Look from the store.".into(),
            |e| e.description.clone(),
        ),
        style: e.map_or("calm", |e| e.style.as_str()).to_owned(),
        source,
        dark: crate::theme::of_store(f, true),
        light: crate::theme::of_store(f, false),
        only: f.dark_only,
        bg,
    }
}

fn entry_card(e: &Entry) -> Card {
    let bg = if e.image.is_some() {
        Bg::Picture {
            id: e.id.clone(),
            file: e.image.clone(),
            dim: e.dim.unwrap_or(DIM_GUESS),
        }
    } else if let Some(g) = e.gradient {
        Bg::Gradient(g)
    } else {
        e.background
            .as_deref()
            .and_then(texture_of)
            .map_or(Bg::Plain, Bg::Texture)
    };
    Card {
        id: format!("{}{}", store::PRESET_PREFIX, e.id),
        name: e.name.clone(),
        text: e.description.clone(),
        style: e.style.clone(),
        source: Source::Online,
        dark: derived(e.preview[0], e.preview[1], &e.accent, true),
        light: derived(e.preview[2], e.preview[3], &e.accent, false),
        only: e.dark_only,
        bg,
    }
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
                }
                Err(e) => {
                    eprintln!("mica: look list refused: {e}");
                    *self.ivars().status.borrow_mut() = "The online list could not be read.".into();
                }
            },
            Err(_) => {
                let have = !self.ivars().entries.borrow().is_empty();
                *self.ivars().status.borrow_mut() = if have {
                    "Offline: showing the online list from your last visit.".into()
                } else {
                    "Can't reach the online list right now. Built-in and installed Looks still work."
                        .into()
                };
            }
        }
        self.relayout();
    }

    fn entry(&self, id: &str) -> Option<Entry> {
        self.ivars()
            .entries
            .borrow()
            .iter()
            .chain(store::embedded_entries())
            .find(|e| e.id == id)
            .cloned()
    }

    /// Every Look as a card, built-in first within each style.
    fn all_cards(&self) -> Vec<Card> {
        let s = crate::state::settings();
        let mut v: Vec<Card> = Vec::new();
        v.push(own_card());
        v.extend(looks::builtins().iter().map(builtin_card));
        let have = store::available(&s);
        for f in &have {
            let e = self.entry(&f.id);
            let source = if store::is_embedded(&f.id) {
                Source::BuiltIn
            } else {
                Source::Installed
            };
            v.push(store_card(f, e.as_ref(), source));
        }
        for e in self.ivars().entries.borrow().iter() {
            if !have.iter().any(|f| f.id == e.id) {
                v.push(entry_card(e));
            }
        }
        v
    }

    fn visible_cards(&self) -> Vec<Card> {
        let (q, style, source) = (
            self.ivars().query.borrow().trim().to_lowercase(),
            self.ivars().style.borrow().clone(),
            self.ivars().source.borrow().clone(),
        );
        self.all_cards()
            .into_iter()
            .filter(|c| {
                c.matches(&q)
                    && (style == ALL || looks::style_name(&c.style) == style)
                    && match source.as_str() {
                        "Built in" => c.source == Source::BuiltIn,
                        "Installed" => c.source == Source::Installed,
                        "Online" => c.source == Source::Online,
                        _ => true,
                    }
            })
            .collect()
    }

    fn install_look(&self, id: &str) {
        let Some(sid) = id.strip_prefix(store::PRESET_PREFIX) else {
            return;
        };
        let Some(e) = self.entry(sid) else { return };
        *self.ivars().busy.borrow_mut() = Some(id.to_owned());
        self.ivars().status.borrow_mut().clear();
        self.relayout();
        crate::runtime().spawn(async move {
            let r = download(&e).await;
            crate::on_main(move |_| {
                with_open(|o| o.look_arrived(&e, r));
            });
        });
    }

    fn look_arrived(&self, e: &Entry, r: Result<(ThemeFile, Option<(String, u8)>), String>) {
        *self.ivars().busy.borrow_mut() = None;
        let msg = match r {
            Ok((f, picture)) => {
                let s = crate::state::settings();
                match store::install(&s, &f) {
                    Ok(()) => {
                        looks::keep_own_picture(&s);
                        store::apply(&s, &f, picture.as_ref().map(|(p, d)| (p.as_str(), *d)));
                        changed();
                        String::new()
                    }
                    Err(err) => format!("{} was not installed: {err}", e.name),
                }
            }
            Err(why) => format!("{} was not installed: {why}", e.name),
        };
        *self.ivars().status.borrow_mut() = msg;
        self.relayout();
    }

    /// The flat list of sections and rows for the shown cards.
    fn relayout(&self) {
        let iv = self.ivars();
        let Some(doc) = iv.doc.borrow().clone() else {
            return;
        };
        let cards = self.visible_cards();
        let dw = doc.frame().size.width;
        let cols = (((dw - 2.0 * PAD + GAP) / (260.0 + GAP)).floor() as usize).clamp(1, 4);
        let cw = (dw - 2.0 * PAD - GAP * (cols as f64 - 1.0)) / cols as f64;
        let ch = card_h(cw);
        let mut items = Vec::new();
        let mut shown: Vec<Card> = Vec::new();
        let mut y = 6.0;
        for (sid, sname) in STYLES {
            let group: Vec<&Card> = cards.iter().filter(|c| c.style == sid).collect();
            if group.is_empty() {
                continue;
            }
            items.push(Item::Header(format!("{sname} · {}", group.len()), y));
            y += HEADER_H;
            for chunk in group.chunks(cols) {
                items.push(Item::Row(y, shown.len(), shown.len() + chunk.len()));
                shown.extend(chunk.iter().map(|c| (*c).clone()));
                y += ch + GAP;
            }
            y += 6.0;
        }
        if shown.is_empty() {
            let msg = if iv.entries.borrow().is_empty() && !iv.status.borrow().is_empty() {
                ""
            } else {
                "No Looks match."
            };
            items.push(Item::Header(msg.to_owned(), y));
            y += HEADER_H;
        }
        for (_, v) in iv.live.borrow_mut().drain() {
            v.removeFromSuperview();
        }
        for v in doc.subviews().iter() {
            v.removeFromSuperview();
        }
        iv.cols.set(cols);
        iv.cw.set(cw);
        *iv.shown.borrow_mut() = shown;
        let p = pal();
        for it in &items {
            if let Item::Header(t, hy) = it
                && !t.is_empty()
            {
                let l = label(self.mtm(), t, 14.0, true, p.ink);
                l.setFrame(rect(PAD, *hy + 6.0, dw - 2.0 * PAD, 22.0));
                doc.addSubview(&l);
            }
        }
        *iv.items.borrow_mut() = items;
        doc.setFrameSize(NSSize::new(dw, y + PAD));
        self.set_status_line();
        self.layout_visible();
    }

    fn set_status_line(&self) {
        // The status sits in the header row; it is a plain label rebuilt with the frame.
        if let Some(l) = self.viewWithTag(STATUS_TAG)
            && let Some(t) = l.downcast_ref::<NSTextField>()
        {
            t.setStringValue(&NSString::from_str(&self.ivars().status.borrow()));
        }
    }

    /// Make the cards that intersect the visible area, drop the rest.
    fn layout_visible(&self) {
        let iv = self.ivars();
        let (Some(scroll), Some(doc)) = (iv.scroll.borrow().clone(), iv.doc.borrow().clone())
        else {
            return;
        };
        let vis = scroll.contentView().bounds();
        let (y0, y1) = (vis.origin.y - 300.0, vis.origin.y + vis.size.height + 300.0);
        let (cw, ch) = (iv.cw.get(), card_h(iv.cw.get()));
        let mut want: Vec<(usize, f64, f64)> = Vec::new();
        for it in iv.items.borrow().iter() {
            if let Item::Row(y, a, b) = it
                && *y + ch >= y0
                && *y <= y1
            {
                for i in *a..*b {
                    want.push((i, PAD + (i - a) as f64 * (cw + GAP), *y));
                }
            }
        }
        CATransaction::begin();
        CATransaction::setDisableActions(true);
        let keep: HashSet<usize> = want.iter().map(|w| w.0).collect();
        let stale: Vec<usize> = iv
            .live
            .borrow()
            .keys()
            .copied()
            .filter(|k| !keep.contains(k))
            .collect();
        for k in stale {
            if let Some(v) = iv.live.borrow_mut().remove(&k) {
                v.removeFromSuperview();
            }
        }
        let current = looks::current_id(&crate::state::settings());
        for (i, x, y) in want {
            if iv.live.borrow().contains_key(&i) {
                continue;
            }
            let Some(c) = iv.shown.borrow().get(i).cloned() else {
                continue;
            };
            let v = self.card_view(&c, cw, &current);
            v.setFrame(rect(x, y, cw, ch));
            doc.addSubview(&v);
            iv.live.borrow_mut().insert(i, v);
        }
        CATransaction::commit();
    }

    fn thumb_arrived(&self, id: &str) {
        self.ivars().thumbs_pending.borrow_mut().remove(id);
        let hit: Vec<usize> = self
            .ivars()
            .shown
            .borrow()
            .iter()
            .enumerate()
            .filter(|(_, c)| matches!(&c.bg, Bg::Picture { id: i, .. } if i == id))
            .map(|(i, _)| i)
            .collect();
        for i in hit {
            if let Some(v) = self.ivars().live.borrow_mut().remove(&i) {
                v.removeFromSuperview();
            }
        }
        self.layout_visible();
    }

    /// The small picture for a card: the cached preview, else the cached full picture of an
    /// installed Look, else ask for the preview (a few at a time).
    fn picture_for(
        &self,
        id: &str,
        file: Option<&str>,
    ) -> Option<objc2_core_foundation::CFRetained<objc2_core_graphics::CGImage>> {
        if let Some(img) = local_picture(id, file) {
            return Some(img);
        }
        let entry = self.entry(id)?;
        let t = entry.thumb?;
        let iv = self.ivars();
        let room = iv.thumbs_pending.borrow().len() < THUMBS_AT_ONCE;
        if room && iv.thumbs_pending.borrow_mut().insert(id.to_owned()) {
            let id = id.to_owned();
            crate::runtime().spawn(async move {
                let r = fetch_bytes(&t).await;
                if let Ok(b) = &r
                    && store::check_thumb(b).is_ok()
                    && let Some(p) = thumb_file(&id)
                {
                    if let Some(d) = p.parent() {
                        let _ = std::fs::create_dir_all(d);
                    }
                    let _ = std::fs::write(p, b);
                }
                crate::on_main(move |_| with_open(|o| o.thumb_arrived(&id)));
            });
        }
        None
    }

    fn preview(&self, c: &Card, w: f64, h: f64) -> Retained<FlipView> {
        let pic = match &c.bg {
            Bg::Picture { id, file, .. } => self.picture_for(id, file.as_deref()),
            Bg::Own(path) => crate::background::picture_thumb(path, THUMB_PX),
            _ => None,
        };
        draw(self.mtm(), c, w, h, 0.0, pic)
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
        let w = MAX_W.min(b.size.width - 48.0).max(420.0);
        let h = (b.size.height - 80.0).clamp(320.0, 780.0);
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

        let title = label(mtm, "Looks", 20.0, true, p.ink);
        title.setFrame(rect(PAD, 20.0, 200.0, 28.0));
        panel.addSubview(&title);
        let (name, _) = looks::current_summary(&crate::state::settings());
        let now = label(mtm, &format!("Now: {name}"), 13.0, false, p.mute);
        now.setFrame(rect(PAD + 70.0, 24.0, w - 2.0 * PAD - 200.0, 20.0));
        panel.addSubview(&now);
        let done = text_button(mtm, "Done", Some(self), sel!(done:));
        done.setAttributedTitle(&attributed("Done", 14.0, true, p.ink));
        done.setFrame(rect(w - PAD - 60.0, 20.0, 60.0, 28.0));
        done.setAccessibilityLabel(Some(ns_string!("Close Looks")));
        panel.addSubview(&done);

        let field = NSSearchField::new(mtm);
        field.setFrame(rect(PAD, 62.0, 240.0, 28.0));
        field.setPlaceholderString(Some(ns_string!("Search Looks")));
        field.setAccessibilityLabel(Some(ns_string!("Search Looks")));
        field.setStringValue(&NSString::from_str(&iv.query.borrow()));
        // SAFETY: the overlay outlives its fields.
        unsafe {
            field.setTarget(Some(self.as_ref()));
            field.setAction(Some(sel!(search:)));
        }
        panel.addSubview(&field);
        *iv.field.borrow_mut() = Some(field.clone());

        let popup = |x: f64, w: f64, titles: &[String], cur: &str, label_: &str, action: Sel| {
            let pop = NSPopUpButton::initWithFrame_pullsDown(
                NSPopUpButton::alloc(mtm),
                rect(x, 62.0, w, 28.0),
                false,
            );
            for t in titles {
                pop.addItemWithTitle(&NSString::from_str(t));
            }
            pop.selectItemWithTitle(&NSString::from_str(cur));
            pop.setAccessibilityLabel(Some(&NSString::from_str(label_)));
            // SAFETY: the overlay outlives its controls.
            unsafe {
                pop.setTarget(Some(self.as_ref()));
                pop.setAction(Some(action));
            }
            panel.addSubview(&pop);
        };
        let styles: Vec<String> = std::iter::once(ALL.to_owned())
            .chain(STYLES.iter().map(|s| s.1.to_owned()))
            .collect();
        popup(
            PAD + 252.0,
            150.0,
            &styles,
            &iv.style.borrow(),
            "Style",
            sel!(style:),
        );
        let sources: Vec<String> = SOURCES.iter().map(|s| (*s).to_owned()).collect();
        popup(
            PAD + 414.0,
            130.0,
            &sources,
            &iv.source.borrow(),
            "Show",
            sel!(source:),
        );
        let status = label(mtm, &iv.status.borrow(), 12.0, false, p.mute);
        status.setTag(STATUS_TAG);
        let sx = PAD + 556.0;
        status.setFrame(rect(sx, 66.0, (w - PAD - sx).max(120.0), 20.0));
        panel.addSubview(&status);

        let top = 106.0;
        let scroll = NSScrollView::new(mtm);
        scroll.setFrame(rect(0.0, top, w, h - top));
        scroll.setHasVerticalScroller(true);
        scroll.setDrawsBackground(false);
        scroll.setAccessibilityLabel(Some(ns_string!("Looks")));
        let doc = flip(mtm, None, 0.0);
        doc.setFrame(rect(0.0, 0.0, w - 16.0, 100.0));
        scroll.setDocumentView(Some(&doc));
        panel.addSubview(&scroll);
        let clip = scroll.contentView();
        clip.setPostsBoundsChangedNotifications(true);
        let weak = Weak::new(self);
        let block = RcBlock::new(move |_n: NonNull<NSNotification>| {
            if let Some(o) = weak.load() {
                guard(|| o.layout_visible());
            }
        });
        if let Some(old) = iv.observer.take() {
            // SAFETY: the token came from addObserverForName on the default centre.
            unsafe { NSNotificationCenter::defaultCenter().removeObserver(old.as_ref()) };
        }
        // SAFETY: the block runs on the posting (main) thread and only touches main-thread
        // views through a weak reference.
        let token = unsafe {
            NSNotificationCenter::defaultCenter().addObserverForName_object_queue_usingBlock(
                Some(NSViewBoundsDidChangeNotification),
                Some(&clip),
                None,
                &block,
            )
        };
        *iv.observer.borrow_mut() = Some(token);
        *iv.scroll.borrow_mut() = Some(scroll);
        *iv.doc.borrow_mut() = Some(doc);
        *iv.panel.borrow_mut() = Some(panel);
        self.relayout();
        if had_focus && let Some(w) = self.window() {
            w.makeFirstResponder(Some(&field));
            if let Some(ed) = field.currentEditor() {
                ed.setSelectedRange(NSRange::new(field.stringValue().length(), 0));
            }
        }
    }

    fn card_view(&self, c: &Card, w: f64, current: &str) -> Retained<FlipView> {
        let mtm = self.mtm();
        let p = pal();
        let v = flip(mtm, Some(p.soft), 12.0);
        v.setAccessibilityLabel(Some(&NSString::from_str(&c.name)));
        let ph = preview_h(w);
        let pv = self.preview(c, w, ph);
        v.addSubview(&pv);

        let name = label(mtm, &c.name, 14.0, true, p.ink);
        name.setFrame(rect(12.0, ph + 10.0, w - 100.0, 20.0));
        v.addSubview(&name);
        let src = label(mtm, c.source.name(), 11.0, false, p.mute);
        src.setAlignment(NSTextAlignment::Right);
        src.setFrame(rect(w - 92.0, ph + 12.0, 80.0, 16.0));
        v.addSubview(&src);
        let text = wrapping(mtm, &c.text, 12.0, false, p.mute, 2);
        text.setFrame(rect(12.0, ph + 32.0, w - 24.0, 32.0));
        v.addSubview(&text);

        let busy = self.ivars().busy.borrow().as_deref() == Some(c.id.as_str());
        let applied = c.id == current;
        let own_ready = c.id == OWN && looks::own_picture(&crate::state::settings()).is_some();
        let mut buttons: Vec<(&str, Option<Sel>, bool)> = Vec::new();
        match (c.source, c.id.as_str()) {
            (_, OWN) => {
                if applied {
                    buttons.push(("Applied", None, false));
                    buttons.push(("Choose another…", Some(sel!(choose:)), false));
                } else if own_ready {
                    buttons.push(("Apply", Some(sel!(apply:)), true));
                    buttons.push(("Choose…", Some(sel!(choose:)), false));
                } else {
                    buttons.push(("Choose…", Some(sel!(choose:)), true));
                }
            }
            (Source::Online, _) if busy => buttons.push(("Installing…", None, false)),
            (Source::Online, _) => buttons.push(("Install", Some(sel!(install:)), true)),
            _ if applied => buttons.push(("Applied", None, false)),
            _ => buttons.push(("Apply", Some(sel!(apply:)), true)),
        }
        if c.source == Source::Installed {
            buttons.push(("Remove", Some(sel!(remove:)), false));
        }
        let mut x = 12.0;
        let by = ph + TEXT_H - 38.0;
        for (title, action, primary) in &buttons {
            let bw = if title.chars().count() > 9 {
                124.0
            } else {
                84.0
            };
            let (fg, fill) = if *primary {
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
            b.setFrame(rect(x, by, bw, 26.0));
            b.setWantsLayer(true);
            if let Some(l) = b.layer() {
                l.setCornerRadius(13.0);
                l.setBackgroundColor(Some(
                    &color(if action.is_none() { p.line } else { fill }).CGColor(),
                ));
            }
            b.setIdentifier(Some(&NSString::from_str(&c.id)));
            b.setEnabled(action.is_some());
            b.setAccessibilityLabel(Some(&NSString::from_str(&format!("{title} {}", c.name))));
            v.addSubview(&b);
            x += bw + 8.0;
        }
        // One click on the picture does the main thing.
        if let Some((_, Some(a), _)) = buttons.first() {
            let hit = text_button(mtm, "", Some(self), *a);
            hit.setFrame(rect(0.0, 0.0, w, ph));
            hit.setIdentifier(Some(&NSString::from_str(&c.id)));
            hit.setAccessibilityLabel(Some(&NSString::from_str(&format!(
                "{} {}",
                buttons[0].0, c.name
            ))));
            v.addSubview(&hit);
        }
        if applied {
            v.setWantsLayer(true);
            if let Some(l) = v.layer() {
                l.setBorderWidth(2.0);
                l.setBorderColor(Some(&color(p.ink).CGColor()));
            }
        }
        v
    }
}

type Picture = objc2_core_foundation::CFRetained<objc2_core_graphics::CGImage>;

/// The Look drawn small: its background, with a mini window in its colours over it.
/// `pic` is the small picture for a Look that has one.
fn draw(
    mtm: MainThreadMarker,
    c: &Card,
    w: f64,
    h: f64,
    radius: f64,
    pic: Option<Picture>,
) -> Retained<FlipView> {
    let q = c.palette();
    let root = flip(mtm, Some(q.bg), radius);
    root.setFrame(rect(0.0, 0.0, w, h));
    root.setWantsLayer(true);
    let Some(rl) = root.layer() else { return root };
    let image = |img: &objc2_core_foundation::CFRetained<objc2_core_graphics::CGImage>,
                 stretch: bool| {
        let l = CALayer::new();
        l.setFrame(rl.bounds());
        // SAFETY: framework constants, only read; a CGImage is valid layer contents.
        unsafe {
            l.setContentsGravity(if stretch {
                objc2_quartz_core::kCAGravityResize
            } else {
                objc2_quartz_core::kCAGravityResizeAspectFill
            });
            l.setContents(Some(&*(&**img as *const _ as *const AnyObject)));
        }
        rl.addSublayer(&l);
    };
    let mut backed = true;
    match &c.bg {
        Bg::Plain => backed = false,
        Bg::Texture(style) => {
            match crate::background::swatch(*style, q, [0; 3], "rock", 240, 150) {
                Some(img) => image(&img, false),
                None => backed = false,
            }
        }
        Bg::Gradient(g) => {
            match crate::background::swatch(BackgroundStyle::Gradient, q, *g, "", 0, 0) {
                Some(img) => image(&img, true),
                None => backed = false,
            }
        }
        Bg::Surface(id) => {
            match crate::background::swatch(BackgroundStyle::Rock, q, [0; 3], id, 0, 0) {
                Some(img) => image(&img, false),
                None => backed = false,
            }
        }
        Bg::Own(_) => match &pic {
            Some(img) => image(img, false),
            None => backed = false,
        },
        Bg::Picture { dim, .. } => match &pic {
            Some(img) => {
                image(img, false);
                let fade = CALayer::new();
                fade.setFrame(rl.bounds());
                let to = if q.dark { 0x000000 } else { 0xFFFFFF };
                fade.setBackgroundColor(Some(&color_a(to, f64::from(*dim) / 100.0).CGColor()));
                rl.addSublayer(&fade);
            }
            None => backed = false,
        },
    }
    let alpha = if backed { PANEL } else { 1.0 };
    let add = |x: f64, y: f64, bw: f64, bh: f64, fill: u32, a: f64, r: f64| {
        let l = CALayer::new();
        l.setFrame(objc2_core_foundation::CGRect::new(
            objc2_core_foundation::CGPoint::new(x * w, y * h),
            objc2_core_foundation::CGSize::new(bw * w, bh * h),
        ));
        l.setBackgroundColor(Some(&color_a(fill, a).CGColor()));
        l.setCornerRadius(r);
        rl.addSublayer(&l);
    };
    add(0.05, 0.12, 0.17, 0.76, q.soft, alpha, 6.0);
    for i in 0..3 {
        add(
            0.075,
            0.2 + f64::from(i) * 0.1,
            0.11,
            0.04,
            q.mute,
            0.55,
            2.0,
        );
    }
    add(0.28, 0.4, 0.3, 0.05, q.mute, 0.8, 2.0);
    for i in 0..3 {
        add(
            0.28 + f64::from(i) * 0.235,
            0.54,
            0.21,
            0.32,
            q.soft,
            alpha,
            5.0,
        );
    }
    add(0.90, 0.14, 0.04, 0.07, q.acc, 1.0, 5.0);
    let aa = label(mtm, "Aa", 22.0, true, q.ink);
    aa.setFrame(rect(0.28 * w, 0.12 * h, 80.0, 30.0));
    root.addSubview(&aa);
    root
}

const STATUS_TAG: isize = 7301;

fn preview_h(w: f64) -> f64 {
    (w * 0.58).round()
}

fn card_h(w: f64) -> f64 {
    preview_h(w) + TEXT_H
}

/// Apply a Look by id ("store:<id>" for a store Look, "own" for the user's picture).
/// Everything that shows the Look follows the settings change.
pub fn apply(id: &str) {
    let s = crate::state::settings();
    looks::keep_own_picture(&s);
    if let Some(sid) = id.strip_prefix(store::PRESET_PREFIX) {
        if let Some(f) = store::available(&s).into_iter().find(|f| f.id == sid) {
            apply_store(&f);
        }
        return;
    }
    if id == OWN {
        if let Some(path) = looks::own_picture(&s) {
            let bright = crate::background::picture_brightness(&path).unwrap_or(60);
            mica_core::surface::apply_picture(&s, &path, bright);
        }
    } else {
        looks::apply(&s, id);
    }
    applied();
}

fn applied() {
    changed();
    with_open(Overlay::relayout);
}

/// Apply an installed store Look; its picture comes from the cache, or is fetched again if
/// the cache folder was cleared.
fn apply_store(f: &ThemeFile) {
    let s = crate::state::settings();
    let Some(img) = &f.image else {
        store::apply(&s, f, None);
        return applied();
    };
    let cached = cache_dir()
        .map(|d| d.join(img).to_string_lossy().into_owned())
        .filter(|p| mica_core::look::is_readable_image(p));
    if let Some(p) = &cached
        && let Ok(dim) = fit_picture(f, p)
    {
        store::apply(&s, f, Some((p, dim)));
        return applied();
    }
    let f = f.clone();
    crate::runtime().spawn(async move {
        let r = prepare(&f, None).await;
        crate::on_main(move |_| match r {
            Ok(Some((path, dim))) => {
                store::apply(&crate::state::settings(), &f, Some((&path, dim)));
                applied();
            }
            Ok(None) => {}
            Err(why) => say(&format!("{} was not applied: {why}", f.name)),
        });
    });
}

/// A line for the user: in the store's status row if it is open, else a toast.
fn say(msg: &str) {
    if OPEN.with(|o| o.borrow().is_some()) {
        with_open(|o| {
            *o.ivars().status.borrow_mut() = msg.to_owned();
            o.relayout();
        });
    } else {
        crate::with_app(|d| d.toast(msg));
    }
}

/// Fetch a Look's file, its picture and preview, and check all of it.
async fn download(e: &Entry) -> Result<(ThemeFile, Option<(String, u8)>), String> {
    let bytes = fetch_bytes(&e.file()).await?;
    let f = store::validate(&bytes).map_err(|err| err.to_string())?;
    if f.id != e.id {
        return Err("the file is for another Look.".into());
    }
    let picture = prepare(&f, e.thumb.as_deref()).await?;
    Ok((f, picture))
}

fn remove_look(id: &str) {
    let Some(sid) = id.strip_prefix(store::PRESET_PREFIX) else {
        return;
    };
    let s = crate::state::settings();
    let file = store::installed(&s)
        .into_iter()
        .find(|f| f.id == sid)
        .and_then(|f| f.image);
    store::remove(&s, sid);
    if let Some(dir) = cache_dir() {
        if let Some(img) = file {
            let _ = std::fs::remove_file(dir.join(img));
        }
        if let Some(t) = thumb_file(sid) {
            let _ = std::fs::remove_file(t);
        }
    }
    changed();
}

/// `themes:store`, `themes:install:ID`, `themes:apply:ID`, `themes:remove:ID`,
/// `themes:search:text`, `themes:style:Name`, `themes:source:Name`, `themes:scroll:Y`,
/// `themes:close`: steps for hidden test runs.
#[cfg(feature = "test-hooks")]
pub fn test_step(mtm: MainThreadMarker, what: &str) {
    match what.split_once(':') {
        None if what == "store" => toggle(mtm),
        None => close(),
        Some(("install", id)) => {
            with_open(|o| o.install_look(&format!("{}{id}", store::PRESET_PREFIX)))
        }
        Some(("apply", id)) => apply(id),
        Some(("remove", id)) => {
            remove_look(&format!("{}{id}", store::PRESET_PREFIX));
            with_open(Overlay::relayout);
        }
        Some(("search", q)) => with_open(|o| {
            *o.ivars().query.borrow_mut() = q.to_owned();
            o.build();
        }),
        Some(("style", n)) => with_open(|o| {
            *o.ivars().style.borrow_mut() = n.to_owned();
            o.build();
        }),
        Some(("source", n)) => with_open(|o| {
            *o.ivars().source.borrow_mut() = n.to_owned();
            o.build();
        }),
        Some(("scroll", y)) => with_open(|o| {
            if let (Some(s), Ok(y)) = (o.ivars().scroll.borrow().as_ref(), y.parse::<f64>()) {
                s.contentView().scrollToPoint(NSPoint::new(0.0, y));
                s.reflectScrolledClipView(&s.contentView());
            }
        }),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn every_shipped_picture_decodes_stays_in_the_allowed_hues_and_keeps_text_readable() {
        use mica_core::themestore as store;
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../themes");
        let mut pictures = 0;
        for e in std::fs::read_dir(&dir).expect("themes/").flatten() {
            let p = e.path();
            if p.extension().is_none_or(|x| x != "json") || p.ends_with("index.json") {
                continue;
            }
            let f = store::validate(&std::fs::read(&p).expect("read")).expect("valid");
            let Some(img) = &f.image else { continue };
            pictures += 1;
            let path = dir.join(img).to_string_lossy().into_owned();
            let st = crate::background::picture_stats(&path)
                .unwrap_or_else(|| panic!("{}: the picture does not decode", f.id));
            assert!(
                st.banned <= store::BANNED_MAX,
                "{}: {:.1}% banned hues",
                f.id,
                st.banned * 100.0
            );
            assert_eq!(
                f.fit_dim(st.p02, st.p98),
                Some(f.dim),
                "{}: its own softening ({}) does not keep text readable (p02 {}, p98 {})",
                f.id,
                f.dim,
                st.p02,
                st.p98
            );
            let thumb = dir.join("thumbs").join(format!("{}.jpg", f.id));
            assert!(
                crate::background::picture_thumb(&thumb.to_string_lossy(), 640).is_some(),
                "{}: the preview does not decode",
                f.id
            );
        }
        assert!(pictures >= 20, "{pictures} pictures");
    }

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
