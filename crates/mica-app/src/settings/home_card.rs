//! Settings > Home: the rows of Home as a list. Add by typing or with a quick pick, turn a
//! row off with its switch, drag rows into order (or move them with the buttons, which
//! keyboard and VoiceOver use), remove with Undo. Nothing here is rebuilt after a change:
//! rows are views that keep their identity and are moved, faded in or taken out one by one.
//! A dragged row follows the pointer, the others make way, and the order is written on drop.

use std::cell::{Cell, RefCell};

use mica_core::categories::{self, QUICK};
use mica_core::settings::{HomeCategories, HomeCategoriesOff};
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::*;
use objc2_foundation::*;

use crate::guard;
use crate::state;
use crate::theme::{color, color_a, pal};
use crate::ui::{announce, attributed, flip, label, motion, rect, text_button, wrapping};

const PADX: f64 = 24.0;
const ROW_H: f64 = 54.0;
const PILL_H: f64 = 34.0;
const FIELD_H: f64 = 44.0;
const STRIP_H: f64 = 44.0;

struct Slot {
    name: String,
    view: Retained<HomeRow>,
    on: Retained<NSSwitch>,
    up: Retained<NSButton>,
    down: Retained<NSButton>,
    del: Retained<NSButton>,
    text: Retained<NSTextField>,
    /// "Favourite" or "Always kept", beside the name.
    tag: Retained<NSTextField>,
    grip: Retained<NSView>,
}

struct Drag {
    /// Where the pointer took hold of the row, from the row's top.
    grab: f64,
}

pub struct Ivars {
    w: Cell<f64>,
    /// Top of the first row, set by `relayout`.
    top: Cell<f64>,
    slots: RefCell<Vec<Slot>>,
    off: RefCell<Vec<String>>,
    drag: RefCell<Option<Drag>>,
    /// The last removed row, for Undo: name, place, was off.
    removed: RefCell<Option<(String, usize, bool)>>,
    field: RefCell<Option<Retained<NSTextField>>>,
    field_box: RefCell<Option<Retained<NSView>>>,
    add: RefCell<Option<Retained<NSButton>>>,
    quick: RefCell<Vec<(String, Retained<NSButton>)>>,
    follows: RefCell<Vec<Retained<NSView>>>,
    /// Title, line and switch for each of the two Shorts switches.
    shorts: RefCell<Vec<Retained<NSView>>>,
    never_head: RefCell<Option<Retained<NSTextField>>>,
    never: RefCell<Vec<(String, Retained<NSButton>)>>,
    note: RefCell<Option<Retained<NSTextField>>>,
    undo: RefCell<Option<Retained<NSButton>>>,
    desc: RefCell<Option<Retained<NSTextField>>>,
    head: RefCell<Vec<Retained<NSView>>>,
}

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[name = "MicaHomeRow"]
    #[ivars = ()]
    pub struct HomeRow;

    impl HomeRow {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }

        #[unsafe(method(acceptsFirstMouse:))]
        fn accepts_first_mouse(&self, _e: Option<&NSEvent>) -> bool {
            true
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, e: &NSEvent) {
            guard(|| {
                if let Some((card, y)) = self.card_point(e) {
                    card.row_down(self, y);
                }
            })
        }

        #[unsafe(method(mouseDragged:))]
        fn mouse_dragged(&self, e: &NSEvent) {
            guard(|| {
                if let Some((card, y)) = self.card_point(e) {
                    card.row_dragged(self, y);
                }
            })
        }

        #[unsafe(method(mouseUp:))]
        fn mouse_up(&self, _e: &NSEvent) {
            guard(|| {
                if let Some(card) = self.card() {
                    card.row_up(self);
                }
            })
        }
    }
);

impl HomeRow {
    fn card(&self) -> Option<Retained<Card>> {
        // SAFETY: a plain superview read on the main thread.
        unsafe { self.superview() }.and_then(|s| s.downcast::<Card>().ok())
    }

