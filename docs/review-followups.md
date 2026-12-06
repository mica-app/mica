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
| [ ] | **Owner decision:** `objc2::exception::catch` does not work with `panic = "abort"` (objc2 0.6.5 docs). Pick (a) precondition checks only (what the mux does now) or (b) `panic = "unwind"` in release and wrap throwing calls in `catch` | Before Phase 2 UI tracks | §17 | Decision recorded in §20; if (b), release size re-measured and a test shows a caught `NSRangeException` becomes `Err` |
| [x] | Mux drop guard after `startWriting` (tested 2026-12-06: `failure_after_start_cancels_and_leaves_nothing` injects an append failure; `cancelWriting` runs, no output or temp file remains) | done | §8 | `cargo test -p mica-media` |
| [ ] | Signing keys on an offline hardware token; Sparkle EdDSA rotation dry run | Phase 3 release | §11, §13 | Rotation dry run on a test appcast with two local builds |
| [ ] | `cargo deny check` in CI (config in `deny.toml`; cargo-deny not installed on the dev Mac yet) | Phase 1 foundations (CI) | §11 | CI job green |
| [ ] | Fuzz targets run with `cargo fuzz` (cargo-fuzz not installed yet; the crate builds with `cargo +nightly build --manifest-path fuzz/Cargo.toml`) | Phase 1 foundations (CI) | §11 | Nightly job runs each target 10 min |
