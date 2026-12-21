//! Read-only live chat and chat replay, in the Watch page's side column (the "Chat" tab).
//! Nothing exists while the tab is closed: no views, no timer, no requests. Open, a half
//! second timer feeds one text view of at most [`KEEP`] messages (text and names only).
//! A live chat is asked for on the server's own interval and its messages are spread over
//! that interval; a replay is asked for by the video's time and shown up to the playhead.
//!
//! [`Run`] holds all decisions and touches no view, so tests can drive it with a clock.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::time::{Duration, Instant};

use mica_yt::chat::{ChatKind, ChatMessage, ChatPage, ChatRef};
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2::{MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::*;
use objc2_foundation::*;

use crate::guard;
use crate::theme::*;
use crate::ui::{FlipView, attributed, flip, label, pill_button, rect};

/// Messages kept in the view; older ones are dropped.
const KEEP: usize = 300;
/// A live chat's first answer shows this many of the latest messages at once.
const FIRST_LIVE: usize = 40;
const TICK: f64 = 0.5;
const MAX_FAILS: u32 = 6;
const SEEN: usize = 800;
/// Messages waiting for their turn (a live burst, a replay page).
const PENDING: usize = 400;
/// Replay: ask for more when the answered part of the video ends this close ahead.
const AHEAD_MS: u64 = 3_000;
/// Replay: a playhead this far behind or ahead of where it was a tick ago is a jump.
const BACK_MS: u64 = 1_500;
const FORWARD_MS: u64 = 5_000;
const MIN_GAP: Duration = Duration::from_millis(1_500);

#[derive(Debug, Clone, PartialEq, Eq)]
struct Fetch {
    epoch: u64,
    token: String,
    replay: bool,
    offset_ms: u64,
}

#[derive(Debug, Default, PartialEq, Eq)]
struct Step {
    /// The shown messages go (a jump in a replay).
    clear: bool,
    show: Vec<ChatMessage>,
    fetch: Option<Fetch>,
    /// Chat will not load: say so.
    unavailable: bool,
}

struct Run {
    cref: ChatRef,
    epoch: u64,
    fetching: bool,
    token: Option<String>,
    seek: Option<String>,
    next_at: Instant,
    failed: u32,
    pending: VecDeque<ChatMessage>,
    seen: VecDeque<String>,
    /// Replay: the video time the answered part reaches.
    covered_to: u64,
    last_pos: Option<u64>,
    started: bool,
    done: bool,
}

thread_local!(static EPOCH: std::cell::Cell<u64> = const { std::cell::Cell::new(0) });

fn next_epoch() -> u64 {
    EPOCH.set(EPOCH.get() + 1);
    EPOCH.get()
}

impl Run {
    fn new(cref: ChatRef, now: Instant) -> Run {
        Run {
            cref,
            epoch: next_epoch(),
            fetching: false,
            token: None,
            seek: None,
            next_at: now,
            failed: 0,
            pending: VecDeque::new(),
            seen: VecDeque::new(),
            covered_to: 0,
            last_pos: None,
            started: false,
            done: false,
        }
    }

    fn fetch(&mut self, offset_ms: u64) -> Fetch {
        self.fetching = true;
        Fetch {
            epoch: self.epoch,
            token: self
                .token
                .clone()
                .or_else(|| self.seek.clone().filter(|_| self.cref.replay))
                .unwrap_or_else(|| self.cref.continuation.clone()),
            replay: self.cref.replay,
            offset_ms,
        }
    }

    fn can_fetch(&self, now: Instant) -> bool {
        !self.fetching && !self.done && self.failed < MAX_FAILS && now >= self.next_at
    }

    /// One tick of the timer. `pos_ms` is the playhead (replay).
    fn step(&mut self, pos_ms: Option<u64>, now: Instant) -> Step {
        let mut out = Step::default();
        if self.cref.replay {
            let Some(pos) = pos_ms else { return out };
            let jumped = self
                .last_pos
                .is_some_and(|l| pos + BACK_MS < l || pos > l + FORWARD_MS);
            if jumped || self.last_pos.is_none() {
                out.clear = jumped;
                self.pending.clear();
                self.covered_to = 0;
                self.token = None;
                self.done = false;
                self.failed = 0;
                self.next_at = now;
                // An answer to the old position is no use.
                self.epoch = next_epoch();
                self.fetching = false;
            }
            self.last_pos = Some(pos);
            if self.can_fetch(now) && self.covered_to < pos + AHEAD_MS {
                out.fetch = Some(self.fetch(pos));
            }
            self.release_due(pos, &mut out);
        } else {
            if self.can_fetch(now) {
                out.fetch = Some(self.fetch(0));
            }
            let ticks = (self.next_at.saturating_duration_since(now).as_secs_f64() / TICK)
                .ceil()
                .max(1.0) as usize;
            let n = self.pending.len().div_ceil(ticks);
            out.show.extend(self.pending.drain(..n));
        }
        out.unavailable = !self.started && self.failed >= 3;
        out
    }

    fn release_due(&mut self, pos: u64, out: &mut Step) {
        while self.pending.front().is_some_and(|m| m.offset_ms <= pos) {
            out.show.extend(self.pending.pop_front());
        }
        if out.show.len() > KEEP {
            out.show.drain(..out.show.len() - KEEP);
        }
    }

    /// The answer to the request `epoch` made.
    fn on_page(&mut self, epoch: u64, r: Result<ChatPage, ()>, now: Instant) -> Step {
        let mut out = Step::default();
        if epoch != self.epoch {
            return out;
        }
        self.fetching = false;
        let Ok(page) = r else {
            self.failed += 1;
            // A token gone stale: start again from the page's own.
            if self.failed == 1 {
                self.token = None;
                self.seek = None;
            }
            self.next_at = now + Duration::from_secs(2 << self.failed.min(4));
            out.unavailable = !self.started && self.failed >= 3;
            return out;
        };
        self.failed = 0;
        let first = !self.started;
        self.started = true;
        if page.seek.is_some() {
            self.seek = page.seek;
        }
        let wait = page.next.as_ref().map_or(0, |n| n.wait_ms);
        self.done = page.next.is_none();
        self.token = page.next.map(|n| n.continuation);
        if self.cref.replay {
            let pos = self.last_pos.unwrap_or(0);
            let ahead = page.messages.last().map_or(0, |m| m.offset_ms);
            self.covered_to = ahead.max(pos + wait);
            self.next_at = now + MIN_GAP;
            self.pending.extend(page.messages);
            self.release_due(pos, &mut out);
        } else {
            for m in page.messages {
                if !self.seen.contains(&m.id) {
                    self.seen.push_back(m.id.clone());
                    self.pending.push_back(m);
                }
            }
            while self.seen.len() > SEEN {
                self.seen.pop_front();
            }
            if self.pending.len() > PENDING {
                self.pending.drain(..self.pending.len() - PENDING);
            }
            if first {
                let from = self.pending.len().saturating_sub(FIRST_LIVE);
                self.pending.drain(..from).for_each(drop);
                out.show.extend(self.pending.drain(..));
            }
            self.next_at = now + Duration::from_millis(wait);
        }
        out
    }
}

// Views ------------------------------------------------------------------------------

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "MicaChatTarget"]
    struct ChatTarget;

    unsafe impl NSObjectProtocol for ChatTarget {}

    impl ChatTarget {
        #[unsafe(method(chatBottom:))]
        fn chat_bottom(&self, _s: Option<&AnyObject>) {
            guard(|| {
                if let Some(v) = views() {
                    v.to_end();
                }
            })
        }
    }
);

