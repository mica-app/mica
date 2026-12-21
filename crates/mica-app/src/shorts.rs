//! The Shorts player: one 9:16 Short at a time with a slide to the next, fed by the list the
//! user came from. Only the current Short plays; the next one is fetched and its player built
//! paused so a swipe starts at once. Everything runs on the main thread.

use std::cell::{Cell, RefCell};
use std::ptr::NonNull;

use mica_yt::YtError;
use mica_yt::feed::{Comment, VideoItem};
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2::{MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::*;
use objc2_foundation::*;
use serde_json::json;

use crate::player::{self, Height, Player};
use crate::theme::*;
use crate::ui::{
    Delegate, FlipView, attributed, flip, label, pill_button, rect, text_button, text_height,
    wrapping,
};
use crate::{data, guard, state};

const PAD_Y: f64 = 20.0;
const RAIL_W: f64 = 150.0;
const PANEL_W: f64 = 360.0;
const GAP: f64 = 16.0;
const SLIDE_S: f64 = 0.22;
const NEAR_END: usize = 3;
const WHITE: u32 = 0xFFFFFF;

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "MicaShortsTarget"]
    struct Target;

    unsafe impl NSObjectProtocol for Target {}

    impl Target {
        #[unsafe(method(shortNext:))]
        fn next(&self, _s: Option<&AnyObject>) {
            guard(|| step(1))
        }
        #[unsafe(method(shortPrev:))]
        fn prev(&self, _s: Option<&AnyObject>) {
            guard(|| step(-1))
        }
        #[unsafe(method(shortToggle:))]
        fn toggle(&self, _s: Option<&AnyObject>) {
            guard(toggle)
        }
        #[unsafe(method(shortLater:))]
        fn later(&self, _s: Option<&AnyObject>) {
            guard(save_later)
        }
        #[unsafe(method(shortCopy:))]
        fn copy(&self, _s: Option<&AnyObject>) {
            guard(copy_link)
        }
        #[unsafe(method(shortComments:))]
        fn comments(&self, _s: Option<&AnyObject>) {
            guard(toggle_comments)
        }
        #[unsafe(method(shortMore:))]
        fn more(&self, _s: Option<&AnyObject>) {
            guard(more_comments)
        }
    }
);

enum St {
    Loading,
    Master(String),
    Ready,
    Failed,
}

struct Slot {
    idx: usize,
    item: VideoItem,
    view: Retained<FlipView>,
    scrim: Retained<FlipView>,
    title: Retained<NSTextField>,
    channel: Retained<NSButton>,
    views: Retained<NSTextField>,
    msg: Retained<NSTextField>,
    skip: Retained<NSButton>,
    state: St,
    player: Option<Player>,
}

struct Panel {
    view: Retained<FlipView>,
    scroll: Retained<NSScrollView>,
    doc: Retained<FlipView>,
    head: Retained<NSTextField>,
    rows: Vec<[Retained<NSTextField>; 3]>,
    more: Retained<NSButton>,
    token: Option<String>,
    for_id: String,
}

struct Anim {
    start: f64,
    dir: f64,
    from: usize,
}

struct Sess {
    cur: usize,
    slots: Vec<Slot>,
    stage: Retained<FlipView>,
    target: Retained<Target>,
    rail: Vec<Retained<NSButton>>,
    panel: Option<Panel>,
    timer: Option<Retained<NSTimer>>,
    key_monitor: Option<Retained<AnyObject>>,
    scroll_monitor: Option<Retained<AnyObject>>,
    hide_obs: Option<Retained<ProtocolObject<dyn NSObjectProtocol>>>,
    muted: bool,
    size: NSSize,
    anim: Option<Anim>,
    accum: f64,
    locked: bool,
    last_scroll: f64,
    ticks: u32,
}

#[derive(Default)]
struct Feed {
    items: Vec<VideoItem>,
    /// `None`: the first search page was not fetched yet.
    token: Option<Option<String>>,
    loading: bool,
}

thread_local! {
    static SESS: RefCell<Option<Sess>> = const { RefCell::new(None) };
    static FEED: RefCell<Feed> = RefCell::new(Feed::default());
    static ACTIVE: Cell<bool> = const { Cell::new(false) };
}

/// A profile switch: the feed the next Shorts opens continues is the old profile's.
pub(crate) fn reset_feed() {
    FEED.with_borrow_mut(|f| *f = Feed::default());
}

#[cfg(test)]
pub(crate) fn test_fill() {
    FEED.with_borrow_mut(|f| f.items.push(VideoItem::default()));
}

#[cfg(test)]
pub(crate) fn test_holds() -> bool {
    FEED.with_borrow(|f| !f.items.is_empty())
}

fn with<R>(f: impl FnOnce(&mut Sess) -> R) -> Option<R> {
    SESS.with_borrow_mut(|s| s.as_mut().map(f))
}

