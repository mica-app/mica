//! The sleep timer: when to stop and how quiet the sound is on the way there. The player
//! code in `playback.rs` does the pausing and the volume.

use std::cell::Cell;
use std::time::{Duration, Instant};

use mica_core::settings::SleepDefault;

/// The sound fades out over this long, then the video pauses.
pub const FADE_SECS: f64 = 5.0;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Timer {
    Off,
    EndOfVideo,
    At(Instant),
}

thread_local!(static TIMER: Cell<Timer> = const { Cell::new(Timer::Off) });

pub fn get() -> Timer {
    TIMER.get()
}

pub fn set(t: Timer) {
    TIMER.set(t);
}

pub fn after_minutes(m: u64) -> Timer {
    Timer::At(Instant::now() + Duration::from_secs(m * 60))
}

/// What the Sleep timer setting arms when a video is opened by hand.
pub fn from_default(d: SleepDefault) -> Timer {
    match d {
        SleepDefault::Off => Timer::Off,
        SleepDefault::EndOfVideo => Timer::EndOfVideo,
        SleepDefault::Min15 => after_minutes(15),
        SleepDefault::Min30 => after_minutes(30),
        SleepDefault::Min60 => after_minutes(60),
    }
}

/// Seconds until the timer fires; `video_left` is the video's remaining time at the
/// current speed. `None` when the timer is off.
pub fn left(t: Timer, now: Instant, video_left: f64) -> Option<f64> {
    match t {
        Timer::Off => None,
        Timer::EndOfVideo => Some(video_left),
        Timer::At(at) => Some(at.saturating_duration_since(now).as_secs_f64()),
    }
}

/// How much of the chosen volume is left with `left` seconds to go.
pub fn fade_gain(left: f64) -> f32 {
    (left / FADE_SECS).clamp(0.0, 1.0) as f32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_sound_fades_over_the_last_five_seconds() {
        assert_eq!(fade_gain(30.0), 1.0);
        assert_eq!(fade_gain(5.0), 1.0);
        assert!((fade_gain(2.5) - 0.5).abs() < 1e-6);
        assert_eq!(fade_gain(0.0), 0.0);
        assert_eq!(fade_gain(-1.0), 0.0);
    }

    #[test]
    fn time_left_depends_on_the_kind_of_timer() {
        let now = Instant::now();
        assert_eq!(left(Timer::Off, now, 9.0), None);
        assert_eq!(left(Timer::EndOfVideo, now, 9.0), Some(9.0));
        let t = Timer::At(now + Duration::from_secs(60));
        assert!((left(t, now, 9.0).unwrap() - 60.0).abs() < 1e-6);
        assert_eq!(left(t, now + Duration::from_secs(90), 9.0), Some(0.0));
    }

    #[test]
    fn defaults_arm_the_matching_timer() {
        assert_eq!(from_default(SleepDefault::Off), Timer::Off);
        assert_eq!(from_default(SleepDefault::EndOfVideo), Timer::EndOfVideo);
        assert!(matches!(from_default(SleepDefault::Min30), Timer::At(_)));
    }
}
