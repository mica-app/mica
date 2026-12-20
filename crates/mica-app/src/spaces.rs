//! Spaces: places in one window, like browser tabs. A space is a page with its back and
//! forward history, scroll, search, Library tab and the video with its position. The
//! profile (history, subscriptions, settings, look) is shared. The shown space lives in
//! the window's own state; every other one is only the data in [`Space`], so a hidden
//! space has no views, no pictures, no requests and no timers.
//!
//! This file is the state and the rules (which space shows after a close, wrapping,
//! reopening, limits) and the stored form. The row and the swap are in `ui/spaces_row.rs`.

use std::time::{Duration, Instant};

use crate::ui::{Route, Visit};

/// Most spaces open at once.
pub(crate) const MAX: usize = 12;
/// Closed spaces kept for Reopen.
const CLOSED_KEEP: usize = 12;
/// A stream answer is reused for this long (the links in it live for hours).
const STREAM_FOR: Duration = Duration::from_secs(20 * 60);
/// A stream answer bigger than this is not kept (hidden spaces stay small).
const STREAM_MAX: usize = 48 * 1024;
/// How many spaces, most recently left first, may hold a stream answer.
const STREAM_SPACES: usize = 2;

/// The video of a space, where it was left.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Video {
    pub pos: f64,
    /// It was playing when left: it goes on at once on return, else it waits paused.
    pub playing: bool,
}

/// The answer for a video's streams, kept in memory only (never stored or logged).
pub(crate) struct Stream {
    pub id: String,
    pub raw: String,
    pub spec: Option<String>,
    pub at: Instant,
}

impl Stream {
    pub fn fresh(&self) -> bool {
        self.at.elapsed() < STREAM_FOR
    }
    pub fn fits(&self) -> bool {
        self.raw.len() + self.spec.as_ref().map_or(0, String::len) <= STREAM_MAX
    }
}

pub(crate) struct Space {
    pub route: Route,
    pub back: Vec<Visit>,
    pub fwd: Vec<Visit>,
    pub y: f64,
    pub title: String,
    pub library_tab: String,
    pub video: Option<Video>,
    pub stream: Option<Stream>,
    /// Opened in the background and never shown: nothing of it has loaded.
    pub fresh: bool,
}

impl Space {
    pub fn new(route: Route, title: &str) -> Space {
        Space {
            route,
            back: Vec::new(),
            fwd: Vec::new(),
            y: 0.0,
            title: title.to_owned(),
            library_tab: String::new(),
            video: None,
            stream: None,
            fresh: true,
        }
    }
}

pub(crate) struct Spaces {
    pub list: Vec<Space>,
    pub cur: usize,
    closed: Vec<Space>,
}

impl Spaces {
    pub fn new(first: Space) -> Spaces {
        Spaces {
            list: vec![first],
            cur: 0,
            closed: Vec::new(),
        }
    }

    pub fn len(&self) -> usize {
        self.list.len()
    }

    pub fn full(&self) -> bool {
        self.list.len() >= MAX
    }

    /// Put `s` right after the shown space; false (and nothing added) at the limit.
    /// `show` makes it the shown one.
    pub fn add(&mut self, s: Space, show: bool) -> bool {
        if self.full() {
            return false;
        }
        let at = self.cur + 1;
        self.list.insert(at, s);
        if show {
            self.cur = at;
        }
        true
    }

    /// The index after `from` in `step` (1 or -1), wrapping round.
    pub fn step(&self, from: usize, step: i32) -> usize {
        let n = self.list.len() as i32;
        ((from as i32 + step).rem_euclid(n)) as usize
    }

    /// Close space `i`. The new shown index, or `None` when it was the last one (the
    /// window closes instead). The space to the right shows next, else the left.
    pub fn close(&mut self, i: usize) -> Option<usize> {
        if self.list.len() <= 1 || i >= self.list.len() {
            return None;
        }
        let gone = self.list.remove(i);
        self.closed.push(gone);
        if self.closed.len() > CLOSED_KEEP {
            self.closed.remove(0);
        }
        if i < self.cur {
            self.cur -= 1;
        } else if i == self.cur {
            self.cur = i.min(self.list.len() - 1);
        }
        Some(self.cur)
    }