/// Does any Shorts player have sound going.
pub(crate) fn any_playing() -> bool {
    with(|s| {
        s.slots
            .iter()
            .filter_map(|x| x.player.as_ref())
            .any(Player::is_playing)
    })
    .unwrap_or(false)
}

pub(crate) fn active() -> bool {
    ACTIVE.get()
}

/// The list the next `open` continues. Only Shorts go in.
pub(crate) fn set_feed(mut items: Vec<VideoItem>) {
    crate::playlists::drop_hidden(&mut items);
    let mut seen = std::collections::HashSet::new();
    let items: Vec<_> = items
        .into_iter()
        .filter(|v| seen.insert(v.id.clone()))
        .collect();
    FEED.with_borrow_mut(|f| {
        *f = Feed {
            items,
            ..Feed::default()
        }
    });
}

fn new_slot(mtm: MainThreadMarker, idx: usize, item: VideoItem, target: &Target) -> Slot {
    let view = flip(mtm, Some(0x0B0E10), 16.0);
    if let Some(l) = view.layer() {
        l.setMasksToBounds(true);
    }
    view.setHidden(true);
    let hit = text_button(mtm, "", Some(target), sel!(shortToggle:));
    hit.setTransparent(true);
    hit.setAccessibilityLabel(Some(&NSString::from_str(&format!(
        "{}. Pause or play",
        item.title
    ))));
    view.addSubview(&hit);
    let scrim = flip(mtm, None, 0.0);
    scrim.setWantsLayer(true);
    if let Some(l) = scrim.layer() {
        l.setBackgroundColor(Some(&NSColor::colorWithWhite_alpha(0.0, 0.55).CGColor()));
    }
    let title = wrapping(mtm, &item.title, 15.0, true, WHITE, 2);
    let channel = text_button(mtm, &item.channel, None, sel!(openWatchTarget:));
    channel.setAttributedTitle(&attributed(&item.channel, 13.0, true, WHITE));
    match &item.channel_id {
        Some(id) => {
            channel.setIdentifier(Some(&NSString::from_str(&format!("channel:{id}"))));
            channel.setAccessibilityLabel(Some(&NSString::from_str(&format!(
                "Channel {}",
                item.channel
            ))));
        }
        None => channel.setEnabled(false),
    }
    let views = label(mtm, item.views.as_deref().unwrap_or(""), 12.5, false, WHITE);
    for v in [&*title as &NSView, &channel, &views] {
        scrim.addSubview(v);
    }
    view.addSubview(&scrim);
    let msg = label(mtm, "This Short can't play.", 14.0, true, WHITE);
    msg.setAlignment(NSTextAlignment::Center);
    msg.setHidden(true);
    let skip = pill_button(mtm, "Skip", Some(target), sel!(shortNext:), false);
    skip.setHidden(true);
    view.addSubview(&msg);
    view.addSubview(&skip);
    Slot {
        idx,
        item,
        view,
        scrim,
        title,
        channel,
        views,
        msg,
        skip,
        state: St::Loading,
        player: None,
    }
}

