//! Handoff: while a video plays, an `NSUserActivity` for its youtube.com address (with the
//! second it is at) lets a nearby iPhone or iPad of the same iCloud account continue it in
//! the browser or the YouTube app. Nothing is advertised while paused, live, in Incognito or
//! with history paused. Test copies (`test-hooks`) log instead of advertising.

use std::cell::RefCell;
use std::time::{Duration, Instant};

use objc2::AnyThread;
use objc2::rc::Retained;
use objc2_foundation::{NSString, NSURL, NSUserActivity};

const ACTIVITY: &str = "NSUserActivityTypeBrowsingWeb";
const REFRESH: Duration = Duration::from_secs(10);

struct Current {
    id: String,
    at: Instant,
    activity: Option<Retained<NSUserActivity>>,
}

thread_local!(static CURRENT: RefCell<Option<Current>> = const { RefCell::new(None) });

/// The address a device continues at.
fn url_for(id: &str, seconds: u64) -> String {
    format!("https://www.youtube.com/watch?v={id}&t={seconds}")
}

/// Called from the player's tick (main thread).
pub(crate) fn tick(id: &str, position: f64, playing: bool, live: bool) {
    if !playing || live || !crate::state::may_remember() || !crate::links::valid_id(id) {
        return stop();
    }
    let seconds = position.max(0.0) as u64;
    CURRENT.with_borrow_mut(|cur| match cur {
        Some(c) if c.id == id => {
            if c.at.elapsed() < REFRESH {
                return;
            }
            c.at = Instant::now();
            set_url(c, seconds);
        }
        _ => {
            end(cur.take());
            let mut c = Current {
                id: id.to_owned(),
                at: Instant::now(),
                activity: None,
            };
            start(&mut c, seconds);
            *cur = Some(c);
        }
    });
}

/// Playback stopped.
pub(crate) fn stop() {
    CURRENT.with_borrow_mut(|c| end(c.take()));
}

fn end(c: Option<Current>) {
    let Some(c) = c else { return };
    if cfg!(feature = "test-hooks") {
        eprintln!("handoff: stop {}", c.id);
    }
    if let Some(a) = c.activity {
        a.invalidate();
    }
}

fn start(c: &mut Current, seconds: u64) {
    if cfg!(feature = "test-hooks") {
        eprintln!("handoff: advertise {}", url_for(&c.id, seconds));
        return;
    }
    let a = NSUserActivity::initWithActivityType(
        NSUserActivity::alloc(),
        &NSString::from_str(ACTIVITY),
    );
    c.activity = Some(a);
    set_url(c, seconds);
    if let Some(a) = &c.activity {
        a.becomeCurrent();
    }
}

fn set_url(c: &Current, seconds: u64) {
    let url = url_for(&c.id, seconds);
    if cfg!(feature = "test-hooks") {
        eprintln!("handoff: update {url}");
        return;
    }
    if let Some(a) = &c.activity {
        a.setWebpageURL(NSURL::URLWithString(&NSString::from_str(&url)).as_deref());
        a.setNeedsSave(true);
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn address_carries_the_second() {
        assert_eq!(
            super::url_for("dQw4w9WgXcQ", 83),
            "https://www.youtube.com/watch?v=dQw4w9WgXcQ&t=83"
        );
    }
}
