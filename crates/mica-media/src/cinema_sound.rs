//! Cinema sound: live port of the approved version 3 (reference in design/cinema-sound/).
//!
//! One pass per frame, all state streaming, no allocation in `process`:
//! centre split (256-point short-time transform, hop 64) -> centre EQ, sides boosted 6.5 dB,
//! room (early reflections + 8-line dark network) on the sides only -> speaker crosstalk cancelling or head placement
//! -> bass shelf and clean bass harmonics -> look-ahead true-peak limiter.

mod dsp;

use dsp::{Allpass, Biquad, Dark, Delay, Fft, Kind, OnePole, RATE, flush};
use std::f64::consts::PI;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Output {
    Speakers,
    Headphones,
}

const N: usize = 256;
const HOP: usize = 64;
const BINS: usize = N / 2 + 1;
const SIDE_GAIN_DB: f64 = 6.5;
const CEIL_DB: f64 = -1.5;
const LIM_L: usize = 32;
const LIM_AHEAD: usize = 6; // reach of the 4x interpolator
const LIM_DELAY: usize = LIM_AHEAD + LIM_L + LIM_L / 2;
const LIM_RELEASE_DB_S: f64 = 120.0; // fast: 3 dB come back in 25 ms, so a voice is not held down after a kick
const ER_TAPS: [(usize, f64, bool, f64); 8] = [
    // (delay ms, gain, from right channel, azimuth)
    (22, -0.50, false, -75.0),
    (31, 0.45, true, 100.0),
    (38, 0.40, false, -135.0),
    (47, -0.36, true, 65.0),
    (58, 0.32, false, -105.0),
    (69, -0.28, true, 150.0),
    (81, 0.24, false, -55.0),
    (95, -0.20, true, 125.0),
];
const ER_GAIN: f64 = 0.7;
const TAIL_AZ: [f64; 8] = [-60.0, 60.0, -95.0, 95.0, -130.0, 130.0, -160.0, 160.0];
const VOICE_ER: [(f64, f64, f64); 3] = [
    (5.3, 0.080, -55.0),
    (8.9, 0.063, 50.0),
    (13.7, 0.050, -115.0),
];
const FDN_DELAYS: [usize; 8] = [1499, 1789, 2063, 2371, 2753, 3137, 3571, 4001];
const FDN_RT60: f64 = 2.0;
const AP_DELAYS: [[usize; 3]; 8] = [
    [101, 151, 223],
    [107, 163, 239],
    [113, 173, 251],
    [127, 179, 263],
    [131, 191, 271],
    [137, 197, 281],
    [139, 211, 293],
    [149, 223, 307],
];
const PREDELAY: usize = 1200;

/// Gains calibrated once on the approved scene: room level -8 dB against the sides, bass harmonics -4 / -10 dB against the real bass,
/// and the voice-alone passage matched to the input.
struct Tuning {
    room: f64,
    harm: f64,
    voice_match_db: f64,
}
const SPEAKERS: Tuning = Tuning {
    room: 0.4074,
    harm: 0.09131,
    voice_match_db: -1.1206,
};
const HEADPHONES: Tuning = Tuning {
    room: 0.4014,
    harm: 0.04576,
    voice_match_db: -1.0239,
};

// ---------------------------------------------------------------- centre split

struct Centre {
    fft: Fft,
    win: Vec<f64>,
    ring: Vec<[f64; 2]>,
    ola: Vec<f64>,
    prev: Vec<f64>,
    re: Vec<f64>,
    im: Vec<f64>,
    raw: Vec<f64>,
    n: u64,
    attack: f64,
    release: f64,
}

impl Centre {
    fn new() -> Self {
        Self {
            fft: Fft::new(N),
            win: (0..N)
                .map(|i| (0.5 - 0.5 * (2.0 * PI * i as f64 / N as f64).cos()).sqrt())
                .collect(),
            ring: vec![[0.0; 2]; 2 * N],
            ola: vec![0.0; 2 * N],
            prev: vec![0.0; BINS],
            re: vec![0.0; N],
            im: vec![0.0; N],
            raw: vec![0.0; BINS],
            n: 0,
            attack: 1.0 - (-(HOP as f64) / RATE / 0.015).exp(),
            release: 1.0 - (-(HOP as f64) / RATE / 0.090).exp(),
        }
    }

