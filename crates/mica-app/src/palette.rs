//! The ⌘K command bar: a non-activating panel on real vibrancy that searches commands,
//! destinations, Settings rows, shortcuts, themes, your library and YouTube, and runs the
//! chosen one. The panel is built on open and dropped on close. The pure parts
//! (matching, sections, actions, recents) are in `palette_logic`.

use std::cell::{Cell, OnceCell, RefCell};
use std::collections::{HashMap, HashSet};
use std::sync::atomic::AtomicU64;
use std::time::Duration;

use mica_core::commands::UiState;
use mica_core::spec::{Pane, SPECS};
use mica_yt::feed::{ChannelItem, Feed, VideoItem};
use objc2::rc::Retained;
use objc2::runtime::{ProtocolObject, Sel};
use objc2::{
    AnyThread, DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel,
};
use objc2_app_kit::*;
use objc2_foundation::*;

use crate::images::{self, Surface};
use crate::palette_logic::*;
use crate::theme::{color, color_a, pal};
use crate::ui::{FlipView, attributed, flip, label, rect, text_button};
use crate::{data, guard, state};
use mica_store::{ChannelRow, VideoRow, WATCH_LATER};

type Library = (
    Vec<mica_store::HistoryRow>,
    Vec<(VideoRow, f64)>,
    Vec<ChannelRow>,
    Vec<mica_store::PlaylistRow>,
);

const W: f64 = 750.0;
const H: f64 = 475.0;
const FIELD_H: f64 = 56.0;
const FOOT: f64 = 40.0;
const ROW: f64 = 40.0;
const HEAD: f64 = 26.0;
const ACT_W: f64 = 300.0;
const ACT_ROW: f64 = 34.0;
const VIDEOS_FILTER: &str = "EgIQAQ==";
const CHANNELS_FILTER: &str = "EgIQAg==";
const DEBOUNCE: Duration = Duration::from_millis(250);

static SEQ: AtomicU64 = AtomicU64::new(0);

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}

fn fill(v: &NSView, c: Option<(u32, f64)>) {
    if let Some(l) = v.layer() {
        match c {
            Some((h, a)) => l.setBackgroundColor(Some(&color_a(h, a).CGColor())),
            None => l.setBackgroundColor(None),
        }
    }
}

/// `f` scaled about its centre.
fn scaled(f: NSRect, k: f64) -> NSRect {
    let (w, h) = (f.size.width * k, f.size.height * k);
    rect(
        f.origin.x + (f.size.width - w) / 2.0,
        f.origin.y + (f.size.height - h) / 2.0,
        w,
        h,
    )
}

fn text_width(t: &NSTextField) -> f64 {
    t.fittingSize().width.ceil() + 2.0
}

/// A small keycap: one key or a short word.
struct Chip {
    view: Retained<FlipView>,
    text: Retained<NSTextField>,
}

impl Chip {
    fn new(mtm: MainThreadMarker) -> Self {
        let view = flip(mtm, None, 4.0);
        let text = label(mtm, "", 11.5, false, pal().mute);
        view.addSubview(&text);
        view.setHidden(true);
        Chip { view, text }
    }

    /// Show `s`; the width it needs.
    fn set(&self, s: &str) -> f64 {
        let p = pal();
        self.text.setStringValue(&NSString::from_str(s));
        self.text.setTextColor(Some(&color(p.mute)));
        let tw = text_width(&self.text);
        let w = (tw + 8.0).max(18.0);
        self.text
            .setFrame(rect((w - tw) / 2.0 + 1.0, 1.0, tw, 16.0));
        self.view.setFrame(rect(0.0, 0.0, w, 18.0));
        fill(&self.view, Some((p.ink, 0.12)));
        self.view.setHidden(false);
        w
    }
}

/// One reusable row view: a header, a result, a skeleton or a note.
struct RowCell {
    view: Retained<FlipView>,
    icon: Retained<FlipView>,
    glyph: RefCell<Option<(&'static str, Retained<NSView>)>>,
    dots: Vec<Retained<FlipView>>,
    text: Retained<NSTextField>,
    hint: Retained<NSTextField>,
    chips: Vec<Chip>,
    button: Retained<NSButton>,
}

impl RowCell {
    fn new(mtm: MainThreadMarker, target: &Palette) -> Self {
        let p = pal();
        let view = flip(mtm, None, 8.0);
        let icon = flip(mtm, None, 5.0);
        let dots = (0..3)
            .map(|_| {
                let d = flip(mtm, None, 2.5);
                icon.addSubview(&d);
                d
            })
            .collect();
        let text = label(mtm, "", 14.0, false, p.ink);
        let hint = label(mtm, "", 12.5, false, p.mute);
        hint.setAlignment(NSTextAlignment::Right);
        let button = text_button(mtm, "", Some(target.as_ref()), sel!(rowClicked:));
        let chips: Vec<Chip> = (0..4).map(|_| Chip::new(mtm)).collect();
        view.addSubview(&icon);
        view.addSubview(&text);
        view.addSubview(&hint);
        for c in &chips {
            view.addSubview(&c.view);
        }
        view.addSubview(&button);
        RowCell {
            view,
            icon,
            glyph: RefCell::new(None),
            dots,
            text,
            hint,
            chips,
            button,
        }
    }

    fn reset(&self) {
        self.icon.setHidden(true);
        self.hint.setHidden(true);
        self.button.setHidden(true);
        for c in &self.chips {
            c.view.setHidden(true);
        }
        if let Some(l) = self.icon.layer() {
            // SAFETY: nil is a valid `contents`.
            unsafe { l.setContents(None) };
        }
        fill(&self.view, None);
        self.text.setStringValue(ns_string!(""));
    }

    fn set_glyph(&self, mtm: MainThreadMarker, svg: &'static str, ink: u32) {
        let same = self.glyph.borrow().as_ref().is_some_and(|g| g.0 == svg);
        if same {
            return;
        }
        if let Some((_, old)) = self.glyph.borrow_mut().take() {
            old.removeFromSuperview();
        }
        let g = crate::icons::view(mtm, svg, 12.0, &color(ink).CGColor());
        g.setFrame(rect(4.0, 4.0, 12.0, 12.0));
        self.icon.addSubview(&g);
        *self.glyph.borrow_mut() = Some((svg, g));
    }

    fn hide_glyph(&self, hide: bool) {
        if let Some((_, g)) = self.glyph.borrow().as_ref() {
            g.setHidden(hide);
        }
    }
}

fn glyph_for(kind: &Kind) -> &'static str {
    use crate::icons::*;
    match kind {
        Kind::Command(id) => match id.as_str() {
            "go.home" => HOME,
            "go.shorts" => SHORTS,
            "go.subscriptions" => SUBS,
            "go.history" => HISTORY,
            "go.playlists" => PLAYLISTS,
            "go.watch_later" => WATCH_LATER,
            "go.downloads" => DOWNLOADS,
            "go.viewing_time" => HISTORY,
            "edit.search" => SEARCH,
            "view.customize" => CUSTOMIZE,
            "app.settings" | "app.lock_in" | "app.profiles" => SETTINGS,
            "help.intro" => HELP,
            _ => MENU,
        },
        Kind::Go(n) => match n.as_str() {
            "Music" => MUSIC,
            "Gaming" => GAMING,
            "News" => NEWS,
            _ => TRENDING,
        },
        Kind::Setting(_) => SETTINGS,
        Kind::Shortcut(_) => CUSTOMIZE,
        Kind::Playlist(_) => PLAYLISTS,
        Kind::AddCategory(_) => HOME,
        Kind::Search(_) => SEARCH,
        Kind::Theme(_) | Kind::Video(_) | Kind::Channel(_) => MENU,
    }
}

