# Spike 1, quick check (2026-12-06, orchestrator)

Bare Swift AVPlayer harness (`spikes/hls_check.swift`), full-screen Retina window kept behind the desktop, real YouTube HLS (visionOS client master for kJQP7kiw5Fk, 1080p24 H.264 + AAC), 34–40 Mbps link, measured with `spikes/measure_hls.sh` (app + decoder processes spawned during the run, one footprint call per pid). No Mica UI loaded, so real numbers will be higher by the UI's footprint.

## Findings
- `web_safari` now returns no playable formats; HLS comes from the `visionos` client (yt-dlp 2026.11.23).
- AVPlayer will not play a local `file://` master that points at remote variants; serving the filtered master through an `AVAssetResourceLoader` custom scheme (`mica-hls://`) works. Variant lines must not reference dropped groups (e.g. `SUBTITLES="vtt"`), or AVPlayer fails with CoreMediaErrorDomain -12642.
- With the unfiltered master AVPlayer picked the H.264 1080p variant by itself (not VP9).

| Run | App | Decoder | Total | Gate |
| --- | --- | --- | --- | --- |
| Unfiltered master, 1080 cap, 10 s buffer | 47 | 43 | 90 | 90 (1080p30) |
| Filtered H.264 via loader, 1080, 10 s | 44 | 44 | 88 | 90 |
| 1080, 2 s buffer | 37 | 45 | 82 | 90 — pass |
| 1080, 5 s buffer | 45 | 45 | 90 | 90 — at limit |
| 1080, 20 s buffer | 51 | 45 | 96 | 90 — fail |
| 720 cap, 5 s buffer | 31 | 22 | 53 | 45 — **fail** |
| 480 cap (played 360p), 5 s | 25 | 9 | 34 | — |
| Audio only, 5 s | 19 | 0 | 19 | 25 — pass |

No stalls in any run. Bare harness idle ≈ 10–11 MB.

## Implications
1. Forward buffer is a direct memory lever (~1 MB per second at 1080p). Default 2–3 s with adaptive growth on stalls.
2. The 720p30 ≤ 45 MB gate is not achievable even without UI; needs an owner decision (proposal: ~60 MB) once the Rust spike measures the real app.
3. 1080p30 ≤ 90 MB passes only with a small buffer and only if Mica's UI adds little while playing (evict Home, image cache).
