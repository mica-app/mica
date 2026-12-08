# Intro memory (interim web-view intro), 2026-12-08

The first-run intro is `design/welcome.html` in a `WKWebView` (`crates/mica-app/src/intro.rs`).
The 60 MB intro gate is waived for UI build 1 (owner); these are the numbers behind that waiver.
Measured with `footprint`, one call per pid, on an Apple M4 with the Mac at load 20 or more,
debug build, 1280 x 800 window, `intro_demo` example.

| Process | While open (footprint) | Peak |
| --- | --- | --- |
| Mica (app) | 25 MB | 25 MB |
| WebContent | about 170 MB | about 198 MB |
| GPU | about 90 MB | about 96 MB |
| Networking | about 6 MB | about 9 MB |
| Total | about 290 MB | about 330 MB |

After close:
- App footprint 10 s after close: 23-25 MB (gate: at most 40 MB).
- WebContent and Networking helpers exit within 0.1 s because teardown ends them (two private
  WebKit calls, checked at runtime, in `intro::teardown`). Without them they stay 10 s or more.
- The WebKit GPU helper stays about 15 s after close (about 29 MB); no public or private call
  was found to end it earlier. It is not counted in the app's own footprint.

Under Reduce Motion the page makes no animation-frame calls (0 in 2.5 s; 121 without it).
The cost is the page: a WebGL fractional-noise shader and a 140-particle canvas at 60 fps.
The native rebuild is tracked in `docs/review-followups.md`.
