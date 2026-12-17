//! Small DSP parts for cinema sound: FFT, filters, delays. All state is per sample, so output never depends on block size.

use std::f64::consts::PI;

pub const RATE: f64 = 48_000.0;

/// Flush tiny values to zero so recursive state never reaches denormals.
#[inline(always)]
pub fn flush(x: f64) -> f64 {
    if x.abs() < 1e-18 { 0.0 } else { x }
}

/// In-place complex radix-2 FFT of any power-of-two size.
pub struct Fft {
    n: usize,
    cos: Vec<f64>,
    sin: Vec<f64>,
    rev: Vec<u32>,
}

impl Fft {
    pub fn new(n: usize) -> Self {
        assert!(n.is_power_of_two() && n >= 2);
        let bits = n.trailing_zeros();
        let rev = (0..n as u32)
            .map(|i| i.reverse_bits() >> (32 - bits))
            .collect();
        let cos = (0..n / 2)
            .map(|k| (2.0 * PI * k as f64 / n as f64).cos())
            .collect();
        let sin = (0..n / 2)
            .map(|k| -(2.0 * PI * k as f64 / n as f64).sin())
            .collect();
        Self { n, cos, sin, rev }
    }

    /// Forward transform (e^{-j...}), unscaled.
    pub fn forward(&self, re: &mut [f64], im: &mut [f64]) {
        let n = self.n;
        for (i, &r) in self.rev.iter().enumerate() {
            let j = r as usize;
            if j > i {
                re.swap(i, j);
                im.swap(i, j);
            }
        }
        let mut len = 2;
        while len <= n {
            let half = len / 2;
            let step = n / len;
            for start in (0..n).step_by(len) {
                for k in 0..half {
                    let (wr, wi) = (self.cos[k * step], self.sin[k * step]);
                    let (a, b) = (start + k, start + k + half);
                    let tr = re[b] * wr - im[b] * wi;
                    let ti = re[b] * wi + im[b] * wr;
                    re[b] = re[a] - tr;
                    im[b] = im[a] - ti;
                    re[a] += tr;
                    im[a] += ti;
                }
            }
            len *= 2;
        }
    }
}

#[derive(Clone, Copy)]
pub enum Kind {
    Lp,
    Hp,
    Peak,
    LowShelf,
}

/// RBJ biquad, transposed direct form II, f64 state.
#[derive(Clone)]
pub struct Biquad {
    b: [f64; 3],
    a: [f64; 2],
    z: [f64; 2],
}

impl Biquad {
    pub fn new(kind: Kind, f0: f64, q: f64, gain_db: f64) -> Self {
        let w = 2.0 * PI * f0 / RATE;
        let (c, s) = (w.cos(), w.sin());
        let al = s / (2.0 * q);
        let a_ = 10f64.powf(gain_db / 40.0);
        let (b, a) = match kind {
            Kind::Lp => (
                [(1.0 - c) / 2.0, 1.0 - c, (1.0 - c) / 2.0],
                [1.0 + al, -2.0 * c, 1.0 - al],
            ),
            Kind::Hp => (
                [(1.0 + c) / 2.0, -(1.0 + c), (1.0 + c) / 2.0],
                [1.0 + al, -2.0 * c, 1.0 - al],
            ),
            Kind::Peak => (
                [1.0 + al * a_, -2.0 * c, 1.0 - al * a_],
                [1.0 + al / a_, -2.0 * c, 1.0 - al / a_],
            ),
            Kind::LowShelf => {
                let sa = 2.0 * a_.sqrt() * al;
                (
                    [
                        a_ * ((a_ + 1.0) - (a_ - 1.0) * c + sa),
                        2.0 * a_ * ((a_ - 1.0) - (a_ + 1.0) * c),
                        a_ * ((a_ + 1.0) - (a_ - 1.0) * c - sa),
                    ],
                    [
                        (a_ + 1.0) + (a_ - 1.0) * c + sa,
                        -2.0 * ((a_ - 1.0) + (a_ + 1.0) * c),
                        (a_ + 1.0) + (a_ - 1.0) * c - sa,
                    ],
                )
            }
        };
        Self {
            b: [b[0] / a[0], b[1] / a[0], b[2] / a[0]],
            a: [a[1] / a[0], a[2] / a[0]],
            z: [0.0; 2],
        }
    }

