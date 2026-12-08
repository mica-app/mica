//! The ⌘K command bar: a non-activating panel that searches the command registry, the
//! sidebar destinations and every Settings row, and runs the chosen one.

use std::cell::{Cell, OnceCell, RefCell};

use mica_core::commands::{COMMANDS, Keymap, UiState};
use mica_core::spec::{SPECS, SettingSpec};
use objc2::rc::Retained;
use objc2::runtime::{ProtocolObject, Sel};
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::*;
use objc2_foundation::*;

use crate::guard;
use crate::theme::{color, pal};
use crate::ui::{flip, label, rect, text_button};

const WIDTH: f64 = 560.0;
const ROW: f64 = 40.0;
const MAX_ROWS: usize = 8;

/// Explore destinations that have no command of their own.
const GO_EXTRA: [&str; 4] = ["Trending", "Music", "Gaming", "News"];

#[derive(Debug, Clone, Copy, PartialEq)]
enum Kind {
    Command(&'static str),
    Go(&'static str),
    Setting(&'static SettingSpec),
}

#[derive(Debug, Clone, PartialEq)]
struct Item {
    kind: Kind,
    title: String,
    /// Keys for a command, the pane for a setting.
    hint: String,
    /// More words that match, lower case.
    extra: String,
}

/// Everything the bar can run in this state.
fn items(state: &UiState, keymap: &Keymap) -> Vec<Item> {
    let mut v = Vec::new();
    for c in COMMANDS {
        if c.id == "view.command_bar"
            || !crate::menus::is_implemented(c.id)
            || !(c.available)(state)
        {
            continue;
        }
        v.push(Item {
            kind: Kind::Command(c.id),
            title: c.title.to_owned(),
            hint: keymap
                .keys(c)
                .first()
                .map(|k| crate::settings::pretty_keys(k))
                .unwrap_or_default(),
            extra: String::new(),
        });
    }
    for g in GO_EXTRA {
        v.push(Item {
            kind: Kind::Go(g),
            title: format!("Go to {g}"),
            hint: "Explore".into(),
            extra: String::new(),
        });
    }
    for s in SPECS {
        v.push(Item {
            kind: Kind::Setting(s),
            title: format!("Settings: {}", s.title),
            hint: s.pane.title().to_owned(),
            extra: format!("{} {}", s.description, s.keywords.join(" ")).to_lowercase(),
        });
    }
    v
}

/// Best matches first: a title that starts with the query, then one that has it in a word,
/// then one that matches in the extra words. An empty query lists the first commands.
fn rank(all: &[Item], query: &str) -> Vec<Item> {
    let words: Vec<String> = query.split_whitespace().map(str::to_lowercase).collect();
    if words.is_empty() {
        return all.iter().take(MAX_ROWS).cloned().collect();
    }
    let mut scored: Vec<(u8, usize)> = Vec::new();
    for (i, it) in all.iter().enumerate() {
        let t = it.title.to_lowercase();
        let bare = t.rsplit(": ").next().unwrap_or(&t).to_owned();
        let score = if words.iter().all(|w| !w.is_empty() && bare.starts_with(w)) {
            3
        } else if words.iter().all(|w| t.contains(w)) {
            2
        } else if words
            .iter()
            .all(|w| t.contains(w) || it.extra.contains(w) || it.hint.to_lowercase().contains(w))
        {
            1
        } else {
            0
        };
        if score > 0 {
            scored.push((score, i));
        }
    }
    scored.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
    scored
        .into_iter()
        .take(MAX_ROWS)
        .map(|(_, i)| all[i].clone())
        .collect()
}

/// The highlighted row after moving by `d`, wrapping at both ends.
fn moved(selected: usize, d: isize, rows: usize) -> usize {
    (selected as isize + d).rem_euclid(rows.max(1) as isize) as usize
}

pub struct Ivars {
    panel: OnceCell<Retained<NSPanel>>,
    field: OnceCell<Retained<NSTextField>>,
    list: OnceCell<Retained<NSView>>,
    all: RefCell<Vec<Item>>,
    shown: RefCell<Vec<Item>>,
    selected: Cell<usize>,
    /// The control that had focus when the bar opened; it gets focus back.
    previous: RefCell<Option<Retained<NSResponder>>>,
    owner: RefCell<Option<Retained<NSWindow>>>,
    closed: Cell<bool>,
}

define_class!(
    #[unsafe(super(NSPanel))]
    #[thread_kind = MainThreadOnly]
    #[name = "MicaPalettePanel"]
    struct PalettePanel;

    impl PalettePanel {
        #[unsafe(method(canBecomeKeyWindow))]
        fn can_become_key(&self) -> bool {
            true
        }
    }
);

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "MicaPalette"]
    #[ivars = Ivars]
    struct Palette;

    unsafe impl NSObjectProtocol for Palette {}

    unsafe impl NSWindowDelegate for Palette {
        #[unsafe(method(windowDidResignKey:))]
        fn resigned(&self, _n: &NSNotification) {
            guard(|| self.close())
        }
    }

    unsafe impl NSTextFieldDelegate for Palette {}

    unsafe impl NSControlTextEditingDelegate for Palette {
        #[unsafe(method(controlTextDidChange:))]
        fn changed(&self, _n: &NSNotification) {
            guard(|| {
                self.ivars().selected.set(0);
                self.refresh();
            })
        }

        #[unsafe(method(control:textView:doCommandBySelector:))]
        fn do_command(&self, _c: &NSControl, _t: &NSTextView, cmd: Sel) -> bool {
            guard(|| {
                if cmd == sel!(moveDown:) {
                    self.step(1);
                } else if cmd == sel!(moveUp:) {
                    self.step(-1);
                } else if cmd == sel!(insertNewline:) {
                    self.run(self.ivars().selected.get());
                } else if cmd == sel!(cancelOperation:) {
                    self.close();
                } else {
                    return false;
                }
                true
            })
        }
    }

    impl Palette {
        #[unsafe(method(rowClicked:))]
        fn row_clicked(&self, sender: Option<&NSButton>) {
            guard(|| {
                if let Some(b) = sender {
                    self.run(b.tag() as usize);
                }
            })
        }
    }
);

thread_local! {
    static CURRENT: RefCell<Option<Retained<Palette>>> = const { RefCell::new(None) };
}

/// ⌘K: open the bar, or close it if it is open.
pub fn toggle(mtm: MainThreadMarker) {
    let open = CURRENT.with(|c| {
        let c = c.borrow();
        c.as_ref().filter(|p| !p.ivars().closed.get()).cloned()
    });
    if let Some(p) = open {
        p.close();
        return;
    }
    let p = Palette::new(mtm);
    CURRENT.with(|c| *c.borrow_mut() = Some(p.clone()));
    p.open(mtm);
}

/// `MICA_TEST_PALETTE=query` opens the bar with that text, for hidden screenshot runs.
#[cfg(any(debug_assertions, feature = "test-hooks"))]
pub fn test_open(mtm: MainThreadMarker) {
    let Ok(q) = std::env::var("MICA_TEST_PALETTE") else {
        return;
    };
    toggle(mtm);
    if let Some(p) = CURRENT.with(|c| c.borrow().clone())
        && let Some(f) = p.ivars().field.get()
    {
        f.setStringValue(&NSString::from_str(&q));
        p.refresh();
    }
}

impl Palette {
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(Ivars {
            panel: OnceCell::new(),
            field: OnceCell::new(),
            list: OnceCell::new(),
            all: RefCell::new(Vec::new()),
            shown: RefCell::new(Vec::new()),
            selected: Cell::new(0),
            previous: RefCell::new(None),
            owner: RefCell::new(None),
            closed: Cell::new(false),
        });
        unsafe { msg_send![super(this), init] }
    }

