use super::dsp::Fft;
use super::*;

const SR: f64 = 48_000.0;

fn lcg(seed: u32, n: usize) -> Vec<f64> {
    let mut s = seed;
    (0..n)
        .map(|_| {
            s = s.wrapping_mul(1664525).wrapping_add(1013904223);
            (s >> 8) as f64 / 16777216.0 - 0.5
        })
        .collect()
}

fn dark(x: &[f64], fc: f64) -> Vec<f64> {
    let a = (-2.0 * PI * fc / SR).exp();
    let mut p = 0.0;
    x.iter()
        .map(|&v| {
            p = (1.0 - a) * v + a * p;
            p
        })
        .collect()
}

/// The synthetic fixture scene: same recipe as design/cinema-sound/fixture.py (voice-like centre, stereo pad, a pass, a wide hit).
fn fixture_signal(n: usize) -> Vec<[f64; 2]> {
    let t = |i: usize| i as f64 / SR;
    let mut out = vec![[0.0; 2]; n];
    let mut ph = 0.0;
    let mut sub_ph = 0.0;
    let (na, nb) = (dark(&lcg(1, n), 600.0), dark(&lcg(2, n), 600.0));
    for i in 0..n {
        let tt = t(i);
        let f0 = 118.0 + 20.0 * (2.0 * PI * tt / 1.1).sin();
        ph += 2.0 * PI * f0 / SR;
        let mut v = 0.0;
        for k in 1..=20 {
            let fk = k as f64 * f0;
            let ak = (k as f64).powf(-1.2)
                * (1.0
                    + 3.0 * (-((fk - 700.0) / 150.0).powi(2)).exp()
                    + 2.0 * (-((fk - 1800.0) / 250.0).powi(2)).exp());
            v += ak * (k as f64 * ph).sin();
        }
        let u = ((tt - 0.1) / 1.2).clamp(0.0, 1.0);
        let inw = if (0.1..=1.3).contains(&tt) { 1.0 } else { 0.0 };
        v *= (0.5 - 0.5 * (2.0 * PI * u).cos())
            * (0.6 + 0.4 * (2.0 * PI * 4.0 * (tt - 0.1)).sin())
            * inw
            * 0.16;
        let env = ((tt - 0.8) / 0.8).clamp(0.0, 1.0)
            * ((3.1 - tt) / 0.65).clamp(0.0, 1.0)
            * if tt >= 0.8 { 1.0 } else { 0.0 };
        let mut ch = [0.0; 2];
        for (c, o) in ch.iter_mut().enumerate() {
            for (k, fr) in [220.0, 277.18, 329.63, 440.0].iter().enumerate() {
                let det = if c == 1 { 1.003 } else { 0.997 };
                *o +=
                    0.03 * (2.0 * PI * fr * det * tt + 0.7 * k as f64 + 1.3 * c as f64).sin() * env;
            }
            *o += 0.06 * (2.0 * PI * 55.0 * tt).sin() * env;
        }
        let up = ((tt - 1.2) / 1.2).clamp(0.0, 1.0);
        let ep = if (1.2..=2.4).contains(&tt) {
            0.5 - 0.5 * (2.0 * PI * up).cos()
        } else {
            0.0
        };
        ch[0] += 0.12 * na[i] * ep * (up * PI / 2.0).cos();
        ch[1] += 0.12 * nb[i] * ep * (up * PI / 2.0).sin();
        let tau = (tt - 2.45).max(0.0);
        let on = if tt >= 2.45 {
            (1.0 - (-tau / 0.004).exp()) * 0.3
        } else {
            0.0
        };
        let (mut hl, mut hr) = (0.0, 0.0);
        for (f, d, a) in [
            (62.0, 0.5, 0.5),
            (93.0, 0.35, 0.4),
            (131.0, 0.3, 0.36),
            (165.0, 0.25, 0.9),
            (210.0, 0.2, 0.8),
            (280.0, 0.16, 0.66),
            (370.0, 0.12, 0.5),
        ] {
            hl += a * (2.0 * PI * f * tau).sin() * (-tau / d).exp();
            hr += a * (2.0 * PI * f * tau + 0.1).cos() * (-tau / d).exp();
        }
        sub_ph += 2.0 * PI * (32.0 + 26.0 * (-tau / 0.35).exp()) / SR;
        let sub = 0.5 * sub_ph.sin() * (-tau / 1.1).exp();
        ch[0] += (hl * 0.4 + sub) * on + v;
        ch[1] += (hr * 0.4 + sub) * on + v;
        out[i] = ch;
    }
    out
}

