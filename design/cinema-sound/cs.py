"""Cinema sound: offline reference of a chain designed to run live (48 kHz, stereo, numpy only).
Chain: STFT centre split (N=256, hop=64) -> centre EQ / sides room + widening or head placement
-> bass harmonics -> look-ahead true-peak limiter. Latency: 256 (STFT) + 96 (limiter) = 352 samples = 7.3 ms."""
import numpy as np

SR = 48000
LAT_STFT, LAT_LIM = 256, 48


# ---------- filters (causal IIR applied in the frequency domain, offline only) ----------
def ffilt(x, b, a):
    n = x.shape[0]
    N = 1 << int(np.ceil(np.log2(n + 120000)))
    H = np.fft.rfft(b, N) / np.fft.rfft(a, N)
    X = np.fft.rfft(x, N, axis=0)
    return np.fft.irfft(X * (H[:, None] if x.ndim > 1 else H), N, axis=0)[:n]

def fapply(x, H):  # H: callable f(freqs_hz)->complex response, any causal/fractional-delay shape
    n = x.shape[0]
    N = 1 << int(np.ceil(np.log2(n + 120000)))
    f = np.fft.rfftfreq(N, 1 / SR)
    X = np.fft.rfft(x, N, axis=0)
    h = H(f)
    return np.fft.irfft(X * (h[:, None] if x.ndim > 1 else h), N, axis=0)[:n]

def bq(kind, f0, q=0.707, gain_db=0.0):
    w = 2 * np.pi * f0 / SR; c, s = np.cos(w), np.sin(w); al = s / (2 * q); A = 10 ** (gain_db / 40)
    if kind == 'lp': b = [(1 - c) / 2, 1 - c, (1 - c) / 2]; a = [1 + al, -2 * c, 1 - al]
    elif kind == 'hp': b = [(1 + c) / 2, -(1 + c), (1 + c) / 2]; a = [1 + al, -2 * c, 1 - al]
    elif kind == 'ls':
        sa = 2 * np.sqrt(A) * al; b = [A * ((A + 1) - (A - 1) * c + sa), 2 * A * ((A - 1) - (A + 1) * c), A * ((A + 1) - (A - 1) * c - sa)]; a = [(A + 1) + (A - 1) * c + sa, -2 * ((A - 1) + (A + 1) * c), (A + 1) + (A - 1) * c - sa]
    elif kind == 'peak': b = [1 + al * A, -2 * c, 1 - al * A]; a = [1 + al / A, -2 * c, 1 - al / A]
    return np.array(b) / a[0], np.array(a) / a[0]

def onepole_lp(x, fc):
    a = np.exp(-2 * np.pi * fc / SR)
    return ffilt(x, np.array([1 - a]), np.array([1, -a]))

def delay_frac(x, ms):  # fractional delay via phase ramp (causal as long as ms>=0)
    return fapply(x, lambda f: np.exp(-2j * np.pi * f * ms / 1000))


# ---------- loudness (ITU-R BS.1770-4 K-weighting, 48 kHz) ----------
KB1, KA1 = np.array([1.53512485958697, -2.69169618940638, 1.19839281085285]), np.array([1, -1.69065929318241, 0.73248077421585])
KB2, KA2 = np.array([1, -2, 1.0]), np.array([1, -1.99004745483398, 0.99007225036621])

def kweight(x): return ffilt(ffilt(x, KB1, KA1), KB2, KA2)

def lufs(x):
    z = kweight(x); n = int(0.4 * SR); h = n // 4
    ms = np.array([np.mean(z[i:i + n] ** 2, axis=0).sum() for i in range(0, len(z) - n + 1, h)])
    l = -0.691 + 10 * np.log10(ms + 1e-20)
    keep = l > -70
    ref = -0.691 + 10 * np.log10(ms[keep].mean()) - 10
    keep &= l > ref
    return -0.691 + 10 * np.log10(ms[keep].mean())