fn kind_label(kind: &Kind) -> &'static str {
    match kind {
        Kind::Command(_) => "Command",
        Kind::Go(_) => "Go to",
        Kind::Setting(_) => "Setting",
        Kind::Shortcut(_) => "Shortcut",
        Kind::Theme(_) => "Look",
        Kind::Video(_) => "Video",
        Kind::Channel(_) => "Channel",
        Kind::Playlist(_) => "Playlist",
        Kind::AddCategory(_) => "Category",
        Kind::Search(_) => "Search",
    }
}

fn https(u: &str) -> String {
    if let Some(r) = u.strip_prefix("//") {
        format!("https://{r}")
    } else {
        u.to_owned()
    }
}

/// The image a row shows, and the pixels to decode it at (twice its size in points).
fn thumb_for(kind: &Kind) -> Option<(String, i32)> {
    match kind {
        // Prefer the URL YouTube gave us: live streams and some uploads have no
        // `mqdefault.jpg`, which left the Top hit row blank.
        Kind::Video(v) => v
            .thumb_url
            .as_deref()
            .map(https)
            .filter(|u| u.starts_with("https://i.ytimg.com/"))
            .or_else(|| images::thumb_url(&v.id))
            .map(|u| (u, 72)),
        Kind::Channel(c) => c
            .avatar_url
            .as_deref()
            .map(|u| (https(u), 48))
            .filter(|(u, _)| u.starts_with("https://")),
        _ => None,
    }
}

fn video_item(v: &VideoItem) -> Option<Item> {
    if !data::valid_video_id(&v.id) {
        return None;
    }
    let sub = match &v.views {
        Some(views) => format!("{} · {views}", v.channel),
        None => v.channel.clone(),
    };
    let row = VideoRow {
        id: v.id.clone(),
        title: v.title.clone(),
        channel_id: v.channel_id.clone(),
        channel_title: Some(v.channel.clone()),
        views: v.views.clone(),
        thumb_url: v.thumbnail.clone(),
        ..Default::default()
    };
    Some(Item::new(
        Kind::Video(Box::new(row)),
        Section::Videos,
        v.title.clone(),
        sub,
        "Video".into(),
    ))
}

fn channel_item(c: &ChannelItem) -> Option<Item> {
    if !data::valid_channel_id(&c.id) {
        return None;
    }
    let sub = c
        .handle
        .clone()
        .or_else(|| c.subscribers.clone())
        .unwrap_or_default();
    let row = ChannelRow {
        id: c.id.clone(),
        title: c.title.clone(),
        handle: c.handle.clone(),
        avatar_url: c.avatar.as_deref().map(https),
    };
    Some(Item::new(
        Kind::Channel(Box::new(row)),
        Section::Channels,
        c.title.clone(),
        sub,
        "Channel".into(),
    ))
}

fn feed_items(f: &Feed) -> (Vec<Item>, Vec<Item>) {
    (
        f.videos.iter().filter_map(video_item).take(5).collect(),
        f.channels.iter().filter_map(channel_item).take(5).collect(),
    )
}

struct AbortOnDrop(tokio::task::AbortHandle);
impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// The actions list that ⌘K opens inside the bar.
struct Act {
    view: Retained<FlipView>,
    field: Retained<NSTextField>,
    item: Item,
    all: Vec<Action>,
    shown: Vec<Action>,
    sel: usize,
    rows: Vec<Retained<NSView>>,
}

struct Chrome {
    fx: Retained<NSVisualEffectView>,
    root: Retained<FlipView>,
    rules: [Retained<FlipView>; 2],
    ctx: Retained<NSTextField>,
    primary: Retained<NSTextField>,
    primary_chip: Chip,
    actions: Retained<NSTextField>,
    actions_chip: Chip,
    divider: Retained<FlipView>,
}

pub struct Ivars {
    panel: OnceCell<Retained<NSPanel>>,
    field: OnceCell<Retained<NSTextField>>,
    scroll: OnceCell<Retained<NSScrollView>>,
    list: OnceCell<Retained<FlipView>>,
    chrome: OnceCell<Chrome>,
    cells: RefCell<Vec<RowCell>>,
    last_pal: Cell<(u32, u32, u32, u32)>,
    dynamic: RefCell<Vec<Item>>,
    statics: OnceCell<Vec<Item>>,
    library: RefCell<Vec<Item>>,
    subs: RefCell<HashSet<String>>,
    saved: RefCell<Saved>,
    online: RefCell<Online>,
    rows: RefCell<Vec<Row>>,
    frames: RefCell<Vec<NSRect>>,
    selected: Cell<usize>,
    visible: Cell<bool>,
    previous: RefCell<Option<Retained<NSResponder>>>,
    owner: RefCell<Option<Retained<NSWindow>>>,
    thumbs: RefCell<HashMap<String, Surface>>,
    inflight: RefCell<HashSet<String>>,
    epoch: Cell<u64>,
    task: RefCell<Option<tokio::task::JoinHandle<()>>>,
    act: RefCell<Option<Act>>,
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

        #[unsafe(method(performKeyEquivalent:))]
        fn perform_key_equivalent(&self, e: &NSEvent) -> bool {
            guard(|| {
                let mut used = false;
                with_palette(|p| used = p.key_equivalent(e));
                used || unsafe { msg_send![super(self), performKeyEquivalent: e] }
            })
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
            guard(|| self.hide())
        }
    }

    unsafe impl NSTextFieldDelegate for Palette {}

    unsafe impl NSControlTextEditingDelegate for Palette {
        #[unsafe(method(controlTextDidChange:))]
        fn changed(&self, _n: &NSNotification) {
            guard(|| {
                if self.ivars().act.borrow().is_some() {
                    self.act_filter();
                } else {
                    self.query_changed();
                }
            })
        }

        #[unsafe(method(control:textView:doCommandBySelector:))]
        fn do_command(&self, _c: &NSControl, _t: &NSTextView, cmd: Sel) -> bool {
            guard(|| {
                let acting = self.ivars().act.borrow().is_some();
                if cmd == sel!(moveDown:) {
                    self.step(1);
                } else if cmd == sel!(moveUp:) {
                    self.step(-1);
                } else if cmd == sel!(moveToBeginningOfDocument:) && !acting {
                    self.jump(false);
                } else if cmd == sel!(moveToEndOfDocument:) && !acting {
                    self.jump(true);
                } else if cmd == sel!(insertNewline:) {
                    self.accept();
                } else if cmd == sel!(cancelOperation:) {
                    self.escape();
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
                    self.ivars().selected.set(b.tag() as usize);
                    self.accept();
                }
            })
        }

        #[unsafe(method(actionClicked:))]
        fn action_clicked(&self, sender: Option<&NSButton>) {
            guard(|| {
                if let Some(b) = sender {
                    if let Some(a) = self.ivars().act.borrow_mut().as_mut() {
                        a.sel = b.tag() as usize;
                    }
                    self.accept();
                }
            })
        }
    }
);

thread_local! {
    static CURRENT: RefCell<Option<Retained<Palette>>> = const { RefCell::new(None) };
}

/// A profile switch: close the bar and forget the old profile's picks and online results.
pub(crate) fn reset() {
    with_palette(|p| {
        p.hide();
        *p.ivars().saved.borrow_mut() = Saved::default();
        *p.ivars().online.borrow_mut() = Online::default();
    });
}

