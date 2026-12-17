import json, subprocess, time, base64, os, numpy as np
import cs, scene
from cs import SR
from detlib import det
D = os.path.dirname(os.path.abspath(__file__)); os.chdir(D); R = {}
x, voice, spans = scene.scene()
x *= 10 ** ((-7.0 - cs.true_peak_db(x)) / 20)            # Before: true peak -7 dBTP, leaves room for a wider, bigger Cinema
before, _ = cs.limiter(x)
VA = (int(1.0 * SR), int(2.6 * SR))                      # voice alone passage
vseg = lambda y: cs.lufs(y[VA[0]:VA[1]])
Tv = vseg(before); R['before'] = dict(lufs=cs.lufs(before), tp=cs.true_peak_db(before), voice_alone_lufs=Tv)
mix_bass = x.mean(1)
for _ in range(2): mix_bass = cs.ffilt(mix_bass, *cs.bq('lp', 120))
out = {'before': before}; P = {}
for key, mode, hdb in (('cinema', 'sp', -4.0), ('cinema_hp', 'hp', -10.0)):
    t0 = time.time(); p = cs.process(x, mode); tp_ = time.time() - t0
    es, ew = (p['side'] ** 2).sum(), (p['wet'] ** 2).sum(); k = np.sqrt(10 ** (-0.8) * es / ew)       # room = -8 dB against the sides
    hg = np.sqrt((mix_bass ** 2).mean()) * 10 ** (hdb / 20) / np.sqrt((p['harm'] ** 2).mean())            # harmonics vs real bass
    t0 = time.time(); y = cs.assemble(p, k, hg); ta = time.time() - t0
    G = Tv - vseg(y); y = y * 10 ** (G / 20)              # match by the voice, alone
    o, gr = cs.limiter(y); out[key] = o; P[key] = dict(p=p, k=k, hg=hg, y=y, G=G, gr=gr)
    R[key] = dict(sec_per_sec=(tp_ + ta) / (len(x) / SR), room_k=k, harm_gain=hg, voice_match_gain_db=G, lufs=cs.lufs(o), tp=cs.true_peak_db(o),
                  limiter_max_db=float(-gr.min()), limiter_engaged_pct=float(100 * (gr < -0.05).mean()), voice_alone_lufs=vseg(o))
    R[key]['room_vs_sides_db'] = float(10 * np.log10(((k * p['wet']) ** 2).sum() / es))
    R[key]['harm_vs_bass_db'] = float(20 * np.log10(np.sqrt((hg * p['harm'] ** 2).mean()) / np.sqrt((mix_bass ** 2).mean()))) if False else float(20 * np.log10(hg * np.sqrt((p['harm'] ** 2).mean()) / np.sqrt((mix_bass ** 2).mean())))
# ---- bands: width, bass, per band
edges = [(20, 120), (120, 500), (500, 2000), (2000, 8000), (8000, 20000)]
def bandpow(v):
    f = np.fft.rfftfreq(len(v), 1 / SR); s = np.abs(np.fft.rfft(v)) ** 2
    return [10 * np.log10(s[(f >= a) & (f < b)].sum() + 1e-12) for a, b in edges]
def afn(f): 
    f2 = f * f; return (12194 ** 2 * f2 * f2) / ((f2 + 20.6 ** 2) * np.sqrt((f2 + 107.7 ** 2) * (f2 + 737.9 ** 2)) * (f2 + 12194 ** 2))
def awbass(sig):
    v = sig; f = np.fft.rfftfreq(len(v), 1 / SR); s = np.fft.rfft(v) * afn(np.maximum(f, 1)) * (f < 120) * (f > 20)
    return 10 * np.log10((np.abs(s) ** 2).sum())
MS = lambda y: (0.5 * (y[:, 0] + y[:, 1]), 0.5 * (y[:, 0] - y[:, 1]))
mb, sb = MS(before); R['bands'] = {'edges_hz': edges}
for key in ('cinema', 'cinema_hp'):
    mc, sc_ = MS(out[key])
    R['bands'][key] = dict(mid_change_db=[a - b for a, b in zip(bandpow(mc), bandpow(mb))], side_change_db=[a - b for a, b in zip(bandpow(sc_), bandpow(sb))],
                           side_minus_mid_before_db=[a - b for a, b in zip(bandpow(sb), bandpow(mb))], side_minus_mid_after_db=[a - b for a, b in zip(bandpow(sc_), bandpow(mc))],
                           total_change_db=[a - b for a, b in zip([10 * np.log10(sum(10 ** (v / 10) for v in bandpow(out[key][:, 0]))) ], [10 * np.log10(sum(10 ** (v / 10) for v in bandpow(before[:, 0])))])],
                           bass_aweighted_change_db=float(0.5 * sum(awbass(out[key][:, c]) - awbass(before[:, c]) for c in (0, 1))),
                           side_energy_change_db=float(10 * np.log10((sc_ ** 2).sum() / (sb ** 2).sum())))
    R['bands'][key]['per_band_total_change_db'] = [float(0.5 * sum(bandpow(out[key][:, c])[i] - bandpow(before[:, c])[i] for c in (0, 1))) for i in range(5)]
