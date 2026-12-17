//! Cinema sound: live port of the approved version 3 (design/cinema-sound/). Contract stub: pass-through for now.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Output {
    Speakers,
    Headphones,
}

pub struct CinemaSound {
    gain: f32,
}

impl CinemaSound {
    pub const RATE: u32 = 48_000;
    const DELAY: usize = 304;

    /// `trim_db` is a gain in dB applied to the input first; normally <= 0, as returned by `trim_for`.
    pub fn new(_output: Output, trim_db: f32) -> Self {
        Self {
            gain: 10f32.powf(trim_db / 20.0),
        }
    }

    /// Interleaved stereo f32, any length, in place. The result is delayed by `delay()` frames.
    pub fn process(&mut self, frames: &mut [f32]) {
        for s in frames {
            *s *= self.gain;
        }
    }

    /// Frames of delay; constant.
    pub fn delay(&self) -> usize {
        Self::DELAY
    }

    /// After a seek: silence in all memory.
    pub fn reset(&mut self) {}
}

/// Gain in dB to apply to the input of a film of this loudness (<= 0), so the voice keeps its level and the limiter rarely works.
pub fn trim_for(lufs: Option<f32>) -> f32 {
    let _ = lufs;
    -6.0
}