    /// The last closed space, put back after the shown one and shown.
    pub fn reopen(&mut self) -> Option<usize> {
        if self.full() {
            return None;
        }
        let s = self.closed.pop()?;
        self.add(s, true).then_some(self.cur)
    }

    pub fn can_reopen(&self) -> bool {
        !self.closed.is_empty() && !self.full()
    }

    /// Keep stream answers only in the `STREAM_SPACES` spaces left most recently; `left`
    /// is the one just left.
    pub fn trim_streams(&mut self, left: usize) {
        let mut kept = 0;
        let order: Vec<usize> = std::iter::once(left)
            .chain((0..self.list.len()).filter(|i| *i != left))
            .collect();
        for i in order {
            let s = &mut self.list[i];
            if s.stream.as_ref().is_some_and(|st| st.fresh() && st.fits()) && kept < STREAM_SPACES {
                kept += 1;
            } else {
                s.stream = None;
            }
        }
    }
}

/// The words on a space's pill for a place, when nothing better (a video's title, a
/// channel's name) is known.
pub(crate) fn plain_title(r: &Route) -> String {
    match r {
        Route::Home => "Home".into(),
        Route::Page(i) => crate::ui::SIDE[*i].into(),
        Route::Search(q) => q.clone(),
        Route::Channel(_) => "Channel".into(),
        Route::Watch(_) => "Video".into(),
        Route::Shorts(_) => "Shorts".into(),
        Route::Playlist(_) => "Playlist".into(),
        Route::Settings => "Settings".into(),
    }
}

// ---- Stored form ----

/// Longest search text, id or title kept.
const FIELD_MAX: usize = 200;
/// Most visits kept per direction (the live lists keep 100).
const VISITS_MAX: usize = 30;
const STORE_VERSION: u32 = 1;

pub(crate) fn route_code(r: &Route) -> String {
    match r {
        Route::Home => "home".into(),
        Route::Page(i) => format!("page:{i}"),
        Route::Search(q) => format!("search:{q}"),
        Route::Channel(c) => format!("channel:{c}"),
        Route::Watch(v) => format!("watch:{v}"),
        Route::Shorts(v) => format!("shorts:{v}"),
        Route::Playlist(p) => format!("playlist:{p}"),
        Route::Settings => "settings".into(),
    }
}

/// `None` for anything not made by `route_code`: unknown kinds, bad indexes, empty ids.
pub(crate) fn route_from_code(s: &str) -> Option<Route> {
    if s.len() > FIELD_MAX + 16 {
        return None;
    }
    let (kind, rest) = s.split_once(':').unwrap_or((s, ""));
    let id = || (!rest.is_empty() && !rest.chars().any(char::is_control)).then(|| rest.to_owned());
    Some(match kind {
        "home" => Route::Home,
        "settings" => Route::Settings,
        "page" => {
            let i: usize = rest.parse().ok()?;
            (i < crate::ui::SIDE.len()).then_some(Route::Page(i))?
        }
        "search" => Route::Search(id()?),
        "channel" => Route::Channel(id()?),
        "watch" => Route::Watch(id()?),
        "shorts" => Route::Shorts(id()?),
        "playlist" => Route::Playlist(id()?),
        _ => return None,
    })
}

#[derive(serde::Serialize, serde::Deserialize, Default)]
struct Stored {
    v: u32,
    cur: usize,
    spaces: Vec<StoredSpace>,
}

#[derive(serde::Serialize, serde::Deserialize)]
struct StoredSpace {
    route: String,
    #[serde(default)]
    title: String,
    #[serde(default)]
    y: f64,
    #[serde(default)]
    tab: String,
    #[serde(default)]
    pos: f64,
    #[serde(default)]
    back: Vec<(String, f64)>,
    #[serde(default)]
    fwd: Vec<(String, f64)>,
}