    fn reset(&mut self) {
        self.ring.fill([0.0; 2]);
        self.ola.fill(0.0);
        self.prev.fill(0.0);
        self.n = 0;
    }

    /// Push one frame; returns (centre, left, right), all delayed by N frames.
    #[inline]
    fn push(&mut self, l: f64, r: f64) -> (f64, f64, f64) {
        let m = self.n as usize;
        self.ring[m & (2 * N - 1)] = [l, r];
        if (m + 1).is_multiple_of(HOP) {
            self.frame(m);
        }
        self.n += 1;
        if m >= N {
            let idx = (m - N) & (2 * N - 1);
            let c = self.ola[idx];
            self.ola[idx] = 0.0;
            let [ld, rd] = self.ring[idx];
            (c, ld, rd)
        } else {
            (0.0, 0.0, 0.0)
        }
    }

    fn frame(&mut self, m: usize) {
        let start = m as i64 - (N as i64 - 1);
        for i in 0..N {
            let p = start + i as i64;
            let [l, r] = if p >= 0 {
                self.ring[p as usize & (2 * N - 1)]
            } else {
                [0.0; 2]
            };
            self.re[i] = l * self.win[i];
            self.im[i] = r * self.win[i];
        }
        self.fft.forward(&mut self.re, &mut self.im);
        // split the packed transform (L in the real part, R in the imaginary part) into the two spectra
        let mut a = [(0.0, 0.0); BINS];
        let mut b = [(0.0, 0.0); BINS];
        for k in 0..BINS {
            let (zr, zi) = (self.re[k], self.im[k]);
            let (nr, ni) = (self.re[(N - k) & (N - 1)], self.im[(N - k) & (N - 1)]);
            a[k] = ((zr + nr) * 0.5, (zi - ni) * 0.5);
            b[k] = ((zi + ni) * 0.5, -(zr - nr) * 0.5);
            let p = 0.5 * (a[k].0 * a[k].0 + a[k].1 * a[k].1 + b[k].0 * b[k].0 + b[k].1 * b[k].1)
                + 1e-12;
            let rho = (a[k].0 * b[k].0 + a[k].1 * b[k].1) / p;
            let m0 = ((rho - 0.5) / 0.45).clamp(0.0, 1.0);
            self.raw[k] = m0 * m0 * (3.0 - 2.0 * m0);
        }
        for k in 0..BINS {
            let g = |j: i64| self.raw[j.clamp(0, BINS as i64 - 1) as usize];
            let k = k as i64;
            let sm = (g(k - 2) + 4.0 * g(k - 1) + 6.0 * g(k) + 4.0 * g(k + 1) + g(k + 2)) / 16.0;
            let pv = &mut self.prev[k as usize];
            let c = if sm > *pv { self.attack } else { self.release };
            *pv = flush(*pv + c * (sm - *pv));
        }
        // centre spectrum, Hermitian, conjugated so that a forward transform is the inverse
        for k in 0..BINS {
            let mk = self.prev[k] * 0.5;
            let (xr, mut xi) = (mk * (a[k].0 + b[k].0), mk * (a[k].1 + b[k].1));
            if k == 0 || k == N / 2 {
                xi = 0.0;
            }
            self.re[k] = xr;
            self.im[k] = -xi;
            if k != 0 && k != N / 2 {
                self.re[N - k] = xr;
                self.im[N - k] = xi;
            }
        }
        self.fft.forward(&mut self.re, &mut self.im);
        let scale = 1.0 / (N as f64 * 2.0);
        for i in 0..N {
            let p = start + i as i64;
            if p >= 0 {
                self.ola[p as usize & (2 * N - 1)] += self.re[i] * self.win[i] * scale;
            }
        }
    }

    fn bytes(&self) -> usize {
        (self.ring.len() * 2 + self.ola.len() + self.prev.len() * 2 + N * 4) * 8
    }
}

