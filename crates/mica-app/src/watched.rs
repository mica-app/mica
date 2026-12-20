//! "Hide watched videos": takes videos the person has watched out of Home, Subscriptions
//! and search. History, Downloads, Watch later and playlists never go through here.

use std::cell::RefCell;
use std::collections::HashSet;
use std::time::{Duration, Instant};

use mica_core::settings::HideWatched;
use mica_yt::feed::VideoItem;

use crate::state;

/// Long enough that a screen of lists reads the store once, short enough that a video
/// watched a moment ago is gone when the person comes back.
const FRESH: Duration = Duration::from_secs(5);

thread_local! {
    static SEEN: RefCell<Option<(Instant, HashSet<String>)>> = const { RefCell::new(None) };
}

/// A profile switch: the old profile's watched ids must not hide the new one's videos.
pub(crate) fn reset() {
    SEEN.with_borrow_mut(|c| *c = None);
}

#[cfg(test)]
pub(crate) fn test_fill() {
    SEEN.with_borrow_mut(|c| *c = Some((Instant::now(), HashSet::from(["a".to_owned()]))));
}

#[cfg(test)]
pub(crate) fn test_holds() -> bool {
    SEEN.with_borrow(Option::is_some)
}

fn with_seen<R>(f: impl FnOnce(&HashSet<String>) -> R) -> R {
    SEEN.with_borrow_mut(|c| {
        if c.as_ref().is_none_or(|(at, _)| at.elapsed() > FRESH) {
            let ids = state::read_now(|s| s.watched_ids()).unwrap_or_default();
            *c = Some((Instant::now(), ids.into_iter().collect()));
        }
        let (_, set) = c.get_or_insert_with(|| (Instant::now(), HashSet::new()));
        f(set)
    })
}

/// Take the watched videos out of a list when the setting is on.
pub(crate) fn drop_watched(items: &mut Vec<VideoItem>) {
    if state::get::<HideWatched>() {
        with_seen(|w| items.retain(|v| !w.contains(&v.id)));
    }
}

/// The same for Home's lists, except the ones made from history on purpose
/// (Continue watching and the rows built from what was watched).
pub(crate) fn drop_watched_home(i: &mut crate::home::Input) {
    if !state::get::<HideWatched>() {
        return;
    }
    with_seen(|w| {
        let keep = |l: &mut Vec<VideoItem>| l.retain(|v| !w.contains(&v.id));
        for l in [&mut i.fresh, &mut i.mix, &mut i.shorts] {
            keep(l);
        }
        for t in i.topics.iter_mut().chain(i.more.iter_mut()) {
            keep(&mut t.1);
        }
    });
}
