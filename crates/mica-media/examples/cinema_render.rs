//! Render a 16-bit stereo 48 kHz WAV through cinema sound, time-aligned: cinema_render in.wav out.wav speakers|headphones [trim_db]
use mica_media::cinema_sound::{CinemaSound, Output};
use std::time::Instant;

fn main() {
    let a: Vec<String> = std::env::args().collect();
    if a.len() < 4 {
        eprintln!("usage: cinema_render in.wav out.wav speakers|headphones [trim_db]");
        std::process::exit(2);
    }
    let bytes = std::fs::read(&a[1]).expect("read input");
    let data = bytes
        .windows(4)
        .position(|w| w == b"data")
        .expect("data chunk")
        + 8;
    let mut x: Vec<f32> = bytes[data..]
        .as_chunks::<2>()
        .0
        .iter()
        .map(|c| i16::from_le_bytes(*c) as f32 / 32768.0)
        .collect();
    let out = if a[3] == "headphones" {
        Output::Headphones
    } else {
        Output::Speakers
    };
    let trim = a.get(4).and_then(|v| v.parse().ok()).unwrap_or(0.0);
    let mut fx = CinemaSound::new(out, trim);
    if let (Some(r), Some(h)) = (
        a.get(5).and_then(|v| v.parse().ok()),
        a.get(6).and_then(|v| v.parse().ok()),
    ) {
        fx.debug_scale(r, h);
    }
    let delay = fx.delay();
    let n = x.len() / 2;
    x.extend(std::iter::repeat_n(0.0, delay * 2));
    let t = Instant::now();
    for block in x.chunks_mut(4096) {
        fx.process(block);
    }
    let secs = t.elapsed().as_secs_f64();
    let y = &x[delay * 2..delay * 2 + n * 2];
    let (red, frames) = fx.limiter_stats();
    eprintln!(
        "{} s of sound in {:.3} s = {:.2} % of one core; delay {} frames; limiter max {:.2} dB over {} frames; memory {} KB",
        n as f64 / 48000.0,
        secs,
        100.0 * secs / (n as f64 / 48000.0),
        delay,
        red,
        frames,
        fx.memory_bytes() / 1024
    );
    let mut seed = 1u32;
    let mut rnd = || {
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        (seed >> 8) as f32 / 16777216.0
    };
    let mut w = Vec::with_capacity(44 + y.len() * 2);
    w.extend(b"RIFF");
    w.extend(((36 + y.len() * 2) as u32).to_le_bytes());
    w.extend(b"WAVEfmt ");
    w.extend(16u32.to_le_bytes());
    w.extend(1u16.to_le_bytes());
    w.extend(2u16.to_le_bytes());
    w.extend(48000u32.to_le_bytes());
    w.extend(192000u32.to_le_bytes());
    w.extend(4u16.to_le_bytes());
    w.extend(16u16.to_le_bytes());
    w.extend(b"data");
    w.extend(((y.len() * 2) as u32).to_le_bytes());
    for &s in y {
        let q = ((s + (rnd() - rnd()) / 32768.0) * 32768.0)
            .round()
            .clamp(-32768.0, 32767.0) as i16;
        w.extend(q.to_le_bytes());
    }
    std::fs::write(&a[2], w).expect("write output");
}
