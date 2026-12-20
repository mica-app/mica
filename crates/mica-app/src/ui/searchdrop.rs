//! The glass search bar as YouTube's search box: a real field in place, and while it has
//! focus a glass list under it with recent searches, then suggestions as you type.
//! Return shows YouTube results; nothing else opens. The rows come from
//! `mica_core::searchbox` (pure, tested); this file draws them and moves the selection.
//! The list is a fixed pool of row views that is rewritten in place, so typing never
//! rebuilds or flickers it. Suggestions are asked for on every letter (the previous
//! request is cancelled, older answers are dropped) and the list that is on screen stays
//! until the new one replaces it.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;

use mica_core::searchbox::{self as sb, Act, Entry, Inputs, Kind};
use mica_core::settings::{PrivateSession, SearchSuggestionsOnline};
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, Sel};
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};

use super::searchbar::{self, SearchBar};
use super::*;

const ROW_H: f64 = 44.0;
const POOL: usize = sb::MAX_ROWS + 2;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Mode {
    /// Home: Return searches YouTube.
    Home,
    /// A list page: typing filters it and the first row offers a YouTube search.
    Filter,
    /// The results page: the words stay and can be changed.
    Results,
}

struct RowViews {
    view: Retained<FlipView>,
    icon: Retained<NSImageView>,
    text: Retained<NSTextField>,
    hit: Retained<NSButton>,
    remove: Retained<NSButton>,
}

#[derive(Default)]
struct State {
    mode: Option<Mode>,
    field: Option<Retained<NSTextField>>,
    anchor: Option<Retained<NSView>>,
    clear: Option<Retained<NSButton>>,
    panel: Option<Retained<FlipView>>,
    rows: Vec<RowViews>,
    entries: Vec<Entry>,
    sel: Option<usize>,
    /// What the person typed, kept while the arrows put other words in the field.
    typed: String,
    recents: Vec<String>,
    own: Vec<String>,
    cache: HashMap<String, Vec<String>>,
    last: (String, Vec<String>),
    seq: u64,
    task: Option<tokio::task::AbortHandle>,
    open: bool,
}

thread_local! {
    static ST: RefCell<State> = RefCell::new(State::default());
    static CTL: RefCell<Option<Retained<Ctl>>> = const { RefCell::new(None) };
    static FOCUS_NEXT: Cell<bool> = const { Cell::new(false) };
}

/// A profile switch: recent searches, suggestions and what was typed belong to the profile
/// left (the views go with the window's rebuild).
pub(crate) fn reset() {
    ST.with_borrow_mut(|s| {
        if let Some(t) = s.task.take() {
            t.abort();
        }
        *s = State::default();
    });
}

#[cfg(test)]
pub(crate) fn test_fill() {
    ST.with_borrow_mut(|s| {
        s.recents.push("a".into());
        s.cache.insert("a".into(), vec!["b".into()]);
    });
}

#[cfg(test)]
pub(crate) fn test_holds() -> bool {
    ST.with_borrow(|s| !s.recents.is_empty() || !s.cache.is_empty())
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "MicaSearchDrop"]
    #[ivars = ()]
    struct Ctl;

    unsafe impl NSObjectProtocol for Ctl {}

    unsafe impl NSTextFieldDelegate for Ctl {}

    unsafe impl NSControlTextEditingDelegate for Ctl {
        #[unsafe(method(controlTextDidBeginEditing:))]
        fn began(&self, _n: &NSNotification) {
            crate::guard(|| begin(self.mtm()))
        }

        #[unsafe(method(controlTextDidChange:))]
        fn changed(&self, _n: &NSNotification) {
            crate::guard(typed_changed)
        }

        #[unsafe(method(controlTextDidEndEditing:))]
        fn ended(&self, _n: &NSNotification) {
            crate::guard(close)
        }

        #[unsafe(method(control:textView:doCommandBySelector:))]
        fn command(&self, _c: &NSControl, _t: &NSTextView, cmd: Sel) -> bool {
            crate::guard(|| on_command(cmd))
        }
    }

    impl Ctl {
        #[unsafe(method(dropRow:))]
        fn drop_row(&self, b: Option<&NSButton>) {
            crate::guard(|| {
                if let Some(i) = b.map(|b| b.tag() as usize) {
                    choose(Some(i));
                }
            })
        }

        #[unsafe(method(dropRemove:))]
        fn drop_remove(&self, b: Option<&NSButton>) {
            crate::guard(|| {
                if let Some(i) = b.map(|b| b.tag() as usize) {
                    remove_recent(i);
                }
            })
        }

        #[unsafe(method(searchGo:))]
        fn go(&self, _s: Option<&AnyObject>) {
            crate::guard(|| choose(None))
        }
    }
);