    fn card_point(&self, e: &NSEvent) -> Option<(Retained<Card>, f64)> {
        let card = self.card()?;
        let p = card.convertPoint_fromView(e.locationInWindow(), None);
        Some((card, p.y))
    }
}

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[name = "MicaHomeCard"]
    #[ivars = Ivars]
    pub struct Card;

    impl Card {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }

        #[unsafe(method(addClicked:))]
        fn add_clicked(&self, _s: Option<&AnyObject>) {
            guard(|| {
                let typed = self
                    .ivars()
                    .field
                    .borrow()
                    .as_ref()
                    .map(|f| f.stringValue().to_string())
                    .unwrap_or_default();
                self.add(&typed);
            })
        }

        #[unsafe(method(quickClicked:))]
        fn quick_clicked(&self, b: Option<&NSButton>) {
            guard(|| {
                let name = b.and_then(|b| {
                    self.ivars()
                        .quick
                        .borrow()
                        .get(b.tag() as usize)
                        .map(|q| q.0.clone())
                });
                if let Some(n) = name {
                    self.add(&n);
                }
            })
        }

        #[unsafe(method(toggled:))]
        fn toggled(&self, s: Option<&NSSwitch>) {
            guard(|| {
                let Some(s) = s else { return };
                let Some(name) = self
                    .ivars()
                    .slots
                    .borrow()
                    .iter()
                    .find(|k| std::ptr::eq(&*k.on, s))
                    .map(|k| k.name.clone())
                else {
                    return;
                };
                let list = self.names();
                let mut off = self.ivars().off.borrow().clone();
                let on = s.state() == NSControlStateValueOn;
                categories::set_off(&list, &mut off, &name, !on);
                *self.ivars().off.borrow_mut() = off.clone();
                state::settings().set::<HomeCategoriesOff>(categories::join(&off));
                self.say(&format!(
                    "{name} is {} on Home",
                    if on { "shown" } else { "turned off" }
                ));
            })
        }

        #[unsafe(method(moveUp:))]
        fn move_up(&self, b: Option<&NSButton>) {
            guard(|| self.step(b, -1))
        }

        #[unsafe(method(moveDown:))]
        fn move_down(&self, b: Option<&NSButton>) {
            guard(|| self.step(b, 1))
        }

        #[unsafe(method(removeClicked:))]
        fn remove_clicked(&self, b: Option<&NSButton>) {
            guard(|| {
                if let Some(name) = b.and_then(|b| b.identifier()).map(|i| i.to_string()) {
                    self.remove(&name);
                }
            })
        }

        #[unsafe(method(followsToggled:))]
        fn follows_toggled(&self, s: Option<&NSSwitch>) {
            guard(|| {
                if let Some(s) = s {
                    let on = s.state() == NSControlStateValueOn;
                    state::settings().set::<mica_core::settings::HomeFollows>(on);
                    if on {
                        crate::taste::rebuild(|d| d.home_taste_changed());
                    } else {
                        crate::taste::forget();
                    }
                }
            })
        }

        #[unsafe(method(shortsToggled:))]
        fn shorts_toggled(&self, s: Option<&NSSwitch>) {
            guard(|| {
                if let Some(s) = s {
                    use mica_core::settings::{ShortsMode, ShortsOnHome};
                    let hide = s.state() == NSControlStateValueOn;
                    state::settings().set::<ShortsOnHome>(if hide {
                        ShortsMode::Hide
                    } else {
                        ShortsMode::Show
                    });
                }
            })
        }

        #[unsafe(method(barShortsToggled:))]
        fn bar_shorts_toggled(&self, s: Option<&NSSwitch>) {
            guard(|| {
                if let Some(s) = s {
                    state::settings().set::<mica_core::settings::SidebarShowShorts>(
                        s.state() != NSControlStateValueOn,
                    );
                }
            })
        }

        #[unsafe(method(bringBack:))]
        fn bring_back(&self, b: Option<&NSButton>) {
            guard(|| {
                if let Some(name) = b.and_then(|b| b.identifier()).map(|i| i.to_string()) {
                    let mut l = crate::home::Lists::load();
                    mica_core::categories::toggle(&mut l.never, &name);
                    l.save();
                    super::rerender_home();
                }
            })
        }

        #[unsafe(method(undoClicked:))]
        fn undo_clicked(&self, _s: Option<&AnyObject>) {
            guard(|| self.undo())
        }
    }
);

thread_local! {
    /// The card on screen, so a right-click menu can reach it.
    static LIVE: RefCell<Option<Retained<Card>>> = const { RefCell::new(None) };
}

/// Remove a category through the card on screen (with its Undo line).
pub(super) fn remove_named(name: &str) {
    if let Some(c) = LIVE.with_borrow(Clone::clone) {
        c.remove(name);
    }
}

fn symbol(name: &str, tip: &str) -> Option<Retained<NSImage>> {
    NSImage::imageWithSystemSymbolName_accessibilityDescription(
        &NSString::from_str(name),
        Some(&NSString::from_str(tip)),
    )
}

fn icon_button(
    mtm: MainThreadMarker,
    target: &AnyObject,
    action: objc2::runtime::Sel,
    sym: &str,
    tip: &str,
    name: &str,
) -> Retained<NSButton> {
    let b = text_button(mtm, "", Some(target), action);
    b.setImage(symbol(sym, tip).as_deref());
    b.setContentTintColor(Some(&color_a(pal().ink, 0.7)));
    b.setIdentifier(Some(&NSString::from_str(name)));
    b.setAccessibilityLabel(Some(&NSString::from_str(tip)));
    b.setToolTip(Some(&NSString::from_str(tip)));
    b
}

