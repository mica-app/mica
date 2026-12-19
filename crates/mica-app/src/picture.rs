//! Two opt-in picture features: Sharpen lower-resolution videos and Smooth motion.
//! Both read the video's decoded YUV frames from an `AVPlayerItemVideoOutput` and show the
//! result in a layer above the player's own picture. Frames stay in IOSurface-backed
//! pixel buffers: VideoToolbox's low-latency frame processors do the work on macOS 26+
//! (super resolution, frame interpolation), and older systems sharpen with MetalFX after
//! a hardware YUV-to-BGRA copy. Nothing exists while both settings are off or the video
//! needs neither (technical plan §7, §20).

use std::cell::RefCell;
use std::ffi::c_void;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use dispatch2::{DispatchQueue, DispatchRetained};
use mica_core::settings::{SharpenLowres, SmoothMotion};
use objc2::rc::{Allocated, Retained};
use objc2::runtime::{AnyClass, AnyObject, Bool};
use objc2::{
    Encode, Encoding, MainThreadMarker, MainThreadOnly, RefEncode, define_class, msg_send, sel,
};
use objc2_app_kit::NSView;
use objc2_av_foundation::{AVPlayerItem, AVPlayerItemVideoOutput, AVPlayerLayer};
use objc2_core_media::CMTime;
use objc2_foundation::{
    NSArray, NSDictionary, NSError, NSNumber, NSObject, NSObjectProtocol, NSRunLoop,
    NSRunLoopCommonModes, NSString,
};
use objc2_quartz_core::{CADisplayLink, CALayer};

use crate::state;

/// Pixel buffers the player hands over and the processors work on: 8-bit 4:2:0, video range.
const YUV_420V: u32 = u32::from_be_bytes(*b"420v");
const BGRA: u32 = u32::from_be_bytes(*b"BGRA");
/// Source videos at 24–31 frames a second get Smooth motion.
const SMOOTH_DT: std::ops::RangeInclusive<f64> = (1.0 / 31.0)..=(1.0 / 23.0);
/// Interpolated frames between two source frames: three (phases 1/4, 1/2, 3/4, 60 a second
/// from 24) up to 720p, one (phase 1/2) above, where each costs about 12 ms at 1080p.
fn phase_count(w: usize, h: usize) -> usize {
    if w * h <= 1280 * 720 { 3 } else { 1 }
}

// ---------------------------------------------------------------- CoreVideo handles

/// A `CVPixelBufferRef` with the encoding Objective-C method signatures use for it.
#[repr(transparent)]
#[derive(Clone, Copy)]
struct CvRef(*mut c_void);

// SAFETY: encoded like the typedef'd pointer to an opaque `__CVBuffer` struct.
unsafe impl Encode for CvRef {
    const ENCODING: Encoding = Encoding::Pointer(&Encoding::Struct("__CVBuffer", &[]));
}
// SAFETY: as above.
unsafe impl RefEncode for CvRef {
    const ENCODING_REF: Encoding = Encoding::Pointer(&<CvRef as Encode>::ENCODING);
}

#[link(name = "CoreVideo", kind = "framework")]
unsafe extern "C" {
    fn CVPixelBufferCreate(
        alloc: *const c_void,
        w: usize,
        h: usize,
        fmt: u32,
        attrs: *const c_void,
        out: *mut *mut c_void,
    ) -> i32;
    fn CVPixelBufferGetWidth(b: *mut c_void) -> usize;
    fn CVPixelBufferGetHeight(b: *mut c_void) -> usize;
    fn CVPixelBufferGetIOSurface(b: *mut c_void) -> *mut c_void;
    fn CVPixelBufferGetExtendedPixels(
        b: *mut c_void,
        left: *mut usize,
        right: *mut usize,
        top: *mut usize,
        bottom: *mut usize,
    );
    fn CVBufferCopyAttachments(b: *mut c_void, mode: u32) -> *const c_void;
    fn CVBufferSetAttachments(b: *mut c_void, dict: *const c_void, mode: u32);
}
#[link(name = "VideoToolbox", kind = "framework")]
unsafe extern "C" {
    fn VTPixelTransferSessionCreate(alloc: *const c_void, out: *mut *mut c_void) -> i32;
    fn VTPixelTransferSessionTransferImage(
        s: *mut c_void,
        src: *mut c_void,
        dst: *mut c_void,
    ) -> i32;
}
#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFRetain(p: *const c_void) -> *const c_void;
    fn CFRelease(p: *const c_void);
}

/// An owned pixel buffer.
struct Buf(CvRef);

// SAFETY: CVPixelBuffers are thread-safe reference-counted objects.
unsafe impl Send for Buf {}

impl Buf {
    fn from_retained(p: *mut c_void) -> Option<Buf> {
        (!p.is_null()).then_some(Buf(CvRef(p)))
    }
    fn width(&self) -> usize {
        // SAFETY: valid buffer.
        unsafe { CVPixelBufferGetWidth(self.0.0) }
    }
    fn height(&self) -> usize {
        // SAFETY: valid buffer.
        unsafe { CVPixelBufferGetHeight(self.0.0) }
    }
    fn extended_bottom(&self) -> usize {
        let mut v = [0usize; 4];
        // SAFETY: valid buffer, four out values.
        unsafe {
            CVPixelBufferGetExtendedPixels(self.0.0, &mut v[0], &mut v[1], &mut v[2], &mut v[3]);
        }
        v[3]
    }
    /// What goes into `CALayer.contents`; the buffer must be IOSurface-backed.
    fn surface(&self) -> Option<&AnyObject> {
        // SAFETY: an IOSurfaceRef is an Objective-C object; it lives as long as the buffer.
        unsafe { (CVPixelBufferGetIOSurface(self.0.0) as *const AnyObject).as_ref() }
    }
}

impl Clone for Buf {
    fn clone(&self) -> Buf {
        // SAFETY: retains the buffer we hold.
        unsafe { CFRetain(self.0.0) };
        Buf(self.0)
    }
}

