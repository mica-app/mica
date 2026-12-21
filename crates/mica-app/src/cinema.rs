//! Cinema: the film alone on black, in the window's own full screen. The picture only: no
//! seats, no curtains. Controls and pointer fade away, black bars that belong to the video
//! are cropped when four samples agree, and at the end the lights come up on the video page.
//!
//! `playback.rs` calls `attach`, `layout`, `fit`, `controls_shown`, `idle_ticks`,
//! `fade_secs`, `lights_up`, `left` and `leave`; the mouse monitor calls `moved`.
//! Sound belongs to someone else: `sound_on` marks the place where it would be switched on.

use std::cell::{Cell, RefCell};
use std::ptr::NonNull;

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{AnyThread, MainThreadMarker, MainThreadOnly, Message, define_class, msg_send, sel};
use objc2_app_kit::{NSAutoresizingMaskOptions as Resize, NSButton, NSView};
use objc2_av_foundation::{AVPlayerItem, AVPlayerItemVideoOutput};
use objc2_core_video::{
    CVPixelBufferGetBaseAddress, CVPixelBufferGetBytesPerRow, CVPixelBufferGetHeight,
    CVPixelBufferGetWidth, CVPixelBufferLockBaseAddress, CVPixelBufferLockFlags,
    CVPixelBufferUnlockBaseAddress, kCVPixelBufferHeightKey, kCVPixelBufferPixelFormatTypeKey,
    kCVPixelBufferWidthKey, kCVPixelFormatType_32BGRA,
};
use objc2_foundation::{NSDictionary, NSNumber, NSObject, NSObjectProtocol, NSString, NSTimer};
use objc2_quartz_core::{CALayer, CATransaction};

use crate::theme::*;
use crate::ui::{flip, rect};

/// The dark moment before the film, and the time the picture takes to come up out of it.
const DARK: f64 = 0.35;
const COME_UP: f64 = 0.8;
/// Controls hide after 4 player ticks of half a second.
const IDLE_TICKS: u32 = 4;
/// First hide after entering is slow; later ones are brisk.
const FIRST_FADE: f64 = 2.0;
const LATER_FADE: f64 = 0.8;
/// Sample grid and spacing.
const GRID: (usize, usize) = (160, 90);
const SAMPLES: usize = 4;
const SAMPLE_EVERY: f64 = 3.0;
const MAX_MISSES: u32 = 8;
/// A cell is black at or under this luma (video black is 16).
const BLACK: u8 = 24;
/// Bars thinner than this many cells are left alone.
const MIN_BAR: usize = 3;

/// Bars found on each side of one frame, in grid cells.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Bars {
    pub top: usize,
    pub bottom: usize,
    pub left: usize,
    pub right: usize,
}

/// What to cut from each side, as a fraction of the whole frame.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Crop {
    pub rows: f64,
    pub cols: f64,
}

/// The black borders of a `w` by `h` grid of luma values. `None` for a frame that is
/// all black or has less than half of each direction left (a dark scene, a fade).
pub(crate) fn bars_of(luma: &[u8], w: usize, h: usize) -> Option<Bars> {
    if w == 0 || h == 0 || luma.len() < w * h {
        return None;
    }
    let row_black = |y: usize| luma[y * w..(y + 1) * w].iter().all(|&v| v <= BLACK);
    let col_black = |x: usize| (0..h).all(|y| luma[y * w + x] <= BLACK);
    let top = (0..h).take_while(|&y| row_black(y)).count();
    if top == h {
        return None;
    }
    let bottom = (0..h).rev().take_while(|&y| row_black(y)).count();
    let left = (0..w).take_while(|&x| col_black(x)).count();
    let right = (0..w).rev().take_while(|&x| col_black(x)).count();
    (h - top - bottom >= h / 2 && w - left - right >= w / 2).then_some(Bars {
        top,
        bottom,
        left,
        right,
    })
}