impl Card {
    pub fn build(mtm: MainThreadMarker, w: f64) -> (Retained<Self>, f64) {
        let this = Self::alloc(mtm).set_ivars(Ivars {
            w: Cell::new(w),
            top: Cell::new(0.0),
            slots: RefCell::default(),
            off: RefCell::default(),
            drag: RefCell::default(),
            removed: RefCell::default(),
            field: RefCell::default(),
            field_box: RefCell::default(),
            add: RefCell::default(),
            quick: RefCell::default(),
            follows: RefCell::default(),
            shorts: RefCell::default(),
            never_head: RefCell::default(),
            never: RefCell::default(),
            note: RefCell::default(),
            undo: RefCell::default(),
            desc: RefCell::default(),
            head: RefCell::default(),
        });
        // SAFETY: `init` on a freshly allocated object of this class.
        let this: Retained<Self> = unsafe { msg_send![super(this), init] };
        crate::ui::searchbar::glass_layer(&this, 22.0);
        LIVE.with_borrow_mut(|c| *c = Some(this.clone()));
        this.fill(mtm);
        let h = this.relayout();
        (this, h)
    }

    fn me(&self) -> &AnyObject {
        self.as_ref()
    }

    fn names(&self) -> Vec<String> {
        self.ivars()
            .slots
            .borrow()
            .iter()
            .map(|s| s.name.clone())
            .collect()
    }

