//! Custom backgrounds (Appearance > Background). One CALayer under the content holds a
//! single screen-sized image: the user's picture decoded once at window pixels (cap
//! 2560 x 1600), dimmed and blurred once, or one of four backgrounds drawn in code. The
//! source is dropped after rendering. It re-renders only after a resize has settled.
//! With Background set to None nothing exists: no layer, no image.

use std::cell::{Cell, RefCell};
use std::ptr::NonNull;
use std::time::Duration;

use mica_core::settings::{
    Background, BackgroundBlur, BackgroundBlurAmount, BackgroundBuiltin, BackgroundDim,
    BackgroundKind, BackgroundPicture, BackgroundStyle,
};
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{class, msg_send};
use objc2_app_kit::{NSColor, NSView};
use objc2_core_foundation::{
    CFBoolean, CFDictionary, CFNumber, CFRetained, CFString, CFType, CFURL, CGPoint, CGRect, CGSize,
};
use objc2_core_graphics::{
    CGBitmapContextCreate, CGBitmapContextCreateImage, CGColorSpace, CGContext, CGImage,
    CGImageAlphaInfo, CGImageByteOrderInfo, kCGColorSpaceSRGB,
};
use objc2_foundation::{NSNumber, NSString};
use objc2_image_io::{
    CGImageSource, kCGImageSourceCreateThumbnailFromImageAlways,
    kCGImageSourceCreateThumbnailWithTransform, kCGImageSourceShouldCache,
    kCGImageSourceThumbnailMaxPixelSize,
};
use objc2_quartz_core::CALayer;

use crate::state;
use crate::theme::{Palette, color_a, pal};

#[link(name = "CoreImage", kind = "framework")]
unsafe extern "C" {}

const MAX_W: f64 = 2560.0;
const MAX_H: f64 = 1600.0;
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

/// A panel colour: `hex` opaque normally, translucent over a background.
pub fn panel(hex: u32) -> Retained<NSColor> {
    color_a(hex, if active() { PANEL_ALPHA } else { 1.0 })
}

/// Make a panel view's own layer translucent when a background shows.
pub fn soften(v: &NSView, hex: u32) {
    if active() {
        v.setWantsLayer(true);
        if let Some(l) = v.layer() {
            l.setBackgroundColor(Some(&panel(hex).CGColor()));
        }
    }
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
    let k = (MAX_W / (size.width * scale))
        .min(MAX_H / (size.height * scale))
        .min(1.0);
    let (w, h) = (
        (size.width * scale * k).round() as usize,
        (size.height * scale * k).round() as usize,
    );
    if w < 2 || h < 2 {
        return;
    }
    let key = Key {
        kind: state::get::<Background>(),
        style: state::get::<BackgroundBuiltin>(),
        path: picture_path().unwrap_or_default(),
        dim: state::get::<BackgroundDim>(),
        blur: state::get::<BackgroundBlurAmount>(),
        pal: pal(),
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
                // SAFETY: a CGImage is valid layer contents.
                unsafe { l.setContents(contents(s.image.as_ref())) };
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

/// A finished render arrives on the main thread.
pub fn apply(key: Key, img: Option<CFRetained<CGImage>>) {
    STATE.with(|s| {
        let mut s = s.borrow_mut();
        if s.pending.as_ref() != Some(&key) {
            return;
        }
        s.pending = None;
        if let Some(l) = &s.layer {
            // SAFETY: a CGImage is valid layer contents.
            unsafe { l.setContents(contents(img.as_ref())) };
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
    let (w, h) = (k.w, k.h);
    let mut px = vec![0xFF00_0000u32; w * h];
    // SAFETY: framework constant, only read.
    let space = CGColorSpace::with_name(Some(unsafe { kCGColorSpaceSRGB }))?;
    let info = CGImageByteOrderInfo::Order32Little.0 | CGImageAlphaInfo::NoneSkipFirst.0;
    let p = k.pal;
    if k.kind == BackgroundKind::Picture {
        // The context draws into `px` and is gone before `px` is read again.
        // SAFETY: the buffer is w * h * 4 bytes and outlives the context.
        let ctx = unsafe {
            CGBitmapContextCreate(px.as_mut_ptr().cast(), w, h, 8, w * 4, Some(&space), info)
        }?;
        if !draw_picture(&ctx, &k.path, w, h) {
            return None;
        }
        drop(ctx);
    } else {
        for y in 0..h {
            for x in 0..w {
                px[y * w + x] = builtin(k.style, p, x, y, w, h);
            }
        }
    }
    if k.dim > 0 {
        let to = if p.dark { 0x000000 } else { 0xFFFFFF };
        let t = f32::from(k.dim) / 100.0;
        for v in px.iter_mut() {
            *v = 0xFF00_0000 | lerp(*v & 0xFF_FFFF, to, t);
        }
    }
    // SAFETY: as above; the image copies the pixels, so `px` can be freed after.
    let ctx = unsafe {
        CGBitmapContextCreate(px.as_mut_ptr().cast(), w, h, 8, w * 4, Some(&space), info)
    }?;
    let img = CGBitmapContextCreateImage(Some(&ctx))?;
    drop(ctx);
    drop(px);
    let radius = match (k.kind, k.blur) {
        (BackgroundKind::Picture, BackgroundBlur::Light) => 8.0,
        (BackgroundKind::Picture, BackgroundBlur::Strong) => 28.0,
        _ => return Some(img),
    };
    Some(blur(&img, radius, w, h).unwrap_or(img))
}

fn builtin(style: BackgroundStyle, p: Palette, x: usize, y: usize, w: usize, h: usize) -> u32 {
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
            if x % 28 < 2 && y % 28 < 2 {
                lerp(p.bg, p.mute, 0.3)
            } else {
                p.bg
            }
        }
        BackgroundStyle::Slate => {
            grain(lerp(p.bg, 0x5E6E8A, if p.dark { 0.22 } else { 0.16 }), 0.03)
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

/// One Gaussian blur through Core Image; the edges are clamped so they do not fade.
fn blur(img: &CGImage, radius: f64, w: usize, h: usize) -> Option<CFRetained<CGImage>> {
    // SAFETY: Core Image's documented API, called with the documented types.
    unsafe {
        let ci: Retained<AnyObject> = msg_send![class!(CIImage), imageWithCGImage: img];
        let clamped: Retained<AnyObject> = msg_send![&*ci, imageByClampingToExtent];
        let f: Retained<AnyObject> =
            msg_send![class!(CIFilter), filterWithName: &*NSString::from_str("CIGaussianBlur")];
        let _: () = msg_send![&*f, setValue: &*clamped, forKey: &*NSString::from_str("inputImage")];
        let _: () = msg_send![&*f, setValue: &*NSNumber::new_f64(radius), forKey: &*NSString::from_str("inputRadius")];
        let out: Retained<AnyObject> = msg_send![&*f, outputImage];
        let cx: Retained<AnyObject> = msg_send![class!(CIContext), context];
        let r = CGRect::new(CGPoint::ZERO, CGSize::new(w as f64, h as f64));
        let raw: *mut CGImage = msg_send![&*cx, createCGImage: &*out, fromRect: r];
        NonNull::new(raw).map(|p| CFRetained::from_raw(p))
    }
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
        ] {
            let c = builtin(s, p, 3, 5, 100, 100);
            let (r, g, b) = ((c >> 16) & 255, (c >> 8) & 255, c & 255);
            assert!(
                r.abs_diff(0xF6) < 60 && g.abs_diff(0xF7) < 60 && b.abs_diff(0xF4) < 60,
                "{s:?} stays near the paper colour"
            );
        }
    }
}