fn run(fx: &mut CinemaSound, x: &[f32], blocks: &[usize]) -> Vec<f32> {
    let mut y = x.to_vec();
    let (mut pos, mut b) = (0, 0);
    while pos < y.len() {
        let n = (blocks[b % blocks.len()] * 2).min(y.len() - pos);
        fx.process(&mut y[pos..pos + n]);
        pos += n;
        b += 1;
    }
    y
}

/// Render a whole signal and return it aligned with the input (delay removed, tail flushed).
fn render(output: Output, trim_db: f32, x: &[f32]) -> (Vec<f32>, CinemaSound) {
    let mut fx = CinemaSound::new(output, trim_db);
    let d = fx.delay();
    let mut y = x.to_vec();
    y.extend(std::iter::repeat_n(0.0, d * 2));
    let y = run(&mut fx, &y, &[4096]);
    (y[d * 2..].to_vec(), fx)
}

fn to_f32(sig: &[[f64; 2]], gain: f64) -> Vec<f32> {
    sig.iter()
        .flat_map(|s| [(s[0] * gain) as f32, (s[1] * gain) as f32])
        .collect()
}

fn bandpow(seg: &[f64], a: f64, b: f64) -> f64 {
    let n = seg.len();
    let fft = Fft::new(n);
    let (mut re, mut im) = (seg.to_vec(), vec![0.0; n]);
    fft.forward(&mut re, &mut im);
    let mut s = 0.0;
    for k in 0..=n / 2 {
        let f = k as f64 * SR / n as f64;
        if f >= a && f < b {
            s += re[k] * re[k] + im[k] * im[k];
        }
    }
    10.0 * (s + 1e-12).log10()
}

fn ch(y: &[f32], c: usize, start: usize, n: usize) -> Vec<f64> {
    (start..start + n).map(|i| y[i * 2 + c] as f64).collect()
}

const EDGES: [(f64, f64); 5] = [
    (20.0, 120.0),
    (120.0, 500.0),
    (500.0, 2000.0),
    (2000.0, 8000.0),
    (8000.0, 20000.0),
];
const W: usize = 32768;
const WV: usize = 7200;
const WM: usize = 69600;
const WT: usize = 124800;

fn metrics(y: &[f32]) -> Vec<(String, f64)> {
    let mut m = vec![];
    for (c, nm) in ["L", "R"].iter().enumerate() {
        m.push((
            format!("voice_{nm}"),
            bandpow(&ch(y, c, WV, W), 300.0, 3400.0),
        ));
        m.push((
            format!("room_{nm}"),
            bandpow(&ch(y, c, WT, W), 150.0, 4000.0),
        ));
    }
    let (l, r) = (ch(y, 0, WM, W), ch(y, 1, WM, W));
    let mid: Vec<f64> = l.iter().zip(&r).map(|(a, b)| 0.5 * (a + b)).collect();
    let side: Vec<f64> = l.iter().zip(&r).map(|(a, b)| 0.5 * (a - b)).collect();
    for (i, (a, b)) in EDGES.iter().enumerate() {
        m.push((format!("mid_b{i}"), bandpow(&mid, *a, *b)));
        m.push((format!("side_b{i}"), bandpow(&side, *a, *b)));
    }
    m
}

fn reference(mode: &str) -> Vec<(String, f64)> {
    include_str!("../../../../fixtures/cinema_sound_reference.txt")
        .lines()
        .filter_map(|l| {
            let mut p = l.split_whitespace();
            let (m, k, v) = (p.next()?, p.next()?, p.next()?);
            (m == mode).then(|| (k.to_string(), v.parse().unwrap()))
        })
        .collect()
}

