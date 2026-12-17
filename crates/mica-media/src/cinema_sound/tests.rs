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

fn kweight_lufs(x: &[f32]) -> f64 {
    // BS.1770 K-weighting for 48 kHz, ungated, both channels
    let mut sum = 0.0;
    for c in 0..2 {
        let (b1, a1) = (
            [1.53512485958697, -2.69169618940638, 1.19839281085285],
            [-1.69065929318241, 0.73248077421585],
        );
        let (b2, a2) = ([1.0, -2.0, 1.0], [-1.99004745483398, 0.99007225036621]);
        let (mut z1, mut z2) = ([0.0f64; 2], [0.0f64; 2]);
        for i in 0..x.len() / 2 {
            let v = x[i * 2 + c] as f64;
            let y1 = b1[0] * v + z1[0];
            z1[0] = b1[1] * v - a1[0] * y1 + z1[1];
            z1[1] = b1[2] * v - a1[1] * y1;
            let y2 = b2[0] * y1 + z2[0];
            z2[0] = b2[1] * y1 - a2[0] * y2 + z2[1];
            z2[1] = b2[2] * y1 - a2[1] * y2;
            sum += y2 * y2;
        }
    }
    -0.691 + 10.0 * (sum / (x.len() / 2) as f64).log10()
}

/// A hot "film": the fixture scene with a few loud hits and peaks at 0 dBFS, scaled to -14 LUFS.
fn hot_film(seconds: usize) -> Vec<f32> {
    let base = fixture_signal(163_840);
    let n = seconds * 48_000;
    let mut x: Vec<f32> = (0..n)
        .flat_map(|i| {
            let s = base[i % base.len()];
            [s[0] as f32, s[1] as f32]
        })
        .collect();
    let g = 10f64.powf((-14.0 - kweight_lufs(&x)) / 20.0) as f32;
    for v in &mut x {
        *v *= g;
    }
    // film-style peaks: short loud hits up to full scale
    for k in 0..seconds / 2 {
        let at = (k * 2 * 48_000 + 20_000) * 2;
        for j in 0..400 {
            let e = (-(j as f32) / 90.0).exp();
            let s = (j as f32 * 0.05).sin() * e;
            x[at + j * 2] = (x[at + j * 2] + s).clamp(-1.0, 1.0);
            x[at + j * 2 + 1] = (x[at + j * 2 + 1] - s).clamp(-1.0, 1.0);
        }
    }
    let peak = x.iter().fold(0.0f32, |a, b| a.max(b.abs()));
    for v in &mut x {
        *v /= peak;
    }
    x
}

#[test]
fn hot_film_stays_clean() {
    let x = hot_film(20);
    println!(
        "hot film: {:.1} LUFS (ungated), peak 0 dBFS",
        kweight_lufs(&x)
    );
    for output in [Output::Speakers, Output::Headphones] {
        let trim = trim_for(Some(-14.0));
        let (y, fx) = render(output, trim, &x);
        let tp = true_peak_db(&y[48_000..]);
        let (red, engaged) = fx.limiter_stats();
        let frames = x.len() as f64 / 2.0;
        println!(
            "{output:?}: trim {trim:.1} dB, true peak {tp:.2} dBTP, limiter max {red:.2} dB, working {:.2} % of frames, out {:.1} LUFS",
            100.0 * engaged as f64 / frames,
            kweight_lufs(&y)
        );
        assert!(tp < -1.0, "true peak {tp}");
        assert!(red < 3.0, "limiter worked {red} dB");
        assert!(engaged as f64 / frames < 0.10, "limiter works too often");
        assert!(y.iter().all(|v| v.abs() < 1.0));
    }
}

#[test]
fn trim_makes_room_for_hot_films() {
    assert!(trim_for(Some(-14.0)) <= -5.5);
    assert!(trim_for(None) <= -5.5);
    assert!(trim_for(Some(-23.0)) > trim_for(Some(-14.0)));
    assert!(trim_for(Some(-30.0)) == 0.0);
    assert!(trim_for(Some(f32::NAN)).is_finite());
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