fn ctl(mtm: MainThreadMarker) -> Retained<Ctl> {
    CTL.with(|c| {
        c.borrow_mut()
            .get_or_insert_with(|| {
                let o = Ctl::alloc(mtm).set_ivars(());
                // SAFETY: `init` on a freshly allocated object of this class.
                unsafe { msg_send![super(o), init] }
            })
            .clone()
    })
}

/// Make `bar` a YouTube-style search box for `mode`.
pub(crate) fn attach(mtm: MainThreadMarker, bar: &SearchBar, mode: Mode) {
    let c = ctl(mtm);
    // SAFETY: the controller lives for the whole run (kept in CTL).
    unsafe {
        bar.field
            .setDelegate(Some(objc2::runtime::ProtocolObject::from_ref(&*c)))
    };
    bar.enable_go(Some(&c));
    let hint = match mode {
        Mode::Home | Mode::Results => "Search YouTube",
        Mode::Filter => "Search YouTube, or filter this page",
    };
    bar.field
        .setPlaceholderAttributedString(Some(&attributed(hint, 15.0, false, pal().mute)));
    bar.field
        .setAccessibilityLabel(Some(&NSString::from_str(hint)));
    ST.with_borrow_mut(|s| {
        if s.field
            .as_ref()
            .is_none_or(|f| !std::ptr::eq(&**f, &*bar.field))
        {
            s.field = Some(bar.field.clone());
            s.anchor = Some(Retained::into_super(bar.root.clone()));
        }
        s.clear = Some(bar.clear.clone());
        s.mode = Some(mode);
    });
}

/// Show the page's own words in a results bar (not while the person is typing in it).
pub(crate) fn show_query(bar: &SearchBar, q: &str) {
    if bar.field.currentEditor().is_some() || bar.text() == q {
        return;
    }
    bar.field.setStringValue(&NSString::from_str(q));
    bar.set_clear_visible(!q.is_empty());
}

/// Put the cursor in the bar once it exists (the Search item opens an empty results page).
pub(crate) fn focus_next() {
    FOCUS_NEXT.set(true);
}

pub(crate) fn focus_if_asked(d: &Delegate, bar: &SearchBar) {
    if FOCUS_NEXT.replace(false)
        && let Some(w) = d.ivars().window.get()
    {
        w.makeFirstResponder(Some(&bar.field));
    }
}

fn mode() -> Mode {
    ST.with_borrow(|s| s.mode.unwrap_or(Mode::Home))
}

fn field_text() -> String {
    ST.with_borrow(|s| s.field.as_ref().map(|f| f.stringValue().to_string()))
        .unwrap_or_default()
}

fn begin(mtm: MainThreadMarker) {
    let recents = crate::state::read_now(|s| s.recent_searches("", 30)).unwrap_or_default();
    let subs: Vec<String> = crate::state::read_now(|s| s.subscriptions())
        .unwrap_or_default()
        .into_iter()
        .map(|c| c.title)
        .collect();
    ST.with_borrow_mut(|s| {
        s.recents = recents;
        s.own = subs;
        s.typed = String::new();
        s.sel = None;
    });
    typed_changed();
    let _ = mtm;
}

/// Never in a private session: each letter goes to YouTube.
fn suggestions_on() -> bool {
    crate::state::get::<SearchSuggestionsOnline>() && !crate::state::get::<PrivateSession>()
}

/// A key changed the words: rewrite the list from what is known, then ask for more.
fn typed_changed() {
    let text = field_text();
    ST.with_borrow_mut(|s| {
        s.typed = text.clone();
        s.sel = None;
    });
    // The page filter follows every key.
    if mode() == Mode::Filter {
        crate::with_app(|d| d.filter_text_changed());
    }
    ST.with_borrow(|s| {
        if let Some(c) = &s.clear {
            c.setHidden(text.is_empty());
        }
    });
    rewrite();
    ask(&text);
}