// ---------------------------------------------------------------- head and speaker models

/// Mono source at an azimuth, to the two ears: interaural delay, head shadow, darker from behind.
struct Placer {
    left_ipsi: bool,
    k: f64,
    gc: f64,
    delay: f64,
    shadow: OnePole,
    ring: Delay,
    rear: Option<(OnePole, OnePole)>,
}

impl Placer {
    fn new(az: f64, strong: f64) -> Self {
        let th = az.abs().min(180.0 - az.abs()).to_radians();
        let itd_ms = 1000.0 * 0.0875 / 343.0 * (th + th.sin());
        let k = az.to_radians().sin().abs();
        Self {
            left_ipsi: az < 0.0,
            k,
            gc: 1.0 - 0.45 * strong * k,
            delay: itd_ms * RATE / 1000.0,
            shadow: OnePole::low(1800.0),
            ring: Delay::new(64),
            rear: (az.abs() > 90.0).then(|| (OnePole::low(7000.0), OnePole::low(7000.0))),
        }
    }

    #[inline]
    fn step(&mut self, x: f64) -> (f64, f64) {
        let lp = self.shadow.step(x);
        self.ring
            .push(self.gc * ((1.0 - 0.5 * self.k) * x + 0.5 * self.k * lp));
        let mut ipsi = x;
        let mut contra = self.ring.read(self.delay);
        if let Some((a, b)) = &mut self.rear {
            ipsi = a.step(ipsi);
            contra = b.step(contra);
        }
        if self.left_ipsi {
            (ipsi, contra)
        } else {
            (contra, ipsi)
        }
    }

    fn reset(&mut self) {
        self.shadow.reset();
        self.ring.reset();
        if let Some((a, b)) = &mut self.rear {
            a.reset();
            b.reset();
        }
    }

    fn bytes(&self) -> usize {
        self.ring.bytes() + 200
    }
}

/// Gentle crosstalk cancelling for two speakers. Cancelling each speaker at the opposite ear is, for a symmetric pair, a filter on the
/// mid (1/(1+X)) and one on the side (1/(1-X)); X = 0.5 * band-pass(300 Hz..5 kHz) * 7 samples. The reference's X has a phase that no causal
/// filter can have, so the two filters here are minimum-phase fits to its magnitudes (peaking sections, worst error 2.6 dB, rms 0.5 and 0.2 dB).
const CTC_MID: [(f64, f64, f64); 6] = [
    (431.411, 0.325, -0.565),
    (653.2, 0.432, -1.622),
    (5356.366, 2.624, -3.324),
    (2936.808, 2.858, 2.34),
    (2431.2, 1.4, 4.131),
    (12369.357, 7.526, -1.807),
];
const CTC_SIDE: [(f64, f64, f64); 6] = [
    (460.624, 0.454, 0.636),
    (519.924, 0.582, 0.664),
    (1054.547, 0.646, 1.185),
    (3972.79, 0.265, -4.685),
    (5664.946, 1.786, 7.838),
    (12262.198, 2.957, 3.978),
];

struct Ctc {
    mid: Vec<Biquad>,
    side: Vec<Biquad>,
}

impl Ctc {
    fn new() -> Self {
        let mk = |t: &[(f64, f64, f64)]| {
            t.iter()
                .map(|&(f, q, g)| Biquad::new(Kind::Peak, f, q, g))
                .collect()
        };
        Self {
            mid: mk(&CTC_MID),
            side: mk(&CTC_SIDE),
        }
    }
    #[inline]
    fn step(&mut self, l: f64, r: f64) -> (f64, f64) {
        let (mut m, mut s) = (0.5 * (l + r), 0.5 * (l - r));
        for b in &mut self.mid {
            m = b.step(m);
        }
        for b in &mut self.side {
            s = b.step(s);
        }
        (m + s, m - s)
    }
    fn reset(&mut self) {
        for b in self.mid.iter_mut().chain(self.side.iter_mut()) {
            b.reset();
        }
    }
}

// ---------------------------------------------------------------- room