/// Show the Shorts screen for `id`, continuing `FEED`.
pub(crate) fn open(d: &Delegate, id: &str) {
    stop();
    // A video kept in the corner must not play under Shorts.
    crate::playback::stop();
    crate::playback::end_held_now();
    let mtm = d.mtm();
    let idx = FEED.with_borrow_mut(|f| {
        if let Some(i) = f.items.iter().position(|v| v.id == id) {
            i
        } else {
            f.items.insert(
                0,
                VideoItem {
                    id: id.to_owned(),
                    short: true,
                    ..Default::default()
                },
            );
            0
        }
    });
    let v = d.views();
    let stage = flip(mtm, Some(pal().bg), 0.0);
    // SAFETY: `init` on a freshly allocated object of this class.
    let target: Retained<Target> = unsafe { msg_send![Target::alloc(mtm), init] };
    let rail: Vec<_> = [
        ("↑ Previous", sel!(shortPrev:)),
        ("↓ Next", sel!(shortNext:)),
        ("Watch later", sel!(shortLater:)),
        ("Copy link", sel!(shortCopy:)),
        ("Comments", sel!(shortComments:)),
    ]
    .into_iter()
    .map(|(t, a)| {
        let b = pill_button(mtm, t, Some(&target), a, false);
        b.setAccessibilityLabel(Some(&NSString::from_str(match t {
            "↑ Previous" => "Previous Short",
            "↓ Next" => "Next Short",
            other => other,
        })));
        stage.addSubview(&b);
        b
    })
    .collect();
    let size = v.watch_scroll.contentSize();
    let timer = {
        let block = block2::RcBlock::new(|_t: NonNull<NSTimer>| guard(tick));
        // SAFETY: the block only touches main-thread state; the timer is invalidated in `stop`.
        Some(unsafe { NSTimer::scheduledTimerWithTimeInterval_repeats_block(0.5, true, &block) })
    };
    let keys = block2::RcBlock::new(|e: NonNull<NSEvent>| -> *mut NSEvent {
        // SAFETY: AppKit passes a valid event for the call.
        let ev = unsafe { e.as_ref() };
        if guard(|| on_key(ev)) {
            std::ptr::null_mut()
        } else {
            e.as_ptr()
        }
    });
    let wheel = block2::RcBlock::new(|e: NonNull<NSEvent>| -> *mut NSEvent {
        // SAFETY: AppKit passes a valid event for the call.
        let ev = unsafe { e.as_ref() };
        if guard(|| on_scroll(ev)) {
            std::ptr::null_mut()
        } else {
            e.as_ptr()
        }
    });
    // SAFETY: handlers return the event or null; tokens are removed in `stop`.
    let (key_monitor, scroll_monitor) = unsafe {
        (
            NSEvent::addLocalMonitorForEventsMatchingMask_handler(NSEventMask::KeyDown, &keys),
            NSEvent::addLocalMonitorForEventsMatchingMask_handler(NSEventMask::ScrollWheel, &wheel),
        )
    };
    let hide = block2::RcBlock::new(|_n: NonNull<NSNotification>| {
        guard(|| {
            if !state::get::<mica_core::settings::BackgroundPlay>() {
                with(|s| {
                    for p in s.slots.iter().filter_map(|x| x.player.as_ref()) {
                        if p.is_playing() {
                            p.toggle();
                        }
                    }
                });
            }
        })
    });
    // SAFETY: the block only touches main-thread state; the token is removed in `stop`.
    let hide_obs = unsafe {
        NSNotificationCenter::defaultCenter().addObserverForName_object_queue_usingBlock(
            Some(NSWindowDidMiniaturizeNotification),
            v.watch_scroll.window().as_deref().map(|w| w as &AnyObject),
            Some(&NSOperationQueue::mainQueue()),
            &hide,
        )
    };
    v.watch_scroll.setDocumentView(Some(&stage));
    v.watch_scroll
        .setVerticalScrollElasticity(NSScrollElasticity::None);
    v.watch_scroll.setHasVerticalScroller(false);
    v.watch_scroll.setHidden(false);
    ACTIVE.set(true);
    SESS.with_borrow_mut(|s| {
        *s = Some(Sess {
            cur: idx,
            slots: Vec::new(),
            stage,
            target,
            rail,
            panel: None,
            timer,
            key_monitor,
            scroll_monitor,
            hide_obs: Some(hide_obs),
            muted: false,
            size,
            anim: None,
            accum: 0.0,
            locked: false,
            last_scroll: 0.0,
            ticks: 0,
        })
    });
    ensure_slots(mtm);
    arrive(mtm);
    relayout(size);
}

/// Leave the screen: players, monitors and views go.
pub(crate) fn stop() {
    ACTIVE.set(false);
    let Some(mut s) = SESS.with_borrow_mut(Option::take) else {
        return;
    };
    if let Some(t) = s.timer.take() {
        t.invalidate();
    }
    for m in [s.key_monitor.take(), s.scroll_monitor.take()]
        .into_iter()
        .flatten()
    {
        // SAFETY: tokens came from addLocalMonitor.
        unsafe { NSEvent::removeMonitor(&m) };
    }
    if let Some(o) = s.hide_obs.take() {
        // SAFETY: observer token from addObserverForName.
        unsafe { NSNotificationCenter::defaultCenter().removeObserver(o.as_ref()) };
    }
    s.slots.clear();
    s.stage.removeFromSuperview();
    crate::release_free_memory_soon();
}

/// Slots for the current Short and the next; everything else is released.
fn ensure_slots(mtm: MainThreadMarker) {
    let mut fetch_ids = Vec::new();
    with(|s| {
        let keep = [s.cur, s.cur + 1];
        s.slots.retain(|sl| {
            keep.contains(&sl.idx) || s.anim.as_ref().is_some_and(|a| a.from == sl.idx)
        });
        for i in keep {
            if s.slots.iter().any(|sl| sl.idx == i) {
                continue;
            }
            let Some(item) = FEED.with_borrow(|f| f.items.get(i).cloned()) else {
                continue;
            };
            let slot = new_slot(mtm, i, item, &s.target);
            s.stage.addSubview(&slot.view);
            fetch_ids.push((i, slot.item.id.clone()));
            s.slots.push(slot);
        }
        // Keep the stage's rail above the cards.
        for b in &s.rail {
            s.stage.addSubview(b);
        }
    });
    for (i, id) in fetch_ids {
        crate::runtime().spawn(async move {
            let r = data::playable_master(&id).await;
            crate::on_main(move |d| master_arrived(d.mtm(), i, &id, r));
        });
    }
    maybe_load_more();
}