impl Drop for Buf {
    fn drop(&mut self) {
        // SAFETY: releases our one reference.
        unsafe { CFRelease(self.0.0) };
    }
}

/// A buffer made from the attribute dictionary a processor gave out (it carries size,
/// format and IOSurface request), with extra requirements merged in.
fn make_buffer(attrs: &NSDictionary<NSString, AnyObject>) -> Option<Buf> {
    let int = |k: &str| -> Option<usize> {
        let v = attrs.objectForKey(&NSString::from_str(k))?;
        let n: &NSNumber = v.downcast_ref()?;
        usize::try_from(n.as_isize()).ok()
    };
    let (w, h, f) = (int("Width")?, int("Height")?, int("PixelFormatType")?);
    let mut out: *mut c_void = std::ptr::null_mut();
    // SAFETY: the dictionary is a toll-free bridged CFDictionary.
    let r = unsafe {
        CVPixelBufferCreate(
            std::ptr::null(),
            w,
            h,
            f as u32,
            (attrs as *const NSDictionary<NSString, AnyObject>).cast(),
            &mut out,
        )
    };
    if r != 0 {
        return None;
    }
    Buf::from_retained(out)
}

/// The colour tags (matrix, primaries, transfer) of `from` go on `to`, so the surface is
/// shown with the video's own colours.
fn copy_colour(from: &Buf, to: &Buf) {
    // SAFETY: both buffers are valid; mode 1 = kCVAttachmentMode_ShouldPropagate.
    unsafe {
        let d = CVBufferCopyAttachments(from.0.0, 1);
        if !d.is_null() {
            CVBufferSetAttachments(to.0.0, d, 1);
            CFRelease(d);
        }
    }
}

// ---------------------------------------------------------------- VideoToolbox

fn class(name: &std::ffi::CStr) -> Option<&'static AnyClass> {
    static LOADED: std::sync::Once = std::sync::Once::new();
    LOADED.call_once(|| {
        // SAFETY: loads a system framework so its classes are registered.
        unsafe {
            libc_dlopen(c"/System/Library/Frameworks/VideoToolbox.framework/VideoToolbox".as_ptr());
        }
    });
    AnyClass::get(name)
}

unsafe extern "C" {
    #[link_name = "dlopen"]
    fn libc_dlopen(path: *const std::ffi::c_char) -> *mut c_void;
}

/// One VideoToolbox frame processor session.
struct Proc {
    proc: Retained<AnyObject>,
    config: Retained<AnyObject>,
    /// Buffers in the exact layout the processor wants, for sources that are not.
    pool: Vec<Buf>,
    copier: *mut c_void,
}

// SAFETY: used by one job at a time on the picture queue.
unsafe impl Send for Proc {}

impl Proc {
    fn start(config: Retained<AnyObject>) -> Option<Proc> {
        let c = class(c"VTFrameProcessor")?;
        // SAFETY: `new` on the framework's class; the session call takes its configuration.
        unsafe {
            let proc: Retained<AnyObject> = msg_send![c, new];
            let r: Result<(), Retained<NSError>> =
                msg_send![&proc, startSessionWithConfiguration: &*config, error: _];
            r.ok()?;
            let mut copier = std::ptr::null_mut();
            if VTPixelTransferSessionCreate(std::ptr::null(), &mut copier) != 0 {
                return None;
            }
            Some(Proc {
                proc,
                config,
                pool: Vec::new(),
                copier,
            })
        }
    }

    fn dst_attrs(&self) -> Option<Retained<NSDictionary<NSString, AnyObject>>> {
        // SAFETY: both configuration classes have this property.
        unsafe { msg_send![&self.config, destinationPixelBufferAttributes] }
    }

    fn src_attrs(&self) -> Option<Retained<NSDictionary<NSString, AnyObject>>> {
        // SAFETY: both configuration classes have this property.
        unsafe { msg_send![&self.config, sourcePixelBufferAttributes] }
    }

    /// `src` as the processor wants it: itself when its layout fits, else a hardware copy
    /// into pool buffer `slot`.
    fn fit(&mut self, src: &Buf, slot: usize) -> Option<Buf> {
        let attrs = self.src_attrs()?;
        let want = attrs
            .objectForKey(&NSString::from_str("ExtendedPixelsBottom"))
            .and_then(|v| v.downcast_ref::<NSNumber>().map(NSNumber::as_usize))
            .unwrap_or(0);
        if src.extended_bottom() == want {
            return Some(src.clone());
        }
        while self.pool.len() <= slot {
            self.pool.push(make_buffer(&attrs)?);
        }
        let dst = &self.pool[slot];
        // SAFETY: both buffers are valid and IOSurface backed.
        let r = unsafe { VTPixelTransferSessionTransferImage(self.copier, src.0.0, dst.0.0) };
        (r == 0).then(|| dst.clone())
    }

    fn run(&self, params: &AnyObject) -> bool {
        // SAFETY: synchronous processing on the picture queue.
        let r: Result<(), Retained<NSError>> =
            unsafe { msg_send![&self.proc, processWithParameters: params, error: _] };
        r.is_ok()
    }
}

impl Drop for Proc {
    fn drop(&mut self) {
        // SAFETY: ends the session we started and frees its copy session.
        unsafe {
            CFRelease(self.copier);
            let _: () = msg_send![&self.proc, endSession];
        }
    }
}

fn frame_of(buf: &Buf, pts: f64) -> Option<Retained<AnyObject>> {
    let c = class(c"VTFrameProcessorFrame")?;
    // SAFETY: `initWithBuffer:presentationTimeStamp:` on a fresh allocation.
    unsafe {
        let a: Allocated<AnyObject> = msg_send![c, alloc];
        msg_send![a, initWithBuffer: buf.0, presentationTimeStamp: CMTime::with_seconds(pts, 600)]
    }
}