fn compare(
    output: Output,
    mode: &str,
    room: f64,
    tol_main: f64,
    tol_room_bands: f64,
    tol_low: f64,
) {
    let x = to_f32(&fixture_signal(163_840), 1.0);
    let mut fx = CinemaSound::new(output, 0.0);
    fx.debug_scale(room, room);
    let d = fx.delay();
    let mut y = x.clone();
    y.extend(std::iter::repeat_n(0.0, d * 2));
    let y = run(&mut fx, &y, &[4096]);
    let live = metrics(&y[d * 2..]);
    let want = reference(mode);
    assert_eq!(live.len(), want.len());
    let top = live.iter().map(|m| m.1).fold(f64::MIN, f64::max);
    for ((k, a), (k2, b)) in live.iter().zip(&want) {
        assert_eq!(k, k2);
        let diff = a - b;
        println!("{mode} {k}: live {a:.2} reference {b:.2} diff {diff:+.2} dB");
        // far-from-main levels (more than 25 dB under the loudest band) are leakage and are not judged tightly
        let tol = if *a < top - 25.0 {
            tol_low
        } else if k.starts_with("voice") {
            0.05
        } else if k.starts_with("room") {
            tol_room_bands
        } else {
            tol_main
        };
        assert!(diff.abs() <= tol, "{mode} {k}: {diff:+.2} dB (limit {tol})");
    }
}

/// With the room and the bass harmonics off, the live chain matches the Python reference within 0.5 dB. The speaker version's hit window is
/// 1.2 dB off: the reference crosstalk filter is not causal, so the live one is a magnitude fit and a wide, phase-opposed hit shows it.
#[test]
fn matches_reference_without_room_speakers() {
    compare(Output::Speakers, "sp0", 0.0, 0.5, 1.3, 4.0);
}

#[test]
fn matches_reference_without_room_headphones() {
    compare(Output::Headphones, "hp0", 0.0, 0.5, 0.5, 4.0);
}

/// With the room on, the diffuser differs (the reference's is random noise, the live one is allpasses), so levels where the room matters differ by about a dB.
#[test]
fn matches_reference_speakers() {
    compare(Output::Speakers, "sp", 1.0, 1.6, 2.5, 4.0);
}

#[test]
fn matches_reference_headphones() {
    compare(Output::Headphones, "hp", 1.0, 1.6, 2.5, 4.0);
}

#[test]
fn output_does_not_depend_on_block_size() {
    let x = to_f32(&fixture_signal(96_000), 1.0);
    for output in [Output::Speakers, Output::Headphones] {
        let mut a = CinemaSound::new(output, -3.0);
        let whole = run(&mut a, &x, &[1 << 20]);
        let mut b = CinemaSound::new(output, -3.0);
        let mut rng = 7u32;
        let blocks: Vec<usize> = (0..400)
            .map(|_| {
                rng = rng.wrapping_mul(1664525).wrapping_add(1013904223);
                1 + (rng >> 16) as usize % 1999
            })
            .collect();
        let cut = run(&mut b, &x, &blocks);
        assert_eq!(whole, cut, "{output:?}: output changed with block size");
    }
}

#[test]
fn silence_stays_silent_without_denormals() {
    for output in [Output::Speakers, Output::Headphones] {
        let mut fx = CinemaSound::new(output, 0.0);
        let x = to_f32(&fixture_signal(60_000), 2.0);
        let mut y = run(&mut fx, &x, &[1000]);
        // the room rings for a few seconds, then everything must be exactly zero or normal numbers
        let mut z = vec![0.0f32; 48_000 * 2 * 40];
        fx.process(&mut z);
        y.extend(&z);
        assert!(
            y.iter().all(|v| *v == 0.0 || v.is_normal()),
            "denormal in output"
        );
        assert!(
            z[z.len() - 48_000..].iter().all(|v| v.abs() < 1e-6),
            "room must die away"
        );
        let mut fresh = CinemaSound::new(output, 0.0);
        let mut s = vec![0.0f32; 20_000];
        fresh.process(&mut s);
        assert!(s.iter().all(|v| *v == 0.0));
    }
}

#[test]
fn bad_input_is_safe() {
    for output in [Output::Speakers, Output::Headphones] {
        let mut fx = CinemaSound::new(output, 0.0);
        let mut x = to_f32(&fixture_signal(40_000), 1.0);
        for (i, v) in x.iter_mut().enumerate() {
            match i % 997 {
                0 => *v = f32::NAN,
                1 => *v = f32::INFINITY,
                2 => *v = f32::NEG_INFINITY,
                3 => *v = 1e30,
                4 => *v = f32::MIN_POSITIVE / 4.0,
                _ => {}
            }
        }
        let y = run(&mut fx, &x, &[333]);
        assert!(y.iter().all(|v| v.is_finite() && v.abs() <= 1.0));
        // and it recovers: clean input afterwards gives clean output
        let clean = to_f32(&fixture_signal(40_000), 0.5);
        let y2 = run(&mut fx, &clean, &[512]);
        assert!(y2.iter().all(|v| v.is_finite() && v.abs() <= 1.0));
    }
}