# ---- interaural: IACC (max |r| for lags within 1 ms) per band, and ILD, passage 9.5-17 s (no voice)
def iacc(L, Rr):
    n = 1 << 20; a = np.fft.rfft(L, n); b = np.fft.rfft(Rr, n); cc = np.fft.irfft(a * np.conj(b), n); cc = np.concatenate([cc[-48:], cc[:49]])
    return float(np.abs(cc).max() / np.sqrt((L ** 2).sum() * (Rr ** 2).sum() + 1e-20))
def bandsig(v, a, b):
    f = np.fft.rfftfreq(len(v), 1 / SR); s = np.fft.rfft(v); s[(f < a) | (f >= b)] = 0; return np.fft.irfft(s, len(v))
pa, pb = int(9.5 * SR), int(17 * SR)
def ild(y):
    fr = [(y[i:i + 4800, 0] ** 2).mean() / ((y[i:i + 4800, 1] ** 2).mean() + 1e-12) for i in range(pa, pb - 4800, 4800)]
    return float(np.mean(np.abs(10 * np.log10(np.array(fr) + 1e-12))))
def icc0(L, Rr): return float((L * Rr).sum() / np.sqrt((L ** 2).sum() * (Rr ** 2).sum() + 1e-20))
def peaklag(L, Rr):
    n = 1 << 20; cc = np.fft.irfft(np.fft.rfft(L, n) * np.conj(np.fft.rfft(Rr, n)), n); cc = np.concatenate([cc[-48:], cc[:49]]); return float((np.argmax(np.abs(cc)) - 48) / SR * 1000)
R['zero_lag_corr_and_peak_lag_ms_passage_7_19s'] = {k: [[icc0(bandsig(v[7 * SR:19 * SR, 0], a, b), bandsig(v[7 * SR:19 * SR, 1], a, b)), peaklag(bandsig(v[7 * SR:19 * SR, 0], a, b), bandsig(v[7 * SR:19 * SR, 1], a, b))] for a, b in edges[:4]] for k, v in out.items()}
R['interaural'] = {k: dict(iacc_per_band=[iacc(bandsig(v[pa:pb, 0], a, b), bandsig(v[pa:pb, 1], a, b)) for a, b in edges[:4]], ild_mean_abs_db=ild(v), iacc_broadband=iacc(v[pa:pb, 0], v[pa:pb, 1]))
                    for k, v in out.items()}
# ---- room ring-out: decay of the tail after the hit (150 Hz-4 kHz band, mono)
def t60(y):
    v = cs.ffilt(cs.ffilt(cs.ffilt(0.5 * (y[:, 0] + y[:, 1]), *cs.bq('hp', 150)), *cs.bq('hp', 150)), *cs.bq('lp', 4000)); w = 2400; e = np.array([ (v[i:i + w] ** 2).mean() for i in range(int(19.9 * SR), len(v) - w, w)]); db = 10 * np.log10(e + 1e-14)
    pk = db.max(); i0 = np.argmax(db); j = i0 + np.where(db[i0:] < pk - 5)[0][0]; k_ = i0 + np.where(db[i0:] < pk - 25)[0]
    if len(k_) == 0: return None
    return float(3 * (k_[0] - j) * w / SR)
def curve(y):
    v = cs.ffilt(cs.ffilt(cs.ffilt(0.5 * (y[:, 0] + y[:, 1]), *cs.bq('hp', 150)), *cs.bq('hp', 150)), *cs.bq('lp', 4000)); w = 2400; pk = max((v[i:i + w] ** 2).mean() for i in range(int(19.0 * SR), int(19.5 * SR), w))
    return {f'{t:.1f}s': float(10 * np.log10((v[int(t * SR):int(t * SR) + w] ** 2).mean() / pk + 1e-14)) for t in (19.5, 20.0, 20.5, 21.0, 21.5, 22.0, 23.0)}
R['ring_out_150_4k_db_re_hit_peak'] = {k: curve(v) for k, v in out.items()}
# ---- voice: level in the mix, mono safety
def band(v):
    v = cs.ffilt(v, *cs.bq('hp', 300)); return cs.ffilt(v, *cs.bq('lp', 3400))
vb = band(voice); act = np.zeros(len(x), bool)
for a, b in spans: act[int(a * SR):int(b * SR)] = True
mixseg = np.zeros(len(x), bool); mixseg[int(7 * SR):int(10 * SR)] = True; mixseg[int(14.6 * SR):int(16.5 * SR)] = True
def proj(m, sel): mb_ = band(m)[sel]; v = vb[sel]; return (mb_ @ v) / (v @ v)
R['voice'] = {}
for k, y in out.items():
    st = 0.5 * (proj(y[:, 0], mixseg) + proj(y[:, 1], mixseg)); mo = proj(0.5 * (y[:, 0] + y[:, 1]), mixseg)
    ma = proj(0.5 * (y[:, 0] + y[:, 1]), act & ~mixseg); sa = 0.5 * (proj(y[:, 0], act & ~mixseg) + proj(y[:, 1], act & ~mixseg))
    mono = np.stack([0.5 * (y[:, 0] + y[:, 1])] * 2, 1)
    R['voice'][k] = dict(amp_in_mix_stereo=float(st), amp_in_mix_mono=float(mo), mono_vs_stereo_db=float(20 * np.log10(mo / st)), alone_mono_vs_stereo_db=float(20 * np.log10(ma / sa)),
                         mono_lufs_minus_stereo_lufs=float(cs.lufs(mono) - cs.lufs(y)))
