//! Spikes 1 and 2 (docs/technical-plan.md §14): AVPlayer + AVPlayerLayer from Rust via objc2, playing a
//! real YouTube HLS master filtered to H.264 and served through an AVAssetResourceLoader custom scheme,
//! with a simulated Home (thumbnails decoded by ImageIO) released on entering Watch.
//!
//! Usage: spike_player <master.m3u8|none> <seconds> <maxHeight|0> <bufferSeconds> [video|audio|idle|spike2]
//! Env: MICA_THUMBS=<dir of jpgs> (build Home first), MICA_THUMB_PX=<decode px, default 555>,
//!      MICA_STOP_TAIL=<s> (stop playback after <seconds>, keep running <s>), MICA_CLIP=<local mp4> (spike2 tap),
//!      MICA_PIP=1 (spike2: start PiP; this shows a PiP window briefly).
//! The window fills the main screen but sits behind the desktop, ignores the mouse and is never activated.

use std::cell::RefCell;
use std::ptr::NonNull;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering::Relaxed};

use block2::RcBlock;
use dispatch2::DispatchQueue;
use mica_yt::hls::{self, Cap};
use objc2::rc::{Retained, autoreleasepool};
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2::{
    AllocAnyThread, DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send,
};
use objc2_app_kit::{
    NSApplication, NSApplicationActivationPolicy, NSBackingStoreType, NSButton, NSScreen, NSView,
    NSWindow, NSWindowStyleMask,
};
use objc2_av_foundation::{
    AVAssetResourceLoader, AVAssetResourceLoaderDelegate, AVAssetResourceLoadingRequest,
    AVMediaTypeAudio, AVMutableAudioMix, AVMutableAudioMixInputParameters, AVPlayer, AVPlayerItem,
    AVPlayerItemPlaybackStalledNotification, AVPlayerItemStatus, AVPlayerLayer, AVPlayerTimeControlStatus, AVRouteDetector, AVURLAsset,
    NSValueAVFoundationExtensions,
};
use objc2_av_kit::{
    AVPictureInPictureController, AVPictureInPictureControllerDelegate, AVRoutePickerView,
};
use objc2_core_audio_types::{
    AudioBufferList, AudioStreamBasicDescription, kAudioFormatFlagIsFloat,
};
use objc2_core_foundation::{CFDictionary, CFRetained, CFURL, CGPoint, CGRect, CGSize};
use objc2_core_graphics::{
    CGBitmapContextCreate, CGBitmapContextCreateImage, CGContext, CGImage, CGImageAlphaInfo,
    CGImageByteOrderInfo, CGWindowLevelForKey, CGWindowLevelKey,
};
use objc2_core_media::{CMItemCount, CMTime};
use objc2_foundation::{
    NSArray, NSData, NSDictionary, NSError, NSNumber, NSObject, NSObjectProtocol, NSString,
    NSNotification, NSNotificationCenter, NSOperationQueue, NSTimer, NSURL, NSValue, ns_string,
};
use objc2_image_io::{
    CGImageSource, kCGImageSourceCreateThumbnailFromImageAlways,
    kCGImageSourceCreateThumbnailWithTransform, kCGImageSourceShouldCacheImmediately,
    kCGImageSourceThumbnailMaxPixelSize,
};
use objc2_io_surface::{
    IOSurfaceLockOptions, IOSurfacePurgeabilityState, IOSurfaceRef, kIOSurfaceBytesPerElement,
    kIOSurfaceHeight, kIOSurfacePixelFormat, kIOSurfaceWidth,
};
use objc2_media_player::{
    MPMediaItemPropertyArtist, MPMediaItemPropertyPlaybackDuration, MPMediaItemPropertyTitle,
    MPNowPlayingInfoCenter, MPNowPlayingInfoPropertyElapsedPlaybackTime, MPNowPlayingPlaybackState,
    MPRemoteCommandCenter, MPRemoteCommandEvent, MPRemoteCommandHandlerStatus,
};
use objc2_media_toolbox::{
    MTAudioProcessingTap, MTAudioProcessingTapCallbacks, MTAudioProcessingTapFlags,
    kMTAudioProcessingTapCallbacksVersion_0, kMTAudioProcessingTapCreationFlag_PostEffects,
};
use objc2_quartz_core::{CALayer, CATransaction};

// ---------- own footprint (same number `footprint` reports: phys_footprint) ----------

#[repr(C)]
#[derive(Default)]
struct TaskVmInfo {
    virtual_size: u64,
    region_count: i32,
    page_size: i32,
    resident_size: u64,
    resident_size_peak: u64,
    device: u64,
    device_peak: u64,
    internal: u64,
    internal_peak: u64,
    external: u64,
    external_peak: u64,
    reusable: u64,
    reusable_peak: u64,
    purgeable_volatile_pmap: u64,
    purgeable_volatile_resident: u64,
    purgeable_volatile_virtual: u64,
    compressed: u64,
    compressed_peak: u64,
    compressed_lifetime: u64,
    phys_footprint: u64,
}
unsafe extern "C" {
    static mach_task_self_: u32;
    fn task_info(task: u32, flavor: i32, info: *mut TaskVmInfo, count: *mut u32) -> i32;
}
fn footprint_mb() -> f64 {
    let mut info = TaskVmInfo::default();
    let mut count = (size_of::<TaskVmInfo>() / 4) as u32;
    // TASK_VM_INFO = 22
    let kr = unsafe { task_info(mach_task_self_, 22, &mut info, &mut count) };
    if kr != 0 {
        return -1.0;
    }
    info.phys_footprint as f64 / 1_048_576.0
}