/// True peak of an interleaved stereo signal, 8x windowed-sinc oversampling (independent of the limiter's own detector), in dBFS.
fn true_peak_db(y: &[f32]) -> f64 {
    let taps: Vec<Vec<f64>> = (0..8)
        .map(|p| {
            let frac = p as f64 / 8.0;
            let h: Vec<f64> = (0..32)
                .map(|i| {
                    let t = (i as f64 - 15.0) - frac;
                    let s = if t.abs() < 1e-12 {
                        1.0
                    } else {
                        (PI * t).sin() / (PI * t)
                    };
                    s * (0.5 + 0.5 * (PI * t / 16.0).cos())
                })
                .collect();
            let sum: f64 = h.iter().sum();
            h.iter().map(|v| v / sum).collect()
        })
        .collect();
    let n = y.len() / 2;
    let mut peak = 0.0f64;
    for c in 0..2 {
        for i in 16..n.saturating_sub(17) {
            for h in &taps {
                let mut a = 0.0;
                for (k, w) in h.iter().enumerate() {
                    a += w * y[(i + k - 15) * 2 + c] as f64;
                }
                peak = peak.max(a.abs());
            }
        }
    }
    20.0 * peak.max(1e-12).log10()
}

#[test]
fn full_scale_square_wave_does_not_clip() {
    for output in [Output::Speakers, Output::Headphones] {
        for (f, trim) in [(100.0, 0.0), (1000.0, 0.0), (1000.0, trim_for(None))] {
            let n = 48_000 * 3;
            let mut x = Vec::with_capacity(n * 2);
            for i in 0..n {
                let s = if (i as f64 * f / SR).fract() < 0.5 {
                    1.0
                } else {
                    -1.0
                };
                x.push(s);
                x.push(-s * 0.9);
            }
            let (y, fx) = render(output, trim, &x);
            assert!(y.iter().all(|v| v.is_finite() && v.abs() < 1.0));
            let tp = true_peak_db(&y[48_000..]);
            let (red, _) = fx.limiter_stats();
            println!(
                "{output:?} square {f} Hz trim {trim:.1}: true peak {tp:.2} dBTP, limiter max {red:.1} dB"
            );
            assert!(tp < -1.0, "{output:?} {f} Hz: true peak {tp:.2}");
        }
    }
}

/// Cinema must never be quieter than the film, and is at most 0.4 dB louder, from quiet to hot films; peaks stay under -1 dBTP.
#[test]
fn cinema_is_as_loud_as_the_film() {
    for l in [-8.0, -11.0, -14.0, -18.0, -23.0] {
        let x = master_at(l, 24);
        let li = lufs_gated(&x);
        for output in [Output::Speakers, Output::Headphones] {
            let (y, fx) = render(output, trim_for(Some(l as f32)), &x);
            let diff = lufs_gated(&y) - li;
            let tp = true_peak_db(&y[48_000..]);
            let (red, engaged) = fx.limiter_stats();
            println!(
                "input {l} LUFS {output:?}: output {diff:+.2} dB, true peak {tp:.2}, final limiter max {red:.1} dB, share {:.1} %",
                100.0 * engaged as f64 / (x.len() / 2) as f64
            );
            // masters at -8 LUFS cannot be matched without the limiters flattening them: they get what the limiters allow
            let (lo, hi) = if l > -10.0 { (-0.6, 0.6) } else { (-0.05, 0.4) };
            assert!(
                diff >= lo && diff <= hi,
                "{output:?} at {l} LUFS: output {diff:+.2} dB against the input"
            );
            assert!(tp < -1.0 && y.iter().all(|v| v.abs() < 1.0));
        }
    }
}

/// The hot film: limiter numbers at the chosen trim (-14 LUFS, peaks at 0 dBFS).
#[test]
fn hot_film_stays_clean() {
    let x = master_at(-14.0, 16);
    for output in [Output::Speakers, Output::Headphones] {
        let trim = trim_for(Some(-14.0));
        let (y, fx) = render(output, trim, &x);
        let frames = x.len() as f64 / 2.0;
        let (red, engaged) = fx.limiter_stats();
        let mean = fx.limiter_reduction_sum() / frames;
        let tp = true_peak_db(&y[48_000..]);
        println!(
            "{output:?}: trim {trim:.2}, true peak {tp:.2}, limiter max {red:.2} dB mean {mean:.3} dB share {:.1} %",
            100.0 * engaged as f64 / frames
        );
        assert!(tp < -1.0);
        assert!(red < 6.0, "limiter max {red}");
        assert!(mean < 0.5, "limiter mean {mean}");
        assert!((engaged as f64 / frames) < 0.2);
        assert!(y.iter().all(|v| v.abs() < 1.0));
    }
}

