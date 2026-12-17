//! Cinema's own sound: the film's separate AAC rendition is fetched a few seconds ahead,
//! decoded, run through the cinema effect and played by an `AVSampleBufferAudioRenderer`
//! on a synchronizer that follows AVPlayer's item timebase, while AVPlayer's own sound is
//! faded out. Anything wrong ends in the ordinary sound, with one log line.
//!
//! Nothing here exists until `Soundtrack::start`; dropping it stops the thread and frees
//! the queue, the renderer and the timer.

// objc2-core-media 0.3 marks its plain C functions deprecated for the same calls as methods.
#![allow(deprecated)]

use std::cell::RefCell;
use std::collections::VecDeque;
use std::ffi::c_void;
use std::ptr::{NonNull, null_mut};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use block2::RcBlock;
use mica_media::adts;
use mica_media::cinema_sound::{CinemaSound, Output, trim_for};
use mica_media::resample::Resampler;
use mica_yt::hls;
use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2_av_foundation::{
    AVAudioTimePitchAlgorithmSpectral, AVPlayer, AVPlayerItem, AVQueuedSampleBufferRendering,
    AVSampleBufferAudioRenderer, AVSampleBufferRenderSynchronizer,
};
use objc2_core_audio_types::{AudioStreamBasicDescription, AudioStreamPacketDescription};
use objc2_core_foundation::{CFRetained, kCFAllocatorDefault};
use objc2_core_media::{
    CMAudioFormatDescriptionCreate, CMAudioSampleBufferCreateReadyWithPacketDescriptions,
    CMBlockBuffer, CMBlockBufferCreateWithMemoryBlock, CMClock, CMFormatDescription,
    CMSampleBuffer, CMSyncGetRelativeRateAndAnchorTime, CMTime, CMTimebase,
};
use objc2_foundation::{NSRunLoop, NSRunLoopCommonModes, NSTimer, ns_string};

const RATE: u32 = 48_000;
/// A new segment is fetched when less than this is queued: with segments of 4 to 7 s,
/// about 6 s are ready on average.
const AHEAD: f64 = 2.5;
/// Frames per sample buffer given to the renderer.
const CHUNK: usize = 4096;
/// A larger gap than this between the clocks is corrected (seconds).
const TOLERANCE: f64 = 0.025;
/// A jump of this size is a seek: what is queued is thrown away.
const SEEK: f64 = 0.4;
/// Ready before ours takes over (seconds of sound).
const READY: f64 = 1.0;
/// Length of the crossfade (seconds).
const FADE: f64 = 0.25;
const SEGMENT_CAP: usize = adts::MAX_SEGMENT;

struct Chunk {
    epoch: u64,
    /// Presentation time in 1/48000 s.
    pts: i64,
    pcm: Vec<f32>,
}

#[derive(Default)]
struct Queue {
    epoch: u64,
    /// Where the picture is (film seconds), for the "keep 6 s ahead" rule.
    pos: f64,
    /// Where the worker must start for `epoch`.
    want: f64,
    stop: bool,
    /// The effect's setting for sessions that start from now on.
    output: Option<Output>,
    chunks: VecDeque<Chunk>,
    /// Film time at the end of the last chunk made for `epoch`.
    made_to: f64,
    failed: Option<String>,
}

struct Shared {
    q: Mutex<Queue>,
    cv: Condvar,
}