// ---------- resource loader serving the filtered master on mica-hls:// ----------

define_class!(
    #[unsafe(super(NSObject))]
    #[name = "MicaHlsLoader"]
    #[ivars = Vec<u8>]
    struct HlsLoader;

    unsafe impl NSObjectProtocol for HlsLoader {}

    unsafe impl AVAssetResourceLoaderDelegate for HlsLoader {
        #[unsafe(method(resourceLoader:shouldWaitForLoadingOfRequestedResource:))]
        fn should_wait(&self, _loader: &AVAssetResourceLoader, req: &AVAssetResourceLoadingRequest) -> bool {
            let body = self.ivars();
            unsafe {
                if std::env::var("MICA_DIAG").is_ok() {
                    let d = req.dataRequest();
                    println!(
                        "loader: {} info={} data={:?}",
                        req.request().URL().and_then(|u| u.absoluteString()).map_or(String::new(), |u| u.to_string()),
                        req.contentInformationRequest().is_some(),
                        d.map(|d| (d.requestedOffset(), d.requestedLength(), d.requestsAllDataToEndOfResource()))
                    );
                }
                if let Some(info) = req.contentInformationRequest() {
                    info.setContentType(Some(ns_string!("public.m3u-playlist")));
                    info.setContentLength(body.len() as i64);
                    info.setByteRangeAccessSupported(false);
                }
                if let Some(d) = req.dataRequest() {
                    d.respondWithData(&NSData::with_bytes(body));
                }
                req.finishLoading();
            }
            true
        }
    }
);

impl HlsLoader {
    fn new(master: String) -> Retained<Self> {
        let this = Self::alloc().set_ivars(master.into_bytes());
        unsafe { msg_send![super(this), init] }
    }
}

// ---------- "button" target + PiP delegate ----------

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "MicaPipTarget"]
    struct PipTarget;

    unsafe impl NSObjectProtocol for PipTarget {}

    impl PipTarget {
        #[unsafe(method(togglePip:))]
        fn toggle_pip(&self, _sender: Option<&AnyObject>) {
            STATE.with_borrow(|s| {
                if let Some(pip) = &s.pip {
                    unsafe {
                        println!("pip: button action, possible={}", pip.isPictureInPicturePossible());
                        pip.startPictureInPicture();
                    }
                }
            });
        }
    }

    unsafe impl AVPictureInPictureControllerDelegate for PipTarget {
        #[unsafe(method(pictureInPictureControllerDidStartPictureInPicture:))]
        fn did_start(&self, _c: &AVPictureInPictureController) {
            println!("pip: did start");
        }
        #[unsafe(method(pictureInPictureController:failedToStartPictureInPictureWithError:))]
        fn failed(&self, _c: &AVPictureInPictureController, e: &NSError) {
            println!("pip: failed to start: {}", e.localizedDescription());
        }
        #[unsafe(method(pictureInPictureControllerDidStopPictureInPicture:))]
        fn did_stop(&self, _c: &AVPictureInPictureController) {
            println!("pip: did stop");
        }
    }
);

// ---------- MTAudioProcessingTap with 2x gain ----------

static TAP_CALLS: AtomicU64 = AtomicU64::new(0);
static TAP_FLOAT: AtomicU32 = AtomicU32::new(0);
static TAP_PEAK_IN: AtomicU32 = AtomicU32::new(0);
static TAP_PEAK_OUT: AtomicU32 = AtomicU32::new(0);
const GAIN: f32 = 2.0;

unsafe extern "C-unwind" fn tap_init(
    _t: NonNull<MTAudioProcessingTap>,
    info: *mut std::ffi::c_void,
    out: NonNull<*mut std::ffi::c_void>,
) {
    unsafe { *out.as_ptr() = info };
}
unsafe extern "C-unwind" fn tap_finalize(_t: NonNull<MTAudioProcessingTap>) {}
unsafe extern "C-unwind" fn tap_prepare(
    _t: NonNull<MTAudioProcessingTap>,
    _max: CMItemCount,
    fmt: NonNull<AudioStreamBasicDescription>,
) {
    let f = unsafe { fmt.as_ref() };
    let float = f.mFormatFlags & kAudioFormatFlagIsFloat != 0 && f.mBitsPerChannel == 32;
    TAP_FLOAT.store(float as u32, Relaxed);
    println!(
        "tap: prepare rate={} ch={} bits={} float={float}",
        f.mSampleRate, f.mChannelsPerFrame, f.mBitsPerChannel
    );
}
unsafe extern "C-unwind" fn tap_unprepare(_t: NonNull<MTAudioProcessingTap>) {}
unsafe extern "C-unwind" fn tap_process(
    tap: NonNull<MTAudioProcessingTap>,
    frames: CMItemCount,
    _flags: MTAudioProcessingTapFlags,
    list: NonNull<AudioBufferList>,
    frames_out: NonNull<CMItemCount>,
    flags_out: NonNull<MTAudioProcessingTapFlags>,
) {
    let st = unsafe {
        tap.as_ref().source_audio(
            frames,
            list,
            flags_out.as_ptr(),
            std::ptr::null_mut(),
            frames_out.as_ptr(),
        )
    };
    if st != 0 || TAP_FLOAT.load(Relaxed) == 0 {
        return;
    }
    TAP_CALLS.fetch_add(1, Relaxed);
    let list = list.as_ptr();
    let n = unsafe { (*list).mNumberBuffers } as usize;
    let bufs = unsafe {
        std::slice::from_raw_parts_mut(
            (&raw mut (*list).mBuffers).cast::<objc2_core_audio_types::AudioBuffer>(),
            n,
        )
    };
    let (mut pin, mut pout) = (0f32, 0f32);
    for b in bufs {
        let samples = unsafe {
            std::slice::from_raw_parts_mut(b.mData.cast::<f32>(), b.mDataByteSize as usize / 4)
        };
        for s in samples {
            pin = pin.max(s.abs());
            // shortcut: hard clip instead of the soft limiter §7 calls for; the spike only proves the tap path.
            *s = (*s * GAIN).clamp(-1.0, 1.0);
            pout = pout.max(s.abs());
        }
    }
    TAP_PEAK_IN.fetch_max(pin.to_bits(), Relaxed);
    TAP_PEAK_OUT.fetch_max(pout.to_bits(), Relaxed);
}

