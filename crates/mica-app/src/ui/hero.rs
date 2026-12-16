//! Home's large picture: the video to carry on with, faded into the stone by two fixed
//! gradient masks that never animate, its title and progress, Carry on and Start over,
//! and small pictures to switch. The picture is fetched at 960 x 540. The view takes
//! items and never fetches by itself.

// shortcut: part D wires the callbacks; remove this allow when it has.
#![allow(dead_code)]

use super::*;
use std::sync::atomic::{AtomicU32, Ordering};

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
    lo: Retained<FlipView>,
    hi: Retained<FlipView>,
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

// The fade stops of docs/design/ui-build-2.html (the last `.hero .bg` rule and its
// `::after`), as (position, alpha). Eased, so no step shows as a band.
const MASK_H: [(f64, f64); 11] = [
    (0.040, 0.0),
    (0.082, 0.005),
    (0.124, 0.034),
    (0.166, 0.100),
    (0.208, 0.209),
    (0.250, 0.354),
    (0.292, 0.522),
    (0.334, 0.694),
    (0.376, 0.848),
    (0.418, 0.958),
    (0.460, 1.0),
];
const MASK_V: [(f64, f64); 11] = [
    (0.660, 1.0),
    (0.694, 0.972),
    (0.728, 0.896),
    (0.762, 0.784),
    (0.796, 0.648),
    (0.830, 0.500),
    (0.864, 0.352),
    (0.898, 0.216),
    (0.932, 0.104),
    (0.966, 0.028),
    (1.000, 0.0),
];
const DARK_H: [(f64, f64); 11] = [
    (0.160, 1.0),
    (0.218, 0.978),
    (0.276, 0.916),
    (0.334, 0.823),
    (0.392, 0.707),
    (0.450, 0.574),
    (0.508, 0.434),
    (0.566, 0.293),
    (0.624, 0.164),
    (0.682, 0.057),
    (0.740, 0.0),
];
const DARK_V: [(f64, f64); 11] = [
    (0.400, 0.0),
    (0.454, 0.014),
    (0.508, 0.066),
    (0.562, 0.159),
    (0.616, 0.286),
    (0.670, 0.435),
    (0.724, 0.594),
    (0.778, 0.747),
    (0.832, 0.877),
    (0.886, 0.966),
    (0.940, 1.0),
];

/// Linear interpolation of `stops` (alpha before the first and after the last is flat).
fn at(stops: &[(f64, f64)], t: f64) -> f64 {
    let (first, last) = (stops[0], stops[stops.len() - 1]);
    if t <= first.0 {
        return first.1;
    }
    if t >= last.0 {
        return last.1;
    }
    let i = stops.iter().position(|s| s.0 >= t).unwrap_or(1).max(1);
    let (a, b) = (stops[i - 1], stops[i]);
    a.1 + (b.1 - a.1) * (t - a.0) / (b.0 - a.0)
}

/// The ground colour the fade melts into, set when a hero is built.
static GROUND: AtomicU32 = AtomicU32::new(0x0B_0B0B);

/// The bake for a picture key: the large picture (`hero/…`) and its small one (`herolo/…`)
/// get the page's fade written into their pixels at decode time (off the main thread), so
/// scrolling moves one plain bitmap instead of masks and gradients.
pub(crate) fn bake_for(key: &str) -> Option<impl Fn(&mut [u8], usize, usize, usize) + use<>> {
    (key.starts_with("hero/") || key.starts_with("herolo/")).then(|| {
        let g = GROUND.load(Ordering::Relaxed);
        move |px: &mut [u8], w: usize, h: usize, stride: usize| bake(px, w, h, stride, g)
    })
}