/// The crop all samples agree on, or `None`. Every sample must show equal bars at both
/// sides (within one cell) and the samples must match each other (within one cell); the
/// smallest value is taken, so no picture is ever cut.
pub(crate) fn agree(samples: &[Bars], w: usize, h: usize) -> Option<Crop> {
    if samples.len() < SAMPLES {
        return None;
    }
    let side = |pairs: Vec<(usize, usize)>, len: usize| -> Option<f64> {
        if pairs.iter().any(|(a, b)| a.abs_diff(*b) > 1) {
            return None;
        }
        let each: Vec<usize> = pairs.iter().map(|(a, b)| *a.min(b)).collect();
        let (lo, hi) = (*each.iter().min()?, *each.iter().max()?);
        if hi - lo > 1 {
            return None;
        }
        Some(if lo >= MIN_BAR {
            lo as f64 / len as f64
        } else {
            0.0
        })
    };
    let rows = side(samples.iter().map(|b| (b.top, b.bottom)).collect(), h)?;
    let cols = side(samples.iter().map(|b| (b.left, b.right)).collect(), w)?;
    (rows > 0.0 || cols > 0.0).then_some(Crop { rows, cols })
}

/// The grid of block maxima of a BGRA frame: a block counts as lit if any pixel in it is.
pub(crate) fn grid_from_bgra(
    px: &[u8],
    w: usize,
    h: usize,
    stride: usize,
    gw: usize,
    gh: usize,
) -> Vec<u8> {
    let (gw, gh) = (gw.min(w).max(1), gh.min(h).max(1));
    let mut out = vec![0u8; gw * gh];
    for y in 0..h {
        let gy = y * gh / h;
        let row = &px[y * stride..y * stride + w * 4];
        for (x, p) in row.as_chunks::<4>().0.iter().enumerate() {
            let l =
                ((u32::from(p[2]) * 77 + u32::from(p[1]) * 150 + u32::from(p[0]) * 29) >> 8) as u8;
            let cell = &mut out[gy * gw + x * gw / w];
            *cell = (*cell).max(l);
        }
    }
    out
}

/// The scale that makes the cropped picture fill the screen: the video (shape `aspect`)
/// first fits the `w` by `h` area; with `crop` cut away it may be larger.
pub(crate) fn scale_for(w: f64, h: f64, aspect: f64, crop: Crop) -> f64 {
    if w <= 0.0 || h <= 0.0 || aspect <= 0.0 {
        return 1.0;
    }
    let (kr, kc) = (1.0 - 2.0 * crop.rows, 1.0 - 2.0 * crop.cols);
    if kr <= 0.0 || kc <= 0.0 {
        return 1.0;
    }
    let plain = h.min(w / aspect);
    let wanted = (h / kr).min(w / (aspect * kc));
    (wanted / plain).max(1.0)
}

struct Sampler {
    out: Retained<AVPlayerItemVideoOutput>,
    item: Retained<AVPlayerItem>,
    taken: Vec<Bars>,
    last_pos: f64,
    misses: u32,
    timer: Retained<NSTimer>,
}

#[derive(Default)]
struct St {
    active: bool,
    /// The way out has begun; further presses wait.
    leaving: bool,
    /// The plain leave is running: let it through.
    finishing: bool,
    first_fade: bool,
    hidden: bool,
    /// Counts entries and cancellations, so a late timer knows it is stale.
    epoch: u32,
    crop: Option<Crop>,
    crop_layer: Option<Retained<CALayer>>,
    shield: Option<Retained<NSView>>,
    button: Option<Retained<NSButton>>,
    target: Option<Retained<Target>>,
    sampler: Option<Sampler>,
}

thread_local! {
    static ST: RefCell<St> = RefCell::new(St::default());
    static LAST_SCALE: Cell<f64> = const { Cell::new(1.0) };
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "MicaCinemaTarget"]
    struct Target;

    unsafe impl NSObjectProtocol for Target {}

    impl Target {
        #[unsafe(method(toggleCinema:))]
        fn toggle_cinema(&self, _s: Option<&AnyObject>) {
            crate::guard(toggle);
        }
    }
);

const ICON: &str =
    r#"<rect x="2.5" y="5" width="19" height="14" rx="2"/><path d="M10.5 9v6l4.5-3z"/>"#;

pub(crate) fn active() -> bool {
    ST.with_borrow(|s| s.active)
}