fn make_gain_tap() -> Option<CFRetained<MTAudioProcessingTap>> {
    let mut cb = MTAudioProcessingTapCallbacks {
        version: kMTAudioProcessingTapCallbacksVersion_0,
        clientInfo: std::ptr::null_mut(),
        init: Some(tap_init),
        finalize: Some(tap_finalize),
        prepare: Some(tap_prepare),
        unprepare: Some(tap_unprepare),
        process: Some(tap_process),
    };
    let mut tap: *const MTAudioProcessingTap = std::ptr::null();
    let st = unsafe {
        MTAudioProcessingTap::create(
            None,
            NonNull::from(&mut cb),
            kMTAudioProcessingTapCreationFlag_PostEffects,
            NonNull::from(&mut tap),
        )
    };
    println!("tap: MTAudioProcessingTapCreate status={st}");
    // Create returns +1; take ownership.
    NonNull::new(tap.cast_mut()).map(|p| unsafe { CFRetained::from_raw(p) })
}

// ---------- state ----------

#[derive(Default)]
struct State {
    window: Option<Retained<NSWindow>>,
    home: Option<(Retained<NSView>, Vec<Retained<AnyObject>>)>,
    player: Option<Retained<AVPlayer>>,
    item: Option<Retained<AVPlayerItem>>,
    layer: Option<Retained<AVPlayerLayer>>,
    loader: Option<Retained<HlsLoader>>,
    pip: Option<Retained<AVPictureInPictureController>>,
    pip_target: Option<Retained<PipTarget>>,
    keep: Vec<Retained<AnyObject>>, // observers / command targets
    detector: Option<Retained<AVRouteDetector>>,
    tap_player: Option<Retained<AVPlayer>>,
    t: u32,
    play_started: Option<u32>,
    stopped_at: Option<u32>,
    boundary_hit: bool,
    pos_at_rate: f64,
    stuck: (f64, u32), // (last position, seconds without progress while waiting)
    pref_buffer: f64,
    nudged: bool,
    stall_obs: Option<Retained<ProtocolObject<dyn NSObjectProtocol>>>,
}
thread_local!(static STATE: RefCell<State> = RefCell::default());

/// Decodes one thumbnail at `max_px` and returns what goes into `CALayer.contents` plus its pixel bytes.
/// MICA_THUMB_MODE: `raw` = ImageIO's CGImage as is; `bgra` = redrawn into a BGRA bitmap;
/// `iosurface` (default) = drawn into an IOSurface.
fn decode_thumb(path: &std::path::Path, max_px: i64) -> Option<(Retained<AnyObject>, usize)> {
    let url = NSURL::fileURLWithPath(&NSString::from_str(path.to_str()?));
    let keys = unsafe {
        [
            kCGImageSourceCreateThumbnailFromImageAlways,
            kCGImageSourceThumbnailMaxPixelSize,
            kCGImageSourceShouldCacheImmediately,
            kCGImageSourceCreateThumbnailWithTransform,
        ]
    }
    .map(|k| unsafe { &*(k as *const _ as *const NSString) });
    let vals = [
        NSNumber::new_bool(true),
        NSNumber::new_i64(max_px),
        NSNumber::new_bool(true),
        NSNumber::new_bool(true),
    ];
    let opts = NSDictionary::from_retained_objects(&keys, &vals);
    let img = unsafe {
        let src = CGImageSource::with_url(&*(Retained::as_ptr(&url) as *const CFURL), None)?;
        src.thumbnail_at_index(0, Some(&*(Retained::as_ptr(&opts) as *const CFDictionary)))?
    };
    let (w, h) = (CGImage::width(Some(&img)), CGImage::height(Some(&img)));
    let as_obj = |o: &AnyObject| {
        unsafe { Retained::retain(o as *const AnyObject as *mut AnyObject) }.unwrap()
    };
    let mode = std::env::var("MICA_THUMB_MODE").unwrap_or_else(|_| "iosurface".into());
    let info = CGImageByteOrderInfo::Order32Little.0 | CGImageAlphaInfo::NoneSkipFirst.0;
    let space = CGImage::color_space(Some(&img));
    let rect = CGRect::new(CGPoint::ZERO, CGSize::new(w as f64, h as f64));
    match mode.as_str() {
        "raw" => Some((as_obj(img.as_ref()), CGImage::bytes_per_row(Some(&img)) * h)),
        "bgra" => {
            let ctx = unsafe {
                CGBitmapContextCreate(std::ptr::null_mut(), w, h, 8, 0, space.as_deref(), info)
            }?;
            CGContext::draw_image(Some(&ctx), rect, Some(&img));
            let out = CGBitmapContextCreateImage(Some(&ctx))?;
            Some((as_obj(out.as_ref()), CGImage::bytes_per_row(Some(&out)) * h))
        }
        _ => {
            let skeys = unsafe {
                [
                    kIOSurfaceWidth,
                    kIOSurfaceHeight,
                    kIOSurfaceBytesPerElement,
                    kIOSurfacePixelFormat,
                ]
            }
            .map(|k| unsafe { &*(k as *const _ as *const NSString) });
            let svals = [
                NSNumber::new_usize(w),
                NSNumber::new_usize(h),
                NSNumber::new_u32(4),
                NSNumber::new_u32(u32::from_be_bytes(*b"BGRA")),
            ];
            let props = NSDictionary::from_retained_objects(&skeys, &svals);
            let surf =
                unsafe { IOSurfaceRef::new(&*(Retained::as_ptr(&props) as *const CFDictionary)) }?;
            unsafe { surf.lock(IOSurfaceLockOptions::empty(), std::ptr::null_mut()) };
            let ctx = unsafe {
                CGBitmapContextCreate(
                    surf.base_address().as_ptr(),
                    w,
                    h,
                    8,
                    surf.bytes_per_row(),
                    space.as_deref(),
                    info,
                )
            };
            if let Some(ctx) = &ctx {
                CGContext::draw_image(Some(ctx), rect, Some(&img));
            }
            drop(ctx);
            unsafe { surf.unlock(IOSurfaceLockOptions::empty(), std::ptr::null_mut()) };
            let bytes = surf.bytes_per_row() * h;
            Some((as_obj(surf.as_ref()), bytes))
        }
    }
}

