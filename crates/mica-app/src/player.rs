//! AVPlayer over a filtered HLS master (technical plan §7). The master is served to
//! AVFoundation through an `AVAssetResourceLoaderDelegate` on `mica-hls://`; variant
//! playlists and segments stay absolute https and AVFoundation fetches them itself.

use std::cell::Cell;
use std::path::Path;
use std::ptr::NonNull;
use std::rc::Rc;

use block2::RcBlock;
use dispatch2::DispatchQueue;
use mica_yt::YtError;
use mica_yt::hls::{self, Cap};
use objc2::rc::Retained;
use objc2::runtime::{Bool, ProtocolObject};
use objc2::{AnyThread, DefinedClass, MainThreadMarker, define_class, msg_send};
use objc2_av_foundation::{
    AVAssetResourceLoader, AVAssetResourceLoaderDelegate, AVAssetResourceLoadingRequest,
    AVMediaCharacteristicLegible, AVMediaSelectionGroup, AVMediaTypeVideo, AVPlayer, AVPlayerItem,
    AVPlayerItemPlaybackStalledNotification, AVPlayerItemStatus, AVPlayerLayer,
    AVPlayerTimeControlStatus, AVURLAsset,
};
use objc2_core_foundation::CGSize;
use objc2_core_media::CMTime;
use objc2_foundation::{
    NSData, NSError, NSNotification, NSNotificationCenter, NSObject, NSObjectProtocol,
    NSOperationQueue, NSRect, NSString, NSTimer, NSURL, ns_string,
};

/// Forward buffer (seconds): 2 at the start, so the first picture comes fast, then enough
/// to ride out a short dip of the network, +1 after each stall.
const BUFFER_START: f64 = 2.0;
const BUFFER_STEADY: f64 = 6.0;
const BUFFER_JUMP: f64 = 1.0;
const BUFFER_MAX: f64 = 10.0;
/// Auto never shows fewer lines than this unless the network is too slow for it.
const AUTO_FLOOR: u32 = 480;
/// Stalls after which Auto may use the lowest sizes.
pub const STALLS_FOR_LOW: u32 = 3;

struct HlsManifests {
    master: Vec<u8>,
    video: Option<Vec<u8>>,
    audio: Option<Vec<u8>>,
}

fn hls_resource_body<'a>(manifests: &'a HlsManifests, path: &str) -> Option<&'a [u8]> {
    match path {
        "/master.m3u8" | "" => Some(manifests.master.as_slice()),
        "/video.m3u8" => manifests.video.as_deref(),
        "/audio.m3u8" => manifests.audio.as_deref(),
        _ => None,
    }
}

define_class!(
    #[unsafe(super(NSObject))]
    #[name = "MicaHlsLoader"]
    #[ivars = HlsManifests]
    struct HlsLoader;

    unsafe impl NSObjectProtocol for HlsLoader {}

    unsafe impl AVAssetResourceLoaderDelegate for HlsLoader {
        #[unsafe(method(resourceLoader:shouldWaitForLoadingOfRequestedResource:))]
        fn should_wait(
            &self,
            _loader: &AVAssetResourceLoader,
            req: &AVAssetResourceLoadingRequest,
        ) -> bool {
            let manifests = self.ivars();
            // SAFETY: plain property calls on the request AVFoundation passed in.
            unsafe {
                let path = req
                    .request()
                    .URL()
                    .and_then(|u| u.path())
                    .map(|p| p.to_string())
                    .unwrap_or_default();
                if let Some(body) = hls_resource_body(manifests, &path) {
                    if let Some(info) = req.contentInformationRequest() {
                        info.setContentType(Some(ns_string!("public.m3u-playlist")));
                        info.setContentLength(body.len() as i64);
                        info.setByteRangeAccessSupported(false);
                    }
                    if let Some(d) = req.dataRequest() {
                        d.respondWithData(&NSData::with_bytes(body));
                    }
                    req.finishLoading();
                } else {
                    let err = NSError::errorWithDomain_code_userInfo(
                        ns_string!("NSURLErrorDomain"),
                        -1100,
                        None,
                    );
                    req.finishLoadingWithError(Some(&err));
                }
            }
            true
        }
    }
);

impl HlsLoader {
    fn new(master: String, local_playlists: Option<(String, String)>) -> Retained<Self> {
        let (video, audio) = match local_playlists {
            Some((v, a)) => (Some(v.into_bytes()), Some(a.into_bytes())),
            None => (None, None),
        };
        let this = Self::alloc().set_ivars(HlsManifests {
            master: master.into_bytes(),
            video,
            audio,
        });
        // SAFETY: `init` on a freshly allocated NSObject subclass.
        unsafe { msg_send![super(this), init] }
    }
}

/// The picture size to ask for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Height {
    /// Best up to 1080 lines, adaptive below that.
    Auto,
    /// Exactly this many lines (or the nearest below), no switching.
    Fixed(u32),
}

/// Variants best first, so AVPlayer starts at the top instead of climbing from 240p
/// (it listed 240p first and took 25 s to reach 1080p with a 2 s buffer).
/// `only_best` keeps just the first. The text is a filtered master: each
/// `#EXT-X-STREAM-INF` line is followed by its URI line.
pub fn best_first(master: &str, only_best: bool) -> String {
    let mut head = Vec::new();
    let mut variants: Vec<(u64, &str, &str)> = Vec::new();
    let mut lines = master.lines();
    while let Some(l) = lines.next() {
        if l.starts_with("#EXT-X-STREAM-INF:") {
            if let Some(uri) = lines.next() {
                let bw = l
                    .split("BANDWIDTH=")
                    .nth(1)
                    .and_then(|r| r.split(',').next())
                    .and_then(|n| n.parse().ok())
                    .unwrap_or(0);
                variants.push((bw, l, uri));
            }
        } else {
            head.push(l);
        }
    }
    variants.sort_by_key(|v| std::cmp::Reverse(v.0));
    if only_best {
        variants.truncate(1);
    }
    let mut out = head.join("\n");
    out.push('\n');
    for (_, l, u) in variants {
        out.push_str(l);
        out.push('\n');
        out.push_str(u);
        out.push('\n');
    }
    out
}