/// The player's strip is being built: add the Cinema button to the video area.
pub(crate) fn attach(mtm: MainThreadMarker, host: &NSView) {
    // SAFETY: `init` on a freshly allocated object of this class.
    let target: Retained<Target> = unsafe { msg_send![Target::alloc(mtm), init] };
    let b = crate::playicons::button(
        mtm,
        ICON,
        "Cinema",
        Some(&target),
        sel!(toggleCinema:),
        BADGE_INK,
    );
    host.addSubview(&b);
    ST.with_borrow_mut(|s| {
        s.button = Some(b);
        s.target = Some(target);
    });
}

/// Where the button sits: the slot left of the wide-video button.
pub(crate) fn layout(w: f64, row: f64, left: f64, hide: bool) {
    ST.with_borrow(|s| {
        if let Some(b) = &s.button {
            b.setFrame(rect(w - 44.0 - left, row, 36.0, 36.0));
            b.setHidden(hide);
        }
    });
}

/// The button, key and palette all land here.
pub(crate) fn toggle() {
    let (on, epoch) = ST.with_borrow(|s| (s.active, s.epoch));
    if !on {
        enter();
    } else if crate::playback::is_full_screen() {
        crate::playback::toggle_full_screen();
    } else {
        // Still in the dark moment: change of mind.
        ST.with_borrow_mut(|s| {
            s.active = false;
            s.epoch = epoch + 1;
        });
    }
}

fn root() -> Option<Retained<NSView>> {
    crate::with_app_ref(|d| {
        let v: &NSView = &d.views().root;
        v.retain()
    })
}

fn after(secs: f64, f: impl FnOnce() + 'static) {
    let f = Cell::new(Some(f));
    let block = block2::RcBlock::new(move |_t: NonNull<NSTimer>| {
        if let Some(f) = f.take() {
            crate::guard(f);
        }
    });
    // SAFETY: the block only touches main-thread state.
    unsafe { NSTimer::scheduledTimerWithTimeInterval_repeats_block(secs, false, &block) };
}

/// A black view over the whole window, at `from`, on top of everything.
fn cover(mtm: MainThreadMarker, root: &NSView, from: f32) -> Retained<NSView> {
    let c = flip(mtm, Some(0x000000), 0.0);
    c.setFrame(root.bounds());
    c.setAutoresizingMask(Resize::ViewWidthSizable | Resize::ViewHeightSizable);
    if let Some(l) = c.layer() {
        l.setOpacity(from);
    }
    root.addSubview(&c);
    let v: &NSView = &c;
    v.retain()
}

fn fade_cover(c: &NSView, to: f32, secs: f64) {
    if let Some(l) = c.layer() {
        crate::keyhud::fade_layer(&l, to, secs);
    }
}

/// Take the cover away after it has faded to nothing.
fn fade_out_and_remove(c: Retained<NSView>, secs: f64) {
    fade_cover(&c, 0.0, secs);
    after(secs + 0.05, move || c.removeFromSuperview());
}

fn enter() {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let Some(root) = root() else { return };
    if !crate::playback::has_player() {
        return;
    }
    let epoch = ST.with_borrow_mut(|s| {
        s.active = true;
        s.leaving = false;
        s.first_fade = true;
        s.epoch += 1;
        s.epoch
    });
    if crate::startup::reduce_motion() || crate::playback::is_full_screen() {
        begin(mtm, epoch, None);
        return;
    }
    let c = cover(mtm, &root, 0.0);
    fade_cover(&c, 1.0, DARK);
    after(DARK, move || begin(mtm, epoch, Some(c)));
}

/// The dark moment is over: fill the screen and bring the picture up out of the dark.
fn begin(mtm: MainThreadMarker, epoch: u32, cover_view: Option<Retained<NSView>>) {
    let stale = ST.with_borrow(|s| s.epoch != epoch || !s.active);
    if stale {
        if let Some(c) = cover_view {
            fade_out_and_remove(c, 0.2);
        }
        return;
    }
    if !crate::playback::is_full_screen() {
        crate::playback::toggle_full_screen();
    }
    if !crate::playback::is_full_screen() {
        ST.with_borrow_mut(|s| s.active = false);
        if let Some(c) = cover_view {
            fade_out_and_remove(c, 0.2);
        }
        return;
    }
    sound_on();
    crate::playback::with_player(|p| {
        if let Some(host) = p.layer().superlayer() {
            host.setMasksToBounds(true);
        }
    });
    let _ = mtm;
    if let Some(c) = cover_view {
        // The video area went on top of the cover when it moved.
        if let Some(r) = root() {
            c.removeFromSuperview();
            r.addSubview(&c);
        }
        fade_out_and_remove(c, COME_UP);
    }
    // The controls go next, slowly.
    crate::playback::nudge(IDLE_TICKS);
    after(2.0, move || start_sampling(epoch));
}