struct Fdn {
    bufs: Vec<Vec<f64>>,
    mask: Vec<usize>,
    g: [f64; 8],
    taps: [f64; 9],
    t: usize,
}

impl Fdn {
    fn new() -> Self {
        let mut bufs = Vec::new();
        let mut mask = Vec::new();
        for &d in &FDN_DELAYS {
            let n = (d + 16).next_power_of_two();
            bufs.push(vec![0.0; n]);
            mask.push(n - 1);
        }
        let mut g = [0.0; 8];
        for (i, &d) in FDN_DELAYS.iter().enumerate() {
            g[i] = 10f64.powf(-3.0 * d as f64 / (RATE * FDN_RT60));
        }
        let mut taps = [0.0; 9];
        let b = [1.0, 4.0, 6.0, 4.0, 1.0];
        for (i, &x) in b.iter().enumerate() {
            for (j, &y) in b.iter().enumerate() {
                taps[i + j] += x * y / 256.0;
            }
        }
        Self {
            bufs,
            mask,
            g,
            taps,
            t: 0,
        }
    }

    /// Feed one input per line, get the delayed (damped) line outputs.
    #[inline]
    fn step(&mut self, x: &[f64; 8]) -> [f64; 8] {
        let mut u = [0.0; 8];
        for j in 0..8 {
            let base = self.t.wrapping_sub(FDN_DELAYS[j] + 8);
            let (buf, mask) = (&self.bufs[j], self.mask[j]);
            let mut acc = 0.0;
            for (m, &w) in self.taps.iter().enumerate() {
                acc += w * buf[base.wrapping_add(m) & mask];
            }
            u[j] = self.g[j] * acc;
        }
        // Hadamard mix (fast Walsh transform), scaled for unit gain
        let mut h = u;
        let mut len = 1;
        while len < 8 {
            for i in (0..8).step_by(len * 2) {
                for k in i..i + len {
                    let (a, b) = (h[k], h[k + len]);
                    h[k] = a + b;
                    h[k + len] = a - b;
                }
            }
            len *= 2;
        }
        let s8 = 1.0 / 8f64.sqrt();
        for j in 0..8 {
            let v = flush(x[j] + h[j] * s8);
            let mask = self.mask[j];
            self.bufs[j][self.t & mask] = v;
        }
        self.t = self.t.wrapping_add(1);
        u
    }

    fn reset(&mut self) {
        for b in &mut self.bufs {
            b.fill(0.0);
        }
        self.t = 0;
    }

    fn bytes(&self) -> usize {
        self.bufs.iter().map(|b| b.len() * 8).sum()
    }
}

// ---------------------------------------------------------------- limiter

/// Four-times interpolation phases, 12 taps each (windowed sinc), for the true-peak detector.
fn interp_taps() -> [[f64; 12]; 3] {
    let mut h = [[0.0; 12]; 3];
    for (p, row) in h.iter_mut().enumerate() {
        let frac = (p + 1) as f64 / 4.0;
        let mut sum = 0.0;
        for (i, v) in row.iter_mut().enumerate() {
            let t = (i as f64 - 5.0) - frac; // tap i sits at offset i-5 from the base sample
            let sinc = if t.abs() < 1e-12 {
                1.0
            } else {
                (PI * t).sin() / (PI * t)
            };
            let w = 0.5 + 0.5 * (PI * t / 6.0).cos();
            *v = sinc * w;
            sum += *v;
        }
        for v in row.iter_mut() {
            *v /= sum;
        }
    }
    h
}

struct Limiter {
    ring: [[f64; 2]; 128],
    u: [f64; 128],
    m: [f64; 128],
    h: [[f64; 12]; 3],
    n: u64,
    g: f64,
    ceil: f64,
    release: f64,
    max_reduction: f64,
    engaged: u64,
    sum_reduction: f64,
}