/// Rewrite the rows from what is known, in this call. The key press to the new list
/// stays well under one frame.
fn rewrite() {
    let on = suggestions_on();
    let typed = ST.with_borrow(|s| s.typed.trim().to_owned());
    let own = if !on && !typed.is_empty() {
        own_matches(&typed)
    } else {
        Vec::new()
    };
    let m = mode();
    let entries = ST.with_borrow(|s| {
        // Until the answer for these words is here, what still fits of the last one.
        let low = typed.to_lowercase();
        let suggestions = s.cache.get(&low).cloned().unwrap_or_else(|| {
            let fits = |t: &&String| t.to_lowercase().contains(&low);
            s.last.1.iter().filter(fits).cloned().collect()
        });
        sb::entries(&Inputs {
            typed: &typed,
            recents: &s.recents,
            suggestions: &suggestions,
            own: if on { &[] } else { &own },
            suggestions_on: on,
            filter_page: m == Mode::Filter,
            // Only searches in this list, as on YouTube; Settings > Home adds categories.
            offer_add: false,
        })
    });
    let keep = ST.with_borrow(|s| {
        s.sel
            .and_then(|i| s.entries.get(i).cloned().zip(Some(i)))
            .and_then(|(e, i)| entries.get(i).filter(|n| **n == e).map(|_| i))
    });
    ST.with_borrow_mut(|s| {
        s.entries = entries;
        s.sel = keep;
    });
    paint();
}

fn own_matches(typed: &str) -> Vec<String> {
    let mut out: Vec<String> = ST.with_borrow(|s| {
        s.own
            .iter()
            .filter(|t| t.to_lowercase().contains(&typed.to_lowercase()))
            .take(4)
            .cloned()
            .collect()
    });
    if let Some(h) = crate::state::read_now(|s| s.search_history_entries(typed, 3)) {
        out.extend(h.into_iter().map(|r| r.title));
    }
    out
}

/// Ask YouTube for suggestions of the words as they are now (when the setting allows).
fn ask(text: &str) {
    let q = text.trim().to_owned();
    if q.is_empty() || !suggestions_on() {
        return;
    }
    let (seq, known) = ST.with_borrow_mut(|s| {
        if let Some(t) = s.task.take() {
            t.abort();
        }
        s.seq += 1;
        (s.seq, s.cache.contains_key(&q.to_lowercase()))
    });
    if known {
        return;
    }
    let h = crate::runtime().spawn(async move {
        let r = crate::data::online_suggestions(&q).await;
        crate::on_main(move |_| arrived(seq, q, r));
    });
    ST.with_borrow_mut(|s| s.task = Some(h.abort_handle()));
}

fn arrived(seq: u64, q: String, list: Vec<String>) {
    let now = ST.with_borrow(|s| s.seq == seq && s.typed.trim() == q);
    if !now {
        return;
    }
    ST.with_borrow_mut(|s| {
        s.cache.insert(q.to_lowercase(), list.clone());
        s.last = (q, list);
    });
    rewrite();
}

// ---- Drawing ----

fn build_panel(mtm: MainThreadMarker) {
    let panel = flip(mtm, None, 0.0);
    searchbar::glass_layer(&panel, 22.0);
    // More solid than the bars: the list sits over text and pictures and must stay readable.
    if let Some(l) = panel.layer() {
        l.setBackgroundColor(Some(&color_a(pal().bg, 0.95).CGColor()));
    }
    panel.setAccessibilityRole(Some(unsafe { NSAccessibilityListRole }));
    panel.setAccessibilityLabel(Some(ns_string!("Search suggestions")));
    let c = ctl(mtm);
    let mut rows = Vec::new();
    for i in 0..POOL {
        let view = flip(mtm, None, 12.0);
        let icon = NSImageView::new(mtm);
        icon.setContentTintColor(Some(&color_a(pal().ink, 0.65)));
        icon.setAccessibilityElement(false);
        let text = label(mtm, "", 15.0, false, pal().ink);
        let hit = text_button(mtm, "", Some(&c), sel!(dropRow:));
        hit.setTransparent(true);
        // A row that took the focus would close the list before its click counted.
        hit.setRefusesFirstResponder(true);
        hit.setTag(i as isize);
        let remove = text_button(mtm, "", Some(&c), sel!(dropRemove:));
        remove.setImage(
            NSImage::imageWithSystemSymbolName_accessibilityDescription(
                ns_string!("xmark"),
                Some(ns_string!("Remove this search")),
            )
            .as_deref(),
        );
        remove.setContentTintColor(Some(&color_a(pal().ink, 0.6)));
        remove.setTag(i as isize);
        remove.setRefusesFirstResponder(true);
        remove.setToolTip(Some(ns_string!("Remove from recent searches")));
        for v in [
            icon.as_ref() as &NSView,
            &text,
            hit.as_ref(),
            remove.as_ref(),
        ] {
            view.addSubview(v);
        }
        view.setHidden(true);
        panel.addSubview(&view);
        rows.push(RowViews {
            view,
            icon,
            text,
            hit,
            remove,
        });
    }
    ST.with_borrow_mut(|s| {
        s.panel = Some(panel);
        s.rows = rows;
    });
}