impl Shared {
    fn lock(&self) -> std::sync::MutexGuard<'_, Queue> {
        self.q
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

/// What the worker needs to know.
struct Job {
    playlist: String,
    trim_db: f32,
}

/// Seconds at which each segment should start (from the playlist's durations).
fn starts(segs: &[hls::MediaSegment]) -> Vec<f64> {
    let mut t = 0.0;
    segs.iter()
        .map(|s| {
            let a = t;
            t += s.secs;
            a
        })
        .collect()
}

fn index_for(starts: &[f64], t: f64) -> usize {
    starts.partition_point(|s| *s <= t).saturating_sub(1)
}

async fn fetch(url: &str) -> Result<Vec<u8>, String> {
    let yt = crate::yt().ok_or("no client")?;
    yt.fetch_segment(url, SEGMENT_CAP)
        .await
        .map_err(|e| crate::data::err_kind(&e).to_string())
}

fn mono_to_stereo(v: &mut Vec<f32>) {
    let mut o = Vec::with_capacity(v.len() * 2);
    for s in v.iter() {
        o.extend_from_slice(&[*s, *s]);
    }
    *v = o;
}

fn work(shared: &Shared, job: &Job) -> Result<(), String> {
    let handle = crate::runtime().handle().clone();
    let text = handle.block_on(async {
        let yt = crate::yt().ok_or("no client".to_string())?;
        yt.fetch_master(&job.playlist)
            .await
            .map_err(|e| crate::data::err_kind(&e).to_string())
    })?;
    let segs = hls::media_segments(&text).map_err(|e| e.to_string())?;
    let begin = starts(&segs);
    loop {
        let (epoch, want, output) = {
            let q = shared.lock();
            if q.stop {
                return Ok(());
            }
            (q.epoch, q.want, q.output)
        };
        let mut effect = output.map(|o| CinemaSound::new(o, job.trim_db));
        // One session: from the segment before the wanted one (it warms the decoder).
        let first = index_for(&begin, want);
        let mut i = first.saturating_sub(1);
        let mut dec: Option<mica_media::aac::AacDecoder> = None;
        let mut rs: Option<Resampler> = None;
        let mut expected: Option<f64> = None;
        // Output index (48 kHz) of the next sample, and the first one to keep.
        let mut next_idx: i64 = 0;
        let mut keep_from: i64 = i64::MIN;
        loop {
            {
                let mut q = shared.lock();
                loop {
                    if q.stop {
                        return Ok(());
                    }
                    if q.epoch != epoch {
                        break;
                    }
                    if q.made_to - q.pos < AHEAD && q.chunks.len() < 400 {
                        break;
                    }
                    q = shared
                        .cv
                        .wait_timeout(q, Duration::from_millis(200))
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .0;
                }
                if q.epoch != epoch {
                    break;
                }
            }
            let Some(seg_info) = segs.get(i) else {
                // The end of the film: wait for a seek or stop.
                let mut q = shared.lock();
                while q.epoch == epoch && !q.stop {
                    q = shared
                        .cv
                        .wait_timeout(q, Duration::from_millis(200))
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .0;
                }
                if q.stop {
                    return Ok(());
                }
                break;
            };
            let bytes = handle.block_on(fetch(&seg_info.uri))?;
            let seg = adts::parse(&bytes).map_err(|e| e.to_string())?;
            let ts = seg.start_secs();
            if i == first && (ts > want + 0.05 && first > 0) {
                // The playlist's durations ran ahead of the real times: start earlier.
                i = first - 1;
                continue;
            }
            let broke = expected.is_some_and(|e| (e - ts).abs() > 0.03);
            if dec.is_none() || broke || dec.as_ref().is_some_and(|d| d.rate() != seg.rate) {
                dec = Some(mica_media::aac::AacDecoder::new(&seg).map_err(|e| e.to_string())?);
                let grid = (ts * f64::from(RATE)).ceil();
                next_idx = grid as i64;
                if keep_from == i64::MIN {
                    keep_from =
                        (begin_ts(&segs, first, ts, i, &begin) * f64::from(RATE)).ceil() as i64;
                }
                rs = (seg.rate != RATE).then(|| {
                    let off = (grid / f64::from(RATE) - ts) * f64::from(seg.rate);
                    Resampler::new(seg.rate, RATE, 2, off)
                });
            }
            let mut pcm = Vec::with_capacity(seg.frames.len() * 1024 * usize::from(seg.channels));
            dec.as_mut()
                .ok_or("no decoder")?
                .decode(&bytes, &seg, &mut pcm)
                .map_err(|e| e.to_string())?;
            if seg.channels == 1 {
                mono_to_stereo(&mut pcm);
            }
            expected = Some(ts + seg.secs());
            let mut out = match rs.as_mut() {
                Some(r) => {
                    let mut o = Vec::with_capacity(pcm.len() * 11 / 10);
                    r.push(&pcm, &mut o);
                    o
                }
                None => pcm,
            };
            let delay = effect.as_ref().map_or(0, |e| e.delay() as i64);
            if let Some(e) = effect.as_mut() {
                e.process(&mut out);
            }
            // Sample n of the output is the effect's answer to input n - delay.
            let mut chunks = Vec::new();
            let frames = out.len() / 2;
            let mut f = 0;
            while f < frames {
                let n = CHUNK.min(frames - f);
                let idx = next_idx + f as i64 - delay;
                let skip = (keep_from - idx).clamp(0, n as i64) as usize;
                if skip < n {
                    chunks.push(Chunk {
                        epoch,
                        pts: idx + skip as i64,
                        pcm: out[(f + skip) * 2..(f + n) * 2].to_vec(),
                    });
                }
                f += n;
            }
            next_idx += frames as i64;
            let mut q = shared.lock();
            if q.epoch != epoch {
                break;
            }
            q.made_to = (next_idx - delay) as f64 / f64::from(RATE);
            q.chunks.extend(chunks);
            i += 1;
        }
    }
}

/// Film time from which output is kept: the start of the wanted segment.
fn begin_ts(
    _segs: &[hls::MediaSegment],
    first: usize,
    ts_here: f64,
    i: usize,
    begin: &[f64],
) -> f64 {
    if i == first {
        ts_here
    } else {
        begin.get(first).copied().unwrap_or(ts_here)
    }
}

fn spawn(shared: Arc<Shared>, job: Job) -> Option<std::thread::JoinHandle<()>> {
    std::thread::Builder::new()
        .name("mica-soundtrack".into())
        .stack_size(512 * 1024)
        .spawn(move || {
            if let Err(e) = work(&shared, &job) {
                shared.lock().failed = Some(e);
            }
        })
        .ok()
}

/// Speakers or headphones, from the default output device: built-in follows its data
/// source, Bluetooth counts as headphones unless its name says speaker, AirPlay and
/// screens are speakers, anything else is speakers unless its name says headphones.
fn output_now() -> Output {
    use objc2_core_audio::{AudioObjectGetPropertyData, AudioObjectPropertyAddress};
    fn get<T: Default + Copy>(obj: u32, sel: u32, scope: u32) -> Option<T> {
        let addr = AudioObjectPropertyAddress {
            mSelector: sel,
            mScope: scope,
            mElement: 0,
        };
        let mut v = T::default();
        let mut size = std::mem::size_of::<T>() as u32;
        // SAFETY: a fixed-size property read into a value of that size.
        let st = unsafe {
            AudioObjectGetPropertyData(
                obj,
                NonNull::from(&addr),
                0,
                std::ptr::null(),
                NonNull::from(&mut size),
                NonNull::from(&mut v).cast(),
            )
        };
        (st == 0).then_some(v)
    }
    const GLOBAL: u32 = 0x676c_6f62;
    const OUTPUT: u32 = 0x6f75_7470;
    let Some(dev) = get::<u32>(1, 0x644f_7574, GLOBAL).filter(|d| *d != 0) else {
        return Output::Speakers;
    };
    let transport = get::<u32>(dev, 0x7472_616e, GLOBAL).unwrap_or(0);
    let source = get::<u32>(dev, 0x7373_7263, OUTPUT).unwrap_or(0);
    let name = device_name(dev).unwrap_or_default().to_lowercase();
    let says = |words: &[&str]| words.iter().any(|w| name.contains(w));
    let headphone_words = ["headphone", "headset", "airpods", "buds", "beats"];
    match transport {
        // Built in: the jack, or the speakers.
        0x626c_746e => {
            if source == 0x6864_706e {
                Output::Headphones
            } else {
                Output::Speakers
            }
        }
        // Bluetooth and Bluetooth LE.
        0x626c_7565 | 0x626c_6561 => {
            if says(&[
                "speaker", "soundbar", "homepod", "sonos", "boom", "megaboom",
            ]) {
                Output::Speakers
            } else {
                Output::Headphones
            }
        }
        _ if says(&headphone_words) => Output::Headphones,
        _ => Output::Speakers,
    }
}

fn device_name(dev: u32) -> Option<String> {
    use objc2_core_audio::{AudioObjectGetPropertyData, AudioObjectPropertyAddress};
    use objc2_core_foundation::CFString;
    let addr = AudioObjectPropertyAddress {
        mSelector: 0x6c6e_616d, // 'lnam'
        mScope: 0x676c_6f62,
        mElement: 0,
    };
    let mut p: *const CFString = std::ptr::null();
    let mut size = std::mem::size_of::<*const CFString>() as u32;
    // SAFETY: the property returns a retained CFString (or nothing).
    let st = unsafe {
        AudioObjectGetPropertyData(
            dev,
            NonNull::from(&addr),
            0,
            std::ptr::null(),
            NonNull::from(&mut size),
            NonNull::from(&mut p).cast(),
        )
    };
    let s = NonNull::new(p.cast_mut()).filter(|_| st == 0)?;
    // SAFETY: owned reference from the call above.
    Some(unsafe { CFRetained::from_raw(s) }.to_string())
}

fn secs(t: CMTime) -> f64 {
    // SAFETY: plain value conversion.
    let s = unsafe { t.seconds() };
    if s.is_finite() { s } else { 0.0 }
}

/// (rate, own time, host time) of a timebase against the host clock.
fn anchor(tb: &CMTimebase, host: &CMClock) -> Option<(f64, f64, f64)> {
    // SAFETY: plain value construction.
    let none = unsafe { CMTime::new(0, 0) };
    let (mut rate, mut own, mut at) = (0.0f64, none, none);
    // SAFETY: valid timebase and clock; the out pointers are on our stack.
    let st = unsafe { CMSyncGetRelativeRateAndAnchorTime(tb, host, &mut rate, &mut own, &mut at) };
    (st == 0 && own.timescale > 0 && at.timescale > 0).then(|| (rate, secs(own), secs(at)))
}

fn host_now(host: &CMClock) -> f64 {
    // SAFETY: valid clock.
    secs(unsafe { host.time() })
}

/// A seek, a pause or a rate change moves the item's clock; a time on it at host time `h`.
fn at_host(a: (f64, f64, f64), h: f64) -> f64 {
    a.1 + a.0 * (h - a.2)
}

/// What the clock thread and the main thread share.
#[derive(Default)]
struct ClockShared {
    stop: AtomicBool,
    /// Where the synchronizer's reading is set ahead of the item's so that the two readings
    /// agree: the renderer's own delay (seconds, f64 bits), found by closing the loop.
    bias: AtomicU64,
    /// Item time and rate at the last look, and sync minus item (seconds).
    item_now: AtomicU64,
    rate: AtomicU64,
    diff: AtomicU64,
    worst: AtomicU64,
    /// Host time (seconds) until which ours is held silent after a correction.
    quiet_until: AtomicU64,
    resyncs: AtomicU32,
    /// Counts jumps of the item's clock (seeks).
    jumps: AtomicU64,
    audible: AtomicBool,
    /// Longest time between two looks of the clock thread (seconds).
    gap: AtomicU64,
}

/// The two clocks are watched and tied from a thread of their own, every 5 ms, so a busy
/// main thread cannot let them drift apart. CoreMedia timebases are thread-safe, and the
/// synchronizer's rate and time may be set from any thread.
struct Clock {
    thread: Option<std::thread::JoinHandle<()>>,
    shared: Arc<ClockShared>,
}

struct Handoff<T>(T);
// SAFETY: see `Clock`: only thread-safe CoreMedia and AVFoundation objects are moved.
unsafe impl<T> Send for Handoff<T> {}

impl Clock {
    fn start(
        item_tb: Retained<CMTimebase>,
        sync_tb: Retained<CMTimebase>,
        sync: Retained<AVSampleBufferRenderSynchronizer>,
        host: CFRetained<CMClock>,
        shared: Arc<ClockShared>,
        log: bool,
    ) -> Clock {
        let parts = Handoff((item_tb, sync_tb, sync, host));
        let sh = shared.clone();
        let thread = std::thread::Builder::new()
            .name("mica-soundclock".into())
            .stack_size(256 * 1024)
            .spawn(move || {
                let parts = parts;
                let (item_tb, sync_tb, sync, host) = parts.0;
                clock_loop(&item_tb, &sync_tb, &sync, &host, &sh, log);
            })
            .ok();
        Clock { thread, shared }
    }
}

impl Drop for Clock {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn clock_loop(
    item_tb: &CMTimebase,
    sync_tb: &CMTimebase,
    sync: &AVSampleBufferRenderSynchronizer,
    host: &CMClock,
    sh: &ClockShared,
    log: bool,
) {
    // The clocks are the one thing here that must not wait for anyone.
    unsafe extern "C" {
        fn pthread_set_qos_class_self_np(class: u32, relative: i32) -> i32;
    }
    // SAFETY: sets the calling thread's own quality of service (user interactive).
    unsafe { pthread_set_qos_class_self_np(0x21, 0) };
    let (mut last_item, mut worst, mut last_h, mut gap) = (f64::NAN, 0.0f64, 0.0f64, 0.0f64);
    while !sh.stop.load(Ordering::Relaxed) {
        std::thread::sleep(Duration::from_millis(3));
        let h0 = host_now(host);
        if last_h > 0.0 {
            gap = gap.max(h0 - last_h);
            sh.gap.store(gap.to_bits(), Ordering::Relaxed);
        }
        last_h = h0;
        let Some(a) = anchor(item_tb, host) else {
            continue;
        };
        let h = host_now(host);
        let item_now = at_host(a, h);
        let own = anchor(sync_tb, host);
        let diff = own.map_or(f64::MAX, |o| at_host(o, h) - item_now);
        let same_rate = own.is_some_and(|o| (o.0 - a.0).abs() < 1e-3);
        let bias = f64::from_bits(sh.bias.load(Ordering::Relaxed));
        let mut shown = diff;
        if !same_rate || diff.abs() > TOLERANCE {
            let jump = diff.abs() > SEEK;
            if sh.audible.load(Ordering::Relaxed) {
                sh.quiet_until
                    .store((h + 0.06).to_bits(), Ordering::Relaxed);
            }
            if jump {
                sh.jumps.fetch_add(1, Ordering::Release);
            }
            // The clocks read apart by the renderer's own delay: move the one by the other.
            let bias = if same_rate && !jump && diff.is_finite() {
                bias - diff
            } else {
                bias
            };
            sh.bias.store(bias.to_bits(), Ordering::Relaxed);
            sh.resyncs.fetch_add(1, Ordering::Relaxed);
            // SAFETY: plain calls; the pair is the item timebase's own reading.
            unsafe {
                if a.0 == 0.0 {
                    sync.setRate_time(0.0, CMTime::with_seconds(item_now + bias, 48_000));
                } else {
                    sync.setRate_time_atHostTime(
                        a.0 as f32,
                        CMTime::with_seconds(item_now + bias, 48_000),
                        CMTime::with_seconds(h, 1_000_000_000),
                    );
                }
            }
            if log {
                eprintln!(
                    "mica: soundtrack correct diff_ms={:.1} item={item_now:.3} rate={:.2} bias_ms={:.1} seek={jump}",
                    if diff == f64::MAX {
                        f64::NAN
                    } else {
                        diff * 1000.0
                    },
                    a.0,
                    bias * 1000.0,
                );
            }
            shown = 0.0;
        } else if last_item.is_finite() {
            worst = worst.max(diff.abs());
        }
        last_item = item_now;
        sh.worst.store(worst.to_bits(), Ordering::Relaxed);
        sh.item_now.store(item_now.to_bits(), Ordering::Relaxed);
        sh.rate.store(a.0.to_bits(), Ordering::Relaxed);
        sh.diff.store(
            if shown == f64::MAX { 0.0 } else { shown }.to_bits(),
            Ordering::Relaxed,
        );
    }
}

pub struct Soundtrack {
    inner: Rc<RefCell<Main>>,
    shared: Arc<Shared>,
    timer: Retained<NSTimer>,
    thread: Option<std::thread::JoinHandle<()>>,
}

struct Main {
    player: Retained<AVPlayer>,
    item: Retained<AVPlayerItem>,
    renderer: Retained<AVSampleBufferAudioRenderer>,
    sync: Retained<AVSampleBufferRenderSynchronizer>,
    shared: Arc<Shared>,
    host: CFRetained<CMClock>,
    format: CFRetained<CMFormatDescription>,
    epoch: u64,
    clock: Option<Clock>,
    clock_shared: Arc<ClockShared>,
    seen_jumps: u64,
    quiet: bool,
    /// The person's volume (with the even-volume gain).
    volume: f32,
    /// 0 = AVPlayer's sound only, 1 = ours only.
    mix: f32,
    /// Where mix is heading.
    goal: f32,
    /// Ours should play as soon as it is ready and in step.
    wanted: bool,
    /// The person fixed headphones or speakers; otherwise the output device decides.
    fixed: bool,
    muted: bool,
    ticks: u32,
    /// Film time where queued sound ends in the renderer.
    enqueued_to: f64,
    /// A failure was reported: the ordinary sound is back.
    done: bool,
    silent: bool,
    log: bool,
}

impl Soundtrack {
    /// Start for the film `master` is the filtered master of. `None` when it has no AAC-LC
    /// rendition or anything on the way cannot be made (the ordinary sound stays).
    pub fn start(
        master: &str,
        player: &Retained<AVPlayer>,
        item: &Retained<AVPlayerItem>,
        volume: f32,
        mode: Option<Output>,
        position: f64,
    ) -> Option<Soundtrack> {
        let (playlist, lufs) = hls::soundtrack_of(master)?;
        let shared = Arc::new(Shared {
            q: Mutex::new(Queue {
                want: position,
                pos: position,
                output: Some(mode.unwrap_or_else(output_now)),
                ..Queue::default()
            }),
            cv: Condvar::new(),
        });
        let asbd = AudioStreamBasicDescription {
            mSampleRate: f64::from(RATE),
            mFormatID: 0x6c70_636d,
            mFormatFlags: 1 | 8,
            mBytesPerPacket: 8,
            mFramesPerPacket: 1,
            mBytesPerFrame: 8,
            mChannelsPerFrame: 2,
            mBitsPerChannel: 32,
            mReserved: 0,
        };
        let mut fd: *const CMFormatDescription = std::ptr::null();
        // SAFETY: valid description, out pointer on our stack.
        let st = unsafe {
            CMAudioFormatDescriptionCreate(
                None,
                NonNull::from(&asbd),
                0,
                std::ptr::null(),
                0,
                std::ptr::null(),
                None,
                NonNull::from(&mut fd),
            )
        };
        // SAFETY: a +1 object from a Create function, or null.
        let format = NonNull::new(fd.cast_mut())
            .filter(|_| st == 0)
            .map(|p| unsafe { CFRetained::from_raw(p) })?;
        // SAFETY: plain constructor.
        let host = unsafe { CMClock::host_time_clock() };
        // SAFETY: plain constructors and property writes on the main thread.
        let (renderer, sync) = unsafe {
            let r = AVSampleBufferAudioRenderer::new();
            let s = AVSampleBufferRenderSynchronizer::new();
            r.setAudioTimePitchAlgorithm(
                AVAudioTimePitchAlgorithmSpectral.unwrap_or(ns_string!("Spectral")),
            );
            r.setVolume(0.0);
            s.setDelaysRateChangeUntilHasSufficientMediaData(false);
            s.addRenderer(ProtocolObject::from_ref(&*r));
            (r, s)
        };
        let silent = std::env::var_os("MICA_TEST_WINDOW").is_some()
            || std::env::var_os("MICA_TEST_MUTE").is_some();
        let trim_db = trim_for(lufs);
        let thread = spawn(shared.clone(), Job { playlist, trim_db })?;
        let main = Rc::new(RefCell::new(Main {
            player: player.clone(),
            item: item.clone(),
            renderer,
            sync,
            shared: shared.clone(),
            host,
            format,
            epoch: 0,
            clock: None,
            clock_shared: Arc::new(ClockShared::default()),
            seen_jumps: 0,
            quiet: false,
            volume,
            mix: 0.0,
            goal: 0.0,
            wanted: false,
            fixed: mode.is_some(),
            muted: false,
            ticks: 0,
            enqueued_to: 0.0,
            done: false,
            silent,
            log: cfg!(feature = "test-hooks"),
        }));
        let m2 = Rc::downgrade(&main);
        let block = RcBlock::new(move |_t: NonNull<NSTimer>| {
            if let Some(m) = m2.upgrade() {
                crate::guard(|| m.borrow_mut().tick());
            }
        });
        // SAFETY: a repeating timer on the main run loop; invalidated in Drop.
        let timer = unsafe {
            let t = NSTimer::timerWithTimeInterval_repeats_block(0.020, true, &block);
            NSRunLoop::mainRunLoop().addTimer_forMode(&t, NSRunLoopCommonModes);
            t
        };
        Some(Soundtrack {
            inner: main,
            shared,
            timer,
            thread: Some(thread),
        })
    }