#[derive(Clone)]
struct Views {
    root: Retained<FlipView>,
    scroll: Retained<NSScrollView>,
    text: Retained<NSTextView>,
    pill: Retained<NSButton>,
    status: Retained<NSTextField>,
}

struct Open {
    views: Views,
    /// Length in UTF-16 units of each message line, oldest first.
    lens: VecDeque<usize>,
    timer: Retained<NSTimer>,
    observer: Retained<ProtocolObject<dyn NSObjectProtocol>>,
    _target: Retained<ChatTarget>,
}

thread_local! {
    /// Where the open page's chat starts, if it has one.
    static SOURCE: RefCell<Option<(String, ChatRef)>> = const { RefCell::new(None) };
    static OPEN: RefCell<Option<Open>> = const { RefCell::new(None) };
    static RUN: RefCell<Option<Run>> = const { RefCell::new(None) };
}

fn views() -> Option<Views> {
    OPEN.with(|o| o.try_borrow().ok()?.as_ref().map(|o| o.views.clone()))
}

impl Views {
    fn at_bottom(&self) -> bool {
        let clip = self.scroll.contentView().bounds();
        let doc = self.text.frame();
        clip.origin.y + clip.size.height >= doc.size.height - 24.0
    }

    /// The text laid out through its end: the document's height is only right after that.
    fn layout_all(&self) {
        if let (Some(c), Some(lm)) = (unsafe { self.text.textContainer() }, unsafe {
            self.text.layoutManager()
        }) {
            lm.ensureLayoutForTextContainer(&c);
        }
    }