fn lines_of(stream_inf: &str) -> Option<u32> {
    let size = stream_inf.split("RESOLUTION=").nth(1)?.split(',').next()?;
    size.split_once('x')?.1.parse().ok()
}

/// The frame rate the master gives the variant `lines` high (the track often reports none).
pub fn master_fps(master: &str, lines: u32) -> Option<f64> {
    master
        .lines()
        .filter(|l| l.starts_with("#EXT-X-STREAM-INF") && lines_of(l) == Some(lines))
        .find_map(|l| {
            l.split("FRAME-RATE=")
                .nth(1)?
                .split(',')
                .next()?
                .parse()
                .ok()
        })
}

/// Leave out the variants under `floor` lines, when there are others: one short dip of the
/// network sent the player straight to 144 lines, and the way back took 15 seconds.
fn without_low(master: &str, floor: u32) -> String {
    let low =
        |l: &str| l.starts_with("#EXT-X-STREAM-INF:") && lines_of(l).is_some_and(|n| n < floor);
    let good =
        |l: &str| l.starts_with("#EXT-X-STREAM-INF:") && lines_of(l).is_some_and(|n| n >= floor);
    if !master.lines().any(good) {
        return master.to_owned();
    }
    let mut out = String::with_capacity(master.len());
    let mut lines = master.lines();
    while let Some(l) = lines.next() {
        if low(l) {
            lines.next();
        } else {
            out.push_str(l);
            out.push('\n');
        }
    }
    out
}

/// The master AVPlayer gets for `height`. `low_ok`: the network is slow, so Auto may go
/// below [`AUTO_FLOOR`].
pub fn prepare(raw_master: &str, height: Height, low_ok: bool) -> Result<String, YtError> {
    prepare_with(raw_master, height, low_ok, false)
}

/// Like [`prepare`], optionally filtering down to the single AAC audio-only rendition.
pub fn prepare_with(
    raw_master: &str,
    height: Height,
    low_ok: bool,
    audio_only: bool,
) -> Result<String, YtError> {
    let (lines, fixed) = match height {
        Height::Auto => (1080, false),
        Height::Fixed(h) => (h, true),
    };
    let mut cap = Cap::new(lines);
    cap.keep_subtitles = true;
    cap.vp9_above_1080 = lines > 1080 && crate::hires::available();
    cap.audio_only = audio_only;
    let f = hls::filter(raw_master, cap)?;
    if audio_only {
        return Ok(f.text);
    }
    let text = best_first(&f.text, fixed);
    Ok(if fixed || low_ok {
        text
    } else {
        without_low(&text, AUTO_FLOOR)
    })
}

/// Jumps of one player. While one is on its way later ones wait for it, so quick presses
/// add up to one jump; but never longer than `PATIENCE`, when the first has far to load.
#[derive(Clone, Default)]
struct Jump(Rc<JumpState>);

#[derive(Default)]
struct JumpState {
    /// Where the person wants to be; `None` when nothing is on its way.
    want: Cell<Option<f64>>,
    /// How far from there it may land, in seconds.
    slack: Cell<f64>,
    /// The jump AVPlayer is working on, and its number.
    going: Cell<Option<f64>>,
    number: Cell<u32>,
    /// Count of requests; the timer of the latest one is the only one that may send.
    presses: Cell<u32>,
    since: Cell<Option<std::time::Instant>>,
}

const PATIENCE: f64 = 0.25;
/// Half the usual 5 seconds between pictures that stand on their own.
const NEAR: f64 = 2.6;
/// How late a skip may land: this share of its distance, but not more than `LATER_MAX` s.
const LATER_SHARE: f64 = 0.25;
const LATER_MAX: f64 = 5.0;

/// How far after the target a jump may land: `slack` if given, else a share of the distance.
fn how_late(slack: f64, distance: f64) -> f64 {
    if slack > 0.0 {
        slack
    } else {
        (distance.abs() * LATER_SHARE).min(LATER_MAX)
    }
}

impl Jump {
    fn to(&self, player: &Retained<AVPlayer>, item: &Retained<AVPlayerItem>, t: f64, slack: f64) {
        self.0.want.set(Some(t));
        self.0.slack.set(slack);
        let n = self.0.presses.get().wrapping_add(1);
        self.0.presses.set(n);
        if self.0.going.get().is_none() {
            self.send(player, item);
            return;
        }
        let (me, p, i) = (self.clone(), player.clone(), item.clone());
        // The last request of a burst goes out `PATIENCE` after it, replacing whatever
        // is still on its way; earlier requests' own jumps no longer cancel it.
        let late = RcBlock::new(move |_t: NonNull<NSTimer>| {
            if me.0.presses.get() == n && me.0.want.get() != me.0.going.get() {
                me.send(&p, &i);
            }
        });
        // SAFETY: the block only touches main-thread state.
        unsafe { NSTimer::scheduledTimerWithTimeInterval_repeats_block(PATIENCE, false, &late) };
    }

    fn send(&self, player: &Retained<AVPlayer>, item: &Retained<AVPlayerItem>) {
        let Some(t) = self.0.want.get() else { return };
        let n = self.0.number.get().wrapping_add(1);
        self.0.number.set(n);
        self.0.going.set(Some(t));
        self.0.since.set(Some(std::time::Instant::now()));
        let (me, p, i) = (self.clone(), player.clone(), item.clone());
        let done = RcBlock::new(move |_finished: Bool| {
            #[cfg(feature = "test-hooks")]
            if MainThreadMarker::new().is_none() {
                eprintln!("jump: OFF MAIN THREAD");
            }
            // A later jump replaced this one.
            if me.0.number.get() != n {
                return;
            }
            if me.0.want.get() == Some(t) {
                me.0.want.set(None);
                me.0.going.set(None);
            } else {
                me.send(&p, &i);
            }
        });
        let slack = self.0.slack.get();
        // SAFETY: property read on the main thread.
        let from = unsafe { item.currentTime().seconds() };
        let later = how_late(slack, t - from);
        // A skip never lands early (a second press on "forward" went nowhere), but may land
        // late: a seek to the exact frame decodes from the keyframe before it, and a far one
        // took 2 to 5 s to show a picture at 4K, against under 1 s when it may use the next keyframe.
        // SAFETY: plain call on the main thread; the handler comes back on the main thread.
        unsafe {
            player.seekToTime_toleranceBefore_toleranceAfter_completionHandler(
                CMTime::with_seconds(t, 600),
                CMTime::with_seconds(slack, 600),
                CMTime::with_seconds(later, 600),
                &done,
            )
        };
    }
}

