# Mica: brief for an independent reviewer

Written 2026-12-07 by the orchestrator (Claude) for the owner to hand to another AI. The goal is a brutal, independent hunt for **missing features** and **further optimisations** in Mica. Nothing may hinder the work already in progress, and nothing may take away from the premium, luxurious experience the owner wants.

Part 1 is the exact prompt to paste. Part 2 onward is everything the reviewer needs to know. The files in the repository are the full detail. Where this brief and a file disagree, the file wins, and the disagreement is itself a finding.

---

## Part 1: the prompt (paste this whole block)

```text
You are an independent senior reviewer for Mica, a free, native macOS YouTube client written in Rust. Another AI (Claude) has planned and partly built it over two days. Assume it is anchored on its own choices and has missed things. Your job is to find what it missed: features that should exist and optimisations that are still possible. Treat every claim, including every claim in this brief, as unproven until you have checked it against the code, the documents or a measurement.

Read docs/independent-review-brief.md in full first. It contains the owner's requirements, every decision made so far with its reason, the architecture, the measured numbers, known bugs and the ground rules. Then read PRODUCT.md, DESIGN.md, AGENTS.md, docs/technical-plan.md and docs/review-followups.md, and the code under crates/, xtask/, spikes/ and design/.

What to hunt for, in this order of importance:
1. OPTIMISATIONS that keep or improve the experience. Memory first (the product's core promise), then startup time, responsiveness, battery and energy, CPU when idle, network use, disk use and app size. For each one, find the real cause in the code or the plan, not a generic tip.
2. FEATURES a demanding YouTube user would miss, or that would make Mica feel more premium. That includes things YouTube Premium, YouTube's own apps, FreeTube, NewPipe, Grayjay, Yattee, Invidious, Piped, SponsorBlock, DeArrow, Enhancer for YouTube, Unhook and similar tools offer. It also includes things nobody offers yet that a native Mac app could.
3. EXPERIENCE RISKS: places where the plan or code would make Mica feel cheap, slow, janky, confusing or broken. Examples: stutter, layout jumps, missing feedback, dead ends, error states, first-run friction, accessibility gaps.
4. WRONG FACTS: claims in the documents that are false, outdated or contradict each other or the code. Examples: YouTube behaviour, Apple API limits, measured numbers, licences.

Hard constraints on what you recommend:
- Never trade away the premium, luxurious feel for memory. If an optimisation costs any visible quality, smoothness or convenience, it must be opt-in or rejected. Say which.
- Respect the owner's decisions in Part 4 of the brief. You may challenge one, but only with new evidence. Label it "CHALLENGE TO DECISION" and give the evidence; never quietly design around it.
- Never propose things already rejected in Part 4: a web version, a browser extension, a hosted server, an Apple Developer account, Chromecast, CodeRabbit, yt-dlp inside the app.
- No telemetry, no accounts in 1.0, nothing that sends user data off the Mac unless it is opt-in and explained.
- Colour and type rules from DESIGN.md are binding.

You may test, and you should where it settles a question, but only under the ground rules in Part 3 of the brief. Never write to the owner's working folder or its branches. Work in your own clone. Use light builds. Test windows must never appear or take focus. Keep the Mac at 20 GB free or more. Clean up after yourself. Measurements beat estimates; if you can only estimate, say so and say how you would measure.

Output: one Markdown report, docs/reviews/2026-12-DD-<your name>.md inside YOUR clone, also printed in full as your final answer. Structure:
1. Summary: the 10 most valuable findings, one line each, ranked by value to the owner.
2. Optimisations: a table with ID, what, where (file:line or plan section), cause, expected saving (measured or estimated, labelled), experience impact (none / opt-in / risk), effort (S/M/L), how to verify.
3. Features: a table with ID, feature, who it serves (heavy watchers, background listeners, learners, privacy-minded people), why it matters, memory or energy cost, effort, 1.0 or later, conflicts with any decision.
4. Experience risks: a table with ID, risk, where, user impact, fix.
5. Wrong or stale facts: a table with ID, the claim, where, the evidence that it's wrong, the correction.
6. Challenges to decisions, if any, with evidence.
7. What you measured: commands, machine, results, and anything you could not test.
8. What you checked and found already handled, so nobody re-checks it.

Be specific and concrete. No generic advice ("use caching", "profile the app"). Every finding needs a location and a reason. Rank brutally: a few findings that change the product are worth more than fifty small ones. Write in plain English, short sentences, sentence case, and use the same term for the same thing throughout.
```