    fn fill(&self, mtm: MainThreadMarker) {
        let p = pal();
        let me = self.me();
        let ic = NSImageView::new(mtm);
        ic.setImage(symbol("house", "Home").as_deref());
        ic.setContentTintColor(Some(&color(p.ink)));
        ic.setAccessibilityElement(false);
        let title = label(mtm, "Suggestions on Home", 20.0, true, p.ink);
        title.setAccessibilityRole(Some(unsafe { NSAccessibilityStaticTextRole }));
        let has_mine = !crate::taste::proposals(
            &categories::parse(&state::get::<HomeCategories>()),
            &categories::parse(&state::get::<mica_core::settings::HomeCategoriesNever>()),
        )
        .is_empty();
        let desc = wrapping(
            mtm,
            if has_mine {
                "Each one is a row on Home. Add your own, turn rows off, and drag them into the order you like. Bold names come from what you watch."
            } else {
                "Each one is a row on Home. Add your own, turn rows off, and drag them into the order you like."
            },
            14.0,
            false,
            p.mute,
            0,
        );
        let field_box = flip(mtm, None, 14.0);
        field_box.setWantsLayer(true);
        if let Some(l) = field_box.layer() {
            l.setBackgroundColor(Some(&color_a(p.ink, 0.08).CGColor()));
            l.setBorderWidth(1.0);
            l.setBorderColor(Some(&color_a(p.ink, 0.16).CGColor()));
        }
        let field = NSTextField::new(mtm);
        field.setPlaceholderAttributedString(Some(&attributed(
            "Add a category, such as Football",
            15.0,
            false,
            p.mute,
        )));
        field.setFont(Some(&crate::fonts::font(15.0, false)));
        field.setTextColor(Some(&color(p.ink)));
        field.setBordered(false);
        field.setDrawsBackground(false);
        field.setFocusRingType(NSFocusRingType::None);
        field.setAccessibilityLabel(Some(ns_string!("Add a category to Home")));
        // SAFETY: the card owns the field and outlives it.
        unsafe {
            field.setTarget(Some(me));
            field.setAction(Some(sel!(addClicked:)));
        }
        field_box.addSubview(&field);
        let add = crate::ui::pill_button(mtm, "+  Add", Some(me), sel!(addClicked:), true);
        add.setAccessibilityLabel(Some(ns_string!("Add category")));
        if let Some(l) = add.layer() {
            l.setCornerRadius(14.0);
        }
        let note = label(mtm, "", 13.0, false, p.mute);
        let undo = crate::ui::pill_button(mtm, "Undo", Some(me), sel!(undoClicked:), false);
        undo.setAttributedTitle(&attributed("Undo", 13.0, true, p.ink));
        undo.setHidden(true);
        for v in [
            ic.as_ref() as &NSView,
            &title,
            &desc,
            &field_box,
            &add,
            &note,
            &undo,
        ] {
            self.addSubview(v);
        }
        // The suggestions, then the built-in rows, so a removed one can come back.
        // From what the person watches first (in bold), one click to add.
        let have = categories::parse(&state::get::<HomeCategories>());
        let never = categories::parse(&state::get::<mica_core::settings::HomeCategoriesNever>());
        let mine = crate::taste::proposals(&have, &never);
        let mut picks: Vec<String> = mine.clone();
        for q in QUICK {
            if !picks.iter().any(|x| x.eq_ignore_ascii_case(q)) {
                picks.push((*q).to_owned());
            }
        }
        for d in categories::parse(categories::DEFAULT) {
            if !picks.iter().any(|q| q.eq_ignore_ascii_case(&d)) {
                picks.push(d);
            }
        }
        for (i, q) in picks.iter().enumerate() {
            let b = crate::ui::pill_button(mtm, q, Some(me), sel!(quickClicked:), false);
            b.setTag(i as isize);
            let own = mine.contains(q);
            b.setAttributedTitle(&attributed(q, 14.0, own, p.ink));
            b.setAccessibilityLabel(Some(&NSString::from_str(&format!(
                "Add {q} to Home{}",
                if own {
                    ", suggested from what you watch"
                } else {
                    ""
                }
            ))));
            if let Some(l) = b.layer() {
                l.setCornerRadius(PILL_H / 2.0);
            }
            self.addSubview(&b);
            self.ivars().quick.borrow_mut().push((q.clone(), b));
        }
        *self.ivars().head.borrow_mut() = vec![
            Retained::into_super(Retained::into_super(ic)),
            Retained::into_super(Retained::into_super(title)),
        ];
        *self.ivars().desc.borrow_mut() = Some(desc);
        *self.ivars().field.borrow_mut() = Some(field);
        *self.ivars().field_box.borrow_mut() = Some(Retained::into_super(field_box));
        *self.ivars().add.borrow_mut() = Some(add);
        *self.ivars().note.borrow_mut() = Some(note);
        *self.ivars().undo.borrow_mut() = Some(undo);
        let ft = label(mtm, "Home follows what you watch", 15.0, true, p.ink);
        let fd = wrapping(
            mtm,
            "Adds rows such as New from a channel you watch a lot. They are worked out on this Mac from your history; nothing is sent.",
            12.0,
            false,
            p.mute,
            0,
        );
        let fs = NSSwitch::new(mtm);
        fs.setState(if state::get::<mica_core::settings::HomeFollows>() {
            NSControlStateValueOn
        } else {
            NSControlStateValueOff
        });
        fs.setIdentifier(Some(ns_string!("home_follows")));
        fs.setAccessibilityLabel(Some(ns_string!("Home follows what you watch")));
        super::contrast_switch(&fs);
        // SAFETY: the card owns the switch and outlives it.
        unsafe {
            fs.setTarget(Some(me));
            fs.setAction(Some(sel!(followsToggled:)));
        }
        for v in [ft.as_ref() as &NSView, &fd, fs.as_ref()] {
            self.addSubview(v);
        }
        *self.ivars().follows.borrow_mut() = vec![
            Retained::into_super(Retained::into_super(ft)),
            Retained::into_super(Retained::into_super(fd)),
            Retained::into_super(Retained::into_super(fs)),
        ];
        let mut shorts = Vec::new();
        for (title, line, key, on, act) in [
            (
                "Hide Shorts on Home",
                "Takes Shorts out of every row on Home, including suggestions and categories. Turn it off to bring them back.",
                "shorts_on_home",
                state::get::<mica_core::settings::ShortsOnHome>()
                    == mica_core::settings::ShortsMode::Hide,
                sel!(shortsToggled:),
            ),
            (
                "Hide Shorts in the side bar",
                "Takes Shorts out of the bar on the left. Turn it off to bring it back.",
                "sidebar_show_shorts",
                !state::get::<mica_core::settings::SidebarShowShorts>(),
                sel!(barShortsToggled:),
            ),
        ] {
            let t = label(mtm, title, 15.0, true, p.ink);
            let d = wrapping(mtm, line, 12.0, false, p.mute, 0);
            let sw = NSSwitch::new(mtm);
            sw.setState(if on {
                NSControlStateValueOn
            } else {
                NSControlStateValueOff
            });
            sw.setIdentifier(Some(&NSString::from_str(key)));
            sw.setAccessibilityLabel(Some(&NSString::from_str(title)));
            super::contrast_switch(&sw);
            // SAFETY: the card owns the switch and outlives it.
            unsafe {
                sw.setTarget(Some(me));
                sw.setAction(Some(act));
            }
            for v in [t.as_ref() as &NSView, &d, sw.as_ref()] {
                self.addSubview(v);
            }
            shorts.push(Retained::into_super(Retained::into_super(t)));
            shorts.push(Retained::into_super(Retained::into_super(d)));
            shorts.push(Retained::into_super(Retained::into_super(sw)));
        }
        *self.ivars().shorts.borrow_mut() = shorts;
        let list = categories::parse(&state::get::<HomeCategories>());
        let never = categories::parse(&state::get::<mica_core::settings::HomeCategoriesNever>());
        if !never.is_empty() {
            let h = label(mtm, "Never shown on Home", 15.0, true, p.ink);
            self.addSubview(&h);
            *self.ivars().never_head.borrow_mut() = Some(h);
            for n in &never {
                let b = crate::ui::pill_button(mtm, n, Some(me), sel!(bringBack:), false);
                b.setAttributedTitle(&attributed(
                    &format!("{n}  ·  Bring back"),
                    14.0,
                    false,
                    p.ink,
                ));
                b.setIdentifier(Some(&NSString::from_str(n)));
                b.setAccessibilityLabel(Some(&NSString::from_str(&format!(
                    "Bring {n} back to Home"
                ))));
                if let Some(l) = b.layer() {
                    l.setCornerRadius(PILL_H / 2.0);
                }
                self.addSubview(&b);
                self.ivars().never.borrow_mut().push((n.clone(), b));
            }
        }
        *self.ivars().off.borrow_mut() = categories::parse(&state::get::<HomeCategoriesOff>());
        for n in &list {
            self.push_slot(mtm, n, list.len());
        }
    }