for k in ('cinema', 'cinema_hp'): R['voice'][k]['amp_in_mix_vs_before_db'] = float(20 * np.log10(R['voice'][k]['amp_in_mix_stereo'] / R['voice']['before']['amp_in_mix_stereo']))
# ---- crackle detector on stages and finals
def ev(v): 
    c = v if v.ndim == 1 else v.T; c = [c] if v.ndim == 1 else c; return sum(len(det(q)) for q in c)
R['click_events'] = {'input_before': ev(before)}
for key in ('cinema', 'cinema_hp'):
    p = P[key]['p']; R['click_events'][key] = dict(centre=ev(p['C']), voice_part=ev(p['voice']), side_part=ev(p['side']), room=ev(p['wet']), harmonics=ev(p['harm']), pre_limiter=ev(P[key]['y']), final=ev(out[key]),
                                                   harm_peak=float(np.abs(P[key]['hg'] * p['harm']).max()), mask_max_step_per_frame=float(np.abs(np.diff(p['mask'], axis=0)).max()))
# ---- distortion on tones
def thdn(sig, f, a=8.0, b=10.5):
    s = sig[int(a * SR):int(b * SR)]; t = np.arange(len(s)) / SR; M = np.stack([np.sin(2 * np.pi * f * t), np.cos(2 * np.pi * f * t)], 1)
    c, *_ = np.linalg.lstsq(M, s, rcond=None); r_ = s - M @ c; return float(20 * np.log10(np.sqrt((r_ ** 2).mean() / ((M @ c) ** 2).mean()) + 1e-12))
tt = np.arange(int(11 * SR)) / SR; R['thd'] = {}
for key, mode in (('cinema', 'sp'), ('cinema_hp', 'hp')):
    for nm, pan in (('1k centre -12 dBFS', 'c'), ('1k left only -12 dBFS', 'l')):
        a = np.sin(2 * np.pi * 1000 * tt) * 10 ** (-12 / 20); st = np.stack([a, a], 1) if pan == 'c' else np.stack([a, 0 * a], 1)
        pp = cs.process(st, mode); y = cs.assemble(pp, P[key]['k'], P[key]['hg']); R['thd'][f'{key}: {nm}'] = [thdn(y[:, 0], 1000), thdn(y[:, 1], 1000)]
    a = np.sin(2 * np.pi * 60 * tt) * 10 ** (-18 / 20); pp = cs.process(np.stack([a, a], 1), mode); y = cs.assemble(pp, P[key]['k'], P[key]['hg'])[:, 0]
    s = y[8 * SR:int(10.5 * SR)]; sp_ = np.abs(np.fft.rfft(s * np.hanning(len(s)))); fr = np.fft.rfftfreq(len(s), 1 / SR); lv = lambda f0: 20 * np.log10(sp_[np.argmin(abs(fr - f0))] + 1e-12)
    R['thd'][f'{key}: 60 Hz -18 dBFS, harmonics re 60 Hz (2f, 3f, 4f dB)'] = [lv(120) - lv(60), lv(180) - lv(60), lv(240) - lv(60)]
R['latency'] = dict(samples=cs.LAT_STFT + cs.LAT_LIM, ms=(cs.LAT_STFT + cs.LAT_LIM) / SR * 1000)
# ---- files
rng = np.random.default_rng(5)
def wav16(path, y):
    d = (rng.random(y.shape) - rng.random(y.shape)) / 32768; q = np.round(np.clip(y + d, -1, 32767 / 32768) * 32768).astype('<i2')
    n = q.size * 2; h = b'RIFF' + (36 + n).to_bytes(4, 'little') + b'WAVEfmt ' + (16).to_bytes(4, 'little') + (1).to_bytes(2, 'little') + (2).to_bytes(2, 'little') + SR.to_bytes(4, 'little') + (SR * 4).to_bytes(4, 'little') + (4).to_bytes(2, 'little') + (16).to_bytes(2, 'little') + b'data' + n.to_bytes(4, 'little')
    open(path, 'wb').write(h + q.tobytes())
names = {'before': 'before', 'cinema': 'cinema', 'cinema_hp': 'cinema-headphones'}
for k, nm in names.items(): wav16(f'{nm}.wav', out[k])
json.dump(R, open('results3.json', 'w'), indent=1, default=float); print(json.dumps(R, indent=1, default=float))