fn paint() {
    let mtm = MainThreadMarker::new().expect("main thread");
    let n = ST.with_borrow(|s| s.entries.len());
    if n == 0 {
        close_panel();
        return;
    }
    if ST.with_borrow(|s| s.panel.is_none()) {
        build_panel(mtm);
    }
    let p = pal();
    ST.with_borrow_mut(|s| {
        let (Some(panel), Some(anchor)) = (s.panel.clone(), s.anchor.clone()) else {
            return;
        };
        let Some(root) = crate::with_app_ref(|d| d.views().root.clone()) else {
            return;
        };
        // The bar's place in the window, every time, so a moved or resized bar is followed.
        // SAFETY: a plain superview read on the main thread.
        let Some(sup) = (unsafe { anchor.superview() }) else {
            return;
        };
        let bar = root.convertRect_fromView(anchor.frame(), Some(&sup));
        let h = 12.0 + n as f64 * ROW_H;
        panel.setFrame(rect(
            bar.origin.x,
            bar.origin.y + bar.size.height + 6.0,
            bar.size.width,
            h,
        ));
        let was_open = s.open;
        if panel.superview_is_none() {
            root.addSubview(&panel);
        }
        for (i, r) in s.rows.iter().enumerate() {
            let Some(e) = s.entries.get(i) else {
                r.view.setHidden(true);
                continue;
            };
            r.view.setHidden(false);
            r.view.setFrame(rect(
                8.0,
                6.0 + i as f64 * ROW_H,
                bar.size.width - 16.0,
                ROW_H,
            ));
            let (sym, text, strong) = match e.kind {
                Kind::Recent => ("clock", e.text.clone(), false),
                Kind::Suggestion | Kind::Own => ("magnifyingglass", e.text.clone(), false),
                Kind::SearchPage => (
                    "magnifyingglass",
                    format!("Search YouTube for “{}”", e.text),
                    false,
                ),
                Kind::AddHome => ("plus", format!("Add {} to Home", e.text), false),
                Kind::TurnOn => (
                    "info.circle",
                    "Turn on suggestions. This sends what you type to YouTube.".to_owned(),
                    false,
                ),
            };
            r.icon.setImage(
                NSImage::imageWithSystemSymbolName_accessibilityDescription(
                    &NSString::from_str(sym),
                    None,
                )
                .as_deref(),
            );
            r.icon.setFrame(rect(14.0, 12.0, 20.0, 20.0));
            let quiet = matches!(e.kind, Kind::TurnOn | Kind::AddHome);
            r.text.setAttributedStringValue(&attributed(
                &text,
                if quiet { 13.0 } else { 15.0 },
                strong,
                if quiet { p.mute } else { p.ink },
            ));
            let rw = bar.size.width - 16.0;
            let rm = e.kind == Kind::Recent;
            r.text.setFrame(rect(
                46.0,
                11.0,
                rw - 46.0 - if rm { 50.0 } else { 14.0 },
                20.0,
            ));
            r.hit
                .setFrame(rect(0.0, 0.0, rw - if rm { 44.0 } else { 0.0 }, ROW_H));
            r.hit
                .setAccessibilityLabel(Some(&NSString::from_str(&text)));
            r.remove.setHidden(!rm);
            r.remove.setFrame(rect(rw - 40.0, 6.0, 32.0, 32.0));
            r.remove
                .setAccessibilityLabel(Some(&NSString::from_str(&format!(
                    "Remove {} from recent searches",
                    e.text
                ))));
            if let Some(l) = r.view.layer() {
                l.setBackgroundColor(
                    (s.sel == Some(i))
                        .then(|| color_a(p.ink, 0.12).CGColor())
                        .as_deref(),
                );
            }
        }
        s.open = true;
        if !was_open && let (Some(l), false) = (panel.layer(), crate::startup::reduce_motion()) {
            motion::animate(&l, "opacity", 0.0, 1.0, motion::POINT_SECS);
        }
    });
}