/// Scale factors VideoToolbox super resolution offers for this size.
fn sr_factors(w: usize, h: usize) -> Vec<f32> {
    let Some(c) = class(c"VTLowLatencySuperResolutionScalerConfiguration") else {
        return Vec::new();
    };
    // SAFETY: class methods documented in VTFrameProcessor_LowLatencySuperResolutionScaler.h.
    unsafe {
        let ok: Bool = msg_send![c, isSupported];
        if !ok.as_bool() {
            return Vec::new();
        }
        let a: Option<Retained<NSArray<NSNumber>>> =
            msg_send![c, supportedScaleFactorsForFrameWidth: w as isize, frameHeight: h as isize];
        a.map(|a| a.iter().map(|n| n.as_f32()).collect())
            .unwrap_or_default()
    }
}

fn sr_session(w: usize, h: usize, scale: f32) -> Option<Proc> {
    let c = class(c"VTLowLatencySuperResolutionScalerConfiguration")?;
    // SAFETY: documented initialiser.
    let cfg: Option<Retained<AnyObject>> = unsafe {
        let a: Allocated<AnyObject> = msg_send![c, alloc];
        msg_send![a, initWithFrameWidth: w as isize, frameHeight: h as isize, scaleFactor: scale]
    };
    Proc::start(cfg?)
}

fn fi_supported() -> bool {
    class(c"VTLowLatencyFrameInterpolationConfiguration").is_some_and(|c| {
        // SAFETY: documented class property.
        let ok: Bool = unsafe { msg_send![c, isSupported] };
        ok.as_bool()
    })
}

fn fi_session(w: usize, h: usize, n: usize) -> Option<Proc> {
    let c = class(c"VTLowLatencyFrameInterpolationConfiguration")?;
    // SAFETY: documented initialiser; 2^k - 1 phases come from k interpolated frames.
    let cfg: Option<Retained<AnyObject>> = unsafe {
        let a: Allocated<AnyObject> = msg_send![c, alloc];
        msg_send![a, initWithFrameWidth: w as isize, frameHeight: h as isize, numberOfInterpolatedFrames: if n == 3 { 2isize } else { 1 }]
    };
    Proc::start(cfg?)
}

// ---------------------------------------------------------------- MetalFX (before macOS 26)

#[link(name = "Metal", kind = "framework")]
unsafe extern "C" {
    fn MTLCreateSystemDefaultDevice() -> *mut AnyObject;
}

const MTL_BGRA8: usize = 80;

/// MetalFX spatial scaling: a hardware YUV-to-BGRA copy, then the scaler into a BGRA
/// surface the size of the layer.
struct Fx {
    queue: Retained<AnyObject>,
    scaler: Retained<AnyObject>,
    copier: *mut c_void,
    bgra: Buf,
    bgra_tex: Retained<AnyObject>,
    outs: Vec<(Buf, Retained<AnyObject>)>,
    next: usize,
}

// SAFETY: used by one job at a time on the picture queue.
unsafe impl Send for Fx {}

impl Drop for Fx {
    fn drop(&mut self) {
        // SAFETY: frees the copy session we made.
        unsafe { CFRelease(self.copier) };
    }
}

fn surface_attrs(w: usize, h: usize) -> Retained<NSDictionary<NSString, AnyObject>> {
    let keys = [
        NSString::from_str("Width"),
        NSString::from_str("Height"),
        NSString::from_str("PixelFormatType"),
        NSString::from_str("IOSurfaceProperties"),
        NSString::from_str("MetalCompatibility"),
    ];
    let empty: Retained<NSDictionary<NSString, AnyObject>> = NSDictionary::new();
    let vals: [&AnyObject; 5] = [
        &NSNumber::new_usize(w),
        &NSNumber::new_usize(h),
        &NSNumber::new_u32(BGRA),
        &empty,
        &NSNumber::new_bool(true),
    ];
    NSDictionary::from_slices(
        &[&*keys[0], &*keys[1], &*keys[2], &*keys[3], &*keys[4]],
        &vals,
    )
}

impl Fx {
    fn new(src: (usize, usize), out: (usize, usize)) -> Option<Fx> {
        // SAFETY: loads MetalFX so its classes are registered.
        unsafe { libc_dlopen(c"/System/Library/Frameworks/MetalFX.framework/MetalFX".as_ptr()) };
        let desc_class = AnyClass::get(c"MTLFXSpatialScalerDescriptor")?;
        // SAFETY: Metal and MetalFX calls as documented; every returned object is checked.
        unsafe {
            let dev = Retained::from_raw(MTLCreateSystemDefaultDevice())?;
            let ok: Bool = msg_send![desc_class, supportsDevice: &*dev];
            if !ok.as_bool() {
                return None;
            }
            let desc: Retained<AnyObject> = msg_send![desc_class, new];
            let _: () = msg_send![&desc, setColorTextureFormat: MTL_BGRA8];
            let _: () = msg_send![&desc, setOutputTextureFormat: MTL_BGRA8];
            let _: () = msg_send![&desc, setInputWidth: src.0];
            let _: () = msg_send![&desc, setInputHeight: src.1];
            let _: () = msg_send![&desc, setOutputWidth: out.0];
            let _: () = msg_send![&desc, setOutputHeight: out.1];
            let scaler: Retained<AnyObject> = msg_send![&desc, newSpatialScalerWithDevice: &*dev];
            let queue: Retained<AnyObject> = msg_send![&dev, newCommandQueue];
            let in_use: usize = msg_send![&scaler, colorTextureUsage];
            let out_use: usize = msg_send![&scaler, outputTextureUsage];
            let texture = |b: &Buf,
                           w: usize,
                           h: usize,
                           usage: usize|
             -> Option<Retained<AnyObject>> {
                let tc = AnyClass::get(c"MTLTextureDescriptor")?;
                let d: Retained<AnyObject> = msg_send![tc, texture2DDescriptorWithPixelFormat: MTL_BGRA8, width: w, height: h, mipmapped: false];
                let _: () = msg_send![&d, setUsage: usage];
                msg_send![&dev, newTextureWithDescriptor: &*d, iosurface: b.surface()?, plane: 0usize]
            };
            let bgra = make_buffer(&surface_attrs(src.0, src.1))?;
            let bgra_tex = texture(&bgra, src.0, src.1, in_use)?;
            let mut outs = Vec::new();
            for _ in 0..3 {
                let b = make_buffer(&surface_attrs(out.0, out.1))?;
                let t = texture(&b, out.0, out.1, out_use)?;
                outs.push((b, t));
            }
            let mut copier = std::ptr::null_mut();
            if VTPixelTransferSessionCreate(std::ptr::null(), &mut copier) != 0 {
                return None;
            }
            Some(Fx {
                queue,
                scaler,
                copier,
                bgra,
                bgra_tex,
                outs,
                next: 0,
            })
        }
    }