---

## Part 2: who the owner is and what they asked for

The owner is a builder who also made **Onyx**, a native macOS web browser, which sets their quality bar. They are a visual learner: they react best to prototypes and screenshots, not walls of text.

What they asked for, in their own framing:

- A native Mac YouTube client written in Rust with **RAM that is "genuinely negligible"**.
- All the features of YouTube, similar but not identical (no copyright or trademark problems). It follows **YouTube's layout conventions** because users know them; they rejected an invented layout as "horrendous".
- **YouTube Premium features for free:** no ads, background play, downloads, picture in picture. Plus the **add-ons people normally install separately**: SponsorBlock, Return YouTube Dislike, DeArrow and others.
- **Maximum customisation**, so anyone in the world can shape it for any purpose. **Easy accessibility and navigation.** An **immersive experience people love**, with "insane quality-of-life features the user didn't even know they needed".
- Clean, professional and easy to navigate.
- A **premium, luxurious feel**. On 2026-12-07 they insisted on a 60 fps smooth feel at high resolutions and asked for upscaling and frame interpolation as opt-in toggles.
- **"No compromise"** on critical issues: every limitation found is an open bug.
- Optimisation pushed as far as it can go without losing experience. Any mix of opt-in features may use up to **500 MB**; the default experience keeps the tight limits in Part 6.

---

## Part 3: ground rules for the reviewer (so nothing hinders ongoing work)

1. **Don't touch the working folder.** Read `~/Personal/lowram-video` but never write to it, never run `cargo` in it (that writes `target/`), never switch its branch, never commit, never push. To build or test, clone first:
   `git clone ~/Personal/lowram-video ~/Personal/mica-review && cd ~/Personal/mica-review`
   Look at the paused branches in your clone (`git checkout worktree-agent-…`). Never touch `.claude/worktrees/` in the original: those are paused helpers' folders, and one has uncommitted work.
2. **Light builds only.** Use `cargo build -j 4`, because the owner uses the Mac while you work. No fuzzing runs and no long loops without asking.
3. **Test windows never appear or take focus.** Use `NSApplicationActivationPolicyAccessory`, put windows offscreen or behind the desktop, never activate, and launch with `open -g -j`. The spike binaries already behave this way; keep it.
4. **Disk:** keep at least 20 GB free (`df -h /` before anything over 500 MB). Test videos and large outputs go to Google Drive at `~/Library/CloudStorage/GoogleDrive-*/My Drive/Claude/Mica/` (`test-media/`, `measurements/`, `screenshots/`), or get deleted. Delete your clone's `target/` when you're done. Never put repos, build caches or secrets in Drive.
5. **Private files:** `spikes/*.m3u8` and anything under `.claude/` in the working folder contain the owner's IP address, signed stream links or session data. They're not in git, so your clone won't have them. Don't open, copy or quote them.
6. **Network:** only YouTube's hosts, the add-on hosts in plan §11 and documentation sites. Never commit or log stream URLs, IP addresses or visitor ids; they are personal and expire. Fixtures must be scrubbed (`fixtures/yt/scrub.py` on the `worktree-agent-aaeb422208e747ad9` branch).
7. **No commits with AI credit** if you commit in your clone: no `Co-Authored-By`, no "Generated with" lines. Don't use CodeRabbit.
8. **Don't kill processes you didn't start.** Other sessions (Onyx) may be running heavy jobs. If the load average is high, say your timing measurements are unreliable rather than trusting them.
9. **Ask before** anything that opens windows the owner would see, installs software, or takes more than 10 minutes of heavy CPU.

---

## Part 4: decisions already made (don't re-propose rejected options)