pub struct Player {
    jump: Jump,
    player: Retained<AVPlayer>,
    item: Retained<AVPlayerItem>,
    layer: Retained<AVPlayerLayer>,
    // Kept alive: AVFoundation holds its delegate weakly (`None` for local files).
    _loader: Option<Retained<HlsLoader>>,
    stall_obs: Retained<ProtocolObject<dyn NSObjectProtocol>>,
    stalls: Rc<Cell<u32>>,
    #[cfg_attr(not(feature = "test-hooks"), allow(dead_code))]
    buffer: Rc<Cell<f64>>,
    /// (last position, ticks without progress while waiting).
    stuck: Cell<(f64, u32)>,
    lines: Cell<u32>,
    /// A live stream: no length, the timeline is the part that can still be rewound.
    live: Cell<bool>,
    /// Even-volume multiplier for this video; the person's own volume is untouched.
    gain: f32,
    /// Where playback began, to know when it has run steadily for a while.
    began: Cell<f64>,
    /// The filtered master, for the film's own sound rendition (Cinema sound).
    master: String,
    /// Cinema's own sound; exists only while Cinema plays it.
    sound: std::cell::RefCell<Option<crate::soundtrack::Soundtrack>>,
    #[cfg(feature = "test-hooks")]
    probe: Retained<objc2_av_foundation::AVPlayerItemVideoOutput>,
}

/// Volume, mute and speed the person chose: they carry over to the next video and a new
/// player (quality change). Volume and mute are also kept across restarts.
#[derive(Clone, Copy)]
struct Prefs {
    volume: f32,
    muted: bool,
    speed: f32,
}

thread_local!(static PREFS: Cell<Option<Prefs>> = const { Cell::new(None) });

/// A profile switch: volume and mute are read again from the new profile's database.
pub(crate) fn reset_prefs() {
    PREFS.with(|p| p.set(None));
}

#[cfg(test)]
pub(crate) fn test_fill() {
    PREFS.with(|p| {
        p.set(Some(Prefs {
            volume: 0.5,
            muted: true,
            speed: 2.0,
        }))
    });
}

#[cfg(test)]
pub(crate) fn test_holds() -> bool {
    PREFS.with(|p| p.get().is_some())
}

fn prefs() -> Prefs {
    PREFS.with(|p| {
        p.get().unwrap_or_else(|| {
            let rows = crate::state::read_now(|s| s.setting_rows()).unwrap_or_default();
            let get = |k: &str| rows.iter().find(|r| r.0 == k).map(|r| r.1.as_str());
            let loaded = Prefs {
                volume: get("player_volume")
                    .and_then(|v| v.parse::<f32>().ok())
                    .map_or(1.0, |v| v.clamp(0.0, 1.0)),
                muted: get("player_muted") == Some("true"),
                speed: 1.0,
            };
            p.set(Some(loaded));
            loaded
        })
    })
}

fn remember(
    change: impl FnOnce(&mut Prefs),
    key: &'static str,
    json: impl FnOnce(&Prefs) -> String,
) {
    let mut now = prefs();
    change(&mut now);
    PREFS.with(|p| p.set(Some(now)));
    if !key.is_empty() && crate::state::may_remember() {
        let value = json(&now);
        crate::state::write(move |s| s.put_setting(key, &value));
    }
}

impl Player {
    /// Start playing `master` (already prepared) from `start` seconds.
    pub fn new(mtm: MainThreadMarker, master: String, start: f64, max_lines: u32) -> Player {
        Self::new_with_playlists(mtm, master, None, start, max_lines)
    }

    /// Start playing `master` with optional synthesized Route 2 local playlists (`/video.m3u8`, `/audio.m3u8`).
    pub fn new_with_playlists(
        mtm: MainThreadMarker,
        master: String,
        local_playlists: Option<(String, String)>,
        start: f64,
        max_lines: u32,
    ) -> Player {
        let gain = if crate::state::get::<mica_core::settings::StableVolume>() {
            mica_core::loudness::gain(mica_core::loudness::master_lufs(&master))
        } else {
            1.0
        };
        let kept_master = master.clone();
        let loader = HlsLoader::new(master, local_playlists);
        // SAFETY: AVFoundation calls on the main thread with objects we own.
        let asset = unsafe {
            let url = NSURL::URLWithString(ns_string!("mica-hls://local/master.m3u8"))
                .expect("constant url");
            let asset = AVURLAsset::URLAssetWithURL_options(&url, None);
            let queue = DispatchQueue::new("mica.hls.loader", None);
            asset
                .resourceLoader()
                .setDelegate_queue(Some(ProtocolObject::from_ref(&*loader)), Some(&queue));
            asset
        };
        Self::from_asset(
            mtm,
            &asset,
            Some(loader),
            kept_master,
            start,
            Some(max_lines),
            gain,
        )
    }

    /// Start playing a completed local media file from `start` seconds without `HlsLoader`.
    pub fn new_local(mtm: MainThreadMarker, path: &Path, start: f64) -> Player {
        let url = NSURL::fileURLWithPath(&NSString::from_str(&path.to_string_lossy()));
        // SAFETY: `url` is a valid file NSURL created on the main thread.
        let asset = unsafe { AVURLAsset::URLAssetWithURL_options(&url, None) };
        Self::from_asset(mtm, &asset, None, String::new(), start, None, 1.0)
    }

