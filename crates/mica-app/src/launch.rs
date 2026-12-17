//! Launch animation. Quick, the default: the window stays dark until Home is ready, then one
//! band of light crosses it and uncovers Home. Cinematic: the Mica mark assembles, holds and
//! dissolves.
//!
//! Core Animation only: every animation is a transform or opacity animation on a layer, set up
//! once, so nothing is allocated per frame and no live blur is used.
use std::cell::RefCell;
use std::ffi::c_void;
use std::ptr::NonNull;
use std::rc::Rc;
use std::sync::mpsc::{Receiver, TryRecvError};

use crate::intro;
use crate::sink::SettingsSink;

pub const KEY_MODE: &str = "launch_animation";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Mode {
    Off,
    #[default]
    Quick,
    Cinematic,
}

impl Mode {
    pub fn parse(s: &str) -> Option<Mode> {
        match s {
            "off" => Some(Mode::Off),
            "quick" => Some(Mode::Quick),
            "cinematic" => Some(Mode::Cinematic),
            _ => None,
        }
    }

    /// Minimum time the mark stays on screen, in seconds.
    fn min_hold(self, reduce_motion: bool) -> f64 {
        match (self, reduce_motion) {
            (Mode::Off, _) => 0.0,
            (Mode::Cinematic, false) => 2.0,
            (Mode::Quick, false) => 0.0,
            _ => 0.6,
        }
    }
}

/// Test flags: `--launch-animation=quick|cinematic|off`, `--reduce-motion`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Flags {
    pub mode: Option<Mode>,
    pub reduce_motion: bool,
}

impl Flags {
    pub fn parse<S: AsRef<str>>(args: impl IntoIterator<Item = S>) -> Flags {
        let mut f = Flags::default();
        for a in args {
            let a = a.as_ref();
            if let Some(v) = a.strip_prefix("--launch-animation=") {
                f.mode = Mode::parse(v);
            } else if a == "--reduce-motion" {
                f.reduce_motion = true;
            }
        }
        f
    }
}

/// The mode to play on this launch. The first launch never plays it (the intro does); a test flag
/// overrides both the setting and that rule.
pub fn resolve_mode(settings: &dyn SettingsSink, flags: Flags) -> Mode {
    if let Some(m) = flags.mode {
        return m;
    }
    if intro::is_first_launch(settings) {
        return Mode::Off;
    }
    settings
        .get(KEY_MODE)
        .and_then(|v| Mode::parse(&v))
        .unwrap_or_default()
}

/// Decides when the dissolve starts. Times are seconds on any monotonic clock the caller injects.
#[derive(Debug)]
pub struct HoldGate {
    shown_at: f64,
    min_hold: f64,
    max_wait: f64,
    ready_at: Option<f64>,
}

impl HoldGate {
    pub fn new(shown_at: f64, min_hold: f64, max_wait: f64) -> Self {
        Self {
            shown_at,
            min_hold,
            max_wait,
            ready_at: None,
        }
    }

    pub fn mark_ready(&mut self, now: f64) {
        self.ready_at.get_or_insert(now);
    }

    /// True once Home is ready and the minimum hold has passed, or the safety deadline is hit so a
    /// missing `ready` can never keep the animation over the app.
    pub fn should_dissolve(&self, now: f64) -> bool {
        match self.ready_at {
            Some(r) => now >= r.max(self.shown_at + self.min_hold),
            None => now >= self.shown_at + self.max_wait,
        }
    }
}

#[cfg(target_os = "macos")]
pub use mac::{dismiss, reduce_motion_enabled, show};

