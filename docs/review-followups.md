# Review follow-ups (Rust, security and performance reviews, 2026-12-06)

Findings on code that does not exist yet. Each is a hard requirement in `docs/technical-plan.md` with an acceptance check; this list makes sure none is forgotten. Tick an item only when its acceptance check passes in CI or in the gate harness, and link the commit.

| Done | Item | Lands in | Plan section | Acceptance check |
| --- | --- | --- | --- | --- |
| [ ] | tokio runtime: 2 workers, 2 blocking threads, 256 KiB stacks; only `mica-core` builds a runtime | Phase 1 foundations (`mica-core`) | §3 | Builder-values unit test; `sample` of the idle gate shows 2 workers |
| [ ] | Host allowlist and redirect policy applied to every crate through `mica-core::Http` | Phase 1 foundations (`mica-core`) | §11 | Per-crate test: non-allowlisted URL and redirect to one fail with no connection |
| [ ] | Body caps for every response (rules 256 KB, images 2 MB, add-on APIs) | Phase 1 foundations (`mica-core`) | §11 | Oversized and gzip-bomb bodies fail with a typed error |
| [ ] | Image LRU starts at 8 MB (12 MB cap), `mqdefault` for grid cells, 1.5× decode | Phase 2 browse track | §9 | Idle gate logs LRU ≤ 8 MB; URL-choice unit test |
| [ ] | `malloc_zone_pressure_relief` after decode bursts / screen changes (debounced 2 s) | Phase 2 browse track | §9 | `footprint` drops after leaving Search |
| [ ] | Persist the visitor id in SQLite and restore it with `set_visitor_data` | Phase 2 extraction track (`mica-store` + `mica-yt`) | §6 | Second launch sends `X-Goog-Visitor-Id` on its first request |
| [ ] | Forward buffer 2 s, +1 s per stall up to 5 s; `preferredPeakBitRate` = highest kept `BANDWIDTH` | Phase 2 player track | §7 | 1080p30 gate passes at 2 s; throttled test grows to 5 s; bitrate unit test |
| [ ] | Rules file: size/regex/depth caps, serial rollback check, 30-day max age, two compiled-in keys | Phase 2 extraction track (`mica-yt::rules`) | §6 | Unit test per rule |
| [ ] | `rules` fuzz target (parse + signature check) | Phase 2 extraction track | §11 | `cargo fuzz run rules` 10 min nightly, no findings |
| [ ] | `sidx` + HLS synthesizer fuzz target | Phase 2 extraction track (route 2) | §11 | 10 min nightly, no findings |
| [ ] | Importer fuzz targets (Takeout, FreeTube, NewPipe, `mica-export`) | Phase 2 library track | §11 | 10 min nightly, no findings |
| [ ] | Downloads verify size = `contentLength`, `isReadable` and duration before muxing | Phase 2 downloads track | §8 | Truncated and over-long parts are caught before `Mux::join` |
| [ ] | Mux runs in an XPC helper (`MicaMux.xpc`) | Phase 2 downloads track | §3 | Killing the helper fails the download cleanly; app footprint +< 2 MB during a 1 h join |
| [x] | **Decided 2026-12-06:** `panic = "unwind"` in release; throwing calls wrapped in `objc2::exception::catch`; Rust callbacks from Objective-C wrap bodies in `catch_unwind` and abort on panic | Done (Phase 1) | §17 | Release probe 1,472,176 B (+0.25 MB); `objc_exception_becomes_err` passes in debug and release |
| [x] | Mux drop guard after `startWriting` (tested 2026-12-06: `failure_after_start_cancels_and_leaves_nothing` injects an append failure; `cancelWriting` runs, no output or temp file remains) | done | §8 | `cargo test -p mica-media` |
| [ ] | Signing keys on an offline hardware token; Sparkle EdDSA rotation dry run | Phase 3 release | §11, §13 | Rotation dry run on a test appcast with two local builds |
| [ ] | `cargo deny check` in CI (config in `deny.toml`; cargo-deny not installed on the dev Mac yet) | Phase 1 foundations (CI) | §11 | CI job green |
| [ ] | Fuzz targets run with `cargo fuzz` (cargo-fuzz not installed yet; the crate builds with `cargo +nightly build --manifest-path fuzz/Cargo.toml`) | Phase 1 foundations (CI) | §11 | Nightly job runs each target 10 min |
| [ ] | Memory over budget never stops playback; Mica adapts quietly instead: shrink the forward buffer to 2 s, drop off-screen thumbnails and cached pages, on its own budget check and on macOS memory-pressure events (owner, 2026-12-07) | Phase 2 player track | §7, §9 | Gate run with an artificially low budget: playback continues, buffer and image cache shrink, no visible change |
| [ ] | Local memory log: per-session peak (app + its decoder) with video id, resolution, Mac model and display, kept on the Mac only, never sent; included in a bug report only if the user chooses (owner, 2026-12-07) | Phase 2 player track | §7, §11 | Unit test on the log format; manual check that no network call carries it |
| [ ] | Wide memory test before 1.0: about 50 hard videos (fast motion, grain, long, live, 1080p60) on the owner's M4 plus friends' Macs (M1 or Intel if available) and an external display; limits set from those results plus margin, changes go to the owner (owner, 2026-12-07; run during development) | Phase 5 polish | §1, §12 | Results table in docs/; every gate passes or has an owner decision |
| [ ] | Frame-rate fallback: `Cap` caps fps at 30, but 60 fps uploads only offer 720p/1080p at 60 fps, so today a 60 fps video drops to 480p. When no variant at the chosen height is ≤ 30 fps, keep the 60 fps variant at that height (found 2026-12-07) | Phase 1 (mica-yt::hls) | §7 | Unit test: 60 fps-only master at 1080p keeps the 1080p60 variant; 30 fps master unchanged |
| [ ] | Long-session memory: play a 4-hour video (1080p60, Minecraft stream recording) start to end in 2× seeks plus 30 min continuous; app + decoder footprint must stay flat after the first minute (owner question, 2026-12-07) | Phase 2 player track | §1, §7 | Footprint sampled every 30 s; slope ≈ 0 after minute 1; peak within the 1080p gate |