    fn from_asset(
        mtm: MainThreadMarker,
        asset: &AVURLAsset,
        loader: Option<Retained<HlsLoader>>,
        master: String,
        start: f64,
        max_lines: Option<u32>,
        gain: f32,
    ) -> Player {
        let stalls = Rc::new(Cell::new(0));
        let buffer = Rc::new(Cell::new(BUFFER_START));
        // SAFETY: AVFoundation calls on the main thread with objects we own.
        unsafe {
            let item = AVPlayerItem::playerItemWithAsset(asset, mtm);
            if let Some(max_lines) = max_lines {
                item.setPreferredForwardBufferDuration(BUFFER_START);
                let lines = f64::from(max_lines);
                item.setPreferredMaximumResolution(CGSize::new(lines * 16.0 / 9.0, lines));
            }
            let player = AVPlayer::playerWithPlayerItem(Some(&item), mtm);
            player.setAllowsExternalPlayback(true);
            let kept = prefs();
            player.setVolume(kept.volume * gain);
            player.setMuted(kept.muted);
            #[cfg(feature = "test-hooks")]
            eprintln!(
                "mica: even volume gain={gain:.3} player_volume={:.3}",
                player.volume()
            );
            player.setDefaultRate(kept.speed);
            // Test windows are always silent (owner, 2026-12-09).
            if std::env::var_os("MICA_TEST_WINDOW").is_some()
                || std::env::var_os("MICA_TEST_MUTE").is_some()
            {
                player.setMuted(true);
            }
            if start > 1.0 {
                // Exactly where it was left, not at the start of that segment.
                player.seekToTime_toleranceBefore_toleranceAfter(
                    CMTime::with_seconds(start, 600),
                    CMTime::with_seconds(0.0, 600),
                    CMTime::with_seconds(0.5, 600),
                );
            }
            let layer = AVPlayerLayer::playerLayerWithPlayer(Some(&player));
            let (s2, b2, i2) = (stalls.clone(), buffer.clone(), item.clone());
            let block = RcBlock::new(move |_n: NonNull<NSNotification>| {
                s2.set(s2.get() + 1);
                let b = (b2.get() + 1.0).min(BUFFER_MAX);
                b2.set(b);
                i2.setPreferredForwardBufferDuration(b);
            });
            let stall_obs = NSNotificationCenter::defaultCenter()
                .addObserverForName_object_queue_usingBlock(
                    Some(AVPlayerItemPlaybackStalledNotification),
                    Some(&item),
                    Some(&NSOperationQueue::mainQueue()),
                    &block,
                );
            #[cfg(feature = "test-hooks")]
            let probe = {
                let o = objc2_av_foundation::AVPlayerItemVideoOutput::initWithPixelBufferAttributes(
                    objc2_av_foundation::AVPlayerItemVideoOutput::alloc(),
                    None,
                );
                item.addOutput(&o);
                o
            };
            player.play();
            Player {
                jump: Jump::default(),
                player,
                item,
                layer,
                _loader: loader,
                stall_obs,
                stalls,
                buffer,
                stuck: Cell::new((0.0, 0)),
                lines: Cell::new(max_lines.unwrap_or(0)),
                live: Cell::new(false),
                gain,
                began: Cell::new(start),
                master,
                sound: std::cell::RefCell::new(None),
                #[cfg(feature = "test-hooks")]
                probe,
            }
        }
    }

    /// Cinema: play the film's sound through Mica's own player (see soundtrack.rs). Does
    /// nothing, and leaves the ordinary sound, for a live stream or a film without an AAC
    /// rendition. `engage` hands the sound over once ours is ready and in step.
    pub fn sound_start(&self, mode: Option<mica_media::cinema_sound::Output>, engage: bool) {
        if self.live.get() || self.sound.borrow().is_some() || self.master.is_empty() {
            return;
        }
        let level = prefs().volume * self.gain;
        let s = crate::soundtrack::Soundtrack::start(
            &self.master,
            &self.player,
            &self.item,
            level,
            mode,
            self.position(),
        );
        if let Some(s) = &s {
            s.engage(engage);
        }
        *self.sound.borrow_mut() = s;
    }

    /// Hand the sound back to AVPlayer (a crossfade); `sound_stop` frees ours afterwards.
    pub fn sound_release(&self) {
        if let Some(s) = self.sound.borrow().as_ref() {
            s.engage(false);
        }
    }

    /// Back to the ordinary sound, and nothing of Cinema's stays in memory.
    pub fn sound_stop(&self) {
        // Dropping restores AVPlayer's volume.
        self.sound.borrow_mut().take();
    }

    /// The filtered HLS master this player plays.
    pub fn master_text(&self) -> &str {
        &self.master
    }

    pub fn av(&self) -> &Retained<AVPlayer> {
        &self.player
    }

    pub fn item(&self) -> &Retained<AVPlayerItem> {
        &self.item
    }

    /// Where the picture itself lies inside the layer (the layer may be wider than the video).
    pub fn video_rect(&self) -> NSRect {
        // SAFETY: property read on the main thread.
        unsafe { self.layer.videoRect() }
    }

    pub fn layer(&self) -> &AVPlayerLayer {
        &self.layer
    }

    pub fn position(&self) -> f64 {
        // On the way to a jump the person is already where they asked to be.
        if let Some(t) = self.jump.0.want.get() {
            return t;
        }
        // SAFETY: property read.
        let s = unsafe { self.player.currentTime().seconds() };
        if s.is_finite() { s.max(0.0) } else { 0.0 }
    }

    /// The lines of the picture on screen as YouTube names them (a 1920x804 film is 1080p);
    /// 0 until the first picture.
    pub fn shown_lines(&self) -> u32 {
        // SAFETY: property read.
        let size = unsafe { self.item.presentationSize() };
        let (w, h) = (size.width, size.height);
        let lines = if w >= h { h.max(w * 9.0 / 16.0) } else { w };
        lines.round().max(0.0) as u32
    }

    /// 0 until the item knows its length.
    pub fn duration(&self) -> f64 {
        // SAFETY: property read.
        let s = unsafe { self.item.duration().seconds() };
        if s.is_finite() { s.max(0.0) } else { 0.0 }
    }