fn master_arrived(mtm: MainThreadMarker, idx: usize, id: &str, r: Result<String, YtError>) {
    let built = with(|s| {
        let cur = s.cur;
        let muted = s.muted;
        let sl = s
            .slots
            .iter_mut()
            .find(|x| x.idx == idx && x.item.id == id)?;
        let master = match r.and_then(|raw| player::prepare(&raw, Height::Fixed(720), true)) {
            Ok(m) => m,
            Err(e) => {
                eprintln!("mica: Short can't play: {}", data::err_kind(&e));
                sl.state = St::Failed;
                return Some(());
            }
        };
        sl.state = St::Master(master);
        let _ = (cur, muted);
        Some(())
    })
    .flatten();
    if built.is_some() {
        build_player(mtm, idx);
        with(relayout_now);
    }
}

/// Make the player from a fetched master; the current one plays, the next waits paused.
fn build_player(mtm: MainThreadMarker, idx: usize) {
    with(|s| {
        let (cur, muted) = (s.cur, s.muted);
        let Some(sl) = s.slots.iter_mut().find(|x| x.idx == idx) else {
            return;
        };
        let St::Master(m) = std::mem::replace(&mut sl.state, St::Ready) else {
            sl.state = match sl.state {
                St::Failed => St::Failed,
                _ => St::Ready,
            };
            return;
        };
        NSURLCache::sharedURLCache().setMemoryCapacity(0);
        let p = Player::new(mtm, m, 0.0, 1280);
        // SAFETY: framework constant, only read.
        if let Some(g) = unsafe { objc2_av_foundation::AVLayerVideoGravityResizeAspectFill } {
            // SAFETY: plain property set on our layer.
            unsafe { p.layer().setVideoGravity(g) };
        }
        if let Some(l) = sl.view.layer() {
            l.insertSublayer_atIndex(p.layer(), 0);
        }
        if idx == cur {
            p.set_volume(if muted { 0.0 } else { 1.0 });
        } else {
            // Paused in the same call: no audio, only a head start on buffering.
            p.toggle();
        }
        sl.player = Some(p);
    });
}

/// The current Short became visible: record history, play, load more.
fn arrive(mtm: MainThreadMarker) {
    let mut row = None;
    let mut build = None;
    with(|s| {
        let muted = s.muted;
        let cur = s.cur;
        for sl in &mut s.slots {
            sl.view
                .setHidden(sl.idx != cur && s.anim.as_ref().is_none_or(|a| a.from != sl.idx));
            if let Some(p) = &sl.player {
                if sl.idx == cur {
                    p.set_volume(if muted { 0.0 } else { 1.0 });
                    p.seek_to(0.0);
                    if !p.is_playing() {
                        p.toggle();
                    }
                } else if p.is_playing() {
                    p.toggle();
                }
            }
            if sl.idx == cur {
                row = Some(sl.item.clone());
                if matches!(sl.state, St::Master(_)) {
                    build = Some(sl.idx);
                }
            }
        }
    });
    if let Some(i) = build {
        build_player(mtm, i);
    }
    if let Some(v) = row
        && state::may_remember()
    {
        let r = mica_store::VideoRow {
            id: v.id.clone(),
            title: v.title.clone(),
            channel_id: v.channel_id.clone(),
            channel_title: Some(v.channel.clone()),
            views: v.views.clone(),
            thumb_url: crate::images::thumb_url(&v.id),
            is_short: true,
            ..Default::default()
        };
        state::write(move |s| s.add_history(&r, 0.0));
    }
    reload_comments();
    fill_details();
}

/// Search results can lack the channel and views; the watch page has them.
fn fill_details() {
    let Some(v) = current_item().filter(|v| v.channel.is_empty()) else {
        return;
    };
    crate::runtime().spawn(async move {
        let r = data::watch(&v.id).await;
        crate::on_main(move |_| {
            let Ok(page) = r else { return };
            with(|s| {
                let Some(sl) = s.slots.iter_mut().find(|x| x.item.id == page.id) else {
                    return;
                };
                sl.item.channel = page.channel.clone();
                sl.item.channel_id = page.channel_id.clone();
                sl.item.views = page.views.clone();
                sl.channel
                    .setAttributedTitle(&attributed(&page.channel, 13.0, true, WHITE));
                if let Some(id) = &page.channel_id {
                    sl.channel
                        .setIdentifier(Some(&NSString::from_str(&format!("channel:{id}"))));
                    sl.channel.setEnabled(true);
                }
                sl.views
                    .setStringValue(&NSString::from_str(page.views.as_deref().unwrap_or("")));
            });
            with(relayout_now);
        });
    });
}

fn step(dir: i32) {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    finish_anim(mtm);
    let len = FEED.with_borrow(|f| f.items.len());
    let ok = with(|s| {
        let new = s.cur as i64 + i64::from(dir);
        if new < 0 || new as usize >= len {
            return false;
        }
        let from = s.cur;
        s.cur = new as usize;
        s.anim = Some(Anim {
            start: now(),
            dir: f64::from(dir),
            from,
        });
        true
    })
    .unwrap_or(false);
    if !ok {
        crate::with_app(|d| d.toast("That's the last Short for now."));
        return;
    }
    ensure_slots(mtm);
    arrive(mtm);
    if crate::startup::reduce_motion() {
        finish_anim(mtm);
    }
    with(relayout_now);
}