fn with_palette(f: impl FnOnce(&Palette)) {
    let p = CURRENT.with(|c| c.borrow().clone());
    if let Some(p) = p {
        f(&p);
    }
}

/// ⌘K: open the bar; inside the bar it opens and closes the actions list.
pub fn toggle(mtm: MainThreadMarker) {
    // A video in full screen is left first, so the bar never opens out of sight.
    crate::playback::leave_full_screen();
    let p = CURRENT.with(|c| {
        c.borrow_mut()
            .get_or_insert_with(|| Palette::new(mtm))
            .clone()
    });
    if p.ivars().visible.get() {
        p.toggle_actions();
    } else {
        p.show(mtm);
    }
}

/// `MICA_TEST_PALETTE=query` opens the bar with that text, for hidden screenshot runs;
/// `MICA_TEST_PALETTE_ACTIONS=1` then opens the actions of the first video after 6 s.
#[cfg(any(debug_assertions, feature = "test-hooks"))]
pub fn test_open(mtm: MainThreadMarker) {
    // `MICA_TEST_PALETTE_CYCLE=n` opens, searches "lofi" and closes the bar n times from 65 s,
    // for the memory check.
    if let Some(n) = std::env::var("MICA_TEST_PALETTE_CYCLE")
        .ok()
        .and_then(|v| v.parse::<u32>().ok())
    {
        crate::runtime().spawn(async move {
            tokio::time::sleep(Duration::from_secs(65)).await;
            for _ in 0..n {
                crate::on_main(|_| {
                    if let Some(mtm) = MainThreadMarker::new() {
                        toggle(mtm);
                        with_palette(|p| {
                            if let Some(f) = p.ivars().field.get() {
                                f.setStringValue(&NSString::from_str(
                                    &std::env::var("MICA_TEST_CYCLE_QUERY")
                                        .unwrap_or("lofi".into()),
                                ));
                                p.query_changed();
                            }
                        });
                    }
                });
                tokio::time::sleep(Duration::from_secs(4)).await;
                crate::on_main(|_| with_palette(|p| p.hide()));
                tokio::time::sleep(Duration::from_secs(1)).await;
            }
        });
    }
    let Ok(q) = std::env::var("MICA_TEST_PALETTE") else {
        return;
    };
    toggle(mtm);
    with_palette(|p| {
        if let Some(f) = p.ivars().field.get() {
            f.setStringValue(&NSString::from_str(&q));
            p.query_changed();
        }
    });
    if std::env::var_os("MICA_TEST_PALETTE_ACTIONS").is_some() {
        crate::runtime().spawn(async {
            tokio::time::sleep(Duration::from_secs(6)).await;
            crate::on_main(|_| with_palette(|p| p.test_actions()));
        });
    }
}