fn build_home(content: &NSView, dir: &str, mtm: MainThreadMarker) {
    let max_px: i64 = std::env::var("MICA_THUMB_PX")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(555);
    let bounds = content.bounds();
    let view = NSView::initWithFrame(NSView::alloc(mtm), bounds);
    view.setWantsLayer(true);
    let root = view.layer().expect("layer-backed");
    let mut files: Vec<_> = std::fs::read_dir(dir)
        .expect("thumb dir")
        .flatten()
        .map(|e| e.path())
        .collect();
    files.sort();
    let (cols, w) = (4.0, bounds.size.width / 4.0);
    let mut images = Vec::new();
    let mut bytes = 0usize;
    for (i, f) in files.iter().take(24).enumerate() {
        let Some((img, n)) = decode_thumb(f, max_px) else {
            continue;
        };
        bytes += n;
        let l = CALayer::new();
        let (c, r) = ((i as f64) % cols, (i as f64 / cols).floor());
        l.setFrame(CGRect::new(
            CGPoint::new(c * w, r * w * 9.0 / 16.0),
            CGSize::new(w - 8.0, w * 9.0 / 16.0 - 8.0),
        ));
        unsafe { l.setContents(Some(&img)) };
        root.addSublayer(&l);
        images.push(img);
    }
    content.addSubview(&view);
    CATransaction::flush();
    println!(
        "home: {} thumbnails, {:.1} MB decoded at max {max_px}px, footprint {:.1} MB",
        images.len(),
        bytes as f64 / 1_048_576.0,
        footprint_mb()
    );
    STATE.with_borrow_mut(|s| s.home = Some((view, images)));
}

fn release_home() {
    let home = STATE.with_borrow_mut(|s| s.home.take());
    if let Some((view, images)) = home {
        let before = footprint_mb();
        view.removeFromSuperview();
        drop(view);
        // The render server keeps its reference to each IOSurface until it processes the next commit,
        // which for a window that is not composited can take seconds or never happen (measured: 5 of 7
        // runs still held all 16 MB). Marking the surfaces purgeable-empty drops the pages now.
        if std::env::var("MICA_NO_PURGE").is_err() {
            for img in &images {
                if img.class().name().to_str() == Ok("IOSurface") {
                    let surf = unsafe { &*(Retained::as_ptr(img) as *const IOSurfaceRef) };
                    unsafe {
                        surf.set_purgeable(
                            IOSurfacePurgeabilityState::PurgeableEmpty.0,
                            std::ptr::null_mut(),
                        )
                    };
                }
            }
        }
        drop(images);
        CATransaction::flush();
        println!(
            "watch: home released, footprint {before:.1} -> {:.1} MB",
            footprint_mb()
        );
    }
}

fn start_playback(
    master_path: &str,
    max_h: f64,
    buf: f64,
    audio: bool,
    with_layer: bool,
    mtm: MainThreadMarker,
) {
    let raw = std::fs::read_to_string(master_path).expect("read master");
    let mut cap = Cap::new(if max_h > 0.0 { max_h as u32 } else { u32::MAX });
    cap.audio_only = audio;
    let master = hls::filter(&raw, cap)
        .expect("no H.264 variants left after filtering")
        .text;
    if let Ok(out) = std::env::var("MICA_DUMP_MASTER") {
        std::fs::write(out, &master).expect("dump master"); // for running the Swift baseline on the same playlist
    }
    let loader = HlsLoader::new(master);
    unsafe {
        let url = NSURL::URLWithString(ns_string!("mica-hls://local/master.m3u8")).unwrap();
        let asset = AVURLAsset::URLAssetWithURL_options(&url, None);
        let queue = DispatchQueue::new("mica.hls.loader", None);
        asset
            .resourceLoader()
            .setDelegate_queue(Some(ProtocolObject::from_ref(&*loader)), Some(&queue));
        let item = AVPlayerItem::playerItemWithAsset(&asset, mtm);
        item.setPreferredForwardBufferDuration(buf);
        if max_h > 0.0 && !audio {
            item.setPreferredMaximumResolution(CGSize::new(max_h * 16.0 / 9.0, max_h));
        }
        let player = AVPlayer::playerWithPlayerItem(Some(&item), mtm);
        player.setMuted(true);
        player.setAllowsExternalPlayback(true);
        let layer = (with_layer && !audio).then(|| {
            let layer = AVPlayerLayer::playerLayerWithPlayer(Some(&player));
            STATE.with_borrow(|s| {
                let content = s.window.as_ref().unwrap().contentView().unwrap();
                layer.setFrame(content.bounds());
                content.layer().unwrap().addSublayer(&layer);
            });
            layer
        });
        // Fix for the refill deadlock (see `on_stall`): react to the stall notification.
        let stall_block = RcBlock::new(|_n: NonNull<NSNotification>| on_stall());
        let obs = NSNotificationCenter::defaultCenter().addObserverForName_object_queue_usingBlock(
            Some(AVPlayerItemPlaybackStalledNotification),
            Some(&item),
            Some(&NSOperationQueue::mainQueue()),
            &stall_block,
        );
        player.play();
        STATE.with_borrow_mut(|s| {
            s.pref_buffer = buf;
            s.stall_obs = Some(obs);
            s.player = Some(player);
            s.item = Some(item);
            s.layer = layer;
            s.loader = Some(loader);
            s.play_started = Some(s.t);
        });
    }
}

