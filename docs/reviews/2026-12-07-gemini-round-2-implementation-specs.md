# Implementation Specs for G-1 through G-14

Concrete, minimal-diff implementation notes for each Round 2 finding.

## G-1: `AVPlayerItem.preferredMaximumResolution` from `AVPlayerLayer` / PiP backing pixels
- **Files:** `crates/mica-media` player module (replacing `spike_player.rs:498`), `docs/technical-plan.md` §7.
- **Change:**
  - Compute `backing_size = layer.bounds().size * window.backingScaleFactor()`.
  - Clamp to the user's selected quality ceiling (default `1920 × 1080`, or `3840 × 2160` if 4K manually picked).
  - Never down-cap if the user explicitly picked a manual quality override (e.g. forced 1080p or 4K in the quality menu).
  - Re-apply `item.setPreferredMaximumResolution(...)` on: (1) `WatchVC` player container resize (debounced ~200 ms), (2) theatre / fullscreen toggle, (3) `pictureInPictureControllerDidStartPictureInPicture:` (cap to PiP layer backing size, e.g. `800 × 450` or actual PiP size), and (4) `pictureInPictureControllerWillStopPictureInPicture:` (restore main `AVPlayerLayer` backing size immediately).

## G-2: Gate `AVRouteDetector` on visible player controls
- **Files:** `crates/mica-media` player module (replacing `spike_player.rs:647-648, 523-552`).
- **Change:**
  - Do not set `det.setRouteDetectionEnabled(true)` at playback start.
  - Enable `setRouteDetectionEnabled(true)` only when the player HUD/controls become visible (mouse hover / keyboard HUD wake) or when the player menu opens.
  - Set `setRouteDetectionEnabled(false)` when controls auto-hide, when `NSWindowDidChangeOcclusionStateNotification` reports occluded, and inside `stop_playback()`.

## G-3: `mica-app/src/ui.rs` thumbnail loader concurrency, generation check, and relief debounce
- **Files:** `crates/mica-app/src/ui.rs:766-835`.
- **Change:**
  - Add `static THUMB_SEM: OnceLock<Arc<tokio::sync::Semaphore>>` with 6 permits (matching Plan §6 `images: 6 concurrent`). Acquire permit *before* calling `yt.yt.get_image(&url)` and hold it until decode finishes.
  - Capture `let gen = self.ivars().generation.get();` in `load_thumb`. Check `gen == self.ivars().generation.get()` before spawning decode (via an `AtomicU64` shared with background tasks so stale downloads skip `spawn_blocking` decode completely!) and again in `on_thumb` before `cache.put(...)`.
  - Remove synchronous `release_free_memory()` from `on_thumb`. Schedule it on a 2 s debounced background task (`tokio::spawn` after 2 s sleep on `spawn_blocking`, or `DispatchQueue::global()`) after a burst settles or on screen change.

## G-4: Coalesced HTTP/2 RSS refresh, paused during playback
- **Files:** `mica-core` RSS scheduler (`docs/technical-plan.md` §6).
- **Change:**
  - Observe active playback state (`is_playing: watch::Receiver<bool>`) and `NSProcessInfo.isLowPowerModeEnabled`. Skip periodic background RSS refreshes while playing video or in Low Power Mode (still allow manual refresh on Subscriptions tab).
  - When running a scheduled refresh of overdue channels, run short micro-batches of 4–6 concurrent conditional GETs (`If-None-Match` / `If-Modified-Since`) over the single HTTP/2 connection to `www.youtube.com` instead of trickling 1 request every 2 s for 10 minutes. Back off immediately on HTTP 429.