/// A steady voice over bass hits: the final limiter's gain must not move the voice by 1 dB or more between the hits.
#[test]
fn voice_does_not_pump_with_bass_hits() {
    let (x, _) = speech_over(10, 0.8, 0.05);
    for output in [Output::Speakers, Output::Headphones] {
        let (range, deepest) = limiter_wobble(&x, output, trim_for(Some(lufs_gated(&x) as f32)));
        println!(
            "{output:?}: limiter gain moves {range:.2} dB between hits (deepest {deepest:.2})"
        );
        assert!(range < 1.0, "{output:?}: {range} dB");
    }
}

#[test]
fn trim_follows_the_measured_points() {
    assert!((trim_for(Some(-14.0)) - -4.4).abs() < 1e-5);
    assert!((trim_for(None) - trim_for(Some(-14.0))).abs() < 1e-6);
    assert!(trim_for(Some(f32::NAN)).is_finite());
    let mut prev = f32::MIN;
    for l in (-30..=-5).map(|v| v as f32) {
        let t = trim_for(Some(l));
        assert!(
            t <= 0.0 && t >= prev,
            "trim must grow with loudness: {l} gives {t}"
        );
        prev = t;
    }
}

#[test]
fn mono_source_stays_in_the_middle() {
    let sig = fixture_signal(96_000);
    let x: Vec<f32> = sig
        .iter()
        .flat_map(|s| {
            [
                s[0] as f32 * 0.0 + (s[0] + s[1]) as f32 * 0.5,
                (s[0] + s[1]) as f32 * 0.5,
            ]
        })
        .collect();
    let (y, _) = render(Output::Speakers, 0.0, &x);
    let (mut e, mut d) = (0.0f64, 0.0f64);
    for i in 0..y.len() / 2 {
        let (l, r) = (y[i * 2] as f64, y[i * 2 + 1] as f64);
        e += (l + r) * (l + r);
        d += (l - r) * (l - r);
    }
    assert!(y.iter().all(|v| v.is_finite()));
    println!("mono source: side/mid {:.1} dB", 10.0 * (d / e).log10());
    assert!(
        d / e < 0.05,
        "a mono source must stay mostly centred, side/mid was {}",
        d / e
    );
}

#[test]
fn delay_is_constant_and_correct() {
    let fx = CinemaSound::new(Output::Speakers, 0.0);
    assert_eq!(
        fx.delay(),
        CinemaSound::new(Output::Headphones, -9.0).delay()
    );
    // a centred tone burst comes out `delay()` frames later (centre path: small filter phase only)
    let d = fx.delay();
    let n = 48_000;
    let mut x = vec![0.0f32; n * 2];
    for i in 0..4000 {
        let w = (PI * i as f64 / 4000.0).sin().powi(2);
        let s = (0.3 * w * (2.0 * PI * 1000.0 * i as f64 / SR).sin()) as f32;
        x[(10_000 + i) * 2] = s;
        x[(10_000 + i) * 2 + 1] = s;
    }
    let (y, _) = render(Output::Speakers, 0.0, &x);
    // render() already removed `delay()` frames, so the burst must sit where it was (within the EQ phase, a few frames)
    let mut best = (0i64, f64::MIN);
    for lag in -40i64..=40 {
        let mut a = 0.0;
        for i in 8000..16000 {
            a += x[i * 2] as f64 * y[((i as i64 + lag) as usize) * 2] as f64;
        }
        if a > best.1 {
            best = (lag, a);
        }
    }
    println!("delay {d} frames; residual lag {}", best.0);
    assert!(best.0.abs() <= 3);
}

#[test]
fn reset_forgets_everything() {
    for output in [Output::Speakers, Output::Headphones] {
        let loud = to_f32(&fixture_signal(100_000), 3.0);
        let mut fx = CinemaSound::new(output, -2.0);
        let _ = run(&mut fx, &loud, &[777]);
        fx.reset();
        let probe = to_f32(&fixture_signal(30_000), 1.0);
        let after = run(&mut fx, &probe, &[777]);
        let mut fresh = CinemaSound::new(output, -2.0);
        let want = run(&mut fresh, &probe, &[777]);
        assert_eq!(after, want, "{output:?}: reset left something behind");
    }
}

