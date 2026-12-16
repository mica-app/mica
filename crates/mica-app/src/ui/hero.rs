//! Home's large picture: the video to carry on with, faded into the stone by two fixed
//! gradient masks that never animate, its title and progress, Carry on and Start over,
//! and small pictures to switch. The picture is fetched at 960 x 540. The view takes
//! items and never fetches by itself.

// shortcut: part D wires the callbacks; remove this allow when it has.
#![allow(dead_code)]

use super::*;
use objc2_core_graphics::CGColor;
use objc2_quartz_core::CAGradientLayer;

const MINI_W: f64 = 132.0;
const MINI_H: f64 = 74.0;
const MAX_MINIS: usize = 5;

type Callback = Rc<dyn Fn(&str)>;

#[derive(Clone, Debug)]
pub(crate) struct HeroItem {
    pub video: VideoItem,
    /// 0.0 to 1.0 of the video watched, if it was started.
    pub progress: Option<f64>,
    /// "12 min left", shown under the title.
    pub left: Option<String>,
}

#[derive(Clone)]
enum Act {
    Play,
    Restart,
    Pick(usize),
}

struct TargetIvars(Rc<dyn Fn(Act)>);

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "MicaHeroTarget"]
    #[ivars = TargetIvars]
    struct HeroTarget;

    unsafe impl NSObjectProtocol for HeroTarget {}

    impl HeroTarget {
        #[unsafe(method(play:))]
        fn play(&self, _b: &NSButton) {
            guard(|| (self.ivars().0)(Act::Play))
        }
        #[unsafe(method(restart:))]
        fn restart(&self, _b: &NSButton) {
            guard(|| (self.ivars().0)(Act::Restart))
        }
        #[unsafe(method(pick:))]
        fn pick(&self, b: &NSButton) {
            guard(|| (self.ivars().0)(Act::Pick(b.tag() as usize)))
        }
    }
);

#[derive(Default)]
struct Callbacks {
    play: Option<Callback>,
    restart: Option<Callback>,
    pick: Option<Rc<dyn Fn(usize)>>,
}

struct State {
    items: Vec<HeroItem>,
    current: usize,
    cb: Callbacks,
}

pub(crate) struct Hero {
    mtm: MainThreadMarker,
    root: Retained<FlipView>,
    fade: Retained<FlipView>,
    pic: Retained<FlipView>,
    title: Retained<NSTextField>,
    meta: Retained<NSTextField>,
    track: Retained<FlipView>,
    fill: Retained<FlipView>,
    go: Retained<NSButton>,
    again: Retained<NSButton>,
    minis: Vec<Retained<NSButton>>,
    target: Retained<HeroTarget>,
    st: Rc<RefCell<State>>,
}

fn clear_black(c: bool) -> Retained<AnyObject> {
    let col = if c {
        NSColor::clearColor()
    } else {
        NSColor::blackColor()
    };
    let cg: Retained<CGColor> = col.CGColor();
    // SAFETY: CGColor is toll-free bridged to an object CAGradientLayer accepts.
    unsafe { Retained::cast_unchecked(cg) }
}

/// A horizontal or vertical alpha ramp used as a mask: clear until `from`, opaque after
/// (`fade_in`), or opaque until `from`, clear after.
fn ramp(vertical: bool, from: f64, fade_in: bool) -> Retained<CAGradientLayer> {
    let g = CAGradientLayer::new();
    let (a, b) = (clear_black(fade_in), clear_black(!fade_in));
    // SAFETY: an array of CGColors, as `colors` requires.
    unsafe { g.setColors(Some(&NSArray::from_retained_slice(&[a, b]))) };
    let stops = NSArray::from_retained_slice(&[NSNumber::new_f64(0.0), NSNumber::new_f64(from)]);
    g.setLocations(Some(&stops));
    if vertical {
        g.setStartPoint(NSPoint::new(0.5, 0.0));
        g.setEndPoint(NSPoint::new(0.5, 1.0));
    } else {
        g.setStartPoint(NSPoint::new(0.0, 0.5));
        g.setEndPoint(NSPoint::new(1.0, 0.5));
    }
    g
}