fn stop_playback() {
    if let Some(o) = STATE.with_borrow_mut(|s| s.stall_obs.take()) {
        unsafe { NSNotificationCenter::defaultCenter().removeObserver(o.as_ref()) };
    }
    let (player, item, layer, loader, keep) = STATE.with_borrow_mut(|s| {
        (
            s.player.take(),
            s.item.take(),
            s.layer.take(),
            s.loader.take(),
            std::mem::take(&mut s.keep),
        )
    });
    unsafe {
        if let Some(p) = &player {
            p.pause();
            for o in &keep {
                p.removeTimeObserver(o);
            }
            p.replaceCurrentItemWithPlayerItem(None);
        }
        if let Some(l) = &layer {
            l.setPlayer(None);
            l.removeFromSuperlayer();
        }
    }
    drop((player, item, layer, loader, keep));
    CATransaction::flush();
    println!(
        "stop: playback released, footprint {:.1} MB",
        footprint_mb()
    );
}

fn status_line(t: u32) {
    STATE.with_borrow(|s| {
        let (Some(p), Some(i)) = (&s.player, &s.item) else { return };
        unsafe {
            if let Some(e) = i.error() {
                println!("error: {}", e.localizedDescription());
                std::process::exit(1);
            }
            let ev = i.accessLog().and_then(|l| l.events().lastObject());
            let (ind, obs, stalls) = ev.map_or((0.0, 0.0, 0), |e| (e.indicatedBitrate(), e.observedBitrate(), e.numberOfStalls()));
            let sz = i.presentationSize();
            println!(
                "t={t} pos={:.1} size={}x{} indicated={:.0}k observed={:.0}k stalls={stalls} rate={} footprint={:.1}MB tcs={} wait={} buffered_ahead={:.1}",
                p.currentTime().seconds(), sz.width, sz.height, ind / 1000.0, obs / 1000.0, p.rate(), footprint_mb(),
                p.timeControlStatus().0,
                p.reasonForWaitingToPlay().map_or("-".to_string(), |r| r.to_string()),
                i.loadedTimeRanges().firstObject().map_or(0.0, |v| {
                    let r = v.CMTimeRangeValue();
                    r.start.seconds() + r.duration.seconds() - p.currentTime().seconds()
                })
            );
        }
    });
}

/// Measured: with a 3 s forward buffer AVPlayer often stops fetching after the first 3.17 s segment and
/// waits forever (timeControlStatus = waiting, reason "minimize stalls", position 3.0, 0.1 s buffered):
/// 1 of 22 measurement runs, then about 22 of 25 short runs an hour later; not seen with 5 s. A seek to the current
/// time does not help; playImmediatelyAtRate (or raising the buffer) does, so after 3 s stuck, do that.
/// MICA_DIAG: everything AVPlayer reports about loading, once a second.
fn diag_line(t: u32) {
    STATE.with_borrow(|s| unsafe {
        let (Some(p), Some(i)) = (&s.player, &s.item) else { return };
        let ranges: Vec<String> = i
            .loadedTimeRanges()
            .iter()
            .map(|v| {
                let r = v.CMTimeRangeValue();
                format!("{:.2}+{:.2}", r.start.seconds(), r.duration.seconds())
            })
            .collect();
        println!(
            "diag t={t} pos={:.2} tcs={} keepUp={} empty={} full={} ranges={ranges:?}",
            p.currentTime().seconds(),
            p.timeControlStatus().0,
            i.isPlaybackLikelyToKeepUp(),
            i.isPlaybackBufferEmpty(),
            i.isPlaybackBufferFull()
        );
        if let Some(log) = i.accessLog() {
            for e in log.events().iter() {
                println!(
                    "  access: uri={} requests={} bytes={} segdur={:.2} transfer={:.2} indicated={:.0}k",
                    e.URI().map_or(String::new(), |u| u.to_string().chars().rev().take(40).collect::<String>().chars().rev().collect()),
                    e.numberOfMediaRequests(),
                    e.numberOfBytesTransferred(),
                    e.segmentsDownloadedDuration(),
                    e.transferDuration(),
                    e.indicatedBitrate() / 1000.0
                );
            }
        }
        if let Some(log) = i.errorLog() {
            for e in log.events().iter() {
                println!(
                    "  error: status={} domain={} comment={}",
                    e.errorStatusCode(),
                    e.errorDomain(),
                    e.errorComment().map_or(String::new(), |c| c.to_string())
                );
            }
        }
    });
}

