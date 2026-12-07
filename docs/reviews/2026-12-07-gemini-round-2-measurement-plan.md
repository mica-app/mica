# Ranked Measurement & Verification Runbook (Apple M4)

Run these in order on an idle Mac (1-min load average < 1.0) before optimising further. All GUI tests must keep `NSApplicationActivationPolicy::Accessory` and offscreen/behind-desktop windows so nothing steals focus.

## 1. AV1 (`itag 399`) vs H.264 (`itag 312`) 1080p60 simultaneous peak (O-1)
- **Why first:** Determines the real 1080p60 floor on M3/M4 and whether `VTDecoderXPCService` holds fewer than 63 MB of `IOSurface`s on AV1.
- **Method:**
  1. Fix `xtask/src/measure.rs` to track simultaneous `peak_total = max_t(app_bytes_t + sum_d(dec_bytes_d,t))` (W-2).
  2. Prototype `hls::synthesize` for DASH `itag 399` (AV1 1080p60) + `itag 140` (AAC).
  3. Run 60 s on `BK0eRjol1bU` and `aqz-KE-bpKQ` at 2 s buffer:
     ```bash
     cargo xtask measure av1-1080p60 ./target/release/examples/spike_player /tmp/av1.m3u8 60 1080 2 video
     cargo xtask measure h264-1080p60 ./target/release/examples/spike_player /tmp/h264.m3u8 60 1080 2 video
     ```
  4. At `t = 40 s`, capture `footprint -p <decoder_pid>` and compare `IOSurface` count and bytes.

## 2. `preferredMaximumResolution` at `AVPlayerLayer` / PiP backing pixels (G-1)
- **Why second:** Confirms 30–50 MB saving during PiP, split-screen, and 1× displays.
- **Method:**
  ```bash
  MICA_LAYER_W=800 MICA_LAYER_H=450 cargo xtask measure pip-cap ./target/release/examples/spike_player /tmp/h264.m3u8 60 1080 2 video
  ```
- **Pass:** `presentationSize` ≤ 1280×720, simultaneous peak drops ≥ 30 MB vs `1920×1080`, 0 stalls when restoring `1920×1080`.

## 3. `AVRouteDetector` wakeup & energy cost (G-2)
- **Method:**
  ```bash
  sudo powermetrics --samplers tasks,network -i 5000 -n 6
  ```
  Run alongside `MICA_STOP_TAIL=30 ./target/release/examples/spike_player /tmp/h264.m3u8 20 1080 2 spike2` with `setRouteDetectionEnabled(true)` vs `false`.
- **Pass:** Confirm `mDNSResponder` and `spike_player` wakeups drop to baseline when disabled.

## 4. Idle AppKit shell footprint + cold start on an unloaded Mac (G-3, G-9, O-3, O-6)
- **Method:**
  ```bash
  MICA_TEST_WINDOW=1 ./target/release/mica &
  pid=$!
  sleep 60
  footprint -f bytes "$pid"
  kill "$pid"
  ```
  Then run `cargo xtask gate start` (median of 10 cold launches via `open -g -j`).
- **Pass:** Idle 9–12 cards ≤ 30 MB (gate: 40 MB); cold start median < 0.5 s.

## 5. System `/usr/lib/libsqlite3.dylib` FTS5 check & binary size diff (G-7)
- **Method:**
  ```bash
  sqlite3 :memory: "PRAGMA compile_options;" | grep -E 'FTS5|JSON1'
  ```
  Compare `ls -lh` of `mica-store` test binary with `rusqlite` default (system) vs `features = ["bundled"]`.
- **Pass:** Both `ENABLE_FTS5` and `ENABLE_JSON1` present; binary shrinks ≥ 0.8 MB.

## 6. Long-session endurance + 2 s delayed `malloc_zone_pressure_relief` (O-2)
- **Method:** Run 30+ min continuous 1080p60 playback + seeks, sampling `footprint` every 30 s, then stop playback with `MICA_STOP_TAIL=10` and a 2 s delayed `malloc_zone_pressure_relief(NULL, 0)`.
- **Pass:** Footprint slope ≈ 0 MB/min after minute 1; app returns within 5 MB of idle 10 s after stop; decoder `IOSurface == 0 B` (≤ 12 MB).