impl Palette {
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(Ivars {
            panel: OnceCell::new(),
            field: OnceCell::new(),
            scroll: OnceCell::new(),
            list: OnceCell::new(),
            chrome: OnceCell::new(),
            cells: RefCell::new(Vec::new()),
            last_pal: Cell::new((0, 0, 0, 0)),
            dynamic: RefCell::new(Vec::new()),
            statics: OnceCell::new(),
            library: RefCell::new(Vec::new()),
            subs: RefCell::new(HashSet::new()),
            saved: RefCell::new(Saved::default()),
            online: RefCell::new(Online::default()),
            rows: RefCell::new(Vec::new()),
            frames: RefCell::new(Vec::new()),
            selected: Cell::new(0),
            visible: Cell::new(false),
            previous: RefCell::new(None),
            owner: RefCell::new(None),
            thumbs: RefCell::new(HashMap::new()),
            inflight: RefCell::new(HashSet::new()),
            epoch: Cell::new(0),
            task: RefCell::new(None),
            act: RefCell::new(None),
        });
        unsafe { msg_send![super(this), init] }
    }

    /// The panel and its permanent views, made on the first ⌘K.
    fn build(&self, mtm: MainThreadMarker) {
        let p = pal();
        let panel: Retained<PalettePanel> = unsafe {
            msg_send![
                PalettePanel::alloc(mtm),
                initWithContentRect: rect(0.0, 0.0, W, H),
                styleMask: NSWindowStyleMask::Borderless | NSWindowStyleMask::NonactivatingPanel,
                backing: NSBackingStoreType::Buffered,
                defer: false
            ]
        };
        unsafe { panel.setReleasedWhenClosed(false) };
        panel.setOpaque(false);
        panel.setBackgroundColor(Some(&NSColor::clearColor()));
        panel.setHasShadow(true);
        panel.setFloatingPanel(true);
        panel.setHidesOnDeactivate(false);
        // Over the main window when that is in full screen, too.
        panel.setCollectionBehavior(
            NSWindowCollectionBehavior::FullScreenAuxiliary
                | NSWindowCollectionBehavior::MoveToActiveSpace,
        );
        panel.setDelegate(Some(ProtocolObject::from_ref(self)));
        panel.setAccessibilityLabel(Some(ns_string!("Command bar")));

        let fx = NSVisualEffectView::new(mtm);
        fx.setFrame(rect(0.0, 0.0, W, H));
        fx.setMaterial(NSVisualEffectMaterial::Popover);
        fx.setBlendingMode(NSVisualEffectBlendingMode::BehindWindow);
        fx.setState(NSVisualEffectState::Active);
        fx.setWantsLayer(true);
        if let Some(l) = fx.layer() {
            l.setCornerRadius(12.0);
            l.setMasksToBounds(true);
            l.setBorderWidth(1.0);
        }
        let root = flip(mtm, None, 0.0);
        root.setWantsLayer(true);
        root.setFrame(rect(0.0, 0.0, W, H));
        fx.addSubview(&root);

        let field = NSTextField::new(mtm);
        field.setFrame(rect(20.0, 10.0, W - 40.0, 36.0));
        field.setBordered(false);
        field.setDrawsBackground(false);
        field.setFocusRingType(NSFocusRingType::None);
        field.setFont(Some(&crate::fonts::font(20.0, false)));
        field.setAccessibilityLabel(Some(ns_string!("Command bar search")));
        unsafe { field.setDelegate(Some(ProtocolObject::from_ref(self))) };
        root.addSubview(&field);

        let rule_top = flip(mtm, Some(p.line), 0.0);
        rule_top.setFrame(rect(0.0, FIELD_H, W, 1.0));
        root.addSubview(&rule_top);
        let list = flip(mtm, None, 0.0);
        let scroll = NSScrollView::new(mtm);
        scroll.setFrame(rect(0.0, FIELD_H + 1.0, W, H - FIELD_H - 1.0 - FOOT));
        scroll.setDrawsBackground(false);
        scroll.setHasVerticalScroller(true);
        scroll.setAutohidesScrollers(true);
        scroll.setBorderType(NSBorderType::NoBorder);
        scroll.setDocumentView(Some(&list));
        root.addSubview(&scroll);

        let rule_foot = flip(mtm, Some(p.line), 0.0);
        rule_foot.setFrame(rect(0.0, H - FOOT, W, 1.0));
        root.addSubview(&rule_foot);
        if let Some(icon) = NSApplication::sharedApplication(mtm).applicationIconImage() {
            let v = NSImageView::imageViewWithImage(&icon, mtm);
            v.setFrame(rect(16.0, H - FOOT + 12.0, 17.0, 17.0));
            root.addSubview(&v);
        }
        let ctx = label(mtm, "Mica", 12.5, false, p.mute);
        let primary = label(mtm, "", 12.5, false, p.ink);
        let actions = label(mtm, "Actions", 12.5, false, p.mute);
        let divider = flip(mtm, Some(p.line), 0.0);
        let (primary_chip, actions_chip) = (Chip::new(mtm), Chip::new(mtm));
        for v in [&ctx, &primary, &actions] {
            root.addSubview(v);
        }
        root.addSubview(&divider);
        root.addSubview(&primary_chip.view);
        root.addSubview(&actions_chip.view);

        panel.setContentView(Some(&fx));
        crate::hover::attach(mtm, &panel);
        let _ = self.ivars().field.set(field);
        let _ = self.ivars().list.set(list);
        let _ = self.ivars().scroll.set(scroll);
        let _ = self.ivars().panel.set(Retained::into_super(panel));
        let _ = self.ivars().chrome.set(Chrome {
            fx,
            root,
            rules: [rule_top, rule_foot],
            ctx,
            primary,
            primary_chip,
            actions,
            actions_chip,
            divider,
        });
    }

    /// Recolour for the current theme (the views stay).
    fn restyle(&self) {
        let (Some(c), Some(panel), Some(field)) = (
            self.ivars().chrome.get(),
            self.ivars().panel.get(),
            self.ivars().field.get(),
        ) else {
            return;
        };
        let p = pal();
        let key = (p.bg, p.ink, p.mute, p.line);
        if self.ivars().last_pal.replace(key) == key {
            return;
        }
        // The cells keep colours, so they are rebuilt for a new theme.
        for cell in self.ivars().cells.borrow().iter() {
            cell.view.removeFromSuperview();
        }
        self.ivars().cells.borrow_mut().clear();
        let name = unsafe {
            if p.dark {
                NSAppearanceNameDarkAqua
            } else {
                NSAppearanceNameAqua
            }
        };
        panel.setAppearance(NSAppearance::appearanceNamed(name).as_deref());
        fill(&c.root, Some((p.bg, 0.55)));
        if let Some(l) = c.fx.layer() {
            l.setBorderColor(Some(&color(p.line).CGColor()));
        }
        for r in &c.rules {
            fill(r, Some((p.line, 1.0)));
        }
        fill(&c.divider, Some((p.line, 1.0)));
        field.setTextColor(Some(&color(p.ink)));
        field.setPlaceholderAttributedString(Some(&attributed(
            "Search for videos, channels, commands and settings…",
            20.0,
            false,
            p.mute,
        )));
        c.ctx.setTextColor(Some(&color(p.mute)));
        c.primary.setTextColor(Some(&color(p.ink)));
        c.actions.setTextColor(Some(&color(p.mute)));
    }

    fn show(&self, mtm: MainThreadMarker) {
        #[cfg(any(debug_assertions, feature = "test-hooks"))]
        let t0 = std::time::Instant::now();
        if self.ivars().panel.get().is_none() {
            self.build(mtm);
        }
        let (Some(panel), Some(field)) = (self.ivars().panel.get(), self.ivars().field.get())
        else {
            return;
        };
        let app = NSApplication::sharedApplication(mtm);
        let owner = app.keyWindow().or_else(|| app.mainWindow());
        *self.ivars().previous.borrow_mut() = owner.as_ref().and_then(|w| w.firstResponder());
        *self.ivars().owner.borrow_mut() = owner.clone();

        let mut state = UiState::default();
        crate::with_app(|d| state = d.ui_state());
        *self.ivars().dynamic.borrow_mut() =
            dynamic_items(&state, &state::keymap(), crate::menus::is_implemented);
        self.ivars()
            .statics
            .get_or_init(|| static_items(crate::menus::is_implemented));
        let saved = state::read_now(|s| s.setting_rows())
            .and_then(|rows| rows.into_iter().find(|(k, _)| k == STATE_KEY))
            .map(|(_, v)| Saved::from_json(&v))
            .unwrap_or_default();
        *self.ivars().saved.borrow_mut() = saved;
        *self.ivars().online.borrow_mut() = Online::default();
        self.ivars().selected.set(0);
        field.setStringValue(ns_string!(""));
        self.restyle();
        self.ivars().visible.set(true);
        self.render(true);
        self.position(panel, owner.as_ref());

        let test = std::env::var_os("MICA_TEST_WINDOW").is_some();
        let motion =
            !NSWorkspace::sharedWorkspace().accessibilityDisplayShouldReduceMotion() && !test;
        let full = panel.frame();
        panel.setAlphaValue(if motion { 0.0 } else { 1.0 });
        if motion {
            panel.setFrame_display(scaled(full, 0.98), false);
        }
        if test {
            panel.setLevel(crate::TEST_LEVEL);
            panel.orderBack(None);
            println!("MICA_PALETTE_WINDOW_ID={}", panel.windowNumber());
        } else {
            panel.makeKeyAndOrderFront(None);
        }
        panel.makeFirstResponder(Some(field));
        if motion {
            NSAnimationContext::beginGrouping();
            NSAnimationContext::currentContext().setDuration(0.12);
            panel.animator().setAlphaValue(1.0);
            panel.animator().setFrame_display(full, true);
            NSAnimationContext::endGrouping();
        }
        #[cfg(any(debug_assertions, feature = "test-hooks"))]
        println!(
            "MICA_PALETTE_OPEN_MS={:.2}",
            t0.elapsed().as_secs_f64() * 1e3
        );
        self.load_library();
    }

    /// Centred on the window (or screen), in its upper third.
    fn position(&self, panel: &NSPanel, owner: Option<&Retained<NSWindow>>) {
        // Closing shrinks the panel for its fade; without this it stays smaller each time.
        panel.setContentSize(NSSize::new(W, H));
        let area = owner
            .map(|w| w.frame())
            .or_else(|| panel.screen().map(|s| s.visibleFrame()));
        let Some(f) = area else {
            panel.center();
            return;
        };
        let top =
            (f.origin.y + f.size.height - (f.size.height * 0.16).max(48.0)).max(f.origin.y + H);
        panel.setFrameTopLeftPoint(NSPoint::new(f.origin.x + (f.size.width - W) / 2.0, top));
    }

    fn query(&self) -> String {
        self.ivars()
            .field
            .get()
            .map(|f| f.stringValue().to_string())
            .unwrap_or_default()
    }

    // ---- Data ----

    fn load_library(&self) {
        state::with_store(
            |s| {
                Ok((
                    s.history(60)?,
                    s.playlist_items(WATCH_LATER)?,
                    s.subscriptions()?,
                    s.playlists()?,
                ))
            },
            |_, r| {
                if let Some(r) = r {
                    with_palette(|p| p.library_loaded(r));
                }
            },
        );
    }

    fn library_loaded(&self, (history, later, subs, lists): Library) {
        let mut items = Vec::new();
        let mut seen = HashSet::new();
        let videos = later
            .into_iter()
            .map(|(v, _)| v)
            .chain(history.into_iter().map(|h| VideoRow {
                id: h.video_id,
                title: h.title,
                channel_title: Some(h.channel),
                ..Default::default()
            }));
        for v in videos {
            if data::valid_video_id(&v.id) && seen.insert(v.id.clone()) {
                let sub = v.channel_title.clone().unwrap_or_default();
                items.push(Item::new(
                    Kind::Video(Box::new(v.clone())),
                    Section::Library,
                    v.title,
                    sub,
                    "Video".into(),
                ));
            }
        }
        *self.ivars().subs.borrow_mut() = subs.iter().map(|c| c.id.clone()).collect();
        for c in subs {
            let sub = c.handle.clone().unwrap_or_else(|| "Subscription".into());
            items.push(Item::new(
                Kind::Channel(Box::new(c.clone())),
                Section::Library,
                c.title,
                sub,
                "Channel".into(),
            ));
        }
        for l in lists.into_iter().filter(|l| l.id != WATCH_LATER) {
            items.push(Item::new(
                Kind::Playlist(l.id),
                Section::Library,
                l.title,
                format!("{} videos", l.count),
                "Playlist".into(),
            ));
        }
        *self.ivars().library.borrow_mut() = items;
        if self.ivars().visible.get() && self.ivars().act.borrow().is_none() {
            self.render(false);
        }
    }

    /// The text changed: local results at once, online ones after a pause.
    fn query_changed(&self) {
        let q = self.query();
        let seq = next_seq(&SEQ);
        if let Some(t) = self.ivars().task.borrow_mut().take() {
            t.abort();
        }
        let go = q.trim().chars().count() >= 2;
        {
            let mut o = self.ivars().online.borrow_mut();
            if go {
                o.state = OnlineState::Loading;
            } else {
                *o = Online::default();
            }
        }
        self.ivars().selected.set(0);
        #[cfg(any(debug_assertions, feature = "test-hooks"))]
        let t0 = std::time::Instant::now();
        self.render(true);
        #[cfg(any(debug_assertions, feature = "test-hooks"))]
        println!(
            "MICA_PALETTE_KEY_MS={:.2}",
            t0.elapsed().as_secs_f64() * 1e3
        );
        if !go {
            return;
        }
        let q = q.trim().to_owned();
        let h = crate::runtime().spawn(async move {
            tokio::time::sleep(DEBOUNCE).await;
            if !is_latest(&SEQ, seq) {
                return;
            }
            let qb = q.clone();
            let chans =
                tokio::spawn(async move { data::search_with(&qb, Some(CHANNELS_FILTER)).await });
            let _guard = AbortOnDrop(chans.abort_handle());
            let vids = data::search_with(&q, Some(VIDEOS_FILTER)).await;
            let chans = chans.await.ok().and_then(Result::ok);
            let videos = vids.ok().map(|f| feed_items(&f).0);
            let channels = chans.map(|f| feed_items(&f).1);
            crate::on_main(move |_| with_palette(|p| p.online_done(seq, videos, channels)));
        });
        *self.ivars().task.borrow_mut() = Some(h);
    }

    /// Results for `seq`; anything but the latest query is dropped.
    fn online_done(&self, seq: u64, videos: Option<Vec<Item>>, channels: Option<Vec<Item>>) {
        if !is_latest(&SEQ, seq) || !self.ivars().visible.get() {
            return;
        }
        {
            let mut o = self.ivars().online.borrow_mut();
            o.state = if videos.is_none() && channels.is_none() {
                OnlineState::Offline
            } else {
                OnlineState::Done
            };
            o.videos = videos.unwrap_or_default();
            o.channels = channels.unwrap_or_default();
        }
        if self.ivars().act.borrow().is_none() {
            self.render(false);
        }
    }

    fn want_thumb(&self, url: String, px: i32) {
        if self.ivars().thumbs.borrow().contains_key(&url)
            || !self.ivars().inflight.borrow_mut().insert(url.clone())
        {
            return;
        }
        let epoch = self.ivars().epoch.get();
        crate::runtime().spawn(async move {
            let img = async {
                let yt = crate::yt()?;
                let _permit = crate::thumb_permits().acquire().await.ok()?;
                let bytes = yt.yt.get_image(&url).await.ok()?;
                tokio::task::spawn_blocking(move || images::decode(&bytes, px))
                    .await
                    .ok()?
            }
            .await;
            crate::on_main(move |_| with_palette(|p| p.thumb_done(epoch, url, img)));
        });
    }

    fn thumb_done(&self, epoch: u64, url: String, img: Option<Surface>) {
        if epoch != self.ivars().epoch.get() || !self.ivars().visible.get() {
            if let Some(i) = img {
                i.purge();
            }
            return;
        }
        self.ivars().inflight.borrow_mut().remove(&url);
        if let Some(i) = img {
            self.ivars().thumbs.borrow_mut().insert(url, i);
            self.layout();
        }
    }

    // ---- Drawing: rows are updated in place ----

    /// Search again and redraw. `reset` puts the selection on the first result; otherwise
    /// the selected result stays selected wherever it moves to.
    fn render(&self, reset: bool) {
        let key = (!reset)
            .then(|| self.current_item().map(|i| i.key()))
            .flatten();
        let q = self.query();
        let rows = {
            let d = self.ivars().dynamic.borrow();
            let l = self.ivars().library.borrow();
            let s: &[Item] = self.ivars().statics.get().map_or(&[], Vec::as_slice);
            let add = add_category_item(
                &q,
                &mica_core::categories::parse(&crate::state::get::<
                    mica_core::settings::HomeCategories,
                >()),
            );
            let rows = build(
                &[d.as_slice(), s, l.as_slice()],
                &self.ivars().online.borrow(),
                &q,
                &self.ivars().saved.borrow(),
                now_ms(),
            );
            search_first(rows, &q, add)
        };
        let sel = selectable(&rows);
        let at = key
            .and_then(|k| {
                sel.iter()
                    .position(|&i| matches!(&rows[i], Row::Item { item, .. } if item.key() == k))
            })
            .unwrap_or(0);
        self.ivars().selected.set(at);
        *self.ivars().rows.borrow_mut() = rows;
        self.layout();
        if let (Some(list), Some(i)) = (self.ivars().list.get(), self.current_item()) {
            crate::ui::announce(list, &format!("{}, {}", i.title, i.hint));
        }
    }

    fn current_item(&self) -> Option<Item> {
        let rows = self.ivars().rows.borrow();
        let sel = selectable(&rows);
        let i = *sel.get(self.ivars().selected.get())?;
        match &rows[i] {
            Row::Item { item, .. } => Some((**item).clone()),
            _ => None,
        }
    }

    fn layout(&self) {
        let (Some(list), Some(scroll)) = (self.ivars().list.get(), self.ivars().scroll.get())
        else {
            return;
        };
        let mtm = self.mtm();
        let p = pal();
        let rows = self.ivars().rows.borrow();
        let selected = self.ivars().selected.get();
        let mut cells = self.ivars().cells.borrow_mut();
        let mut frames = Vec::with_capacity(rows.len());
        let (mut y, mut n) = (6.0, 0usize);
        let mut sel_frame = None;
        for (i, row) in rows.iter().enumerate() {
            if cells.len() <= i {
                let c = RowCell::new(mtm, self);
                list.addSubview(&c.view);
                cells.push(c);
            }
            let cell = &cells[i];
            cell.reset();
            cell.view.setHidden(false);
            let h = match row {
                Row::Header(s) => {
                    cell.view.setFrame(rect(0.0, y, W, HEAD));
                    cell.text.setFont(Some(&crate::fonts::font(11.0, false)));
                    cell.text.setTextColor(Some(&color(p.mute)));
                    cell.text.setStringValue(&NSString::from_str(s.title()));
                    cell.text.setFrame(rect(20.0, 8.0, W - 40.0, 14.0));
                    HEAD
                }
                Row::Skeleton | Row::Note(_) => {
                    cell.view.setFrame(rect(6.0, y, W - 12.0, ROW));
                    cell.text.setFont(Some(&crate::fonts::font(14.0, false)));
                    cell.text.setTextColor(Some(&color(p.mute)));
                    let (msg, x) = match row {
                        Row::Note(m) => (*m, 14.0),
                        _ => ("Searching YouTube…", 48.0),
                    };
                    cell.text.setStringValue(&NSString::from_str(msg));
                    cell.text.setFrame(rect(x, 11.0, W - 80.0, 18.0));
                    if matches!(row, Row::Skeleton) {
                        cell.icon.setHidden(false);
                        cell.icon.setFrame(rect(14.0, 10.0, 20.0, 20.0));
                        fill(&cell.icon, Some((p.hov, 1.0)));
                        cell.hide_glyph(true);
                        cell.dots.iter().for_each(|d| d.setHidden(true));
                    }
                    ROW
                }
                Row::Item { item, marks } => {
                    let on = n == selected;
                    cell.view.setFrame(rect(6.0, y, W - 12.0, ROW));
                    fill(&cell.view, on.then_some((p.ink, 0.10)));
                    self.fill_item(mtm, cell, item, marks);
                    cell.button.setHidden(false);
                    cell.button.setFrame(rect(0.0, 0.0, W - 12.0, ROW));
                    cell.button.setTag(n as isize);
                    cell.button
                        .setAccessibilityLabel(Some(&NSString::from_str(&format!(
                            "{}, {}",
                            item.title, item.hint
                        ))));
                    if on {
                        sel_frame = Some(rect(0.0, y - 4.0, W, ROW + 8.0));
                    }
                    n += 1;
                    ROW
                }
            };
            frames.push(rect(0.0, y, W, h));
            y += h;
        }
        for c in cells.iter().skip(rows.len()) {
            c.view.setHidden(true);
        }
        let total = y + 6.0;
        let view_h = scroll.frame().size.height;
        list.setFrame(rect(0.0, 0.0, W, total.max(view_h)));
        *self.ivars().frames.borrow_mut() = frames;
        if let Some(f) = sel_frame {
            list.scrollRectToVisible(f);
        }
        drop(cells);
        drop(rows);
        self.update_footer();
    }

    fn fill_item(&self, mtm: MainThreadMarker, cell: &RowCell, item: &Item, marks: &[usize]) {
        let p = pal();
        cell.icon.setHidden(false);
        cell.dots.iter().for_each(|d| d.setHidden(true));
        let thumb = thumb_for(&item.kind);
        let (iw, radius) = match &item.kind {
            Kind::Video(_) => (36.0, 4.0),
            Kind::Channel(_) => (20.0, 10.0),
            _ => (20.0, 5.0),
        };
        cell.icon.setFrame(rect(14.0, 10.0, iw, 20.0));
        if let Some(l) = cell.icon.layer() {
            l.setCornerRadius(radius);
            l.setMasksToBounds(true);
        }
        let mut has_image = false;
        if let Some((url, px)) = thumb {
            if let Some(s) = self.ivars().thumbs.borrow().get(&url)
                && let Some(l) = cell.icon.layer()
            {
                // SAFETY: an IOSurface is a valid `contents` object for CALayer.
                unsafe { l.setContents(Some(s.as_contents())) };
                l.setContentsGravity(unsafe { objc2_quartz_core::kCAGravityResizeAspectFill });
                has_image = true;
            } else {
                self.want_thumb(url, px);
            }
        }
        fill(&cell.icon, (!has_image).then_some((p.hov, 1.0)));
        if let Some(sw) = item.swatch {
            fill(&cell.icon, Some((sw[0], 1.0)));
            for (i, d) in cell.dots.iter().enumerate() {
                d.setHidden(false);
                d.setFrame(rect(3.0 + i as f64 * 5.0, 7.5, 5.0, 5.0));
                fill(d, Some((sw[i], 1.0)));
            }
            cell.hide_glyph(true);
        } else if matches!(item.kind, Kind::Video(_) | Kind::Channel(_)) {
            cell.hide_glyph(true);
        } else {
            cell.set_glyph(mtm, glyph_for(&item.kind), p.ink);
            cell.hide_glyph(false);
        }

        // Right side: keys as chips, or a word.
        let mut right = W - 12.0 - 14.0;
        let chips = key_chips(&item.hint);
        if chips.is_empty() {
            cell.hint.setHidden(false);
            cell.hint.setStringValue(&NSString::from_str(&item.hint));
            cell.hint.setTextColor(Some(&color(p.mute)));
            let w = text_width(&cell.hint).min(160.0);
            cell.hint.setFrame(rect(right - w, 12.0, w, 16.0));
            right -= w;
        } else {
            for (c, s) in cell.chips.iter().zip(chips.iter().rev()) {
                let w = c.set(s);
                right -= w;
                c.view.setFrameOrigin(NSPoint::new(right, 11.0));
                right -= 4.0;
            }
        }

        // Title with matched letters in bold, the subtitle after it in grey.
        let m = NSMutableAttributedString::initWithAttributedString(
            NSMutableAttributedString::alloc(),
            &attributed(&item.title, 14.0, false, p.ink),
        );
        let bold = crate::fonts::font(14.0, true);
        let units: Vec<usize> = item
            .title
            .chars()
            .scan(0, |a, c| {
                let s = *a;
                *a += c.len_utf16();
                Some(s)
            })
            .collect();
        for &i in marks {
            if let Some(&s) = units.get(i) {
                let len = item.title.chars().nth(i).map_or(1, char::len_utf16);
                // SAFETY: framework constant, only read; the font outlives the call.
                unsafe {
                    m.addAttribute_value_range(
                        NSFontAttributeName,
                        bold.as_ref(),
                        NSRange::new(s, len),
                    );
                }
            }
        }
        if !item.subtitle.is_empty() {
            m.appendAttributedString(&attributed(
                &format!("   {}", item.subtitle),
                13.0,
                false,
                p.mute,
            ));
        }
        cell.text.setAttributedStringValue(&m);
        let x = 14.0 + iw + 10.0;
        cell.text
            .setFrame(rect(x, 11.0, (right - x - 8.0).max(60.0), 18.0));
    }

    fn update_footer(&self) {
        let Some(c) = self.ivars().chrome.get() else {
            return;
        };
        let (primary, ctx) = if let Some(a) = self.ivars().act.borrow().as_ref() {
            let t = a.shown.get(a.sel).map_or("Run", |x| x.title(&a.item.kind));
            (t, kind_label(&a.item.kind))
        } else if let Some(i) = self.current_item() {
            (primary_label(&i.kind), kind_label(&i.kind))
        } else {
            ("", "Mica")
        };
        let y = H - FOOT + 11.0;
        c.ctx.setStringValue(&NSString::from_str(ctx));
        c.ctx.setFrame(rect(40.0, y + 1.0, 200.0, 16.0));
        let mut x = W - 16.0;
        let w = c.actions_chip.set("⌘K");
        x -= w;
        c.actions_chip.view.setFrameOrigin(NSPoint::new(x, y));
        x -= 6.0;
        let aw = text_width(&c.actions);
        x -= aw;
        c.actions.setFrame(rect(x, y + 1.0, aw, 16.0));
        x -= 12.0;
        c.divider.setFrame(rect(x, y + 1.0, 1.0, 16.0));
        x -= 12.0;
        c.primary.setHidden(primary.is_empty());
        c.primary_chip.view.setHidden(primary.is_empty());
        if !primary.is_empty() {
            let w = c.primary_chip.set("↵");
            x -= w;
            c.primary_chip.view.setFrameOrigin(NSPoint::new(x, y));
            x -= 6.0;
            c.primary.setStringValue(&NSString::from_str(primary));
            let pw = text_width(&c.primary);
            x -= pw;
            c.primary.setFrame(rect(x, y + 1.0, pw, 16.0));
        }
    }

    // ---- Keys ----

    fn step(&self, d: isize) {
        if let Some(a) = self.ivars().act.borrow_mut().as_mut() {
            a.sel = moved(a.sel, d, a.shown.len());
        } else {
            let n = selectable(&self.ivars().rows.borrow()).len();
            if n == 0 {
                return;
            }
            self.ivars()
                .selected
                .set(moved(self.ivars().selected.get(), d, n));
        }
        self.after_move();
    }

    fn jump(&self, last: bool) {
        let n = selectable(&self.ivars().rows.borrow()).len();
        self.ivars()
            .selected
            .set(if last { n.saturating_sub(1) } else { 0 });
        self.after_move();
    }

    fn after_move(&self) {
        if self.ivars().act.borrow().is_some() {
            self.draw_actions();
            self.update_footer();
        } else {
            self.layout();
            if let (Some(list), Some(i)) = (self.ivars().list.get(), self.current_item()) {
                crate::ui::announce(list, &format!("{}, {}", i.title, i.hint));
            }
        }
    }

    /// Esc: the actions list, then the query, then the bar.
    fn escape(&self) {
        if self.ivars().act.borrow().is_some() {
            self.close_actions();
        } else if !self.query().is_empty() {
            if let Some(f) = self.ivars().field.get() {
                f.setStringValue(ns_string!(""));
            }
            self.query_changed();
        } else {
            self.hide();
        }
    }

    /// Return: the primary action, or the chosen one in the actions list.
    fn accept(&self) {
        let acting = self
            .ivars()
            .act
            .borrow()
            .as_ref()
            .map(|a| (a.shown.get(a.sel).copied(), a.item.clone()));
        match acting {
            Some((Some(action), item)) => self.perform(action, item),
            Some((None, _)) => {}
            None => {
                if let Some(i) = self.current_item() {
                    self.perform(Action::Open, i);
                }
            }
        }
    }

    fn key_equivalent(&self, e: &NSEvent) -> bool {
        if !self.ivars().visible.get() {
            return false;
        }
        let f = e.modifierFlags();
        if !f.contains(NSEventModifierFlags::Command) {
            return false;
        }
        let key = e
            .charactersIgnoringModifiers()
            .map(|s| s.to_string())
            .unwrap_or_default();
        let c = chord(
            f.contains(NSEventModifierFlags::Control),
            f.contains(NSEventModifierFlags::Option),
            f.contains(NSEventModifierFlags::Shift),
            true,
            &key,
        );
        if c == "⌘K" {
            self.toggle_actions();
            return true;
        }
        let Some(item) = self
            .ivars()
            .act
            .borrow()
            .as_ref()
            .map(|a| a.item.clone())
            .or_else(|| self.current_item())
        else {
            return false;
        };
        let subscribed = self.is_subscribed(&item.kind);
        match actions_for(&item.kind, subscribed)
            .into_iter()
            .find(|a| *a != Action::Open && a.keys() == c)
        {
            Some(a) => {
                self.perform(a, item);
                true
            }
            None => false,
        }
    }

    fn is_subscribed(&self, kind: &Kind) -> bool {
        matches!(kind, Kind::Channel(c) if self.ivars().subs.borrow().contains(&c.id))
    }

    // ---- Actions list ----

    fn toggle_actions(&self) {
        if self.ivars().act.borrow().is_some() {
            self.close_actions();
        } else {
            self.open_actions();
        }
    }

    fn open_actions(&self) {
        let (Some(item), Some(panel), Some(c)) = (
            self.current_item(),
            self.ivars().panel.get(),
            self.ivars().chrome.get(),
        ) else {
            return;
        };
        let mtm = self.mtm();
        let p = pal();
        let all = actions_for(&item.kind, self.is_subscribed(&item.kind));
        let h = 46.0 + all.len() as f64 * ACT_ROW + 8.0;
        let view = flip(mtm, Some(p.bg), 10.0);
        view.setFrame(rect(W - ACT_W - 12.0, H - FOOT - h - 8.0, ACT_W, h));
        if let Some(l) = view.layer() {
            l.setBorderWidth(1.0);
            l.setBorderColor(Some(&color(p.line).CGColor()));
        }
        let field = NSTextField::new(mtm);
        field.setFrame(rect(12.0, 8.0, ACT_W - 24.0, 28.0));
        field.setBordered(false);
        field.setDrawsBackground(false);
        field.setFocusRingType(NSFocusRingType::None);
        field.setFont(Some(&crate::fonts::font(14.0, false)));
        field.setTextColor(Some(&color(p.ink)));
        field.setPlaceholderAttributedString(Some(&attributed(
            "Search actions…",
            14.0,
            false,
            p.mute,
        )));
        field.setAccessibilityLabel(Some(ns_string!("Search actions")));
        unsafe { field.setDelegate(Some(ProtocolObject::from_ref(self))) };
        view.addSubview(&field);
        let rule = flip(mtm, Some(p.line), 0.0);
        rule.setFrame(rect(0.0, 44.0, ACT_W, 1.0));
        view.addSubview(&rule);
        c.root.addSubview(&view);
        panel.makeFirstResponder(Some(&field));
        *self.ivars().act.borrow_mut() = Some(Act {
            view,
            field,
            item,
            shown: all.clone(),
            all,
            sel: 0,
            rows: Vec::new(),
        });
        self.draw_actions();
        self.update_footer();
    }

    fn close_actions(&self) {
        let a = self.ivars().act.borrow_mut().take();
        if let Some(a) = a {
            a.view.removeFromSuperview();
        }
        if let (Some(panel), Some(f)) = (self.ivars().panel.get(), self.ivars().field.get()) {
            panel.makeFirstResponder(Some(f));
        }
        self.update_footer();
    }

    fn act_filter(&self) {
        if let Some(a) = self.ivars().act.borrow_mut().as_mut() {
            let q = a.field.stringValue().to_string().to_lowercase();
            a.shown = a
                .all
                .iter()
                .copied()
                .filter(|x| {
                    let t = x.title(&a.item.kind).to_lowercase();
                    q.split_whitespace().all(|w| t.contains(w))
                })
                .collect();
            a.sel = 0;
        }
        self.draw_actions();
        self.update_footer();
    }

    fn draw_actions(&self) {
        let mtm = self.mtm();
        let p = pal();
        let mut guard = self.ivars().act.borrow_mut();
        let Some(a) = guard.as_mut() else { return };
        for r in a.rows.drain(..) {
            r.removeFromSuperview();
        }
        for (i, act) in a.shown.iter().enumerate() {
            let on = i == a.sel;
            let row = flip(mtm, on.then_some(p.hov), 8.0);
            if on {
                fill(&row, Some((p.ink, 0.10)));
            }
            row.setFrame(rect(6.0, 46.0 + i as f64 * ACT_ROW, ACT_W - 12.0, ACT_ROW));
            let t = label(mtm, act.title(&a.item.kind), 13.5, false, p.ink);
            t.setFrame(rect(10.0, 8.0, 170.0, 18.0));
            row.addSubview(&t);
            let chips = key_chips(act.keys());
            let mut x = ACT_W - 12.0 - 10.0;
            let list = if chips.is_empty() {
                vec![act.keys().to_owned()]
            } else {
                chips
            };
            for s in list.iter().rev() {
                let chip = Chip::new(mtm);
                let w = chip.set(s);
                x -= w;
                chip.view.setFrameOrigin(NSPoint::new(x, 8.0));
                row.addSubview(&chip.view);
                x -= 4.0;
            }
            let b = text_button(mtm, "", Some(self.as_ref()), sel!(actionClicked:));
            b.setFrame(rect(0.0, 0.0, ACT_W - 12.0, ACT_ROW));
            b.setTag(i as isize);
            b.setAccessibilityLabel(Some(&NSString::from_str(act.title(&a.item.kind))));
            row.addSubview(&b);
            a.view.addSubview(&row);
            a.rows.push(Retained::into_super(row));
        }
    }

    #[cfg(any(debug_assertions, feature = "test-hooks"))]
    fn test_actions(&self) {
        let pos = {
            let rows = self.ivars().rows.borrow();
            let sel = selectable(&rows);
            sel.iter()
                .position(|&i| matches!(&rows[i], Row::Item { item, .. } if matches!(item.kind, Kind::Video(_))))
        };
        self.ivars().selected.set(pos.unwrap_or(0));
        self.layout();
        self.open_actions();
    }

    // ---- Running ----

    fn record(&self, item: &Item) {
        // Searches have their own history, with its own pause switch.
        if matches!(item.kind, Kind::Search(_)) || !state::may_remember() {
            return;
        }
        let json = {
            let mut s = self.ivars().saved.borrow_mut();
            s.picked(item, now_ms());
            s.to_json()
        };
        state::write(move |s| s.put_setting(STATE_KEY, &json));
    }

    fn perform(&self, action: Action, item: Item) {
        let mtm = self.mtm();
        self.record(&item);
        self.hide();
        match action {
            Action::Open => open(mtm, &item.kind),
            Action::WatchLater => {
                if let Kind::Video(v) = item.kind {
                    state::with_store(
                        move |s| s.add_to_playlist(WATCH_LATER, &v),
                        |d, r| {
                            d.toast(if r.is_some() {
                                "Saved to Watch later"
                            } else {
                                "Couldn't save that. Try again."
                            })
                        },
                    );
                }
            }
            Action::Subscribe | Action::Unsubscribe => {
                if let Kind::Channel(c) = item.kind {
                    let on = action == Action::Subscribe;
                    state::with_store(
                        move |s| {
                            if on {
                                s.subscribe(&c, "mica")
                            } else {
                                s.unsubscribe(&c.id)
                            }
                        },
                        move |d, r| {
                            d.toast(match (r.is_some(), on) {
                                (false, _) => "Couldn't save that. Try again.",
                                (true, true) => "Subscribed",
                                (true, false) => "Unsubscribed",
                            })
                        },
                    );
                }
            }
            Action::CopyLink | Action::OpenInBrowser => {
                let Some(url) = web_link(&item.kind) else {
                    return;
                };
                if action == Action::CopyLink {
                    let pb = NSPasteboard::generalPasteboard();
                    pb.clearContents();
                    // SAFETY: framework constant, only read.
                    pb.setString_forType(&NSString::from_str(&url), unsafe {
                        NSPasteboardTypeString
                    });
                    crate::with_app(|d| d.toast("Link copied"));
                } else if !NSURL::URLWithString(&NSString::from_str(&url))
                    .is_some_and(|u| NSWorkspace::sharedWorkspace().openURL(&u))
                {
                    crate::with_app(|d| d.toast("Couldn't open the browser."));
                }
            }
        }
    }

    /// Close and give focus back. Frees the thumbnails and online results.
    fn hide(&self) {
        if !self.ivars().visible.replace(false) {
            return;
        }
        next_seq(&SEQ);
        if let Some(t) = self.ivars().task.borrow_mut().take() {
            t.abort();
        }
        if let Some(a) = self.ivars().act.borrow_mut().take() {
            a.view.removeFromSuperview();
        }
        if let Some(p) = self.ivars().panel.get() {
            let motion = !crate::launch::reduce_motion_enabled()
                && std::env::var_os("MICA_TEST_WINDOW").is_none();
            if motion {
                let f = p.frame();
                NSAnimationContext::beginGrouping();
                NSAnimationContext::currentContext().setDuration(0.12);
                p.animator().setAlphaValue(0.0);
                p.animator().setFrame_display(scaled(f, 0.98), true);
                NSAnimationContext::endGrouping();
                crate::runtime().spawn(async {
                    tokio::time::sleep(Duration::from_millis(130)).await;
                    crate::on_main(|_| {
                        with_palette(|p| {
                            if !p.ivars().visible.get()
                                && let Some(w) = p.ivars().panel.get()
                            {
                                w.orderOut(None);
                            }
                        })
                    });
                });
            } else {
                p.orderOut(None);
            }
        }
        self.ivars().epoch.set(self.ivars().epoch.get() + 1);
        for (_, s) in self.ivars().thumbs.borrow_mut().drain() {
            s.purge();
        }
        self.ivars().inflight.borrow_mut().clear();
        *self.ivars().online.borrow_mut() = Online::default();
        self.ivars().rows.borrow_mut().clear();
        for c in self.ivars().cells.borrow().iter() {
            c.reset();
            c.view.setHidden(true);
        }
        let owner = self.ivars().owner.borrow_mut().take();
        let previous = self.ivars().previous.borrow_mut().take();
        if let (Some(w), Some(r)) = (owner, previous) {
            w.makeFirstResponder(Some(&r));
        }
        crate::release_free_memory_soon();
    }
}