fn finish_anim(mtm: MainThreadMarker) {
    if with(|s| s.anim.take()).flatten().is_some() {
        ensure_slots(mtm);
        with(|s| {
            let cur = s.cur;
            for sl in &s.slots {
                sl.view.setHidden(sl.idx != cur);
            }
        });
        with(relayout_now);
        crate::release_free_memory_soon();
    }
}

fn now() -> f64 {
    NSProcessInfo::processInfo().systemUptime()
}

/// More Shorts when the user is near the end: first the `#shorts` search, then its pages.
fn maybe_load_more() {
    let token = FEED.with_borrow_mut(|f| {
        let cur = with(|s| s.cur).unwrap_or(0);
        if f.loading || cur + NEAR_END < f.items.len() {
            return None;
        }
        let t = match &f.token {
            None => None,
            Some(Some(t)) => Some(t.clone()),
            Some(None) => return None,
        };
        f.loading = true;
        Some(t)
    });
    let Some(token) = token else { return };
    crate::runtime().spawn(async move {
        let r = fetch_more(token).await;
        crate::on_main(move |d| {
            FEED.with_borrow_mut(|f| {
                f.loading = false;
                match r {
                    Ok((mut items, next)) => {
                        crate::playlists::drop_hidden(&mut items);
                        for v in items {
                            if !f.items.iter().any(|x| x.id == v.id) {
                                f.items.push(v);
                            }
                        }
                        f.token = Some(next);
                    }
                    Err(e) => {
                        eprintln!("mica: more Shorts: {}", data::err_kind(&e));
                        f.token = Some(None);
                    }
                }
            });
            if active() {
                ensure_slots(d.mtm());
            }
        });
    });
}

type Page = (Vec<VideoItem>, Option<String>);

async fn fetch_more(token: Option<String>) -> Result<Page, YtError> {
    let f = match token {
        None => data::search("#shorts").await?,
        Some(t) => {
            let yt = crate::yt().ok_or(YtError::InvalidInput("network client did not start"))?;
            yt.yt
                .web_feed(mica_yt::Endpoint::Search, json!({ "continuation": t }))
                .await?
        }
    };
    let items = f
        .shorts
        .into_iter()
        .chain(f.videos.into_iter().filter(|v| v.short))
        .collect();
    Ok((items, f.continuation))
}

fn toggle() {
    with(|s| {
        if let Some(p) = s
            .slots
            .iter()
            .find(|x| x.idx == s.cur)
            .and_then(|x| x.player.as_ref())
        {
            p.toggle();
        }
    });
}

fn seek_by(d: f64) {
    with(|s| {
        if let Some(p) = s
            .slots
            .iter()
            .find(|x| x.idx == s.cur)
            .and_then(|x| x.player.as_ref())
        {
            p.seek_by(d);
        }
    });
}

fn toggle_mute() {
    with(|s| {
        s.muted = !s.muted;
        if let Some(p) = s
            .slots
            .iter()
            .find(|x| x.idx == s.cur)
            .and_then(|x| x.player.as_ref())
        {
            p.set_volume(if s.muted { 0.0 } else { 1.0 });
        }
    });
}

fn current_item() -> Option<VideoItem> {
    with(|s| {
        s.slots
            .iter()
            .find(|x| x.idx == s.cur)
            .map(|x| x.item.clone())
    })
    .flatten()
}

fn save_later() {
    let Some(v) = current_item() else { return };
    let row = mica_store::VideoRow {
        id: v.id.clone(),
        title: v.title,
        channel_id: v.channel_id,
        channel_title: Some(v.channel),
        views: v.views,
        thumb_url: crate::images::thumb_url(&v.id),
        is_short: true,
        ..Default::default()
    };
    state::with_store(
        move |s| s.add_to_playlist(mica_store::WATCH_LATER, &row),
        |d, r| {
            d.toast(if r.is_some() {
                "Saved to Watch later"
            } else {
                "Couldn't save that. Try again."
            })
        },
    );
}

fn copy_link() {
    let Some(v) = current_item() else { return };
    let pb = NSPasteboard::generalPasteboard();
    pb.clearContents();
    // SAFETY: framework constant, only read.
    pb.setString_forType(
        &NSString::from_str(&format!("https://www.youtube.com/shorts/{}", v.id)),
        unsafe { NSPasteboardTypeString },
    );
    crate::with_app(|d| d.toast("Link copied"));
}