    /// The person's volume, with the even-volume gain: applied to whichever sound plays.
    pub fn set_volume(&self, v: f32) {
        self.inner.borrow_mut().set_volume(v);
    }

    /// Hand the sound over to ours (true) or back to AVPlayer's.
    pub fn engage(&self, on: bool) {
        let mut m = self.inner.borrow_mut();
        m.wanted = on;
        if !on {
            m.goal = 0.0;
        }
    }
}

impl Drop for Soundtrack {
    fn drop(&mut self) {
        self.timer.invalidate();
        let mut m = self.inner.borrow_mut();
        m.clock.take();
        m.shutdown();
        {
            let mut q = self.shared.lock();
            q.stop = true;
            q.chunks.clear();
        }
        self.shared.cv.notify_all();
        drop(m);
        // The thread may be inside a download; it ends by itself when that returns.
        drop(self.thread.take());
    }
}

impl Main {
    fn set_volume(&mut self, v: f32) {
        self.volume = v.clamp(0.0, 1.0);
        self.apply_volumes();
    }

    /// Both sounds follow the same level: AVPlayer's fades out as ours fades in.
    fn apply_volumes(&self) {
        let ours = if self.silent || self.done || self.quiet {
            0.0
        } else {
            self.volume * self.mix
        };
        self.clock_shared
            .audible
            .store(self.mix > 0.0, Ordering::Relaxed);
        // SAFETY: plain property writes on the main thread.
        unsafe {
            self.renderer.setVolume(ours);
            self.renderer.setMuted(self.silent || self.player.isMuted());
            self.player.setVolume(self.volume * (1.0 - self.mix));
        }
    }

