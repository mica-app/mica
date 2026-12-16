//! Custom backgrounds (Appearance > Background). One CALayer under the content: the
//! user's picture decoded once at window points (1x, a quarter of that when blurred, so
//! at most about 5 MB at 1440 x 900), dimmed once, or a built-in drawn as a 256 px tile
//! (a 64 x 40 gradient for Blend) that the layer tiles or stretches. No CoreImage. It
//! re-renders only after a resize has settled. With Background set to None nothing
//! exists: no layer, no image.

use std::cell::{Cell, RefCell};
use std::time::Duration;

use mica_core::settings::{
    Background, BackgroundBlur, BackgroundBlurAmount, BackgroundBuiltin, BackgroundDim,
    BackgroundKind, BackgroundPicture, BackgroundStyle,
};
use objc2::AllocAnyThread;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2_app_kit::{NSColor, NSImage, NSView};
use objc2_core_foundation::{
    CFBoolean, CFDictionary, CFNumber, CFRetained, CFString, CFType, CFURL, CGPoint, CGRect, CGSize,
};
use objc2_core_graphics::{
    CGBitmapContextCreate, CGBitmapContextCreateImage, CGColorSpace, CGContext, CGImage,
    CGImageAlphaInfo, CGImageByteOrderInfo, kCGColorSpaceSRGB,
};
use objc2_foundation::NSSize;
use objc2_image_io::{
    CGImageSource, kCGImageSourceCreateThumbnailFromImageAlways,
    kCGImageSourceCreateThumbnailWithTransform, kCGImageSourceShouldCache,
    kCGImageSourceThumbnailMaxPixelSize,
};
use objc2_quartz_core::CALayer;

use crate::state;
use crate::theme::{Palette, color_a, pal};

const TILE: usize = 256;
/// Opacity of the panels that sit over a background, so text keeps its contrast.
const PANEL_ALPHA: f64 = 0.72;

/// Everything the rendered image depends on.
#[derive(Clone, PartialEq)]
pub struct Key {
    kind: BackgroundKind,
    style: BackgroundStyle,
    path: String,
    dim: u8,
    blur: BackgroundBlur,
    pal: Palette,
    grad: [u32; 3],
    scale: u8,
    w: usize,
    h: usize,
}

struct Image(CFRetained<CGImage>);
// SAFETY: an immutable CGImage is thread-safe; it leaves the rendering thread once.
unsafe impl Send for Image {}

#[derive(Default)]
struct State {
    layer: Option<Retained<CALayer>>,
    key: Option<Key>,
    pending: Option<Key>,
    image: Option<CFRetained<CGImage>>,
}

thread_local! {
    static STATE: RefCell<State> = RefCell::new(State::default());
    static GENERATION: Cell<u64> = const { Cell::new(0) };
}

fn picture_path() -> Option<String> {
    let p = state::get::<BackgroundPicture>();
    mica_core::look::is_readable_image(&p).then_some(p)
}

/// Whether a background is showing (a picture only counts while its file is readable).
pub fn active() -> bool {
    match state::get::<Background>() {
        BackgroundKind::Off => false,
        BackgroundKind::Builtin => true,
        BackgroundKind::Picture => picture_path().is_some(),
    }
}

/// Whether the background layer exists (panels were built translucent to match).
pub fn showing() -> bool {
    STATE.with(|s| s.borrow().layer.is_some())
}

/// A panel colour: `hex` opaque normally, translucent over a background.
pub fn panel(hex: u32) -> Retained<NSColor> {
    color_a(hex, if active() { PANEL_ALPHA } else { 1.0 })
}

/// Make a panel view's own layer translucent when a background shows.
#[allow(dead_code)] // the old shell was its only caller; B's rows may use it
pub fn soften(v: &NSView, hex: u32) {
    if active() {
        v.setWantsLayer(true);
        if let Some(l) = v.layer() {
            l.setBackgroundColor(Some(&panel(hex).CGColor()));
        }
    }
}