    fn run(&mut self, src: &Buf, size: (usize, usize)) -> Option<Buf> {
        let (out, out_tex) = &self.outs[self.next % self.outs.len()];
        self.next += 1;
        // SAFETY: both buffers are valid and IOSurface backed; the command buffer is
        // waited on, so the textures are idle again when this returns.
        unsafe {
            if VTPixelTransferSessionTransferImage(self.copier, src.0.0, self.bgra.0.0) != 0 {
                return None;
            }
            let _: () = msg_send![&self.scaler, setColorTexture: &*self.bgra_tex];
            let _: () = msg_send![&self.scaler, setOutputTexture: &**out_tex];
            let _: () = msg_send![&self.scaler, setInputContentWidth: size.0];
            let _: () = msg_send![&self.scaler, setInputContentHeight: size.1];
            let cmd: Option<Retained<AnyObject>> = msg_send![&self.queue, commandBuffer];
            let cmd = cmd?;
            let _: () = msg_send![&self.scaler, encodeToCommandBuffer: &*cmd];
            let _: () = msg_send![&cmd, commit];
            let _: () = msg_send![&cmd, waitUntilCompleted];
            let status: isize = msg_send![&cmd, status];
            (status == 4).then(|| out.clone())
        }
    }
}

// ---------------------------------------------------------------- the worker

/// What the worker shows next.
struct Job {
    cur: Buf,
    cur_pts: f64,
    prev: Option<(Buf, f64)>,
    /// 0 = the current frame itself, 1..=n = the interpolated ones in between.
    phase: usize,
    /// How many interpolated frames sit between two source frames.
    n: usize,
    sharpen: bool,
    smooth: bool,
    /// Pixels of the layer the picture will fill.
    target: (usize, usize),
    item_id: usize,
}

/// The item a processor could not be made for: the features leave it alone (picture stays
/// the player's own) until the next item, e.g. after a quality change.
static BROKEN: AtomicUsize = AtomicUsize::new(0);

fn broke(item_id: usize) -> bool {
    BROKEN.store(item_id, Ordering::SeqCst);
    false
}

/// The size MetalFX renders at: the layer's, in steps of 128 pixels so a window being
/// resized does not rebuild the scaler on every tick.
fn fx_size(target: (usize, usize)) -> (usize, usize) {
    let q = |v: usize| v.div_ceil(128).clamp(1, 32) * 128;
    (q(target.0), q(target.1))
}

/// Sessions and buffers, rebuilt when the video's size or the wishes change.
#[derive(Default)]
struct Engine {
    key: Option<(usize, usize, usize, bool, usize, usize)>,
    /// Sessions and buffers for `key` were all made.
    ok: bool,
    /// Jobs in a row that gave no picture.
    fails: u32,
    sr: Option<Proc>,
    fx: Option<Fx>,
    fi: Option<Proc>,
    sr_out: Vec<Buf>,
    fi_out: Vec<Buf>,
    next_sr: usize,
    fi_set: usize,
    fi_for: Option<u64>,
    /// Frames and milliseconds spent, for the test log.
    work: (u32, f64),
    #[cfg(feature = "test-hooks")]
    fi_ms: (u32, f64),
}

static ENGINE: Mutex<Engine> = Mutex::new(Engine {
    key: None,
    ok: false,
    fails: 0,
    sr: None,
    fx: None,
    fi: None,
    sr_out: Vec::new(),
    fi_out: Vec::new(),
    next_sr: 0,
    fi_set: 0,
    fi_for: None,
    work: (0, 0.0),
    #[cfg(feature = "test-hooks")]
    fi_ms: (0, 0.0),
});

/// The factor to scale `w`×`h` by to reach `target` pixels: the smallest the processor
/// offers that is enough, else the biggest it offers.
fn pick_factor(avail: &[f32], w: usize, target: (usize, usize)) -> Option<f32> {
    let need = (target.0 as f32 / w as f32).max(1.0);
    let mut sorted: Vec<f32> = avail.iter().copied().filter(|f| *f > 1.0).collect();
    sorted.sort_by(f32::total_cmp);
    sorted
        .iter()
        .copied()
        .find(|f| *f + 0.001 >= need)
        .or(sorted.last().copied())
}

