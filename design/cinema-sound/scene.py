"""28 s scene for version 3. Voice: macOS 'say' (Daniel, en_GB), dry mono. Music: our own score (film4/score.wav).
Own synthesis: a slow dark pass (stereo, left to right), one deep hit, then silence. Every onset has a raised-cosine attack: no steps, no noise bursts."""
import wave, numpy as np
SR = 48000; T = 28.0
def rd(p):
    w = wave.open(p); a = np.frombuffer(w.readframes(w.getnframes()), np.int16).astype(float) / 32768
    return a.reshape(-1, w.getnchannels())
def lp(x, fc):
    N = len(x); f = np.fft.rfftfreq(N, 1 / SR); return np.fft.irfft(np.fft.rfft(x) * np.exp(-(f / fc) ** 2), N)
def bp(x, f0, bw):
    N = len(x); f = np.fft.rfftfreq(N, 1 / SR); return np.fft.irfft(np.fft.rfft(x) * np.exp(-(((f - f0) / bw) ** 2)), N)
VOICE_AT = (0.9, 7.0, 14.6)
HIT_AT = 19.0
def smooth_env(t, a, b, up, down):  # raised-cosine window: up s in, down s out
    e = np.zeros_like(t); m = (t >= a) & (t <= b)
    x = t[m]; e[m] = np.minimum(np.clip((x - a) / up, 0, 1), np.clip((b - x) / down, 0, 1)); return 0.5 - 0.5 * np.cos(np.pi * e)
def scene(seed=7):
    r = np.random.default_rng(seed); n = int(T * SR); t = np.arange(n) / SR
    v = np.zeros(n); spans = []
    for k, s in enumerate(VOICE_AT):
        a = rd(f'src/l{k+1}.wav')[:, 0]; a = a / np.abs(a).max() * 0.6; i = int(s * SR); v[i:i + len(a)] += a; spans.append((s, s + len(a) / SR))
    sc = rd('src/score48.wav'); m = np.zeros((n, 2)); k0 = int(0 * SR); seg = sc[:n]; m[:len(seg)] = seg
    g = smooth_env(t, 3.4, 19.4, 3.2, 1.4)  # music opens around the voice (3.4-6.6 s), leaves at the hit
    m *= g[:, None] * 1.3
    L = m[:, 0].copy(); R = m[:, 1].copy()
    # a slow, dark pass: independent noise in each ear-side, band moves 180 -> 650 -> 220 Hz, travels left to right, 9.5-17 s
    s0, s1 = 9.5, 17.0; u = np.clip((t - s0) / (s1 - s0), 0, 1); env = smooth_env(t, s0, s1, 2.5, 2.5)
    pan = u * np.pi / 2
    for ch, gain in ((L, np.cos(pan)), (R, np.sin(pan))):
        z = r.standard_normal(n); z1 = bp(z, 200, 110); z2 = bp(z, 650, 220); z3 = bp(z, 230, 90)
        w1 = np.clip(1 - 2 * u, 0, 1); w3 = np.clip(2 * u - 1, 0, 1); w2 = 1 - w1 - w3
        zz = z1 * w1 + z2 * w2 + z3 * w3; zz /= zz.std()
        ch += zz * env * gain * 0.030
    # deep hit at 19 s: falling sub sweep plus a dark partial stack, partials in quadrature between left and right so the hit is wide
    i = int(HIT_AT * SR); k = np.arange(n - i); tk = k / SR; at = 1 - np.exp(-tk / 0.004)
    ph = 2 * np.pi * np.cumsum(32 + 26 * np.exp(-tk / 0.35)) / SR
    sub = np.sin(ph) * np.exp(-tk / 1.1)
    hl = np.zeros(len(k)); hr = np.zeros(len(k))
    for f, d, a_ in ((62, .5, .5), (93, .35, .4), (131, .3, .36), (165, .25, .9), (210, .2, .8), (280, .16, .66), (370, .12, .5), (500, .1, .33), (650, .08, .22)):
        hl += a_ * np.sin(2 * np.pi * f * tk) * np.exp(-tk / d); hr += a_ * np.cos(2 * np.pi * f * tk + 0.5) * np.exp(-tk / d)
    L[i:] += (sub * 0.5 + hl * 0.4) * at * 0.45; R[i:] += (sub * 0.5 + hr * 0.4) * at * 0.45
    L += v; R += v   # voice dry, dead centre
    f = np.minimum(1, t / 0.05) * np.minimum(1, (T - t) / 0.4)
    return np.stack([L * f, R * f], 1), v * f, spans