fn on_key(ev: &NSEvent) -> bool {
    let busy = ev.modifierFlags().intersects(
        NSEventModifierFlags::Command
            | NSEventModifierFlags::Control
            | NSEventModifierFlags::Option,
    );
    let Some(mtm) = MainThreadMarker::new() else {
        return false;
    };
    let win = ev.window(mtm);
    let ours = with(|s| s.stage.window() == win).unwrap_or(false);
    let focused = win.and_then(|w| w.firstResponder()).is_some_and(|r| {
        r.isKindOfClass(objc2::class!(NSText))
            || r.isKindOfClass(objc2::class!(NSTextView))
            || r.isKindOfClass(objc2::class!(NSControl))
    });
    if busy || focused || !ours {
        return false;
    }
    match ev.keyCode() {
        49 => toggle(),
        46 => toggle_mute(),
        123 => seek_by(-5.0),
        124 => seek_by(5.0),
        126 => step(-1),
        125 => step(1),
        53 => crate::with_app(|d| d.go(-1)),
        _ => return false,
    }
    true
}

/// One gesture moves one Short: the first push past the threshold steps and the rest of
/// that gesture (and its momentum) is ignored until a new one begins.
fn on_scroll(ev: &NSEvent) -> bool {
    let Some(mtm) = MainThreadMarker::new() else {
        return false;
    };
    let win = ev.window(mtm);
    let over_panel = with(|s| {
        if s.stage.window() != win {
            return None;
        }
        let p = s.stage.convertPoint_fromView(ev.locationInWindow(), None);
        Some(s.panel.as_ref().is_some_and(|pn| {
            let f = pn.view.frame();
            p.x >= f.origin.x
                && p.x <= f.origin.x + f.size.width
                && p.y >= f.origin.y
                && p.y <= f.origin.y + f.size.height
        }))
    })
    .flatten();
    match over_panel {
        None | Some(true) => return false,
        Some(false) => {}
    }
    let dy = ev.scrollingDeltaY();
    let precise = ev.hasPreciseScrollingDeltas();
    let t = ev.timestamp();
    let step_dir = with(|s| {
        let began = ev.phase().contains(NSEventPhase::Began);
        if began || (!precise && t - s.last_scroll > 0.3) {
            s.locked = false;
            s.accum = 0.0;
        }
        s.last_scroll = t;
        if s.locked || dy == 0.0 {
            return 0;
        }
        s.accum += dy;
        let limit = if precise { 30.0 } else { 1.0 };
        if s.accum.abs() >= limit {
            s.locked = true;
            let d = if s.accum < 0.0 { 1 } else { -1 };
            s.accum = 0.0;
            d
        } else {
            0
        }
    })
    .unwrap_or(0);
    if step_dir != 0 {
        step(step_dir);
    }
    true
}

fn tick() {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let anim_done = with(|s| {
        s.ticks += 1;
        let ticks = s.ticks;
        for sl in &mut s.slots {
            let Some(p) = &sl.player else { continue };
            if sl.idx != s.cur {
                continue;
            }
            if p.ended() {
                p.seek_to(0.0);
                if !p.is_playing() {
                    p.toggle();
                }
            }
            if ticks.is_multiple_of(2) && p.tick() {
                eprintln!("mica: Short nudged after a freeze");
            }
            crate::stats::watching_short(&sl.item.channel, p.is_playing());
        }
        false
    })
    .unwrap_or(false);
    let _ = (mtm, anim_done);
    #[cfg(feature = "test-hooks")]
    test_hooks(mtm);
}

/// Called each frame-ish while sliding (from the timer below via `relayout_now`).
fn relayout_now(s: &mut Sess) {
    layout(s, s.size);
}

pub(crate) fn relayout(size: NSSize) {
    with(|s| {
        s.size = size;
        layout(s, size);
    });
}