#[test]
fn memory_is_small() {
    for output in [Output::Speakers, Output::Headphones] {
        let b = CinemaSound::new(output, 0.0).memory_bytes();
        println!("{output:?}: {} KB", b / 1024);
        assert!(b < 1_500_000);
    }
}

// ---------------------------------------------------------------- loudness and limiter behaviour at different input levels

/// BS.1770 integrated loudness (400 ms blocks, 75 % overlap, -70 LUFS absolute and -10 LU relative gates), 48 kHz stereo.
fn lufs_gated(x: &[f32]) -> f64 {
    let n = x.len() / 2;
    let mut z = vec![[0.0f64; 2]; n];
    for c in 0..2 {
        let (b1, a1) = (
            [1.53512485958697, -2.69169618940638, 1.19839281085285],
            [-1.69065929318241, 0.73248077421585],
        );
        let (b2, a2) = ([1.0, -2.0, 1.0], [-1.99004745483398, 0.99007225036621]);
        let (mut z1, mut z2) = ([0.0f64; 2], [0.0f64; 2]);
        for i in 0..n {
            let v = x[i * 2 + c] as f64;
            let y1 = b1[0] * v + z1[0];
            z1[0] = b1[1] * v - a1[0] * y1 + z1[1];
            z1[1] = b1[2] * v - a1[1] * y1;
            let y2 = b2[0] * y1 + z2[0];
            z2[0] = b2[1] * y1 - a2[0] * y2 + z2[1];
            z2[1] = b2[2] * y1 - a2[1] * y2;
            z[i][c] = y2;
        }
    }
    let (blk, hop) = (19_200, 4_800);
    let ms: Vec<f64> = (0..n.saturating_sub(blk))
        .step_by(hop)
        .map(|s| {
            z[s..s + blk]
                .iter()
                .map(|p| p[0] * p[0] + p[1] * p[1])
                .sum::<f64>()
                / blk as f64
        })
        .collect();
    let l = |m: f64| -0.691 + 10.0 * m.log10();
    let kept: Vec<f64> = ms.iter().copied().filter(|&m| l(m) > -70.0).collect();
    let rel = l(kept.iter().sum::<f64>() / kept.len() as f64) - 10.0;
    let kept2: Vec<f64> = kept.into_iter().filter(|&m| l(m) > rel).collect();
    l(kept2.iter().sum::<f64>() / kept2.len() as f64)
}

/// A mastered-hot film at a given integrated loudness: the fixture scene pushed through a soft clipper, plus film-style hits
/// up to a peak of min(0, loudness + 14) dBFS.
fn master_at(lufs: f64, seconds: usize) -> Vec<f32> {
    let base = fixture_signal(163_840);
    let n = seconds * 48_000;
    let raw: Vec<f32> = (0..n)
        .flat_map(|i| {
            let s = base[i % base.len()];
            [s[0] as f32, s[1] as f32]
        })
        .collect();
    let (mut lo, mut hi) = (-40.0f64, 40.0f64);
    let mk = |g: f64| -> Vec<f32> {
        raw.iter()
            .map(|v| ((*v as f64 * 10f64.powf(g / 20.0)).tanh()) as f32)
            .collect()
    };
    for _ in 0..24 {
        let mid = 0.5 * (lo + hi);
        if lufs_gated(&mk(mid)) > lufs {
            hi = mid
        } else {
            lo = mid
        }
    }
    let mut x = mk(0.5 * (lo + hi));
    let peak = 10f32.powf(((lufs + 14.0).min(0.0) as f32) / 20.0);
    let p0 = x.iter().fold(0.0f32, |a, b| a.max(b.abs()));
    if p0 > peak {
        // loud masters: scale the soft-clipped signal so its own peak is the stated one (the level barely moves)
        for v in &mut x {
            *v *= peak / p0;
        }
    }
    for k in 0..seconds / 2 {
        let at = (k * 2 * 48_000 + 20_000) * 2;
        for j in 0..400 {
            let s = (j as f32 * 0.05).sin() * (-(j as f32) / 90.0).exp() * peak;
            x[at + j * 2] = (x[at + j * 2] + s).clamp(-peak, peak);
            x[at + j * 2 + 1] = (x[at + j * 2 + 1] - s).clamp(-peak, peak);
        }
    }
    x
}