/// Root cause of the freeze at ~3.0 s (from CoreMedia's os_log): YouTube HLS is demuxed and the
/// audio rendition loads ahead of video. When the first video segment (3.09 s) arrives, the stream
/// player decides video "has enough" for a 3 s forward buffer and defers its "needs more" check to a
/// time computed from the *audio* level (6.55 - 3.0 = 3.55 s), after video runs dry at 3.09 s. That
/// check is scheduled on the playback timebase, which stops when playback stalls, so it never fires:
/// video is never refilled, and `isPlaybackBufferFull` stays true while `isPlaybackBufferEmpty` is true.
/// Re-running the buffer-level check un-sticks it (a rate change or a new
/// `preferredForwardBufferDuration`; a seek in place does not).
/// Fix: on the stall notification, if the buffer claims to be full while stalled (a network stall has
/// it not full), re-set `preferredForwardBufferDuration` (+1 s) to force the check, and restore the
/// preferred value once playback runs again.
fn on_stall() {
    STATE.with_borrow_mut(|s| unsafe {
        let Some(i) = &s.item else { return };
        let (full, empty) = (i.isPlaybackBufferFull(), i.isPlaybackBufferEmpty());
        println!("stall: bufferFull={full} bufferEmpty={empty} pos={:.2}", i.currentTime().seconds());
        if full && s.pref_buffer > 0.0 && std::env::var("MICA_NO_STALLFIX").is_err() {
            i.setPreferredForwardBufferDuration(s.pref_buffer + 1.0);
            s.nudged = true;
            println!("stall-fix: refill deadlock, forward buffer {} -> {}", s.pref_buffer, s.pref_buffer + 1.0);
        }
    });
}

/// After a stall-fix nudge, put the preferred forward buffer back once playback runs again.
fn restore_buffer() {
    STATE.with_borrow_mut(|s| unsafe {
        let (Some(p), Some(i)) = (&s.player, &s.item) else { return };
        if s.nudged && p.timeControlStatus() == AVPlayerTimeControlStatus::Playing {
            i.setPreferredForwardBufferDuration(s.pref_buffer);
            s.nudged = false;
            println!("stall-fix: playing again, forward buffer back to {}", s.pref_buffer);
        }
    });
}

fn stall_watchdog() {
    STATE.with_borrow_mut(|s| unsafe {
        let Some(p) = &s.player else { return };
        let pos = p.currentTime().seconds();
        let waiting =
            p.timeControlStatus() == AVPlayerTimeControlStatus::WaitingToPlayAtSpecifiedRate;
        s.stuck = if waiting && pos == s.stuck.0 {
            (pos, s.stuck.1 + 1)
        } else {
            (pos, 0)
        };
        if s.stuck.1 >= 3 {
            // Safety net only; should not fire now that on_stall handles the refill deadlock.
            println!("watchdog: FIRED, no progress for 3 s at {pos:.1}, playImmediatelyAtRate");
            p.playImmediatelyAtRate(1.0);
            s.stuck.1 = 0;
        }
    });
}

// ---------- spike 2 ----------

fn spike2_setup(mtm: MainThreadMarker) {
    // MICA_S2_SKIP=boundary,remote,airplay,pip leaves parts out (used to bisect the stall at 3 s).
    let skip =
        |part: &str| std::env::var("MICA_S2_SKIP").is_ok_and(|v| v.split(',').any(|p| p == part));
    STATE.with_borrow_mut(|s| unsafe {
        let player = s.player.clone().unwrap();
        if !skip("boundary") {
            // Boundary observer from a Rust block: at 5 s, "skip a sponsor segment" to 9 s.
            let p2 = player.clone();
            let block = RcBlock::new(move || {
                println!(
                    "boundary: fired at {:.2}s, seeking to 9.0",
                    p2.currentTime().seconds()
                );
                p2.seekToTime_toleranceBefore_toleranceAfter(
                    CMTime::with_seconds(9.0, 600),
                    CMTime::with_seconds(0.0, 1),
                    CMTime::with_seconds(0.0, 1),
                );
                STATE.with_borrow_mut(|s| s.boundary_hit = true);
            });
            let times = NSArray::from_retained_slice(&[NSValue::valueWithCMTime(
                CMTime::with_seconds(5.0, 600),
            )]);
            let obs = player.addBoundaryTimeObserverForTimes_queue_usingBlock(&times, None, &block);
            s.keep.push(obs);
        }
        if !skip("remote") {
            // Remote commands + Now Playing.
            let cc = MPRemoteCommandCenter::sharedCommandCenter();
            let mk = |name: &'static str| {
                RcBlock::new(move |_e: NonNull<MPRemoteCommandEvent>| {
                    println!("remote: {name}");
                    MPRemoteCommandHandlerStatus::Success
                })
            };
            s.keep
                .push(cc.playCommand().addTargetWithHandler(&mk("play")));
            s.keep
                .push(cc.pauseCommand().addTargetWithHandler(&mk("pause")));
            s.keep
                .push(cc.nextTrackCommand().addTargetWithHandler(&mk("next")));
            let keys = [
                MPMediaItemPropertyTitle,
                MPMediaItemPropertyArtist,
                MPMediaItemPropertyPlaybackDuration,
                MPNowPlayingInfoPropertyElapsedPlaybackTime,
            ];
            let title = NSString::from_str("Spike 2 test");
            let artist = NSString::from_str("Mica");
            let dur = NSNumber::new_f64(282.0);
            let el = NSNumber::new_f64(0.0);
            let vals: [&AnyObject; 4] =
                [title.as_ref(), artist.as_ref(), dur.as_ref(), el.as_ref()];
            let info = NSDictionary::from_slices(&keys, &vals);
            let npc = MPNowPlayingInfoCenter::defaultCenter();
            npc.setNowPlayingInfo(Some(&info));
            npc.setPlaybackState(MPNowPlayingPlaybackState::Playing);
            println!(
                "nowplaying: set, read back {} keys, state={:?}",
                npc.nowPlayingInfo().map_or(0, |d| d.count()),
                npc.playbackState()
            );
        }
        if !skip("airplay") {
            // AirPlay: route picker + detector, no casting.
            let content = s.window.as_ref().unwrap().contentView().unwrap();
            let picker = AVRoutePickerView::new(mtm);
            picker.setPlayer(Some(&player));
            content.addSubview(&picker);
            let det = AVRouteDetector::new();
            det.setRouteDetectionEnabled(true);
            s.detector = Some(det);
            println!(
                "airplay: AVRoutePickerView created, allowsExternalPlayback={}",
                player.allowsExternalPlayback()
            );
            s.keep.push(Retained::into_super(Retained::into_super(
                Retained::into_super(Retained::into_super(picker)),
            )));
        }
        if !skip("pip") {
            // PiP on our AVPlayerLayer.
            println!(
                "pip: isPictureInPictureSupported={}",
                AVPictureInPictureController::isPictureInPictureSupported()
            );
            if let Some(layer) = &s.layer {
                let pip = AVPictureInPictureController::initWithPlayerLayer(
                    AVPictureInPictureController::alloc(),
                    layer,
                );
                println!("pip: controller created={}", pip.is_some());
                let target: Retained<PipTarget> = msg_send![PipTarget::alloc(mtm), init];
                if let Some(pip) = &pip {
                    pip.setDelegate(Some(ProtocolObject::from_ref(&*target)));
                }
                s.pip = pip;
                s.pip_target = Some(target);
            }
        }
    });
}

