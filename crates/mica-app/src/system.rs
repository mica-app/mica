//! The system side of playback: picture in picture, Now Playing and the media keys.
//! Everything runs on the main thread, next to `playback.rs`.

use std::cell::RefCell;
use std::ptr::NonNull;
use std::time::Instant;

use block2::RcBlock;
use dispatch2::DispatchQueue;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, Bool, ProtocolObject};
use objc2::{AnyThread, MainThreadMarker, MainThreadOnly, define_class};
use objc2_app_kit::NSImage;
use objc2_av_foundation::AVPlayerLayer;
use objc2_av_kit::{AVPictureInPictureController, AVPictureInPictureControllerDelegate};
use objc2_core_foundation::CGSize;
use objc2_foundation::*;
use objc2_media_player::*;

use crate::guard;
use crate::player::Player;

define_class!(
    /// Delegate of the picture in picture controller.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "MicaPipDelegate"]
    struct PipDelegate;

    unsafe impl NSObjectProtocol for PipDelegate {}

    unsafe impl AVPictureInPictureControllerDelegate for PipDelegate {
        #[unsafe(method(pictureInPictureControllerDidStopPictureInPicture:))]
        fn did_stop(&self, _c: &AVPictureInPictureController) {
            guard(pip_closed)
        }

        #[unsafe(method(pictureInPictureController:failedToStartPictureInPictureWithError:))]
        fn failed(&self, _c: &AVPictureInPictureController, e: &NSError) {
            eprintln!(
                "mica: picture in picture failed to start (code {})",
                e.code()
            );
        }

        #[unsafe(method(pictureInPictureController:restoreUserInterfaceForPictureInPictureStopWithCompletionHandler:))]
        fn restore(
            &self,
            _c: &AVPictureInPictureController,
            done: &block2::DynBlock<dyn Fn(Bool)>,
        ) {
            guard(crate::playback::pip_restore);
            done.call((Bool::YES,));
        }
    }
);

/// A picture in picture controller on the player's layer.
pub(crate) struct Pip {
    ctrl: Retained<AVPictureInPictureController>,
    _delegate: Retained<PipDelegate>,
}

impl Pip {
    pub fn new(mtm: MainThreadMarker, layer: &AVPlayerLayer) -> Option<Pip> {
        // SAFETY: AVKit calls on the main thread; the delegate outlives the controller.
        unsafe {
            if !AVPictureInPictureController::isPictureInPictureSupported() {
                return None;
            }
            let ctrl = AVPictureInPictureController::initWithPlayerLayer(
                AVPictureInPictureController::alloc(),
                layer,
            )?;
            let delegate: Retained<PipDelegate> = objc2::msg_send![PipDelegate::alloc(mtm), init];
            ctrl.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
            Some(Pip {
                ctrl,
                _delegate: delegate,
            })
        }
    }

    pub fn active(&self) -> bool {
        // SAFETY: property read.
        unsafe { self.ctrl.isPictureInPictureActive() }
    }

    pub fn possible(&self) -> bool {
        // SAFETY: property read.
        unsafe { self.ctrl.isPictureInPicturePossible() }
    }

    pub fn start(&self) {
        // SAFETY: plain call.
        unsafe { self.ctrl.startPictureInPicture() };
    }

    pub fn stop(&self) {
        // SAFETY: plain call.
        unsafe { self.ctrl.stopPictureInPicture() };
    }
}

/// The player kept alive in picture in picture after the Watch page was left.
pub(crate) struct Held {
    pub player: Player,
    pub pip: Pip,
    pub id: String,
    pub next: Option<String>,
}

thread_local! {
    static HELD: RefCell<Option<Held>> = const { RefCell::new(None) };
    static HELD_TIMER: RefCell<Option<Retained<NSTimer>>> = const { RefCell::new(None) };
    static NP: RefCell<Np> = const { RefCell::new(Np::new()) };
}

