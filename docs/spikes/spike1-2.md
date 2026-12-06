# Spikes 1 and 2 in Rust (2026-12-06, media track)

Harness: `crates/mica-media/examples/spike_player.rs` (objc2 0.6.5, objc2-* 0.3.2, block2 0.6.2, dispatch2 0.3.1), built `--release`. Accessory activation policy, borderless window the size of the main screen (2560 × 1664 Retina panel) one level below the desktop, ignores the mouse, never activated. Real YouTube HLS: `visionos` client master for kJQP7kiw5Fk (1080p24 H.264 + AAC), filtered in Rust (`mica_media::filter_master`) and served through an `AVAssetResourceLoaderDelegate` defined with `define_class!` on `mica-hls://`. Variant playlists and segments stay `https://`; AVPlayer fetched them itself (the §7 "unverified" point is now verified). Link: about 20 Mbps measured with curl to googlevideo.

Measured with `spikes/measure_hls.sh` (now takes `MICA_BIN`): app plus newly spawned `VTDecoderXPCService`, one `footprint` call per pid each second, peak over 60 s of playback. With a simulated Home, sampling starts when playback starts (not while Home is up). "After stop" = app footprint 10 s after `replaceCurrentItem(nil)`, layer removed, player dropped.

Home: 24 real 16:9 thumbnails (`maxresdefault`, 1280 × 720) decoded by ImageIO to 555 px wide (1.5 × a 370 pt card), 16.5 MB of pixels, drawn into IOSurfaces (see findings). Released on entering Watch.

## Results (MB, peak over 60 s)

| Run | App | Decoder | Total | Gate | After stop (app) |
| --- | --- | --- | --- | --- | --- |
| 1080p, 2 s buffer, Home released | 43 | 44 | 87 | 90: pass | 23 |
| 1080p, 2 s, repeat | 43 | 41 | 84 | pass | 23 |
| 1080p, 3 s, Home released | 43 | 41 | 84 | pass | 23 |
| 1080p, 3 s, repeat | 23 | 41 | 64 | invalid: stalled at 3.0 s (see risks) | 21 |
| 1080p, 5 s, Home released | 46 | 44 | 90 | at limit | 25 |
| 1080p, 2 s, no Home | 43 | 43 | 86 | pass | 22 |
| 1080p, 3 s, no Home | 41 | 41 | 82 | pass | 22 |
| 720p, 2 s, Home released | 30 | 21 | 51 | 45: **fail** | 28 |
| 720p, 3 s, Home released | 31 | 22 | 53 | **fail** | 30 |
| Audio only, 5 s | 18 | 0 | 18 | 25: pass | 17 |
| Audio only, 60 s | 20 | 0 | 20 | pass | 17 |
| Idle, Home (maxres at 555 px, IOSurface) | 26 | 0 | 26 | 35: pass | – |
| Idle, Home (mqdefault 320 × 180) | 15 | 0 | 15 | pass | – |
| Idle, empty window | 9 | 0 | 9 | – | – |

Swift baseline (`spikes/hls_check`, same filtered playlists, same hour):

| Run | Swift app | Rust app | Swift total | Rust total |
| --- | --- | --- | --- | --- |
| 1080p, 2 s | 43 | 43 | 88 | 86 |
| 1080p, 3 s | 43 | 41 | 85 | 82 |
| 720p, 3 s | 30 | 31 | 52 | 53 |
| Audio, 5 s | 18 | 18 | 18 | 18 |

**The Rust/objc2 app adds nothing measurable** over the Swift harness (within ±2 MB, run-to-run noise is about the same). An empty Rust window is 9 MB.

Gates: 1080p30 ≤ 90 passes with a 2–3 s buffer (84–87) and is at the limit with 5 s; 720p30 ≤ 45 **fails** (51–53, the decoder alone is 21–22 and the app 30); audio ≤ 25 passes (18–20, no decoder process); idle ≤ 35 passes (26 with full Retina thumbnails). Back-to-idle after stop: app returns to 21–25 MB (1080p), 28–30 (720p), 17 (audio), against 9 MB empty and 26 MB Home idle; within 5 MB of the Home idle figure, but about 12–20 MB above an empty window, and Home would need to be re-decoded on return (+16 MB), so returning to Home after a video would be about 40 MB (**not measured**, estimate).