fn layout(s: &mut Sess, size: NSSize) {
    let (w, h) = (size.width, size.height);
    s.stage.setFrame(rect(0.0, 0.0, w, h));
    let panel_w = if s.panel.is_some() {
        GAP + PANEL_W
    } else {
        0.0
    };
    let extras = GAP + RAIL_W + panel_w;
    let mut ph = (h - 2.0 * PAD_Y).max(160.0);
    let mut pw = (ph * 9.0 / 16.0).round();
    let room = (w - 24.0 - extras).max(120.0);
    if pw > room {
        pw = room.floor();
        ph = (pw * 16.0 / 9.0).round();
    }
    let x0 = ((w - (pw + extras)) / 2.0).max(12.0).round();
    let y0 = ((h - ph) / 2.0).round();

    // Slide progress, eased out; Reduce Motion never sets `anim`.
    let mut finished = false;
    let (off_cur, off_from, from_idx) = match &s.anim {
        Some(a) => {
            let t = ((now() - a.start) / SLIDE_S).clamp(0.0, 1.0);
            finished = t >= 1.0;
            let e = 1.0 - (1.0 - t).powi(3);
            ((1.0 - e) * a.dir * h, -e * a.dir * h, Some(a.from))
        }
        None => (0.0, 0.0, None),
    };
    for sl in &s.slots {
        let off = if sl.idx == s.cur {
            off_cur
        } else if Some(sl.idx) == from_idx {
            off_from
        } else {
            0.0
        };
        sl.view.setFrame(rect(x0, y0 + off, pw, ph));
        if let Some(p) = &sl.player {
            objc2_quartz_core::CATransaction::begin();
            objc2_quartz_core::CATransaction::setDisableActions(true);
            p.layer().setFrame(rect(0.0, 0.0, pw, ph));
            objc2_quartz_core::CATransaction::commit();
        }
        layout_slot(sl, pw, ph);
    }
    let mut ry = y0 + ph - (5.0 * 36.0 + 4.0 * 8.0 + 12.0);
    for (i, b) in s.rail.iter().enumerate() {
        let bw = b.attributedTitle().size().width.ceil() + 32.0;
        b.setFrame(rect(x0 + pw + GAP, ry, bw.min(RAIL_W), 36.0));
        ry += 44.0 + if i == 1 { 12.0 } else { 0.0 };
    }
    if let Some(p) = &s.panel {
        p.view
            .setFrame(rect(x0 + pw + GAP + RAIL_W + GAP, y0, PANEL_W, ph));
        layout_panel(p, ph);
    }
    if finished {
        let block = block2::RcBlock::new(|_t: NonNull<NSTimer>| {
            guard(|| {
                if let Some(mtm) = MainThreadMarker::new() {
                    finish_anim(mtm)
                }
            })
        });
        // SAFETY: one-shot timer touching only main-thread state; `finish_anim` re-enters `with`.
        unsafe { NSTimer::scheduledTimerWithTimeInterval_repeats_block(0.01, false, &block) };
    } else if s.anim.is_some() {
        let block = block2::RcBlock::new(|_t: NonNull<NSTimer>| {
            guard(|| {
                with(relayout_now);
            })
        });
        // SAFETY: one-shot timer touching only main-thread state.
        unsafe { NSTimer::scheduledTimerWithTimeInterval_repeats_block(1.0 / 60.0, false, &block) };
    }
}

fn layout_slot(sl: &Slot, pw: f64, ph: f64) {
    for v in sl.view.subviews().iter().take(1) {
        v.setFrame(rect(0.0, 0.0, pw, ph));
    }
    let inner = pw - 32.0;
    let th = text_height(&sl.title, inner).min(40.0);
    let sh = 16.0 + th + 4.0 + 20.0 + 18.0 + 12.0;
    sl.scrim.setFrame(rect(0.0, ph - sh, pw, sh));
    sl.title.setFrame(rect(16.0, 12.0, inner, th));
    let cw = sl.channel.attributedTitle().size().width.ceil() + 4.0;
    sl.channel
        .setFrame(rect(16.0, 12.0 + th + 4.0, cw.min(inner), 20.0));
    sl.views.setFrame(rect(16.0, 12.0 + th + 26.0, inner, 18.0));
    let failed = matches!(sl.state, St::Failed);
    sl.msg.setHidden(!failed);
    sl.skip.setHidden(!failed);
    sl.msg.setFrame(rect(16.0, ph / 2.0 - 30.0, inner, 22.0));
    sl.skip
        .setFrame(rect(pw / 2.0 - 40.0, ph / 2.0 + 4.0, 80.0, 36.0));
}

// ---- Comments side panel ----

fn toggle_comments() {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let open = with(|s| {
        if let Some(p) = s.panel.take() {
            p.view.removeFromSuperview();
            return false;
        }
        let view = flip(mtm, Some(pal().soft), 16.0);
        let scroll = NSScrollView::new(mtm);
        scroll.setDrawsBackground(false);
        scroll.setHasVerticalScroller(true);
        let doc = flip(mtm, None, 0.0);
        scroll.setDocumentView(Some(&doc));
        let head = label(mtm, "Loading comments…", 16.0, true, pal().ink);
        let more = pill_button(mtm, "Show more", Some(&s.target), sel!(shortMore:), false);
        more.setHidden(true);
        view.addSubview(&head);
        view.addSubview(&scroll);
        doc.addSubview(&more);
        s.stage.addSubview(&view);
        s.panel = Some(Panel {
            view,
            scroll,
            doc,
            head,
            rows: Vec::new(),
            more,
            token: None,
            for_id: String::new(),
        });
        true
    })
    .unwrap_or(false);
    if open {
        reload_comments();
    }
    with(relayout_now);
}

/// (Re)load the panel for the current Short, if it is open.
fn reload_comments() {
    let Some(id) = current_item().map(|v| v.id) else {
        return;
    };
    let go = with(|s| {
        let p = s.panel.as_mut()?;
        if p.for_id == id {
            return None;
        }
        p.for_id = id.clone();
        for r in p.rows.drain(..) {
            for v in r {
                v.removeFromSuperview();
            }
        }
        p.token = None;
        p.more.setHidden(true);
        let locked = crate::lockin::covers(mica_core::lock::What::Comments);
        p.head.setStringValue(&NSString::from_str(&if locked {
            crate::lockpage::plain(mica_core::lock::What::Comments)
        } else {
            "Loading comments…".to_owned()
        }));
        (!locked).then_some(())
    })
    .flatten();
    if go.is_none() {
        return;
    }
    crate::runtime().spawn(async move {
        let r = async {
            let page = data::watch(&id).await?;
            match page.comments_token {
                Some(t) => data::comments(&t).await.map(Some),
                None => Ok(None),
            }
        }
        .await;
        crate::on_main(move |d| on_comments(d.mtm(), &id, r));
    });
}

