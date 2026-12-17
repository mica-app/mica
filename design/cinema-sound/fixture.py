"""Synthetic fixture for the Rust port: same signal as cinema_sound/tests.rs, reference numbers from the Python chain.
Writes fixtures/cinema_sound_reference.txt (numbers only). Usage: python fixture.py <out.txt>"""
import sys, numpy as np
import cs
from ref_chain import ref, ref_scaled
SR = 48000; N = 163840

def lcg(seed, n):
    s = seed; out = np.empty(n)
    for i in range(n):
        s = (s * 1664525 + 1013904223) & 0xFFFFFFFF; out[i] = (s >> 8) / 16777216.0 - 0.5
    return out

def dark(x, fc):
    a = np.exp(-2 * np.pi * fc / SR); y = np.empty_like(x); p = 0.0
    for i, v in enumerate(x): p = (1 - a) * v + a * p; y[i] = p
    return y

def signal():
    t = np.arange(N) / SR
    # voice-like, dead centre, 0.1-1.3 s
    f0 = 118 + 20 * np.sin(2 * np.pi * t / 1.1); ph = np.cumsum(2 * np.pi * f0 / SR); v = np.zeros(N)
    for k in range(1, 21):
        fk = k * f0; ak = k ** -1.2 * (1 + 3 * np.exp(-((fk - 700) / 150) ** 2) + 2 * np.exp(-((fk - 1800) / 250) ** 2)); v += ak * np.sin(k * ph)
    u = np.clip((t - 0.1) / 1.2, 0, 1); inw = (t >= 0.1) & (t <= 1.3)
    v = v * (0.5 - 0.5 * np.cos(2 * np.pi * u)) * (0.6 + 0.4 * np.sin(2 * np.pi * 4 * (t - 0.1))) * inw * 0.16
    # music: stereo pad, detuned and phase offset per channel, plus a centred bass note
    env = np.clip((t - 0.8) / 0.8, 0, 1) * np.clip((3.1 - t) / 0.65, 0, 1) * (t >= 0.8)
    L = np.zeros(N); R = np.zeros(N)
    for c, ch in enumerate((L, R)):
        for i, fr in enumerate((220.0, 277.18, 329.63, 440.0)):
            ch += 0.03 * np.sin(2 * np.pi * fr * (1 + (0.003 if c else -0.003)) * t + 0.7 * i + 1.3 * c) * env
    bass = 0.06 * np.sin(2 * np.pi * 55 * t) * env; L += bass; R += bass
    # a pass: independent dark noise per ear-side, travelling left to right, 1.2-2.4 s
    up = np.clip((t - 1.2) / 1.2, 0, 1); ep = np.where((t >= 1.2) & (t <= 2.4), 0.5 - 0.5 * np.cos(2 * np.pi * up), 0)
    for c, (seed, ch, g) in enumerate(((1, L, np.cos(up * np.pi / 2)), (2, R, np.sin(up * np.pi / 2)))): ch += 0.12 * dark(lcg(seed, N), 600) * ep * g
    # a hit at 2.45 s, partials in quadrature between the channels so it is wide
    tau = np.clip(t - 2.45, 0, None); on = (t >= 2.45) * (1 - np.exp(-tau / 0.004)) * 0.3; hl = np.zeros(N); hr = np.zeros(N)
    for f, d, a in ((62, .5, .5), (93, .35, .4), (131, .3, .36), (165, .25, .9), (210, .2, .8), (280, .16, .66), (370, .12, .5)):
        hl += a * np.sin(2 * np.pi * f * tau) * np.exp(-tau / d); hr += a * np.cos(2 * np.pi * f * tau + 0.1) * np.exp(-tau / d)
    sub = 0.5 * np.sin(2 * np.pi * np.cumsum(32 + 26 * np.exp(-tau / 0.35)) / SR) * np.exp(-tau / 1.1)
    L += (hl * 0.4 + sub) * on; R += (hr * 0.4 + sub) * on
    L += v; R += v
    return np.stack([L, R], 1)

EDGES = [(20, 120), (120, 500), (500, 2000), (2000, 8000), (8000, 20000)]
def bandpow(seg, a, b):
    f = np.fft.rfftfreq(len(seg), 1 / SR); s = np.abs(np.fft.rfft(seg)) ** 2; return 10 * np.log10(s[(f >= a) & (f < b)].sum() + 1e-12)
W = 32768; WV, WM, WT = 7200, 69600, 124800

def metrics(y):
    m = {}
    for c, nm in ((0, 'L'), (1, 'R')):
        m[f'voice_{nm}'] = bandpow(y[WV:WV + W, c], 300, 3400); m[f'room_{nm}'] = bandpow(y[WT:WT + W, c], 150, 4000)
    M = 0.5 * (y[WM:WM + W, 0] + y[WM:WM + W, 1]); S = 0.5 * (y[WM:WM + W, 0] - y[WM:WM + W, 1])
    for i, (a, b) in enumerate(EDGES): m[f'mid_b{i}'] = bandpow(M, a, b); m[f'side_b{i}'] = bandpow(S, a, b)
    return m

if __name__ == '__main__':
    x = signal(); lines = []
    for mode in ('sp', 'hp'):
        for k, v in metrics(ref(x, mode)).items(): lines.append(f'{mode} {k} {v:.3f}')
        for k, v in metrics(ref_scaled(x, mode, 0.0, 0.0)).items(): lines.append(f'{mode}0 {k} {v:.3f}')
    open(sys.argv[1], 'w').write('\n'.join(lines) + '\n'); print('\n'.join(lines))