impl Limiter {
    fn new() -> Self {
        Self {
            ring: [[0.0; 2]; 128],
            u: [0.0; 128],
            m: [0.0; 128],
            h: interp_taps(),
            n: 0,
            g: 0.0,
            ceil: 10f64.powf(CEIL_DB / 20.0),
            release: LIM_RELEASE_DB_S / RATE,
            max_reduction: 0.0,
            engaged: 0,
            sum_reduction: 0.0,
        }
    }

    fn reset(&mut self) {
        let (mr, en, sr) = (self.max_reduction, self.engaged, self.sum_reduction);
        *self = Self::new();
        self.max_reduction = mr;
        self.engaged = en;
        self.sum_reduction = sr;
    }

    /// Delayed by LIM_DELAY frames.
    #[inline]
    fn step(&mut self, l: f64, r: f64) -> (f64, f64) {
        let m = self.n as usize;
        self.ring[m & 127] = [l, r];
        // detector for frame j = m - LIM_AHEAD: its own sample and three interpolated points up to the next sample
        if m >= LIM_AHEAD {
            let j = m - LIM_AHEAD;
            let mut p = 0.0f64;
            for c in 0..2 {
                p = p.max(self.ring[j & 127][c].abs());
                for row in &self.h {
                    let mut acc = 0.0;
                    for (i, &w) in row.iter().enumerate() {
                        // taps cover offsets -5..=6 around j
                        let idx = (j + i).wrapping_sub(5);
                        acc += w * self.ring[idx & 127][c];
                    }
                    p = p.max(acc.abs());
                }
            }
            self.u[j & 127] = if p > self.ceil {
                CEIL_DB - 20.0 * (p + 1e-12).log10()
            } else {
                0.0
            };
        }
        // min over +-LIM_L of u, for frame i = j - LIM_L
        let mut mn = 0.0f64;
        if m >= LIM_AHEAD + LIM_L {
            let i = m - LIM_AHEAD - LIM_L;
            // u before the stream started counts as 0 (silence)
            let lo = i.saturating_sub(LIM_L);
            for k in lo..=i + LIM_L {
                mn = mn.min(self.u[k & 127]);
            }
            self.m[i & 127] = mn;
        }
        let out_idx = m as i64 - LIM_DELAY as i64;
        let mut gain = 1.0;
        if out_idx >= 0 {
            let o = out_idx as usize;
            let mut sum = 0.0;
            let half = LIM_L / 2;
            for k in o.saturating_sub(half)..=o + half {
                sum += self.m[k & 127];
            }
            let s = sum / (LIM_L + 1) as f64;
            self.g = (self.g + self.release).min(s).min(0.0);
            if self.g < -1e-4 {
                gain = 10f64.powf(self.g / 20.0);
                self.engaged += 1;
                self.sum_reduction -= self.g;
                self.max_reduction = self.max_reduction.max(-self.g);
            }
            self.n += 1;
            let [dl, dr] = self.ring[o & 127];
            return (dl * gain, dr * gain);
        }
        self.n += 1;
        (0.0, 0.0)
    }
}

// ---------------------------------------------------------------- the effect

struct Harm {
    lp: [Biquad; 2],
    hp: Biquad,
    lp2: Biquad,
}

struct Room {
    hp: [Biquad; 2],
    pre: [Delay; 2],
    ap: Vec<[Allpass; 3]>,
    fdn: Fdn,
    er_lp: [Dark; 2],
    er_del: [Delay; 2],
}

struct Phones {
    sides: [Placer; 2],
    er: Vec<Placer>,
    tail: Vec<Placer>,
    voice_del: Delay,
    voice_lp: Vec<Dark>,
    voice: Vec<Placer>,
}

pub struct CinemaSound {
    output: Output,
    trim: f64,
    tune: &'static Tuning,
    sg: f64,
    gain: f64,
    centre: Centre,
    eq: Vec<Biquad>,
    room: Room,
    harm: Harm,
    phones: Option<Phones>,
    ctc_side: Ctc,
    ctc_wet: Ctc,
    shelf: [Biquad; 2],
    hp20: [Biquad; 2],
    limiter: Limiter,
    room_scale: f64,
    harm_scale: f64,
}

impl CinemaSound {
    pub const RATE: u32 = 48_000;