    fn shutdown(&mut self) {
        self.mix = 0.0;
        self.goal = 0.0;
        self.done = true;
        // SAFETY: plain calls.
        unsafe {
            self.player.setVolume(self.volume);
            self.renderer.flush();
            self.sync.setRate(0.0);
        }
    }

    fn fail(&mut self, why: &str) {
        if !self.done {
            eprintln!("mica: cinema sound off: {why}");
            // The crossfade back is immediate here: ours is the one that broke.
            self.shutdown();
        }
    }

    fn tick(&mut self) {
        if self.done {
            return;
        }
        let failed = self.shared.lock().failed.clone();
        if let Some(e) = failed {
            self.fail(&e);
            return;
        }
        if self.clock.is_none() {
            // The item's timebase exists once the item is ready.
            // SAFETY: property read on the main thread.
            let Some(item_tb) = (unsafe { self.item.timebase() }) else {
                return;
            };
            // SAFETY: property read.
            let sync_tb = unsafe { self.sync.timebase() };
            self.clock = Some(Clock::start(
                item_tb,
                sync_tb,
                self.sync.clone(),
                self.host.clone(),
                self.clock_shared.clone(),
                self.log,
            ));
            return;
        }
        let cs = self.clock_shared.clone();
        let h = host_now(&self.host);
        let item_now = f64::from_bits(cs.item_now.load(Ordering::Relaxed));
        let rate = f64::from_bits(cs.rate.load(Ordering::Relaxed));
        let diff = f64::from_bits(cs.diff.load(Ordering::Relaxed));
        self.shared.lock().pos = item_now;
        // A jump of the item's clock: what is queued belongs to another place.
        let jumps = cs.jumps.load(Ordering::Acquire);
        if jumps != self.seen_jumps {
            self.seen_jumps = jumps;
            self.epoch += 1;
            let mut q = self.shared.lock();
            q.epoch = self.epoch;
            q.want = item_now;
            q.pos = item_now;
            q.made_to = 0.0;
            q.chunks.clear();
            drop(q);
            self.shared.cv.notify_all();
            self.enqueued_to = 0.0;
            // SAFETY: plain call.
            unsafe { self.renderer.flush() };
        }
        self.feed();
        if self.ticks.is_multiple_of(50) && !self.fixed {
            let now = output_now();
            let changed = {
                let mut q = self.shared.lock();
                let changed = q.output != Some(now);
                if changed {
                    // The effect is rebuilt from here: what is queued was made for the old output.
                    self.epoch += 1;
                    q.output = Some(now);
                    q.epoch = self.epoch;
                    q.want = item_now;
                    q.made_to = 0.0;
                    q.chunks.clear();
                }
                changed
            };
            if changed {
                self.shared.cv.notify_all();
                self.enqueued_to = 0.0;
                cs.quiet_until.store((h + 0.1).to_bits(), Ordering::Relaxed);
                // SAFETY: plain call.
                unsafe { self.renderer.flush() };
            }
        }
        // SAFETY: property reads.
        let muted_now = unsafe { self.player.isMuted() };
        let quiet = h < f64::from_bits(cs.quiet_until.load(Ordering::Relaxed));
        if muted_now != self.muted || quiet != self.quiet {
            self.muted = muted_now;
            self.quiet = quiet;
            self.apply_volumes();
        }
        // SAFETY: property read.
        if unsafe { self.player.isExternalPlaybackActive() } {
            self.fail("AirPlay");
            return;
        }
        let ahead = self.enqueued_to - item_now;
        let in_step = diff.abs() <= TOLERANCE;
        if self.wanted && self.goal == 0.0 && ahead >= READY && in_step {
            self.goal = 1.0;
        } else if self.goal > 0.0 && rate > 0.0 && ahead < 0.1 {
            // The network stalled: AVPlayer's sound until ours is ready again.
            eprintln!("mica: cinema sound waits for the network");
            self.goal = 0.0;
        }
        self.ticks += 1;
        if self.log && self.ticks.is_multiple_of(25) {
            let q = self.shared.lock();
            eprintln!(
                "mica: soundtrack item={item_now:.3} sync={:.3} diff_ms={:.1} rate={rate:.2} ahead={:.1}s queued={:.1}s resyncs={} worst_ms={:.1} loop_gap_ms={:.1}",
                item_now + diff,
                diff * 1000.0,
                (self.enqueued_to - item_now).max(0.0),
                (q.made_to - item_now).max(0.0),
                cs.resyncs.load(Ordering::Relaxed),
                f64::from_bits(cs.worst.load(Ordering::Relaxed)) * 1000.0,
                f64::from_bits(cs.gap.load(Ordering::Relaxed)) * 1000.0
            );
        }
        self.fade_step();
    }