    fn to_end(&self) {
        self.layout_all();
        let len = unsafe { self.text.textStorage() }.map_or(0, |t| t.length());
        self.text.scrollRangeToVisible(NSRange::new(len, 0));
        self.pill.setHidden(true);
    }
}

fn line(m: &ChatMessage) -> Retained<NSMutableAttributedString> {
    let out = NSMutableAttributedString::new();
    let p = pal();
    let add = |s: &str, size: f64, strong: bool, ink: u32| {
        out.appendAttributedString(&attributed(s, size, strong, ink));
    };
    add(&m.author, 13.0, true, p.mute);
    match m.kind {
        ChatKind::Text => add(&format!("  {}", m.text), 13.5, false, p.ink),
        ChatKind::Paid => {
            add("  ", 13.0, false, p.ink);
            add(m.amount.as_deref().unwrap_or(""), 13.0, true, p.acc);
            if !m.text.is_empty() {
                add(&format!("  {}", m.text), 13.5, false, p.ink);
            }
        }
        ChatKind::Member => add(&format!("  {}", m.text), 13.0, false, p.acc),
    }
    add("\n", 13.5, false, p.ink);
    let para = NSMutableParagraphStyle::new();
    para.setParagraphSpacing(6.0);
    para.setLineBreakMode(NSLineBreakMode::ByWordWrapping);
    // SAFETY: framework constant, only read; the range is the whole string.
    unsafe {
        out.addAttribute_value_range(
            NSParagraphStyleAttributeName,
            &para,
            NSRange::new(0, out.length()),
        );
    }
    out
}

fn append(msgs: &[ChatMessage]) {
    let Some(v) = views() else { return };
    let Some(ts) = (unsafe { v.text.textStorage() }) else {
        return;
    };
    v.layout_all();
    let stick = v.at_bottom();
    let mut gone = 0;
    let mut added = 0;
    OPEN.with(|o| {
        let Ok(mut g) = o.try_borrow_mut() else {
            return;
        };
        let Some(o) = g.as_mut() else { return };
        ts.beginEditing();
        for m in msgs {
            let l = line(m);
            o.lens.push_back(l.length());
            ts.appendAttributedString(&l);
            added += 1;
        }
        while o.lens.len() > KEEP {
            gone += o.lens.pop_front().unwrap_or(0);
        }
        if gone > 0 {
            ts.deleteCharactersInRange(NSRange::new(0, gone));
        }
        ts.endEditing();
    });
    if added == 0 {
        return;
    }
    v.status.setHidden(true);
    if stick {
        v.to_end();
    } else {
        v.pill.setHidden(false);
    }
}