    #[inline(always)]
    pub fn step(&mut self, x: f64) -> f64 {
        let y = self.b[0] * x + self.z[0];
        self.z[0] = flush(self.b[1] * x - self.a[0] * y + self.z[1]);
        self.z[1] = flush(self.b[2] * x - self.a[1] * y);
        y
    }

    pub fn reset(&mut self) {
        self.z = [0.0; 2];
    }
}

/// First order filter by the bilinear transform (low or high pass).
#[derive(Clone)]
pub struct OnePole {
    b0: f64,
    b1: f64,
    a1: f64,
    x1: f64,
    y1: f64,
}

impl OnePole {
    pub fn low(fc: f64) -> Self {
        let k = (PI * fc / RATE).tan();
        Self {
            b0: k / (1.0 + k),
            b1: k / (1.0 + k),
            a1: (k - 1.0) / (k + 1.0),
            x1: 0.0,
            y1: 0.0,
        }
    }
    #[inline(always)]
    pub fn step(&mut self, x: f64) -> f64 {
        let y = flush(self.b0 * x + self.b1 * self.x1 - self.a1 * self.y1);
        self.x1 = x;
        self.y1 = y;
        y
    }
    pub fn reset(&mut self) {
        self.x1 = 0.0;
        self.y1 = 0.0;
    }
}

/// y = (1-a) x + a y1 with a = exp(-2 pi fc / fs): the reference "dark" one-pole.
#[derive(Clone)]
pub struct Dark {
    a: f64,
    y: f64,
}

impl Dark {
    pub fn new(fc: f64) -> Self {
        Self {
            a: (-2.0 * PI * fc / RATE).exp(),
            y: 0.0,
        }
    }
    #[inline(always)]
    pub fn step(&mut self, x: f64) -> f64 {
        self.y = flush((1.0 - self.a) * x + self.a * self.y);
        self.y
    }
    pub fn reset(&mut self) {
        self.y = 0.0;
    }
}

/// Delay line with linear-interpolated fractional read. `push` then `read`.
#[derive(Clone)]
pub struct Delay {
    buf: Vec<f64>,
    mask: usize,
    pos: usize,
}

impl Delay {
    pub fn new(max_samples: usize) -> Self {
        let n = (max_samples + 2).next_power_of_two();
        Self {
            buf: vec![0.0; n],
            mask: n - 1,
            pos: 0,
        }
    }
    #[inline(always)]
    pub fn push(&mut self, x: f64) {
        self.pos = (self.pos + 1) & self.mask;
        self.buf[self.pos] = x;
    }
    /// Sample pushed `d` pushes ago (d = 0 is the newest).
    #[inline(always)]
    pub fn read(&self, d: f64) -> f64 {
        let i = d.floor();
        let f = d - i;
        let i = i as usize;
        let a = self.buf[self.pos.wrapping_sub(i) & self.mask];
        if f == 0.0 {
            return a;
        }
        let b = self.buf[self.pos.wrapping_sub(i + 1) & self.mask];
        a + f * (b - a)
    }
    #[inline(always)]
    pub fn read_int(&self, d: usize) -> f64 {
        self.buf[self.pos.wrapping_sub(d) & self.mask]
    }
    pub fn reset(&mut self) {
        self.buf.fill(0.0);
        self.pos = 0;
    }
    pub fn bytes(&self) -> usize {
        self.buf.len() * 8
    }
}

/// Schroeder allpass (canonical form).
#[derive(Clone)]
pub struct Allpass {
    d: Delay,
    n: usize,
    g: f64,
}

impl Allpass {
    pub fn new(n: usize, g: f64) -> Self {
        Self {
            d: Delay::new(n),
            n,
            g,
        }
    }
    #[inline(always)]
    pub fn step(&mut self, x: f64) -> f64 {
        let vd = self.d.read_int(self.n - 1);
        let v = flush(x + self.g * vd);
        self.d.push(v);
        -self.g * v + vd
    }
    pub fn reset(&mut self) {
        self.d.reset();
    }
    pub fn bytes(&self) -> usize {
        self.d.bytes()
    }
}