#[cfg(target_os = "macos")]
mod mac {
    use super::*;
    use block2::RcBlock;
    use objc2::MainThreadMarker;
    use objc2::rc::Retained;
    use objc2::runtime::AnyObject;
    use objc2_app_kit::{NSAutoresizingMaskOptions, NSEvent, NSEventMask, NSView, NSWorkspace};
    use objc2_core_foundation::{CGPoint, CGRect, CGSize};
    use objc2_core_graphics::CGColor;
    use objc2_foundation::{NSArray, NSNumber, NSString, NSTimer};
    use objc2_quartz_core::{
        CABasicAnimation, CACurrentMediaTime, CAGradientLayer, CALayer, CAMediaTiming,
        CAMediaTimingFunction, CATransform3D, kCAFillModeBackwards, kCAFillModeForwards,
        kCAGradientLayerRadial, kCAMediaTimingFunctionEaseOut,
    };

    /// The stone ground and the Mica mark colours (DESIGN.md tokens, design/icons/mica-mark.svg).
    const BG: (f64, f64, f64) = (0x0B as f64 / 255., 0x0B as f64 / 255., 0x0B as f64 / 255.);
    const SHEET: (f64, f64, f64) = (0xE9 as f64 / 255., 0xEC as f64 / 255., 0xEE as f64 / 255.);
    const AMBER: (f64, f64, f64) = (0xE8 as f64 / 255., 0xA3 as f64 / 255., 0x3D as f64 / 255.);
    /// The mark is drawn in the SVG's 1024-unit space; this is its visible diameter in those units.
    const MARK_EXTENT: f64 = 700.0;
    const SWEEP_SECS: f64 = 0.65;
    /// The mark's on-screen diameter in points.
    const MARK_POINTS: f64 = 170.0;
    /// Seconds after which the overlay dissolves even if Home never signals ready.
    const SAFETY_DEADLINE: f64 = 6.0;

    thread_local! {
        static LIVE: std::cell::RefCell<Option<Rc<RefCell<State>>>> = const { std::cell::RefCell::new(None) };
    }

    /// End the animation now, with a cut: a page the person opened before it finished must
    /// not appear under it.
    pub fn dismiss() {
        let Some(state) = LIVE.with(|l| l.borrow_mut().take()) else {
            return;
        };
        if let Some(m) = state.borrow_mut().monitor.take() {
            unsafe { NSEvent::removeMonitor(&m) };
        }
        state.borrow_mut().dissolving = true;
        teardown(&state);
    }

    pub fn reduce_motion_enabled() -> bool {
        NSWorkspace::sharedWorkspace().accessibilityDisplayShouldReduceMotion()
    }

    fn cg(c: (f64, f64, f64), a: f64) -> objc2_core_foundation::CFRetained<CGColor> {
        CGColor::new_srgb(c.0, c.1, c.2, a)
    }

    fn num(v: f64) -> Retained<NSNumber> {
        NSNumber::new_f64(v)
    }

    struct State {
        overlay: Option<Retained<NSView>>,
        timer: Option<Retained<NSTimer>>,
        monitor: Option<Retained<AnyObject>>,
        gate: HoldGate,
        ready: Receiver<()>,
        dissolving: bool,
        sweep: bool,
        dissolve_secs: f64,
        chime: Option<chime::Chime>,
    }