/// The sound's one place: called when the dark moment ends and the film is on screen.
/// Cinema's own sound starts quietly and takes over once it is ready and in step.
fn sound_on() {
    use mica_core::settings::{CinemaSoundMode as M, CinemaSoundSetting};
    let mode = match crate::state::get::<CinemaSoundSetting>() {
        M::Off => return,
        M::Automatic => None,
        M::Headphones => Some(mica_media::cinema_sound::Output::Headphones),
        M::Speakers => Some(mica_media::cinema_sound::Output::Speakers),
    };
    crate::playback::with_player(|p| p.sound_start(mode, true));
}

/// After a new player was made while Cinema is on (a quality change): ours again.
pub(crate) fn sound_resume() {
    if active() {
        sound_on();
    }
}

/// Back to the ordinary sound: a crossfade, then nothing of ours is left.
fn sound_off() {
    crate::playback::with_player(|p| p.sound_release());
    after(0.4, || {
        crate::playback::with_player(|p| p.sound_stop());
    });
}

pub(crate) fn idle_ticks() -> u32 {
    if active() { IDLE_TICKS } else { 5 }
}

/// How long the controls take to fade in or out. In Cinema the first fade is the slow one.
pub(crate) fn fade_secs(show: bool) -> f64 {
    if !active() {
        return 0.26;
    }
    ST.with_borrow_mut(|s| {
        if show {
            0.2
        } else if std::mem::take(&mut s.first_fade) {
            FIRST_FADE
        } else {
            LATER_FADE
        }
    })
}

/// The controls showed or hid: hidden controls take no clicks (a clear view in front
/// passes them to the video area, where a click plays or pauses).
pub(crate) fn controls_shown(host: &NSView, show: bool, secs: f64) {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    ST.with_borrow_mut(|s| {
        // The button fades with the other controls in plain full screen too.
        if let Some(b) = &s.button {
            crate::keyhud::set_opacity_in(b, if show { 1.0 } else { 0.0 }, secs);
        }
        if !s.active {
            return;
        }
        s.hidden = !show;
        if show {
            if let Some(v) = s.shield.take() {
                v.removeFromSuperview();
            }
        } else if s.shield.is_none() {
            let v = NSView::initWithFrame(NSView::alloc(mtm), host.bounds());
            v.setAutoresizingMask(Resize::ViewWidthSizable | Resize::ViewHeightSizable);
            host.addSubview(&v);
            s.shield = Some(v);
        }
    });
}

pub(crate) fn is_button(v: &NSView) -> bool {
    ST.with_borrow(|s| {
        s.button
            .as_ref()
            .is_some_and(|b| std::ptr::eq::<NSView>(&****b, v))
    })
}

/// The pointer moved while the controls are away: bring them back now, not at the next tick.
pub(crate) fn moved() {
    if ST.with_borrow(|s| s.active && s.hidden) {
        crate::playback::nudge(0);
    }
}

/// The most that filling cuts away by itself: a normal video on a 16:10 screen needs 1.12,
/// a 4:3 one 1.2. A wide film would lose a third of its picture, so that waits for Z.
const FILL_LIMIT: f64 = 1.21;

thread_local!(static FORCED: Cell<bool> = const { Cell::new(false) });