fn clear_view() {
    let Some(v) = views() else { return };
    if let Some(ts) = unsafe { v.text.textStorage() } {
        ts.setAttributedString(&NSAttributedString::new());
    }
    OPEN.with(|o| {
        if let Some(o) = o.borrow_mut().as_mut() {
            o.lens.clear();
        }
    });
    v.pill.setHidden(true);
}

fn make_views(mtm: MainThreadMarker, target: &AnyObject) -> Views {
    let root = flip(mtm, None, 0.0);
    let scroll = NSTextView::scrollableTextView(mtm);
    scroll.setDrawsBackground(false);
    scroll.setHasHorizontalScroller(false);
    scroll.setAutohidesScrollers(true);
    let text = scroll
        .documentView()
        .and_then(|d| d.downcast::<NSTextView>().ok())
        .unwrap_or_else(|| NSTextView::new(mtm));
    text.setEditable(false);
    text.setSelectable(true);
    text.setDrawsBackground(false);
    text.setRichText(true);
    text.setTextContainerInset(NSSize::new(0.0, 4.0));
    text.setAccessibilityLabel(Some(&NSString::from_str("Chat")));
    let pill = pill_button(mtm, "New messages", Some(target), sel!(chatBottom:), true);
    pill.setHidden(true);
    let status = label(mtm, "Loading chat…", 13.0, false, pal().mute);
    status.setAlignment(NSTextAlignment::Center);
    root.addSubview(&scroll);
    root.addSubview(&status);
    root.addSubview(&pill);
    Views {
        root,
        scroll,
        text,
        pill,
        status,
    }
}

// Entry points -----------------------------------------------------------------------

/// The Chat tab's name in the column.
pub(crate) const TITLE: &str = "Chat";

thread_local! {
    /// The panel's own view: the only thing that exists while the chat is closed.
    static CONTAINER: RefCell<Option<Retained<FlipView>>> = const { RefCell::new(None) };
}

/// The page now open has this chat (or none). The Chat tab comes and goes with it.
pub(crate) fn set_source(mtm: MainThreadMarker, id: &str, chat: Option<ChatRef>) {
    let same = SOURCE.with_borrow(|s| s.as_ref().is_some_and(|(old, _)| old == id));
    let has = chat.is_some();
    SOURCE.with_borrow_mut(|s| *s = chat.map(|c| (id.to_owned(), c)));
    if !same {
        stop();
    }
    let present = CONTAINER.with_borrow(Option::is_some);
    if has && !present {
        let container = flip(mtm, None, 0.0);
        CONTAINER.with_borrow_mut(|c| *c = Some(container.clone()));
        crate::watchside::add_panel(mtm, TITLE, &container);
    } else if !has && present {
        CONTAINER.with_borrow_mut(Option::take);
        crate::watchside::remove_panel(TITLE);
    }
}

/// The page is left (the column is already gone).
pub(crate) fn clear() {
    stop();
    SOURCE.with_borrow_mut(Option::take);
    CONTAINER.with_borrow_mut(Option::take);
}

pub(crate) fn has_chat() -> bool {
    SOURCE.with_borrow(Option::is_some)
}

/// ⌘K "Show chat": the Chat tab, or back to Up next when it is showing.
pub(crate) fn toggle() {
    if !has_chat() || !crate::watchside::exists() {
        return;
    }
    if crate::watchside::panel_shown(TITLE) {
        crate::watchside::show_up_next();
    } else {
        crate::watchside::show_panel(TITLE);
    }
}