    /// Put the overlay over `content` and start the animation. Returns false (nothing shown) when `mode` is Off or the overlay cannot be built.
    /// `ready` signals that Home content is ready (a closed sender also counts as ready).
    pub fn show(
        mtm: MainThreadMarker,
        content: &NSView,
        mode: Mode,
        reduce_motion: bool,
        ready: Receiver<()>,
    ) -> bool {
        if mode == Mode::Off {
            return false;
        }
        let cinematic = mode == Mode::Cinematic && !reduce_motion;
        let now = CACurrentMediaTime();
        let mark = cinematic || reduce_motion;
        let Some(overlay) = build_overlay(mtm, content, mark, cinematic, reduce_motion) else {
            eprintln!("mica: launch animation: the overlay has no backing layer; skipped");
            return false;
        };
        // Make the layers visible now rather than at the end of the run loop turn.
        objc2_quartz_core::CATransaction::flush();

        let state = Rc::new(RefCell::new(State {
            overlay: Some(overlay),
            timer: None,
            monitor: None,
            gate: HoldGate::new(now, mode.min_hold(reduce_motion), SAFETY_DEADLINE),
            ready,
            dissolving: false,
            sweep: mode == Mode::Quick && !reduce_motion,
            dissolve_secs: if cinematic { 0.5 } else { 0.3 },
            chime: if cinematic && !chime::system_muted() {
                chime::play()
            } else {
                None
            },
        }));

        LIVE.with(|l| *l.borrow_mut() = Some(state.clone()));
        let owner = state.clone();
        let timer = unsafe {
            NSTimer::scheduledTimerWithTimeInterval_repeats_block(
                0.03,
                true,
                &RcBlock::new(move |_t: NonNull<NSTimer>| {
                    tick(&owner);
                }),
            )
        };
        state.borrow_mut().timer = Some(timer);

        if cinematic {
            let owner = state.clone();
            let mask =
                NSEventMask::KeyDown | NSEventMask::LeftMouseDown | NSEventMask::RightMouseDown;
            let block = RcBlock::new(move |ev: NonNull<NSEvent>| -> *mut NSEvent {
                if owner.borrow().dissolving {
                    return ev.as_ptr();
                }
                begin_dissolve(&owner);
                std::ptr::null_mut()
            });
            let monitor =
                unsafe { NSEvent::addLocalMonitorForEventsMatchingMask_handler(mask, &block) };
            state.borrow_mut().monitor = monitor;
        }
        true
    }

    fn tick(state: &Rc<RefCell<State>>) {
        let now = CACurrentMediaTime();
        let go = {
            let mut s = state.borrow_mut();
            if s.dissolving {
                return;
            }
            match s.ready.try_recv() {
                Ok(()) | Err(TryRecvError::Disconnected) => s.gate.mark_ready(now),
                Err(TryRecvError::Empty) => {}
            }
            s.gate.should_dissolve(now)
        };
        if go {
            begin_dissolve(state);
        }
    }

    fn begin_dissolve(state: &Rc<RefCell<State>>) {
        let (secs, layer, light) = {
            let mut s = state.borrow_mut();
            s.dissolving = true;
            if let Some(m) = s.monitor.take() {
                unsafe { NSEvent::removeMonitor(&m) };
            }
            let secs = if s.sweep { SWEEP_SECS } else { s.dissolve_secs };
            (secs, s.overlay.as_ref().and_then(|o| o.layer()), s.sweep)
        };
        if let Some(layer) = layer.as_ref().filter(|_| light) {
            sweep(layer);
        } else if let Some(layer) = layer {
            layer.setOpacity(0.0);
            let a = animation("opacity", 1.0, 0.0, secs, 0.0);
            a.setFillMode(unsafe { kCAFillModeForwards });
            layer.addAnimation_forKey(&a, Some(&NSString::from_str("dissolve")));
        }
        let owner = state.clone();
        let finish = RcBlock::new(move |_t: NonNull<NSTimer>| {
            teardown(&owner);
        });
        // Fires just after the fade ends so the layer never disappears mid-animation.
        unsafe {
            NSTimer::scheduledTimerWithTimeInterval_repeats_block(secs + 0.05, false, &finish)
        };
    }