/// Steady voice (harmonics of 140 Hz, mono) over loud music with big bass hits every half second.
fn speech_over_music(seconds: usize) -> (Vec<f32>, Vec<f32>) {
    speech_over(seconds, 0.8, 0.05)
}

fn speech_over(seconds: usize, kick_amp: f64, pad_amp: f64) -> (Vec<f32>, Vec<f32>) {
    let n = seconds * 48_000;
    let mut x = Vec::with_capacity(n * 2);
    let mut voice = Vec::with_capacity(n);
    for i in 0..n {
        let t = i as f64 / SR;
        let mut v = 0.0;
        for k in 1..=12 {
            let f = 140.0 * k as f64;
            v += (k as f64).powf(-1.0)
                * (1.0 + 3.0 * (-((f - 700.0) / 200.0).powi(2)).exp())
                * (2.0 * PI * f * t).sin();
        }
        let v = v * 0.045;
        let tk = t % 0.5;
        let kick = kick_amp
            * (2.0 * PI * (45.0 + 40.0 * (-tk / 0.03).exp()) * tk).sin()
            * (-tk / 0.12).exp()
            * (1.0 - (-tk / 0.002).exp());
        let mut m = [kick, kick];
        for (c, o) in m.iter_mut().enumerate() {
            for (k, fr) in [110.0, 164.8, 220.0, 329.6, 440.0].iter().enumerate() {
                *o += pad_amp
                    * (2.0 * PI * fr * (1.0 + 0.002 * (c as f64 - 0.5)) * t
                        + 1.7 * k as f64
                        + 2.1 * c as f64)
                        .sin();
            }
        }
        x.push((v + m[0]) as f32);
        x.push((v + m[1]) as f32);
        voice.push(v as f32);
    }
    (x, voice)
}

/// Level of the 700 Hz voice harmonic in 20 ms windows (lock-in), in dB.
fn lock_in_db(y: &[f32], from: usize, to: usize) -> Vec<f64> {
    let w = 960;
    (from..to - w)
        .step_by(w)
        .filter(|s| {
            let p = (*s as f64 / SR) % 0.5;
            (0.04..0.45).contains(&p)
        })
        .map(|s| {
            let (mut re, mut im) = (0.0, 0.0);
            for i in 0..w {
                let ph = 2.0 * PI * 700.0 * (s + i) as f64 / SR;
                let v = 0.5 * (y[(s + i) * 2] + y[(s + i) * 2 + 1]) as f64;
                let hann = 0.5 - 0.5 * (2.0 * PI * (i as f64 + 0.5) / w as f64).cos();
                re += hann * v * ph.cos();
                im += hann * v * ph.sin();
            }
            20.0 * ((re * re + im * im).sqrt() / (0.5 * w as f64) * 2.0 + 1e-12).log10()
        })
        .collect()
}

#[test]
#[ignore]
fn level_table() {
    let trims: Vec<f32> = std::env::var("TRIMS")
        .map(|s| s.split(',').map(|v| v.parse().unwrap()).collect())
        .unwrap_or(vec![0.0, -3.0, -4.0, -4.5, -5.0, -6.0]);
    for l in [-8.0, -11.0, -14.0, -18.0, -23.0] {
        let x = master_at(l, 24);
        let li = lufs_gated(&x);
        let pk = x.iter().fold(0.0f32, |a, b| a.max(b.abs()));
        println!(
            "input {l} LUFS: measured {li:.2}, peak {:.1} dBFS, formula trim {:.2}",
            20.0 * pk.log10(),
            trim_for(Some(l as f32))
        );
        for output in [Output::Speakers, Output::Headphones] {
            for &t in trims
                .iter()
                .chain(std::iter::once(&trim_for(Some(l as f32))))
            {
                let (y, fx) = render(output, t, &x);
                let (mx, eng) = fx.limiter_stats();
                let frames = x.len() as f64 / 2.0;
                println!(
                    "  {output:?} trim {t:+.2}: out {:.2} LUFS ({:+.2}), tp {:.2}, final limiter max {mx:.2} dB, mean {:.3} dB, share {:.2} %",
                    lufs_gated(&y),
                    lufs_gated(&y) - li,
                    true_peak_db(&y[48_000..]),
                    fx.limiter_reduction_sum() / frames,
                    100.0 * eng as f64 / frames
                );
            }
        }
    }
}