All are recorded in `docs/technical-plan.md` §20 with dates. Short form:

**Platform and distribution**
- Native macOS app only for 1.0 (Apple Silicon, macOS 14+). A Windows app comes after Mac 1.0.
- **Rejected 2026-12-07:**
  - A web version: it needed a local helper or a hosted server.
  - A browser extension: it loses low memory, full downloads, AirPlay and the native feel.
  - A hosted Invidious-style server: bandwidth costs about 2 GB/h per 1080p viewer, YouTube blocks data-centre addresses, and it carries legal risk.
- Free, GPL-3.0, public on GitHub at https://github.com/mica-app/mica since 2026-12-07.
- **No Apple Developer account, ever.** One permanent self-signed certificate (30 years). The first open needs System Settings → Privacy & Security → Open Anyway, explained on the download page and in the `.dmg`. Sparkle 2 handles updates. No Homebrew cask.
- A static download site on GitHub Pages, built near 1.0.

**Product**
- Layout follows YouTube's conventions: top search, YouTube-order sidebar, 3×3 grid then a Shorts row, Watch page with Up next. Identity comes from Mica's own name, logo, icons and colours: no red, no YouTube marks.
- Default theme Cinema (blue-black `#111417`, screen white `#E9ECEE`, amber `#E8A33D`). Six palettes: Cinema, Paper and Classic, each in light and dark. Default app icon: "Reel-less".
- No Google sign-in in 1.0. Comments are read-only (real YouTube comments). Likes, posting, YouTube's personalised recommendations and age-restricted videos wait for 1.1's optional account.
- Settings is a separate window like System Settings: 8 panes, search across all settings, 900 × 660.
- **Cut from 1.0:** mini player, saved setups, automatic PiP (no macOS API exists for it), and the yt-dlp fallback (the sandbox can't run downloaded executables). Chromecast: no.
- Volume boost works on downloaded files only, because Apple doesn't support an audio mix on HLS.
- Speed is 0.25–2× guaranteed, up to 4× only when `canPlayFastForward` is true.
- **Default playback quality is 1080p at the video's own frame rate** (60 fps uploads stay 60). YouTube has no 30 fps version of a 60 fps upload at 720p or above, so a 30 fps cap would drop those videos to 480p.
- 1440p and 4K are a quality-menu choice on large displays, likely AV1 only on M3 and later.
- "Sharpen lower-resolution videos" (upscaling) and "Smooth motion" (frame interpolation) are **opt-in toggles in 1.0** with memory and battery warnings. They must be built to run entirely on the graphics chip.
- First run: an interactive cinematic setup walkthrough (`design/welcome.html`). The owner rejected a passive film as "the worst intro I've seen". It must run at 60 fps on Retina, which already needed fixes: no live blurs on moving layers.
- Accessibility: WCAG 2.2 AA at 1.0, but the owner chose to do the VoiceOver and keyboard work in Phase 5 rather than per screen.
- Made-for-kids videos: currently fail on both routes. The owner chose not to prioritise a fix for 1.0, so they stay a tracked open bug with a clear block screen.

**Process**
- Claude orchestrates and builds. Antigravity is only a read-only design reviewer.
- The orchestrator reviews every change itself; no CodeRabbit.
- Helpers work in their own worktrees and branches; at most 3 helpers; Sonnet for bulk work, Opus for design-heavy work, never Fable.

---

## Part 5: architecture in one page

Full detail is in `docs/technical-plan.md` §2–§13.

- **Crates:**
  - `mica-core`: runtime, HTTP, settings, commands, add-ons, download queue. Mostly not written yet.
  - `mica-yt`: Mica's own YouTube (Innertube) client, the HLS filter and errors. It exists and is tested.
  - `mica-store`: SQLite. Not written yet.
  - `mica-media`: AVFoundation, AVKit and MediaPlayer glue, plus the MP4 muxer. The muxer exists; the player is a spike on a branch.
  - `mica-app`: the AppKit UI. A shell exists on a paused branch.
  - `xtask`: build and gate commands.
  - A `fuzz/` crate exists outside the workspace.
- **UI:** AppKit through the `objc2` 0.6 / `objc2-*` 0.3 crates. No SwiftUI, no web views. One window with a split view, a sidebar and a router that keeps only the current screen and the one behind it alive. Grids use `NSCollectionView`. The theme comes from `design/tokens.json`, generated from `DESIGN.md`.
- **Playback:**
  - The `visionos` Innertube client returns an HLS master. `mica_yt::hls::filter` keeps H.264 (avc1) and AAC, applies a resolution cap (and an optional frame-rate cap), and drops unsafe tags and URIs. It's served to `AVPlayer` through an `AVAssetResourceLoader` on a custom scheme (`mica-hls://`).
  - `AVPlayerLayer` sits on a plain layer-backed view. The forward buffer is 2 s, growing by 1 s per stall up to 5 s. Audio only uses an audio-only master, so no decoder process starts.
  - The `android_vr` client returns DASH only; turning that into HLS is still a stub.
- **Threads:** the main thread for AppKit and AVFoundation; one tokio runtime (2 workers, 2 blocking threads, 256 KiB stacks); one SQLite writer thread. macOS's `VTDecoderXPCService` process does the hardware video decoding and counts toward the memory limits.
- **Network:** `reqwest` with native-tls (Security.framework), HTTP/2, gzip. An https-only host allowlist (`innertube::host_allowed`, `media_url_allowed`), checked again after redirects. Body caps counted after decompression (JSON 2 MB, playlists 1 MB). Release profile: `opt-level = "z"`, fat LTO, `panic = "unwind"` (Objective-C exceptions are caught through `objc2`'s `exception` feature), stripped.
- **Images:** ImageIO decode at about 1.5× point size, `mqdefault` thumbnails, an LRU starting at 8 MB (12 MB cap), emptied on entering Watch, `malloc_zone_pressure_relief` after decode bursts.
- **Downloads:** DASH parts fetched in ranged 10 MB chunks, size-verified, then joined by an `AVAssetReader` → `AVAssetWriter` passthrough in a planned XPC helper. Title, artist, artwork, chapters (tx3g plus a chapter list), tx3g subtitles plus a sidecar `.srt`. AV1 4K muxes and plays on M4; VP9 4K does not play.
- **Add-ons:** SponsorBlock (hash-prefix API, on by default), Return YouTube Dislike and DeArrow (opt-in in the plan; see the stale facts in Part 9), transcripts.
- **Privacy:** no telemetry, a local error log only, no account.

---

## Part 6: memory limits and how they are measured

| Situation | Limit (release gate) | Measured so far (Apple M4, macOS 27.3) |
|---|---|---|
| Idle: Home with the first screen of thumbnails, 60 s after launch, 1440 × 900 | ≤ 40 MB | 15 MB (mqdefault), 26 MB (maxres), 9 MB empty window (spike); the real AppKit shell: **41 MB** (over) |
| Playing 1080p, the video's own frame rate | ≤ 100 MB | 1080p30 HLS: 82–90 MB (2–5 s buffer); 1080p60 from real YouTube: **not measured yet** |
| Playing 720p30 | ≤ 65 MB | 51–53 MB |
| Audio only | ≤ 30 MB | 18–20 MB |
| Any mix of opt-in features (4K, upscaling, interpolation, downloads) | < 500 MB | not built |
| Cold start to the first Home frame | < 0.5 s | not measured |
| `.dmg` size | ≤ 15 MB | not built; the probe binary is 1.47 MB |

How the playing numbers split: at 1080p about 41–45 MB is the decoder process and 21–46 MB is the app.

**Method (important):**
- Measure the app process plus every `VTDecoderXPCService` process that **starts during the run**, with one `footprint` call per pid, sampled every 0.25 s, taking the peak.
- A single `footprint` call with several pids reports a wrong total. Decoder processes from other apps or earlier runs linger, so exclude every pid that existed before the run.
- Script: `spikes/measure_hls.sh`. Results so far: `docs/spikes/spike1-quick.md`, plus the spike 1+2 report on branch `worktree-agent-a473e2583a216d6c5` (`docs/spikes/`).
- Planning-day baseline with local H.264 files: 1080p60 87 MB (17 app + 70 decoder), 720p60 52, 720p30 41, 480p30 30. mpv with hardware decode was about 410 MB. A Chrome YouTube tab was put at roughly 500 MB–1 GB, which was **not measured with this method**.

**Open memory bugs, being fixed on paused branches:**
- Playback can freeze at about 3 s (a watchdog was added; the root cause is unknown).
- The decoder process doesn't exit after stopping.
- App memory grows from 24 to 41 MB during 60 s of playback, so a 4-hour video is a planned test.
- The memory gate can count another app's decoder as Mica's.

---

## Part 7: what exists right now

- **main** (public at https://github.com/mica-app/mica):
  - `mica-yt` (Innertube client, visitor data, search, player routes, the HLS filter with the safe-tag allowlist, the host allowlist, typed errors).
  - `mica-media` (the MP4 muxer, the Objective-C exception test).
  - The workspace, `xtask` skeleton, `fuzz/` crate, `deny.toml`, docs and design.
  - 54+ tests pass; clippy is clean.
- **Branch `worktree-agent-a473e2583a216d6c5`** (on GitHub as `wip/player-spike`): the spike 1+2 Rust player with objc2 (HLS through a resource loader, the Home release experiment, a memory gate harness in `xtask`). It also has uncommitted work-in-progress in that helper's folder. It needs rebasing onto main and still has its own duplicate HLS filter.
- **Branch `worktree-agent-a83ea982903951b31`** (on GitHub as `wip/app-shell`, paused): the real AppKit shell. Cinema-dark window, top bar, sidebar with a 72 pt rail, chips, a 3-column grid of live search results, thumbnails through ImageIO into an 8 MB LRU. Idle is 41 MB (its logo SVG was pulling in CoreImage and Metal, about 11 MB, so it now uses a PNG). It uses the system font, not Inter yet.
- **Branch `worktree-agent-aaeb422208e747ad9`** (on GitHub as `wip/youtube-feeds`, paused): `mica-yt` feed parsing (browse, next, search, comments with replies and sorting, channel, chapters from descriptions, Shorts, YouTube's newer card format), with scrubbed fixtures. One chapters test fix hasn't been re-run, and the fixture tests have never run.
- **Design:**
  - `design/mica.html`: a clickable prototype of every screen, with about 72 features working.
  - 54 screenshots in `design/screens/`.
  - Icons in `design/icons/`.
  - `design/welcome.html`: the interactive intro, 10 scenes, a WebGL background, generated Web Audio music, measured at 60 fps on Retina at 2×.
- **Backup:** a `git bundle --all` in Google Drive (`My Drive/Claude/Mica/backups/`).

---

## Part 8: YouTube facts learned (checked live, 2026-12-06 and 07)

- The `web_safari` client returns no formats any more. HLS masters come from the `visionos` client (as yt-dlp 2026.11.23 also found), and 18 of 18 canary videos play.
- `android_vr` gives player data but DASH only. `tv`, `tv_samsung` and `web_safari` are rejected without authentication. Search uses the `WEB` client.
- **visitorData is mandatory** (about 440 bytes). It's learned from the first response and should be persisted.
- No signature or `n` deobfuscation is needed on the current routes, so QuickJS is dropped from 1.0.
- **Logged-out Home is empty** on WEB and TV ("Try searching to get started"), and `FEtrending` returns HTTP 400. The plan is: Home = latest from local subscriptions (fetched with RSS first), otherwise the topic channels: Music `UC-9-kyTW8ZkZNDHQJ6FgpwQ`, Gaming `UCOpNcN46UbXVtpKMrmU4Abg`, News `UCYfdidRxbB8Qhf0Nx7ioOYw`, Sports `UCEgdi0XIXXZ-qJOFPf4JSKw`, Learning `UCtFRv9O2AHqOZjjynzrv-xg`.
- **Comments only load with the same visitor id that fetched the watch page.**
- Made-for-kids videos fail on both routes.
- 60 fps uploads offer 60 fps only at 720p and 1080p; 480p and below are 30 fps.
- The HLS master contains VP9 and AV1 variants too (the filter keeps avc1 only). `canPlayFastForward` is false on YouTube HLS, but 3× was accepted in a test.
- **What works from Rust with no Objective-C shim:** PiP, Now Playing and media keys, the AirPlay route picker, boundary observers, and an audio tap on local files.

---

## Part 9: known stale or conflicting spots (findings already known; don't spend time on these)

- **The prototype and `DESIGN.md` still show the cut items:** the mini player, saved setups, auto-PiP, the yt-dlp row, a boost slider on streams, and Settings as an in-window screen. Plan §20 notes they need updating.
- **Dislike counts default:** the plan (§10) says Return YouTube Dislike is opt-in (off), but the intro's "Two last things" scene shows dislike counts switched on. One of them must change.
- **`PRODUCT.md` "Accessibility & Inclusion"** says WCAG 2.2 AA at 1.0, while the owner deferred the per-screen work to Phase 5. Not a contradiction, but a schedule risk.
- **The plan's Phase 1 spike text** still describes `web_safari` in places; marked as superseded where found.

---

## Part 10: already planned optimisations and features (so you don't re-propose them as new)

Tracked with acceptance checks in `docs/review-followups.md`.

**Optimisations**
- Hidden-window audio only: when the window is fully covered and not in PiP, switch to the audio rendition (about 85 → 20 MB).
- Quiet adapting when over budget or under macOS memory pressure.
- A local memory log (never sent).
- Buffer 2 → 5 s on stalls only.
- `preferredPeakBitRate` = the highest kept bandwidth.
- `preferredMaximumResolution` = the window's pixel size.
- An image LRU of 8 → 12 MB, emptied on Watch, 1.5× decode, `mqdefault`.
- `malloc_zone_pressure_relief`.
- The router keeps only 2 screens alive.
- The Settings window is freed on close.
- The mux runs in an XPC helper.
- Low Power Mode behaviour and 0 % CPU when idle.
- Home < 0.5 s and hover prefetch.
- Disk cache caps.
- An optimisation pass with targets of idle ≤ 30 MB and the app's share of 1080p −10 MB.
- A wide memory test (about 50 hard videos, several Macs) and a 4-hour session test.

**Features beyond the prototype's ~72**
- 1440p and 4K playback; upscaling and smooth-motion toggles.
- Live streams with read-only live chat; new-upload notifications.
- A sleep timer; per-channel speed and quality; word filters; viewing stats and limits.
- Takeout watch-history import; transcript search; on-device caption translation (Apple's Translation framework).
- Shortcuts app actions and Spotlight; Handoff to iPhone.
- An intro scene showing off Sharpen and Smooth motion.

**The prototype's set** (see `design/mica.html#features`)
- **Watching:** the player menu, side-panel tabs, the chapters panel, scrub preview, A–B loop (1.1), the queue, Continue watching, hover "+" Watch later with total time, copy link at time, "all caught up".
- **Browsing and library:** hide channel, not interested, hide watched, the ⌘K command bar, rebindable shortcuts, focus mode, the Shorts player.
- **Settings and add-ons:** customise (theme, accent, icon, density, videos per row, sidebar editor), smart quality on battery, original audio and track pickers.
- **Pages:** Downloads, History, Playlists, Watch later, Channel, Search with filters, Trending/Explore.
- **Reliability:** the reliability layer (block screens, retry, "try another way").

---

## Part 11: what a great finding looks like

> **O-3. Idle memory: AppKit allocations never returned after the first grid layout.** Where: `crates/mica-app/src/ui.rs` (branch `worktree-agent-a83ea982903951b31`), the grid built with N eager cells. Cause: … Expected saving: 6–9 MB idle (measured with `footprint` before and after on an M4, method in Part 6). Experience impact: none. Effort: S. Verify: idle gate at 60 s, 5 runs, median.

A finding without a location, a cause and a way to verify it is not useful. Ten such findings are worth less than one real one.