fn bake(px: &mut [u8], w: usize, h: usize, stride: usize, ground: u32) {
    let col = |i: usize| (w.max(1), i);
    let _ = col;
    let xs: Vec<(f64, f64)> = (0..w)
        .map(|x| {
            let t = (x as f64 + 0.5) / w as f64;
            (at(&MASK_H, t), 1.0 - at(&DARK_H, t))
        })
        .collect();
    let g = [
        (ground & 0xFF) as f64,
        ((ground >> 8) & 0xFF) as f64,
        ((ground >> 16) & 0xFF) as f64,
    ];
    for y in 0..h {
        let t = (y as f64 + 0.5) / h as f64;
        let (mv, keep_v) = (at(&MASK_V, t), 1.0 - at(&DARK_V, t));
        let row = &mut px[y * stride..y * stride + w * 4];
        for (x, p) in row.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let (mh, keep_h) = xs[x];
            let a = mh * mv;
            let keep = keep_h * keep_v;
            for c in 0..3 {
                let v = f64::from(p[c]) * keep + g[c] * (1.0 - keep);
                p[c] = (v * a).round().min(255.0) as u8;
            }
            p[3] = (a * 255.0).round() as u8;
        }
    }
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
        let pic = flip(mtm, None, 0.0);
        // `lo` is the small picture, there at once; `hi` is the sharp one, shown (by
        // `set_image`, 280 ms fade) only when it is fully decoded.
        let lo = flip(mtm, None, 0.0);
        let hi = flip(mtm, None, 0.0);
        for v in [&pic, &lo, &hi] {
            v.setWantsLayer(true);
        }
        pic.addSubview(&lo);
        pic.addSubview(&hi);
        fade.addSubview(&pic);
        root.addSubview(&fade);
        if let Some(hl) = hi.layer() {
            // SAFETY: framework constants, only read.
            let g = unsafe { objc2_quartz_core::kCAGravityResizeAspectFill };
            hl.setContentsGravity(g);
            hl.setName(Some(&NSString::from_str(FADE_IN_LAYER)));
            hl.setOpacity(0.0);
        }
        if let Some(ll) = lo.layer() {
            // SAFETY: framework constant, only read.
            ll.setContentsGravity(unsafe { objc2_quartz_core::kCAGravityResizeAspectFill });
        }
        GROUND.store(pal().bg, Ordering::Relaxed);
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
            lo,
            hi,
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

    /// The video of the small picture `i`, or the large one.
    pub(crate) fn video_at(&self, i: Option<usize>) -> Option<VideoItem> {
        let s = self.st.borrow();
        s.items.get(i.unwrap_or(s.current)).map(|h| h.video.clone())
    }

    /// The video a view inside the hero stands for: a small picture's, else the large one's.
    pub(crate) fn video_under(&self, v: &NSView) -> Option<VideoItem> {
        let mut cur = Some(v.retain());
        while let Some(c) = cur {
            if let Some(i) = self
                .minis
                .iter()
                .position(|m| std::ptr::eq(&**m as &NSView, &*c))
            {
                return self.video_at(Some(i));
            }
            if std::ptr::eq(&*c, &**self.root as &NSView) {
                return self.video_at(None);
            }
            // SAFETY: reading the view tree on the main thread.
            cur = unsafe { c.superview() };
        }
        None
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
        // The small picture first (usually cached by the mini below), then the sharp one.
        let id = item.video.id.clone();
        set_image(&self.hi, None);
        crate::with_app(|d| d.purge_pinned());
        let lo_urls =
            images::card_sources(&id, false, MINI_W * 2.0, item.video.thumbnail.as_deref());
        let hi_urls: Vec<String> = images::thumb_url_named(&id, "maxresdefault")
            .into_iter()
            .chain(images::thumb_url_named(&id, "hq720"))
            .chain(item.video.thumbnail.clone())
            .collect();
        let (lo, hi) = (self.lo.clone(), self.hi.clone());
        // Once the sharp picture shows, the small one is freed (a surface, not a cache entry).
        {
            let (lo, hi, lo_key) = (lo.clone(), hi.clone(), format!("herolo/{id}"));
            let block = block2::RcBlock::new(move |t: std::ptr::NonNull<NSTimer>| {
                guard(|| {
                    let shown = // SAFETY: main thread; only checks that contents are set.
                    hi.layer().is_some_and(|l| unsafe { l.contents() }.is_some());
                    if shown {
                        set_image(&lo, None);
                        lo.setIdentifier(None);
                        crate::with_app(|d| d.drop_picture(&lo_key));
                        // SAFETY: the timer is valid inside its own callback.
                        unsafe { t.as_ref().invalidate() };
                    }
                })
            });
            // SAFETY: a repeating main-run-loop timer that stops itself once the sharp
            // picture is in; the block owns its views.
            let _ =
                unsafe { NSTimer::scheduledTimerWithTimeInterval_repeats_block(0.4, true, &block) };
        }
        crate::with_app(|d| {
            d.image_into_any(&lo, &format!("herolo/{id}"), lo_urls, 320);
            d.image_into_any(&hi, &format!("hero/{id}"), hi_urls, 960);
        });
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
                // In a view of its own: a button redraws itself when the window changes size,
                // which wiped a picture put on the button.
                let pic = super::icon_host(self.mtm);
                pic.setWantsLayer(true);
                pic.setFrame(rect(0.0, 0.0, MINI_W, MINI_H));
                if let Some(l) = pic.layer() {
                    l.setCornerRadius(13.0);
                    l.setMasksToBounds(true);
                    l.setZPosition(-1.0);
                }
                b.addSubview(&pic);
                crate::with_app(|d| d.image_into_any(&pic, &mk, urls, (MINI_W * 2.0) as i32));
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
        for v in [&self.lo, &self.hi] {
            v.setFrame(rect(0.0, 0.0, pw, h));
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
