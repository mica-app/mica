//! Settings > Look: every surface as a tile with a small Mica on it, the colours, an own
//! picture, strength and videos per row. A choice is written to the settings at once; the
//! card then updates its marks in place (nothing is rebuilt). The tiles' small pictures
//! are decoded when the card is built and go with it when the pane or window closes.

use std::cell::RefCell;

use mica_core::settings::{
    BackgroundDim, LookColour, LookStrength, LookSurface, PictureText, VideosPerRow,
};
use mica_core::surface::{self, BLACK, COLOURS, DARK, LIGHT, OWN, Surface, WHITE};
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::*;
use objc2_foundation::*;
use objc2_quartz_core::{CAGradientLayer, CALayer};

use crate::guard;
use crate::state;
use crate::theme::{color, color_a, pal};
use crate::ui::{attributed, flip, label, rect, text_button};

const GAP: f64 = 14.0;
const PILL_H: f64 = 34.0;
const DOT: f64 = 46.0;
const DOT_W: f64 = 82.0;

#[derive(Clone, PartialEq)]
enum Mark {
    Surface(String),
    Colour(&'static str),
    Text(bool),
    PerRow(u8),
}

type Marked = (Mark, Retained<NSButton>, Retained<CALayer>);

struct Tile {
    id: String,
    light: bool,
    plain: bool,
    ground: Retained<CALayer>,
    fill: Retained<CALayer>,
}

pub struct Ivars {
    marks: RefCell<Vec<Marked>>,
    tiles: RefCell<Vec<Tile>>,
    slider: RefCell<Option<Retained<NSSlider>>>,
    dot_labels: RefCell<Vec<(&'static str, Retained<NSTextField>)>>,
    slider_note: RefCell<Option<Retained<NSTextField>>>,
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

        #[unsafe(method(tile:))]
        fn tile(&self, b: Option<&NSButton>) {
            guard(|| {
                let Some(id) = b.and_then(|b| b.identifier()).map(|s| s.to_string()) else {
                    return;
                };
                if id == OWN && state::get::<LookSurface>() != OWN {
                    return;
                }
                if id != OWN {
                    surface::apply_surface(&state::settings(), &id);
                }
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
                if state::get::<LookSurface>() == OWN {
                    state::settings().set::<BackgroundDim>(v.min(80));
                } else {
                    state::settings().set::<LookStrength>(v);
                }
                state::follow_settings();
                self.note();
            })
        }

        #[unsafe(method(choose:))]
        fn choose(&self, _s: Option<&AnyObject>) {
            guard(|| {
                if super::choose_picture(self.mtm()) {
                    self.after();
                }
            })
        }
    }
);

fn tile_colours(sf: &Surface, colour_id: &str) -> (u32, u32) {
    match surface::colour(colour_id) {
        Some(c) if sf.light => (surface::hex(c.paper), surface::hex(c.shade)),
        Some(c) => (surface::hex(c.ground), surface::hex(c.high)),
        // None keeps the grey: these two ends reproduce it through the mask.
        None if sf.light => (0xFAFAFB, 0x929293),
        None => (surface::DARK_GROUND + 1, 0xD4D4D4),
    }
}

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
            tiles: RefCell::default(),
            slider: RefCell::default(),
            dot_labels: RefCell::default(),
            slider_note: RefCell::default(),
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
        let mut y = 0.0;
        let head = |t: &str, y: &mut f64| {
            let l = label(mtm, t, 13.0, true, p.mute);
            l.setFrame(rect(0.0, *y, w, 18.0));
            self.addSubview(&l);
            *y += 26.0;
        };
        // Colour.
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
        // Surfaces.
        let cols = if w >= 1000.0 {
            5
        } else if w >= 680.0 {
            4
        } else {
            3
        };
        let tw = (w - GAP * (cols as f64 - 1.0)) / cols as f64;
        let th = (tw * 0.625).round();
        let colour_id = cur.clone();
        let cur_surface = state::get::<LookSurface>();
        for (title, group) in [
            (
                "Dark",
                DARK.iter().copied().chain([BLACK]).collect::<Vec<_>>(),
            ),
            (
                "Light",
                LIGHT.iter().copied().chain([WHITE]).collect::<Vec<_>>(),
            ),
        ] {
            head(title, &mut y);
            for (i, sf) in group.iter().enumerate() {
                let (cx, cy) = (
                    (i % cols) as f64 * (tw + GAP),
                    y + (i / cols) as f64 * (th + 38.0),
                );
                self.add_tile(mtm, sf, &colour_id, cx, cy, tw, th, cur_surface == sf.id);
            }
            y += group.len().div_ceil(cols) as f64 * (th + 38.0) + 12.0;
        }
        // Own picture.
        head("Yours", &mut y);
        let path = state::get::<mica_core::settings::BackgroundPicture>();
        if cur_surface == OWN
            && let Some(img) = crate::background::picture_thumb(&path, 360)
        {
            self.add_own_tile(mtm, &img, 0.0, y, tw, th);
        }
        let own_on = cur_surface == OWN;
        let c = pill(
            mtm,
            if own_on {
                "Choose another picture"
            } else {
                "Choose a picture"
            },
            false,
            me,
            sel!(choose:),
        );
        let cx = if own_on { tw + GAP } else { 0.0 };
        c.0.setFrame(rect(
            cx,
            y + if own_on { th / 2.0 - PILL_H / 2.0 } else { 0.0 },
            c.0.fittingSize().width + 30.0,
            PILL_H,
        ));
        self.addSubview(&c.0);
        y += if own_on { th + 14.0 } else { PILL_H + 14.0 };
        if own_on {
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
            y += PILL_H + 16.0;
        }
        y += 8.0;
        // Strength.
        head("Strength", &mut y);
        // SAFETY: the target is this card, which implements `strength:` and outlives the slider.
        let s = unsafe {
            NSSlider::sliderWithValue_minValue_maxValue_target_action(
                self.strength_value(),
                0.0,
                90.0,
                me,
                Some(sel!(strength:)),
                mtm,
            )
        };
        s.setFrame(rect(0.0, y, (w - 110.0).min(340.0), 24.0));
        s.setAccessibilityLabel(Some(ns_string!("Background strength")));
        self.addSubview(&s);
        let n = label(mtm, "", 13.0, false, p.mute);
        n.setFrame(rect(s.frame().size.width + 12.0, y + 2.0, 90.0, 18.0));
        self.addSubview(&n);
        *self.ivars().slider.borrow_mut() = Some(s);
        *self.ivars().slider_note.borrow_mut() = Some(n);
        self.note();
        y += 44.0;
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
        let s = if state::get::<LookSurface>() == OWN {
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

    #[allow(clippy::too_many_arguments)]
    fn add_tile(
        &self,
        mtm: MainThreadMarker,
        sf: &Surface,
        colour_id: &str,
        x: f64,
        y: f64,
        w: f64,
        h: f64,
        on: bool,
    ) {
        let me: Option<&AnyObject> = Some(self.as_ref());
        let pv = flip(mtm, None, 14.0);
        pv.setFrame(rect(x, y, w, h));
        let root = pv.layer().unwrap_or_default();
        let (g, f) = tile_colours(sf, colour_id);
        let ground = CALayer::new();
        ground.setFrame(root.bounds());
        ground.setBackgroundColor(Some(&color(g).CGColor()));
        root.addSublayer(&ground);
        let fill = CALayer::new();
        fill.setFrame(root.bounds());
        fill.setBackgroundColor(Some(&color(f).CGColor()));
        let plain = !surface::has_picture(sf);
        if !plain && let Some(img) = crate::background::surface_image(sf.id, true, true) {
            let m = CALayer::new();
            m.setFrame(root.bounds());
            // SAFETY: an alpha-only CGImage is valid layer contents; framework constant read.
            unsafe {
                m.setContentsGravity(objc2_quartz_core::kCAGravityResizeAspectFill);
                m.setContents(Some(&*(&*img as *const _ as *const AnyObject)));
                fill.setMask(Some(&m));
            }
            root.addSublayer(&fill);
        }
        mini_mica(&root, sf.light, w, h);
        self.addSubview(&pv);
        let b = text_button(mtm, "", me, sel!(tile:));
        b.setFrame(rect(x, y, w, h + 34.0));
        b.setIdentifier(Some(&NSString::from_str(sf.id)));
        b.setAccessibilityLabel(Some(&NSString::from_str(sf.name)));
        self.addSubview(&b);
        let l = label(mtm, sf.name, 13.5, true, pal().ink);
        l.setFrame(rect(x + 2.0, y + h + 10.0, w - 4.0, 18.0));
        self.addSubview(&l);
        let ring = CALayer::new();
        ring.setFrame(root.bounds());
        ring.setCornerRadius(14.0);
        ring.setBorderWidth(if on { 2.5 } else { 1.0 });
        ring.setBorderColor(Some(
            &if on {
                color(pal().ink)
            } else {
                color_a(pal().ink, 0.25)
            }
            .CGColor(),
        ));
        root.addSublayer(&ring);
        self.ivars()
            .marks
            .borrow_mut()
            .push((Mark::Surface(sf.id.to_owned()), b, ring));
        self.ivars().tiles.borrow_mut().push(Tile {
            id: sf.id.to_owned(),
            light: sf.light,
            plain,
            ground,
            fill,
        });
    }

    fn add_own_tile(
        &self,
        mtm: MainThreadMarker,
        img: &objc2_core_foundation::CFRetained<objc2_core_graphics::CGImage>,
        x: f64,
        y: f64,
        w: f64,
        h: f64,
    ) {
        let pv = flip(mtm, None, 14.0);
        pv.setFrame(rect(x, y, w, h));
        let root = pv.layer().unwrap_or_default();
        let pic = CALayer::new();
        pic.setFrame(root.bounds());
        // SAFETY: a CGImage is valid layer contents; framework constant read.
        unsafe {
            pic.setContentsGravity(objc2_quartz_core::kCAGravityResizeAspectFill);
            pic.setContents(Some(&*(&**img as *const _ as *const AnyObject)));
        }
        root.addSublayer(&pic);
        let light = state::get::<PictureText>() == "dark";
        mini_mica(&root, light, w, h);
        let ring = CALayer::new();
        ring.setFrame(root.bounds());
        ring.setCornerRadius(14.0);
        ring.setBorderWidth(2.5);
        ring.setBorderColor(Some(&color(pal().ink).CGColor()));
        root.addSublayer(&ring);
        self.addSubview(&pv);
        let l = label(mtm, "Your picture", 13.5, true, pal().ink);
        l.setFrame(rect(x + 2.0, y + h + 10.0, w - 4.0, 18.0));
        self.addSubview(&l);
    }

    /// Everything the choice changed, in place.
    fn after(&self) {
        state::follow_settings();
        let (cur, col) = (state::get::<LookSurface>(), state::get::<LookColour>());
        let per = state::get::<VideosPerRow>();
        let dark_text = state::get::<PictureText>() == "dark";
        for (m, b, l) in self.ivars().marks.borrow().iter() {
            let t = b.title().to_string();
            match m {
                Mark::Surface(id) => {
                    let on = *id == cur;
                    l.setBorderWidth(if on { 2.5 } else { 1.0 });
                    l.setBorderColor(Some(
                        &if on {
                            color(pal().ink)
                        } else {
                            color_a(pal().ink, 0.25)
                        }
                        .CGColor(),
                    ));
                }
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
            }
        }
        for (id, l) in self.ivars().dot_labels.borrow().iter() {
            l.setFont(Some(&crate::fonts::font(12.0, *id == col)));
        }
        for t in self.ivars().tiles.borrow().iter() {
            let Some(sf) = surface::find(&t.id) else {
                continue;
            };
            let (g, f) = tile_colours(&sf, &col);
            t.ground.setBackgroundColor(Some(&color(g).CGColor()));
            t.fill.setBackgroundColor(Some(&color(f).CGColor()));
            let _ = (t.light, t.plain);
        }
        if let Some(s) = self.ivars().slider.borrow().as_ref() {
            s.setDoubleValue(self.strength_value());
        }
        self.note();
    }
}

fn id_static(id: &str) -> &'static str {
    COLOURS
        .iter()
        .map(|c| c.id)
        .find(|c| *c == id)
        .unwrap_or("none")
}