pub(crate) fn hold(h: Held) {
    HELD.with_borrow_mut(|x| *x = Some(h));
    // The Watch page's timer is gone; keep Now Playing right when the PiP window's own
    // buttons pause or seek.
    let block = RcBlock::new(|_t: NonNull<NSTimer>| {
        guard(|| {
            with_held(|h| {
                if let Some(to) = crate::sponsor::skip_headless(h.player.position()) {
                    h.player.seek_to(to);
                }
                sync(&h.player);
            });
        })
    });
    // SAFETY: the block only touches main-thread state; the timer is invalidated in `take_held`.
    let timer = unsafe { NSTimer::scheduledTimerWithTimeInterval_repeats_block(1.0, true, &block) };
    HELD_TIMER.with_borrow_mut(|t| *t = Some(timer));
}

pub(crate) fn take_held() -> Option<Held> {
    if let Some(t) = HELD_TIMER.with_borrow_mut(Option::take) {
        t.invalidate();
    }
    HELD.with_borrow_mut(Option::take)
}

pub(crate) fn with_held<R>(f: impl FnOnce(&Held) -> R) -> Option<R> {
    HELD.with_borrow(|h| h.as_ref().map(f))
}

pub(crate) fn pip_held() -> bool {
    with_held(|_| ()).is_some()
}

pub(crate) fn pip_active() -> bool {
    with_held(|h| h.pip.active()).unwrap_or(false)
}

/// The PiP window was closed or returned: tear a held player down.
fn pip_closed() {
    if let Some(h) = take_held() {
        crate::playback::save_progress(&h.id, &h.player);
        drop(h);
        // A restore may already have started the next player; it owns the keys and skipping.
        if !crate::playback::has_player() {
            crate::sponsor::end();
            teardown();
        }
        crate::release_free_memory_soon();
    }
}

/// What Now Playing currently shows, to publish only when something changed.
struct Published {
    playing: bool,
    duration: f64,
    pos: f64,
    at: Instant,
}

struct Np {
    id: String,
    title: String,
    channel: String,
    art: Option<Retained<MPMediaItemArtwork>>,
    published: Option<Published>,
    targets: Vec<(Retained<MPRemoteCommand>, Retained<AnyObject>)>,
}

impl Np {
    const fn new() -> Np {
        Np {
            id: String::new(),
            title: String::new(),
            channel: String::new(),
            art: None,
            published: None,
            targets: Vec::new(),
        }
    }
}

/// Title and channel for Now Playing; the artwork arrives a moment later.
pub(crate) fn set_meta(id: &str, title: &str, channel: &str) {
    NP.with_borrow_mut(|n| {
        n.id = id.to_owned();
        n.title = title.to_owned();
        n.channel = channel.to_owned();
        n.art = None;
        n.published = None;
    });
    let urls: Vec<String> = ["hq720", "hqdefault"]
        .iter()
        .filter_map(|n| crate::images::thumb_url_named(id, n))
        .collect();
    let Some(yt) = crate::yt() else { return };
    let id = id.to_owned();
    crate::runtime().spawn(async move {
        for url in urls {
            if let Ok(bytes) = yt.yt.get_image(&url).await {
                crate::on_main(move |_| set_art(&id, &bytes));
                return;
            }
        }
    });
}

fn set_art(id: &str, bytes: &[u8]) {
    let ok = NP.with_borrow(|n| n.id == id);
    if !ok {
        return;
    }
    let Some(img) = NSImage::initWithData(NSImage::alloc(), &NSData::with_bytes(bytes)) else {
        return;
    };
    // About 512 px wide: the system scales it for the Now Playing widget.
    img.setSize(CGSize::new(512.0, 288.0));
    let size = img.size();
    let block = RcBlock::new(move |_s: CGSize| -> NonNull<NSImage> { NonNull::from(&*img) });
    // SAFETY: the handler returns a pointer to an image the block keeps alive.
    let art = unsafe {
        MPMediaItemArtwork::initWithBoundsSize_requestHandler(
            MPMediaItemArtwork::alloc(),
            size,
            &block,
        )
    };
    NP.with_borrow_mut(|n| {
        n.art = Some(art);
        n.published = None;
    });
    crate::playback::sync_now_playing();
}