    fn open(&self, mtm: MainThreadMarker) {
        let app = NSApplication::sharedApplication(mtm);
        let owner = app.keyWindow().or_else(|| app.mainWindow());
        *self.ivars().previous.borrow_mut() = owner.as_ref().and_then(|w| w.firstResponder());
        let mut state = UiState::default();
        crate::with_app(|d| state = d.ui_state());
        *self.ivars().all.borrow_mut() = items(&state, &crate::state::keymap());

        let p = pal();
        let panel: Retained<PalettePanel> = unsafe {
            msg_send![
                PalettePanel::alloc(mtm),
                initWithContentRect: rect(0.0, 0.0, WIDTH, 200.0),
                styleMask: NSWindowStyleMask::Borderless | NSWindowStyleMask::NonactivatingPanel,
                backing: NSBackingStoreType::Buffered,
                defer: false
            ]
        };
        unsafe { panel.setReleasedWhenClosed(false) };
        crate::hover::attach(mtm, &panel);
        panel.setOpaque(false);
        panel.setBackgroundColor(Some(&NSColor::clearColor()));
        panel.setHasShadow(true);
        panel.setFloatingPanel(true);
        panel.setHidesOnDeactivate(false);
        panel.setDelegate(Some(ProtocolObject::from_ref(self)));
        panel.setAccessibilityLabel(Some(ns_string!("Command bar")));

        let root = flip(mtm, Some(p.bg), 14.0);
        if let Some(l) = root.layer() {
            l.setBorderWidth(1.0);
            l.setBorderColor(Some(&color(p.line).CGColor()));
        }
        let field = NSTextField::new(mtm);
        field.setFrame(rect(16.0, 12.0, WIDTH - 32.0, 32.0));
        field.setBordered(false);
        field.setDrawsBackground(false);
        field.setFocusRingType(NSFocusRingType::None);
        field.setFont(Some(&crate::fonts::font(18.0, false)));
        field.setTextColor(Some(&color(p.ink)));
        field.setPlaceholderString(Some(ns_string!("Type a command or a setting")));
        field.setAccessibilityLabel(Some(ns_string!("Command bar search")));
        unsafe { field.setDelegate(Some(ProtocolObject::from_ref(self))) };
        root.addSubview(&field);
        let rule = flip(mtm, Some(p.line), 0.0);
        rule.setFrame(rect(0.0, 52.0, WIDTH, 1.0));
        root.addSubview(&rule);
        let list = flip(mtm, None, 0.0);
        root.addSubview(&list);
        panel.setContentView(Some(&root));
        let _ = self.ivars().field.set(field.clone());
        let _ = self.ivars().list.set(Retained::into_super(list));
        let _ = self.ivars().panel.set(Retained::into_super(panel.clone()));
        *self.ivars().owner.borrow_mut() = owner.clone();
        self.refresh();

        if let Some(w) = &owner {
            let f = w.frame();
            panel.setFrameTopLeftPoint(NSPoint::new(
                f.origin.x + (f.size.width - WIDTH) / 2.0,
                f.origin.y + f.size.height - 110.0,
            ));
        } else {
            panel.center();
        }
        if std::env::var_os("MICA_TEST_WINDOW").is_some() {
            panel.setLevel(-2147483623 - 1);
            panel.orderBack(None);
            println!("MICA_PALETTE_WINDOW_ID={}", panel.windowNumber());
        } else {
            panel.makeKeyAndOrderFront(None);
        }
        panel.makeFirstResponder(Some(&field));
    }

