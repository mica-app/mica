//! Exact-timing sample-rate conversion for the soundtrack: a windowed-sinc polyphase
//! resampler over interleaved f32. Output sample `n` lies at the time of input position
//! `start + n * in_rate / out_rate`, so every output sample has a known place on the
//! film's clock; the filter adds no delay (it looks `TAPS/2` samples ahead and waits).

const TAPS: usize = 64;

fn gcd(a: u64, b: u64) -> u64 {
    if b == 0 { a } else { gcd(b, a % b) }
}

fn bessel_i0(x: f64) -> f64 {
    let (mut sum, mut term, mut k) = (1.0, 1.0, 1.0);
    while term > 1e-12 * sum {
        term *= (x / (2.0 * k)).powi(2);
        sum += term;
        k += 1.0;
    }
    sum
}

pub struct Resampler {
    channels: usize,
    /// Output samples per `step` input samples, reduced: `phases` out for `step` in.
    phases: u64,
    step: u64,
    table: Vec<f32>,
    /// Input retained so far; `hist[0]` is input index `base`.
    hist: Vec<f32>,
    base: u64,
    /// Next output position in 1/`phases` input samples.
    pos: u64,
}

impl Resampler {
    /// `offset_in`: where the first output sample lies, in input samples from the first
    /// input sample (0 <= offset_in; fractions are kept to 1/`phases`).
    pub fn new(in_rate: u32, out_rate: u32, channels: usize, offset_in: f64) -> Resampler {
        let g = gcd(u64::from(in_rate), u64::from(out_rate));
        let (step, phases) = (u64::from(in_rate) / g, u64::from(out_rate) / g);
        // Cut off a little under the input's Nyquist (and the output's, when lowering).
        let cut = (f64::from(out_rate) / f64::from(in_rate)).min(1.0) * 0.94;
        let beta = 9.0;
        let norm = bessel_i0(beta);
        let mut table = vec![0f32; phases as usize * TAPS];
        for ph in 0..phases as usize {
            let frac = ph as f64 / phases as f64;
            let mut sum = 0.0;
            let mut row = [0f64; TAPS];
            for (k, w) in row.iter_mut().enumerate() {
                let t = k as f64 - (TAPS as f64 / 2.0 - 1.0) - frac;
                let r = t / (TAPS as f64 / 2.0);
                let win = if r.abs() >= 1.0 {
                    0.0
                } else {
                    bessel_i0(beta * (1.0 - r * r).sqrt()) / norm
                };
                let x = std::f64::consts::PI * cut * t;
                let sinc = if x.abs() < 1e-12 { 1.0 } else { x.sin() / x };
                *w = cut * sinc * win;
                sum += *w;
            }
            for (k, w) in row.iter().enumerate() {
                table[ph * TAPS + k] = (*w / sum) as f32;
            }
        }
        Resampler {
            channels,
            phases,
            step,
            table,
            // Zeros before the first input: the stream starts from silence.
            hist: vec![0.0; TAPS * channels],
            base: 0,
            pos: (offset_in.max(0.0) * phases as f64).round() as u64,
        }
        .shifted()
    }

    /// `hist[0]` stands for input index `base`, which starts at -TAPS so the zero padding
    /// has indices; positions are kept from 0 by offsetting.
    fn shifted(mut self) -> Resampler {
        self.base = 0;
        self.pos += TAPS as u64 * self.phases;
        self
    }

    /// Feed input, get the output that is now complete appended to `out`.
    pub fn push(&mut self, input: &[f32], out: &mut Vec<f32>) {
        let c = self.channels;
        self.hist.extend_from_slice(input);
        let have = (self.hist.len() / c) as u64 + self.base;
        loop {
            let i = self.pos / self.phases;
            let ph = (self.pos % self.phases) as usize;
            // Window covers input indices i-TAPS/2+1 ..= i+TAPS/2.
            if i + TAPS as u64 / 2 >= have {
                break;
            }
            let first = i + 1 - TAPS as u64 / 2;
            let row = &self.table[ph * TAPS..(ph + 1) * TAPS];
            let at = (first - self.base) as usize * c;
            for ch in 0..c {
                let mut acc = 0f32;
                for (k, w) in row.iter().enumerate() {
                    acc += w * self.hist[at + k * c + ch];
                }
                out.push(acc);
            }
            self.pos += self.step;
        }
        // Drop what no later window needs.
        let keep_from = (self.pos / self.phases + 1).saturating_sub(TAPS as u64 / 2);
        if keep_from > self.base + 4096 {
            let cut = (keep_from - self.base) as usize * c;
            self.hist.drain(..cut);
            self.base = keep_from;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A tone sampled at 44.1 kHz from time `t0`, resampled: every output sample must
    /// equal the tone at its own time on the 48 kHz grid.
    #[test]
    fn output_lands_on_the_48k_grid() {
        let f = 1_000.0;
        let t0 = 12.3456789;
        let grid0 = (t0 * 48_000.0f64).ceil();
        let off = (grid0 / 48_000.0 - t0) * 44_100.0;
        let tone = |t: f64| (2.0 * std::f64::consts::PI * f * t).sin() as f32;
        let input: Vec<f32> = (0..44_100)
            .flat_map(|j| {
                let v = tone(t0 + f64::from(j) / 44_100.0);
                [v, -v]
            })
            .collect();
        let mut r = Resampler::new(44_100, 48_000, 2, off);
        let mut out = Vec::new();
        for part in input.chunks(2 * 1000) {
            r.push(part, &mut out);
        }
        assert!(out.len() / 2 > 47_000);
        let mut worst = 0f32;
        for n in 100..out.len() / 2 - 100 {
            let want = tone((grid0 + n as f64) / 48_000.0);
            worst = worst.max((out[2 * n] - want).abs());
            assert!((out[2 * n + 1] + want).abs() < 2e-3);
        }
        assert!(worst < 2e-3, "worst error {worst}");
    }

    #[test]
    fn chunking_does_not_change_the_result() {
        let input: Vec<f32> = (0..20_000)
            .map(|i| ((i * 7919) % 200) as f32 / 100.0 - 1.0)
            .collect();
        let run = |n: usize| {
            let mut r = Resampler::new(44_100, 48_000, 1, 0.25);
            let mut out = Vec::new();
            for p in input.chunks(n) {
                r.push(p, &mut out);
            }
            out
        };
        let (a, b) = (run(20_000), run(333));
        let n = a.len().min(b.len());
        assert!(n > 20_000);
        assert_eq!(a[..n], b[..n]);
    }
}