fn spike2_tick(t: u32, mtm: MainThreadMarker) {
    let press = STATE.with_borrow_mut(|s| unsafe {
        let player = s.player.clone()?;
        let item = s.item.clone().unwrap();
        match t {
            8 => {
                println!(
                    "rates: status_ready={} canPlayFastForward={} canPlaySlowForward={} canPlayReverse={} canStepForward={}",
                    item.status() == AVPlayerItemStatus::ReadyToPlay, item.canPlayFastForward(), item.canPlaySlowForward(), item.canPlayReverse(), item.canStepForward()
                );
                println!("boundary: hit={} pos now {:.1}", s.boundary_hit, player.currentTime().seconds());
                s.pos_at_rate = player.currentTime().seconds();
                player.setRate(3.0);
                println!("rate: set 3.0, reads back {}", player.rate());
            }
            12 => {
                let pos = player.currentTime().seconds();
                println!("rate: after 4 s wall at 3.0: rate={} advanced {:.1}s", player.rate(), pos - s.pos_at_rate);
                player.setRate(1.0);
                println!("airplay: multipleRoutesDetected={} externalPlaybackActive={}", s.detector.as_ref().unwrap().multipleRoutesDetected(), player.isExternalPlaybackActive());
            }
            13 if std::env::var("MICA_PIP").is_ok() => {
                if let (Some(pip), Some(target)) = (&s.pip, &s.pip_target) {
                    println!("pip: possible={} (layer readyForDisplay={})", pip.isPictureInPicturePossible(), s.layer.as_ref().unwrap().isReadyForDisplay());
                    let button = NSButton::new(mtm);
                    button.setTarget(Some(target.as_ref()));
                    button.setAction(Some(objc2::sel!(togglePip:)));
                    return Some(button);
                }
            }
            15 => {
                if let Some(pip) = &s.pip {
                    println!("pip: active={} (stopping)", pip.isPictureInPictureActive());
                    pip.stopPictureInPicture();
                }
            }
            17 => {
                // Tap on a local file.
                let Ok(clip) = std::env::var("MICA_CLIP") else { return None };
                let asset = AVURLAsset::URLAssetWithURL_options(&NSURL::fileURLWithPath(&NSString::from_str(&clip)), None);
                #[allow(deprecated)]
                let tracks = asset.tracksWithMediaType(AVMediaTypeAudio.unwrap());
                let Some(track) = tracks.firstObject() else {
                    println!("tap: no audio track in {clip}");
                    return None;
                };
                let tap = make_gain_tap()?;
                let params = AVMutableAudioMixInputParameters::audioMixInputParametersWithTrack(Some(&track));
                params.setAudioTapProcessor(Some(&tap));
                let mix = AVMutableAudioMix::audioMix();
                mix.setInputParameters(&NSArray::from_retained_slice(&[Retained::into_super(params)]));
                let it = AVPlayerItem::playerItemWithAsset(&asset, mtm);
                it.setAudioMix(Some(&mix));
                let p = AVPlayer::playerWithPlayerItem(Some(&it), mtm);
                p.setVolume(0.0); // keep the user's speakers quiet; the tap runs before the volume stage (checked below)
                p.play();
                s.tap_player = Some(p);
                player.pause();
            }
            22 => {
                let pin = f32::from_bits(TAP_PEAK_IN.load(Relaxed));
                let pout = f32::from_bits(TAP_PEAK_OUT.load(Relaxed));
                println!("tap: process calls={} float={} peak in={pin:.3} out={pout:.3}", TAP_CALLS.load(Relaxed), TAP_FLOAT.load(Relaxed));
                std::process::exit(0);
            }
            _ => {}
        }
        None
    });
    // Simulated press outside the STATE borrow (the action reads STATE). performClick sends the
    // action through AppKit but is not a real user gesture.
    if let Some(button) = press {
        unsafe { button.performClick(None) };
    }
}