/// The small Mica drawn on a tile: the bar, a title with two lines and three cards.
fn mini_mica(root: &CALayer, light: bool, w: f64, h: f64) {
    // One step off the palette's own colours, so a change of palette does not recolour them.
    let ink = if light { 0x141415 } else { 0xF5F5F4 };
    let add = |x: f64, y: f64, bw: f64, bh: f64, a: f64, r: f64| {
        let l = CALayer::new();
        l.setFrame(objc2_core_foundation::CGRect::new(
            objc2_core_foundation::CGPoint::new(x * w, y * h),
            objc2_core_foundation::CGSize::new(bw * w, bh * h),
        ));
        l.setBackgroundColor(Some(&color_a(ink, a).CGColor()));
        l.setCornerRadius(r);
        root.addSublayer(&l);
    };
    add(0.04, 0.12, 0.10, 0.76, 0.16, 5.0);
    add(0.19, 0.16, 0.38, 0.09, 0.85, 2.0);
    add(0.19, 0.30, 0.26, 0.05, 0.45, 2.0);
    add(0.19, 0.42, 0.14, 0.09, 0.85, 4.0);
    for i in 0..3 {
        add(0.19 + f64::from(i) * 0.265, 0.62, 0.24, 0.26, 0.18, 4.0);
    }
}