impl Engine {
    fn prepare(&mut self, j: &Job) -> bool {
        let (w, h) = (j.cur.width(), j.cur.height());
        let vt = j.sharpen && !forced("metalfx");
        let factor = if vt {
            pick_factor(&sr_factors(w, h), w, j.target)
        } else {
            None
        };
        let fx = j.sharpen && factor.is_none();
        let key = (
            w,
            h,
            factor.map_or(0, |f| (f * 100.0) as usize),
            j.smooth,
            j.n,
            if fx { fx_size(j.target).0 } else { 0 },
        );
        if self.key == Some(key) {
            return self.ok;
        }
        *self = Engine::default();
        self.key = Some(key);
        #[cfg(feature = "test-hooks")]
        eprintln!(
            "mica: picture engine source {w}x{h} factor {factor:?} smooth {} target {:?}",
            j.smooth, j.target
        );
        if let Some(f) = factor {
            let Some(sr) = sr_session(w, h, f) else {
                return broke(j.item_id);
            };
            let Some(dst) = sr.dst_attrs() else {
                return broke(j.item_id);
            };
            self.sr_out = (0..3).filter_map(|_| make_buffer(&dst)).collect();
            self.sr = Some(sr);
        }
        if fx {
            let Some(f) = Fx::new(
                (w, h),
                (fx_size(j.target).0.max(w), fx_size(j.target).1.max(h)),
            ) else {
                return broke(j.item_id);
            };
            self.fx = Some(f);
        }
        if j.smooth {
            let Some(fi) = fi_session(w, h, j.n) else {
                return broke(j.item_id);
            };
            let Some(dst) = fi.dst_attrs() else {
                return broke(j.item_id);
            };
            // Two sets, so a frame on screen is never overwritten by the next pair.
            self.fi_out = (0..2 * j.n).filter_map(|_| make_buffer(&dst)).collect();
            self.fi = Some(fi);
        }
        self.ok = self.sr.is_some() == factor.is_some()
            && self.fx.is_some() == fx
            && self.fi.is_some() == j.smooth
            && self.sr_out.len() == if factor.is_some() { 3 } else { 0 }
            && self.fi_out.len() == if j.smooth { 2 * j.n } else { 0 };
        if !self.ok {
            broke(j.item_id);
        }
        self.ok
    }

    /// The buffer to show for this job, or `None` if something failed (the player's own
    /// picture stays).
    fn show(&mut self, j: &Job) -> Option<Buf> {
        let shown = self.make(j);
        if shown.is_some() {
            self.fails = 0;
        } else {
            self.fails += 1;
            if self.fails >= 30 {
                broke(j.item_id);
            }
        }
        shown
    }

    fn make(&mut self, j: &Job) -> Option<Buf> {
        if !self.prepare(j) {
            return None;
        }
        let t0 = std::time::Instant::now();
        let mut shown = j.cur.clone();
        if j.phase > 0
            && let (Some(fi), Some((prev, prev_pts))) = (&mut self.fi, &j.prev)
        {
            let id = j.cur_pts.to_bits();
            if self.fi_for != Some(id) {
                self.fi_for = Some(id);
                self.fi_set ^= 1;
                let base = self.fi_set * j.n;
                let dsts = &self.fi_out[base..base + j.n];
                let at: &[f32] = if j.n == 3 { &[0.25, 0.5, 0.75] } else { &[0.5] };
                let phases: Vec<Retained<NSNumber>> =
                    at.iter().map(|p| NSNumber::new_f32(*p)).collect();
                let times: Vec<f64> = at
                    .iter()
                    .map(|p| prev_pts + f64::from(*p) * (j.cur_pts - prev_pts))
                    .collect();
                let frames: Vec<Retained<AnyObject>> = dsts
                    .iter()
                    .zip(times)
                    .filter_map(|(b, t)| frame_of(b, t))
                    .collect();
                let src = frame_of(&fi.fit(&j.cur, 0)?, j.cur_pts)?;
                let prv = frame_of(&fi.fit(prev, 1)?, *prev_pts)?;
                let phases = NSArray::from_retained_slice(&phases);
                let frames = NSArray::from_retained_slice(&frames);
                let c = class(c"VTLowLatencyFrameInterpolationParameters")?;
                // SAFETY: documented initialiser.
                let params: Option<Retained<AnyObject>> = unsafe {
                    let a: Allocated<AnyObject> = msg_send![c, alloc];
                    msg_send![a, initWithSourceFrame: &*src, previousFrame: &*prv, interpolationPhase: &*phases, destinationFrames: &*frames]
                };
                let params = params?;
                #[cfg(feature = "test-hooks")]
                let tr = std::time::Instant::now();
                let ok = fi.run(&params);
                #[cfg(feature = "test-hooks")]
                {
                    self.fi_ms.0 += 1;
                    self.fi_ms.1 += tr.elapsed().as_secs_f64() * 1000.0;
                }
                if !ok {
                    self.fi_for = None;
                    return None;
                }
            }
            shown = self.fi_out[self.fi_set * j.n + j.phase - 1].clone();
        } else if j.phase > 0 {
            // No earlier frame yet: the current one is as good as it gets.
        }
        if let Some(sr) = &mut self.sr {
            let dst = self.sr_out[self.next_sr % self.sr_out.len()].clone();
            self.next_sr += 1;
            let pts = j.cur_pts;
            let src = frame_of(&sr.fit(&shown, 0)?, pts)?;
            let out = frame_of(&dst, pts)?;
            let c = class(c"VTLowLatencySuperResolutionScalerParameters")?;
            // SAFETY: documented initialiser.
            let params: Option<Retained<AnyObject>> = unsafe {
                let a: Allocated<AnyObject> = msg_send![c, alloc];
                msg_send![a, initWithSourceFrame: &*src, destinationFrame: &*out]
            };
            let params = params?;
            if !sr.run(&params) {
                return None;
            }
            copy_colour(&j.cur, &dst);
            shown = dst;
        } else if let Some(fx) = &mut self.fx {
            shown = fx.run(&shown, (j.cur.width(), j.cur.height()))?;
        } else if j.phase > 0 {
            copy_colour(&j.cur, &shown);
        }
        self.work.0 += 1;
        self.work.1 += t0.elapsed().as_secs_f64() * 1000.0;
        #[cfg(feature = "test-hooks")]
        if self.work.0.is_multiple_of(120) {
            eprintln!(
                "mica: picture worker {:.2} ms per shown frame over {} frames; interpolation {:.2} ms per pair ({} pairs)",
                self.work.1 / f64::from(self.work.0),
                self.work.0,
                self.fi_ms.1 / f64::from(self.fi_ms.0.max(1)),
                self.fi_ms.0
            );
        }
        Some(shown)
    }
}