    fn fade_step(&mut self) {
        if (self.mix - self.goal).abs() > f32::EPSILON {
            #[cfg(feature = "test-hooks")]
            if self.mix == 0.0 || self.mix == 1.0 {
                eprintln!("mica: soundtrack crossfade starts, goal {}", self.goal);
            }
            let step = (0.020 / FADE) as f32;
            self.mix = if self.goal > self.mix {
                (self.mix + step).min(self.goal)
            } else {
                (self.mix - step).max(self.goal)
            };
            self.apply_volumes();
            #[cfg(feature = "test-hooks")]
            if self.mix == self.goal {
                eprintln!("mica: soundtrack crossfade done, mix {}", self.mix);
            }
        }
    }

    /// Hand queued sound to the renderer while it asks for more.
    fn feed(&mut self) {
        loop {
            // SAFETY: property read.
            if !unsafe { self.renderer.isReadyForMoreMediaData() } {
                return;
            }
            let Some(c) = ({
                let mut q = self.shared.lock();
                match q.chunks.pop_front() {
                    Some(c) if c.epoch == q.epoch => Some(c),
                    _ => None,
                }
            }) else {
                return;
            };
            if let Some(sb) = self.sample_buffer(&c) {
                // SAFETY: a ready sample buffer in the renderer's format.
                unsafe { self.renderer.enqueueSampleBuffer(&sb) };
                self.enqueued_to = (c.pts as f64 + (c.pcm.len() / 2) as f64) / f64::from(RATE);
            } else {
                self.fail("could not make a sample buffer");
                return;
            }
        }
    }