## G-5: `feed.rs` thumbnail and avatar URL selection
- **Files:** `crates/mica-yt/src/feed.rs:124-133, 207, 237, 274, 349`.
- **Change:**
  - Add a `card_thumbnail(list: &Value)` helper (or prefer `mqdefault.jpg` 320×180 for 16:9 video IDs; otherwise smallest 16:9 variant ≥ 320 px, never picking 4:3 `sddefault.jpg` or 1280 px `maxresdefault.jpg` for grid/Up next cards).
  - In `channel_renderer` (`feed.rs:274`), replace `best_image(&r["thumbnail"]["thumbnails"])` with `smallest_image(&r["thumbnail"]["thumbnails"])` (≥ 68 px, sufficient for 36 pt avatars at 2× Retina).

## G-6: Bound & trim `mica-yt` caches + lazy DASH format parsing
- **Files:** `crates/mica-yt/src/innertube.rs:448-451`, `crates/mica-yt/src/extractor.rs:176, 205`, `docs/technical-plan.md` §6.
- **Change:**
  - In `extractor.rs:176`, borrow `pr.streaming.as_ref()` (or destructure `pr`) instead of `pr.streaming.clone()`.
  - In `PlayerResponse::parse_with_visitor`, skip calling `lenient::<Format>(&sd.formats)` / `lenient::<Format>(&sd.adaptive_formats)` when `hls_manifest_url.is_some()` and the caller only needs HLS (add a `parse_dash: bool` parameter or separate `player_hls` vs `player_dash` parse).
  - Cap in-memory caches in `mica-core`/`mica-yt`: `Playable` ≤ 10 entries (storing filtered master or URL, not full unfiltered manifest + 80 unused caption tracks), `WatchPage` metadata ≤ 20 entries (do not retain `related: Vec<VideoItem>` in cache), `Search` / `ChannelPage` ≤ 5 entries. Clear `Search`/`ChannelPage`/`WatchPage` caches on Watch entry or macOS memory-pressure notifications.

## G-7: System `libsqlite3.dylib`, split `cache.sqlite`, and `PRAGMA` tuning
- **Files:** `crates/mica-store/Cargo.toml`, `crates/mica-store/src/lib.rs`, `docs/technical-plan.md` §2 & §5.
- **Change:**
  - First verify `FTS5` on macOS 14 (`sqlite3 :memory: "PRAGMA compile_options;" | grep FTS5`). If present, drop `features = ["bundled"]` from `rusqlite` so it links `/usr/lib/libsqlite3.dylib` from the dyld shared cache.
  - Move `http_cache` and `addon_cache` tables out of `mica.sqlite` into `Library/Caches/Mica/cache.sqlite` (excluded from weekly backups and `mica.sqlite.bak-vN`).
  - Set `PRAGMA cache_size = -512;` (512 KiB per connection) and `PRAGMA wal_autocheckpoint = 250;`, and run `PRAGMA shrink_memory;` after bulk imports/migrations.

## G-8: `reqwest::Client` read timeout + HTTP/1.1 connection pool
- **Files:** `crates/mica-yt/src/innertube.rs:668-674`, `mica-core::Http`.
- **Change:**
  - Replace `.timeout(Duration::from_secs(15))` on the shared `reqwest::Client` with `.connect_timeout(Duration::from_secs(10)).read_timeout(Duration::from_secs(15))` (apply a per-request `.timeout(Duration::from_secs(15))` only on small API JSON calls, never on 10 MB download chunks).
  - Raise `.pool_max_idle_per_host(4)` (idle timeout 30 s) so concurrent HTTP/1.1 range chunks to `rr*.googlevideo.com` reuse TLS sessions instead of handshaking per chunk.

## G-9: Off-main cold-start init + eliminate redundant `relayout()`/`reloadData()`
- **Files:** `crates/mica-app/src/main.rs:18-40`, `crates/mica-app/src/ui.rs:359-364, 584-647, 699-703`.
- **Change:**
  - In `did_finish_launching`, render the window immediately from the cached SQLite snapshot (O-11) before touching `crate::yt()`. Initialize `Extractor::new()` inside the first background task so `Security.framework` / `SCDynamicStore` proxy resolution never blocks the main thread.
  - In `build()`, remove the duplicate `self.relayout()` (since `select_nav(0)` already calls it), and don't call `grid.reloadData()` when `items` is empty.
  - In `relayout()`, only update sidebar fonts/sizes when `collapsed` or `nav` changes (not on every `windowDidResize:` pixel), and call `v.layout.invalidateLayout()` without `v.grid.reloadData()`.