    pub fn set_live(&self, on: bool) {
        self.live.set(on);
    }

    pub fn is_live(&self) -> bool {
        self.live.get()
    }

    /// For a live stream: the first and last second that can be seeked to.
    pub fn seekable(&self) -> Option<(f64, f64)> {
        use objc2_av_foundation::NSValueAVFoundationExtensions;
        // SAFETY: property reads.
        let (a, b) = unsafe {
            self.item
                .seekableTimeRanges()
                .iter()
                .map(|v| {
                    let r = v.CMTimeRangeValue();
                    (r.start.seconds(), r.start.seconds() + r.duration.seconds())
                })
                .fold((f64::MAX, f64::MIN), |(a, b), (s, e)| (a.min(s), b.max(e)))
        };
        (a.is_finite() && b.is_finite() && b > a).then_some((a, b))
    }

    /// Seconds behind the live edge (0 when at it or when not live).
    pub fn behind(&self) -> f64 {
        match self.seekable() {
            Some((_, end)) if self.live.get() => (end - self.position()).max(0.0),
            _ => 0.0,
        }
    }

    /// Jump to the live edge.
    pub fn go_live(&self) {
        if let Some((_, end)) = self.seekable() {
            // SAFETY: plain call.
            unsafe { self.player.seekToTime(CMTime::with_seconds(end, 600)) };
        }
    }

    /// Width over height of the picture, once it shows.
    pub fn shape(&self) -> Option<f64> {
        // SAFETY: property reads.
        let z = unsafe { self.layer.videoRect() }.size;
        (z.width > 0.0 && z.height > 0.0).then(|| z.width / z.height)
    }

    pub fn is_playing(&self) -> bool {
        // SAFETY: property read.
        unsafe { self.player.timeControlStatus() != AVPlayerTimeControlStatus::Paused }
    }

    pub fn ended(&self) -> bool {
        let d = self.duration();
        d > 0.0 && self.position() >= d - 0.5 && !self.is_playing_media()
    }

    fn is_playing_media(&self) -> bool {
        // SAFETY: property read.
        unsafe {
            self.player.rate() > 0.0
                && self.player.timeControlStatus() == AVPlayerTimeControlStatus::Playing
        }
    }

    pub fn toggle(&self) {
        // SAFETY: plain calls.
        unsafe {
            if self.is_playing() {
                self.player.pause();
            } else {
                self.player.play();
            }
        }
    }

    pub fn seek_to(&self, secs: f64) {
        self.jump_to(secs, 0.0);
    }

    /// A click on the timeline or 0 to 9: the nearest picture that can show at once.
    pub fn seek_near(&self, secs: f64) {
        self.jump_to(secs, NEAR);
    }

    fn jump_to(&self, secs: f64, slack: f64) {
        let d = self.duration();
        let t = if self.live.get() {
            // Never outside what can be rewound; a stream without a range yet stays put.
            match self.seekable() {
                Some((a, b)) => secs.clamp(a, b),
                None => return,
            }
        } else if d > 0.0 {
            secs.clamp(0.0, d)
        } else {
            secs.max(0.0)
        };
        self.jump.to(&self.player, &self.item, t, slack);
        // A short buffer lets the picture start at once; `tick` makes it long again.
        self.buffer.set(BUFFER_JUMP);
        self.began.set(t);
        // SAFETY: plain property write on the main thread.
        unsafe { self.item.setPreferredForwardBufferDuration(BUFFER_JUMP) };
        #[cfg(feature = "test-hooks")]
        self.watch_jump(t);
    }

    pub fn play(&self) {
        // SAFETY: plain call.
        unsafe { self.player.play() };
    }

    pub fn pause(&self) {
        // SAFETY: plain call.
        unsafe { self.player.pause() };
    }

    /// Playback rate: 0 while paused.
    pub fn rate(&self) -> f64 {
        // SAFETY: property read.
        f64::from(unsafe { self.player.rate() })
    }

    pub fn is_ready(&self) -> bool {
        // SAFETY: property read.
        unsafe { self.item.status() == AVPlayerItemStatus::ReadyToPlay }
    }

    pub fn is_failed(&self) -> bool {
        // SAFETY: property read.
        unsafe { self.item.status() == AVPlayerItemStatus::Failed }
    }

    #[allow(deprecated)] // asset is ready when checked; matches `legible()`
    pub fn has_video(&self) -> bool {
        // SAFETY: reading video tracks on the main thread from the item's asset.
        unsafe {
            AVMediaTypeVideo.is_none_or(|mt| !self.item.asset().tracksWithMediaType(mt).is_empty())
        }
    }

    #[allow(deprecated)] // the async loader needs a callback; the item is ready by now
    fn legible(&self) -> Option<Retained<AVMediaSelectionGroup>> {
        // SAFETY: reads from the item's asset, only called once the item is ready.
        unsafe {
            let c = AVMediaCharacteristicLegible?;
            self.item
                .asset()
                .mediaSelectionGroupForMediaCharacteristic(c)
        }
    }

    /// Names of the caption tracks in the stream (empty if it has none). Needs `is_ready`.
    pub fn captions(&self) -> Vec<String> {
        // SAFETY: property reads.
        unsafe {
            self.legible()
                .map(|g| {
                    g.options()
                        .iter()
                        .map(|o| o.displayName().to_string())
                        .collect()
                })
                .unwrap_or_default()
        }
    }

    /// Index of the caption track on screen, `None` when off.
    pub fn caption_selected(&self) -> Option<usize> {
        // SAFETY: property reads.
        unsafe {
            let g = self.legible()?;
            let cur = self
                .item
                .currentMediaSelection()
                .selectedMediaOptionInMediaSelectionGroup(&g)?;
            g.options().iter().position(|o| o == cur)
        }
    }

