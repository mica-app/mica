//! Viewing time: seconds actually watched, counted while a video or a Short plays (not
//! from history entries), kept per local day, channel and kind in the profile's own store.
//! Nothing is counted in Incognito or while history is paused. An optional daily limit
//! reminds gently, or, if the person chose "Stop when reached", locks the app until
//! tomorrow through Lock in's gate.

use std::cell::RefCell;
use std::collections::HashMap;

use mica_core::lock::What;
use mica_core::settings::{DailyLimit, DailyLimitCustom, DailyLimitStop, LockAuth};

use crate::lockin::{self, Choice};
use crate::state;

/// Longest gap between two calls that still counts as continuous playing.
const GAP_MS: i64 = 2_500;
/// Counted seconds are written at least this often, and when playing stops.
const FLUSH_MS: i64 = 10_000;

#[derive(Default)]
struct Meter {
    day: i64,
    /// Seconds stored for `day` when the store answered; `None` until then.
    base: Option<i64>,
    loading: bool,
    /// Seconds counted for `day` since this run began counting it.
    added: i64,
    last_ms: Option<i64>,
    carry_ms: i64,
    pending: HashMap<(i64, String, bool), i64>,
    flushed_ms: i64,
    reminded_day: Option<i64>,
    /// The watch page's video and its channel's name.
    titled: (String, String),
}

/// Local days since 1970 at `now_ms`, `offset_min` minutes east of UTC.
pub(crate) fn day_of(now_ms: i64, offset_min: i32) -> i64 {
    (now_ms / 1000 + i64::from(offset_min) * 60).div_euclid(86_400)
}

impl Meter {
    /// Count the time since the last call if the video was playing then and is now.
    /// Returns the seconds added.
    fn credit(&mut self, now_ms: i64, day: i64, playing: bool, channel: &str, short: bool) -> i64 {
        if !playing {
            self.last_ms = None;
            return 0;
        }
        if day != self.day {
            self.day = day;
            self.base = None;
            self.loading = false;
            self.added = 0;
        }
        let gap = self.last_ms.map_or(0, |l| now_ms - l);
        self.last_ms = Some(now_ms);
        if !(0..=GAP_MS).contains(&gap) {
            return 0;
        }
        self.carry_ms += gap;
        let secs = self.carry_ms / 1000;
        self.carry_ms %= 1000;
        if secs > 0 {
            *self
                .pending
                .entry((day, channel.to_owned(), short))
                .or_default() += secs;
            self.added += secs;
        }
        secs
    }

    fn today(&self) -> i64 {
        self.base.unwrap_or(0) + self.added
    }

    /// The limit is reached, and not yet announced today.
    fn limit_hit(&self, limit_s: i64) -> bool {
        self.base.is_some()
            && self.today() >= limit_s
            && self.reminded_day != Some(self.day)
            && self.last_ms.is_some()
    }

    fn take_pending(&mut self) -> Vec<((i64, String, bool), i64)> {
        self.pending.drain().collect()
    }
}

thread_local! {
    static METER: RefCell<Meter> = RefCell::new(Meter::default());
}

/// The daily limit in minutes, if one is set.
pub(crate) fn limit_minutes() -> Option<u32> {
    match state::get::<DailyLimit>().as_str() {
        "off" => None,
        "custom" => Some(u32::from(state::get::<DailyLimitCustom>())),
        n => n.parse().ok().filter(|m| *m > 0),
    }
}

/// "1 h 5 min", "45 min", "under a minute".
pub(crate) fn duration_text(secs: i64) -> String {
    let m = secs.max(0) / 60;
    match (m / 60, m % 60) {
        (0, 0) => "under a minute".into(),
        (0, m) => format!("{m} min"),
        (h, 0) => format!("{h} h"),
        (h, m) => format!("{h} h {m} min"),
    }
}

/// The watch page knows video `id`'s channel by name.
pub(crate) fn note_channel(id: &str, channel: &str) {
    if channel.is_empty() {
        return;
    }
    METER.with_borrow_mut(|m| m.titled = (id.to_owned(), channel.to_owned()));
}

/// Called from each playback tick of the Watch page.
pub(crate) fn watching(id: &str, playing: bool) {
    let channel = METER.with_borrow(|m| (m.titled.0 == id).then(|| m.titled.1.clone()));
    count(playing, channel.as_deref().unwrap_or(""), false);
}

/// Called from each tick of the Shorts player with the Short that is showing.
pub(crate) fn watching_short(channel: &str, playing: bool) {
    count(playing, channel, true);
}

fn count(playing: bool, channel: &str, short: bool) {
    if !playing {
        METER.with_borrow_mut(|m| m.last_ms = None);
        flush();
        return;
    }
    if !state::may_remember() {
        METER.with_borrow_mut(|m| m.last_ms = None);
        return;
    }
    let now = lockin::now_ms();
    let day = day_of(now, lockin::tz_offset_min());
    let (need_load, flush_now, hit) = METER.with_borrow_mut(|m| {
        m.credit(now, day, true, channel, short);
        let need_load = m.base.is_none() && !m.loading;
        m.loading |= need_load;
        let limit = limit_minutes().map_or(i64::MAX, |l| i64::from(l) * 60);
        (
            need_load,
            m.base.is_some() && now - m.flushed_ms >= FLUSH_MS,
            m.limit_hit(limit),
        )
    });
    if need_load {
        load_today(day);
    }
    if flush_now {
        flush();
    }
    if hit {
        reached();
    }
}

