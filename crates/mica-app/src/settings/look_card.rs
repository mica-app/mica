//! Settings > Look: the current Look (drawn small, with its name) and a button to the
//! Looks store, the light or dark choice, the fine-tuning that belongs to the current Look
//! (colour and strength for Stone, text and softness for your own picture) and videos per
//! row. A choice is written to the settings at once; the card then updates its marks in
//! place (nothing is rebuilt apart from the small preview).

use std::cell::RefCell;

use mica_core::looks::{self, Modes};
use mica_core::settings::{
    Appearance, AppearanceMode, BackgroundDim, LookColour, LookStrength, LookSurface, PictureText,
    VideosPerRow,
};
use mica_core::surface::{self, COLOURS, OWN};
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::*;
use objc2_foundation::*;
use objc2_quartz_core::{CAGradientLayer, CALayer};

use crate::guard;
use crate::state;
use crate::theme::{color, color_a, pal};
use crate::ui::{attributed, flip, label, rect, text_button, wrapping};

const PILL_H: f64 = 34.0;
const DOT: f64 = 46.0;
const DOT_W: f64 = 82.0;
const PREVIEW_W: f64 = 300.0;

#[derive(Clone, PartialEq)]
enum Mark {
    Colour(&'static str),
    Text(bool),
    PerRow(u8),
    Mode(&'static str),
}

type Marked = (Mark, Retained<NSButton>, Retained<CALayer>);

pub struct Ivars {
    marks: RefCell<Vec<Marked>>,
    slider: RefCell<Option<Retained<NSSlider>>>,
    dot_labels: RefCell<Vec<(&'static str, Retained<NSTextField>)>>,
    slider_note: RefCell<Option<Retained<NSTextField>>>,
    preview: RefCell<Option<Retained<crate::ui::FlipView>>>,
}

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[name = "MicaLookCard"]
    #[ivars = Ivars]
    pub struct Card;

    impl Card {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }

        #[unsafe(method(looks:))]
        fn looks(&self, _s: Option<&AnyObject>) {
            guard(|| crate::themestore::toggle(self.mtm()))
        }

        #[unsafe(method(mode:))]
        fn mode(&self, b: Option<&NSButton>) {
            guard(|| {
                let Some(id) = b.and_then(|b| b.identifier()).map(|s| s.to_string()) else {
                    return;
                };
                if looks::modes(&state::settings()) != Modes::Both {
                    return;
                }
                let m = match id.as_str() {
                    "light" => AppearanceMode::Light,
                    "dark" => AppearanceMode::Dark,
                    _ => AppearanceMode::System,
                };
                state::settings().set::<Appearance>(m);
                self.after();
            })
        }

        #[unsafe(method(colour:))]
        fn colour(&self, b: Option<&NSButton>) {
            guard(|| {
                let Some(id) = b.and_then(|b| b.identifier()).map(|s| s.to_string()) else {
                    return;
                };
                surface::apply_colour(&state::settings(), &id);
                self.after();
            })
        }

        #[unsafe(method(text:))]
        fn text(&self, b: Option<&NSButton>) {
            guard(|| {
                if let Some(b) = b {
                    surface::set_picture_text(&state::settings(), b.tag() == 1);
                    self.after();
                }
            })
        }

        #[unsafe(method(perRow:))]
        fn per_row(&self, b: Option<&NSButton>) {
            guard(|| {
                if let Some(b) = b {
                    state::settings().set::<VideosPerRow>(b.tag() as u8);
                    self.after();
                }
            })
        }

        #[unsafe(method(strength:))]
        fn strength(&self, s: Option<&NSSlider>) {
            guard(|| {
                let Some(s) = s else { return };
                let v = (90.0 - s.doubleValue()).round().clamp(0.0, 90.0) as u8;
                if looks::current_id(&state::settings()) == OWN {
                    state::settings().set::<BackgroundDim>(v.min(80));
                } else {
                    state::settings().set::<LookStrength>(v);
                }
                state::follow_settings();
                self.note();
            })
        }
    }
);

fn pill(
    mtm: MainThreadMarker,
    title: &str,
    on: bool,
    target: Option<&AnyObject>,
    action: objc2::runtime::Sel,
) -> (Retained<NSButton>, Retained<CALayer>) {
    let b = text_button(mtm, title, target, action);
    b.setWantsLayer(true);
    let l = b.layer().unwrap_or_default();
    l.setCornerRadius(PILL_H / 2.0);
    paint_pill(&b, &l, title, on);
    (b, l)
}

fn paint_dot(ring: &CALayer, on: bool) {
    ring.setBorderWidth(if on { 3.0 } else { 1.0 });
    ring.setBorderColor(Some(
        &if on {
            color(pal().ink)
        } else {
            color_a(pal().ink, 0.3)
        }
        .CGColor(),
    ));
}

fn paint_pill(b: &NSButton, l: &CALayer, title: &str, on: bool) {
    let (fg, bg) = if on {
        (pal().bg, pal().ink)
    } else {
        (pal().ink, pal().soft)
    };
    b.setAttributedTitle(&attributed(title, 14.0, true, fg));
    l.setBackgroundColor(Some(&color(bg).CGColor()));
}

impl Card {
    pub fn build(mtm: MainThreadMarker, w: f64) -> (Retained<Self>, f64) {
        let this = Self::alloc(mtm).set_ivars(Ivars {
            marks: RefCell::default(),
            slider: RefCell::default(),
            dot_labels: RefCell::default(),
            slider_note: RefCell::default(),
            preview: RefCell::default(),
        });
        // SAFETY: `init` on a freshly allocated object of this class.
        let this: Retained<Self> = unsafe { msg_send![super(this), init] };
        let h = this.fill(mtm, w);
        this.setFrame(rect(0.0, 0.0, w, h));
        (this, h)
    }

