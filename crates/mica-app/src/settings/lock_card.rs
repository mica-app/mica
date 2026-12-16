//! Settings > Lock in: what to lock, for how long, how to unlock early, and the Lock in
//! button. While a lock is on, the card shows what is locked, the time left and Unlock
//! (`lockpage::LockPanel`). A choice repaints its chips in place; nothing is rebuilt.

use std::cell::{Cell, RefCell};

use mica_core::lock::{self, What};
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::*;
use objc2_foundation::*;

use crate::guard;
use crate::lockin::{self, LENGTHS};
use crate::theme::{color, pal};
use crate::ui::{attributed, label, rect, text_button, wrapping};

const PAD: f64 = 24.0;
const CHIP_H: f64 = 38.0;

#[derive(Clone, Copy, PartialEq)]
enum Group {
    What(usize),
    Length(usize),
    How(bool),
}

pub struct Ivars {
    what: RefCell<Vec<What>>,
    length: Cell<usize>,
    device: Cell<bool>,
    chips: RefCell<Vec<(Group, Retained<NSButton>, String)>>,
}

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[name = "MicaLockCard"]
    #[ivars = Ivars]
    pub struct Card;

    impl Card {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }

        #[unsafe(method(pickWhat:))]
        fn pick_what(&self, b: Option<&NSButton>) {
            guard(|| {
                let Some(i) = b.map(|b| b.tag() as usize) else { return };
                let w = lock::ALL[i].0;
                let mut v = self.ivars().what.borrow_mut();
                match v.iter().position(|x| *x == w) {
                    Some(p) => {
                        v.remove(p);
                    }
                    None => v.push(w),
                }
                drop(v);
                self.paint();
            })
        }

        #[unsafe(method(pickLength:))]
        fn pick_length(&self, b: Option<&NSButton>) {
            guard(|| {
                if let Some(b) = b {
                    self.ivars().length.set(b.tag() as usize);
                    self.paint();
                }
            })
        }

        #[unsafe(method(pickHow:))]
        fn pick_how(&self, b: Option<&NSButton>) {
            guard(|| {
                if let Some(b) = b {
                    self.ivars().device.set(b.tag() == 1);
                    self.paint();
                }
            })
        }

        #[unsafe(method(lockNow:))]
        fn lock_now(&self, _s: Option<&AnyObject>) {
            guard(|| {
                let what = self.ivars().what.borrow().clone();
                let choice = LENGTHS[self.ivars().length.get()].1;
                crate::with_app(|d| {
                    if !lockin::start(d, &what, choice, self.ivars().device.get()) {
                        d.toast("Choose something to lock first");
                    }
                });
            })
        }
    }
);

impl Card {
    /// The card for the current state, and its height.
    pub fn build(mtm: MainThreadMarker, w: f64) -> (Retained<NSView>, f64) {
        if lockin::active() {
            let (panel, h) = crate::lockpage::card(mtm, w);
            crate::ui::searchbar::glass_layer(&panel, 22.0);
            return (Retained::into_super(panel), h);
        }
        let this = Self::alloc(mtm).set_ivars(Ivars {
            what: RefCell::new(vec![What::Shorts]),
            length: Cell::new(1),
            device: Cell::new(false),
            chips: RefCell::default(),
        });
        // SAFETY: `init` on a freshly allocated object of this class.
        let this: Retained<Self> = unsafe { msg_send![super(this), init] };
        this.ivars()
            .device
            .set(crate::state::get::<mica_core::settings::LockAuth>());
        crate::ui::searchbar::glass_layer(&this, 22.0);
        let h = this.fill(mtm, w);
        this.setFrame(rect(0.0, 0.0, w, h));
        this.paint();
        (Retained::into_super(this), h)
    }