    fn push_slot(&self, mtm: MainThreadMarker, name: &str, _n: usize) {
        let p = pal();
        let me = self.me();
        let view: Retained<HomeRow> = {
            let v = HomeRow::alloc(mtm).set_ivars(());
            // SAFETY: `init` on a freshly allocated object of this class.
            unsafe { msg_send![super(v), init] }
        };
        view.setWantsLayer(true);
        view.setIdentifier(Some(&NSString::from_str(&format!("topic:{name}"))));
        let grip = NSImageView::new(mtm);
        grip.setImage(symbol("line.3.horizontal", "Drag to reorder").as_deref());
        grip.setContentTintColor(Some(&color_a(p.ink, 0.55)));
        grip.setAccessibilityElement(false);
        let text = label(mtm, name, 15.0, true, p.ink);
        let tag = label(mtm, "", 12.0, false, p.mute);
        let on = NSSwitch::new(mtm);
        let is_off = self
            .ivars()
            .off
            .borrow()
            .iter()
            .any(|o| o.eq_ignore_ascii_case(name));
        on.setState(if is_off {
            NSControlStateValueOff
        } else {
            NSControlStateValueOn
        });
        on.setIdentifier(Some(ns_string!("home_categories_off")));
        on.setAccessibilityLabel(Some(&NSString::from_str(&format!("Show {name} on Home"))));
        super::contrast_switch(&on);
        // SAFETY: the card owns the row and outlives it.
        unsafe {
            on.setTarget(Some(me));
            on.setAction(Some(sel!(toggled:)));
        }
        let up = icon_button(
            mtm,
            me,
            sel!(moveUp:),
            "chevron.up",
            &format!("Move {name} up"),
            name,
        );
        let down = icon_button(
            mtm,
            me,
            sel!(moveDown:),
            "chevron.down",
            &format!("Move {name} down"),
            name,
        );
        let del = icon_button(
            mtm,
            me,
            sel!(removeClicked:),
            "xmark",
            &format!("Remove {name}"),
            name,
        );
        for v in [
            grip.as_ref() as &NSView,
            &text,
            &tag,
            &up,
            &down,
            &del,
            on.as_ref(),
        ] {
            view.addSubview(v);
        }
        self.addSubview(&view);
        self.ivars().slots.borrow_mut().push(Slot {
            name: name.to_owned(),
            view,
            on,
            up,
            down,
            del,
            text,
            tag,
            grip: Retained::into_super(Retained::into_super(grip)),
        });
    }

    fn slot_y(&self, i: usize) -> f64 {
        self.ivars().top.get() + i as f64 * ROW_H
    }

    /// Put every part in its place at the card's width; returns the card's height. Rows
    /// keep their views, only frames change.
    fn relayout(&self) -> f64 {
        let w = self.ivars().w.get();
        let iv = self.ivars();
        let inner = w - 2.0 * PADX;
        let head = iv.head.borrow();
        head[0].setFrame(rect(PADX, 26.0, 20.0, 20.0));
        head[1].setFrame(rect(PADX + 32.0, 22.0, inner - 32.0, 28.0));
        let mut y = 56.0;
        if let Some(d) = iv.desc.borrow().as_ref() {
            let dh = crate::ui::text_height(d, inner).ceil();
            d.setFrame(rect(PADX, y, inner, dh));
            y += dh + 16.0;
        }
        let add_w = 96.0;
        if let (Some(fb), Some(f), Some(a)) = (
            iv.field_box.borrow().as_ref(),
            iv.field.borrow().as_ref(),
            iv.add.borrow().as_ref(),
        ) {
            fb.setFrame(rect(PADX, y, inner - add_w - 10.0, FIELD_H));
            f.setFrame(rect(16.0, 12.0, inner - add_w - 10.0 - 32.0, 20.0));
            a.setFrame(rect(PADX + inner - add_w, y, add_w, FIELD_H));
        }
        y += FIELD_H + 14.0;
        // Quick picks that are not on Home yet, wrapping at the card's width.
        let have = self.names();
        let never = categories::parse(&state::get::<mica_core::settings::HomeCategoriesNever>());
        let (mut x, mut any) = (PADX, false);
        for (name, b) in iv.quick.borrow().iter() {
            let taken =
                have.iter().any(|h| h.eq_ignore_ascii_case(name)) || categories::has(&never, name);
            b.setHidden(taken);
            if taken {
                continue;
            }
            any = true;
            let bw = b.attributedTitle().size().width.ceil() + 32.0;
            if x + bw > PADX + inner && x > PADX {
                x = PADX;
                y += PILL_H + 8.0;
            }
            b.setFrame(rect(x, y, bw, PILL_H));
            x += bw + 8.0;
        }
        // Rows start so the gap from the last block to a name is the same 18 pt as between
        // the blocks below (a row's name sits 17 pt below its top).
        if any {
            y += PILL_H + 1.0;
        } else {
            y -= 13.0;
        }
        iv.top.set(y);
        let hidden_for_drag = iv.drag.borrow().is_some();
        for (i, s) in iv.slots.borrow().iter().enumerate() {
            if hidden_for_drag && s.view.layer().is_some_and(|l| l.zPosition() > 1.0) {
                continue;
            }
            self.place(s, i, w);
        }
        y += iv.slots.borrow().len() as f64 * ROW_H - 3.0;
        if let [t, d, sw] = &iv.follows.borrow()[..] {
            let tw = inner - 70.0;
            t.setFrame(rect(PADX, y, tw, 20.0));
            let dh = d
                .downcast_ref::<NSTextField>()
                .map_or(16.0, |d| crate::ui::text_height(d, tw).ceil());
            d.setFrame(rect(PADX, y + 24.0, tw, dh));
            sw.setFrame(rect(PADX + inner - 38.0, y + 4.0, 38.0, 22.0));
            y += 24.0 + dh + 14.0;
        }
        for g in iv.shorts.borrow().chunks(3) {
            let [t, d, sw] = g else { continue };
            let tw = inner - 70.0;
            t.setFrame(rect(PADX, y, tw, 20.0));
            let dh = d
                .downcast_ref::<NSTextField>()
                .map_or(16.0, |d| crate::ui::text_height(d, tw).ceil());
            d.setFrame(rect(PADX, y + 24.0, tw, dh));
            sw.setFrame(rect(PADX + inner - 38.0, y + 4.0, 38.0, 22.0));
            y += 24.0 + dh + 14.0;
        }
        if let Some(h) = iv.never_head.borrow().as_ref() {
            h.setFrame(rect(PADX, y, inner, 20.0));
            y += 28.0;
            let mut x = PADX;
            for (_, b) in iv.never.borrow().iter() {
                let bw = b.attributedTitle().size().width.ceil() + 32.0;
                if x + bw > PADX + inner && x > PADX {
                    x = PADX;
                    y += PILL_H + 8.0;
                }
                b.setFrame(rect(x, y, bw, PILL_H));
                x += bw + 8.0;
            }
            y += PILL_H + 14.0;
        }
        if let (Some(n), Some(u)) = (iv.note.borrow().as_ref(), iv.undo.borrow().as_ref()) {
            let uw = 70.0;
            n.setFrame(rect(PADX, y + 10.0, inner - uw - 10.0, 20.0));
            u.setFrame(rect(PADX + inner - uw, y + 4.0, uw, 32.0));
        }
        y += STRIP_H + 8.0;
        let f = self.frame();
        self.setFrame(rect(f.origin.x, f.origin.y, w, y));
        y
    }