#[test]
#[ignore]
fn voice_wobble_table() {
    let (x, _) = speech_over_music(14);
    let base = lock_in_db(&x, 96_000, 14 * 48_000);
    let range = |v: &[f64]| {
        v.iter().cloned().fold(f64::MIN, f64::max) - v.iter().cloned().fold(f64::MAX, f64::min)
    };
    println!(
        "input: {:.1} LUFS, voice 700 Hz level range {:.2} dB",
        lufs_gated(&x),
        range(&base)
    );
    for output in [Output::Speakers, Output::Headphones] {
        for t in [
            0.0f32,
            -3.0,
            -4.0,
            -4.5,
            -6.0,
            trim_for(Some(lufs_gated(&x) as f32)),
        ] {
            let (y, fx) = render(output, t, &x);
            let w = lock_in_db(&y, 96_000, 14 * 48_000);
            let (mx, eng) = fx.limiter_stats();
            println!(
                "  {output:?} trim {t:+.2}: voice range {:.2} dB, out {:.2} LUFS, limiter max {mx:.2} dB, share {:.1} %, tp {:.2}",
                range(&w),
                lufs_gated(&y),
                100.0 * eng as f64 / (x.len() as f64 / 2.0),
                true_peak_db(&y[48_000..])
            );
        }
    }
}

#[test]
#[ignore]
fn wobble_causes() {
    let range = |v: &[f64]| {
        v.iter().cloned().fold(f64::MIN, f64::max) - v.iter().cloned().fold(f64::MAX, f64::min)
    };
    for (k, p) in [
        (0.0, 0.0),
        (0.8, 0.0),
        (0.0, 0.05),
        (0.8, 0.05),
        (0.2, 0.05),
        (0.4, 0.05),
    ] {
        let (x, _) = speech_over(14, k, p);
        let (y, fx) = render(Output::Speakers, -6.0, &x);
        let (mx, _) = fx.limiter_stats();
        println!(
            "kick {k} pad {p}: input range {:.2} dB, output range {:.2} dB (limiter max {mx:.2})",
            range(&lock_in_db(&x, 96_000, 14 * 48_000)),
            range(&lock_in_db(&y, 96_000, 14 * 48_000))
        );
    }
}

#[test]
#[ignore]
fn wobble_parts() {
    let range = |v: &[f64]| {
        v.iter().cloned().fold(f64::MIN, f64::max) - v.iter().cloned().fold(f64::MAX, f64::min)
    };
    let (x, _) = speech_over(14, 0.0, 0.05);
    for (r, h) in [(1.0, 1.0), (0.0, 1.0), (1.0, 0.0), (0.0, 0.0)] {
        for output in [Output::Speakers, Output::Headphones] {
            let mut fx = CinemaSound::new(output, -6.0);
            fx.debug_scale(r, h);
            let d = fx.delay();
            let mut y = x.clone();
            y.extend(std::iter::repeat_n(0.0, d * 2));
            let y = run(&mut fx, &y, &[4096]);
            println!(
                "{output:?} room {r} harm {h}: output range {:.2} dB",
                range(&lock_in_db(&y[d * 2..], 96_000, 14 * 48_000))
            );
        }
    }
}

/// How much the limiter itself moves the level between the kicks (in the windows where the voice is measured), in dB.
fn limiter_wobble(x: &[f32], output: Output, trim: f32) -> (f64, f64) {
    let mut fx = CinemaSound::new(output, trim);
    let d = fx.delay();
    let mut y = x.to_vec();
    y.extend(std::iter::repeat_n(0.0, d * 2));
    let mut gains = vec![];
    for (i, b) in y.chunks_mut(2 * 480).enumerate() {
        fx.process(b);
        let t = (i * 480) as f64 / SR - d as f64 / SR;
        if t > 2.0 && ((t % 0.5) > 0.04 && (t % 0.5) < 0.45) {
            gains.push(fx.limiter_gain_db());
        }
    }
    let mx = gains.iter().cloned().fold(f64::MIN, f64::max);
    let mn = gains.iter().cloned().fold(f64::MAX, f64::min);
    (mx - mn, -mn)
}

#[test]
#[ignore]
fn limiter_wobble_table() {
    let (x, _) = speech_over_music(14);
    for output in [Output::Speakers, Output::Headphones] {
        for t in [-3.0f32, -4.0, -4.5, -5.0, -6.0] {
            let (range, deepest) = limiter_wobble(&x, output, t);
            println!(
                "{output:?} trim {t}: limiter gain moves {range:.2} dB between kicks (deepest {deepest:.2} dB)"
            );
        }
    }
}