    /// `trim_db` is a gain in dB applied to the input first; normally <= 0, as returned by `trim_for`.
    pub fn new(output: Output, trim_db: f32) -> Self {
        let tune = if output == Output::Speakers {
            &SPEAKERS
        } else {
            &HEADPHONES
        };
        let mut eq = vec![
            Biquad::new(Kind::Peak, 3200.0, 0.9, 1.5),
            Biquad::new(Kind::Peak, 220.0, 0.8, 1.5),
        ];
        if output == Output::Headphones {
            eq.push(Biquad::new(Kind::Peak, 7000.0, 2.0, -2.0));
        }
        let hp = || Biquad::new(Kind::Hp, 100.0, 0.707, 0.0);
        let room = Room {
            hp: [hp(), hp()],
            pre: [Delay::new(PREDELAY), Delay::new(PREDELAY)],
            ap: AP_DELAYS
                .iter()
                .map(|d| {
                    [
                        Allpass::new(d[0], 0.6),
                        Allpass::new(d[1], 0.6),
                        Allpass::new(d[2], 0.6),
                    ]
                })
                .collect(),
            fdn: Fdn::new(),
            er_lp: [Dark::new(4000.0), Dark::new(4000.0)],
            er_del: [Delay::new(95 * 48), Delay::new(95 * 48)],
        };
        let lp = || Biquad::new(Kind::Lp, 120.0, 0.707, 0.0);
        let harm = Harm {
            lp: [lp(), lp()],
            hp: Biquad::new(Kind::Hp, 85.0, 0.707, 0.0),
            lp2: Biquad::new(Kind::Lp, 450.0, 0.707, 0.0),
        };
        let phones = (output == Output::Headphones).then(|| Phones {
            sides: [Placer::new(-70.0, 1.3), Placer::new(70.0, 1.3)],
            er: ER_TAPS.iter().map(|t| Placer::new(t.3, 1.3)).collect(),
            tail: TAIL_AZ.iter().map(|&a| Placer::new(a, 1.3)).collect(),
            voice_del: Delay::new(700),
            voice_lp: VOICE_ER.iter().map(|_| Dark::new(5000.0)).collect(),
            voice: VOICE_ER.iter().map(|t| Placer::new(t.2, 1.0)).collect(),
        });
        let sh = || Biquad::new(Kind::LowShelf, 110.0, 0.7, 4.5);
        let h20 = || Biquad::new(Kind::Hp, 20.0, 0.707, 0.0);
        Self {
            output,
            trim: 10f64.powf(trim_db as f64 / 20.0),
            tune,
            sg: 10f64.powf(SIDE_GAIN_DB / 20.0),
            gain: 10f64.powf(tune.voice_match_db / 20.0),
            centre: Centre::new(),
            eq,
            room,
            harm,
            phones,
            ctc_side: Ctc::new(),
            ctc_wet: Ctc::new(),
            shelf: [sh(), sh()],
            hp20: [h20(), h20()],
            limiter: Limiter::new(),
            room_scale: 1.0,
            harm_scale: 1.0,
        }
    }

    /// Interleaved stereo f32, any length, in place. The result is delayed by `delay()` frames.
    pub fn process(&mut self, frames: &mut [f32]) {
        for f in frames.as_chunks_mut::<2>().0 {
            let clean = |v: f32| {
                if v.is_finite() {
                    (v as f64).clamp(-8.0, 8.0)
                } else {
                    0.0
                }
            };
            let (l, r) = self.frame(clean(f[0]) * self.trim, clean(f[1]) * self.trim);
            f[0] = l.clamp(-1.0, 1.0) as f32;
            f[1] = r.clamp(-1.0, 1.0) as f32;
        }
    }