fn more_comments() {
    let Some((id, token)) = with(|s| {
        let p = s.panel.as_ref()?;
        p.more.setEnabled(false);
        Some((p.for_id.clone(), p.token.clone()?))
    })
    .flatten() else {
        return;
    };
    crate::runtime().spawn(async move {
        let r = data::comments(&token).await.map(Some);
        crate::on_main(move |d| on_comments(d.mtm(), &id, r));
    });
}

type Comments = Result<Option<mica_yt::feed::CommentPage>, YtError>;

fn on_comments(mtm: MainThreadMarker, id: &str, r: Comments) {
    with(|s| {
        let Some(p) = s.panel.as_mut().filter(|p| p.for_id == id) else {
            return;
        };
        let page = match r {
            Ok(Some(pg)) => pg,
            Ok(None) => {
                p.head
                    .setStringValue(ns_string!("Comments are turned off or unavailable."));
                return;
            }
            Err(_) => {
                p.head
                    .setStringValue(&NSString::from_str(&if crate::lockin::covers(
                        mica_core::lock::What::Comments,
                    ) {
                        crate::lockpage::plain(mica_core::lock::What::Comments)
                    } else {
                        "Couldn't load comments.".to_owned()
                    }));
                return;
            }
        };
        if let Some(c) = &page.count {
            p.head.setStringValue(&NSString::from_str(c));
        }
        for c in page.comments.iter().take(50) {
            let row = comment_views(mtm, c);
            for v in &row {
                p.doc.addSubview(v);
            }
            p.rows.push(row);
        }
        p.token = page.continuation.clone();
        p.more.setHidden(p.token.is_none());
        p.more.setEnabled(true);
    });
    with(relayout_now);
}

fn comment_views(mtm: MainThreadMarker, c: &Comment) -> [Retained<NSTextField>; 3] {
    let head = label(
        mtm,
        &format!("{} · {}", c.author, c.published),
        13.0,
        true,
        pal().ink,
    );
    let text = wrapping(mtm, &c.text, 14.0, false, pal().ink, 12);
    text.setSelectable(true);
    let likes = label(
        mtm,
        c.likes
            .as_deref()
            .map(|l| format!("{l} likes"))
            .as_deref()
            .unwrap_or(""),
        12.5,
        false,
        pal().mute,
    );
    [head, text, likes]
}

fn layout_panel(p: &Panel, ph: f64) {
    p.head.setFrame(rect(16.0, 14.0, PANEL_W - 32.0, 22.0));
    p.scroll
        .setFrame(rect(0.0, 48.0, PANEL_W, (ph - 48.0).max(0.0)));
    let w = PANEL_W - 32.0;
    let mut y = 4.0;
    for [head, text, likes] in &p.rows {
        head.setFrame(rect(16.0, y, w, 18.0));
        let th = text_height(text, w);
        text.setFrame(rect(16.0, y + 22.0, w, th));
        likes.setFrame(rect(16.0, y + 26.0 + th, w, 17.0));
        y += th + 56.0;
    }
    if !p.more.isHidden() {
        p.more.setFrame(rect(16.0, y, 120.0, 36.0));
        y += 52.0;
    }
    p.doc.setFrame(rect(0.0, 0.0, PANEL_W, y.max(ph)));
}

// ---- Test hooks ----

/// `MICA_SHORTS_AUTO=<seconds>` steps to the next Short after that long, logging what the
/// player did; the harness samples memory at the "mark" lines.
#[cfg(feature = "test-hooks")]
fn test_hooks(mtm: MainThreadMarker) {
    thread_local!(static N: Cell<u32> = const { Cell::new(0) });
    let Some(secs) = std::env::var("MICA_SHORTS_AUTO")
        .ok()
        .and_then(|v| v.parse::<u32>().ok())
    else {
        return;
    };
    let n = N.with(|n| {
        n.set(n.get() + 1);
        n.get()
    });
    let failed = with(|s| {
        s.slots
            .iter()
            .any(|x| x.idx == s.cur && matches!(x.state, St::Failed))
    }) == Some(true);
    if failed {
        N.with(|c| c.set(0));
        step(1);
        return;
    }
    if n >= 2 * secs {
        N.with(|c| c.set(0));
        let line = with(|s| {
            s.slots.iter().find(|x| x.idx == s.cur).map(|x| {
                let (pos, st) = x
                    .player
                    .as_ref()
                    .map_or((-1.0, 0), |p| (p.position(), p.stalls()));
                format!("short={} id={} pos={pos:.1} stalls={st}", x.idx, x.item.id)
            })
        })
        .flatten();
        eprintln!("shorts-test: mark {}", line.unwrap_or_default());
        let _ = mtm;
        step(1);
    }
}