    /// Uncover the window from left to right behind one band of light.
    fn sweep(layer: &CALayer) {
        let size = layer.bounds().size;
        let edge = size.width * 0.4;
        let gradient = |width: f64, stops: &[(f64, f64)], white: f64| {
            let g = CAGradientLayer::new();
            g.setFrame(CGRect::new(
                CGPoint::new(-edge, 0.0),
                CGSize::new(width, size.height),
            ));
            let colours: Vec<Retained<AnyObject>> = stops
                .iter()
                .map(|(_, a)| {
                    let c = cg((white, white, white), *a);
                    // SAFETY: CGColor is toll-free usable as an object in a layer's colours.
                    unsafe { Retained::retain(std::ptr::from_ref::<CGColor>(&c).cast_mut().cast()) }
                        .expect("a colour is never null")
                })
                .collect();
            let at: Vec<_> = stops.iter().map(|(l, _)| num(*l)).collect();
            unsafe { g.setColors(Some(&NSArray::from_retained_slice(&colours))) };
            g.setLocations(Some(&NSArray::from_retained_slice(&at)));
            g.setStartPoint(CGPoint::new(0.0, 0.5));
            g.setEndPoint(CGPoint::new(1.0, 0.5));
            g
        };
        // The cover is clear behind the light and solid ahead of it.
        let mask = gradient(
            size.width + edge,
            &[(0.0, 0.0), (edge / (size.width + edge), 1.0), (1.0, 1.0)],
            0.0,
        );
        let band = gradient(edge, &[(0.0, 0.0), (0.55, 0.55), (1.0, 0.0)], 1.0);
        layer.setOpaque(false);
        layer.addSublayer(&band);
        unsafe { layer.setMask(Some(&mask)) };
        for l in [&mask, &band] {
            let from = l.position().x;
            let a = animation(
                "position.x",
                from,
                from + size.width + edge,
                SWEEP_SECS,
                0.0,
            );
            a.setFillMode(unsafe { kCAFillModeForwards });
            a.setRemovedOnCompletion(false);
            l.addAnimation_forKey(&a, Some(&NSString::from_str("sweep")));
        }
    }

    /// Drop every object the animation created so nothing stays resident.
    fn teardown(state: &Rc<RefCell<State>>) {
        let mut s = state.borrow_mut();
        if let Some(t) = s.timer.take() {
            t.invalidate();
        }
        if let Some(o) = s.overlay.take() {
            o.removeFromSuperview();
        }
        s.chime = None;
    }

    fn animation(
        key_path: &str,
        from: f64,
        to: f64,
        duration: f64,
        delay: f64,
    ) -> Retained<CABasicAnimation> {
        let a = CABasicAnimation::animationWithKeyPath(Some(&NSString::from_str(key_path)));
        unsafe {
            a.setFromValue(Some(&num(from)));
            a.setToValue(Some(&num(to)));
            a.setTimingFunction(Some(&CAMediaTimingFunction::functionWithName(
                kCAMediaTimingFunctionEaseOut,
            )));
        }
        a.setDuration(duration);
        if delay > 0.0 {
            a.setBeginTime(CACurrentMediaTime() + delay);
            a.setFillMode(unsafe { kCAFillModeBackwards });
        }
        a
    }

    fn build_overlay(
        mtm: MainThreadMarker,
        content: &NSView,
        mark: bool,
        cinematic: bool,
        reduce_motion: bool,
    ) -> Option<Retained<NSView>> {
        let bounds = content.bounds();
        let overlay = NSView::initWithFrame(mtm.alloc(), bounds);
        overlay.setWantsLayer(true);
        overlay.setAutoresizingMask(
            NSAutoresizingMaskOptions::ViewWidthSizable
                | NSAutoresizingMaskOptions::ViewHeightSizable,
        );
        let root = overlay.layer()?;
        root.setBackgroundColor(Some(&cg(BG, 1.0)));
        // Opaque so the window's real content is not composited under it.
        root.setOpaque(true);
        if !mark {
            content.addSubview(&overlay);
            return Some(overlay);
        }

        // A fixed-size holder with auto margins stays centred through resizes.
        let side = MARK_POINTS * 1.4;
        let holder = NSView::initWithFrame(
            mtm.alloc(),
            CGRect::new(
                CGPoint::new(
                    (bounds.size.width - side) / 2.0,
                    (bounds.size.height - side) / 2.0,
                ),
                CGSize::new(side, side),
            ),
        );
        holder.setWantsLayer(true);
        holder.setAutoresizingMask(
            NSAutoresizingMaskOptions::ViewMinXMargin
                | NSAutoresizingMaskOptions::ViewMaxXMargin
                | NSAutoresizingMaskOptions::ViewMinYMargin
                | NSAutoresizingMaskOptions::ViewMaxYMargin,
        );
        overlay.addSubview(&holder);
        let holder_layer = holder.layer()?;
        add_mark(&holder_layer, side, cinematic, reduce_motion);

        content.addSubview(&overlay);
        Some(overlay)
    }