fn main() {
    let a: Vec<String> = std::env::args().collect();
    if a.len() < 5 {
        eprintln!(
            "usage: spike_player <master.m3u8|none> <seconds> <maxHeight|0> <bufferSeconds> [video|audio|idle|spike2]"
        );
        std::process::exit(2);
    }
    let (src, seconds, max_h, buf) = (
        a[1].clone(),
        a[2].parse::<u32>().unwrap(),
        a[3].parse::<f64>().unwrap(),
        a[4].parse::<f64>().unwrap(),
    );
    let mode = a.get(5).cloned().unwrap_or_else(|| "video".into());
    let stop_tail: Option<u32> = std::env::var("MICA_STOP_TAIL")
        .ok()
        .and_then(|v| v.parse().ok());
    let thumbs = std::env::var("MICA_THUMBS").ok().filter(|d| !d.is_empty());

    let mtm = MainThreadMarker::new().unwrap();
    // Setup runs before app.run(), where no autorelease pool exists: without this pool, autoreleased
    // objects (and the thumbnails they reference) leak and Home's memory is never returned.
    let (app, home_secs) = autoreleasepool(|_| {
        let app = NSApplication::sharedApplication(mtm);
        app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
        let frame = NSScreen::mainScreen(mtm).unwrap().frame();
        let win = unsafe {
            NSWindow::initWithContentRect_styleMask_backing_defer(
                NSWindow::alloc(mtm),
                frame,
                NSWindowStyleMask::Borderless,
                NSBackingStoreType::Buffered,
                false,
            )
        };
        unsafe { win.setReleasedWhenClosed(false) };
        win.setLevel(CGWindowLevelForKey(CGWindowLevelKey::DesktopWindowLevelKey) as isize - 1);
        win.setIgnoresMouseEvents(true);
        let content = NSView::initWithFrame(NSView::alloc(mtm), frame);
        content.setWantsLayer(true);
        win.setContentView(Some(&content));
        win.orderBack(None);
        STATE.with_borrow_mut(|s| s.window = Some(win));
        println!("launch: footprint {:.1} MB", footprint_mb());

        if let Some(dir) = &thumbs {
            build_home(&content, dir, mtm);
        }
        // Home stays up for 3 s before "entering Watch" (idle mode keeps it).
        let home_secs = if thumbs.is_some() && mode != "idle" {
            3
        } else {
            0
        };
        if home_secs == 0 && mode != "idle" {
            start_playback(&src, max_h, buf, mode == "audio", true, mtm);
            if mode == "spike2" {
                spike2_setup(mtm);
            }
        }
        (app, home_secs)
    });

    let block = RcBlock::new(move |_t: NonNull<NSTimer>| {
        autoreleasepool(|_| {
            let t = STATE.with_borrow_mut(|s| {
                s.t += 1;
                s.t
            });
            if mode == "idle" {
                if t.is_multiple_of(10) || t >= seconds {
                    println!("idle t={t} footprint={:.1}MB", footprint_mb());
                }
                if t >= seconds {
                    std::process::exit(0);
                }
                return;
            }
            if home_secs > 0 && t == home_secs {
                release_home();
                return;
            }
            // Core Animation frees released layer contents some time after its commit; watch for 3 s.
            if home_secs > 0 && t > home_secs && t < home_secs + 3 {
                println!(
                    "watch: {} s after release, footprint {:.1} MB",
                    t - home_secs,
                    footprint_mb()
                );
                return;
            }
            if home_secs > 0 && t == home_secs + 3 {
                println!(
                    "watch: 3 s after release, footprint {:.1} MB",
                    footprint_mb()
                );
                start_playback(&src, max_h, buf, mode == "audio", true, mtm);
                if mode == "spike2" {
                    spike2_setup(mtm);
                }
                return;
            }
            let Some(started) = STATE.with_borrow(|s| s.play_started) else {
                return;
            };
            let pt = t - started;
            if std::env::var("MICA_DIAG").is_ok() {
                diag_line(pt);
            }
            if std::env::var("MICA_NO_WATCHDOG").is_err() {
                stall_watchdog();
            }
            restore_buffer();
            if mode == "spike2" {
                if pt.is_multiple_of(4) {
                    status_line(pt);
                }
                spike2_tick(pt, mtm);
                return;
            }
            if let Some(stopped) = STATE.with_borrow(|s| s.stopped_at) {
                let since = t - stopped;
                if since.is_multiple_of(5) || since >= stop_tail.unwrap_or(0) {
                    println!("after-stop t+{since} footprint={:.1}MB", footprint_mb());
                }
                if since >= stop_tail.unwrap_or(0) {
                    std::process::exit(0);
                }
                return;
            }
            if pt.is_multiple_of(5) || pt >= seconds {
                status_line(pt);
            }
            if pt >= seconds {
                match stop_tail {
                    Some(_) => {
                        stop_playback();
                        STATE.with_borrow_mut(|s| s.stopped_at = Some(t));
                    }
                    None => std::process::exit(0),
                }
            }
        })
    });
    let _timer =
        unsafe { NSTimer::scheduledTimerWithTimeInterval_repeats_block(1.0, true, &block) };
    app.run();
}