fn queue() -> &'static DispatchRetained<DispatchQueue> {
    static Q: std::sync::OnceLock<SendQueue> = std::sync::OnceLock::new();
    struct SendQueue(DispatchRetained<DispatchQueue>);
    // SAFETY: dispatch queues are thread-safe.
    unsafe impl Send for SendQueue {}
    unsafe impl Sync for SendQueue {}
    &Q.get_or_init(|| SendQueue(DispatchQueue::new("mica.picture", None)))
        .0
}

// ---------------------------------------------------------------- main-thread state

#[derive(Clone, Copy, PartialEq)]
struct Wish {
    sharpen: bool,
    smooth: bool,
}

struct Frame {
    buf: Buf,
    pts: f64,
}

struct Active {
    item: Retained<AVPlayerItem>,
    out: Retained<AVPlayerItemVideoOutput>,
    overlay: Retained<CALayer>,
    link: Retained<CADisplayLink>,
    wish: Wish,
    prev: Option<Frame>,
    cur: Option<Frame>,
    dt: f64,
    last_slot: Option<(u64, usize)>,
    /// Jobs on the queue; a new one starts only when it is zero.
    pending: Arc<AtomicUsize>,
    epoch: Arc<AtomicU64>,
    shown: bool,
    target: (usize, usize),
}

struct State {
    active: Option<Active>,
    hidden: bool,
    epoch: Arc<AtomicU64>,
}

thread_local! {
    static ST: RefCell<State> = RefCell::new(State {
        active: None,
        hidden: false,
        epoch: Arc::new(AtomicU64::new(0)),
    });
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "MicaPictureLink"]
    struct LinkTarget;

    unsafe impl NSObjectProtocol for LinkTarget {}

    impl LinkTarget {
        #[unsafe(method(tick:))]
        fn tick_(&self, _link: &CADisplayLink) {
            crate::guard(tick);
        }
    }
);

/// Smooth motion is offered only where VideoToolbox can do it (macOS 26 and later).
pub fn smooth_supported() -> bool {
    static OK: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *OK.get_or_init(fi_supported)
}

/// What the video needs, given what the person asked for.
fn wish_for(
    sharpen_on: bool,
    smooth_on: bool,
    video: (f64, f64),
    layer_px: (f64, f64),
    dt: Option<f64>,
) -> Wish {
    Wish {
        sharpen: sharpen_on
            && video.0 > 0.0
            && video.0 * 1.02 < layer_px.0
            && video.1 * 1.02 < layer_px.1.max(video.1 * 1.03),
        smooth: smooth_on && smooth_supported() && dt.is_some_and(|d| SMOOTH_DT.contains(&d)),
    }
}

/// Test copies: `MICA_TEST_PICTURE=sharpen,smooth,metalfx` switches the features on.
fn forced(what: &str) -> bool {
    #[cfg(feature = "test-hooks")]
    if let Ok(v) = std::env::var("MICA_TEST_PICTURE") {
        return v.split(',').any(|w| w == what);
    }
    // `MICA_TEST_PICTURE_FILE=<file>`: the file's words, read each time, so a still frame
    // can be shot with and without.
    if let Some(f) = std::env::var_os("MICA_TEST_PICTURE_FILE") {
        return std::fs::read_to_string(f).is_ok_and(|v| v.split_whitespace().any(|w| w == what));
    }
    let _ = what;
    false
}

/// The frame rate the HLS master names (`FRAME-RATE=`); HLS tracks report none.
fn master_rate(master: &str) -> Option<f64> {
    let at = master.find("FRAME-RATE=")? + "FRAME-RATE=".len();
    let v: String = master[at..]
        .chars()
        .take_while(|c| c.is_ascii_digit() || *c == '.')
        .collect();
    v.parse().ok().filter(|r| *r > 1.0)
}

fn video_dt(item: &AVPlayerItem) -> Option<f64> {
    // SAFETY: reads the item's tracks (empty until it is ready).
    unsafe {
        for t in item.tracks() {
            let Some(at) = t.assetTrack() else { continue };
            let rate = at.nominalFrameRate();
            if rate > 1.0 {
                return Some(1.0 / f64::from(rate));
            }
        }
        None
    }
}

/// Called every tick of the watch page and after layout changes. Starts, retargets or
/// stops the work to match the settings, the video and the size it is shown at.
pub fn sync(
    host: &NSView,
    item: &Retained<AVPlayerItem>,
    layer: &AVPlayerLayer,
    scale: f64,
    master: &str,
) {
    let (hidden, running) = ST.with_borrow(|s| (s.hidden, s.active.is_some()));
    let (sharpen_on, smooth_on) = (
        state::get::<SharpenLowres>() || forced("sharpen"),
        state::get::<SmoothMotion>() || forced("smooth"),
    );
    if hidden || !(sharpen_on || smooth_on) {
        if running {
            stop();
        }
        return;
    }
    // SAFETY: property reads on the main thread.
    let (size, rect) = unsafe { (item.presentationSize(), layer.videoRect()) };
    let layer_px = (rect.size.width * scale, rect.size.height * scale);
    let dt = master_rate(master)
        .map(|r| 1.0 / r)
        .or_else(|| video_dt(item));
    let wish = wish_for(
        sharpen_on,
        smooth_on,
        (size.width, size.height),
        layer_px,
        dt,
    );
    #[cfg(feature = "test-hooks")]
    {
        thread_local!(static LAST: std::cell::Cell<u32> = const { std::cell::Cell::new(0) });
        LAST.with(|l| {
            if l.replace(l.get() + 1) % 20 == 0 {
                eprintln!(
                    "mica: picture sync video {:?} layer {layer_px:?} dt {:?} wish s{} m{}",
                    (size.width, size.height),
                    dt,
                    wish.sharpen,
                    wish.smooth
                );
            }
        });
    }
    if BROKEN.load(Ordering::SeqCst) == Retained::as_ptr(item) as usize {
        if running {
            stop();
        }
        return;
    }
    if !wish.sharpen && !wish.smooth {
        if running {
            stop();
        }
        return;
    }
    let target = (layer_px.0.round() as usize, layer_px.1.round() as usize);
    let changed = ST.with_borrow_mut(|s| match &mut s.active {
        Some(a) if std::ptr::eq(&*a.item, &**item) => {
            a.target = target;
            a.wish != wish
        }
        Some(_) => true,
        None => false,
    });
    if changed {
        stop();
    }
    if ST.with_borrow(|s| s.active.is_none()) {
        start(host, item, layer, wish, target);
    }
    place(layer, rect);
}