    fn query(&self) -> String {
        self.ivars()
            .field
            .get()
            .map(|f| f.stringValue().to_string())
            .unwrap_or_default()
    }

    fn step(&self, d: isize) {
        let n = self.ivars().shown.borrow().len();
        if n == 0 {
            return;
        }
        self.ivars()
            .selected
            .set(moved(self.ivars().selected.get(), d, n));
        self.draw_rows();
    }

    fn refresh(&self) {
        let shown = rank(&self.ivars().all.borrow(), &self.query());
        *self.ivars().shown.borrow_mut() = shown;
        self.draw_rows();
    }

    fn draw_rows(&self) {
        let (Some(list), Some(panel)) = (self.ivars().list.get(), self.ivars().panel.get()) else {
            return;
        };
        let mtm = self.mtm();
        let p = pal();
        for v in list.subviews().iter() {
            v.removeFromSuperview();
        }
        let shown = self.ivars().shown.borrow();
        let sel = self.ivars().selected.get();
        if shown.is_empty() {
            let l = label(mtm, "Nothing matches", 14.0, false, p.mute);
            l.setFrame(rect(20.0, 12.0, WIDTH - 40.0, 20.0));
            list.addSubview(&l);
        }
        for (i, it) in shown.iter().enumerate() {
            let row = flip(mtm, (i == sel).then_some(p.hov), 8.0);
            row.setFrame(rect(8.0, i as f64 * ROW + 6.0, WIDTH - 16.0, ROW));
            let t = label(mtm, &it.title, 14.0, i == sel, p.ink);
            t.setFrame(rect(12.0, 11.0, WIDTH - 200.0, 18.0));
            let h = label(mtm, &it.hint, 12.0, false, p.mute);
            h.setAlignment(NSTextAlignment::Right);
            h.setFrame(rect(WIDTH - 196.0, 12.0, 170.0, 16.0));
            row.addSubview(&t);
            row.addSubview(&h);
            let b = text_button(mtm, "", Some(self.as_ref()), sel!(rowClicked:));
            b.setFrame(rect(0.0, 0.0, WIDTH - 16.0, ROW));
            b.setTag(i as isize);
            b.setAccessibilityLabel(Some(&NSString::from_str(&format!(
                "{}, {}",
                it.title, it.hint
            ))));
            row.addSubview(&b);
            list.addSubview(&row);
        }
        let rows = shown.len().max(1) as f64;
        let h = 53.0 + rows * ROW + 12.0;
        list.setFrame(rect(0.0, 53.0, WIDTH, rows * ROW + 12.0));
        let top = panel.frame().origin.y + panel.frame().size.height;
        panel.setFrame_display(rect(panel.frame().origin.x, top - h, WIDTH, h), true);
        if let Some(s) = panel.contentView() {
            s.setFrame(rect(0.0, 0.0, WIDTH, h));
        }
        if let Some(s) = shown.get(sel) {
            crate::ui::announce(list, &format!("{}, {}", s.title, s.hint));
        }
    }