/// The scale that leaves no black on a `w` by `h` screen, on top of `k`, the scale that
/// cut-away bars already allow.
fn fill_scale(w: f64, h: f64, aspect: f64, crop: Option<Crop>, k: f64) -> f64 {
    let c = crop.unwrap_or(Crop {
        rows: 0.0,
        cols: 0.0,
    });
    let plain = h.min(w / aspect);
    let (seen_w, seen_h) = (
        plain * aspect * (1.0 - 2.0 * c.cols) * k,
        plain * (1.0 - 2.0 * c.rows) * k,
    );
    if seen_w <= 0.0 || seen_h <= 0.0 {
        return 1.0;
    }
    (w / seen_w).max(h / seen_h).max(1.0)
}

/// The scale for the picture as things are: bars cut away, then filled when allowed.
fn wanted_scale(w: f64, h: f64, aspect: f64, full: bool) -> f64 {
    let crop = ST.with_borrow(|s| s.crop);
    let k = crop.map_or(1.0, |c| scale_for(w, h, aspect, c));
    if !full || !crate::state::get::<mica_core::settings::FillScreen>() {
        return k;
    }
    let more = fill_scale(w, h, aspect, crop, k);
    if more <= FILL_LIMIT || FORCED.get() {
        k * more
    } else {
        k
    }
}

/// A new video decides again whether a wide film is forced to fill.
pub(crate) fn forget_fill() {
    FORCED.set(false);
}

/// Z: fill the screen, or show the whole picture. A film too wide to fill by itself fills
/// at the first press. Returns whether it fills now.
pub(crate) fn toggle_fill(size: objc2_foundation::NSSize, aspect: f64) -> bool {
    let on = crate::state::get::<mica_core::settings::FillScreen>();
    let crop = ST.with_borrow(|s| s.crop);
    let k = crop.map_or(1.0, |c| scale_for(size.width, size.height, aspect, c));
    let need = fill_scale(size.width, size.height, aspect, crop, k);
    let filled = on && (need <= FILL_LIMIT || FORCED.get());
    FORCED.set(!filled);
    crate::state::settings().set::<mica_core::settings::FillScreen>(!filled);
    crate::state::follow_settings();
    !filled
}

/// Scale the picture so that bars are cut away and, in full screen, no black is left;
/// called whenever the layout runs. True when the picture reaches past the screen's edges.
pub(crate) fn fit(
    layer: &CALayer,
    pic: objc2_foundation::NSRect,
    aspect: Option<f64>,
    full: bool,
) -> bool {
    let k = aspect.map_or(1.0, |a| {
        wanted_scale(pic.size.width, pic.size.height, a, full)
    });
    if (LAST_SCALE.replace(k) - k).abs() > 1e-6 || k > 1.0 {
        set_scale(layer, k, false);
    }
    k > 1.0
}

fn set_scale(layer: &CALayer, k: f64, animate: bool) {
    CATransaction::begin();
    CATransaction::setDisableActions(!animate || crate::startup::reduce_motion());
    CATransaction::setAnimationDuration(1.0);
    layer.setTransform(objc2_quartz_core::CATransform3D::new_scale(k, k, 1.0));
    CATransaction::commit();
}

/// Leave Cinema by fading to black, leaving full screen, and bringing the page up.
/// False when the plain cut should run instead (Reduce Motion, or already running it).
pub(crate) fn leave() -> bool {
    exit(0.3, 0.5)
}

/// The film ended: lights up slowly on the video page, and no autoplay. True in Cinema.
pub(crate) fn lights_up() -> bool {
    if !active() {
        return false;
    }
    if !exit(0.4, 2.0) {
        crate::playback::toggle_full_screen();
    }
    true
}

fn exit(dark: f64, light: f64) -> bool {
    let busy = ST.with_borrow_mut(|s| {
        if !s.active || s.finishing {
            return Some(false);
        }
        if s.leaving {
            return Some(true);
        }
        if crate::startup::reduce_motion() {
            return Some(false);
        }
        s.leaving = true;
        None
    });
    if let Some(answer) = busy {
        return answer;
    }
    crate::playback::with_player(|p| p.sound_release());
    let (Some(mtm), Some(window)) = (MainThreadMarker::new(), root()) else {
        ST.with_borrow_mut(|s| s.leaving = false);
        return false;
    };
    if ST.with_borrow(|s| s.sampler.is_some()) {
        stop_sampling();
    }
    let c = cover(mtm, &window, 0.0);
    fade_cover(&c, 1.0, dark);
    after(dark, move || {
        ST.with_borrow_mut(|s| s.finishing = true);
        crate::playback::toggle_full_screen();
        ST.with_borrow_mut(|s| s.finishing = false);
        // The page is back under the cover; the cover goes to the top again.
        if let Some(r) = root() {
            c.removeFromSuperview();
            r.addSubview(&c);
        }
        fade_out_and_remove(c, light);
    });
    true
}