    fn fill(&self, mtm: MainThreadMarker, w: f64) -> f64 {
        let p = pal();
        let me: Option<&AnyObject> = Some(self.as_ref());
        let s = state::settings();
        let mut y = 0.0;
        let head = |t: &str, y: &mut f64| {
            let l = label(mtm, t, 13.0, true, p.mute);
            l.setFrame(rect(0.0, *y, w, 18.0));
            self.addSubview(&l);
            *y += 26.0;
        };
        // The current Look.
        let ph = (PREVIEW_W * 0.58).round();
        let pv = crate::themestore::current_preview(mtm, PREVIEW_W, ph);
        pv.setFrame(rect(0.0, y, PREVIEW_W, ph));
        self.addSubview(&pv);
        *self.ivars().preview.borrow_mut() = Some(pv);
        let (name, text) = looks::current_summary(&s);
        let tx = PREVIEW_W + 20.0;
        let tw = (w - tx).max(200.0);
        let n = label(mtm, &name, 20.0, true, p.ink);
        n.setFrame(rect(tx, y + 6.0, tw, 28.0));
        self.addSubview(&n);
        let d = wrapping(mtm, &text, 13.0, false, p.mute, 3);
        d.setFrame(rect(tx, y + 38.0, tw.min(420.0), 54.0));
        self.addSubview(&d);
        let b = text_button(mtm, "Looks…", me, sel!(looks:));
        b.setAttributedTitle(&attributed("Looks…", 14.0, true, p.bg));
        b.setWantsLayer(true);
        if let Some(l) = b.layer() {
            l.setCornerRadius(PILL_H / 2.0);
            l.setBackgroundColor(Some(&color(p.ink).CGColor()));
        }
        b.setFrame(rect(tx, y + ph - PILL_H, 110.0, PILL_H));
        b.setAccessibilityLabel(Some(ns_string!("Browse Looks")));
        self.addSubview(&b);
        y += ph + 28.0;
        // Light or dark.
        head("Light or dark", &mut y);
        let modes = looks::modes(&s);
        let cur = match s.get::<Appearance>() {
            AppearanceMode::Light => "light",
            AppearanceMode::Dark => "dark",
            AppearanceMode::System => "system",
        };
        let fixed = match modes {
            Modes::Both => None,
            Modes::DarkOnly => Some("dark"),
            Modes::LightOnly => Some("light"),
        };
        let mut x = 0.0;
        for (id, t) in [
            ("system", "Same as this Mac"),
            ("light", "Light"),
            ("dark", "Dark"),
        ] {
            let (b, l) = pill(mtm, t, fixed.unwrap_or(cur) == id, me, sel!(mode:));
            b.setIdentifier(Some(&NSString::from_str(id)));
            let bw = b.fittingSize().width + 30.0;
            b.setFrame(rect(x, y, bw, PILL_H));
            self.addSubview(&b);
            self.ivars()
                .marks
                .borrow_mut()
                .push((Mark::Mode(id_mode(id)), b, l));
            x += bw + 8.0;
        }
        if let Some(only) = fixed {
            let n = label(
                mtm,
                &format!("This Look is always {only}."),
                13.0,
                false,
                p.mute,
            );
            n.setFrame(rect(x + 6.0, y + 8.0, 300.0, 18.0));
            self.addSubview(&n);
        }
        y += PILL_H + 24.0;
        // What belongs to the current Look.
        let id = looks::current_id(&s);
        let tintable = id.starts_with("stone")
            && surface::find(&state::get::<LookSurface>())
                .is_some_and(|sf| surface::has_picture(&sf));
        let own = id == OWN;
        if tintable {
            head("Colour", &mut y);
            let mut x = 0.0;
            let names: Vec<(&'static str, &str)> = std::iter::once(("none", "No colour"))
                .chain(COLOURS.iter().map(|c| (c.id, c.name)))
                .collect();
            let cur = state::get::<LookColour>();
            for (id, name) in names {
                let b = text_button(mtm, "", me, sel!(colour:));
                b.setIdentifier(Some(&NSString::from_str(id)));
                b.setFrame(rect(x, y, DOT_W, DOT + 26.0));
                b.setAccessibilityLabel(Some(&NSString::from_str(&format!("Colour: {name}"))));
                let dot = flip(mtm, None, DOT / 2.0);
                dot.setFrame(rect(x + (DOT_W - DOT) / 2.0, y + 2.0, DOT, DOT));
                let root = dot.layer().unwrap_or_default();
                let (g, f) = match surface::colour(id) {
                    Some(c) => (surface::hex(c.ground), surface::hex(c.high)),
                    None => (0x0A0A0A, 0xEEEEED),
                };
                // Two tones, split on the diagonal: the colour's ground and its highlight.
                let two = CAGradientLayer::new();
                two.setFrame(root.bounds());
                // SAFETY: arrays of CGColor objects and numbers, as the layer expects.
                unsafe {
                    let (cg, cf) = (color(g).CGColor(), color(f).CGColor());
                    let as_obj = |c: &Retained<objc2_core_graphics::CGColor>| {
                        &*(&**c as *const _ as *const AnyObject)
                    };
                    let cols =
                        NSArray::from_slice(&[as_obj(&cg), as_obj(&cg), as_obj(&cf), as_obj(&cf)]);
                    two.setColors(Some(&cols));
                    let loc = NSArray::from_retained_slice(
                        &[0.0, 0.5, 0.5, 1.0].map(|v: f64| NSNumber::new_f64(v)),
                    );
                    two.setLocations(Some(&loc));
                }
                two.setStartPoint(objc2_core_foundation::CGPoint::new(0.0, 0.0));
                two.setEndPoint(objc2_core_foundation::CGPoint::new(1.0, 1.0));
                root.addSublayer(&two);
                let ring = CALayer::new();
                ring.setFrame(root.bounds());
                ring.setCornerRadius(DOT / 2.0);
                root.addSublayer(&ring);
                paint_dot(&ring, cur == id);
                self.addSubview(&dot);
                let l = label(mtm, name, 12.0, cur == id, pal().ink);
                l.setAlignment(NSTextAlignment::Center);
                l.setFrame(rect(x, y + DOT + 6.0, DOT_W, 16.0));
                self.addSubview(&l);
                // Over the dot and its name, or they take the click and the hover.
                self.addSubview(&b);
                self.ivars()
                    .marks
                    .borrow_mut()
                    .push((Mark::Colour(id_static(id)), b, ring));
                self.ivars()
                    .dot_labels
                    .borrow_mut()
                    .push((id_static(id), l));
                x += DOT_W + 4.0;
            }
            y += DOT + 26.0 - PILL_H;
            y += PILL_H + 24.0;
        }
        if own {
            head("Text", &mut y);
            let dark_text = state::get::<PictureText>() == "dark";
            let mut x = 0.0;
            for (t, d) in [("White text", false), ("Dark text", true)] {
                let (b, l) = pill(mtm, t, dark_text == d, me, sel!(text:));
                b.setTag(isize::from(d));
                let bw = b.fittingSize().width + 26.0;
                b.setFrame(rect(x, y, bw, PILL_H));
                self.addSubview(&b);
                self.ivars().marks.borrow_mut().push((Mark::Text(d), b, l));
                x += bw + 8.0;
            }
            y += PILL_H + 24.0;
        }
        if tintable || own {
            head(if own { "Softness" } else { "Strength" }, &mut y);
            // SAFETY: the target is this card, which implements `strength:` and outlives the slider.
            let sl = unsafe {
                NSSlider::sliderWithValue_minValue_maxValue_target_action(
                    self.strength_value(),
                    0.0,
                    90.0,
                    me,
                    Some(sel!(strength:)),
                    mtm,
                )
            };
            sl.setFrame(rect(0.0, y, (w - 110.0).min(340.0), 24.0));
            sl.setAccessibilityLabel(Some(ns_string!("Background strength")));
            self.addSubview(&sl);
            let n = label(mtm, "", 13.0, false, p.mute);
            n.setFrame(rect(sl.frame().size.width + 12.0, y + 2.0, 90.0, 18.0));
            self.addSubview(&n);
            *self.ivars().slider.borrow_mut() = Some(sl);
            *self.ivars().slider_note.borrow_mut() = Some(n);
            self.note();
            y += 44.0;
        }
        // Videos per row.
        head("Videos per row", &mut y);
        let per = state::get::<VideosPerRow>();
        let mut x = 0.0;
        for n in 2u8..=5 {
            let (b, l) = pill(mtm, &n.to_string(), per == n, me, sel!(perRow:));
            b.setTag(n as isize);
            b.setFrame(rect(x, y, 48.0, PILL_H));
            b.setAccessibilityLabel(Some(&NSString::from_str(&format!("{n} videos per row"))));
            self.addSubview(&b);
            self.ivars()
                .marks
                .borrow_mut()
                .push((Mark::PerRow(n), b, l));
            x += 56.0;
        }
        y + PILL_H + 8.0
    }

    fn strength_value(&self) -> f64 {
        let s = if looks::current_id(&state::settings()) == OWN {
            state::get::<BackgroundDim>()
        } else {
            state::get::<LookStrength>()
        };
        90.0 - f64::from(s)
    }

    fn note(&self) {
        if let (Some(s), Some(n)) = (
            self.ivars().slider.borrow().as_ref(),
            self.ivars().slider_note.borrow().as_ref(),
        ) {
            n.setStringValue(&NSString::from_str(if s.doubleValue() >= 89.5 {
                "Full"
            } else {
                "Softer"
            }));
        }
    }

    /// Everything the choice changed, in place.
    fn after(&self) {
        state::follow_settings();
        let col = state::get::<LookColour>();
        let per = state::get::<VideosPerRow>();
        let mode = match state::get::<Appearance>() {
            AppearanceMode::Light => "light",
            AppearanceMode::Dark => "dark",
            AppearanceMode::System => "system",
        };
        let dark_text = state::get::<PictureText>() == "dark";
        for (m, b, l) in self.ivars().marks.borrow().iter() {
            let t = b.title().to_string();
            match m {
                Mark::Colour(id) => {
                    paint_dot(l, *id == col);
                    // SAFETY: a plain string value.
                    unsafe {
                        b.setAccessibilityValue(Some(&NSString::from_str(if *id == col {
                            "selected"
                        } else {
                            ""
                        })))
                    };
                }
                Mark::Text(d) => paint_pill(b, l, &t, *d == dark_text),
                Mark::PerRow(n) => paint_pill(b, l, &n.to_string(), *n == per),
                Mark::Mode(id) => paint_pill(b, l, &t, *id == mode),
            }
        }
        for (id, l) in self.ivars().dot_labels.borrow().iter() {
            l.setFont(Some(&crate::fonts::font(12.0, *id == col)));
        }
        if let Some(s) = self.ivars().slider.borrow().as_ref() {
            s.setDoubleValue(self.strength_value());
        }
        self.note();
        let old = self.ivars().preview.borrow_mut().take();
        if let Some(old) = old {
            let f = old.frame();
            let new = crate::themestore::current_preview(self.mtm(), f.size.width, f.size.height);
            new.setFrame(f);
            self.addSubview_positioned_relativeTo(&new, NSWindowOrderingMode::Above, Some(&old));
            old.removeFromSuperview();
            *self.ivars().preview.borrow_mut() = Some(new);
        }
    }
}

fn id_mode(id: &str) -> &'static str {
    match id {
        "light" => "light",
        "dark" => "dark",
        _ => "system",
    }
}

fn id_static(id: &str) -> &'static str {
    COLOURS
        .iter()
        .map(|c| c.id)
        .find(|c| *c == id)
        .unwrap_or("none")
}