fn place(layer: &AVPlayerLayer, rect: objc2_foundation::NSRect) {
    ST.with_borrow(|s| {
        if let Some(a) = &s.active {
            objc2_quartz_core::CATransaction::begin();
            objc2_quartz_core::CATransaction::setDisableActions(true);
            a.overlay.setFrame(rect);
            objc2_quartz_core::CATransaction::commit();
            let _ = layer;
        }
    });
}

fn start(
    host: &NSView,
    item: &Retained<AVPlayerItem>,
    layer: &AVPlayerLayer,
    wish: Wish,
    target: (usize, usize),
) {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let keys = [
        NSString::from_str("PixelFormatType"),
        NSString::from_str("IOSurfaceProperties"),
    ];
    let empty: Retained<NSDictionary<NSString, AnyObject>> = NSDictionary::new();
    let vals: [&AnyObject; 2] = [&NSNumber::new_u32(YUV_420V), &empty];
    let attrs = NSDictionary::from_slices(&[&*keys[0], &*keys[1]], &vals);
    // SAFETY: plain attributes; the output is removed again in `stop`.
    let out = unsafe {
        AVPlayerItemVideoOutput::initWithPixelBufferAttributes(
            <AVPlayerItemVideoOutput as objc2::AnyThread>::alloc(),
            Some(&attrs),
        )
    };
    // SAFETY: attaches the output to the item we were given.
    unsafe { item.addOutput(&out) };
    let overlay = CALayer::new();
    overlay.setOpaque(true);
    overlay.setHidden(true);
    layer.addSublayer(&overlay);
    let target_obj: Retained<LinkTarget> = {
        let t = LinkTarget::alloc(mtm).set_ivars(());
        // SAFETY: plain NSObject init.
        unsafe { msg_send![super(t), init] }
    };
    // SAFETY: the view makes a display link for its screen; the target is retained by it.
    let link = unsafe { host.displayLinkWithTarget_selector(&target_obj, sel!(tick:)) };
    // SAFETY: main run loop, common modes so it runs while menus are open.
    unsafe { link.addToRunLoop_forMode(&NSRunLoop::mainRunLoop(), NSRunLoopCommonModes) };
    #[cfg(feature = "test-hooks")]
    eprintln!("mica: picture started");
    let epoch = ST.with_borrow(|s| s.epoch.clone());
    epoch.fetch_add(1, Ordering::SeqCst);
    ST.with_borrow_mut(|s| {
        s.active = Some(Active {
            item: item.clone(),
            out,
            overlay,
            link,
            wish,
            prev: None,
            cur: None,
            dt: video_dt(item).unwrap_or(1.0 / 30.0),
            last_slot: None,
            pending: Arc::new(AtomicUsize::new(0)),
            epoch,
            shown: false,
            target,
        });
    });
    // The target is only referenced by the link from here on.
    std::mem::forget(target_obj);
}

/// Both features off, the video needs neither, the window is hidden or playback ended.
pub fn stop() {
    let a = ST.with_borrow_mut(|s| s.active.take());
    if let Some(a) = a {
        #[cfg(feature = "test-hooks")]
        eprintln!("mica: picture stopped");
        a.epoch.fetch_add(1, Ordering::SeqCst);
        // SAFETY: undoes `start`, on the main thread.
        unsafe {
            a.link.invalidate();
            a.item.removeOutput(&a.out);
        }
        a.overlay.removeFromSuperlayer();
        queue().exec_async(|| {
            *ENGINE.lock().unwrap_or_else(|e| e.into_inner()) = Engine::default();
        });
    }
}

/// The window was hidden or came back: nothing is processed while it is hidden.
pub fn hidden(h: bool) {
    ST.with_borrow_mut(|s| s.hidden = h);
    if h {
        stop();
    }
}

fn tick() {
    let Some(mut a) = ST.with_borrow_mut(|s| s.active.take()) else {
        return;
    };
    step(&mut a);
    ST.with_borrow_mut(|s| {
        if s.active.is_none() {
            s.active = Some(a);
        }
    });
}