fn number(v: f64) -> Retained<NSNumber> {
    NSNumber::new_f64(v)
}

/// Publish title, channel, artwork, duration, elapsed time and rate.
pub(crate) fn publish(p: &Player) {
    let (pos, dur, playing) = (p.position(), p.duration(), p.is_playing());
    NP.with_borrow_mut(|n| {
        let d = NSMutableDictionary::<NSString, AnyObject>::new();
        let set = |k: &NSString, v: &AnyObject| {
            // SAFETY: NSString keys are NSCopying; values are Foundation objects.
            unsafe { d.setObject_forKey(v, ProtocolObject::from_ref(k)) };
        };
        // SAFETY: framework key constants, only read.
        unsafe {
            let title = NSString::from_str(&n.title);
            let channel = NSString::from_str(&n.channel);
            set(MPMediaItemPropertyTitle, &title);
            set(MPMediaItemPropertyArtist, &channel);
            if let Some(a) = &n.art {
                set(MPMediaItemPropertyArtwork, a);
            }
            if dur > 0.0 {
                set(MPMediaItemPropertyPlaybackDuration, &number(dur));
            }
            set(MPNowPlayingInfoPropertyElapsedPlaybackTime, &number(pos));
            set(MPNowPlayingInfoPropertyPlaybackRate, &number(p.rate()));
            set(MPNowPlayingInfoPropertyDefaultPlaybackRate, &number(1.0));
            let center = MPNowPlayingInfoCenter::defaultCenter();
            center.setNowPlayingInfo(Some(&d));
            center.setPlaybackState(if playing {
                MPNowPlayingPlaybackState::Playing
            } else {
                MPNowPlayingPlaybackState::Paused
            });
        }
        n.published = Some(Published {
            playing,
            duration: dur,
            pos,
            at: Instant::now(),
        });
    });
}

/// Called every tick: publishes only when play state or length changed, or the position
/// is not where the system would extrapolate it (a seek from the PiP scrubber).
pub(crate) fn sync(p: &Player) {
    let (pos, dur, playing) = (p.position(), p.duration(), p.is_playing());
    let stale = NP.with_borrow(|n| match &n.published {
        None => true,
        Some(x) => {
            let expect = x.pos
                + if x.playing {
                    x.at.elapsed().as_secs_f64()
                } else {
                    0.0
                };
            x.playing != playing || (x.duration - dur).abs() > 0.5 || (expect - pos).abs() > 2.0
        }
    });
    if stale {
        publish(p);
    }
}

/// Register the media key handlers once per session; they act on whichever player is
/// active (the Watch page's, or the one kept in picture in picture).
pub(crate) fn install() {
    if NP.with_borrow(|n| !n.targets.is_empty()) {
        return;
    }
    // SAFETY: handlers run on the main thread and only touch main-thread state.
    unsafe {
        let c = MPRemoteCommandCenter::sharedCommandCenter();
        let mut targets = Vec::new();
        let mut add = |cmd: Retained<MPRemoteCommand>, f: fn(&MPRemoteCommandEvent) -> bool| {
            let block = RcBlock::new(move |e: NonNull<MPRemoteCommandEvent>| {
                // The system may call from another thread; everything here is main-thread only.
                let mut ok = false;
                let addr = e.as_ptr() as usize;
                let mut run = || {
                    // the event outlives this synchronous handler
                    ok = guard(|| f(&*(addr as *const MPRemoteCommandEvent)))
                };
                if MainThreadMarker::new().is_some() {
                    run();
                } else {
                    DispatchQueue::main().exec_sync(run);
                }
                if ok {
                    MPRemoteCommandHandlerStatus::Success
                } else {
                    MPRemoteCommandHandlerStatus::NoActionableNowPlayingItem
                }
            });
            cmd.setEnabled(true);
            let token = cmd.addTargetWithHandler(&block);
            targets.push((cmd, token));
        };
        add(c.playCommand(), |_| act(|p| p.play()));
        add(c.pauseCommand(), |_| act(|p| p.pause()));
        add(c.togglePlayPauseCommand(), |_| act(Player::toggle));
        add(c.nextTrackCommand(), |_| crate::playback::play_next());
        let (fwd, back) = (c.skipForwardCommand(), c.skipBackwardCommand());
        for cmd in [&fwd, &back] {
            cmd.setPreferredIntervals(&NSArray::from_retained_slice(&[number(10.0)]));
        }
        add(Retained::into_super(fwd), |e| skip_by(e, 1.0));
        add(Retained::into_super(back), |e| skip_by(e, -1.0));
        let seek = Retained::into_super(c.changePlaybackPositionCommand());
        add(seek, |e| {
            let e: &MPChangePlaybackPositionCommandEvent =
                &*(e as *const MPRemoteCommandEvent).cast();
            act(|p| p.seek_to(e.positionTime()))
        });
        NP.with_borrow_mut(|n| n.targets = targets);
    }
}