/// The applied theme's gradient stops (zeros when it has none).
fn gradient_stops() -> [u32; 3] {
    if state::get::<BackgroundBuiltin>() != BackgroundStyle::Gradient {
        return [0; 3];
    }
    mica_core::themes::current(state::settings()).map_or([0; 3], |t| t.grad)
}

fn contents(img: Option<&CFRetained<CGImage>>) -> Option<&AnyObject> {
    // SAFETY: CGImage is toll-free bridged to an object that CALayer accepts as contents.
    img.map(|i| unsafe { &*(&**i as *const CGImage as *const AnyObject) })
}

/// Put the background under `root`'s content (or remove it) and show the right image,
/// rendering it on a worker thread if the settings or size changed.
pub fn sync(root: &NSView) {
    if !active() {
        STATE.with(|s| *s.borrow_mut() = State::default());
        return;
    }
    let Some(root_layer) = root.layer() else {
        return;
    };
    let size = root.bounds().size;
    let scale = root.window().map_or(2.0, |w| w.backingScaleFactor());
    let builtin = state::get::<Background>() == BackgroundKind::Builtin;
    let (w, h) = if builtin {
        (0, 0)
    } else {
        (size.width.round() as usize, size.height.round() as usize)
    };
    if !builtin && (w < 2 || h < 2) {
        return;
    }
    let key = Key {
        kind: state::get::<Background>(),
        style: state::get::<BackgroundBuiltin>(),
        path: picture_path().unwrap_or_default(),
        dim: state::get::<BackgroundDim>(),
        blur: state::get::<BackgroundBlurAmount>(),
        pal: pal(),
        grad: gradient_stops(),
        scale: scale.round() as u8,
        w,
        h,
    };
    root_layer.setBackgroundColor(None);
    let need = STATE.with(|s| {
        let mut s = s.borrow_mut();
        let ours = s.layer.as_ref().and_then(|l| l.superlayer());
        if ours.as_deref() != Some(&*root_layer) {
            let l = CALayer::new();
            // SAFETY: framework constant, only read.
            l.setContentsGravity(unsafe { objc2_quartz_core::kCAGravityResizeAspectFill });
            root_layer.insertSublayer_atIndex(&l, 0);
            s.layer = Some(l);
        }
        if let Some(l) = &s.layer {
            l.setFrame(CGRect::new(CGPoint::ZERO, size));
            if s.key.as_ref() == Some(&key) {
                show(l, &key, s.image.as_ref());
            }
        }
        let need = s.key.as_ref() != Some(&key) && s.pending.as_ref() != Some(&key);
        if need {
            s.pending = Some(key.clone());
        }
        need
    });
    if need {
        std::thread::spawn(move || {
            let img = render(&key).map(Image);
            crate::on_main(move |d| d.apply_background(key, img.map(|i| i.0)));
        });
    }
}

/// Tiled built-ins become a pattern colour; pictures and Blend are stretched contents.
fn show(l: &CALayer, k: &Key, img: Option<&CFRetained<CGImage>>) {
    let gradient = k.kind == BackgroundKind::Builtin && k.style == BackgroundStyle::Gradient;
    let tiled = k.kind == BackgroundKind::Builtin
        && !gradient
        && !matches!(k.style, BackgroundStyle::Blend | BackgroundStyle::Rock);
    l.setBackgroundColor(None);
    // SAFETY: framework constants, only read.
    unsafe {
        l.setContentsGravity(if gradient {
            objc2_quartz_core::kCAGravityResize
        } else {
            objc2_quartz_core::kCAGravityResizeAspectFill
        });
        l.setMagnificationFilter(objc2_quartz_core::kCAFilterLinear);
    }
    // SAFETY: a CGImage is valid layer contents.
    unsafe { l.setContents(None) };
    let Some(img) = img else { return };
    if tiled {
        let px = CGImage::width(Some(img)) as f64;
        let side = px / f64::from(k.scale.max(1));
        let ns = NSImage::initWithCGImage_size(NSImage::alloc(), img, NSSize::new(side, side));
        l.setBackgroundColor(Some(&NSColor::colorWithPatternImage(&ns).CGColor()));
    } else {
        // SAFETY: a CGImage is valid layer contents.
        unsafe { l.setContents(contents(Some(img))) };
    }
}