fn load_today(day: i64) {
    state::with_store(
        move |s| s.watch_days(day, day),
        move |_, r| {
            METER.with_borrow_mut(|m| {
                if m.day == day {
                    m.base = Some(r.map_or(0, |d| d.iter().map(|t| t.long_s + t.short_s).sum()));
                    m.loading = false;
                }
            });
        },
    );
}

/// Write what was counted since the last write.
pub(crate) fn flush() {
    let rows = METER.with_borrow_mut(|m| {
        if m.base.is_none() {
            return Vec::new();
        }
        m.flushed_ms = lockin::now_ms();
        m.take_pending()
    });
    if rows.is_empty() {
        return;
    }
    state::write(move |s| {
        for ((day, channel, short), secs) in rows {
            s.add_watch_time(day, &channel, short, secs)?;
        }
        Ok(())
    });
}

/// A profile switch: nothing counted belongs to the next profile.
pub(crate) fn reset() {
    METER.with_borrow_mut(|m| *m = Meter::default());
}

fn reached() {
    let Some(minutes) = limit_minutes() else {
        return;
    };
    METER.with_borrow_mut(|m| m.reminded_day = Some(m.day));
    let stop = state::get::<DailyLimitStop>();
    // Later on the main thread: the caller is inside the playback tick, and a lock stops playback.
    crate::on_main(move |d| {
        if stop {
            let device = state::get::<LockAuth>();
            lockin::start(d, &[What::App], Choice::Tomorrow, device);
        } else {
            d.toast(&format!(
                "That is {} of viewing today, your daily limit",
                duration_text(i64::from(minutes) * 60)
            ));
        }
    });
}

/// Seconds counted but not written yet, as `(day, channel, short, seconds)`.
pub(crate) fn unwritten() -> Vec<(i64, String, bool, i64)> {
    METER.with_borrow(|m| {
        m.pending
            .iter()
            .map(|((d, c, k), s)| (*d, c.clone(), *k, *s))
            .collect()
    })
}

/// Test builds: fourteen days of made-up watching, so the page can be photographed.
#[cfg(feature = "test-hooks")]
pub(crate) fn test_seed() {
    let today = day_of(lockin::now_ms(), lockin::tz_offset_min());
    state::write(move |s| {
        let chans = [
            "Quiet Kitchen",
            "Ben's Bikes",
            "Field Notes",
            "Late Lectures",
            "Tiny Synths",
        ];
        for i in 0..14i64 {
            for (k, c) in chans.iter().enumerate() {
                let long = (i * 7 + k as i64 * 13) % 9 * 420 + 300;
                s.add_watch_time(today - i, c, false, long / (k as i64 + 1))?;
            }
            s.add_watch_time(today - i, "Quick Clips", true, (i * 5) % 7 * 150)?;
        }
        Ok(())
    });
}

/// Test builds: `statstoday:N` adds N seconds of watching to today, to cross a limit quickly.
#[cfg(feature = "test-hooks")]
pub(crate) fn test_today(secs: i64) {
    let today = day_of(lockin::now_ms(), lockin::tz_offset_min());
    state::write(move |s| s.add_watch_time(today, "Test channel", false, secs));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_only_continuous_playing() {
        let mut m = Meter::default();
        assert_eq!(m.credit(0, 1, true, "A", false), 0);
        assert_eq!(m.credit(500, 1, true, "A", false), 0);
        assert_eq!(m.credit(1000, 1, true, "A", false), 1);
        assert_eq!(m.credit(2000, 1, true, "A", false), 1);
        // A long gap (a pause the ticks did not report) is not watching time.
        assert_eq!(m.credit(60_000, 1, true, "A", false), 0);
        assert_eq!(m.credit(61_000, 1, true, "A", false), 1);
        // Paused: nothing, and the next play starts afresh.
        m.credit(62_000, 1, false, "A", false);
        assert_eq!(m.credit(70_000, 1, true, "A", false), 0);
        assert_eq!(m.credit(71_000, 1, true, "A", false), 1);
        assert_eq!(m.today(), 4);
    }

    #[test]
    fn splits_by_channel_kind_and_day() {
        let mut m = Meter::default();
        m.credit(0, 1, true, "A", false);
        m.credit(2000, 1, true, "A", false);
        m.credit(4000, 1, true, "B", true);
        m.credit(6000, 2, true, "B", true);
        let mut rows = m.take_pending();
        rows.sort();
        assert_eq!(
            rows,
            [
                ((1, "A".to_string(), false), 2),
                ((1, "B".to_string(), true), 2),
                ((2, "B".to_string(), true), 2),
            ]
        );
        // A new day starts its own total.
        assert_eq!((m.day, m.today()), (2, 2));
    }

    #[test]
    fn limit_fires_once_per_day_and_only_when_loaded() {
        let mut m = Meter::default();
        m.credit(0, 1, true, "A", false);
        for t in 1..=60 {
            m.credit(t * 1000, 1, true, "A", false);
        }
        assert!(!m.limit_hit(60), "the store has not answered yet");
        m.base = Some(0);
        assert!(m.limit_hit(60));
        assert!(!m.limit_hit(61));
        m.reminded_day = Some(1);
        assert!(!m.limit_hit(60));
    }

    #[test]
    fn days_follow_local_midnight() {
        let ist = 330;
        let before = (86_400 - 330 * 60 - 1) * 1000;
        assert_eq!(day_of(before, ist), 0);
        assert_eq!(day_of(before + 1000, ist), 1);
    }

    #[test]
    fn durations_read_plainly() {
        assert_eq!(duration_text(20), "under a minute");
        assert_eq!(duration_text(45 * 60), "45 min");
        assert_eq!(duration_text(3600), "1 h");
        assert_eq!(duration_text(3600 + 5 * 60 + 7), "1 h 5 min");
    }
}