## G-10: `.dmg` asset & i18n diet
- **Files:** `docs/technical-plan.md` §4, §10, §13, §18; `mica-app` resources.
- **Change:**
  - Bundle runtime Dock icons at `256×256` PNG (or draw with `CGContext` at launch) instead of `512` + `1024` px PNGs.
  - Subset `InterVariable.ttf` to Latin + Latin-Extended + common punctuation/arrows and clamp `wght` to `400:600` (keeping `opsz 14:32`).
  - Register Atkinson Hyperlegible via `CTFontManagerRegisterFontsForURL` lazily only when selected in Settings.
  - Use macOS native `en.lproj/Localizable.strings` + `Localizable.stringsdict` (supports CLDR plurals natively) via `NSBundle.localizedString` instead of adding `fluent-bundle`.

## G-11: `Mux::join` zero-alloc `Sample` enum, no `meta.clone()`, event-driven writer
- **Files:** `crates/mica-media/src/mux.rs:102, 567, 574, 650, 782-805`.
- **Change:**
  - Replace `type Sample = Box<dyn Deref<Target = CMSampleBuffer>>` with:
    ```rust
    enum Sample {
        Objc(Retained<CMSampleBuffer>),
        Cf(CFRetained<CMSampleBuffer>),
    }
    ```
  - Pass `tmp: &Path` into `join_inner(video, audio, &tmp, meta)` so `meta` (including up to 20,000 `Cue` strings) is never cloned.
  - Wrap 64 `step()` iterations per `autoreleasepool` instead of 1 per sample, and drive input readiness via `requestMediaDataWhenReadyOnQueue` (or a condvar/semaphore signaled by the writer queue) instead of `sleep(100 µs)`.

## G-12: `welcome.html` Reduce Motion loop + timer cleanup
- **Files:** `design/welcome.html:621-622, 662-681, 697` (and native `WelcomeWindowController`).
- **Change:**
  - In `frame(t)`: if `reduce` is true, render once and return without scheduling `requestAnimationFrame(frame)` (re-render only on `resize` or theme/accent change).
  - In `startBtn.onclick` (and when closing/skipping the native welcome window): `clearInterval(Audio.chordT); clearInterval(Audio.arpT);` and stop/deallocate `AVAudioEngine` immediately.

## G-13: Coalesce `progress` SQLite writes + hover-prefetch bucket reserve
- **Files:** `docs/technical-plan.md` §6, §7; `mica-core` rate limiter & `WatchVC`.
- **Change:**
  - Keep playback position in memory; flush to SQLite `progress` every 30–60 s plus on pause, seek, leaving Watch, app resign active, sleep, and terminate.
  - For "instant feel" playback prefetch (`review-followups.md:41`), trigger `Extractor::player` on `mouseDown` (free 80–150 ms head start, 0 wasted requests), or if using hover prefetch, require ≥ 400 ms dwell and a `try_acquire_if_remaining(min_reserve = 2)` check on the `player` token bucket so real clicks never block.

## G-14: Separate `AVPlayer` time observers from `MPRemoteCommandCenter` targets
- **Files:** `crates/mica-media/examples/spike_player.rs:536-538, 619-624, 656` (and Phase 2 `mica-media`).
- **Change:**
  - Register `MPRemoteCommandCenter` targets once at app/player-service startup (or explicitly call `removeTarget:` on teardown).
  - Store `AVPlayer` time observers in a dedicated `time_observers: Vec<Retained<AnyObject>>` so `player.removeTimeObserver` is never called on `MPRemoteCommand` tokens or `AVRoutePickerView`.
