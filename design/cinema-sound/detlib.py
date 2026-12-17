import numpy as np
SR = 48000
def det(x, thr=7.0):
    """click detector: 2nd difference vs its own running RMS over +-8 ms (excluding +-0.4 ms). returns list of (time, ratio)"""
    d = np.diff(x, 2); a = d * d; k = int(0.008 * SR); c = np.concatenate([[0], np.cumsum(a)])
    n = len(a); i = np.arange(n); lo = np.maximum(i - k, 0); hi = np.minimum(i + k, n)
    e = (c[hi] - c[lo] - a) / (hi - lo - 1); r = np.abs(d) / (np.sqrt(e) + 1e-6)
    r[np.sqrt(e) < 2e-6] = 0  # ignore digital silence
    idx = np.where(r > thr)[0]
    ev = []; last = -999
    for j in idx:
        if j - last > 48: ev.append((j / SR, float(r[j])))
        last = j
    return ev