fn web_link(kind: &Kind) -> Option<String> {
    match kind {
        Kind::Video(v) if data::valid_video_id(&v.id) => {
            Some(format!("https://www.youtube.com/watch?v={}", v.id))
        }
        Kind::Channel(c) if data::valid_channel_id(&c.id) => {
            Some(format!("https://www.youtube.com/channel/{}", c.id))
        }
        _ => None,
    }
}

/// The default action of a row.
fn open(mtm: MainThreadMarker, kind: &Kind) {
    use crate::ui::Route;
    match kind {
        Kind::Command(id) => crate::menus::run(mtm, id),
        Kind::Go(name) => crate::with_app(|d| d.go_named(name)),
        Kind::Setting(id) => {
            if let Some(s) = SPECS.iter().find(|s| s.id == id) {
                crate::settings::show(mtm, Some(s.pane), Some(s.id));
            }
        }
        Kind::Shortcut(id) => {
            let row = mica_core::commands::COMMANDS
                .iter()
                .find(|c| c.id == id)
                .map(|c| c.id);
            crate::settings::show(mtm, Some(Pane::Shortcuts), row);
        }
        Kind::Theme(id) => crate::themestore::apply(id),
        Kind::Video(v) if data::valid_video_id(&v.id) => {
            let id = v.id.clone();
            crate::with_app(|d| d.navigate_front(Route::Watch(id)));
        }
        Kind::Channel(c) if data::valid_channel_id(&c.id) => {
            let id = c.id.clone();
            crate::with_app(|d| d.navigate_front(Route::Channel(id)));
        }
        Kind::Playlist(id) => {
            let id = id.clone();
            crate::with_app(|d| d.navigate_front(Route::Playlist(id)));
        }
        Kind::AddCategory(n) => {
            let n = n.clone();
            crate::with_app(move |d| d.home_add_named(&n));
        }
        Kind::Search(q) => {
            let q = q.clone();
            crate::with_app(|d| d.navigate_front(Route::Search(q)));
        }
        Kind::Video(_) | Kind::Channel(_) => {}
    }
}