    /// One row's parts inside its frame (the row's frame is set by the caller).
    fn place(&self, s: &Slot, i: usize, w: f64) {
        s.view.setFrame(rect(8.0, self.slot_y(i), w - 16.0, ROW_H));
        let rw = w - 16.0;
        s.grip.setFrame(rect(15.0, 17.0, 20.0, 20.0));
        let nw = attributed(&s.name, 15.0, true, pal().ink)
            .size()
            .width
            .ceil();
        s.text
            .setFrame(rect(48.0, 17.0, (rw - 48.0 - 161.0).min(nw + 4.0), 20.0));
        let l = crate::home::Lists::load();
        let tag = if categories::has(&l.fav, &s.name) {
            "Favourite"
        } else if categories::has(&l.keep, &s.name) {
            "Always kept"
        } else {
            ""
        };
        s.tag.setStringValue(&NSString::from_str(tag));
        s.tag.setFrame(rect(48.0 + nw + 14.0, 19.0, 120.0, 16.0));
        // The row sits 8 pt inside the card, so the switch ends where the switches below
        // end (PADX from the card's edge); the three 10 pt pictures are 22 pt apart.
        s.up.setFrame(rect(rw - 161.0, 11.0, 32.0, 32.0));
        s.down.setFrame(rect(rw - 129.0, 11.0, 32.0, 32.0));
        s.del.setFrame(rect(rw - 97.0, 11.0, 32.0, 32.0));
        s.on.setFrame(rect(rw - 54.0, 16.0, 38.0, 22.0));
    }

    /// Everything that depends on the order: edge buttons off, labels, position of each row.
    fn settle(&self, animate: bool, except: Option<usize>) {
        let w = self.ivars().w.get();
        let n = self.ivars().slots.borrow().len();
        let animate = animate && !crate::launch::reduce_motion_enabled();
        for (i, s) in self.ivars().slots.borrow().iter().enumerate() {
            s.up.setEnabled(i > 0);
            s.down.setEnabled(i + 1 < n);
            if Some(i) == except {
                continue;
            }
            let old = s.view.frame().origin.y;
            self.place(s, i, w);
            let new = self.slot_y(i);
            if animate
                && (old - new).abs() > 0.5
                && let Some(l) = s.view.layer()
            {
                motion::animate(
                    &l,
                    "transform.translation.y",
                    old - new,
                    0.0,
                    motion::CHANGE_SECS,
                );
            }
        }
    }

    fn say(&self, text: &str) {
        announce(self, text);
    }