/// Full screen ended, by any way: put everything back.
pub(crate) fn left() {
    sound_off();
    stop_sampling();
    let (layer, shield, button) = ST.with_borrow_mut(|s| {
        let was = s.active;
        s.active = false;
        s.leaving = false;
        s.hidden = false;
        s.crop = None;
        s.epoch += 1;
        (
            was.then(|| s.crop_layer.take()).flatten(),
            s.shield.take(),
            s.button.clone(),
        )
    });
    LAST_SCALE.set(1.0);
    if let Some(l) = layer {
        set_scale(&l, 1.0, false);
        if let Some(host) = l.superlayer() {
            host.setMasksToBounds(false);
        }
    }
    if let Some(v) = shield {
        v.removeFromSuperview();
    }
    if let Some(b) = button {
        crate::keyhud::set_opacity_in(&b, 1.0, 0.0);
    }
}

fn stop_sampling() {
    if let Some(s) = ST.with_borrow_mut(|s| s.sampler.take()) {
        s.timer.invalidate();
        // SAFETY: the output was added to this item and is removed once.
        unsafe { s.item.removeOutput(&s.out) };
    }
}

fn start_sampling(epoch: u32) {
    if ST.with_borrow(|s| s.epoch != epoch || !s.active || s.sampler.is_some()) {
        return;
    }
    let Some(item) = crate::playback::with_player(|p| p.item().clone()) else {
        return;
    };
    let keys: [&NSString; 3] = [
        // SAFETY: CFString constants are NSStrings (toll-free bridged).
        unsafe { &*(kCVPixelBufferPixelFormatTypeKey as *const _ as *const NSString) },
        unsafe { &*(kCVPixelBufferWidthKey as *const _ as *const NSString) },
        unsafe { &*(kCVPixelBufferHeightKey as *const _ as *const NSString) },
    ];
    let vals = [
        NSNumber::new_u32(kCVPixelFormatType_32BGRA),
        NSNumber::new_isize(GRID.0 as isize),
        NSNumber::new_isize(GRID.1 as isize),
    ];
    let vals: [&AnyObject; 3] = [&vals[0], &vals[1], &vals[2]];
    let attrs = NSDictionary::from_slices(&keys, &vals);
    // SAFETY: plain attributes; the output is removed again in `stop_sampling`.
    let out = unsafe {
        AVPlayerItemVideoOutput::initWithPixelBufferAttributes(
            AVPlayerItemVideoOutput::alloc(),
            Some(&attrs),
        )
    };
    // SAFETY: as above.
    unsafe { item.addOutput(&out) };
    let block = block2::RcBlock::new(move |_t: NonNull<NSTimer>| crate::guard(|| sample(epoch)));
    // SAFETY: the block only touches main-thread state.
    let timer = unsafe {
        NSTimer::scheduledTimerWithTimeInterval_repeats_block(SAMPLE_EVERY, true, &block)
    };
    ST.with_borrow_mut(|s| {
        s.sampler = Some(Sampler {
            out,
            item,
            taken: Vec::new(),
            last_pos: f64::MIN,
            misses: 0,
            timer,
        });
    });
}