    /// The language (as the system names it, "en_US") of the caption track on screen.
    pub fn caption_language(&self) -> Option<String> {
        // SAFETY: property reads.
        unsafe {
            let g = self.legible()?;
            let cur = self
                .item
                .currentMediaSelection()
                .selectedMediaOptionInMediaSelectionGroup(&g)?;
            cur.locale().map(|l| l.localeIdentifier().to_string())
        }
    }

    /// Show caption track `i`, or turn captions off.
    pub fn set_caption(&self, i: Option<usize>) {
        // SAFETY: plain calls with an option taken from the same group.
        unsafe {
            let Some(g) = self.legible() else {
                if i.is_none() {
                    crate::captions::selection(&self.item, false);
                }
                return;
            };
            let opt = i.and_then(|i| g.options().iter().nth(i));
            if i.is_none() || opt.is_some() {
                self.item
                    .selectMediaOption_inMediaSelectionGroup(opt.as_deref(), &g);
                crate::captions::selection(&self.item, opt.is_some());
            }
        }
    }

    pub fn seek_by(&self, delta: f64) {
        self.seek_to(self.position() + delta);
    }

    /// The window is hidden: no picture is drawn (the layer lets go of the player) and the
    /// stream drops to 360p; audio goes on.
    pub fn set_visible(&self, visible: bool) {
        // SAFETY: plain property writes on the main thread.
        unsafe {
            self.layer
                .setPlayer(if visible { Some(&self.player) } else { None });
            if self._loader.is_some() {
                let lines = if visible { self.lines.get() } else { 360 };
                let l = f64::from(lines);
                self.item
                    .setPreferredMaximumResolution(CGSize::new(l * 16.0 / 9.0, l));
            }
        }
    }

    /// The picture got bigger or smaller: ask for a stream that fits (docs/ui-build-2.md).
    pub fn fit_lines(&self, lines: u32) {
        if self._loader.is_none() {
            return;
        }
        let old = self.lines.get();
        if lines.abs_diff(old) * 10 < old {
            return;
        }
        self.lines.set(lines);
        if self.layer_visible() {
            let l = f64::from(lines);
            // SAFETY: plain property write on the main thread.
            unsafe {
                self.item
                    .setPreferredMaximumResolution(CGSize::new(l * 16.0 / 9.0, l));
            }
        }
    }

    fn layer_visible(&self) -> bool {
        // SAFETY: property read on the main thread.
        MainThreadMarker::new().is_some_and(|m| unsafe { self.layer.player(m) }.is_some())
    }

    pub fn volume(&self) -> f32 {
        prefs().volume
    }

    pub fn muted(&self) -> bool {
        // SAFETY: property read.
        unsafe { self.player.isMuted() }
    }

    pub fn set_muted(&self, m: bool) {
        // SAFETY: plain call.
        unsafe { self.player.setMuted(m) };
        remember(|p| p.muted = m, "player_muted", |p| p.muted.to_string());
    }

    /// Speed for now and for every later play; a paused video stays paused.
    pub fn set_speed(&self, r: f32) {
        remember(|p| p.speed = r, "", |_| String::new());
        // SAFETY: plain calls.
        unsafe {
            self.player.setDefaultRate(r);
            if self.is_playing() {
                self.player.setRate(r);
            }
        }
    }

    pub fn speed(&self) -> f64 {
        // SAFETY: property read.
        f64::from(unsafe { self.player.defaultRate() })
    }

    /// One frame back or forward (only while paused). A stream that cannot step gets a
    /// 1/30 s seek instead.
    pub fn step_frame(&self, dir: i32) {
        // SAFETY: property reads and a plain call.
        unsafe {
            let can = if dir < 0 {
                self.item.canStepBackward()
            } else {
                self.item.canStepForward()
            };
            if can {
                self.item.stepByCount(dir.signum() as isize);
                return;
            }
        }
        self.seek_by(f64::from(dir.signum()) / 30.0);
    }

    /// The layer has a video frame to show.
    pub fn ready_for_display(&self) -> bool {
        // SAFETY: property read on the main thread.
        unsafe { self.layer.isReadyForDisplay() }
    }

    pub fn set_volume(&self, v: f32) {
        let level = v.clamp(0.0, 1.0) * self.gain;
        match self.sound.borrow().as_ref() {
            Some(s) => s.set_volume(level),
            // SAFETY: plain call.
            None => unsafe { self.player.setVolume(level) },
        }
        remember(
            |p| p.volume = v.clamp(0.0, 1.0),
            "player_volume",
            |p| p.volume.to_string(),
        );
    }

    /// The sound at `fade` (0 to 1) of the chosen volume, without changing that volume: the
    /// sleep timer's fade-out.
    pub fn set_fade(&self, fade: f32) {
        let level = prefs().volume * fade.clamp(0.0, 1.0) * self.gain;
        match self.sound.borrow().as_ref() {
            Some(s) => s.set_volume(level),
            // SAFETY: plain call.
            None => unsafe { self.player.setVolume(level) },
        }
    }

    /// Test builds: is the layer ready to display, and the width, height and mean of the
    /// bytes of the frame the player is on (a black picture reads near 0).
    #[cfg(feature = "test-hooks")]
    pub fn frame_probe(&self) -> String {
        use objc2_core_video::*;
        // SAFETY: reads of a frame the output hands over; the buffer is locked while read.
        unsafe {
            let ready = self.layer.isReadyForDisplay();
            let t = self
                .probe
                .itemTimeForHostTime(objc2_quartz_core::CACurrentMediaTime());
            let Some(buf) = self
                .probe
                .copyPixelBufferForItemTime_itemTimeForDisplay(t, std::ptr::null_mut())
            else {
                return format!("ready_for_display={ready} no frame yet");
            };
            CVPixelBufferLockBaseAddress(&buf, CVPixelBufferLockFlags::ReadOnly);
            let (w, h, bpr) = (
                CVPixelBufferGetWidth(&buf),
                CVPixelBufferGetHeight(&buf),
                CVPixelBufferGetBytesPerRow(&buf),
            );
            let base = CVPixelBufferGetBaseAddress(&buf).cast::<u8>();
            let (mut sum, mut n) = (0u64, 0u64);
            if !base.is_null() {
                for y in (0..h).step_by(16) {
                    for x in (0..w * 4).step_by(64) {
                        sum += u64::from(*base.add(y * bpr + x));
                        n += 1;
                    }
                }
            }
            CVPixelBufferUnlockBaseAddress(&buf, CVPixelBufferLockFlags::ReadOnly);
            format!(
                "ready_for_display={ready} frame={w}x{h} mean_byte={}",
                sum.checked_div(n).unwrap_or(0)
            )
        }
    }