    fn run(&self, i: usize) {
        let Some(it) = self.ivars().shown.borrow().get(i).cloned() else {
            return;
        };
        let mtm = self.mtm();
        self.close();
        match it.kind {
            Kind::Command(id) => crate::menus::run(mtm, id),
            Kind::Go(name) => crate::with_app(|d| d.go_named(name)),
            Kind::Setting(s) => crate::settings::show(mtm, Some(s.pane), Some(s.id)),
        }
    }

    /// Escape, a pick or a click elsewhere: close and give focus back.
    fn close(&self) {
        if self.ivars().closed.replace(true) {
            return;
        }
        if let Some(p) = self.ivars().panel.get() {
            p.setDelegate(None);
            p.orderOut(None);
        }
        let owner = self.ivars().owner.borrow_mut().take();
        let previous = self.ivars().previous.borrow_mut().take();
        if let (Some(w), Some(r)) = (owner, previous) {
            w.makeFirstResponder(Some(&r));
        }
        dispatch2::DispatchQueue::main().exec_async(|| {
            guard(|| {
                CURRENT.with(|c| {
                    let mut c = c.borrow_mut();
                    if c.as_ref().is_some_and(|x| x.ivars().closed.get()) {
                        *c = None;
                    }
                })
            })
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all() -> Vec<Item> {
        items(&UiState::default(), &Keymap::default())
    }

    #[test]
    fn finds_commands_destinations_and_settings() {
        let a = all();
        let titles = |q: &str| rank(&a, q).into_iter().map(|i| i.title).collect::<Vec<_>>();
        assert_eq!(titles("histor")[0], "History");
        assert!(titles("music").contains(&"Go to Music".to_owned()));
        assert!(titles("sponsor").contains(&"Settings: Skip sponsor segments".to_owned()));
        assert!(titles("zzzzz").is_empty());
    }

    #[test]
    fn unavailable_and_unbuilt_commands_are_not_offered() {
        let a = all();
        assert!(!a.iter().any(|i| i.kind == Kind::Command("go.back")));
        assert!(!a.iter().any(|i| i.kind == Kind::Command("playback.mute")));
        assert!(a.iter().any(|i| i.kind == Kind::Command("go.home")));
    }

    #[test]
    fn arrows_wrap_and_return_opens_the_highlighted_row() {
        assert_eq!(moved(0, 1, 3), 1);
        assert_eq!(moved(2, 1, 3), 0);
        assert_eq!(moved(0, -1, 3), 2);
        assert_eq!(moved(0, 1, 0), 0);
        // What Return runs is the row at the selected index.
        let shown = rank(&all(), "settings");
        assert!(shown.len() > 1);
        assert_eq!(shown.get(moved(0, 1, shown.len())), shown.get(1));
    }

    #[test]
    fn empty_query_is_capped() {
        assert_eq!(rank(&all(), "  ").len(), MAX_ROWS);
    }

    #[test]
    fn commands_show_their_keys() {
        let a = all();
        let h = a.iter().find(|i| i.kind == Kind::Command("go.home"));
        assert_eq!(h.map(|i| i.hint.as_str()), Some("⌘1"));
    }
}