def upsample4(x):
    n = x.shape[0]; X = np.fft.rfft(x, axis=0); Y = np.zeros((2 * n + 1,) + x.shape[1:], complex)
    Y[:X.shape[0]] = X
    return np.fft.irfft(Y, 4 * n, axis=0) * 4

def true_peak_db(x): return 20 * np.log10(np.abs(upsample4(x)).max() + 1e-20)


# ---------- look-ahead true-peak limiter ----------
def minfilt(u, L):  # min over [i-L, i+L]
    w = 2 * L + 1; k = int(np.floor(np.log2(w))); M = u.copy(); s = 1
    for _ in range(k):
        M = np.minimum(M, np.concatenate([M[s:], np.full(s, M[-1])])); s *= 2
    pad = np.concatenate([np.full(L, u[0]), M, np.full(w, M[-1])])  # M[i]=min x[i..i+2^k-1]
    i = np.arange(len(u)) + L  # index into pad of window start+L
    a = pad[i - L]; b = pad[i + L - s + 1]
    return np.minimum(a, b)

def limiter(x, ceil_db=-1.5, L=32, rel_db_s=20.0):
    up = np.abs(upsample4(x)).max(axis=1).reshape(-1, 4).max(axis=1)  # linked true-peak per sample
    u = np.minimum(0, ceil_db - 20 * np.log10(up + 1e-12))
    m = minfilt(u, L)
    k = np.ones(L + 1) / (L + 1)
    s = np.convolve(np.concatenate([np.full(L // 2, m[0]), m, np.full(L // 2, m[-1])]), k, 'valid')[:len(u)]
    d = rel_db_s / SR; n = np.arange(len(s))
    g = d * n + np.minimum.accumulate(s - d * n)  # linear-in-dB release, instant to the smoothed attack curve
    g = np.minimum(g, 0)
    return x * (10 ** (g / 20))[:, None], g


# ---------- STFT ----------
N, HOP = 256, 64
WIN = np.sqrt(0.5 - 0.5 * np.cos(2 * np.pi * np.arange(N) / N))

def stft(x):
    xp = np.concatenate([np.zeros(N), x, np.zeros(2 * N)])
    fr = np.lib.stride_tricks.sliding_window_view(xp, N)[::HOP]
    return np.fft.rfft(fr * WIN, axis=1)

def istft(S, n):
    fr = np.fft.irfft(S, N, axis=1) * WIN
    y = np.zeros(N * 3 + n + HOP * len(fr))
    for i in range(len(fr)): y[i * HOP:i * HOP + N] += fr[i]
    return (y / 2.0)[N:N + n]

def split_centre(L, R, ang=0.5):
    """Per-bin coherence mask: voices (same level and phase in L and R) go to C, the rest stays in the sides."""
    A, B = stft(L), stft(R)
    P = 0.5 * (np.abs(A) ** 2 + np.abs(B) ** 2) + 1e-12
    rho = np.real(A * np.conj(B)) / P
    m = np.clip((rho - ang) / (1 - ang - 0.05), 0, 1); m = m * m * (3 - 2 * m)
    m = np.convolve(m.ravel(), [1], 'same').reshape(m.shape)
    k5 = np.array([1, 4, 6, 4, 1]) / 16; mp = np.pad(m, ((0, 0), (2, 2)), mode='edge'); m = sum(k5[i] * mp[:, i:i + m.shape[1]] for i in range(5))
    ar, rr = 1 - np.exp(-HOP / SR / 0.015), 1 - np.exp(-HOP / SR / 0.090)  # fast attack, slower release: no flutter
    for i in range(1, len(m)):
        c = np.where(m[i] > m[i - 1], ar, rr); m[i] = m[i - 1] + c * (m[i] - m[i - 1])
    return istft(m * 0.5 * (A + B), len(L)), m


# ---------- head and speaker models ----------
def place(x, az, strong=1.0):
    """Mono source at azimuth az (deg, - left, + right) -> (left ear, right ear): ITD (Woodworth), head shadow, rear darkening."""
    th = np.deg2rad(min(abs(az), 180 - abs(az))); itd = 1000 * 0.0875 / 343 * (th + np.sin(th))  # ms
    shadow = lambda f: 1 / (1 + 1j * f / 1800)
    k = abs(np.sin(np.deg2rad(az)))
    gc = 1 - 0.45 * strong * k  # contra level at low f
    rear = abs(az) > 90
    ipsi = x; contra = fapply(x, lambda f: gc * (1 - 0.5 * k + 0.5 * k * shadow(f)) * np.exp(-2j * np.pi * f * itd / 1000))
    if rear:
        dark = lambda f: 1 / (1 + 1j * f / 7000)
        ipsi = fapply(ipsi, dark); contra = fapply(contra, dark)
    return (ipsi, contra) if az < 0 else (contra, ipsi)

def ctc(l, r, g=0.35, d=7):
    X = lambda f: g * (1 / (1 + 300j / np.maximum(f, 1e-3))) * (1 / (1 + 1j * f / 5000)) * np.exp(-2j * np.pi * f * d / SR)
    n = l.shape[0]; Nn = 1 << int(np.ceil(np.log2(n + 120000))); f = np.fft.rfftfreq(Nn, 1 / SR); x = X(f)
    A, B = np.fft.rfft(l, Nn), np.fft.rfft(r, Nn); den = 1 - x * x
    return np.fft.irfft((A - x * B) / den, Nn)[:n], np.fft.irfft((B - x * A) / den, Nn)[:n]

def fdn(inp, rt60=2.0, delays=(1499, 1789, 2063, 2371, 2753, 3137, 3571, 4001)):
    """8-line feedback delay network (Sylvester-Hadamard), 9-tap binomial damping per pass: dark, smooth. Returns line outputs."""
    D = list(delays); nl = len(D); B = min(D); n = inp.shape[1]; P = max(D) + 16
    s = np.zeros((nl, n + P + B)); u_out = np.zeros((nl, n + B))
    H = np.array([[1.0]])
    while len(H) < nl: H = np.block([[H, H], [H, -H]])
    A = H / np.sqrt(nl)
    g = np.array([10 ** (-3 * d / (SR * rt60)) for d in D]); taps = np.convolve([1, 4, 6, 4, 1], [1, 4, 6, 4, 1]) / 256; e = len(taps) - 1
    for t in range(0, n, B):
        u = np.empty((nl, B))
        for j in range(nl):
            a0 = P + t - D[j] - e // 2 - e // 2
            u[j] = g[j] * np.convolve(s[j, a0:a0 + B + e], taps, 'valid')[:B]
        xin = np.zeros((nl, B)); w = min(B, n - t); xin[:, :w] = inp[:, t:t + w]
        s[:, P + t:P + t + B] = xin + A @ u
        u_out[:, t:t + B] = u
    return u_out[:, :n]

def bass_harmonics(mid):
    """Memoryless soft-saturator on the <120 Hz band (no level division, so no onset spikes), then 85-450 Hz band-pass:
    clean 2nd and 3rd harmonics that suggest the bass on small speakers. Output level is set by the caller."""
    b = mid
    for _ in range(2): b = ffilt(b, *bq('lp', 120))
    a0 = 0.05
    h = np.tanh(b / a0 + 0.35) - np.tanh(0.35)
    h = ffilt(h, *bq('hp', 85)); h = ffilt(h, *bq('lp', 450))
    return h

def centre_eq(c, mode):
    c = ffilt(c, *bq('peak', 3200, 0.9, 1.5))  # presence +1.5 dB (limit 2)
    c = ffilt(c, *bq('peak', 220, 0.8, 1.5))   # a little proximity
    if mode == 'hp': c = ffilt(c, *bq('peak', 7000, 2.0, -2.0))  # pinna dip, a front cue
    return c

VOICE_ER = [(5.3, 0.080, -55), (8.9, 0.063, 50), (13.7, 0.050, -115)]  # total -17 dB re the voice, each tap <= -22 dB
SIDE_GAIN_DB = 6.5
ER_TAPS = [(22, -.50, 'L', -75), (31, .45, 'R', 100), (38, .40, 'L', -135), (47, -.36, 'R', 65), (58, .32, 'L', -105), (69, -.28, 'R', 150), (81, .24, 'L', -55), (95, -.20, 'R', 125)]

def voice_front(c):
    wl, wr = np.zeros_like(c), np.zeros_like(c)
    for ms, g, az in VOICE_ER:
        l_, r_ = place(onepole_lp(delay_frac(c, ms), 5000) * g, az); wl += l_; wr += r_
    return wl, wr

def process(x, mode):
    """Returns dict of ear-signal parts: voice, side, wet (room), harm (bass harmonics, unscaled) plus the split."""
    L, R = x[:, 0], x[:, 1]
    C, mask = split_centre(L, R)
    sg = 10 ** (SIDE_GAIN_DB / 20); SL, SRR = (L - C) * sg, (R - C) * sg
    Cf = centre_eq(C, mode)
    hp150 = lambda v: ffilt(v, *bq('hp', 100)); src = {'L': SL, 'R': SRR}
    nd = np.random.default_rng(3)
    def diff(v):  # dense decaying-noise diffuser, 24 ms (live: 4 allpasses)
        k = np.arange(int(0.024 * SR)); h = nd.standard_normal(len(k)) * np.exp(-k / (0.006 * SR)); h /= np.sqrt((h ** 2).sum())
        return np.fft.irfft(np.fft.rfft(v, len(v) + len(h)) * np.fft.rfft(h, len(v) + len(h)))[:len(v)]
    base = [hp150(SL), hp150(SRR)]
    tin = np.stack([delay_frac(diff(base[i // 4]), 25) for i in range(8)]) * 0.35
    lines = fdn(tin) * 1.0
    ers = [(onepole_lp(delay_frac(hp150(src[s]), ms), 4000) * gn * 0.7, az) for ms, gn, s, az in ER_TAPS]
    if mode == 'sp':
        er = [np.zeros_like(L), np.zeros_like(R)]
        for t_, az in ers: er[0 if az < 0 else 1] += t_
        tl = lines[0] + lines[2] + lines[4] + lines[6]; tr = lines[1] + lines[3] + lines[5] + lines[7]
        wl, wr = er[0] + 1.0 * tl, er[1] + 1.0 * tr
        sl, sr = ctc(SL, SRR, 0.5); wl, wr = ctc(wl, wr, 0.5)
        voice = (Cf, Cf)
    else:
        a, b_ = place(SL, -70, 1.3); c_, d_ = place(SRR, 70, 1.3); sl, sr = a + c_, b_ + d_
        wl, wr = np.zeros_like(L), np.zeros_like(L)
        for t_, az in ers:
            l_, r_ = place(t_, az, 1.3); wl += l_; wr += r_
        for v, az in zip(lines, (-60, 60, -95, 95, -130, 130, -160, 160)):
            l_, r_ = place(v * 1.0, az, 1.3); wl += l_; wr += r_
        vl, vr = voice_front(C); voice = (Cf + vl, Cf + vr)
    return dict(voice=np.stack(voice, 1), side=np.stack([sl, sr], 1), wet=np.stack([wl, wr], 1), harm=bass_harmonics(0.5 * (L + R)), C=C, mask=mask, SL=SL, SR=SRR)

def assemble(p, k, hg):
    """voice + side + k*room, bass shelf (+4.5 dB under ~110 Hz), then harmonics (hg) and 20 Hz high-pass."""
    y = p['voice'] + p['side'] + k * p['wet']
    y = ffilt(y, *bq('ls', 110, 0.7, 4.5))
    y = y + hg * p['harm'][:, None]
    return ffilt(y, *bq('hp', 20))