    pub fn stalls(&self) -> u32 {
        self.stalls.get()
    }

    #[cfg(feature = "test-hooks")]
    /// Forward buffer in seconds, for diagnostics.
    pub fn buffer(&self) -> f64 {
        self.buffer.get()
    }

    /// Seconds buffered ahead of the position.
    pub fn buffered_ahead(&self) -> f64 {
        use objc2_av_foundation::NSValueAVFoundationExtensions;
        // SAFETY: property reads.
        unsafe {
            let pos = self.position();
            self.item
                .loadedTimeRanges()
                .iter()
                .map(|v| {
                    let r = v.CMTimeRangeValue();
                    r.start.seconds() + r.duration.seconds() - pos
                })
                .fold(0.0, f64::max)
        }
    }

    /// Call about once a second. If playback is waiting and the position has not moved
    /// for 3 ticks, kick it with `playImmediatelyAtRate`: AVPlayer's refill check can wait
    /// on a timebase that stopped (spike 1, "3-second freeze").
    pub fn tick(&self) -> bool {
        // A jump whose end was never reported must not hold the clock still.
        let lost = self
            .jump
            .0
            .since
            .get()
            .is_some_and(|t| t.elapsed().as_secs() >= 4);
        if lost && self.is_playing_media() {
            self.jump.0.want.set(None);
            self.jump.0.going.set(None);
            self.jump.0.since.set(None);
        }
        let pos = self.position();
        #[cfg(feature = "test-hooks")]
        if std::env::var_os("MICA_TEST_QUALITY").is_some() {
            self.log_quality(pos);
            self.log_access(pos);
        }
        if self._loader.is_some()
            && self.buffer.get() < BUFFER_STEADY
            && pos > self.began.get() + 8.0
            && !self.is_live()
        {
            self.buffer.set(BUFFER_STEADY);
            // SAFETY: plain property write on the main thread.
            unsafe { self.item.setPreferredForwardBufferDuration(BUFFER_STEADY) };
        }
        // SAFETY: property read and plain call.
        unsafe {
            let waiting = self.player.timeControlStatus()
                == AVPlayerTimeControlStatus::WaitingToPlayAtSpecifiedRate;
            let (last, n) = self.stuck.get();
            let n = if waiting && (pos - last).abs() < 0.05 {
                n + 1
            } else {
                0
            };
            self.stuck.set((pos, n));
            if n >= 3 {
                self.player.playImmediatelyAtRate(1.0);
                self.stuck.set((pos, 0));
                return true;
            }
        }
        false
    }
}

#[cfg(feature = "test-hooks")]
impl Player {
    /// How long after a jump the picture moves again.
    fn watch_jump(&self, to: f64) {
        if std::env::var_os("MICA_TEST_QUALITY").is_none() {
            return;
        }
        let began = std::time::Instant::now();
        let (player, item, probe) = (self.player.clone(), self.item.clone(), self.probe.clone());
        let frames = Cell::new(0);
        let first = Cell::new(None::<u128>);
        let waited = Cell::new(0u32);
        let block = RcBlock::new(move |t: NonNull<NSTimer>| {
            // SAFETY: property reads on the main thread; the timer is the block's own.
            unsafe {
                let now = item.currentTime();
                let playing = player.timeControlStatus() == AVPlayerTimeControlStatus::Playing;
                let ms = began.elapsed().as_millis();
                if first.get().is_none() {
                    if playing
                        && now.seconds() > to - 12.0
                        && probe.hasNewPixelBufferForItemTime(now)
                    {
                        let _ = probe.copyPixelBufferForItemTime_itemTimeForDisplay(
                            now,
                            std::ptr::null_mut(),
                        );
                        frames.set(frames.get() + 1);
                    }
                    if frames.get() >= 3 {
                        first.set(Some(ms));
                    }
                } else if !playing {
                    waited.set(waited.get() + 1);
                }
                let done = first.get().is_some_and(|f| ms > f + 12_000);
                if done || ms > 30_000 {
                    eprintln!(
                        "jump: to={to:.0} moving after {} ms, then waited {} ms in 12 s, at {:.1}, lines {}",
                        first.get().map_or(-1, |f| f as i128),
                        waited.get() * 8,
                        now.seconds(),
                        item.presentationSize().height
                    );
                    t.as_ref().invalidate();
                }
            }
        });
        // SAFETY: the block only reads main-thread state.
        unsafe { NSTimer::scheduledTimerWithTimeInterval_repeats_block(0.008, true, &block) };
    }

    pub fn test_stalls(&self) {
        self.stalls.set(STALLS_FOR_LOW);
    }

    pub fn test_dip(&self, bits: f64) {
        // SAFETY: plain property write on the main thread.
        unsafe { self.item.setPreferredPeakBitRate(bits) };
    }