    fn fill(&self, mtm: MainThreadMarker, w: f64) -> f64 {
        let p = pal();
        let me: &AnyObject = self.as_ref();
        let ic = NSImageView::new(mtm);
        ic.setImage(
            NSImage::imageWithSystemSymbolName_accessibilityDescription(
                &NSString::from_str("lock"),
                None,
            )
            .as_deref(),
        );
        ic.setContentTintColor(Some(&color(p.ink)));
        ic.setFrame(rect(PAD, 25.0, 20.0, 20.0));
        ic.setAccessibilityElement(false);
        self.addSubview(&ic);
        let t = label(mtm, "Lock in", 20.0, true, p.ink);
        t.setFrame(rect(PAD + 30.0, 22.0, w - 2.0 * PAD, 26.0));
        self.addSubview(&t);
        let d = wrapping(
            mtm,
            "Put away what distracts you, for as long as you choose.",
            14.0,
            false,
            p.mute,
            0,
        );
        d.setFrame(rect(PAD, 54.0, w - 2.0 * PAD, 20.0));
        self.addSubview(&d);
        let mut y = 90.0;
        let group =
            |title: &str, y: &mut f64, items: Vec<(Group, String, objc2::runtime::Sel, isize)>| {
                let h = label(mtm, title, 13.0, true, p.ink);
                h.setFrame(rect(PAD, *y, 300.0, 18.0));
                self.addSubview(&h);
                *y += 26.0;
                let mut x = PAD;
                for (g, text, action, tag) in items {
                    let b = text_button(mtm, &text, Some(me), action);
                    b.setTag(tag);
                    b.setWantsLayer(true);
                    if let Some(l) = b.layer() {
                        l.setCornerRadius(CHIP_H / 2.0);
                    }
                    let bw = attributed(&text, 14.0, true, p.ink).size().width.ceil() + 32.0;
                    if x + bw > w - PAD && x > PAD {
                        x = PAD;
                        *y += CHIP_H + 8.0;
                    }
                    b.setFrame(rect(x, *y, bw, CHIP_H));
                    b.setAccessibilityLabel(Some(&NSString::from_str(&text)));
                    b.setAccessibilityRole(Some(unsafe { NSAccessibilityCheckBoxRole }));
                    self.addSubview(&b);
                    self.ivars().chips.borrow_mut().push((g, b, text));
                    x += bw + 8.0;
                }
                *y += CHIP_H + 18.0;
            };
        group(
            "Lock",
            &mut y,
            lock::ALL
                .iter()
                .enumerate()
                .map(|(i, (_, n))| (Group::What(i), (*n).into(), sel!(pickWhat:), i as isize))
                .collect(),
        );
        group(
            "For",
            &mut y,
            LENGTHS
                .iter()
                .enumerate()
                .map(|(i, (n, _))| (Group::Length(i), (*n).into(), sel!(pickLength:), i as isize))
                .collect(),
        );
        group(
            "To unlock early",
            &mut y,
            vec![
                (
                    Group::How(false),
                    "Wait a minute first".into(),
                    sel!(pickHow:),
                    0,
                ),
                (
                    Group::How(true),
                    "Touch ID or password".into(),
                    sel!(pickHow:),
                    1,
                ),
            ],
        );
        let go = text_button(mtm, "Lock in", Some(me), sel!(lockNow:));
        go.setWantsLayer(true);
        if let Some(l) = go.layer() {
            l.setCornerRadius(CHIP_H / 2.0);
            l.setBackgroundColor(Some(&color(p.ink).CGColor()));
        }
        go.setAttributedTitle(&attributed("Lock in", 14.0, true, p.bg));
        go.setFrame(rect(PAD, y + 4.0, 110.0, 44.0));
        self.addSubview(&go);
        y + 4.0 + 44.0 + PAD
    }

    /// Mark the chips that are chosen: ink on the text colour, the others a faint wash.
    fn paint(&self) {
        let p = pal();
        let iv = self.ivars();
        for (g, b, text) in iv.chips.borrow().iter() {
            let on = match g {
                Group::What(i) => iv.what.borrow().contains(&lock::ALL[*i].0),
                Group::Length(i) => iv.length.get() == *i,
                Group::How(d) => iv.device.get() == *d,
            };
            b.setAttributedTitle(&attributed(text, 14.0, true, if on { p.bg } else { p.ink }));
            if let Some(l) = b.layer() {
                l.setBackgroundColor(Some(
                    &if on {
                        color(p.ink)
                    } else {
                        crate::theme::color_a(p.ink, 0.10)
                    }
                    .CGColor(),
                ));
            }
            // SAFETY: a plain string value.
            unsafe {
                b.setAccessibilityValue(Some(&NSString::from_str(if on { "selected" } else { "" })))
            };
        }
    }
}