impl Hero {
    pub(crate) fn new(mtm: MainThreadMarker) -> Hero {
        let st = Rc::new(RefCell::new(State {
            items: Vec::new(),
            current: 0,
            cb: Callbacks::default(),
        }));
        let weak = Rc::downgrade(&st);
        let handler = Rc::new(move |act: Act| {
            let Some(st) = weak.upgrade() else { return };
            let (cb, arg) = {
                let s = st.borrow();
                let id = s.items.get(s.current).map(|i| i.video.id.clone());
                match act {
                    Act::Pick(i) => {
                        let cb = s.cb.pick.clone();
                        drop(s);
                        if let Some(cb) = cb {
                            cb(i);
                        }
                        return;
                    }
                    Act::Play => (s.cb.play.clone(), id),
                    Act::Restart => (s.cb.restart.clone(), id),
                }
            };
            if let (Some(cb), Some(id)) = (cb, arg) {
                cb(&id);
            }
        });
        let target = HeroTarget::alloc(mtm).set_ivars(TargetIvars(handler));
        // SAFETY: `init` on a freshly allocated object of this class.
        let target: Retained<HeroTarget> = unsafe { msg_send![super(target), init] };
        let t: &AnyObject = &target;
        let root = flip(mtm, None, 0.0);
        // The picture sits in `fade`, which carries the bottom mask; the picture itself
        // carries the left one. Text and buttons are outside both.
        let fade = flip(mtm, None, 0.0);
        fade.setWantsLayer(true);
        let pic = flip(mtm, Some(pal().soft), 0.0);
        fade.addSubview(&pic);
        root.addSubview(&fade);
        if let (Some(l), Some(c)) = (pic.layer(), fade.layer()) {
            // SAFETY: framework constant, only read.
            l.setContentsGravity(unsafe { objc2_quartz_core::kCAGravityResizeAspectFill });
            // SAFETY: fresh gradient layers, owned by their layers from here on.
            unsafe {
                l.setMask(Some(&ramp(false, 0.34, true)));
                c.setMask(Some(&ramp(true, 0.74, false)));
            }
        }
        let title = wrapping(mtm, "", 40.0, true, pal().ink, 4);
        let meta = label(mtm, "", 15.5, false, pal().ink);
        let track = flip(mtm, Some(pal().line), 3.0);
        let fill = flip(mtm, Some(pal().acc), 3.0);
        track.addSubview(&fill);
        let go = pill_button(mtm, "Carry on", Some(t), sel!(play:), true);
        let again = pill_button(mtm, "Start over", Some(t), sel!(restart:), false);
        for v in [&*title as &NSView, &meta, &track, &go, &again] {
            root.addSubview(v);
        }
        Hero {
            mtm,
            root,
            fade,
            pic,
            title,
            meta,
            track,
            fill,
            go,
            again,
            minis: Vec::new(),
            target,
            st,
        }
    }

    pub(crate) fn view(&self) -> &NSView {
        &self.root
    }

    pub(crate) fn on_play(&self, f: Rc<dyn Fn(&str)>) {
        self.st.borrow_mut().cb.play = Some(f);
    }
    /// A small picture was pressed; the caller answers with [`Hero::select`].
    pub(crate) fn on_pick(&self, f: Rc<dyn Fn(usize)>) {
        self.st.borrow_mut().cb.pick = Some(f);
    }
    pub(crate) fn on_restart(&self, f: Rc<dyn Fn(&str)>) {
        self.st.borrow_mut().cb.restart = Some(f);
    }

    /// The height the hero wants for a width: the design page's min(64 vh, 620), at least 430,
    /// here from the picture's 16:9 shape.
    pub(crate) fn height_for(width: f64, window_h: f64) -> f64 {
        (window_h * 0.64)
            .clamp(430.0, 620.0)
            .min(width * 0.5625)
            .max(300.0)
    }

    /// Show `items` (the first is the large one, the rest are the small ones).
    pub(crate) fn set(&mut self, items: Vec<HeroItem>) {
        self.st.borrow_mut().items = items;
        self.st.borrow_mut().current = 0;
        self.show_current();
    }

    /// Switch the large picture to the small one at `i`.
    pub(crate) fn select(&mut self, i: usize) {
        if i < self.st.borrow().items.len() {
            self.st.borrow_mut().current = i;
            self.show_current();
        }
    }