    /// Six rounded petals around an amber core, geometry from design/icons/mica-mark.svg.
    fn add_mark(host: &CALayer, side: f64, cinematic: bool, still: bool) {
        let scale = MARK_POINTS / MARK_EXTENT;
        let mark = CALayer::new();
        mark.setBounds(CGRect::new(CGPoint::ZERO, CGSize::new(1024.0, 1024.0)));
        mark.setPosition(CGPoint::new(side / 2.0, side / 2.0));
        mark.setGeometryFlipped(true);
        mark.setTransform(CATransform3D::new_scale(scale, scale, 1.0));

        let group = CALayer::new();
        group.setBounds(CGRect::new(CGPoint::ZERO, CGSize::new(1024.0, 1024.0)));
        group.setPosition(CGPoint::new(512.0, 512.0));
        mark.addSublayer(&group);

        // Time stretch: cinematic plays the same choreography 2.2 times slower.
        let t = if cinematic { 2.2 } else { 1.0 };
        for k in 0..6 {
            let theta = f64::from(k) * std::f64::consts::FRAC_PI_3;
            let petal = CALayer::new();
            petal.setBounds(CGRect::new(CGPoint::ZERO, CGSize::new(300.0, 150.0)));
            // Rotation pivot is the mark centre: (20%, 166.67%) of the petal, as in the SVG.
            petal.setAnchorPoint(CGPoint::new(0.2, 5.0 / 3.0));
            petal.setPosition(CGPoint::new(512.0, 512.0));
            petal.setCornerRadius(36.0);
            petal.setBackgroundColor(Some(&cg(SHEET, 0.2)));
            petal.setBorderWidth(5.0);
            petal.setBorderColor(Some(&cg(SHEET, 0.55)));
            petal.setTransform(CATransform3D::new_rotation(theta, 0.0, 0.0, 1.0));
            group.addSublayer(&petal);
            if !still {
                let delay = f64::from(k) * 0.05 * t;
                petal.addAnimation_forKey(
                    &animation("transform.rotation.z", theta + 1.2, theta, 0.5 * t, delay),
                    Some(&NSString::from_str("assemble")),
                );
                petal.addAnimation_forKey(
                    &animation("opacity", 0.0, 1.0, 0.35 * t, delay),
                    Some(&NSString::from_str("appear")),
                );
            }
        }

        let core = CAGradientLayer::new();
        core.setBounds(CGRect::new(CGPoint::ZERO, CGSize::new(340.0, 340.0)));
        core.setPosition(CGPoint::new(512.0, 512.0));
        core.setType(unsafe { kCAGradientLayerRadial });
        core.setStartPoint(CGPoint::new(0.5, 0.5));
        core.setEndPoint(CGPoint::new(1.0, 1.0));
        let white = CGColor::new_srgb(1.0, 1.0, 1.0, 0.95);
        let amber = cg(AMBER, 0.9);
        let clear = cg(AMBER, 0.0);
        let as_obj = |c: &CGColor| unsafe { &*(c as *const CGColor as *const AnyObject) };
        let colors = NSArray::from_slice(&[as_obj(&white), as_obj(&amber), as_obj(&clear)]);
        unsafe { core.setColors(Some(&colors)) };
        let locs = NSArray::from_retained_slice(&[num(0.0), num(0.38), num(1.0)]);
        core.setLocations(Some(&locs));
        group.addSublayer(&core);

        if !still {
            let delay = 0.15 * t;
            core.addAnimation_forKey(
                &animation("opacity", 0.0, 1.0, 0.4 * t, delay),
                Some(&NSString::from_str("appear")),
            );
            core.addAnimation_forKey(
                &animation("transform.scale", 0.3, 1.0, 0.45 * t, delay),
                Some(&NSString::from_str("grow")),
            );
            group.addAnimation_forKey(
                &animation("transform.scale", 0.88, 1.0, 0.6 * t, 0.0),
                Some(&NSString::from_str("settle")),
            );
            if cinematic {
                // A slow turn of one petal step keeps the six-fold mark looking continuous.
                let spin = animation(
                    "transform.rotation.z",
                    0.0,
                    std::f64::consts::FRAC_PI_3,
                    2.0,
                    0.0,
                );
                group.addAnimation_forKey(&spin, Some(&NSString::from_str("spin")));
            }
        }
        host.addSublayer(&mark);
    }