    #[inline]
    fn frame(&mut self, in_l: f64, in_r: f64) -> (f64, f64) {
        let (c, ld, rd) = self.centre.push(in_l, in_r);
        let (sl, sr) = ((ld - c) * self.sg, (rd - c) * self.sg);
        let mut cf = c;
        for b in &mut self.eq {
            cf = b.step(cf);
        }
        // room input and early reflections, from the (boosted) sides only
        let rm = &mut self.room;
        let hl = rm.hp[0].step(sl);
        let hr = rm.hp[1].step(sr);
        rm.pre[0].push(hl);
        rm.pre[1].push(hr);
        let (pl, pr) = (rm.pre[0].read_int(PREDELAY), rm.pre[1].read_int(PREDELAY));
        let mut x = [0.0; 8];
        for j in 0..8 {
            let mut v = if j < 4 { pl } else { pr };
            for a in &mut rm.ap[j] {
                v = a.step(v);
            }
            x[j] = 0.35 * v;
        }
        let lines = rm.fdn.step(&x);
        rm.er_del[0].push(rm.er_lp[0].step(hl));
        rm.er_del[1].push(rm.er_lp[1].step(hr));
        let mut taps = [0.0; 8];
        for (i, t) in ER_TAPS.iter().enumerate() {
            taps[i] = rm.er_del[t.2 as usize].read_int(t.0 * 48) * t.1 * ER_GAIN;
        }
        // bass harmonics from the aligned mid
        let mut b = 0.5 * (ld + rd);
        for f in &mut self.harm.lp {
            b = f.step(b);
        }
        let h = (b / 0.05 + 0.35).tanh() - 0.35f64.tanh();
        let harm = self.harm.lp2.step(self.harm.hp.step(h)) * self.tune.harm * self.harm_scale;

        let (mut yl, mut yr);
        match &mut self.phones {
            None => {
                let (wl_, wr_) = (
                    taps[0] + taps[2] + taps[4] + taps[6],
                    taps[1] + taps[3] + taps[5] + taps[7],
                );
                let tl = lines[0] + lines[2] + lines[4] + lines[6];
                let tr = lines[1] + lines[3] + lines[5] + lines[7];
                let (sl2, sr2) = self.ctc_side.step(sl, sr);
                let (wl2, wr2) = self.ctc_wet.step(wl_ + tl, wr_ + tr);
                yl = cf + sl2 + self.tune.room * self.room_scale * wl2;
                yr = cf + sr2 + self.tune.room * self.room_scale * wr2;
            }
            Some(p) => {
                let (a, b2) = p.sides[0].step(sl);
                let (c2, d) = p.sides[1].step(sr);
                let (mut sl2, mut sr2) = (a + c2, b2 + d);
                let (mut wl, mut wr) = (0.0, 0.0);
                for (i, pl) in p.er.iter_mut().enumerate() {
                    let (l, r) = pl.step(taps[i]);
                    wl += l;
                    wr += r;
                }
                for (i, pl) in p.tail.iter_mut().enumerate() {
                    let (l, r) = pl.step(lines[i]);
                    wl += l;
                    wr += r;
                }
                p.voice_del.push(c);
                let (mut vl, mut vr) = (cf, cf);
                for (i, t) in VOICE_ER.iter().enumerate() {
                    let s = p.voice_lp[i].step(p.voice_del.read(t.0 * 48.0)) * t.1;
                    let (l, r) = p.voice[i].step(s);
                    vl += l;
                    vr += r;
                }
                sl2 += self.tune.room * self.room_scale * wl;
                sr2 += self.tune.room * self.room_scale * wr;
                yl = vl + sl2;
                yr = vr + sr2;
            }
        }
        yl = self.shelf[0].step(yl) + harm;
        yr = self.shelf[1].step(yr) + harm;
        yl = self.hp20[0].step(yl) * self.gain;
        yr = self.hp20[1].step(yr) * self.gain;
        self.limiter.step(yl, yr)
    }

    /// Frames of delay; constant.
    pub fn delay(&self) -> usize {
        N + LIM_DELAY
    }