/// A finished render arrives on the main thread.
pub fn apply(key: Key, img: Option<CFRetained<CGImage>>) {
    STATE.with(|s| {
        let mut s = s.borrow_mut();
        if s.pending.as_ref() != Some(&key) {
            return;
        }
        s.pending = None;
        if let Some(l) = &s.layer {
            show(l, &key, img.as_ref());
        }
        s.image = img;
        s.key = Some(key);
    });
}

/// Keep the layer on the window while it is resized; re-render once resizing stops.
pub fn resized(root: &NSView) {
    STATE.with(|s| {
        if let Some(l) = &s.borrow().layer {
            l.setFrame(CGRect::new(CGPoint::ZERO, root.bounds().size));
        }
    });
    if !active() {
        return;
    }
    let g = GENERATION.get() + 1;
    GENERATION.set(g);
    crate::runtime().spawn(async move {
        tokio::time::sleep(Duration::from_millis(350)).await;
        crate::on_main(move |d| {
            if GENERATION.get() == g {
                d.sync_background();
            }
        });
    });
}

fn lerp(a: u32, b: u32, t: f32) -> u32 {
    let ch = |s: u32| {
        let (x, y) = (((a >> s) & 0xFF) as f32, ((b >> s) & 0xFF) as f32);
        ((x + (y - x) * t).round().clamp(0.0, 255.0) as u32) << s
    };
    ch(16) | ch(8) | ch(0)
}

/// Cheap deterministic noise in 0..=255.
fn noise(x: usize, y: usize) -> u32 {
    let mut n = (x as u32).wrapping_mul(374_761_393) ^ (y as u32).wrapping_mul(668_265_263);
    n = (n ^ (n >> 13)).wrapping_mul(1_274_126_177);
    (n ^ (n >> 16)) & 0xFF
}

fn render(k: &Key) -> Option<CFRetained<CGImage>> {
    if k.kind == BackgroundKind::Builtin && k.style == BackgroundStyle::Gradient {
        return gradient_image(k.grad);
    }
    if k.kind == BackgroundKind::Builtin && k.style == BackgroundStyle::Rock {
        return rock_image();
    }
    let builtin = k.kind == BackgroundKind::Builtin;
    let blurred = !builtin && k.blur != BackgroundBlur::Off;
    let (w, h) = match (builtin, k.style) {
        (true, BackgroundStyle::Blend) => (64, 40),
        (true, _) => (TILE, TILE),
        (false, _) if blurred => ((k.w / 4).max(2), (k.h / 4).max(2)),
        _ => (k.w, k.h),
    };
    let mut px = vec![0xFF00_0000u32; w * h];
    // SAFETY: framework constant, only read.
    let space = CGColorSpace::with_name(Some(unsafe { kCGColorSpaceSRGB }))?;
    let info = CGImageByteOrderInfo::Order32Little.0 | CGImageAlphaInfo::NoneSkipFirst.0;
    let p = k.pal;
    if builtin {
        for y in 0..h {
            for x in 0..w {
                px[y * w + x] = builtin_px(k.style, p, x, y, w, h);
            }
        }
    } else {
        // The context draws into `px` and is gone before `px` is read again.
        // SAFETY: the buffer is w * h * 4 bytes and outlives the context.
        let ctx = unsafe {
            CGBitmapContextCreate(px.as_mut_ptr().cast(), w, h, 8, w * 4, Some(&space), info)
        }?;
        if !draw_picture(&ctx, &k.path, w, h) {
            return None;
        }
    }
    if k.dim > 0 {
        let to = if p.dark { 0x000000 } else { 0xFFFFFF };
        let t = f32::from(k.dim) / 100.0;
        for v in px.iter_mut() {
            *v = 0xFF00_0000 | lerp(*v & 0xFF_FFFF, to, t);
        }
    }
    if blurred {
        let r = match k.blur {
            BackgroundBlur::Strong => 7,
            _ => 2,
        };
        box_blur(&mut px, w, h, r);
    }
    // SAFETY: as above; the image copies the pixels, so `px` can be freed after.
    let ctx = unsafe {
        CGBitmapContextCreate(px.as_mut_ptr().cast(), w, h, 8, w * 4, Some(&space), info)
    }?;
    CGBitmapContextCreateImage(Some(&ctx))
}