    mod chime {
        use super::*;
        use objc2::AnyThread;
        use objc2_avf_audio::{AVAudioEngine, AVAudioFormat, AVAudioPCMBuffer, AVAudioPlayerNode};
        use objc2_core_audio::{
            AudioObjectGetPropertyData, AudioObjectPropertyAddress, kAudioDevicePropertyMute,
            kAudioDevicePropertyVolumeScalar, kAudioHardwarePropertyDefaultOutputDevice,
            kAudioObjectPropertyElementMain, kAudioObjectPropertyScopeGlobal,
            kAudioObjectPropertyScopeOutput, kAudioObjectSystemObject,
        };

        const RATE: f64 = 44_100.0;

        /// Owns the engine for the life of the sound; dropping it stops and releases everything.
        pub struct Chime {
            engine: Retained<AVAudioEngine>,
            _player: Retained<AVAudioPlayerNode>,
        }

        impl Drop for Chime {
            fn drop(&mut self) {
                unsafe { self.engine.stop() };
            }
        }

        fn get<T: Default + Copy>(obj: u32, selector: u32, scope: u32) -> Option<T> {
            let addr = AudioObjectPropertyAddress {
                mSelector: selector,
                mScope: scope,
                mElement: kAudioObjectPropertyElementMain,
            };
            let mut out = T::default();
            let mut size = std::mem::size_of::<T>() as u32;
            let status = unsafe {
                AudioObjectGetPropertyData(
                    obj,
                    NonNull::from(&addr),
                    0,
                    std::ptr::null(),
                    NonNull::from(&mut size),
                    NonNull::new(&mut out as *mut T as *mut c_void)?,
                )
            };
            (status == 0).then_some(out)
        }

        /// True when the default output is muted or at zero volume. Unknown counts as not muted.
        pub fn system_muted() -> bool {
            let sys = kAudioObjectSystemObject as u32;
            let Some(dev) = get::<u32>(
                sys,
                kAudioHardwarePropertyDefaultOutputDevice,
                kAudioObjectPropertyScopeGlobal,
            ) else {
                return true; // no output device: nothing to play to
            };
            let muted = get::<u32>(
                dev,
                kAudioDevicePropertyMute,
                kAudioObjectPropertyScopeOutput,
            )
            .is_some_and(|m| m != 0);
            let silent = get::<f32>(
                dev,
                kAudioDevicePropertyVolumeScalar,
                kAudioObjectPropertyScopeOutput,
            )
            .is_some_and(|v| v <= 0.0);
            muted || silent
        }

        /// Four soft low notes (E flat major seventh, two octaves below the old chime, owner
        /// 2026-12-09: "too high pitched, I want subtle"), synthesised once.
        fn synth() -> Vec<f32> {
            let secs = 2.4;
            let mut out = vec![0f32; (RATE * secs) as usize];
            for (i, hz) in [311.1, 392.0, 466.2, 587.3].into_iter().enumerate() {
                let start = (i as f64 * 0.2 * RATE) as usize;
                for (n, o) in out.iter_mut().enumerate().skip(start) {
                    let t = (n - start) as f64 / RATE;
                    let env = (-t * 2.2).exp() * (t / 0.04).min(1.0);
                    let s = (std::f64::consts::TAU * hz * t).sin()
                        + 0.06 * (std::f64::consts::TAU * hz * 2.0 * t).sin();
                    *o += (0.04 * env * s) as f32;
                }
            }
            out
        }