    fn note(&self, text: &str, undo: bool) {
        if let Some(n) = self.ivars().note.borrow().as_ref() {
            n.setStringValue(&NSString::from_str(text));
        }
        if let Some(u) = self.ivars().undo.borrow().as_ref() {
            u.setHidden(!undo);
        }
        if !text.is_empty() {
            self.say(text);
        }
    }

    fn save_order(&self) {
        state::settings().set::<HomeCategories>(categories::join(&self.names()));
    }

    /// The content grew or shrank: the page's scroll area follows.
    fn resized(&self) {
        self.relayout();
        super::fit_document();
    }

    fn add(&self, typed: &str) {
        let mut list = self.names();
        let before = list.len();
        match categories::add(&mut list, typed) {
            Err(line) => self.note(line, false),
            Ok(name) => {
                if list.len() > before {
                    self.push_slot(self.mtm(), &name, list.len());
                    self.save_order();
                    self.settle(false, None);
                    if let Some(s) = self.ivars().slots.borrow().last()
                        && let (Some(l), false) =
                            (s.view.layer(), crate::launch::reduce_motion_enabled())
                    {
                        motion::animate(&l, "opacity", 0.0, 1.0, motion::CHANGE_SECS);
                    }
                    self.note(&format!("Added {name} to Home"), false);
                } else {
                    self.note(&format!("{name} is already on Home"), false);
                }
                if let Some(f) = self.ivars().field.borrow().as_ref() {
                    f.setStringValue(ns_string!(""));
                }
                self.resized();
            }
        }
    }

    fn index_of(&self, name: &str) -> Option<usize> {
        self.ivars()
            .slots
            .borrow()
            .iter()
            .position(|s| s.name == name)
    }

    fn step(&self, b: Option<&NSButton>, delta: isize) {
        let Some(name) = b.and_then(|b| b.identifier()).map(|i| i.to_string()) else {
            return;
        };
        let Some(i) = self.index_of(&name) else {
            return;
        };
        let j = i as isize + delta;
        let n = self.ivars().slots.borrow().len() as isize;
        if j < 0 || j >= n {
            return;
        }
        self.ivars().slots.borrow_mut().swap(i, j as usize);
        self.save_order();
        self.settle(true, None);
        self.say(&format!("{name} moved to place {} of {n}", j + 1));
    }

    fn remove(&self, name: &str) {
        let Some(i) = self.index_of(name) else { return };
        let was_off = self
            .ivars()
            .off
            .borrow()
            .iter()
            .any(|o| o.eq_ignore_ascii_case(name));
        let mut list = self.names();
        categories::remove(&mut list, name);
        let slot = self.ivars().slots.borrow_mut().remove(i);
        // The row fades out where it was and goes a moment later; the rest close the gap.
        if let (Some(l), false) = (slot.view.layer(), crate::launch::reduce_motion_enabled()) {
            l.setOpacity(0.0);
            motion::animate(&l, "opacity", 1.0, 0.0, motion::POINT_SECS);
            // SAFETY: removeFromSuperview takes no argument; the view is kept alive by the call.
            unsafe {
                slot.view.performSelector_withObject_afterDelay(
                    sel!(removeFromSuperview),
                    None,
                    0.16,
                )
            };
        } else {
            slot.view.removeFromSuperview();
        }
        let mut off = self.ivars().off.borrow().clone();
        categories::set_off(&list, &mut off, name, false);
        *self.ivars().off.borrow_mut() = off.clone();
        state::settings().set::<HomeCategoriesOff>(categories::join(&off));
        self.save_order();
        *self.ivars().removed.borrow_mut() = Some((name.to_owned(), i, was_off));
        self.settle(true, None);
        self.note(&format!("Removed {name}"), true);
        self.resized();
    }

    fn undo(&self) {
        let Some((name, at, was_off)) = self.ivars().removed.borrow_mut().take() else {
            return;
        };
        let mut list = self.names();
        categories::insert_at(&mut list, &name, at);
        if list.iter().position(|n| *n == name).is_none() {
            self.note("Home has 20 categories. Remove one to add another.", false);
            return;
        }
        if was_off {
            self.ivars().off.borrow_mut().push(name.clone());
            state::settings()
                .set::<HomeCategoriesOff>(categories::join(&self.ivars().off.borrow()));
        }
        self.push_slot(self.mtm(), &name, list.len());
        let slot = self.ivars().slots.borrow_mut().pop();
        if let Some(slot) = slot {
            let place = at.min(self.ivars().slots.borrow().len());
            self.ivars().slots.borrow_mut().insert(place, slot);
        }
        self.save_order();
        self.settle(false, None);
        if let Some(s) = self.ivars().slots.borrow().iter().find(|s| s.name == name)
            && let (Some(l), false) = (s.view.layer(), crate::launch::reduce_motion_enabled())
        {
            motion::animate(&l, "opacity", 0.0, 1.0, motion::CHANGE_SECS);
        }
        self.note(&format!("Put {name} back"), false);
        self.resized();
    }

    // ---- Dragging ----