const ROCK_PNG: &[u8] = include_bytes!("../assets/stone-dark.png");
const ROCK_W: usize = 1600;
const ROCK_H: usize = 1000;

/// The rock as one grey channel (1600 x 1000, 1.6 MB), already darkened in floating point
/// by docs/design/stone.py, so there is nothing to band. Dim does not apply to it.
fn rock_image() -> Option<CFRetained<CGImage>> {
    let data = objc2_core_foundation::CFData::from_bytes(ROCK_PNG);
    // SAFETY: ImageIO reads the bytes we own; no options.
    let src = unsafe { CGImageSource::with_data(&data, None) }?;
    // SAFETY: as above.
    let img = unsafe { src.image_at_index(0, None) }?;
    // SAFETY: framework constant, only read.
    let space = CGColorSpace::with_name(Some(unsafe {
        objc2_core_graphics::kCGColorSpaceGenericGrayGamma2_2
    }))?;
    let mut px = vec![0u8; ROCK_W * ROCK_H];
    // SAFETY: the buffer is w * h bytes and outlives the context.
    let ctx = unsafe {
        CGBitmapContextCreate(
            px.as_mut_ptr().cast(),
            ROCK_W,
            ROCK_H,
            8,
            ROCK_W,
            Some(&space),
            CGImageAlphaInfo::None.0,
        )
    }?;
    CGContext::set_interpolation_quality(
        Some(&ctx),
        objc2_core_graphics::CGInterpolationQuality::High,
    );
    CGContext::draw_image(
        Some(&ctx),
        CGRect::new(CGPoint::ZERO, CGSize::new(ROCK_W as f64, ROCK_H as f64)),
        Some(&img),
    );
    CGBitmapContextCreateImage(Some(&ctx))
}

const GRAD_W: usize = 64;
const GRAD_H: usize = 40;

fn smooth(t: f32) -> f32 {
    t * t * (3.0 - 2.0 * t)
}

/// One pixel of a slow three-stop blend: a diagonal ramp bent by a radial pull from the
/// top-left corner, eased so no stop shows as a band, with +-1 per channel of dither.
fn gradient_px(stops: [u32; 3], x: usize, y: usize) -> u32 {
    let (u, v) = (
        (x as f32 + 0.5) / GRAD_W as f32,
        (y as f32 + 0.5) / GRAD_H as f32,
    );
    let radial = ((u - 0.15).powi(2) + (v - 0.05).powi(2)).sqrt() / 1.05;
    let t = smooth((0.55 * (0.5 * u + 0.5 * v) + 0.45 * radial).clamp(0.0, 1.0));
    let (from, to, k) = if t < 0.5 {
        (stops[0], stops[1], t * 2.0)
    } else {
        (stops[1], stops[2], t * 2.0 - 1.0)
    };
    let k = smooth(k);
    let ch = |s: u32, salt: usize| {
        let (a, b) = (((from >> s) & 0xFF) as f32, ((to >> s) & 0xFF) as f32);
        let dither = noise(x + salt * 97, y + salt * 31) as f32 / 255.0 * 2.0 - 1.0;
        ((a + (b - a) * k + dither).round().clamp(0.0, 255.0) as u32) << s
    };
    0xFF00_0000 | ch(16, 0) | ch(8, 1) | ch(0, 2)
}

