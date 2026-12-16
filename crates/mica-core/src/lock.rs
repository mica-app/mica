//! Lock in: lock chosen features, or the whole app, for a while. Pure rules, no clock
//! of its own: the caller passes the wall time. The lock counts down by the time that
//! really passed (a clock set backwards adds nothing, so it cannot stretch the lock), is
//! stored as text so it survives a restart, and can always be ended by waiting a minute,
//! so nobody is locked out for good. It is for focus, not secrecy.

use serde::{Deserialize, Serialize};

/// The setting that holds the lock ("" for none).
pub const KEY: &str = "lock_in";
/// Waiting this long unlocks, always.
pub const WAIT_MS: u64 = 60_000;
/// A stored lock claiming more than this is damaged and counted as "until I unlock it".
const MAX_MS: u64 = 48 * 3_600_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum What {
    Shorts,
    /// Suggestions on Home.
    Rows,
    /// Up next and autoplay.
    Next,
    Comments,
    App,
}

pub const ALL: [(What, &str); 5] = [
    (What::Shorts, "Shorts"),
    (What::Rows, "Suggestions on Home"),
    (What::Next, "Up next and autoplay"),
    (What::Comments, "Comments"),
    (What::App, "The whole app"),
];

/// How long, as chosen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Length {
    Minutes(u32),
    /// Until the next local midnight; the caller says how many ms away it is.
    Tomorrow(u64),
    Manual,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Lock {
    what: Vec<What>,
    /// Milliseconds left; `None` means until the person unlocks.
    left_ms: Option<u64>,
    /// The wall time (ms) of the last count-down.
    seen_ms: i64,
}

impl Lock {
    /// A new lock; `None` if nothing is chosen.
    pub fn new(what: &[What], length: Length, now_ms: i64) -> Option<Lock> {
        let mut w: Vec<What> = Vec::new();
        for x in what {
            if !w.contains(x) {
                w.push(*x);
            }
        }
        if w.is_empty() {
            return None;
        }
        let left_ms = match length {
            Length::Minutes(m) => Some(u64::from(m.clamp(1, 24 * 60)) * 60_000),
            Length::Tomorrow(ms) => Some(ms.clamp(60_000, 24 * 3_600_000)),
            Length::Manual => None,
        };
        Some(Lock {
            what: w,
            left_ms,
            seen_ms: now_ms,
        })
    }

    /// Count down by the time that passed since the last call; false once it has ended.
    pub fn tick(&mut self, now_ms: i64) -> bool {
        let passed = u64::try_from(now_ms.saturating_sub(self.seen_ms)).unwrap_or(0);
        self.seen_ms = self.seen_ms.max(now_ms);
        if let Some(left) = self.left_ms.as_mut() {
            *left = left.saturating_sub(passed);
            return *left > 0;
        }
        true
    }

    pub fn covers(&self, what: What) -> bool {
        self.what.contains(&What::App) || self.what.contains(&what)
    }

    pub fn what(&self) -> &[What] {
        &self.what
    }

    pub fn whole_app(&self) -> bool {
        self.what.contains(&What::App)
    }

    pub fn left_ms(&self) -> Option<u64> {
        self.left_ms
    }

    /// "until 14:30" is the caller's to write; this is the plain length left.
    pub fn describe_left(&self) -> String {
        match self.left_ms {
            None => "until you unlock it".into(),
            Some(ms) if ms >= 3_600_000 => {
                format!("{} h {} min left", ms / 3_600_000, ms % 3_600_000 / 60_000)
            }
            Some(ms) => format!("{} min left", ms.div_ceil(60_000)),
        }
    }

    pub fn to_setting(&self) -> String {
        serde_json::to_string(self).unwrap_or_default()
    }

    /// Read the stored text; damaged text is no lock, and an absurd length is Manual.
    pub fn from_setting(s: &str) -> Option<Lock> {
        let mut l: Lock = serde_json::from_str(s).ok()?;
        if l.what.is_empty() {
            return None;
        }
        if l.left_ms.is_some_and(|m| m > MAX_MS) {
            l.left_ms = None;
        }
        Some(l)
    }
}

/// "Wait a minute" to unlock early. The caller passes a monotonic time (ms since boot or
/// app start); a restart starts the wait again.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Wait {
    started: u64,
}

impl Wait {
    pub fn start(mono_ms: u64) -> Wait {
        Wait { started: mono_ms }
    }

    pub fn ready(&self, mono_ms: u64) -> bool {
        mono_ms.saturating_sub(self.started) >= WAIT_MS
    }