    /// After a seek: silence in all memory.
    pub fn reset(&mut self) {
        self.centre.reset();
        for b in self
            .eq
            .iter_mut()
            .chain(self.shelf.iter_mut())
            .chain(self.hp20.iter_mut())
        {
            b.reset();
        }
        let r = &mut self.room;
        for b in &mut r.hp {
            b.reset();
        }
        for d in r.pre.iter_mut().chain(r.er_del.iter_mut()) {
            d.reset();
        }
        for a in r.ap.iter_mut().flatten() {
            a.reset();
        }
        r.fdn.reset();
        for d in &mut r.er_lp {
            d.reset();
        }
        for b in self.harm.lp.iter_mut() {
            b.reset();
        }
        self.harm.hp.reset();
        self.harm.lp2.reset();
        if let Some(p) = &mut self.phones {
            for pl in p
                .sides
                .iter_mut()
                .chain(p.er.iter_mut())
                .chain(p.tail.iter_mut())
                .chain(p.voice.iter_mut())
            {
                pl.reset();
            }
            p.voice_del.reset();
            for d in &mut p.voice_lp {
                d.reset();
            }
        }
        self.ctc_side.reset();
        self.ctc_wet.reset();
        self.limiter.reset();
    }

    /// For tuning against the reference only: scale the room and bass-harmonic levels (1.0 = as calibrated).
    #[doc(hidden)]
    pub fn debug_scale(&mut self, room: f64, harm: f64) {
        self.room_scale = room;
        self.harm_scale = harm;
    }

    /// Largest gain reduction by the limiter so far, in dB, and the number of frames it was working.
    pub fn limiter_stats(&self) -> (f32, u64) {
        (self.limiter.max_reduction as f32, self.limiter.engaged)
    }

    /// Sum of the limiter's gain reduction in dB over all frames so far (divide by the frame count for the average).
    pub fn limiter_reduction_sum(&self) -> f64 {
        self.limiter.sum_reduction
    }

    /// Current limiter gain in dB (0 or negative); for measurement.
    #[doc(hidden)]
    pub fn limiter_gain_db(&self) -> f64 {
        self.limiter.g
    }

    /// Approximate heap use in bytes.
    pub fn memory_bytes(&self) -> usize {
        let r = &self.room;
        let ap: usize = r.ap.iter().flatten().map(|a| a.bytes()).sum();
        let ph = self
            .phones
            .as_ref()
            .map(|p| {
                p.er.iter()
                    .chain(p.tail.iter())
                    .chain(p.sides.iter())
                    .chain(p.voice.iter())
                    .map(|x| x.bytes())
                    .sum::<usize>()
                    + p.voice_del.bytes()
            })
            .unwrap_or(0);
        self.centre.bytes()
            + r.fdn.bytes()
            + ap
            + r.pre
                .iter()
                .chain(r.er_del.iter())
                .map(|d| d.bytes())
                .sum::<usize>()
            + ph
            + std::mem::size_of::<Self>()
    }

    pub fn output(&self) -> Output {
        self.output
    }
}

/// Gain in dB to apply to the input of a film of this loudness (<= 0), chosen so that Cinema is as loud as the film itself
/// (integrated loudness within 0 to +0.4 dB of the input, never quieter) and the limiter works as little as that allows.
///
/// The effect adds about 4.9 dB of loudness (wider sides, more bass, a room). A quiet film can give all of it back; a hot one cannot
/// without its peaks reaching the limiter, so hot films are trimmed less and the limiter earns the rest. Points were measured on
/// synthetic masters at -8, -11, -14, -18 and -23 LUFS, both outputs; in between they are interpolated. A film of unknown loudness
/// is treated as -14 LUFS.
pub fn trim_for(lufs: Option<f32>) -> f32 {
    const POINTS: [(f32, f32); 5] = [
        (-23.0, -4.8),
        (-18.0, -4.7),
        (-14.0, -4.4),
        (-11.0, -3.6),
        (-8.0, -2.4),
    ];
    let l = lufs
        .filter(|l| l.is_finite())
        .unwrap_or(-14.0)
        .clamp(-23.0, -8.0);
    for w in POINTS.windows(2) {
        let ((l0, t0), (l1, t1)) = (w[0], w[1]);
        if l <= l1 {
            return t0 + (t1 - t0) * (l - l0) / (l1 - l0);
        }
    }
    POINTS[4].1
}

#[cfg(test)]
mod tests;