fn skip_by(e: &MPRemoteCommandEvent, sign: f64) -> bool {
    // SAFETY: only skip commands reach this handler, and they carry skip events.
    let e: &MPSkipIntervalCommandEvent = unsafe { &*(e as *const MPRemoteCommandEvent).cast() };
    // SAFETY: property read.
    let d = unsafe { e.interval() };
    act(|p| p.seek_by(sign * if d > 0.0 { d } else { 10.0 }))
}

/// Run `f` on the active player, then refresh Now Playing.
fn act(f: impl FnOnce(&Player)) -> bool {
    crate::playback::with_player(|p| {
        f(p);
        publish(p);
    })
    .is_some()
}

/// Remove the handlers and clear Now Playing (the player is gone).
pub(crate) fn teardown() {
    let targets = NP.with_borrow_mut(|n| {
        n.published = None;
        n.art = None;
        std::mem::take(&mut n.targets)
    });
    // SAFETY: tokens came from addTargetWithHandler on the same commands.
    unsafe {
        for (cmd, token) in targets {
            cmd.removeTarget(Some(&token));
            cmd.setEnabled(false);
        }
        let center = MPNowPlayingInfoCenter::defaultCenter();
        center.setNowPlayingInfo(None);
        center.setPlaybackState(MPNowPlayingPlaybackState::Stopped);
    }
}

/// What Now Playing shows now, for the test run.
#[cfg(feature = "test-hooks")]
pub(crate) fn describe() -> String {
    // SAFETY: property reads.
    unsafe {
        let center = MPNowPlayingInfoCenter::defaultCenter();
        let info = center.nowPlayingInfo();
        let get = |k: &NSString| {
            info.as_ref()
                .and_then(|d| d.objectForKey(k))
                .map_or("-".to_owned(), |v| {
                    let v: &AnyObject = &v;
                    let desc: Retained<NSString> = objc2::msg_send![v, description];
                    desc.to_string()
                })
        };
        format!(
            "title={} artist={} duration={} elapsed={} rate={} art={} state={} targets={}",
            get(MPMediaItemPropertyTitle),
            get(MPMediaItemPropertyArtist),
            get(MPMediaItemPropertyPlaybackDuration),
            get(MPNowPlayingInfoPropertyElapsedPlaybackTime),
            get(MPNowPlayingInfoPropertyPlaybackRate),
            info.as_ref()
                .is_some_and(|d| d.objectForKey(MPMediaItemPropertyArtwork).is_some()),
            center.playbackState().0,
            NP.with_borrow(|n| n.targets.len()),
        )
    }
}

/// Run what a media key would, through the same handler functions.
#[cfg(feature = "test-hooks")]
pub(crate) fn test_remote(what: &str) -> bool {
    match what {
        "play" => act(Player::play),
        "pause" => act(Player::pause),
        "skip+" => act(|p| p.seek_by(10.0)),
        "next" => crate::playback::play_next(),
        _ => false,
    }
}