fn cut(s: &str) -> String {
    s.chars().take(FIELD_MAX).collect()
}

fn stored_visits(v: &[Visit]) -> Vec<(String, f64)> {
    let from = v.len().saturating_sub(VISITS_MAX);
    v[from..]
        .iter()
        .map(|x| (cut(&route_code(&x.route)), x.y))
        .collect()
}

fn visits_back(v: Vec<(String, f64)>) -> Vec<Visit> {
    v.into_iter()
        .take(VISITS_MAX)
        .filter_map(|(c, y)| {
            Some(Visit {
                route: route_from_code(&c)?,
                y: if y.is_finite() { y.max(0.0) } else { 0.0 },
            })
        })
        .collect()
}

/// The open spaces as one JSON text, ready to store. Nothing playing is stored: only
/// where each video was.
pub(crate) fn to_json(s: &Spaces) -> String {
    let spaces = s
        .list
        .iter()
        .map(|sp| StoredSpace {
            route: cut(&route_code(&sp.route)),
            title: cut(&sp.title),
            y: sp.y,
            tab: sp.library_tab.clone(),
            pos: sp.video.as_ref().map_or(0.0, |v| v.pos),
            back: stored_visits(&sp.back),
            fwd: stored_visits(&sp.fwd),
        })
        .collect();
    let st = Stored {
        v: STORE_VERSION,
        cur: s.cur,
        spaces,
    };
    serde_json::to_string(&st).unwrap_or_default()
}

/// Spaces from stored JSON. Damaged or foreign text gives `None`; a damaged space is
/// skipped, the limit applies, the shown index is clamped. Every restored video is paused.
pub(crate) fn from_json(json: &str) -> Option<Spaces> {
    if json.len() > 256 * 1024 {
        return None;
    }
    let st: Stored = serde_json::from_str(json).ok()?;
    if st.v != STORE_VERSION {
        return None;
    }
    let mut list = Vec::new();
    let mut cur = 0;
    for (n, sp) in st.spaces.into_iter().enumerate() {
        if list.len() >= MAX {
            break;
        }
        let Some(route) = route_from_code(&sp.route) else {
            continue;
        };
        if n == st.cur {
            cur = list.len();
        }
        let title = if sp.title.is_empty() {
            plain_title(&route)
        } else {
            cut(&sp.title)
        };
        let video = matches!(route, Route::Watch(_)).then(|| Video {
            pos: if sp.pos.is_finite() {
                sp.pos.max(0.0)
            } else {
                0.0
            },
            playing: false,
        });
        list.push(Space {
            route,
            back: visits_back(sp.back),
            fwd: visits_back(sp.fwd),
            y: if sp.y.is_finite() { sp.y.max(0.0) } else { 0.0 },
            title,
            library_tab: sp.tab.chars().take(20).collect(),
            video,
            stream: None,
            fresh: false,
        });
    }
    if list.is_empty() {
        return None;
    }
    let cur = cur.min(list.len() - 1);
    Some(Spaces {
        list,
        cur,
        closed: Vec::new(),
    })
}

thread_local! {
    /// A row may be in the database, so a drop to one space clears it.
    static STORED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static SPACES: std::cell::RefCell<Option<Spaces>> = const { std::cell::RefCell::new(None) };
}

/// A profile switch: one Home space again; the new profile's saved spaces come back by
/// `spaces_restore`.
pub(crate) fn reset() {
    SPACES.with_borrow_mut(|s| *s = None);
    STORED.set(false);
}

#[cfg(test)]
pub(crate) fn test_fill() {
    with(|s| {
        s.add(Space::new(Route::Search("x".into()), "x"), true);
    });
    STORED.set(true);
}

#[cfg(test)]
pub(crate) fn test_holds() -> bool {
    SPACES.with_borrow(Option::is_some) || STORED.get()
}

/// Run `f` on the spaces (made on first use with Home). Never call anything that can
/// reach `with` again from inside `f`, and never run a menu or a dialog in it.
pub(crate) fn with<R>(f: impl FnOnce(&mut Spaces) -> R) -> R {
    SPACES.with_borrow_mut(|s| {
        f(s.get_or_insert_with(|| Spaces::new(Space::new(Route::Home, "Home"))))
    })
}