/// The frame whose picture belongs on screen now, then the job that makes it.
fn step(a: &mut Active) {
    #[cfg(feature = "test-hooks")]
    {
        thread_local!(static T: std::cell::Cell<(u32, Option<std::time::Instant>)> = const { std::cell::Cell::new((0, None)) });
        T.with(|c| {
            let (n, t0) = c.get();
            let t0 = t0.unwrap_or_else(std::time::Instant::now);
            if t0.elapsed().as_secs_f64() >= 5.0 {
                eprintln!(
                    "mica: picture link ticks {:.1} a second",
                    f64::from(n) / t0.elapsed().as_secs_f64()
                );
                c.set((0, None));
            } else {
                c.set((n + 1, Some(t0)));
            }
        });
    }
    if a.pending.load(Ordering::SeqCst) > 0 {
        return;
    }
    let lead = if a.wish.smooth { a.dt } else { 0.0 };
    // SAFETY: AVPlayerItemVideoOutput calls on the main thread.
    let now = unsafe { a.out.itemTimeForHostTime(a.link.targetTimestamp()) };
    // SAFETY: plain value conversions.
    let (t, want) = unsafe {
        (
            now.seconds(),
            CMTime::with_seconds(now.seconds() + lead, 600),
        )
    };
    // SAFETY: as above; the buffer is retained for us.
    unsafe {
        if a.out.hasNewPixelBufferForItemTime(want) {
            let mut shown_at = CMTime::with_seconds(0.0, 600);
            if let Some(b) = a
                .out
                .copyPixelBufferForItemTime_itemTimeForDisplay(want, &mut shown_at)
                && let Some(buf) = Buf::from_retained(Retained::into_raw(b).cast())
            {
                let pts = shown_at.seconds();
                let fresh = Frame { buf, pts };
                let jump = a
                    .cur
                    .as_ref()
                    .is_none_or(|c| pts <= c.pts || pts - c.pts > 6.0 * a.dt);
                a.prev = if jump { None } else { a.cur.take() };
                if let Some(p) = &a.prev {
                    let d = pts - p.pts;
                    if (0.005..0.1).contains(&d) {
                        a.dt = d;
                    }
                }
                a.cur = Some(fresh);
            }
        }
    }
    let Some(cur) = &a.cur else { return };
    let n = phase_count(cur.buf.width(), cur.buf.height());
    let phase = match &a.prev {
        Some(p) if a.wish.smooth && cur.pts > p.pts => {
            let f = ((t - p.pts) / (cur.pts - p.pts)).clamp(0.0, 1.0);
            (f * (n + 1) as f64).round() as usize % (n + 1)
        }
        _ => 0,
    };
    // Test copies: `MICA_TEST_PICTURE_PHASE=2` shows only that interpolated frame.
    #[cfg(feature = "test-hooks")]
    let phase = match std::env::var("MICA_TEST_PICTURE_PHASE")
        .ok()
        .and_then(|v| v.parse::<usize>().ok())
    {
        Some(p) if a.prev.is_some() && a.wish.smooth => p.min(n),
        _ => phase,
    };
    let slot = (cur.pts.to_bits(), phase);
    if a.last_slot == Some(slot) {
        return;
    }
    a.last_slot = Some(slot);
    let job = Job {
        cur: cur.buf.clone(),
        cur_pts: cur.pts,
        prev: a.prev.as_ref().map(|p| (p.buf.clone(), p.pts)),
        phase,
        n,
        sharpen: a.wish.sharpen,
        smooth: a.wish.smooth,
        target: a.target,
        item_id: Retained::as_ptr(&a.item) as usize,
    };
    a.pending.fetch_add(1, Ordering::SeqCst);
    let (pending, epoch) = (a.pending.clone(), a.epoch.clone());
    let born = epoch.load(Ordering::SeqCst);
    queue().exec_async(move || {
        let shown = ENGINE.lock().unwrap_or_else(|e| e.into_inner()).show(&job);
        pending.fetch_sub(1, Ordering::SeqCst);
        let Some(buf) = shown else { return };
        DispatchQueue::main().exec_async(move || {
            if epoch.load(Ordering::SeqCst) != born {
                return;
            }
            present(&buf);
        });
    });
}

fn present(buf: &Buf) {
    #[cfg(feature = "test-hooks")]
    {
        thread_local!(static SEEN: std::cell::Cell<(u32, Option<std::time::Instant>)> = const { std::cell::Cell::new((0, None)) });
        SEEN.with(|c| {
            let (n, t0) = c.get();
            let t0 = t0.unwrap_or_else(std::time::Instant::now);
            if t0.elapsed().as_secs_f64() >= 5.0 {
                eprintln!(
                    "mica: picture shows {:.1} frames a second",
                    f64::from(n) / t0.elapsed().as_secs_f64()
                );
                c.set((0, None));
            } else {
                c.set((n + 1, Some(t0)));
            }
        });
    }
    let Some(surface) = buf.surface() else { return };
    ST.with_borrow_mut(|s| {
        if let Some(a) = &mut s.active {
            objc2_quartz_core::CATransaction::begin();
            objc2_quartz_core::CATransaction::setDisableActions(true);
            // SAFETY: an IOSurface is valid layer contents.
            unsafe { a.overlay.setContents(Some(surface)) };
            a.overlay.setHidden(false);
            objc2_quartz_core::CATransaction::commit();
            a.shown = true;
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn factor_is_the_smallest_that_reaches_the_layer() {
        let f = [1.5, 2.0, 4.0];
        assert_eq!(pick_factor(&f, 640, (1000, 560)), Some(2.0));
        assert_eq!(pick_factor(&f, 640, (900, 500)), Some(1.5));
        assert_eq!(pick_factor(&f, 640, (2900, 1600)), Some(4.0));
        assert_eq!(pick_factor(&f, 640, (6000, 3000)), Some(4.0));
        assert_eq!(pick_factor(&[], 640, (1000, 560)), None);
    }

    #[test]
    fn sharpen_only_when_the_video_is_smaller_than_the_layer() {
        let w = |v, l| wish_for(true, false, v, l, None).sharpen;
        assert!(w((640.0, 360.0), (1280.0, 720.0)));
        assert!(!w((1920.0, 1080.0), (1280.0, 720.0)));
        assert!(!w((1280.0, 720.0), (1280.0, 720.0)));
        assert!(!w((0.0, 0.0), (1280.0, 720.0)));
        assert!(!wish_for(false, false, (640.0, 360.0), (1280.0, 720.0), None).sharpen);
    }

    #[test]
    fn frame_rate_comes_from_the_master() {
        let m = "#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=1,RESOLUTION=640x360,FRAME-RATE=23.976,CODECS=\"avc1\"\nhttps://a\n";
        assert_eq!(master_rate(m), Some(23.976));
        assert_eq!(master_rate("#EXTM3U\n"), None);
    }

    #[test]
    fn smooth_motion_is_for_24_to_30_fps_only() {
        for (dt, ok) in [(1.0 / 24.0, true), (1.0 / 30.0, true), (1.0 / 60.0, false)] {
            let got = wish_for(false, true, (640.0, 360.0), (1280.0, 720.0), Some(dt)).smooth;
            assert_eq!(got, ok && smooth_supported());
        }
    }
}