/// The gradient as a small image (64 x 40, about 10 KB) for the window layer and the
/// gallery swatches; the layer stretches it with linear filtering.
pub fn gradient_image(stops: [u32; 3]) -> Option<CFRetained<CGImage>> {
    let mut px: Vec<u32> = (0..GRAD_W * GRAD_H)
        .map(|i| gradient_px(stops, i % GRAD_W, i / GRAD_W))
        .collect();
    // SAFETY: framework constant, only read.
    let space = CGColorSpace::with_name(Some(unsafe { kCGColorSpaceSRGB }))?;
    let info = CGImageByteOrderInfo::Order32Little.0 | CGImageAlphaInfo::NoneSkipFirst.0;
    // SAFETY: the buffer is w * h * 4 bytes and outlives the context; the image copies it.
    let ctx = unsafe {
        CGBitmapContextCreate(
            px.as_mut_ptr().cast(),
            GRAD_W,
            GRAD_H,
            8,
            GRAD_W * 4,
            Some(&space),
            info,
        )
    }?;
    CGBitmapContextCreateImage(Some(&ctx))
}

/// Three box passes per axis (close to a Gaussian), edges clamped.
fn box_blur(px: &mut [u32], w: usize, h: usize, r: usize) {
    let mut tmp = vec![0u32; px.len()];
    for _ in 0..3 {
        blur_axis(px, &mut tmp, w, h, r, true);
        blur_axis(&tmp, px, w, h, r, false);
    }
}

fn blur_axis(src: &[u32], dst: &mut [u32], w: usize, h: usize, r: usize, horizontal: bool) {
    let (lines, len, step, stride) = if horizontal {
        (h, w, 1, w)
    } else {
        (w, h, w, 1)
    };
    let n = (2 * r + 1) as u32;
    for line in 0..lines {
        let at = |i: isize| line * stride + i.clamp(0, len as isize - 1) as usize * step;
        let mut sum = [0u32; 3];
        for i in -(r as isize)..=(r as isize) {
            let v = src[at(i)];
            (0..3).for_each(|c| sum[c] += (v >> (8 * c)) & 0xFF);
        }
        for i in 0..len as isize {
            dst[at(i)] = 0xFF00_0000 | (0..3).fold(0, |acc, c| acc | ((sum[c] / n) << (8 * c)));
            let (out, inn) = (src[at(i - r as isize)], src[at(i + r as isize + 1)]);
            (0..3).for_each(|c| {
                sum[c] = sum[c] + ((inn >> (8 * c)) & 0xFF) - ((out >> (8 * c)) & 0xFF);
            });
        }
    }
}