        pub fn play() -> Option<Chime> {
            unsafe {
                let samples = synth();
                let format = AVAudioFormat::initStandardFormatWithSampleRate_channels(
                    AVAudioFormat::alloc(),
                    RATE,
                    1,
                )?;
                let buffer = AVAudioPCMBuffer::initWithPCMFormat_frameCapacity(
                    AVAudioPCMBuffer::alloc(),
                    &format,
                    samples.len() as u32,
                )?;
                buffer.setFrameLength(samples.len() as u32);
                let channel = (*buffer.floatChannelData()).as_ptr();
                std::ptr::copy_nonoverlapping(samples.as_ptr(), channel, samples.len());

                let engine = AVAudioEngine::new();
                let player = AVAudioPlayerNode::new();
                engine.attachNode(&player);
                engine.connect_to_format(&player, &engine.mainMixerNode(), Some(&format));
                engine.startAndReturnError().ok()?;
                player.scheduleBuffer_completionHandler(&buffer, std::ptr::null_mut());
                player.play();
                Some(Chime {
                    engine,
                    _player: player,
                })
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sink::MemorySettings;

    #[test]
    fn parses_modes() {
        assert_eq!(Mode::parse("off"), Some(Mode::Off));
        assert_eq!(Mode::parse("cinematic"), Some(Mode::Cinematic));
        assert_eq!(Mode::parse("Quick"), None);
        assert_eq!(Mode::default(), Mode::Quick);
    }

    #[test]
    fn parses_flags() {
        let f = Flags::parse(["mica", "--launch-animation=cinematic", "--reduce-motion"]);
        assert_eq!(
            f,
            Flags {
                mode: Some(Mode::Cinematic),
                reduce_motion: true
            }
        );
        assert_eq!(Flags::parse(["--launch-animation=bogus"]).mode, None);
    }

    #[test]
    fn first_launch_never_plays() {
        let s = MemorySettings::default();
        assert_eq!(resolve_mode(&s, Flags::default()), Mode::Off);
        s.set(intro::KEY_INTRO_DONE, "true");
        assert_eq!(resolve_mode(&s, Flags::default()), Mode::Quick);
        s.set(KEY_MODE, "cinematic");
        assert_eq!(resolve_mode(&s, Flags::default()), Mode::Cinematic);
        s.set(KEY_MODE, "garbage");
        assert_eq!(resolve_mode(&s, Flags::default()), Mode::Quick);
        let forced = Flags {
            mode: Some(Mode::Off),
            reduce_motion: false,
        };
        assert_eq!(resolve_mode(&s, forced), Mode::Off);
    }

    #[test]
    fn hold_waits_for_the_minimum_after_an_early_ready() {
        let mut g = HoldGate::new(10.0, 0.6, 6.0);
        g.mark_ready(10.1);
        assert!(!g.should_dissolve(10.5));
        assert!(g.should_dissolve(10.6));
    }

    #[test]
    fn late_ready_dissolves_at_once() {
        let mut g = HoldGate::new(10.0, 0.6, 6.0);
        assert!(!g.should_dissolve(11.0));
        g.mark_ready(11.0);
        assert!(g.should_dissolve(11.0));
    }

    #[test]
    fn first_ready_wins_and_deadline_ends_a_missing_ready() {
        let mut g = HoldGate::new(0.0, 0.6, 6.0);
        g.mark_ready(1.0);
        g.mark_ready(5.0);
        assert!(g.should_dissolve(1.0));
        let g = HoldGate::new(0.0, 0.6, 6.0);
        assert!(!g.should_dissolve(5.9));
        assert!(g.should_dissolve(6.0));
    }

    #[test]
    fn hold_times_per_mode() {
        assert_eq!(Mode::Quick.min_hold(false), 0.0);
        assert_eq!(Mode::Cinematic.min_hold(false), 2.0);
        assert_eq!(Mode::Cinematic.min_hold(true), 0.6);
    }
}