    /// `MICA_TEST_QUALITY=1`: every 10 s, dropped frames and stalls from the access log and
    /// the size on screen.
    fn log_access(&self, pos: f64) {
        thread_local!(static AT: Cell<Option<std::time::Instant>> = const { Cell::new(None) });
        if AT.get().is_some_and(|t| t.elapsed().as_secs() < 10) {
            return;
        }
        AT.set(Some(std::time::Instant::now()));
        // SAFETY: property reads on the main thread.
        unsafe {
            let size = self.item.presentationSize();
            let Some(log) = self.item.accessLog() else {
                return;
            };
            let events = log.events();
            let dropped: isize = events.iter().map(|e| e.numberOfDroppedVideoFrames()).sum();
            let stalls: isize = events.iter().map(|e| e.numberOfStalls()).sum();
            let last = events.lastObject();
            eprintln!(
                "access: pos={pos:.0} size={}x{} dropped={dropped} stalls={stalls} events={} indicated={:.1} observed={:.1} switch={:.1} segs={:.0}s mb={:.0} xfer={:.1}s status={}",
                size.width,
                size.height,
                events.len(),
                last.as_ref().map_or(0.0, |e| e.indicatedBitrate() / 1e6),
                last.as_ref().map_or(0.0, |e| e.observedBitrate() / 1e6),
                last.as_ref().map_or(0.0, |e| e.switchBitrate() / 1e6),
                last.as_ref()
                    .map_or(0.0, |e| e.segmentsDownloadedDuration()),
                last.as_ref().map_or(0, |e| e.numberOfBytesTransferred()) as f64 / 1e6,
                last.as_ref().map_or(0.0, |e| e.transferDuration()),
                self.player.timeControlStatus().0
            );
        }
    }

    /// `MICA_TEST_QUALITY=1`: what is on screen and what the player thinks of the network.
    fn log_quality(&self, pos: f64) {
        thread_local!(static LAST: Cell<(f64, u32)> = const { Cell::new((-9.0, 0)) });
        // SAFETY: property reads on the main thread.
        let (lines, log) = unsafe {
            (
                self.item.presentationSize().height as u32,
                self.item.accessLog(),
            )
        };
        let (at, was) = LAST.get();
        if lines == was && (pos - at).abs() < 10.0 {
            return;
        }
        LAST.set((pos, lines));
        // SAFETY: property reads on the main thread.
        let net = log
            .and_then(|l| unsafe { l.events() }.lastObject())
            .map(|e| unsafe {
                format!(
                    "indicated {:.1} observed {:.1} Mbit/s",
                    e.indicatedBitrate() / 1e6,
                    e.observedBitrate() / 1e6
                )
            });
        eprintln!(
            "quality: pos={pos:.0} shows={lines} asks={} stalls={} buffer={} {}",
            self.lines.get(),
            self.stalls.get(),
            self.buffer.get(),
            net.unwrap_or_default()
        );
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        // SAFETY: tears down what `new` set up, in the order plan §7 gives.
        unsafe {
            NSNotificationCenter::defaultCenter().removeObserver(self.stall_obs.as_ref());
            self.player.pause();
            self.player.replaceCurrentItemWithPlayerItem(None);
            self.layer.setPlayer(None);
            crate::zoom::detach(&self.layer);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const M: &str = "#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=300000,RESOLUTION=256x144\nhttps://a/low\n#EXT-X-STREAM-INF:BANDWIDTH=5000000,RESOLUTION=1920x1080\nhttps://a/hi\n";

    #[test]
    fn exact_skips_may_land_a_little_late_but_only_for_far_jumps() {
        assert_eq!(how_late(0.0, 4.0), 1.0);
        assert_eq!(how_late(0.0, -20.0), 5.0);
        assert_eq!(how_late(0.0, 120.0), LATER_MAX);
        assert_eq!(how_late(NEAR, 120.0), NEAR);
    }

    #[test]
    fn auto_leaves_the_lowest_sizes_out_only_when_there_are_others() {
        let s = without_low(M, 480);
        assert!(s.contains("a/hi") && !s.contains("a/low") && s.starts_with("#EXTM3U"));
        let only_low = M.replace("1920x1080", "640x360");
        assert_eq!(without_low(&only_low, 480), only_low);
        let no_size = M.replace(",RESOLUTION=256x144", "");
        assert!(without_low(&no_size, 480).contains("a/low"));
    }

    #[test]
    fn best_variant_comes_first() {
        let s = best_first(M, false);
        assert!(s.find("a/hi").unwrap() < s.find("a/low").unwrap());
        assert!(s.starts_with("#EXTM3U\n"));
    }

    #[test]
    fn fixed_keeps_only_the_best() {
        let s = best_first(M, true);
        assert!(s.contains("a/hi") && !s.contains("a/low"));
    }

    #[test]
    fn prepare_with_audio_only_keeps_aac_rendition_only() {
        let master = concat!(
            "#EXTM3U\n",
            "#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"a1\",NAME=\"English\",DEFAULT=YES,URI=\"https://manifest.googlevideo.com/audio.m3u8\"\n",
            "#EXT-X-STREAM-INF:BANDWIDTH=2000000,RESOLUTION=1280x720,CODECS=\"avc1.4d401f,mp4a.40.2\",AUDIO=\"a1\"\n",
            "https://manifest.googlevideo.com/video.m3u8\n",
        );
        let out = prepare_with(master, Height::Auto, false, true).expect("audio only master");
        assert!(out.contains("https://manifest.googlevideo.com/audio.m3u8"));
        assert!(!out.contains("https://manifest.googlevideo.com/video.m3u8"));
        assert!(!out.contains("RESOLUTION="));
    }

    #[test]
    fn hls_loader_dispatches_master_video_and_audio_paths() {
        let m = HlsManifests {
            master: b"master".to_vec(),
            video: Some(b"video".to_vec()),
            audio: Some(b"audio".to_vec()),
        };
        assert_eq!(
            hls_resource_body(&m, "/master.m3u8"),
            Some(b"master".as_slice())
        );
        assert_eq!(hls_resource_body(&m, ""), Some(b"master".as_slice()));
        assert_eq!(
            hls_resource_body(&m, "/video.m3u8"),
            Some(b"video".as_slice())
        );
        assert_eq!(
            hls_resource_body(&m, "/audio.m3u8"),
            Some(b"audio".as_slice())
        );
        assert_eq!(hls_resource_body(&m, "/other.m3u8"), None);

        let remote_only = HlsManifests {
            master: b"master".to_vec(),
            video: None,
            audio: None,
        };
        assert_eq!(
            hls_resource_body(&remote_only, "/master.m3u8"),
            Some(b"master".as_slice())
        );
        assert_eq!(hls_resource_body(&remote_only, "/video.m3u8"), None);
        assert_eq!(hls_resource_body(&remote_only, "/audio.m3u8"), None);
    }
}