trait SuperNone {
    fn superview_is_none(&self) -> bool;
}

impl SuperNone for FlipView {
    fn superview_is_none(&self) -> bool {
        // SAFETY: a plain superview read on the main thread.
        unsafe { self.superview() }.is_none()
    }
}

fn close_panel() {
    ST.with_borrow_mut(|s| {
        s.open = false;
        if let Some(p) = &s.panel {
            p.removeFromSuperview();
        }
        s.sel = None;
    });
}

/// A press anywhere outside the bar and its list leaves the search; the press still counts.
pub(crate) fn pressed(e: &NSEvent) {
    let Some((field, anchor, panel)) = ST.with_borrow(|s| {
        let f = s.field.clone().filter(|f| f.currentEditor().is_some())?;
        Some((f, s.anchor.clone(), s.panel.clone()))
    }) else {
        return;
    };
    let Some(w) = field
        .window()
        .filter(|w| w.windowNumber() == e.windowNumber())
    else {
        return;
    };
    let Some(hit) = w
        .contentView()
        .and_then(|c| c.hitTest(e.locationInWindow()))
    else {
        return;
    };
    let inside = anchor.is_some_and(|a| hit.isDescendantOf(&a))
        || panel.is_some_and(|p| hit.isDescendantOf(&p));
    if !inside {
        w.makeFirstResponder(None);
    }
}

/// Close the list (not the field): Escape, a search, losing focus.
pub(crate) fn close() {
    ST.with_borrow_mut(|s| {
        if let Some(t) = s.task.take() {
            t.abort();
        }
        s.seq += 1;
    });
    close_panel();
}

// ---- Keys and choices ----

fn on_command(cmd: Sel) -> bool {
    if cmd == sel!(moveDown:) || cmd == sel!(moveUp:) {
        move_selection(if cmd == sel!(moveDown:) { 1 } else { -1 });
        return true;
    }
    if cmd == sel!(insertNewline:) {
        let sel = ST.with_borrow(|s| s.sel);
        choose(sel);
        return true;
    }
    if cmd == sel!(cancelOperation:) {
        if ST.with_borrow(|s| s.open) {
            close_panel();
        } else if let Some(w) = crate::with_app_ref(|d| d.ivars().window.get().cloned()).flatten() {
            w.makeFirstResponder(None);
        }
        return true;
    }
    false
}

fn move_selection(d: isize) {
    if !ST.with_borrow(|s| s.open) {
        rewrite();
    }
    let (n, cur) = ST.with_borrow(|s| (s.entries.len(), s.sel));
    let next = sb::step(cur, d, n);
    let text = ST.with_borrow_mut(|s| {
        s.sel = next;
        match next.and_then(|i| s.entries.get(i)) {
            Some(e) if !matches!(e.kind, Kind::AddHome | Kind::TurnOn) => Some(e.text.clone()),
            Some(_) => None,
            None => Some(s.typed.clone()),
        }
    });
    if let Some(t) = text
        && let Some(f) = ST.with_borrow(|s| s.field.clone())
    {
        f.setStringValue(&NSString::from_str(&t));
        if let Some(ed) = f.currentEditor() {
            let end = t.encode_utf16().count();
            ed.setSelectedRange(NSRange::new(end, 0));
        }
    }
    paint();
}

/// Return, a click on a row or the magnifier button.
fn choose(i: Option<usize>) {
    let (typed, e, mode) = ST.with_borrow(|s| {
        (
            s.field
                .as_ref()
                .map(|f| f.stringValue().to_string())
                .unwrap_or_default(),
            i.and_then(|i| s.entries.get(i).cloned()),
            s.mode.unwrap_or(Mode::Home),
        )
    });
    // A page that filters keeps Return for the filter unless nothing on it matches.
    if mode == Mode::Filter
        && e.is_none()
        && crate::with_app_ref(|d| d.shown_count()).unwrap_or(0) > 0
    {
        close_panel();
        return;
    }
    match sb::act(&typed, e.as_ref()) {
        Act::Search(q) if q.trim().is_empty() => {}
        Act::Open(l) => {
            close();
            crate::with_app(move |d| {
                if let Some(w) = d.ivars().window.get() {
                    w.makeFirstResponder(None);
                }
                d.navigate(match l {
                    sb::Link::Video(id) => Route::Watch(id),
                    sb::Link::Short(id) => Route::Shorts(id),
                    sb::Link::Channel(id) => Route::Channel(id),
                });
            });
        }
        Act::Search(q) => {
            close();
            crate::with_app(move |d| {
                if let Some(w) = d.ivars().window.get() {
                    w.makeFirstResponder(None);
                }
                d.navigate(Route::Search(q));
            });
        }
        Act::AddHome(name) => {
            close();
            crate::with_app(move |d| d.home_add_named(&name));
        }
        Act::TurnOn => {
            crate::state::settings().set::<SearchSuggestionsOnline>(true);
            crate::state::follow_settings();
            typed_changed();
        }
    }
}