/// The column switched tabs: build the chat and start when it is the one in view, drop
/// everything when it is not.
pub(crate) fn panel_changed(shown: bool) {
    if !shown {
        stop();
        return;
    }
    if OPEN.with_borrow(Option::is_some) {
        return;
    }
    let (Some(mtm), Some(parent)) = (
        MainThreadMarker::new(),
        CONTAINER.with_borrow(Clone::clone),
    ) else {
        return;
    };
    let Some((_, cref)) = SOURCE.with_borrow(Clone::clone) else {
        return;
    };
    // SAFETY: `init` on a freshly allocated object.
    let target: Retained<ChatTarget> = unsafe { msg_send![ChatTarget::alloc(mtm), init] };
    let made = make_views(mtm, &target);
    parent.addSubview(&made.root);
    let clip = made.scroll.contentView();
    clip.setPostsBoundsChangedNotifications(true);
    let block = block2::RcBlock::new(|_n: std::ptr::NonNull<NSNotification>| {
        guard(|| {
            if let Some(v) = views()
                && v.at_bottom()
            {
                v.pill.setHidden(true);
            }
        })
    });
    // SAFETY: the block only touches main-thread state; removed in `stop`.
    let observer = unsafe {
        NSNotificationCenter::defaultCenter().addObserverForName_object_queue_usingBlock(
            Some(NSViewBoundsDidChangeNotification),
            Some(&clip),
            Some(&NSOperationQueue::mainQueue()),
            &block,
        )
    };
    let on_tick = block2::RcBlock::new(|_t: std::ptr::NonNull<NSTimer>| guard(tick));
    // SAFETY: the block only touches main-thread state; invalidated in `stop`.
    let timer =
        unsafe { NSTimer::scheduledTimerWithTimeInterval_repeats_block(TICK, true, &on_tick) };
    OPEN.with_borrow_mut(|o| {
        *o = Some(Open {
            views: made,
            lens: VecDeque::new(),
            timer,
            observer,
            _target: target,
        })
    });
    RUN.with_borrow_mut(|r| *r = Some(Run::new(cref, Instant::now())));
    resized();
    tick();
}

/// Stop asking and drop the views.
fn stop() {
    RUN.with_borrow_mut(Option::take);
    if let Some(o) = OPEN.with_borrow_mut(Option::take) {
        o.timer.invalidate();
        // SAFETY: the observer was added by `panel_changed`.
        unsafe { NSNotificationCenter::defaultCenter().removeObserver(o.observer.as_ref()) };
        o.views.root.removeFromSuperview();
    }
}

/// The panel was sized by the column: fit the views to it.
pub(crate) fn resized() {
    let Some(v) = views() else { return };
    let Some(f) = CONTAINER.with_borrow(|c| c.as_ref().map(|c| c.bounds())) else {
        return;
    };
    let (w, h) = (f.size.width, f.size.height);
    v.root.setFrame(f);
    v.scroll.setFrame(rect(0.0, 0.0, w, h));
    v.status.setFrame(rect(16.0, 20.0, (w - 32.0).max(0.0), 20.0));
    let pw = 140.0;
    v.pill.setFrame(rect((w - pw) / 2.0, (h - 44.0).max(0.0), pw, 32.0));
}

pub(crate) fn scroll_view() -> Option<Retained<NSScrollView>> {
    views().map(|v| v.scroll)
}

fn window_shown(v: &Views) -> bool {
    v.root
        .window()
        .is_some_and(|w| w.isVisible() && !w.isMiniaturized())
}

fn tick() {
    let Some(v) = views() else { return };
    // The window is closed or minimised: nothing to read, so nothing is asked.
    if !window_shown(&v) || !crate::playback::has_player() {
        return;
    }
    let pos = crate::playback::position().map(|s| (s * 1000.0) as u64);
    let step = RUN.with_borrow_mut(|r| r.as_mut().map(|r| r.step(pos, Instant::now())));
    if let Some(step) = step {
        apply(step);
    }
}

fn apply(step: Step) {
    if step.clear {
        clear_view();
    }
    append(&step.show);
    if step.unavailable
        && let Some(v) = views()
    {
        v.status
            .setStringValue(&NSString::from_str("Chat isn't available right now."));
        v.status.setHidden(false);
    }
    if let Some(f) = step.fetch {
        crate::runtime().spawn(async move {
            let r = crate::data::chat(&f.token, f.replay, f.offset_ms)
                .await
                .map_err(|e| eprintln!("mica: chat: {}", crate::data::err_kind(&e)));
            crate::on_main(move |_| arrived(f.epoch, r));
        });
    }
}