    pub fn seconds_left(&self, mono_ms: u64) -> u64 {
        (WAIT_MS.saturating_sub(mono_ms.saturating_sub(self.started))).div_ceil(1000)
    }
}

/// Milliseconds from `now_ms` (UTC) to the next local midnight for a zone `offset_min`
/// minutes east of UTC.
pub fn until_local_midnight(now_ms: i64, offset_min: i32) -> u64 {
    const DAY: i64 = 86_400_000;
    let local = now_ms + i64::from(offset_min) * 60_000;
    u64::try_from(DAY - local.rem_euclid(DAY)).unwrap_or(DAY as u64)
}

#[cfg(test)]
mod tests {
    use super::*;

    const T: i64 = 1_800_000_000_000;

    #[test]
    fn counts_down_by_real_time_and_ends() {
        let mut l = Lock::new(&[What::Shorts], Length::Minutes(25), T).expect("lock");
        assert!(l.covers(What::Shorts) && !l.covers(What::Comments));
        assert!(l.tick(T + 24 * 60_000));
        assert!(!l.tick(T + 25 * 60_000));
    }

    #[test]
    fn a_clock_set_backwards_cannot_stretch_it() {
        let mut l = Lock::new(&[What::Shorts], Length::Minutes(25), T).expect("lock");
        assert!(l.tick(T + 10 * 60_000));
        // Back a day: nothing is added and nothing is lost.
        assert!(l.tick(T - 86_400_000));
        assert_eq!(l.left_ms(), Some(15 * 60_000));
        // Time continues from the highest time seen, so the day back does not count twice.
        assert!(l.tick(T + 11 * 60_000));
        assert_eq!(l.left_ms(), Some(14 * 60_000));
    }

    #[test]
    fn survives_a_restart_through_its_setting_text() {
        let mut l = Lock::new(&[What::App, What::Comments], Length::Manual, T).expect("lock");
        let back = Lock::from_setting(&l.to_setting()).expect("read");
        assert_eq!(back, l);
        assert!(back.covers(What::Next) && back.whole_app());
        assert!(l.tick(T + 10 * 86_400_000), "manual never ends by itself");
    }

    #[test]
    fn damaged_or_absurd_settings_never_lock_for_good() {
        assert!(Lock::from_setting("").is_none());
        assert!(Lock::from_setting("{nope").is_none());
        let huge = r#"{"what":["shorts"],"left_ms":99999999999999,"seen_ms":0}"#;
        let l = Lock::from_setting(huge).expect("read");
        assert_eq!(
            l.left_ms(),
            None,
            "counted as until-I-unlock, which waiting always ends"
        );
        assert!(Lock::from_setting(r#"{"what":[],"left_ms":5,"seen_ms":0}"#).is_none());
    }

    #[test]
    fn nothing_chosen_is_no_lock_and_lengths_are_bounded() {
        assert!(Lock::new(&[], Length::Manual, T).is_none());
        let l = Lock::new(&[What::Rows, What::Rows], Length::Minutes(u32::MAX), T).expect("lock");
        assert_eq!(l.left_ms(), Some(24 * 3_600_000));
    }

    #[test]
    fn waiting_a_minute_always_unlocks() {
        let w = Wait::start(5_000);
        assert!(!w.ready(64_999));
        assert_eq!(w.seconds_left(5_000), 60);
        assert!(w.ready(65_000));
        // A monotonic clock that restarts below the start cannot hold the wait forever.
        assert!(!Wait::start(100_000).ready(0));
        assert!(Wait::start(100_000).ready(160_000));
    }

    #[test]
    fn until_tomorrow_is_the_next_local_midnight() {
        // 2027-01-15 22:00 in UTC+5:30 is 16:30 UTC; two hours to midnight.
        let now = 1_799_958_000_000 / 86_400_000 * 86_400_000 + 16 * 3_600_000 + 30 * 60_000;
        assert_eq!(until_local_midnight(now, 330), 2 * 3_600_000);
        assert_eq!(until_local_midnight(0, 0), 86_400_000);
    }

    #[test]
    fn describes_what_is_left() {
        let l = Lock::new(&[What::Next], Length::Minutes(180), T).expect("lock");
        assert_eq!(l.describe_left(), "3 h 0 min left");
        let m = Lock::new(&[What::Next], Length::Minutes(25), T).expect("lock");
        assert_eq!(m.describe_left(), "25 min left");
    }
}