## Findings

1. **Core Animation doubles thumbnail memory unless images are IOSurfaces.** ImageIO's `CGImage` (and a redraw into a BGRA `CGBitmapContext`) set as `CALayer.contents` costs twice the pixels: footprint shows "CG Raster Data" 16 MB plus "CoreAnimation" 16 MB for 16 MB of thumbnails (idle 43 MB). Drawing each decoded thumbnail into an `IOSurface` (BGRA) and using that as `contents` removes the copy: idle 26 MB. Mode switch: `MICA_THUMB_MODE=raw|bgra|iosurface`.
2. **Releasing Home is not immediate.** After removing the view and dropping the surfaces, the render server keeps its references; footprint shows them as "Owned physical footprint (unmapped)". In 5 of 7 runs all 16 MB were still charged to the app 3 s later (window not composited, so the commit that would release them may never be processed). Marking each surface `IOSurfaceSetPurgeable(kIOSurfacePurgeableEmpty)` before dropping it releases the memory at once (26.7 → 10.2 MB in 3 of 3 runs). With `raw` CGImages the CA copy was freed within 1 s.
3. **Autorelease pool before `app.run()`.** objc2 calls made before `NSApplication::run` (no pool) leaked autoreleased objects and with them the Home view and its images. Setup and the timer body now run inside `autoreleasepool`. The real app must do the same for any work outside the run loop.
4. **Start variant.** AVPlayer starts on the first listed variant; YouTube lists 240p first, and with a 2 s buffer AVPlayer took about 25 s to climb to 1080p. `filter_master` now lists variants by bandwidth, highest first; 1080p from the first status line.
5. **App memory grows during playback regardless of forward buffer** (2, 3 and 5 s all end at 41–46 MB app): 24 MB at 5 s, 32 at 20 s, 39 at 35 s, 41 at 60 s, flattening. Unclear what holds it (likely AVFoundation's played-segment/back buffer or URL cache). Sessions longer than 60 s were **not measured**.
6. The decoder process for 1080p24 is 41–45 MB, 720p 21–22 MB.

## `cargo xtask gate ram` (first run, 3 s buffer)

```
pass  idle: 26 MB (budget 35)
pass  1080p30: 89 MB (budget 90); 10 s after stop 33 MB (FAIL)
FAIL  720p30: 87 MB (budget 45); 10 s after stop 42 MB (FAIL)
pass  audio: 19 MB (budget 25); 10 s after stop 18 MB (pass)
```

The 720p log shows the app at 32 MB peak, so about 55 MB "decoder" was a `VTDecoderXPCService` that appeared during the run but was not ours (another app decoding video on the same Mac). The "new pids" rule cannot tell whose decoder it is; on a Mac in use the gate can fail falsely. The "after stop" failures are real by the §7 rule: the app is back to 24 MB (1080p) and 30 MB (720p), but our decoder process was still alive 10 s after stop (9–10 MB).

## Spike 2: objc2 coverage (all from Rust, no Objective-C shim)

| API | Result |
| --- | --- |
| `AVAssetResourceLoaderDelegate` via `define_class!` | Works; serves the master, AVPlayer fetches https variants itself |
| `AVPictureInPictureController(playerLayer:)` | Works on our `AVPlayerLayer` in a window behind the desktop. `isPictureInPictureSupported` true, `isPictureInPicturePossible` true once ready. Started from an `NSButton` action fired by `performClick` from a timer (not a real user gesture): delegate got did-start, `isPictureInPictureActive` true, `stopPictureInPicture` → did-stop. **macOS did not require a user gesture.** The PiP window does appear on screen (twice for about 3 s during testing) |
| `MPRemoteCommandCenter` play/pause/next with Rust block handlers; `MPNowPlayingInfoCenter` info + `playbackState` | Registration works, info reads back (4 keys, state Playing). **Media-key delivery not tested** (pressing keys would control the user's real media) |
| `AVRoutePickerView` | Created with `new(mtm)`, `player` set, added to the view. `allowsExternalPlayback` true. `AVRouteDetector.multipleRoutesDetected` false (no AirPlay device on this network). Casting a resource-loader item: **not tested** |
| `addBoundaryTimeObserverForTimes:queue:usingBlock:` with an `RcBlock` | Works: fired at 5.00 s, zero-tolerance seek to 9.0 landed (position 10.0 at the next check) |
| `canPlayFastForward` on real YouTube HLS | false (`canPlaySlowForward` true, `canPlayReverse`/`canStepForward` false). `rate = 3.0` was nevertheless accepted: rate read back 3 and position advanced 12 s in 4 s, but the 3 s buffer ran dry (waiting to minimize stalls). So >2× is possible but starves small buffers |
| `MTAudioProcessingTap` + `AVMutableAudioMix` on a local file | Works with Rust `extern "C-unwind"` callbacks (create, init, prepare, process, finalize). Local test tone (48 kHz mono float32): 58 process calls, peak in 0.035, out 0.069 (2× gain). Runs with `volume = 0`. Clips in `clips/` have no audio track, so the test file was generated with ffmpeg (sine tone, AAC) |

Shims needed: **none**. Everything above is plain objc2 / objc2-* 0.3.2. Notes: enable the optional framework features explicitly (`objc2-av-foundation` needs `objc2-core-media`, `block2`, `dispatch2`, `objc2-media-toolbox`, `objc2-quartz-core`; `objc2-media-player` needs `block2`), otherwise methods like `AVPlayer::currentTime` are missing. `AVPictureInPictureController::alloc()` takes no `MainThreadMarker`.

## Risks and open bugs

1. **720p30 gate fails** (51–53 vs 45), the same in Swift; needs an owner decision on the budget.
2. **Playback hang at the first segment with a 3 s buffer.** AVPlayer sometimes stops fetching after the first 3.17 s segment: position 3.0, `timeControlStatus` waiting, reason "minimize stalls", 0.1 s buffered, forever (1 of 22 measurement runs; then about 22 of 25 short runs during the following hour; never seen with 2 s, 4 s or 5 s, though those were run far less). Seeking to the current time does not help; `playImmediatelyAtRate(1.0)` or raising `preferredForwardBufferDuration` recovers. The harness now has a watchdog (3 s without progress while waiting → `playImmediatelyAtRate`), verified to recover; `automaticallyWaitsToMinimizeStalling = false` instead was worse (position stuck at 0, footprint rose to 125 MB). Root cause unknown.
3. 1080p30 passes only with a 2–3 s buffer, which is exactly where risk 2 lives; 5 s is at the 90 MB limit.
4. App memory creeps during playback (finding 5); longer sessions may exceed the gate.
5. Home memory release depends on purging IOSurfaces (finding 2); behaviour in a visible, composited window **not tested** (test windows must stay hidden).
6. Duplicate HLS filtering: `mica-yt::hls::filter` (spike 3) and `mica_media::filter_master` (this spike). Mine adds best-first ordering, an fps cap and an audio-only master; these should move into one place.
7. After stopping, our `VTDecoderXPCService` was still alive 10 s later with 3–10 MB in every run; it exits when the app quits. §7 requires it to exit, so `xtask gate ram` fails the after-stop check.
8. The gate counts any decoder process that appears during a run, including other apps' (one false 87 MB 720p result). Needs a way to attribute decoder processes to our pid, or a quiet machine.

## Reproduce

```
cargo build --release -p mica-media --example spike_player
MICA_THUMBS=<dir of 24 jpgs> MICA_STOP_TAIL=10 MICA_BIN=target/release/examples/spike_player \
  zsh spikes/measure_hls.sh 1080_b3 <master.m3u8> 60 1080 3
MICA_CLIP=<local mp4 with audio> [MICA_PIP=1] target/release/examples/spike_player <master.m3u8> 30 1080 3 spike2
cargo xtask gate ram    # yt-dlp + network; builds, fetches master and thumbnails, runs idle/1080/720/audio
```