    fn show_current(&mut self) {
        let (item, count, cur) = {
            let s = self.st.borrow();
            (s.items.get(s.current).cloned(), s.items.len(), s.current)
        };
        let Some(item) = item else {
            self.root.setHidden(true);
            return;
        };
        self.root.setHidden(false);
        self.title
            .setStringValue(&NSString::from_str(&item.video.title));
        let meta = join(
            [Some(item.video.channel.as_str()), item.left.as_deref()],
            ", ",
        );
        self.meta.setStringValue(&NSString::from_str(&meta));
        self.track.setHidden(item.progress.is_none());
        self.fill.setFrame(rect(
            0.0,
            0.0,
            240.0 * item.progress.unwrap_or(0.0).clamp(0.0, 1.0),
            5.0,
        ));
        self.again.setHidden(item.progress.is_none());
        let key = format!("hq720/{}", item.video.id);
        if let Some(u) = images::thumb_url_named(&item.video.id, "maxresdefault")
            .into_iter()
            .chain(images::thumb_url_named(&item.video.id, "hq720"))
            .chain(item.video.thumbnail.clone())
            .collect::<Vec<_>>()
            .into()
        {
            let pic = self.pic.clone();
            crate::with_app(|d| d.image_into_any(&pic, &key, u, 960));
        }
        for m in self.minis.drain(..) {
            m.removeFromSuperview();
        }
        if count > 1 {
            let t: &AnyObject = &self.target;
            for i in 0..count.min(MAX_MINIS) {
                let it = {
                    let s = self.st.borrow();
                    s.items[i].clone()
                };
                let b = text_button(self.mtm, "", Some(t), sel!(pick:));
                b.setTag(i as NSInteger);
                b.setWantsLayer(true);
                b.setAccessibilityLabel(Some(&NSString::from_str(&it.video.title)));
                if let Some(l) = b.layer() {
                    l.setCornerRadius(13.0);
                    l.setMasksToBounds(true);
                    l.setBackgroundColor(Some(&color(pal().soft).CGColor()));
                    // SAFETY: framework constant, only read.
                    l.setContentsGravity(unsafe { objc2_quartz_core::kCAGravityResizeAspectFill });
                    l.setBorderWidth(if i == cur { 3.0 } else { 1.0 });
                    l.setBorderColor(Some(
                        &color_a(
                            if i == cur { pal().acc } else { pal().ink },
                            if i == cur { 1.0 } else { 0.18 },
                        )
                        .CGColor(),
                    ));
                }
                let urls = images::card_sources(
                    &it.video.id,
                    false,
                    MINI_W * 2.0,
                    it.video.thumbnail.as_deref(),
                );
                let mk = format!("{}/mini", it.video.id);
                let bv: Retained<NSView> = Retained::into_super(Retained::into_super(b.clone()));
                crate::with_app(|d| d.image_into_any(&bv, &mk, urls, (MINI_W * 2.0) as i32));
                self.root.addSubview(&b);
                self.minis.push(b);
            }
        }
        let w = self.root.frame().size.width;
        self.layout(w, self.root.frame().size.height);
    }

    /// Place everything for the hero's current size.
    pub(crate) fn layout(&self, w: f64, h: f64) {
        self.root.setFrame(rect(
            self.root.frame().origin.x,
            self.root.frame().origin.y,
            w,
            h,
        ));
        let pw = (h * 16.0 / 9.0).min(w * 0.78);
        self.fade.setFrame(rect(0.0, 0.0, w, h));
        self.pic.setFrame(rect(w - pw, 0.0, pw, h));
        if let Some(m) = self.pic.layer().and_then(|l| l.mask()) {
            m.setFrame(rect(0.0, 0.0, pw, h));
        }
        if let Some(m) = self.fade.layer().and_then(|l| l.mask()) {
            m.setFrame(rect(0.0, 0.0, w, h));
        }
        let tx = PAD + 4.0;
        let tw = (w * 0.44).min(440.0);
        let th = text_height(&self.title, tw).min(4.0 * 44.0);
        let mut y = h - 54.0 - 44.0 - 22.0 - 12.0 - 5.0 - 22.0 - th;
        y = y.max(24.0);
        self.title.setFrame(rect(tx, y, tw, th));
        y += th + 12.0;
        self.meta.setFrame(rect(tx, y, tw, 22.0));
        y += 22.0 + 18.0;
        self.track.setFrame(rect(tx, y, 240.0, 5.0));
        let by = if self.track.isHidden() { y } else { y + 27.0 };
        self.go.setFrame(rect(tx, by, 130.0, 40.0));
        self.again.setFrame(rect(tx + 140.0, by, 120.0, 40.0));
        let n = self.minis.len() as f64;
        let mut x = w - PAD - n * MINI_W - (n - 1.0).max(0.0) * 10.0;
        for m in &self.minis {
            m.setFrame(rect(x, h - 34.0 - MINI_H, MINI_W, MINI_H));
            x += MINI_W + 10.0;
        }
    }
}