/// One look at the picture. Done after four agreeing looks, or too many misses.
fn sample(epoch: u32) {
    if ST.with_borrow(|s| s.epoch != epoch || !s.active) {
        stop_sampling();
        return;
    }
    let Some((item, pos, playing, aspect)) = crate::playback::with_player(|p| {
        (p.item().clone(), p.position(), p.is_playing(), p.shape())
    }) else {
        stop_sampling();
        return;
    };
    let finished = ST.with_borrow_mut(|s| {
        let sm = s.sampler.as_mut()?;
        if !std::ptr::eq(&*sm.item, &*item) {
            return Some(None);
        }
        // Looks must be seconds apart in the film, so a paused video waits.
        if !playing || pos - sm.last_pos < SAMPLE_EVERY - 0.5 {
            return None;
        }
        sm.last_pos = pos;
        match read_grid(&sm.out) {
            Some((g, w, h)) => match bars_of(&g, w, h) {
                Some(b) => sm.taken.push(b),
                None => sm.misses += 1,
            },
            None => sm.misses += 1,
        }
        if sm.taken.len() >= SAMPLES {
            Some(agree(&sm.taken, GRID.0, GRID.1))
        } else if sm.misses >= MAX_MISSES {
            Some(None)
        } else {
            None
        }
    });
    let Some(crop) = finished else { return };
    stop_sampling();
    #[cfg(feature = "test-hooks")]
    eprintln!("mica: cinema crop {crop:?} aspect {aspect:?}");
    let (Some(crop), Some(aspect)) = (crop, aspect) else {
        return;
    };
    let layer = crate::playback::with_player(|p| {
        let l: &CALayer = p.layer();
        l.retain()
    });
    let Some(layer) = layer else { return };
    let size = layer.bounds().size;
    ST.with_borrow_mut(|s| {
        s.crop = Some(crop);
        s.crop_layer = Some(layer.clone());
    });
    let k = wanted_scale(size.width, size.height, aspect, true);
    LAST_SCALE.set(k);
    set_scale(&layer, k, true);
}

/// The 160 by 90 grid of the player's current frame, with the grid's width and height.
fn read_grid(out: &AVPlayerItemVideoOutput) -> Option<(Vec<u8>, usize, usize)> {
    // SAFETY: the output hands over a retained buffer.
    let buf = unsafe {
        let t = out.itemTimeForHostTime(objc2_quartz_core::CACurrentMediaTime());
        out.copyPixelBufferForItemTime_itemTimeForDisplay(t, std::ptr::null_mut())?
    };
    grid_of(&buf)
}

/// The grid of a BGRA frame.
fn grid_of(buf: &objc2_core_video::CVPixelBuffer) -> Option<(Vec<u8>, usize, usize)> {
    // SAFETY: the buffer is locked while it is read, and the slice covers exactly its rows.
    unsafe {
        CVPixelBufferLockBaseAddress(buf, CVPixelBufferLockFlags::ReadOnly);
        let (w, h, stride) = (
            CVPixelBufferGetWidth(buf),
            CVPixelBufferGetHeight(buf),
            CVPixelBufferGetBytesPerRow(buf),
        );
        let base = CVPixelBufferGetBaseAddress(buf).cast::<u8>();
        let grid = (!base.is_null() && w > 0 && h > 0).then(|| {
            let px = std::slice::from_raw_parts(base, stride * h);
            (
                grid_from_bgra(px, w, h, stride, GRID.0, GRID.1),
                GRID.0.min(w),
                GRID.1.min(h),
            )
        });
        CVPixelBufferUnlockBaseAddress(buf, CVPixelBufferLockFlags::ReadOnly);
        grid
    }
}

/// The black bars of one frame (zoom to fill): what four identical looks would agree on.
pub(crate) fn crop_of_frame(buf: &objc2_core_video::CVPixelBuffer) -> Option<Crop> {
    let (g, w, h) = grid_of(buf)?;
    let b = bars_of(&g, w, h)?;
    agree(&[b; SAMPLES], GRID.0, GRID.1)
}

/// The frame size Cinema's looks use.
pub(crate) const LOOK_SIZE: (usize, usize) = GRID;

#[cfg(test)]
mod tests {
    use super::*;

    /// A made-up frame: `bars` rows/columns black on each side, the rest lit.
    fn frame(w: usize, h: usize, rows: (usize, usize), cols: (usize, usize)) -> Vec<u8> {
        let mut g = vec![0u8; w * h];
        for y in rows.0..h - rows.1 {
            for x in cols.0..w - cols.1 {
                g[y * w + x] = 120;
            }
        }
        g
    }

    fn bars(g: &[u8]) -> Bars {
        bars_of(g, 160, 90).unwrap()
    }