    fn sample_buffer(&self, c: &Chunk) -> Option<CFRetained<CMSampleBuffer>> {
        let bytes = c.pcm.len() * 4;
        let mut bb: *mut CMBlockBuffer = null_mut();
        // SAFETY: a block of our own allocation, copied in below; out pointer on the stack.
        let bb = unsafe {
            let st = CMBlockBufferCreateWithMemoryBlock(
                None,
                null_mut(),
                bytes,
                kCFAllocatorDefault,
                std::ptr::null(),
                0,
                bytes,
                objc2_core_media::kCMBlockBufferAssureMemoryNowFlag,
                NonNull::from(&mut bb),
            );
            let bb = NonNull::new(bb).filter(|_| st == 0)?;
            CFRetained::from_raw(bb)
        };
        // SAFETY: copies `bytes` bytes from the chunk into the block's own memory.
        let st = unsafe {
            objc2_core_media::CMBlockBufferReplaceDataBytes(
                NonNull::new(c.pcm.as_ptr() as *mut c_void)?,
                &bb,
                0,
                bytes,
            )
        };
        if st != 0 {
            return None;
        }
        let mut sb: *mut CMSampleBuffer = null_mut();
        // SAFETY: valid block and format; out pointer on the stack.
        let sb = unsafe {
            let st = CMAudioSampleBufferCreateReadyWithPacketDescriptions(
                None,
                &bb,
                &self.format,
                (c.pcm.len() / 2) as isize,
                // SAFETY: plain value construction.
                CMTime::new(c.pts, RATE as i32),
                std::ptr::null::<AudioStreamPacketDescription>(),
                NonNull::from(&mut sb),
            );
            CFRetained::from_raw(NonNull::new(sb).filter(|_| st == 0)?)
        };
        Some(sb)
    }
}

/// Test builds: `sound`, `sound:on`, `seek:T`, `pause`, `play`, `speed:R`, `quality:I`,
/// `soundstop`, `seeks:a;b;c...` (a seek every 1.5 s) and `pauses:N` (pause 1 s, play 1.5 s).
#[cfg(feature = "test-hooks")]
pub fn is_step(w: &str) -> bool {
    [
        "sound", "seek:", "pause", "play", "speed:", "quality:", "seeks:",
    ]
    .iter()
    .any(|p| w.starts_with(p))
}

#[cfg(feature = "test-hooks")]
pub fn test_step(w: &str) {
    use crate::playback::with_player;
    eprintln!("mica: soundtrack step {w}");
    let num = |p: &str| w.strip_prefix(p).and_then(|v| v.parse::<f64>().ok());
    if w == "sound" || w == "sound:on" {
        with_player(|p| p.sound_start(None, w == "sound:on"));
    } else if w == "soundstop" {
        with_player(|p| p.sound_stop());
    } else if let Some(t) = num("seek:") {
        crate::playback::seek_to(t);
    } else if w == "pause" {
        with_player(|p| p.pause());
    } else if w == "play" {
        with_player(|p| p.play());
    } else if let Some(r) = num("speed:") {
        with_player(|p| p.set_speed(r as f32));
    } else if let Some(i) = num("quality:") {
        crate::playback::set_quality_for_test(i as usize);
    } else if let Some(list) = w.strip_prefix("seeks:") {
        for (n, t) in list
            .split(';')
            .filter_map(|t| t.parse::<f64>().ok())
            .enumerate()
        {
            crate::runtime().spawn(async move {
                tokio::time::sleep(Duration::from_millis(1500 * n as u64)).await;
                crate::on_main(move |_| test_step(&format!("seek:{t}")));
            });
        }
    } else if let Some(n) = num("pauses:") {
        for k in 0..n as u64 {
            crate::runtime().spawn(async move {
                tokio::time::sleep(Duration::from_millis(2500 * k)).await;
                crate::on_main(|_| test_step("pause"));
                tokio::time::sleep(Duration::from_millis(1000)).await;
                crate::on_main(|_| test_step("play"));
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn segment_index_follows_start_times() {
        let s = [0.0, 4.0, 8.0, 12.0];
        assert_eq!(index_for(&s, 0.0), 0);
        assert_eq!(index_for(&s, 7.99), 1);
        assert_eq!(index_for(&s, 8.0), 2);
        assert_eq!(index_for(&s, 99.0), 3);
        assert_eq!(index_for(&s, -1.0), 0);
    }
}