fn remove_recent(i: usize) {
    let Some(e) = ST.with_borrow(|s| s.entries.get(i).cloned()) else {
        return;
    };
    if e.kind != Kind::Recent {
        return;
    }
    let q = e.text.clone();
    crate::state::write(move |s| s.remove_search(&q));
    ST.with_borrow_mut(|s| s.recents.retain(|r| *r != e.text));
    rewrite();
}

/// The clear button: empty the words and show the recents again.
pub(crate) fn clear(d: &Delegate) {
    let Some(f) = ST.with_borrow(|s| s.field.clone()) else {
        return;
    };
    f.setStringValue(ns_string!(""));
    if let Some(w) = d.ivars().window.get() {
        w.makeFirstResponder(Some(&f));
    }
    typed_changed();
}

/// `MICA_TEST_SEARCH=focus;type:foot;down;return;...`: real key events through the window,
/// 700 ms apart, for the hidden window.
#[cfg(any(debug_assertions, feature = "test-hooks"))]
pub(crate) fn test_script(spec: String) {
    crate::runtime().spawn(async move {
        tokio::time::sleep(std::time::Duration::from_secs(6)).await;
        for st in spec.split(';').map(str::to_owned) {
            let st2 = st.clone();
            if let Some(ms) = st.strip_prefix("wait:").and_then(|m| m.parse::<u64>().ok()) {
                tokio::time::sleep(std::time::Duration::from_millis(ms)).await;
                continue;
            }
            crate::on_main(move |d| test_step(d, &st2));
            tokio::time::sleep(std::time::Duration::from_millis(700)).await;
        }
    });
}

#[cfg(any(debug_assertions, feature = "test-hooks"))]
fn key(d: &Delegate, chars: &str, code: u16) {
    let Some(w) = d.ivars().window.get() else {
        return;
    };
    for down in [true, false] {
        let ev = NSEvent::keyEventWithType_location_modifierFlags_timestamp_windowNumber_context_characters_charactersIgnoringModifiers_isARepeat_keyCode(
            if down { NSEventType::KeyDown } else { NSEventType::KeyUp },
            NSPoint::new(0.0, 0.0),
            NSEventModifierFlags::empty(),
            0.0,
            w.windowNumber(),
            None,
            &NSString::from_str(chars),
            &NSString::from_str(chars),
            false,
            code,
        );
        if let Some(ev) = ev {
            NSApplication::sharedApplication(d.mtm()).sendEvent(&ev);
        }
    }
}

#[cfg(any(debug_assertions, feature = "test-hooks"))]
fn test_step(d: &Delegate, st: &str) {
    const LETTERS: &str = "asdfhgzxcv_bqweryt1234659=7-80]ou[ip_lj'k;\\,/nm.";
    let (cmd, arg) = st.split_once(':').unwrap_or((st, ""));
    match cmd {
        "focus" => {
            d.search_focus();
        }
        "type" => {
            for c in arg.chars() {
                let code = if c == ' ' {
                    49
                } else {
                    LETTERS.find(c).map_or(0, |i| i as u16)
                };
                key(d, &c.to_string(), code);
            }
        }
        "down" => key(d, "\u{f701}", 125),
        "up" => key(d, "\u{f700}", 126),
        "return" => key(d, "\r", 36),
        "esc" => key(d, "\u{1b}", 53),
        "back" => key(d, "\u{7f}", 51),
        "row" => {
            if let Ok(i) = arg.parse() {
                choose(Some(i));
            }
        }
        "go" => choose(None),
        "navigate" => d.navigate(Route::Search(arg.to_owned())),
        "home" => d.navigate(Route::Home),
        "sfocus" => {
            if let Some(w) = d.ivars().window.get() {
                crate::settings::focus_search_field(w);
            }
        }
        "suggest" => {
            crate::state::settings().set::<SearchSuggestionsOnline>(arg == "on");
            crate::state::follow_settings();
        }
        _ => {}
    }
}