fn arrived(epoch: u64, r: Result<ChatPage, ()>) {
    let step =
        RUN.with_borrow_mut(|run| run.as_mut().map(|r2| r2.on_page(epoch, r, Instant::now())));
    if let Some(step) = step {
        apply(step);
    }
}

/// The text of the shown messages (tests).
#[cfg(feature = "test-hooks")]
pub(crate) fn test_log() {
    if let Some(v) = views() {
        let n = OPEN.with_borrow(|o| o.as_ref().map_or(0, |o| o.lens.len()));
        eprintln!(
            "mica: chat-test shown={n} bottom={} pill_hidden={}",
            v.at_bottom(),
            v.pill.isHidden()
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mica_yt::chat::ChatNext;

    fn msg(id: &str, off: u64) -> ChatMessage {
        ChatMessage {
            id: id.into(),
            offset_ms: off,
            author: "a".into(),
            text: "t".into(),
            amount: None,
            kind: ChatKind::Text,
        }
    }

    fn page(ms: Vec<ChatMessage>, next: &str, wait: u64) -> ChatPage {
        ChatPage {
            messages: ms,
            next: Some(ChatNext {
                continuation: next.into(),
                wait_ms: wait,
            }),
            seek: Some("seek1".into()),
        }
    }

    fn ids(s: &Step) -> Vec<&str> {
        s.show.iter().map(|m| m.id.as_str()).collect()
    }

    fn cref(replay: bool) -> ChatRef {
        ChatRef {
            continuation: "start".into(),
            replay,
        }
    }

    #[test]
    fn live_chat_is_asked_on_the_servers_interval_and_spread_over_it() {
        let t0 = Instant::now();
        let mut r = Run::new(cref(false), t0);
        let s = r.step(None, t0);
        let f = s.fetch.unwrap();
        assert_eq!((f.token.as_str(), f.replay), ("start", false));
        // Nothing is asked again while the first request is out.
        assert!(r.step(None, t0).fetch.is_none());
        let batch = (0..60).map(|i| msg(&format!("m{i}"), 0)).collect();
        let s = r.on_page(f.epoch, Ok(page(batch, "n1", 10_000)), t0);
        assert_eq!(s.show.len(), FIRST_LIVE.min(60));
        // A second batch is spread: no tick shows all of it, and all is shown in time.
        let t1 = t0 + Duration::from_millis(10_000);
        let f = r.step(None, t1).fetch.unwrap();
        assert_eq!(f.token, "n1");
        let batch = (100..140).map(|i| msg(&format!("m{i}"), 0)).collect();
        let s = r.on_page(f.epoch, Ok(page(batch, "n2", 10_000)), t1);
        assert!(s.show.is_empty());
        let (mut shown, mut t) = (0, t1);
        for i in 1..=20 {
            t += Duration::from_millis(500);
            let s = r.step(None, t);
            assert!(s.show.len() < 40);
            // The next request is due when the interval is up, not before.
            assert_eq!(s.fetch.is_some(), i == 20);
            shown += s.show.len();
        }
        assert_eq!(shown, 40);
    }

    #[test]
    fn live_overlap_is_shown_once() {
        let t0 = Instant::now();
        let mut r = Run::new(cref(false), t0);
        let f = r.step(None, t0).fetch.unwrap();
        let s = r.on_page(
            f.epoch,
            Ok(page(vec![msg("a", 0), msg("b", 0)], "n", 2000)),
            t0,
        );
        assert_eq!(ids(&s), ["a", "b"]);
        let t1 = t0 + Duration::from_secs(2);
        let f = r.step(None, t1).fetch.unwrap();
        r.on_page(
            f.epoch,
            Ok(page(vec![msg("b", 0), msg("c", 0)], "n", 2000)),
            t1,
        );
        let s = r.step(None, t1 + Duration::from_secs(2));
        assert_eq!(ids(&s), ["c"]);
    }

    #[test]
    fn replay_shows_messages_up_to_the_playhead() {
        let t0 = Instant::now();
        let mut r = Run::new(cref(true), t0);
        assert!(r.step(None, t0).fetch.is_none());
        let f = r.step(Some(10_000), t0).fetch.unwrap();
        assert_eq!((f.offset_ms, f.token.as_str()), (10_000, "start"));
        let ms = vec![msg("a", 4_000), msg("b", 12_000), msg("c", 30_000)];
        let s = r.on_page(f.epoch, Ok(page(ms, "n", 5_000)), t0);
        assert_eq!(ids(&s), ["a"]);
        let s = r.step(Some(10_500), t0 + Duration::from_millis(500));
        assert!(s.show.is_empty() && s.fetch.is_none());
        let s = r.step(Some(13_000), t0 + Duration::from_millis(2_500));
        assert_eq!(ids(&s), ["b"]);
        // The answered part reaches 30 s: nothing is asked until the playhead nears it.
        for (i, pos) in [17_000, 22_000, 26_500].into_iter().enumerate() {
            let s = r.step(Some(pos), t0 + Duration::from_secs(4 + i as u64));
            assert!(s.fetch.is_none(), "{pos}");
        }
        let s = r.step(Some(28_000), t0 + Duration::from_secs(8));
        let f = s.fetch.unwrap();
        assert_eq!((f.token.as_str(), f.offset_ms), ("n", 28_000));
    }

    #[test]
    fn replay_jump_clears_and_asks_from_the_seek_token() {
        let t0 = Instant::now();
        let mut r = Run::new(cref(true), t0);
        let f = r.step(Some(1_000), t0).fetch.unwrap();
        r.on_page(f.epoch, Ok(page(vec![msg("a", 500)], "n", 5_000)), t0);
        let s = r.step(Some(600_000), t0 + Duration::from_millis(500));
        assert!(s.clear);
        let f2 = s.fetch.unwrap();
        assert_eq!((f2.token.as_str(), f2.offset_ms), ("seek1", 600_000));
        // The answer to the position before the jump is dropped.
        let s = r.on_page(f.epoch, Ok(page(vec![msg("late", 700)], "x", 5_000)), t0);
        assert_eq!(s, Step::default());
        let s = r.on_page(f2.epoch, Ok(page(vec![msg("z", 599_000)], "m", 5_000)), t0);
        assert_eq!(ids(&s), ["z"]);
        // A short step back is a jump too; a normal tick is not.
        assert!(r.step(Some(600_500), t0 + Duration::from_secs(1)).clear == false);
        assert!(r.step(Some(590_000), t0 + Duration::from_secs(2)).clear);
    }

    #[test]
    fn failures_back_off_then_give_up_and_say_so() {
        let t0 = Instant::now();
        let mut r = Run::new(cref(false), t0);
        let mut t = t0;
        for _ in 0..3 {
            let f = r.step(None, t).fetch.unwrap();
            let s = r.on_page(f.epoch, Err(()), t);
            assert!(s.fetch.is_none());
            assert!(r.step(None, t).fetch.is_none(), "no retry at once");
            t += Duration::from_secs(40);
        }
        assert!(r.step(None, t).unavailable);
        for _ in 0..3 {
            if let Some(f) = r.step(None, t).fetch {
                r.on_page(f.epoch, Err(()), t);
            }
            t += Duration::from_secs(40);
        }
        assert!(r.step(None, t).fetch.is_none(), "stops after {MAX_FAILS}");
    }

    #[test]
    fn a_replay_shows_at_most_keep_messages_at_once() {
        let t0 = Instant::now();
        let mut r = Run::new(cref(true), t0);
        let f = r.step(Some(1_000_000), t0).fetch.unwrap();
        let ms = (0..mica_yt::chat::MAX_PAGE as u64)
            .map(|i| msg(&format!("m{i}"), i))
            .collect();
        let s = r.on_page(f.epoch, Ok(page(ms, "n", 5_000)), t0);
        assert!(s.show.len() <= KEEP);
    }
}