fn builtin_px(style: BackgroundStyle, p: Palette, x: usize, y: usize, w: usize, h: usize) -> u32 {
    let grain = |c: u32, amt: f32| {
        lerp(
            c,
            if p.dark { 0xFFFFFF } else { 0x000000 },
            amt * noise(x, y) as f32 / 255.0,
        )
    };
    match style {
        BackgroundStyle::Grain => grain(p.bg, 0.045),
        BackgroundStyle::Blend => {
            let t = (x as f32 / w as f32) * 0.4 + (y as f32 / h as f32) * 0.6;
            grain(lerp(p.bg, lerp(p.bg, p.acc, 0.14), t), 0.012)
        }
        BackgroundStyle::Dots => {
            if x % 32 < 2 && y % 32 < 2 {
                lerp(p.bg, p.mute, 0.3)
            } else {
                p.bg
            }
        }
        BackgroundStyle::Grid => {
            if x.is_multiple_of(32) || y.is_multiple_of(32) {
                lerp(p.bg, p.mute, 0.16)
            } else {
                p.bg
            }
        }
        BackgroundStyle::Lines => {
            if y.is_multiple_of(4) {
                lerp(p.bg, p.mute, 0.12)
            } else {
                p.bg
            }
        }
        BackgroundStyle::Linen => {
            let weave = if (x / 2 + y / 2).is_multiple_of(2) {
                0.05
            } else {
                0.0
            };
            grain(lerp(p.bg, p.mute, weave), 0.02)
        }
        BackgroundStyle::Stars => {
            let n = noise(x * 7 + 3, y * 13 + 5);
            if n > 252 {
                lerp(p.bg, p.ink, 0.5)
            } else if n > 247 {
                lerp(p.bg, p.mute, 0.3)
            } else {
                p.bg
            }
        }
        BackgroundStyle::Gradient => p.bg,
        // Rock is drawn by `rock_image`; this is only the colour tests compare against.
        BackgroundStyle::Rock => grain(p.bg, 0.02),
        BackgroundStyle::Slate => {
            grain(lerp(p.bg, 0x5E6E8A, if p.dark { 0.42 } else { 0.30 }), 0.06)
        }
    }
}

/// Decode `path` at no more than the target size and draw it to fill the context.
fn draw_picture(ctx: &CGContext, path: &str, w: usize, h: usize) -> bool {
    let Some(url) = CFURL::with_file_system_path(
        None,
        Some(&CFString::from_str(path)),
        objc2_core_foundation::CFURLPathStyle::CFURLPOSIXPathStyle,
        false,
    ) else {
        return false;
    };
    let max = CFNumber::new_i32(w.max(h) as i32);
    let yes: &CFType = CFBoolean::new(true).as_ref();
    let no: &CFType = CFBoolean::new(false).as_ref();
    // SAFETY: ImageIO's own keys with the documented value types.
    let img = unsafe {
        let Some(src) = CGImageSource::with_url(&url, None) else {
            return false;
        };
        let opts = CFDictionary::<CFString, CFType>::from_slices(
            &[
                kCGImageSourceCreateThumbnailFromImageAlways,
                kCGImageSourceCreateThumbnailWithTransform,
                kCGImageSourceShouldCache,
                kCGImageSourceThumbnailMaxPixelSize,
            ],
            &[yes, yes, no, max.as_ref()],
        );
        src.thumbnail_at_index(0, Some(opts.as_opaque()))
    };
    let Some(img) = img else { return false };
    let (iw, ih) = (
        CGImage::width(Some(&img)) as f64,
        CGImage::height(Some(&img)) as f64,
    );
    let s = (w as f64 / iw).max(h as f64 / ih);
    let (dw, dh) = (iw * s, ih * s);
    let r = CGRect::new(
        CGPoint::new((w as f64 - dw) / 2.0, (h as f64 - dh) / 2.0),
        CGSize::new(dw, dh),
    );
    CGContext::draw_image(Some(ctx), r, Some(&img));
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtins_stay_near_the_theme_colour() {
        let p = crate::theme::palette(
            mica_core::settings::ThemeName::Paper,
            false,
            mica_core::settings::AccentName::Amber,
        );
        for s in [
            BackgroundStyle::Grain,
            BackgroundStyle::Blend,
            BackgroundStyle::Dots,
            BackgroundStyle::Slate,
            BackgroundStyle::Grid,
            BackgroundStyle::Lines,
            BackgroundStyle::Linen,
            BackgroundStyle::Stars,
            BackgroundStyle::Rock,
        ] {
            let c = builtin_px(s, p, 3, 5, 100, 100);
            let (r, g, b) = ((c >> 16) & 255, (c >> 8) & 255, c & 255);
            assert!(
                r.abs_diff(0xF6) < 60 && g.abs_diff(0xF7) < 60 && b.abs_diff(0xF4) < 60,
                "{s:?} stays near the paper colour"
            );
        }
    }
}