    fn row_down(&self, row: &HomeRow, y: f64) {
        let Some(i) = self.row_index(row) else { return };
        *self.ivars().drag.borrow_mut() = Some(Drag {
            grab: y - self.slot_y(i),
        });
        if let Some(l) = row.layer() {
            l.setZPosition(10.0);
            l.setBackgroundColor(Some(&color_a(pal().ink, 0.12).CGColor()));
            l.setCornerRadius(14.0);
        }
    }

    fn row_index(&self, row: &HomeRow) -> Option<usize> {
        self.ivars()
            .slots
            .borrow()
            .iter()
            .position(|s| std::ptr::eq(&*s.view, row))
    }

    fn row_dragged(&self, row: &HomeRow, y: f64) {
        let Some(grab) = self.ivars().drag.borrow().as_ref().map(|d| d.grab) else {
            return;
        };
        let Some(i) = self.row_index(row) else { return };
        let n = self.ivars().slots.borrow().len();
        let top = self.slot_y(0);
        let ry = (y - grab).clamp(top, self.slot_y(n - 1));
        row.setFrameOrigin(NSPoint::new(row.frame().origin.x, ry));
        let to = (((ry - top) / ROW_H).round() as usize).min(n - 1);
        if to != i {
            let mut slots = self.ivars().slots.borrow_mut();
            let s = slots.remove(i);
            slots.insert(to, s);
            drop(slots);
            self.settle(true, Some(to));
        }
    }

    fn row_up(&self, row: &HomeRow) {
        if self.ivars().drag.borrow_mut().take().is_none() {
            return;
        }
        let Some(i) = self.row_index(row) else { return };
        let from = row.frame().origin.y;
        let to = self.slot_y(i);
        if let Some(l) = row.layer() {
            l.setBackgroundColor(None);
            l.setZPosition(0.0);
            if !crate::launch::reduce_motion_enabled() && (from - to).abs() > 0.5 {
                motion::animate(
                    &l,
                    "transform.translation.y",
                    from - to,
                    0.0,
                    motion::CHANGE_SECS,
                );
            }
        }
        row.setFrameOrigin(NSPoint::new(row.frame().origin.x, to));
        self.save_order();
        self.settle(false, None);
        self.say(&format!(
            "Order saved, {} is place {}",
            self.names()[i],
            i + 1
        ));
    }
}

// `MICA_TEST_HOME_ACT=add:Football;remove:News;undo;up:Gaming;drag:Music` runs steps on the card
// from a hidden window, 600 ms apart, for screenshots.
#[cfg(any(debug_assertions, feature = "test-hooks"))]
thread_local! {
    static TEST_CARD: RefCell<Option<Retained<Card>>> = const { RefCell::new(None) };
}

#[cfg(any(debug_assertions, feature = "test-hooks"))]
pub(super) fn test_script(card: Retained<Card>, spec: String) {
    TEST_CARD.with(|c| *c.borrow_mut() = Some(card));
    fn run(st: String, dy: f64, first: bool, last: bool) {
        crate::on_main(move |_| {
            if let Some(c) = TEST_CARD.with(|c| c.borrow().clone()) {
                c.test_step(&st, dy, first, last);
            }
        });
    }
    crate::runtime().spawn(async move {
        for st in spec.split(';').map(str::to_owned) {
            tokio::time::sleep(std::time::Duration::from_millis(900)).await;
            if st.starts_with("drag") {
                let (to, n) = (3.0 * ROW_H, 24);
                for i in 0..=n {
                    run(st.clone(), i as f64 / n as f64 * to, i == 0, i == n);
                    tokio::time::sleep(std::time::Duration::from_millis(150)).await;
                }
            } else {
                run(st, 0.0, false, false);
            }
        }
    });
}

#[cfg(any(debug_assertions, feature = "test-hooks"))]
impl Card {
    fn test_step(&self, st: &str, dy: f64, first: bool, last: bool) {
        let (cmd, arg) = st.split_once(':').unwrap_or((st, ""));
        match cmd {
            "add" => self.add(arg),
            "remove" => self.remove(arg),
            "undo" => self.undo(),
            "toggle" => {
                if let Some(s) = self.ivars().slots.borrow().iter().find(|s| s.name == arg) {
                    unsafe { s.on.performClick(None) };
                }
            }
            "up" | "down" => {
                let b = self
                    .ivars()
                    .slots
                    .borrow()
                    .iter()
                    .find(|s| s.name == arg)
                    .map(|s| {
                        if cmd == "up" {
                            s.up.clone()
                        } else {
                            s.down.clone()
                        }
                    });
                if let Some(b) = b {
                    unsafe { b.performClick(None) };
                }
            }
            "drag" => {
                let row = self
                    .ivars()
                    .slots
                    .borrow()
                    .iter()
                    .find(|s| s.name == arg)
                    .map(|s| s.view.clone());
                let Some(row) = row else { return };
                let y0 = self.slot_y(0) + ROW_H / 2.0;
                if first {
                    self.row_down(&row, y0);
                }
                self.row_dragged(&row, y0 + dy);
                if last {
                    self.row_up(&row);
                    eprintln!("home-card order {:?}", self.names());
                }
            }
            _ => {}
        }
    }
}