pub(crate) fn set_stored(on: bool) -> bool {
    STORED.replace(on)
}

pub(crate) fn replace(s: Spaces) {
    SPACES.with_borrow_mut(|x| *x = Some(s));
}

#[cfg(feature = "test-hooks")]
thread_local!(static SWAP: std::cell::Cell<Option<Instant>> = const { std::cell::Cell::new(None) });

/// Test builds: a swap begins (the key press reached the app).
pub(crate) fn mark_swap() {
    #[cfg(feature = "test-hooks")]
    SWAP.set(Some(Instant::now()));
}

/// Test builds: log the time since the swap began.
pub(crate) fn report(what: &str) {
    #[cfg(feature = "test-hooks")]
    if let Some(t) = SWAP.get() {
        eprintln!(
            "mica: swap {what} {:.0} ms",
            t.elapsed().as_secs_f64() * 1e3
        );
    }
    #[cfg(not(feature = "test-hooks"))]
    let _ = what;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sp(n: usize) -> Spaces {
        let mut s = Spaces::new(Space::new(Route::Home, "Home"));
        for i in 1..n {
            assert!(s.add(Space::new(Route::Search(format!("q{i}")), "q"), true));
        }
        s
    }

    #[test]
    fn a_new_space_opens_after_the_shown_one() {
        let mut s = sp(3);
        s.cur = 0;
        s.add(Space::new(Route::Settings, "S"), true);
        assert_eq!(s.cur, 1);
        assert_eq!(s.list[1].route, Route::Settings);
        assert_eq!(s.len(), 4);
    }

    #[test]
    fn background_add_keeps_the_shown_one() {
        let mut s = sp(2);
        s.cur = 0;
        s.add(Space::new(Route::Watch("x".into()), "x"), false);
        assert_eq!(s.cur, 0);
        assert_eq!(s.list[1].route, Route::Watch("x".into()));
    }

    #[test]
    fn at_most_twelve() {
        let mut s = sp(MAX);
        assert!(s.full());
        assert!(!s.add(Space::new(Route::Home, "h"), true));
        assert_eq!(s.len(), MAX);
    }

    #[test]
    fn swapping_wraps_round() {
        let s = sp(3);
        assert_eq!(s.step(2, 1), 0);
        assert_eq!(s.step(0, -1), 2);
        assert_eq!(s.step(1, 1), 2);
    }

    #[test]
    fn closing_shows_the_right_one_then_the_left() {
        let mut s = sp(4);
        s.cur = 1;
        assert_eq!(s.close(1), Some(1));
        assert_eq!(s.list[s.cur].route, Route::Search("q2".into()));
        s.cur = s.len() - 1;
        let last = s.cur;
        assert_eq!(s.close(last), Some(last - 1));
    }

    #[test]
    fn closing_another_keeps_the_shown_one() {
        let mut s = sp(4);
        s.cur = 2;
        let shown = s.list[2].route.clone();
        s.close(0);
        assert_eq!(s.list[s.cur].route, shown);
        s.close(s.len() - 1);
        assert_eq!(s.list[s.cur].route, shown);
    }

    #[test]
    fn the_last_space_does_not_close() {
        let mut s = sp(1);
        assert_eq!(s.close(0), None);
        assert_eq!(s.len(), 1);
    }

    #[test]
    fn reopen_brings_back_the_last_closed() {
        let mut s = sp(3);
        s.close(1);
        s.close(1);
        assert_eq!(s.len(), 1);
        let at = s.reopen().expect("one to bring back");
        assert_eq!(s.list[at].route, Route::Search("q2".into()));
        assert!(s.reopen().is_some());
        assert!(s.reopen().is_none());
    }

    #[test]
    fn reopen_respects_the_limit() {
        let mut s = sp(MAX);
        s.close(3);
        s.add(Space::new(Route::Home, "h"), false);
        assert!(s.reopen().is_none());
    }

    #[test]
    fn streams_stay_in_the_two_spaces_left_last() {
        let mut s = sp(4);
        for sp in &mut s.list {
            sp.stream = Some(Stream {
                id: "a".into(),
                raw: "x".into(),
                spec: None,
                at: Instant::now(),
            });
        }
        s.trim_streams(2);
        let kept: Vec<usize> = (0..4).filter(|i| s.list[*i].stream.is_some()).collect();
        assert_eq!(kept.len(), 2);
        assert!(kept.contains(&2));
    }

    #[test]
    fn a_big_stream_answer_is_not_kept() {
        let mut s = sp(2);
        s.list[0].stream = Some(Stream {
            id: "a".into(),
            raw: "x".repeat(STREAM_MAX + 1),
            spec: None,
            at: Instant::now(),
        });
        s.trim_streams(0);
        assert!(s.list[0].stream.is_none());
    }

    #[test]
    fn routes_round_trip() {
        for r in [
            Route::Home,
            Route::Page(4),
            Route::Search("football: live".into()),
            Route::Channel("UCx".into()),
            Route::Watch("abc".into()),
            Route::Shorts("s".into()),
            Route::Playlist("p".into()),
            Route::Settings,
        ] {
            assert_eq!(route_from_code(&route_code(&r)), Some(r));
        }
    }

    #[test]
    fn bad_route_codes_are_refused() {
        for bad in [
            "",
            "nope",
            "page:99",
            "page:x",
            "watch:",
            "watch:a\nb",
            "search",
        ] {
            assert_eq!(route_from_code(bad), None, "{bad}");
        }
    }

    #[test]
    fn stored_spaces_come_back_paused() {
        let mut s = sp(3);
        s.list[1].route = Route::Watch("v1".into());
        s.list[1].video = Some(Video {
            pos: 83.5,
            playing: true,
        });
        s.list[1].title = "A video".into();
        s.cur = 1;
        let back = from_json(&to_json(&s)).expect("reads");
        assert_eq!(back.len(), 3);
        assert_eq!(back.cur, 1);
        assert_eq!(back.list[1].title, "A video");
        assert_eq!(
            back.list[1].video,
            Some(Video {
                pos: 83.5,
                playing: false
            })
        );
        assert!(!back.list[1].fresh);
    }

    #[test]
    fn damaged_json_gives_nothing() {
        for bad in [
            "",
            "{",
            "[]",
            "null",
            r#"{"v":2,"cur":0,"spaces":[]}"#,
            r#"{"v":1,"cur":0,"spaces":[]}"#,
            r#"{"v":1,"cur":0,"spaces":[{"route":"zzz"}]}"#,
        ] {
            assert!(from_json(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn a_damaged_space_is_skipped_and_the_rest_kept() {
        let j = r#"{"v":1,"cur":2,"spaces":[{"route":"home"},{"route":"bogus"},{"route":"settings","y":-5}]}"#;
        let s = from_json(j).expect("two good ones");
        assert_eq!(s.len(), 2);
        assert_eq!(s.cur, 1);
        assert_eq!(s.list[1].y, 0.0);
    }

    #[test]
    fn stored_lists_are_limited() {
        let many: Vec<String> = (0..40).map(|i| format!("[\"watch:v{i}\",1.0]")).collect();
        let sp: Vec<String> = (0..20)
            .map(|_| format!(r#"{{"route":"home","back":[{}]}}"#, many.join(",")))
            .collect();
        let j = format!(r#"{{"v":1,"cur":99,"spaces":[{}]}}"#, sp.join(","));
        let s = from_json(&j).expect("reads");
        assert_eq!(s.len(), MAX);
        assert_eq!(s.cur, 0);
        assert_eq!(s.list[0].back.len(), VISITS_MAX);
    }

    #[test]
    fn long_text_is_cut() {
        let mut s = sp(1);
        s.list[0].route = Route::Search("a".repeat(5000));
        s.list[0].title = "t".repeat(5000);
        let j = to_json(&s);
        assert!(j.len() < 2000);
    }
}