    #[test]
    fn finds_letterbox_and_pillarbox() {
        let b = bars(&frame(160, 90, (11, 11), (0, 0)));
        assert_eq!((b.top, b.bottom, b.left, b.right), (11, 11, 0, 0));
        let b = bars(&frame(160, 90, (0, 0), (20, 20)));
        assert_eq!((b.top, b.bottom, b.left, b.right), (0, 0, 20, 20));
    }

    #[test]
    fn a_black_or_nearly_empty_frame_gives_nothing() {
        assert_eq!(bars_of(&vec![0u8; 160 * 90], 160, 90), None);
        assert_eq!(bars_of(&frame(160, 90, (50, 20), (0, 0)), 160, 90), None);
    }

    #[test]
    fn four_agreeing_samples_crop_and_never_more_than_the_smallest() {
        let s = |t, b| Bars {
            top: t,
            bottom: b,
            left: 0,
            right: 0,
        };
        let c = agree(&[s(11, 11), s(12, 11), s(11, 12), s(12, 12)], 160, 90).unwrap();
        assert!((c.rows - 11.0 / 90.0).abs() < 1e-9);
        assert_eq!(c.cols, 0.0);
    }

    #[test]
    fn disagreement_or_uneven_bars_crop_nothing() {
        let s = |t, b| Bars {
            top: t,
            bottom: b,
            left: 0,
            right: 0,
        };
        // one sample shows a darker scene
        assert_eq!(
            agree(&[s(11, 11), s(11, 11), s(30, 30), s(11, 11)], 160, 90),
            None
        );
        // bars at one side only
        assert_eq!(agree(&[s(11, 0); 4], 160, 90), None);
        // not enough samples
        assert_eq!(agree(&[s(11, 11); 3], 160, 90), None);
        // thin bars are left alone
        assert_eq!(agree(&[s(2, 2); 4], 160, 90), None);
    }

    #[test]
    fn a_scene_that_changes_the_bars_is_not_cropped() {
        let a = bars(&frame(160, 90, (11, 11), (0, 0)));
        let b = bars(&frame(160, 90, (0, 0), (0, 0)));
        assert_eq!(agree(&[a, a, b, a], 160, 90), None);
    }

    #[test]
    fn the_grid_keeps_the_brightest_pixel_of_each_block() {
        // 8 by 4 pixels into a 2 by 1 grid; one lit pixel in the right half only.
        let mut px = vec![0u8; 8 * 4 * 4];
        px[(2 * 8 + 6) * 4 + 1] = 200;
        let g = grid_from_bgra(&px, 8, 4, 8 * 4, 2, 1);
        assert_eq!(g[0], 0);
        assert!(g[1] > 100);
    }

    #[test]
    fn cropped_bars_scale_the_picture_up_only_where_it_helps() {
        let rows = Crop {
            rows: 0.125,
            cols: 0.0,
        };
        let cols = Crop {
            rows: 0.0,
            cols: 0.125,
        };
        let wide = 16.0 / 9.0;
        // Letterboxed film on a 16:9 screen: it already fills the width, nothing gained.
        assert!((scale_for(1600.0, 900.0, wide, rows) - 1.0).abs() < 1e-9);
        // Filling a 16:10 screen: a normal video by itself, a wide film only when asked.
        let fill = fill_scale(1470.0, 924.0, wide, None, 1.0);
        assert!((fill - 924.0 / (1470.0 * 9.0 / 16.0)).abs() < 1e-9 && fill < FILL_LIMIT);
        assert!(fill_scale(1470.0, 924.0, 2.39, None, 1.0) > FILL_LIMIT);
        assert!((fill_scale(1600.0, 900.0, wide, None, 1.0) - 1.0).abs() < 1e-9);
        // The same film on a screen wider than 16:9: the cut bars give height back.
        assert!((scale_for(2000.0, 900.0, wide, rows) - 1.25).abs() < 1e-9);
        // 4:3 picture with side bars on a 16:9 screen already fills the height.
        assert!((scale_for(1600.0, 900.0, wide, cols) - 1.0).abs() < 1e-9);
        // The same on a 4:3 screen: the box was width limited, now the picture fills it.
        assert!((scale_for(1200.0, 900.0, wide, cols) - 4.0 / 3.0).abs() < 1e-9);
    }
}
