# Mica: technical plan

Engineering blueprint for Mica 1.0, a free GPL-3.0 native macOS YouTube client. Written 2026-12-06 from `PRODUCT.md`, `DESIGN.md`, the RAM measurements in this folder (`lowplay.swift`, `measure.sh`, `results.txt`) and the product plan. Where this file and `DESIGN.md` disagree on anything visual, `DESIGN.md` wins. Facts marked **(unverified)** were not confirmed against a source or a test on this date and are the first thing a spike should check.

## Review changes (2026-12-06)

An independent review found errors in the first draft. The owner then settled every open decision the same day. This version reflects both.

**Corrections**

- **Volume boost:** Apple says an audio mix "is not supported for use with media served using HTTP Live Streaming". Boost therefore works on downloaded and offline files only (§7).
- **Picture in Picture:** the automatic-from-inline PiP API does not exist on macOS (§7).
- **Speed:** 0.25–2× is guaranteed. Up to 4× works only when `canPlayFastForward` is true (§7).
- **Extraction:** rustypipe's last real code change was 2025-06-18; the 2026-08-03 commit only changed a licence id. Mica owns its Innertube client from day one, forking rustypipe where useful, as a named track (§6, §14, §16).
- **RAM arithmetic:** the decoder alone took 70 MB at 1080p60, which leaves about 20 MB for the app. Spike 1 now measures a full-screen Retina window with Home in the back stack, and entering Watch evicts the image cache and releases back-stack controllers (§1, §9, §14).
- **Thumbnails:** no 16-bit decode. The plan uses 16:9 sources and decodes at about 1.5× display size, measured in spike 1 (§9).
- **Memory meter:** it shows Mica's own footprint only, and its copy says so (§9).
- **yt-dlp fallback:** cut. A sandboxed app likely cannot run a downloaded executable. Route 3 (`tv`/`web_embedded`) moves to 1.x. 1.0 ships routes 1 and 2 (§6).
- **Sparkle signing:** never use `codesign --deep`; re-sign the XPC services, Autoupdate and Updater.app individually (§13).
- **Fuzzing:** cut to 4 targets (§11).
- **New sections:** crash handling (§17), localisation (§18), legal (§19), owner decisions (§20). The plan also adds welcome-film tests (§12), data migration and container continuity (§5), and more detail on accessibility for custom views (§4).

**Owner decisions (2026-12-06)**, recorded in §20:

1. Default quality is **1080p at the video's own frame rate** (owner, 2026-12-07, replacing 1080p30): 60 fps uploads play at 1080p60, others at 24–30 fps. The 100 MB playing gate applies to both. YouTube has no 30 fps 720p+ variant of a 60 fps upload, so a 30 fps cap would drop those videos to 480p.
2. **No Apple Developer account, ever.** Mica uses one permanent self-signed certificate for the life of the app, and there is no path to switch to a Developer ID later. The download page explains the first-open approval (§13).
3. **Welcome film stays in 1.0.** Its memory is transient and released afterwards, and it is tested (§12).
4. **Cut from 1.0:** mini player, saved setups, and automatic PiP. The manual PiP button stays.
5. **Volume boost** works on downloaded and offline files only, and is hidden for streams.
6. **Speed:** 0.25–2× guaranteed, up to 4× only when `canPlayFastForward` is true.
7. **Kept as planned:** accent icon variants and DeArrow. 4K download muxing is kept as **best effort**.
8. **Commits and PRs carry no Claude credit:** no `Co-Authored-By` lines and no "Generated with Claude" lines (§16).
9. **Idle gate:** Home open with the first screen of thumbnails loaded, 60 s after launch, no video loaded, window 1440 × 900 (§1).
10. **Settings is a separate window**, like System Settings: 8 panes with coloured icon tiles, a search field that filters every setting, 900 × 660 by default with the size remembered, opened with ⌘, (§4).
11. **Code review findings (Rust, security, performance) on code not written yet** are hard requirements in the sections below, each with an acceptance check, and are tracked in `docs/review-followups.md`.

---

## 1. Goals and gates

Mica 1.0 ships on **2027-01-19** for Apple Silicon Macs on macOS 14 or later, with no account. Every gate below is checked automatically and blocks a release.

| Gate | Budget | How it is measured |
| --- | --- | --- |
| RAM idle | about 50 MB (raised to 50 by the owner on the evening of 2026-12-09 after the Shorts shelf and themes measured 46–48 MB; raised from 40 to 45 earlier that day, after sharp thumbnails and the customization features; was 35 before 2026-12-06) | Home open with the first screen of thumbnails loaded, 60 s after launch, no video loaded (never opened since launch), window 1440 × 900 on a Retina display |
| RAM playing 1080p, video's own frame rate (default quality; for 24–30 fps videos) | ≤ 130 MB (raised from 100 by the owner 2026-12-09: measured 123–132 MB; was 90 before 2026-12-06) | App plus its newly spawned `VTDecoderXPCService`, peak over 60 s of real YouTube HLS, full-screen Retina window with Home in the back stack |
| RAM playing 1080p60 | ≤ 180 MB (raised from 140 by the owner 2026-12-09: measured 163–175 MB; was 100 before 2026-12-07). Measured by the round 1 review: 118–138 MB in a bare player, of which the system decoder is 69–78 MB. Target lower after the optimisation items; revisit with AV1 numbers | Same method, app + decoder sampled at the same instant every 0.25 s |
| Decoder health after stop | `VTDecoderXPCService` footprint ≤ 12 MB ten seconds after playback stops (launchd keeps the process; it need not exit) | `footprint` per decoder pid |
| RAM playing 720p30 | ≤ 85 MB (raised from 65 by the owner 2026-12-09; was 45 before 2026-12-06) | Same method |
| RAM audio only | ≤ 40 MB (raised from 30 by the owner 2026-12-09; was 25 before 2026-12-06) | Same method (no decoder process should spawn) |
| RAM after leaving Watch | ≤ 55 MB within 10 s (owner 2026-12-09) | `footprint` 10 s after leaving Watch |
| No climb while playing | At 10 min, within 10 MB of the 60 s reading (owner 2026-12-09) | Same method, one 10-minute video |
| Download size | `.dmg` ≤ 15 MB | Bytes of the signed `.dmg` |
| Cold start | < 0.5 s | Process start to first committed frame of Home with a warm database |
| Contrast | ≥ 4.5 : 1 | `ink` and `mute` on `bg` and `soft`, all six palettes, from `design/tokens.json` |
| Code health | 0 warnings | `cargo fmt --check`, `clippy -D warnings`, tests, `cargo deny`, `cargo audit` |

Baseline from 2026-12-06 (Apple M4, local H.264 files, `measure.sh`): AVPlayer used 87 MB at 1080p60 (17 MB app + 70 MB decoder), 52 MB at 720p60, 41 MB at 720p30, 30 MB at 480p30. These numbers are optimistic for the real app:

- `lowplay` was a bare 480 × 270 window, with no UI, no back stack and no thumbnails.
- A local file has no network buffer.

At 1080p60 the decoder alone is 70 MB, which leaves about **20 MB** for the whole app. The app's own share has to cover its baseline, a 6–11 MB HLS buffer, the Watch page UI and whatever Home left behind. That only fits if entering Watch evicts the image cache and releases back-stack controllers (§9), and even then it is unproven.

**Superseded 2026-12-07** (default is now the video's own frame rate; see §20). Original text: **Decided (owner, 2026-12-06):** the default quality is **1080p30** (HLS itag 270 or similar, **unverified** in the master), and the ≤ 100 MB playing gate applies to it. 1080p60 stays selectable in the quality menu, and the harness measures and reports it, but no gate applies. The 720p30 and audio-only gates are unchanged. Spike 1 still has to show that 1080p30 fits, because the 2026-12-06 run did not measure 1080p30.

---

## 2. Workspace and crate layout

Six crates. Every crate except `mica-app` and `mica-media` builds and tests without AppKit.

```
mica/
  Cargo.toml            workspace, shared deps, [profile.release] lto="fat", codegen-units=1, opt-level="z", panic="unwind", strip=true
  design/tokens.json    generated from DESIGN.md in Phase 1, the single source for colours, type and space
  crates/
    mica-core/          runtime, HTTP, rate limits, commands, settings, add-ons, downloads queue
    mica-yt/            own Innertube client, extraction trait, rules, HLS rewrite, deobfuscation
    mica-store/         SQLite schema, migrations, queries, export and import
    mica-media/         AVFoundation, AVKit, MediaPlayer glue (player, PiP, Now Playing, muxing)
    mica-app/           the binary: AppKit UI, view controllers, theming, menus, ⌘K
  xtask/                bundle, sign, dmg, appcast, gates (ram, size, start, contrast)
  fixtures/             recorded YouTube and add-on responses, import samples
  fuzz/                 cargo-fuzz targets
```

| Crate | Job | Public interface (sketch) | Main dependencies |
| --- | --- | --- | --- |
| `mica-core` | Owns the tokio runtime, the one `reqwest` client, token buckets, the command registry, typed settings, SponsorBlock / RYD / DeArrow / RSS clients, the download queue | `Core::start(paths) -> Core`; `core.spawn(fut)`; `Http::get(req, Bucket)`; `CommandId`, `Command { id, title, default_keys, menu, available: fn(&UiState) -> bool }`; `Settings::get::<T>() / set()`; `Addons::segments(video) / votes(video) / branding(video)`; `Downloads::enqueue(item) / pause / resume / events()` | tokio (rt-multi-thread, time, sync, fs), reqwest (native-tls, http2, gzip, brotli, stream; see §3 "TLS backend"), serde, serde_json, quick-xml, sha2, ed25519-dalek, thiserror, tracing |
| `mica-yt` | Everything that talks to YouTube, through Mica's own Innertube client (modules forked from rustypipe where useful, GPL-3.0 to GPL-3.0) | `trait Extractor` (below); `innertube::Client`; `Rules::load(signed_bytes)`; `hls::filter(master, Cap) -> Filtered`; `hls::synthesize(dash_formats) -> String`; `deobf` (player JS); `YtError` taxonomy | rquickjs (current 0.15, MIT), regex, mica-core; no rustypipe crate dependency |
| `mica-store` | One SQLite file in the app container | `Store::open(path)`; `Store::writer()` actor; typed queries per table; `export_v1(&mut Write)`, `import(reader, Format)` | rusqlite (bundled), serde |
| `mica-media` | Everything that touches AVFoundation, AVKit, MediaPlayer, ImageIO, VideoToolbox | `Player::new(view) / load(PlayItem) / set_cap(Cap) / boundary(times, cb) / release()`; `Pip`; `NowPlaying::update(meta)`; `Mux::join(video, audio, Meta) -> Result<Path>`; `Thumb::decode(bytes, px) -> CGImage` | objc2, objc2-foundation, objc2-av-foundation, objc2-av-kit, objc2-media-player, objc2-core-media, objc2-image-io, objc2-quartz-core, block2, dispatch2 |
| `mica-app` | Window, screens, theming, menus, accessibility | `main()` only; internally `AppDelegate`, `Router`, one view controller per screen | objc2-app-kit, mica-media, mica-core, mica-store, mica-yt |
| `xtask` | Developer and CI commands | `cargo xtask bundle / dmg / sign / appcast / gate ram|size|start|contrast` | std, serde_json |

Why not more crates: the add-on clients, settings and command registry are each a few hundred lines and share the HTTP client and runtime, so they live as modules in `mica-core`. Why `mica-media` is separate from `mica-app`: the Phase 1 playback spike can be tested headless and swapped without touching UI code.

```rust
// mica-yt
#[async_trait]   // or native async fn in trait (Rust ≥ 1.75)
pub trait Extractor: Send + Sync {
    async fn player(&self, id: &VideoId, want: Want) -> Result<Playable, YtError>; // HLS master or synthesized HLS, captions, chapters, expiry
    async fn video(&self, id: &VideoId) -> Result<VideoPage, YtError>;            // details, description, Up next
    async fn comments(&self, id: &VideoId, sort: Sort, page: Option<Cursor>) -> Result<Page<Comment>, YtError>;
    async fn transcript(&self, id: &VideoId, lang: &str) -> Result<Vec<Cue>, YtError>;
    async fn search(&self, q: &str, f: Filters, page: Option<Cursor>) -> Result<Page<Item>, YtError>;
    async fn suggest(&self, q: &str) -> Result<Vec<String>, YtError>;
    async fn channel(&self, id: &ChannelId, tab: ChannelTab, page: Option<Cursor>) -> Result<ChannelPage, YtError>;
    async fn playlist(&self, id: &PlaylistId, page: Option<Cursor>) -> Result<Page<Item>, YtError>;
    async fn trending(&self, cat: Explore) -> Result<Vec<Item>, YtError>;
    async fn download_formats(&self, id: &VideoId) -> Result<Vec<Format>, YtError>; // DASH, for downloads
}
pub struct Chain { links: Vec<Box<dyn Extractor>> } // implements Extractor: tries links in order per §6
```

---

## 3. Process and threading model

| Thread or process | What runs there | Notes |
| --- | --- | --- |
| Main thread | `NSApplication` run loop, every AppKit and AVKit call, `AVPlayer` control, Core Animation | Never blocks; no `block_on` anywhere on it |
| tokio runtime | `rt-multi-thread`, `worker_threads = 2`, `max_blocking_threads = 2`, `thread_stack_size = 256 KiB` | All network, extraction, RSS, add-ons, downloads, rule checks |
| SQLite writer | One dedicated thread owning the write connection (WAL), fed by an mpsc channel | Reads use one read connection on the blocking pool |
| Image decode | `spawn_blocking` (2 threads max) | ImageIO decode at display size, see §9 |
| `VTDecoderXPCService` | Spawned by macOS when AVPlayer decodes video | Counts toward the RAM gate; should exit when the player is released |
| Sparkle installer | Sparkle's own XPC launcher during an update only | Not resident |

**Results to the UI.** Async work returns to the main thread through `dispatch2`'s main queue (`DispatchQueue::main().exec_async`), which wakes the AppKit run loop without polling. Each screen holds a `generation: u64`; results carry the generation they were requested with and are dropped if the screen has moved on. Long-lived streams (download progress, memory meter, feed refresh) go through one `tokio::sync::watch` per topic that the main thread samples at most 4 times a second, so a fast producer cannot flood the run loop.

**Update 2026-12-06 (spike 3): the current routes need no signature or `n` deobfuscation, so QuickJS is dropped from 1.0; the text below is kept for if it returns.** **QuickJS decision: in-process.** rustypipe runs YouTube's player code with `rquickjs` in-process (its `Cargo.toml` depends on `rquickjs = 0.9`), and Mica's forked deobfuscation module does the same on the current rquickjs. The primary playback route (`web_safari` HLS, §6) does not need signature or `n` deobfuscation (unverified for every video; spike 3 checks), so QuickJS runs only for route 2 and downloads, and only when the player script version changes. Rules: one runtime at a time, memory limit 16 MB, 2 s interrupt timeout, no host functions exposed, runtime dropped immediately after the deobfuscation functions are extracted, results cached by player version. QuickJS is an interpreter, so no JIT entitlement is needed. A sandboxed XPC helper would cost a second process (several MB resident) and an XPC bundle for little gain while the app itself is sandboxed; revisit only if spike 3 shows the transient peak breaks the idle gate or a QuickJS CVE appears.

**Memory implications.** Two tokio workers plus two blocking threads keep thread stacks touched to well under 1 MB. One `reqwest::Client` for everything: `pool_max_idle_per_host(1)`, `pool_idle_timeout(30 s)`, HTTP/2 where the server offers it. HTTP/2 is enabled explicitly (reqwest's `http2` feature; it was off until 2026-12-06 while this text already claimed it). Verified 2026-12-06: `www.youtube.com` and `manifest.googlevideo.com` negotiate HTTP/2; the `rr*.googlevideo.com` segment hosts answered HTTP/1.1. No global caches without a byte cap; every cache is listed in §9.

**Hard requirement: runtime shape.** `mica-core` builds the runtime with `tokio::runtime::Builder::new_multi_thread().worker_threads(2).max_blocking_threads(2).thread_stack_size(256 * 1024)`; no other crate creates a runtime (`mica-yt` has tokio only as a dev-dependency). *Acceptance:* a unit test in `mica-core` asserts the builder values, and the idle RAM gate run lists exactly 2 tokio worker threads in `sample <pid>`.

**TLS backend (decided 2026-12-06, measured).** reqwest uses `native-tls`, which on macOS is Security.framework: the system trust store and the system TLS stack, no bundled crypto. Release size of the `mica-yt` probe example: rustls + aws-lc-rs 2,383,424 B (opt "s") / 2,126,672 B (opt "z"); native-tls 1,186,544 B / 1,056,944 B; native-tls + HTTP/2 1,368,848 B / 1,223,328 B. rustls with `ring` would still bundle its own crypto and needs a second crate to reach the system trust store, so it cannot be smaller than native-tls. **Release profile:** `opt-level = "z"` (about 10 % smaller than "s"); the 1 h mux join, the only CPU-heavy Rust loop so far, measured within run-to-run noise (s 1.8–6.2 s, z 2.5–4.3 s, I/O-bound) on 2026-12-06.

**Hard requirement: the mux runs out of process.** `Mux::join` is blocking (it documents `spawn_blocking`), and it hands AVFoundation untrusted media. It runs in a small XPC helper (`MicaMux.xpc`) so a crash or memory spike on a hostile file cannot take down playback. *Acceptance:* killing the helper during a join marks the download failed and resumable while the app keeps running; the app's own footprint rises by less than 2 MB during a 1 h join.

---

## 4. UI architecture in AppKit

### Window and layout

- One `NSWindow` (`titled | closable | miniaturizable | resizable | fullSizeContentView`, `titlebarAppearsTransparent`), frame autosaved. Minimum 720 × 480.
- Content is an `NSSplitViewController`: a sidebar item (`NSSplitViewItem::sidebarWithViewController`, 240 wide, collapsible to a 72 px rail by swapping to a rail view controller) and a content item hosting the `Router`. Hamburger = `toggleSidebar:`.
- Sidebar: `NSOutlineView` with `NSTableViewStyle::SourceList`-equivalent styling drawn from tokens (we draw the `soft` active fill ourselves to match `DESIGN.md`). Groups: main (Home, Shorts, Subscriptions with dot), You (History, Playlists, Watch later with total time, Downloads with count), Subscriptions list (avatar, name, dot, "Show N more"), Explore (Trending, Music, Gaming, News), Settings, Help. Footer view: privacy line and memory meter. Sidebar contents are user-editable (sidebar editor), stored in settings.
- Top bar: an `NSToolbar` (unified style). Items: sidebar toggle, mark + "Mica", `NSSearchToolbarItem` centred via `centeredItemIdentifiers` (macOS 13+), Downloads, Customize. Search suggestions in a child `NSPanel` with a table, filled from `Extractor::suggest` plus local search history.

### Navigation

`Router` keeps a stack of `Route` values (enum: `Home`, `Shorts(Option<VideoId>)`, `Subscriptions`, `Explore(Cat)`, `Search(q, Filters)`, `Channel(id, tab)`, `Watch(id, t)`, `History`, `Playlists`, `Playlist(id)`, `WatchLater`, `Downloads`, `Help`; Settings is not a route, it has its own window) with back and forward lists. Only the current view controller and the one behind it stay alive; older entries keep the route plus scroll offset and are rebuilt on Back. This bounds memory regardless of history depth. Back/forward: ⌘[ / ⌘], mouse buttons 4/5, two-finger swipe (`NSEvent` swipe tracking).

### Lists and grids

- Grids (Home, Subscriptions, Search, Channel, Explore, Watch later, Playlist): `NSCollectionView` with `NSCollectionViewCompositionalLayout`, one section per row type (Continue row, 3 × 3 grid, Shorts row, rest of grid), `cols` from the "videos per row" setting and window width (≥ 860: setting; ≥ 520: 2; else 1, matching the prototype). Cells are reused (`makeItemWithIdentifier`); a cell releases its image in `prepareForReuse`. Prefetch one row ahead via `NSCollectionViewPrefetching`.
- Lists (Up next, History, Downloads, comments, transcript, settings rows, ⌘K results): view-based `NSTableView` with reuse; comments and transcript load in pages.
- Video card: a custom `NSView` with layer-backed thumbnail (`CALayer.contents` = decoded `CGImage`), duration badge, progress bar, hover "+" and ⋮ (tracking areas), all text in `NSTextField` labels so VoiceOver reads them natively.

### Screens (one view controller each)

| Screen / surface | Controller | Notes |
| --- | --- | --- |
| Home | `HomeVC` | Chip bar (sticky, horizontal `NSScrollView`), Continue row (only if half-watched videos exist), 3 × 3 grid, Shorts row (hidden by "Show fewer Shorts"), rest of grid; home sections configurable |
| Shorts page and player | `ShortsVC` | 9:16 player, action column, previous/next; reuses the one `Player` |
| Subscriptions | `SubscriptionsVC` | Grid from local feed table; "all caught up" state |
| Explore (Trending, Music, Gaming, News) | `ExploreVC` | Same grid controller with a category |
| Search results | `SearchVC` | Filter chips (All, Videos, Channels, Playlists, Unwatched, durations, This week) |
| Channel | `ChannelVC` | Banner, Display title, Subscribe, tabs Home / Videos / Shorts / Live / Playlists / About, "Download all new", RSS link |
| Watch (normal, theatre, full screen) | `WatchVC` | Player, title, channel row, action pills, description with chapter cards, comments with sort, Up next; theatre hides sidebar and Up next |
| Transcript panel | `TranscriptVC` | Side panel inside Watch; click a cue to seek |
| History | `HistoryVC` | Day headings, 320 px side panel (search, pause history, clear) |
| Playlists and a playlist | `PlaylistsVC`, `PlaylistVC` | Local playlists plus saved YouTube playlists |
| Watch later | `PlaylistVC` with the Watch later list | Total time in header |
| Downloads | `DownloadsVC` | Table of items with progress, pause, resume, reveal in Finder, storage use |
| Settings window (8 panes) | `SettingsWindowController` + one `PaneVC` per pane: General, Playback, Downloads, Add-ons, Privacy, Appearance, Shortcuts, Advanced | Separate window, described below; opened with ⌘,, the sidebar's Settings item and Mica → Settings… |
| Help and error log | `HelpVC` | Replay welcome film, shortcuts list, local error log viewer and "copy for bug report" |
| Customize drawer | `CustomizeVC` | Right-side drawer: theme, accent, icon, density, videos per row (saved setups cut from 1.0) |
| Video menu | `NSMenu` built from commands | Add to queue, Watch later, Download, Copy link, Not interested, Hide this channel |
| ⌘K command bar | `CommandBarPanel` (`NSPanel`, non-activating) | Searches commands, sidebar destinations, subscriptions, history |
| Block / error state | `BlockView` | Shared view: one line, Retry, "Try another way", "Show log" |
| Welcome film and setup | `WelcomeWindowController` | Full-window Core Animation scenes, import, defaults, "make it yours"; stills under Reduce Motion |
| About | Standard about panel | Credits include SponsorBlock, RYD, DeArrow attribution and licences |

### Settings window

Settings is a **separate window**, modelled on System Settings, not a screen in the main window (owner decision 2026-12-06; this overrides the prototype's in-content Settings, so `DESIGN.md` and `mica.html` need the same change).

- **Window:** one `NSWindow` owned by `SettingsWindowController` and created lazily on first open. It has a unified toolbar showing the current pane's title. The default size is 900 × 660, with a minimum of 720 × 520, and size and position are remembered via `setFrameAutosaveName`. The window keeps the same size when switching panes and never resizes to fit a pane. Opening it again brings the existing window forward. Closing it destroys its view controllers, so it costs no memory when closed.
- **Layout:** `NSSplitViewController` with a sidebar of 220 pt and a content area of up to 720 pt (the `DESIGN.md` values), scrolling in an `NSScrollView`.
- **Sidebar:** search field at the top (`NSSearchField`), then a source-list `NSTableView` of the 8 panes. Each row shows a **coloured icon tile**: a rounded square of 22 pt, radius 6, a white SF Symbol, and a fixed per-pane colour taken from the allowed palette (no red, pink or purple, per `DESIGN.md`). Pane colours are added to `tokens.json` and checked for contrast against the white glyph.
- **Search across all panes:** every setting row is declared once in a static `SettingSpec` table (pane, title, description, keywords, control kind, settings key), and the panes are built from that table. Typing in the search field replaces the pane list with matches from all panes, grouped by pane and highlighted. Choosing a match opens its pane, scrolls the row into view and flashes it in the accent colour; the flash is skipped under Reduce Motion. The same table feeds ⌘K, so "Open Settings: Sponsor skip" works there as well.
- **Entry points:** ⌘, (Mica menu → Settings…), the Settings item in the main sidebar, the Customize drawer's "More settings", and deep links from block screens and add-on prompts (`SettingsWindowController::show(pane, row)`).
- **Accessibility:** the sidebar is a table whose rows have their own labels, so a tile is not announced as "image". Search results announce their count. Escape clears the search field first, then a second Escape closes nothing (standard window behaviour); ⌘W closes the window.

### Theming from tokens

`design/tokens.json` (colours per theme and mode, accents, type scale, spacing, radii) is read by `mica-app/build.rs`, which generates `tokens.rs` with `const` palettes and type styles and fails the build if any required pair is below 4.5 : 1 (WCAG relative-luminance formula). At runtime:

- Colours are dynamic `NSColor`s (`colorWithName:dynamicProvider:`) that read the current palette, so switching theme or accent updates every view on the next draw without rebuilding the tree. Layers that hold `CGColor`s re-resolve in `updateLayer` / `viewDidChangeEffectiveAppearance`.
- Light and dark: "Follow system" leaves `NSApp.appearance = nil`; a fixed choice sets `NSAppearance(named: .darkAqua / .aqua)` before the first window is shown (no flash).
- Fonts: Inter variable (`opsz` axis via `NSFontDescriptor` variation attribute) and Atkinson Hyperlegible bundled as `.ttf`, registered with `CTFontManagerRegisterFontsForURL` at launch; "System" uses `NSFont.systemFont`. Text size multiplies every style; Dynamic size from system follows `NSFont.preferredFont` scaling.
- Reduce Motion and Reduce Transparency read from `NSWorkspace.accessibilityDisplayShouldReduce*` and observed for changes.

### Accessibility

Standard AppKit controls wherever possible, so roles come for free. Custom views implement `NSAccessibility` explicitly:

- **Collection items:** each card is one element (role `cell` inside a `grid` / collection container) with label "title, channel, length, watched N%". It reports `accessibilityRowIndexRange` / `accessibilityColumnIndexRange` so VoiceOver announces "row 2, column 3". Custom actions: open, add to Watch later, show menu.
- **Scrubber:** role `slider`, with value "3:12 of 14:05, chapter Setup, sponsor segment" (sponsor segments named in the value). Increment and decrement move by 5 s.
- **Chips and toggle:** chips are radio buttons in a radio group, and the toggle is a switch (`checkBox` subrole `switch`).
- **Rotor:** custom rotors on Watch (chapters, comments) and on grid screens (sections: Continue, videos, Shorts) through `accessibilityCustomRotors`.
- **Announcements:** toasts (sponsor skipped, download finished), block screens and the memory meter's threshold warning post `NSAccessibilityAnnouncementRequestedNotification` at medium priority. Block screens also move keyboard focus to their Retry button.
- **Focus trap:** the welcome film, the Customize drawer, the ⌘K bar and the video menu keep Tab inside themselves while open. Escape closes or skips them and returns focus to the control that opened them. Focus ring: accent, 2 px, offset 2 drawn via `focusRingMaskBounds`/`drawFocusRingMask`. Full keyboard loop: Tab order set per screen, arrow keys move within grids (`NSCollectionView` selection), Return opens. Captions use `AVPlayerItem` legible media selection, which follows system caption styles. 200 % text: layouts use Auto Layout with no fixed heights on text; the self-test renders every screen at 200 % and fails on clipped labels (checks `intrinsicContentSize` against frame).

### Commands, menus and shortcuts

Every action is a `Command` in `mica-core`'s registry (id, title, menu path, default keys, availability). From that one list:

1. The menu bar is generated at launch (Mica, File, Edit, View, Playback, Go, Window, Help). Every menu item targets `AppDelegate.performCommand:` with the command id in `tag`; `validateMenuItem:` asks the registry with the current `UiState`.
2. Modified shortcuts are the menu items' `keyEquivalent` and modifier mask, so rebinding = updating the menu item and saving to settings. Conflicts are rejected in the Shortcuts pane.
3. Bare-key shortcuts (Space, J/K/L, arrows, F, T, M, Q, comma/period for frame step, [ ] for A–B) are handled in `WatchVC`/`HomeVC` `keyDown:` through the same registry, and only when no text field is first responder.
4. ⌘K lists every available command with its shortcut, plus destinations and content matches.

A CI test asserts that every command has a menu entry and at least one way to reach it by keyboard.

---

## 5. Data model

One SQLite database at `~/Library/Containers/<bundle id>/Data/Library/Application Support/Mica/mica.sqlite`, WAL mode, `foreign_keys=ON`, `user_version` = schema version. Every table that a user owns has `updated_at` (unix ms) and `deleted` (tombstone) so 1.1 CloudKit sync can merge without a schema change. IDs are YouTube's own IDs where they exist, UUIDv7 text otherwise.

| Table | Key columns | Indexes / notes |
| --- | --- | --- |
| `channel` | `id` PK, `title`, `handle`, `avatar_url`, `subscribers`, `fetched_at` | Cache; refreshed on visit |
| `subscription` | `channel_id` PK → channel, `added_at`, `source` (takeout/freetube/newpipe/manual), `notify` bool, `last_rss_at`, `next_rss_at`, `etag`, `last_modified`, `fail_count`, `updated_at`, `deleted` | `idx_sub_next(next_rss_at)` |
| `video` | `id` PK, `channel_id`, `title`, `duration_s`, `published_at`, `views`, `is_short`, `is_live`, `thumb_url`, `fetched_at` | `idx_video_channel_pub(channel_id, published_at DESC)`; cache, pruned when unreferenced and older than 30 days |
| `feed_item` | `video_id` PK, `channel_id`, `published_at`, `seen` bool | `idx_feed_pub(published_at DESC)`; drives Subscriptions and "all caught up" |
| `progress` | `video_id` PK, `position_s`, `duration_s`, `finished` bool, `updated_at`, `deleted` | `idx_progress_recent(updated_at DESC) WHERE finished=0` for Continue row |
| `history` | `id` PK, `video_id`, `watched_at`, `seconds_watched` | `idx_history_time(watched_at DESC)`; FTS5 `history_fts(title, channel)` for history search |
| `playlist` | `id` PK, `kind` (local/saved_remote/watch_later), `title`, `remote_id`, `created_at`, `updated_at`, `deleted` | Watch later is one row with `kind=watch_later` |
| `playlist_item` | (`playlist_id`, `video_id`) PK, `position` REAL, `added_at`, `updated_at`, `deleted` | `idx_pl_pos(playlist_id, position)`; fractional position avoids renumbering and merges well |
| `queue_item` | `position` REAL PK, `video_id`, `added_at` | Session queue, persisted for restore |
| `download` | `id` PK, `video_id`, `playlist_id` NULL, `state` (queued/fetching/joining/done/failed/paused), `quality`, `audio_only`, `bytes_total`, `bytes_done`, `part_paths` JSON, `file_bookmark` BLOB, `error`, `created_at`, `finished_at` | `idx_dl_state(state)` |
| `setting` | `key` PK, `value` JSON, `updated_at` | Typed by `mica-core::Settings` |
| `shortcut` | `command_id` PK, `keys`, `updated_at` | Only rebinds; defaults live in code |
| `blocked_channel` | `channel_id` PK, `title`, `added_at`, `updated_at`, `deleted` | "Hide this channel" |
| `hidden_video` | `video_id` PK, `reason` (not_interested), `added_at`, `updated_at`, `deleted` | |
| `search_history` | `query` PK, `last_used_at`, `count` | Capped at 200 rows; can be paused in Privacy |
| `addon_cache` | (`source`, `key`) PK, `value` JSON, `fetched_at`, `expires_at` | SponsorBlock segments, RYD votes, DeArrow branding |
| `http_cache` | `url_hash` PK, `body` BLOB, `etag`, `expires_at` | Small JSON responses only, capped at 20 MB total |
| `error_log` | `id` PK, `at`, `kind`, `route`, `video_id`, `detail` | Ring of 500 rows; shown in Help, never sent |

**Migrations.** Plain SQL files `migrations/NNNN_name.sql` embedded with `include_str!`, applied in a transaction in order, bumping `user_version`. Each migration has a test that opens a fixture database at the previous version and checks the result. Before migrating, the file is copied to `mica.sqlite.bak-vN` (kept for one version).

- **Downgrade policy:** an older Mica that finds a newer `user_version` does not touch the file. It says "This data is from a newer Mica" and offers to quit or to open the newest backup it can read. Migrations are additive within a minor version (add tables and columns, never drop or rename), so 1.0.x builds can read 1.0.y data. Destructive changes wait for a major or minor version and keep the backup.
- **Container continuity:** the sandbox container is keyed to the bundle id and checked against the app's code-signing designated requirement. If the signing identity changed, macOS may refuse the old container or Keychain items (**unverified** in detail). So the bundle id (proposed `app.mica.Mica`) and the one permanent self-signed certificate never change (§13). The only rescue if the key is ever lost is `mica-export`, which is why Settings → Advanced offers "Export everything" and the app writes an automatic weekly export to the container's Application Support, keeping 2 copies.
- **Settings and caches:** settings live only in SQLite, never in `NSUserDefaults` beyond the window frame. Caches under `Library/Caches/Mica` can be deleted at any time without data loss.

**Export and import.** Format `mica-export` version 1: one JSON file, `{ "format": "mica-export", "version": 1, "exported_at": ..., "app_version": ..., "subscriptions": [...], "playlists": [{..., "items": [...]}], "watch_later": [...], "history": [...], "progress": [...], "blocked_channels": [...], "hidden_videos": [...], "settings": {...}, "shortcuts": {...} }`. Every record carries `updated_at` and `deleted` so the same records serve CloudKit sync later. The schema is documented in `docs/export-format.md` with a JSON Schema file, and importing a newer version than the app knows is refused with a plain message. Importers: Google Takeout `subscriptions.csv`, FreeTube subscriptions/playlists/history exports, NewPipe subscriptions JSON (exact current formats to be pinned with fixtures from each app, **unverified** today), and `mica-export` itself. Every importer is a pure function `bytes -> ImportPlan` shown to the user as counts before anything is written.

---

## 6. YouTube extraction and reliability

### Routes and fallback order

AVPlayer cannot play YouTube's split DASH formats, so every playback route must end in HLS that AVPlayer can load.

| Order | Route | Why | Token needs (yt-dlp PO Token Guide) |
| --- | --- | --- | --- |
| 1 | `web_safari` player request → HLS master (`hlsManifestUrl`), filtered to H.264 + AAC. **Update 2026-12-06 (spike 3): `web_safari` stopped returning formats; the HLS master now comes from the `visionos` client (18/18 canary videos)** | Native HLS up to 1080p60 (itags 231/311/312 seen 2026-12-06) | The guide says `web_safari` HLS formats currently need no GVS PO token |
| 2 | `android_vr` player request → DASH H.264 + AAC formats → **synthesized HLS** (local master and media playlists using `EXT-X-MAP` + `EXT-X-BYTERANGE` from each format's `sidx`) | Works when HLS is missing or blocked; same files used for downloads | Listed as needing no PO token; "made for kids" videos unavailable |
1.0 ships routes 1 and 2 only. `web_embedded` (embeddable videos only) is a 1.x candidate. `tv` is not usable without cookies, because the guide says its formats are DRM'd without them, so it waits for 1.1's optional account. The client order and which routes are on come from the signed rules, so a route can be added or switched off without an app update when its code is already in the app.

**Owning the Innertube client.** rustypipe (GPL-3.0) was the planned dependency, but its last release is 0.11.4 (2025-04-23). Its last real code change was 2025-06-18; the 2026-08-03 commit only changed a licence identifier, and CI fails on it. It also does not document HLS manifests.

Mica therefore owns `mica-yt::innertube` from day one:

- Request building, client contexts and response mapping for exactly the endpoints in the `Extractor` trait, forked from rustypipe module by module where its code still matches YouTube. GPL-3.0 to GPL-3.0, with attribution kept in file headers.
- The player requests for routes 1 and 2.
- The deobfuscation module, forked from rustypipe and moved to the current rquickjs.

This is the **extraction track**: started in Phase 1 (spike 3, player and search), finished in Phase 2 alongside the browse track (channel, playlist, comments, trending, suggestions, transcripts). Fixes worth sharing go back to rustypipe as patches.

**PO tokens and SABR.** Per the yt-dlp guide, web clients (`web`, `mweb`, `web_safari` for non-HLS, `tv_simply`) need GVS PO tokens generated by BotGuard, many are bound to the video ID, and `web` now serves only SABR formats. Mica 1.0 does not ship BotGuard (rustypipe needs a separate `rustypipe-botguard` binary for it, which would mean shipping and running a second executable). Instead it relies on the token-free routes above and detects when they stop working (daily canary). SABR is a YouTube-proprietary streaming protocol AVPlayer cannot speak; any route that only returns SABR formats is treated as unavailable. If YouTube removes both token-free routes, the plan is: (a) a rules update to another token-free client if one exists, then (b) a 1.x decision to generate BotGuard tokens in-process with QuickJS, under the same sandbox and memory rules. Until then the block screen says plainly that this video can't play right now and offers "Open in browser".

### Rate limiting (token buckets, starting values, tuned by the canary)

| Bucket | Capacity | Refill | Applies to |
| --- | --- | --- | --- |
| `innertube` | 8 | 2 / s | All Innertube calls (browse, search, player) |
| `player` | 4 | 1 / 3 s | Player requests (subset of above, counted in both) |
| `rss` | 4 | 1 / 2 s | Subscription feed refresh |
| `media` | 6 concurrent | n/a | googlevideo segment and range requests (concurrency cap, not rate) |
| `images` | 6 concurrent | n/a | i.ytimg.com / yt3.ggpht.com |
| `addons` | 4 | 1 / s | SponsorBlock, RYD, DeArrow combined |

On HTTP 429 or a bot-check response the bucket empties and the host backs off exponentially (30 s, 1 min, 2 min … 30 min cap, ±20 % jitter); the UI shows the block state, not a spinner.

### Caching TTLs

| Data | TTL | Store |
| --- | --- | --- |
| Player response / stream URLs | Until the URL's `expire` minus 30 min (typically about 5.5 h) | Memory, 50 entries |
| Video details, Up next | 1 h | Memory LRU 100 entries; `video` table for cards |
| Channel page | 1 h | Memory, then `channel` table |
| Search results, suggestions | 10 min, 1 min | Memory |
| Comments | 10 min | Memory, current video only |
| Trending / Explore | 30 min | `http_cache` |
| RSS feed per channel | Adaptive 30 min to 12 h (see below), ETag / Last-Modified honoured | `subscription` + `feed_item` |
| SponsorBlock segments | 6 h (24 h for videos older than a week) | `addon_cache` |
| RYD votes | 6 h | `addon_cache` |
| DeArrow branding | 24 h | `addon_cache` |
| Player JS deobfuscation result | Until the player version changes | `http_cache` |
| Thumbnails | 7 days, 300 MB cap on disk | `Caches/Mica/thumbs/` |

### Subscription refresh (RSS first)

Each subscription is fetched from `https://www.youtube.com/feeds/videos.xml?channel_id=<id>` with Mica's own `quick-xml` parser and the `rss` bucket. `next_rss_at` adapts: channels that posted in the last day are checked every 30 min while the app runs, quieter channels back off up to 12 h; 3 consecutive failures double the interval. Refresh happens on launch (only overdue channels), every 15 min while the app is active, and on demand; 300 subscriptions at 1 request per 2 s takes about 10 min and is spread out, never a burst. RSS gives the latest 15 videos per channel and no Shorts/live flag; a channel's Innertube page is fetched only when the user opens it or a new item needs duration and Shorts detection (batched, `innertube` bucket). "All caught up" = no unseen `feed_item` newer than the last visit.

### Error taxonomy → UI

| `YtError` | Typical signal | UI state | Auto action |
| --- | --- | --- | --- |
| `Offline` | No route / DNS failure | "You're offline. Downloads still play." + Retry | Retry when `NWPathMonitor` reports online |
| `Timeout` | Request > 15 s | "YouTube is slow to answer." + Retry | One retry |
| `RateLimited` | 429 | "YouTube asked Mica to slow down. Trying again in N min." | Backoff per bucket |
| `BotCheck` | "Sign in to confirm you're not a bot" / `LOGIN_REQUIRED` | Block screen: Retry, Try another way, Show log | Next route in the chain |
| `StreamForbidden` | 403 on segments | Same block screen | Next route; invalidate cached player response |
| `NoPlayableFormat` | Only SABR / DRM / VP9-only | "This video can't play in Mica yet." + Open in browser | Next route |
| `AgeRestricted` | playability status | "Needs a signed-in YouTube account (coming in 1.1)." + Open in browser | None in 1.0 (`web_embedded` route in 1.x) |
| `Private`, `Removed`, `MembersOnly` | playability status | Plain sentence, no retry | None |
| `GeoBlocked` | playability status | "Not available in your region." | None |
| `LiveUpcoming`, `Premiere` | playability status | Countdown with "Remind me" (local notification) | Poll at start time |
| `ParseChanged` | Unexpected JSON shape | "YouTube changed something. Mica is checking for a fix." | Check for rule update now; log |
| `PlayerJs` | Deobfuscation failed / QuickJS timeout | Same as `ParseChanged` | Next route |

Every error is written to `error_log` (kind, route, video id, no personal data) and the block screen's "Show log" opens Help at that row.

### Signed rule updates (data only)

`rules.json` holds client names and versions, Innertube API keys and context fields, the player route order, regex patterns used to find deobfuscation functions in the player script, and canary results. It contains no code. Release flow: CI builds `rules.json`, signs it with an Ed25519 key kept offline (`minisign`-compatible signature), and attaches `rules.json` + `rules.json.sig` to a GitHub Release in `mica-app/rules`. The app checks at launch and every 6 h (If-None-Match), verifies the signature with the public key compiled into the binary, rejects a lower `serial` than the current one, validates against the schema (regexes compiled with size limits), and keeps the last good file. A bundled copy ships in the app as the floor.

**Hard requirements for the rules file** (each with a unit test in `mica-yt::rules`):
- **Caps before parsing:** body ≤ 256 KB (streamed with a cap, like the player JSON), JSON nesting depth ≤ 16, ≤ 64 regexes, each ≤ 1 KB source and compiled with `regex::RegexBuilder::size_limit(1 MB)`. Over any cap → rejected, last good file kept.
- **Rollback:** the signed payload carries `serial`; a file with `serial` ≤ the stored one is rejected (the stored serial survives app updates; the bundled floor's serial is the minimum).
- **Max age:** the signed payload carries `issued_at`; a file older than 30 days is rejected as a new download (stops replay of an old, valid file), and the app keeps its current file.
- **Key rotation:** two Ed25519 public keys are compiled in (current and next). A file signed by either verifies; the release after a rotation drops the old key. The private keys live on offline hardware tokens (below), never on CI.
- **Visitor id:** `Innertube::visitor_data()` is persisted in SQLite (`settings` table) after the first player call and restored with `set_visitor_data()` at launch (validated: non-empty, ≤ 1024 visible ASCII bytes; real ids are ~440 bytes). *Acceptance:* a second launch sends `X-Goog-Visitor-Id` on its first request.
- *Fuzz target:* `rules` (parse + signature check), see §11.

### yt-dlp fallback: cut from 1.0

A sandboxed app very likely cannot run an executable it downloaded itself. Files a sandboxed app writes get the quarantine attribute, and Gatekeeper and the sandbox block launching them (**unverified** in detail, but not worth a spike given the schedule). Weakening the sandbox to allow it is not acceptable. 1.0 therefore has no yt-dlp. The prototype's Advanced row "Use yt-dlp as a last resort" is removed from the native Settings, and `DESIGN.md`/the prototype need the same change. "Try another way" on the block screen means route 2 and a rules refresh. This is a technical change, not a user-facing feature cut, because the user-facing promise ("try other ways automatically") stays.

### Daily canary

A scheduled GitHub Actions job (macOS runner, 06:00 UTC) runs `mica-yt`'s live test set against 20 pinned videos (normal, 1080p60, Shorts, live, age-restricted, music, kids, premiere) through each route, checks HLS master contains itags 311/312, fetches 3 segments, and runs RSS for 5 channels. A failure opens an issue with the route, client and response excerpt, and the result feeds the next rules release.

---

## 7. Playback

### HLS selection

1. Fetch the master playlist (route 1) or synthesize one (routes 2–4).
2. Filter: keep only `CODECS` with `avc1` and `mp4a`, and drop variants above the user's cap or the smart-quality cap. The cap compares the short side (`min(width, height)`), so portrait videos are capped like landscape ones. The default cap is 1080 lines at the video's own frame rate (`hls::Cap::new`, `max_fps: None`, changed 2026-12-07); `max_fps: Some(30)` exists for an opt-in battery saver. The master is untrusted input: every URI must be https on `*.googlevideo.com` or its variant/rendition is dropped, `EXT-X-KEY`/`SESSION-KEY`/`SESSION-DATA` are removed (YouTube HLS is unencrypted), malformed attribute lists are rejected (implemented 2026-12-06 in `mica-yt::hls`). Audio only uses `Cap { audio_only: true, .. }`: a master whose single variant is the AAC-LC rendition.
3. Serve the filtered master through an `AVAssetResourceLoaderDelegate` on a custom scheme (`mica-hls://<id>/master.m3u8`). Media playlist and segment URIs inside stay absolute `https://` so AVFoundation fetches them itself. Synthesized media playlists are also served by the delegate. **Unverified:** that AVPlayer fetches absolute HTTPS media playlists listed in a resource-loader master without routing them back to the delegate (spike 1).
4. Manual quality = a master with one variant, swapped in with `replaceCurrentItem` at the current time.

### AVPlayer configuration

| Setting | Value | Reason |
| --- | --- | --- |
| `AVPlayerItem.preferredForwardBufferDuration` | 2 s video, +1 s after each stall up to 5 s (reset per item); 60 s audio only | Buffered segments live in our process. 1080p60 HLS at ~5–9 Mbps is 6–11 MB per 10 s; the default can grow much larger. **Hard requirement** (performance review 2026-12-06). *Acceptance:* the 1080p30 RAM gate passes with the 2 s value, and a throttled-network test (Network Link Conditioner, 3G) shows the value growing to 5 s and no further |
| `preferredMaximumResolution` | Window's backing pixel size, capped at 1920 × 1080 | Smart quality: a small window never fetches 1080p |
| `preferredPeakBitRate` | The highest `BANDWIDTH` left in the filtered master (so AVPlayer never probes above the cap); 2.5 Mbps on battery or Low Power Mode if smart quality is on | **Hard requirement.** Battery read via IOKit power sources; Low Power Mode via `NSProcessInfo.isLowPowerModeEnabled`. *Acceptance:* unit test on the value derived from `hls::filter` output; player test logs `accessLog().events.last.indicatedBitrate` ≤ the value |
| `automaticallyWaitsToMinimizeStalling` | true | |
| `AVPlayerLayer` | Attached to a plain layer-backed `NSView` (not `AVPlayerView`) | Lighter, custom controls per `DESIGN.md`; `AVPlayerView` only if spike 2 shows PiP needs it |
| `audioTimePitchAlgorithm` | `.timeDomain` for ≤ 2×, `.spectral` above | Speech stays clear at speed |

**Audio only:** a master with only the audio rendition (or the `mp4a` stream as its own media playlist), so no video track and no `VTDecoderXPCService` is started. The player view shows the thumbnail (decoded at display size) instead.

### Features on top of AVPlayer

| Feature | How | Cost |
| --- | --- | --- |
| Sponsor skip | SponsorBlock hash-prefix API (`GET /api/skipSegments/<first 4–5 hex of SHA-256(id)>`, privacy-preserving). `addBoundaryTimeObserver` at each segment start → `seek(to: end, toleranceBefore: .zero, toleranceAfter: .zero)` and the toast with Undo. Boundary observers do not fire when a seek lands inside a segment, so a seek-completion check also runs. Segments drawn green on the scrubber and named in chapter tooltips | One HTTP call per video, negligible RAM |
| Chapters | Parsed from player/description data; scrubber marks and hover label; chapter cards in description | None |
| A–B loop | Boundary observer at B → seek to A with zero tolerance | None |
| Speed | `player.rate` and `defaultRate` (macOS 13+). `DESIGN.md` specifies a 0.25–4× slider. Apple: every ready item plays at 1.0–2.0 even when `canPlayFastForward` is false, and rates above 2.0 need `canPlayFastForward` to be true. Slow rates (below 1.0) depend on `canPlaySlowForward` (expected true for HLS, **unverified**). So **0.25–2× is guaranteed**. 2–4× is best effort: the slider's upper part is enabled only when `canPlayFastForward` is true, and otherwise it stops at 2× with the tooltip "This video plays up to 2× in Mica". YouTube HLS has no I-frame playlists as far as seen (**unverified**), so expect 2× to be the cap for streams. Downloaded files are local and should allow up to 4× | None |
| Frame step | `AVPlayerItem.step(byCount:)` when `canStepForward/Backward`; otherwise seek by one frame duration with zero tolerance while paused | Each step may refetch a segment on HLS |
| Volume boost (100–200 % in `DESIGN.md`) | `AVPlayer.volume` caps at 1.0, so boost needs an `MTAudioProcessingTap` in an `AVAudioMix` (vDSP gain + soft limiter). Apple's `AVPlayerItem.audioMix` docs: an audio mix "can only be used with file-based media and is not supported for use with media served using HTTP Live Streaming". So boost **cannot work on streamed video**, and no other AVPlayer-level way to amplify HLS was found. The only other path is decoding audio ourselves (own segment fetch + `AVSampleBufferAudioRenderer` synchronised with video), which is a second playback engine and is not recommended for 1.0. **Decided (owner):** boost works on downloaded and offline files, which are file-based, so the tap applies. For streams the boost slider is hidden from the player menu. The Playback setting's description says "Works on downloaded videos" | Tap: under 1 MB, well under 1 % CPU (estimate) |
| PiP | `AVPictureInPictureController(playerLayer:)` on the same `AVPlayerLayer` (macOS 10.15+), started from the PiP button. **Auto-PiP:** `canStartPictureInPictureAutomaticallyFromInline` exists only on iOS, Mac Catalyst and visionOS, not macOS. **Decided (owner):** automatic PiP is cut from 1.0. PiP starts from the PiP button, the player menu, a shortcut and ⌘K | No second decoder |
| Now Playing and media keys | `MPNowPlayingInfoCenter` (title, channel, artwork, duration, elapsed, rate) and `MPRemoteCommandCenter` (play, pause, toggle, next, previous, change position, skip ±10 s) via `objc2-media-player` | Small |
| AirPlay | `AVRoutePickerView` in the controls, `allowsExternalPlayback = true`. A resource-loader master cannot be fetched by an Apple TV, so when an AirPlay route is active the item is rebuilt from the original `https` master (unfiltered) — **unverified**, spike 2 | None |
| Captions | HLS subtitle renditions if present; otherwise YouTube timed text converted to WebVTT and injected as a subtitle rendition through the resource loader | Small |
| Sleep timer | tokio timer → pause on main thread, fade volume over the last 10 s | None |
| Continue watching | Periodic time observer every 5 s writes `progress` (batched) | None |

### Releasing memory

Leaving Watch (no mini player in 1.0, so playback stops unless PiP is open): remove time observers, `replaceCurrentItem(nil)`, remove the `AVPlayerLayer`, drop the `AVPlayer`, drop decoded preview frames. The RAM harness checks that the decoder process exits and app footprint returns within 5 MB of the idle figure within 10 s. Scrub preview frames come from YouTube storyboard images (one sprite sheet decoded at display size), never a second decoder.

---

## 8. Downloads

- **Formats:** DASH from route 2 (`android_vr`): H.264 video (itag 137 for 1080p, 299 for 1080p60, lower as chosen) plus AAC audio (itag 140); audio-only = 140 alone into `.m4a`. 4K exists on YouTube only as VP9 or AV1; 4K muxing is **best effort** (owner decision): offered when `AVAssetWriter` can pass AV1 (or VP9) into an MP4 on macOS 14, which spike 4 and the downloads track test. If it cannot, the 4K options stay hidden and the quality menu says "up to 1080p".
- **Fetching:** `reqwest` range requests in 10 MB chunks (`Range` header; YouTube throttles large unranged reads), written to `<name>.video.part` / `.audio.part`, offset stored in `download.bytes_done` after each chunk, so pause, quit and resume continue where they stopped. URLs expire; on 403 the format list is refreshed and the download resumes at the same offset. Concurrency: 2 downloads (1 on battery), within the `media` cap.
- **Verify before muxing (hard requirement):** each finished part's size must equal the format's `contentLength`; YouTube publishes no hash, so the integrity check is size plus `AVAsset.isReadable` and a duration within 1 s of `approxDurationMs`. A mismatch deletes the part and restarts it once, then fails the download with "Download was incomplete". *Acceptance:* tests truncate a part by one byte and append one byte; both are caught before `Mux::join` runs.
- **Joining:** `AVAssetReader` (passthrough, `outputSettings = nil`) on both parts → `AVAssetWriter` (`.mp4` or `.m4a`) with passthrough inputs, in the mux helper process (§3). Output names come from `mux::safe_file_name` (no control or bidi characters, no `/` or `:`, no leading dots, ≤ 200 bytes); the temporary file is hidden with a random suffix. No ffmpeg. Metadata via `AVMetadataItem`: title, artist (channel), description, creation date, artwork (thumbnail JPEG), URL in comment.
- **Chapters:** `AVAssetWriter` text track with chapter titles associated to the video track with `.chapterList` — supported for QuickTime-family files; for `.mp4` **unverified** (spike 4). If not supported, write chapters to `.m4v`/`.m4a` instead of `.mp4`, or as a sidecar `.chapters.txt`.
- **Subtitles:** a `tx3g` subtitle track embedded if spike 4 shows the writer accepts it for MP4; always also write a sidecar `.srt` next to the file (converted from YouTube timed text), because players differ in what they read.
- **What AVFoundation cannot do here:** no Opus or VP9-in-WebM handling, no re-encode in passthrough, no arbitrary metadata atoms beyond `AVMetadataItem` keys. Everything else is out of scope.
- **Playlists:** "Download playlist" and channel "Download all new" enqueue every item as its own `download` row with `playlist_id`; the Downloads screen groups them; one failing item does not stop the rest.
- **Storage limit:** user setting (default none). When the next download would exceed it, the queue pauses with "Storage limit reached" and a button to raise the limit or remove watched downloads.
- **Folder access:** default is `~/Downloads/Mica` (entitlement `files.downloads.read-write`). A different folder is picked with `NSOpenPanel`; its security-scoped bookmark (`.withSecurityScope`) is stored in settings and each download stores a bookmark to its file. Access is wrapped in `startAccessingSecurityScopedResource` / `stop…` for the duration of writes. Stale bookmarks prompt the user to pick the folder again.

---

## 9. Images and memory strategy

- **Fetch the smallest thumbnail that fills the cell:** `mqdefault` (320 × 180), `hqdefault` (480 × 360), `sddefault` (640 × 480), `maxresdefault` (1280 × 720), chosen from cell size × backing scale.
- **Decode at display size:** `CGImageSourceCreateThumbnailAtIndex` with `kCGImageSourceThumbnailMaxPixelSize` = cell pixel width, `kCGImageSourceCreateThumbnailFromImageAlways`, `kCGImageSourceShouldCacheImmediately` on the blocking pool. The compressed bytes are dropped after decode (disk cache keeps them).
- **Use 16:9 sources only.** `hqdefault` (480 × 360) and `sddefault` (640 × 480) are 4:3 with the video letterboxed inside, so they waste a quarter of their pixels. Use `mqdefault` (320 × 180, 16:9) or `maxresdefault` (1280 × 720, 16:9, not always present; on 404 fall back to `sddefault` and crop the bars at decode). Shorts use the `oardefault`/`oar2` 9:16 frames where present (**unverified** naming) or a centre crop.
- **Cost and size choice:** a 3-across card at 1440 × 900 is about 370 pt wide; at full Retina that is 740 × 416 px = 1.2 MB as 32-bit BGRA. 16-bit output is not an option: ImageIO decodes to 8-bit-per-component formats, and Core Animation may convert other formats back to 32-bit when compositing. Instead, decode at **about 1.5× the point size** (555 × 312 px ≈ 0.7 MB) and let Core Animation scale up. Spike 1 compares sharpness and bytes for 1×, 1.5× and 2×.
- **Mitigations, in order:** (1) the 1.5× decode; (2) Continue and Shorts thumbnails decoded at their smaller cell size; (3) only visible cells plus one prefetched row hold images; (4) decoded-image LRU capped at **12 MB** (hard cap, evicts least-recently displayed first); (5) on entering Watch, the LRU is emptied and back-stack controllers are released (only their route and scroll offset are kept), so Home costs nothing while video plays. Returning to Home re-decodes from the disk cache, which takes about 5 ms per image on the blocking pool.
- **Reuse:** `prepareForReuse` clears `layer.contents`; images are owned by the LRU, not the cells.
- **Hard requirements (performance review 2026-12-06):** (a) the decoded-image LRU **starts at 8 MB** and may grow to the 12 MB cap only on screens that need it (Home at full Retina), shrinking back on navigation; (b) grid and list thumbnails always use `mqdefault` unless the cell is wider than 320 px at 1.5×; (c) decode at 1.5× the point size, never 2×; (d) after a burst of decodes or a screen change, call `malloc_zone_pressure_relief(NULL, 0)` once (debounced to at most once per 2 s) so freed decode buffers return to the system. *Acceptance:* the idle gate run logs LRU bytes ≤ 8 MB on a 1440 × 900 Home; a test asserts the chosen URL is `mqdefault` for a 370 pt card; `footprint` 5 s after leaving Search drops by at least the LRU bytes freed.
- **Per-screen budget (app footprint, excluding decoder):**

| Screen | Budget | Main cost |
| --- | --- | --- |
| Home / Subscriptions / Search idle | 40 MB | Visible thumbnails (≤ 12 MB cap; about 10 MB for a full Retina Home at 1.5×) |
| Watch, playing 1080p at the video's own rate (default) | 100 MB total with decoder, gated at 30 and 60 fps | Decoder (70 MB at 1080p60, lower at 30 fps, to be measured); HLS buffer 6–11 MB; Up next thumbnails at 168 pt wide; image cache emptied on entry |
| Watch, audio only | 30 MB | Buffer, one artwork image |
| History, Downloads | 30 MB | Text and small thumbnails |
| Settings window open (on top of idle) | +5 MB | Text, 8 icon tiles; freed when closed |
| Welcome film | 60 MB, released fully on finish | Core Animation layers, 1 MB music decoded in a streamed `AVAudioPlayer` |

- **Memory meter:** reads the app's own `phys_footprint` via `task_info(TASK_VM_INFO)` once a second while visible, the same number `footprint` reports. The sandbox very likely blocks reading another process's footprint, so the meter **shows Mica's own footprint only**. Its tooltip, accessibility label and the Stats panel say so: "Mica app memory, not including the system video decoder". The decoder is counted only by the gate harness. The meter is a text label updated at 1 Hz, with no graph.

---

## 10. Add-ons, customization and settings storage

- **Add-ons** live in `mica-core::addons`, each opt-in where it shares data:

| Add-on | Endpoint | Default | Data sent |
| --- | --- | --- | --- |
| Sponsor skip | `sponsor.ajay.app/api/skipSegments/<hash prefix>` | On | 4–5 hex chars of SHA-256(video id) |
| Return YouTube Dislike | `returnyoutubedislikeapi.com/votes?videoId=` (**endpoint shape unverified**, docs page did not render) | Off (opt-in) | Video id |
| DeArrow titles and thumbnails | `sponsor.ajay.app/api/branding/<hash prefix>` and its thumbnail server (**unverified**) | Off (opt-in) | Hash prefix |
| Transcripts | YouTube timed text via `mica-yt` | On | Nothing extra |

SponsorBlock data is CC BY-NC-SA 4.0: Mica is free and non-commercial, shows attribution in the Add-ons pane and About, and does not redistribute the database. RYD and DeArrow get the same credit line.

- **Settings** are typed structs in `mica-core::settings`, persisted as JSON values per key in `setting`, cached in memory, change events through a `watch` channel so views update live.
- **Customization surfaces:** theme (Cinema, Paper, Classic Mac × light/dark/system), accent (6), font (Inter, System, Atkinson Hyperlegible), text size, density, videos per row, sidebar editor, home sections and order, Shorts row, memory meter, rebindable shortcuts, app icon.
- **App icon at runtime:** `NSApp.setApplicationIconImage(NSImage)` with the chosen design, set on every launch from settings before the first window. The Dock shows it while Mica runs; when Mica is not running the Dock and Finder show the bundle's default icon. We do not write to the bundle (that breaks the code signature and Sparkle's update check) and we do not ship a Dock tile plug-in (it runs inside the Dock process and complicates sandboxing for little gain). Icon images are bundled as one `.icns`-free set of PNGs at 512 and 1024 to keep size down.

---

## 11. Security and privacy

**Entitlements (App Sandbox + hardened runtime):**

| Entitlement | Why |
| --- | --- |
| `com.apple.security.app-sandbox` | Required |
| `com.apple.security.network.client` | YouTube, add-ons, updates |
| `com.apple.security.files.user-selected.read-write` | Chosen download folder, import/export files |
| `com.apple.security.files.bookmarks.app-scope` | Remember the download folder |
| `com.apple.security.files.downloads.read-write` | Default `~/Downloads/Mica` |
| `com.apple.security.temporary-exception.mach-lookup.global-name` = `<bundle id>-spks`, `<bundle id>-spki` | Sparkle installer in a sandboxed app (Sparkle docs), plus `SUEnableInstallerLauncherService = YES` in Info.plist; `SUEnableDownloaderService` not needed because we have `network.client` |

Not requested: camera, microphone, contacts, location, Apple Events, JIT (`cs.allow-jit`), unsigned executable memory, library validation exceptions. 1.1 adds iCloud (CloudKit) and Keychain access groups.

**Network destinations (complete list):** `www.youtube.com`, `youtubei.googleapis.com` (Innertube), `*.googlevideo.com` (media), `i.ytimg.com`, `yt3.ggpht.com` and `yt3.googleusercontent.com` (avatars and channel art), `sponsor.ajay.app` (+ DeArrow thumbnail host if enabled), `returnyoutubedislikeapi.com` (if enabled), `github.com` and `objects.githubusercontent.com` (appcast, rules). Listed in the Privacy pane and README. A user proxy setting (HTTP/SOCKS5) applies to all of them.

**The host allowlist is enforced in code.** `com.apple.security.network.client` allows any host; the sandbox cannot filter by destination. So every request goes through an allowlist check: https only (plain http only to loopback in tests), no userinfo, default port, host in the list above. Redirects are followed only to allowlisted https hosts, at most 3 hops. Done for `mica-yt` (`innertube::host_allowed`, `media_url_allowed`, applied to Innertube calls, playlist GETs, `hlsManifestUrl` and every URI in a filtered master). *Hard requirement:* `mica-core::Http` applies the same check (and the same redirect policy) to every crate's requests, with the add-on hosts added only while the add-on is enabled. *Acceptance:* a test per crate that a non-allowlisted URL and a redirect to one both fail without a connection being made.

**Response size caps:** every body is streamed with a cap counted after decompression (player/search JSON 2 MB, playlists 1 MB, rules 256 KB, images 2 MB); over the cap the request fails with a typed error.

**No telemetry.** No analytics, crash reporting or usage pings. Crashes are written to the local error log; "Copy for bug report" puts a redacted text block on the clipboard for the user to paste.

**Update signing:** Sparkle 2 verifies each update with EdDSA (Ed25519) signatures plus Apple code signing. **Rule signing:** separate Ed25519 key (§6), so a leaked rules key cannot ship code.

**Superseded for the Sparkle key and the code-signing certificate (owner, 2026-12-16):** both live in the login Keychain of the owner's Mac (certificate "Mica Release", valid to 2056; Sparkle key under the account `mica`, so always pass `--account mica`), with encrypted backups made by `scripts/backup-keys.sh` and kept off the Mac. CI still never holds them. The rules keys are not created yet. Original text: **Signing keys live on an offline hardware token** (security review 2026-12-06): the Sparkle EdDSA key, both rules keys and the code-signing identity are generated on and kept on a hardware token (e.g. a YubiKey with PIV/OpenPGP, or an offline machine that never connects to a network) and used only on an offline signing machine; CI never holds them. Encrypted backups as in §13.

**Sparkle EdDSA rotation procedure** (Sparkle 2 supports this because an update signed with the *current* key may carry a *new* `SUPublicEDKey` in its Info.plist):
1. Generate the new key pair on the hardware token; record the new public key.
2. Ship release N with Info.plist `SUPublicEDKey` = new key, signed (appcast `sparkle:edSignature`) with the **old** key, so every installed copy accepts it.
3. From release N+1 on, sign with the new key only. Keep the old private key offline (not destroyed) until the oldest supported version has updated past N.
4. If the old key is compromised: ship N as above immediately, then revoke by never signing with it again; code signing (unchanged self-signed certificate) is the second check that stops a forged update.
*Acceptance:* a dry run on a test appcast with two local builds proves 1–3 before the first public release.

**Panics are bugs, not error handling.** Release builds use `panic = "unwind"` (§17, decided 2026-12-06) so Objective-C exceptions can be caught. Library code still returns typed errors; `unwrap`/`expect` are allowed only on values proven infallible at that line, with a comment saying why, and never on network, file or FFI results.

**Dependency policy:** `cargo deny` (licences allowlist compatible with GPL-3.0: MIT, Apache-2.0, BSD, Zlib, ISC, MPL-2.0, GPL-3.0, Unicode, OFL for fonts; bans duplicate major versions where avoidable; sources only crates.io), `cargo audit` on every PR and nightly, `Cargo.lock` committed, new dependencies need a line in `docs/dependencies.md` saying why. Mica depends on rquickjs directly (0.15, 2026-11-27) rather than on rustypipe, which pins 0.9.

**Fuzzing (`cargo fuzz`, 10 min per target nightly):** the `fuzz/` crate (outside the workspace) has `hls_filter`, `parse_vtt` and `player_response` since 2026-12-06. Still to add, each a hard requirement in the phase that lands its parser: `rules` (parse + signature check, with the caps above), `sidx` + HLS synthesizer, and the importers (Takeout, FreeTube, NewPipe, `mica-export`). Other parsers are covered by unit tests and recorded fixtures.

---

## 12. Testing and CI

| Layer | Tooling | Scope |
| --- | --- | --- |
| Unit | `cargo test` | Every pure module: parsers, rate limiter (with `tokio::time::pause`), settings, command registry, migrations, importers |
| Recorded responses | `fixtures/yt/<date>/<client>/<case>.json`, replayed through a fake transport in `mica-yt` | Every `YtError` variant has at least one fixture; re-recorded by `cargo xtask record` when the canary fails |
| Live (opt-in) | `cargo test -p mica-yt --features live` | Used by the daily canary only |
| UI | In-process `--self-test` harness (as in Onyx): launches the app with `NSApplicationActivationPolicy::Accessory`, windows offscreen, drives screens through the command registry and walks the `NSAccessibility` tree to assert labels, roles, focus order and no clipped text at 200 % | Every screen in §4 at 3 sizes and 6 palettes |
| Visual | Self-test writes PNGs of each screen; compared against `design/screens/*.png` by a human (and Antigravity, read-only) at phase ends, not pixel-diffed | |
| RAM gate | `cargo xtask gate ram` (below) | §1 budgets |
| Size / start / contrast | `xtask gate size` (dmg bytes), `gate start` (10 cold launches with `open -g -j`, median of process start → first frame logged by the app), `gate contrast` (from tokens) | §1 |

**RAM gate harness.** Reuses the `measure.sh` method: record the `VTDecoderXPCService` PIDs that exist before the run, launch the app with `--gate-play <fixture> --seconds 60` (Accessory policy, offscreen window), and once a second sum the app's footprint and the footprint of each **newly spawned** decoder PID, calling `footprint` **once per PID**. One `footprint` call with several PIDs mis-reports the total (bug found 2026-12-06), so never batch. Peak per scenario is compared to the budget. Scenarios: 1080p60 / 720p30 / audio only on a local HLS fixture (deterministic, served by a localhost test server), the same on live YouTube (nightly), idle Home, and leave-watch-page release.

**CI (GitHub Actions, `macos-15` arm64 runners).** On every PR: fmt, clippy, tests, deny, audit, contrast, size, self-test, start time (as a warning on hosted runners, whose timings vary). Hosted macOS runners are virtual machines and hardware video decode there may differ from a real Mac (**unverified**), so the RAM gate that blocks merges runs on a self-hosted runner on the user's M4 (or locally via `cargo xtask gate ram` before merge while no runner exists), with the hosted run as a smoke check. Nightly: fuzz, live canary, live RAM.

**Welcome film tests.** The self-test launches with `--force-first-launch` (a temporary container path, so real data is untouched) and checks five things:

1. Every scene appears in order and the film ends at setup.
2. Skip (button and Escape) jumps straight to setup at any point.
3. With Reduce Motion simulated (`--reduce-motion`), stills with captions appear, no animation runs and no audio plays.
4. With audio muted in settings or the system muted, no `AVAudioPlayer` is created.
5. The RAM gate records the peak during the film (≤ 60 MB) and the footprint 10 s after setup closes (back to the idle budget). This proves the layers and music are released.

The film window follows the focus-trap rule in §4.

**Test windows never steal focus.** Every test launch uses `open -g -j` or `--self-test` with the Accessory activation policy, windows positioned offscreen, no `activateIgnoringOtherApps`, no `makeKeyAndOrderFront`. This rule goes in every agent brief.

---

## 13. Build, signing, release

- **Bundle:** `cargo build --release` (arm64 only), then `cargo xtask bundle` assembles `Mica.app` (`Contents/MacOS/mica`, `Info.plist` with `LSMinimumSystemVersion 14.0`, `NSPrincipalClass NSApplication`, fonts, icon PNGs, welcome music, `Sparkle.framework` with its XPC services). No Xcode project.
- **Size budget (≤ 15 MB dmg, compressed UDZO/ULFO):** binary ~8–10 MB stripped with LTO and `opt-level="s"` (estimate), Sparkle ~3 MB uncompressed, Inter variable ~0.8 MB, Atkinson Hyperlegible ~0.2 MB, music ~1 MB, icons ~1 MB. Over budget → first cut is icon PNG sizes, then font subsetting.
- **Signing (owner decision 2026-12-06: Mica will never use an Apple Developer account):** one permanent self-signed code-signing certificate ("Mica Release") for the life of the app. There is no notarisation and no path to switch to Developer ID. Every release carries the same designated requirement, which Sparkle, the sandbox container and (in 1.1) Keychain rely on, so the certificate is effectively Mica's identity:
  - Create it once with a 30-year validity (an RSA-3072 or P-256 key) and record its SHA-1 hash in `docs/signing.md`.
  - Back up the key encrypted to two offline places alongside the Sparkle EdDSA key and the rules key. **Losing it would orphan every installed copy.** Users would have to reinstall manually and would lose sandbox-container continuity, with `mica-export` as the only rescue.
  - Never generate a second identity, not even for betas: betas use the same certificate on a separate appcast.
  - Self-signed certificates cannot use Apple's timestamp service in the normal way, so sign with `--timestamp=none` (**unverified**; test in Phase 1). Validity then depends on the certificate's own dates, which is why it gets 30 years.
- **codesign order:** sign inside-out with `codesign --force --options runtime --timestamp=none` and **never `--deep`** (Sparkle's sandboxing guide):
  1. `Sparkle.framework/Versions/B/XPCServices/Installer.xpc`
  2. `Downloader.xpc`, if present (not needed, since we have `network.client`)
  3. `Sparkle.framework/Versions/B/Autoupdate`
  4. `Sparkle.framework/Versions/B/Updater.app`
  5. `Sparkle.framework`
  6. `Mica.app` with `--entitlements Mica.entitlements`

  `xtask sign` then verifies with `codesign --verify --strict --deep` (verify only) and records `spctl --assess` (expected to report "rejected", since Mica is never notarised).
- **First-open approval:** Gatekeeper blocks the first launch of an un-notarised app. On current macOS the user must click Open in the warning, then go to System Settings → Privacy & Security → "Open Anyway" and confirm; right-click → Open no longer bypasses it on macOS 15 and later (**unverified** for 14 vs 15+ differences). The in-app welcome film runs only after this step, so the explanation lives before it:
  - The download page / GitHub README welcome section has numbered steps with screenshots, plus a sentence on why: Mica is free and not notarised by Apple, and the source is public.
  - The `.dmg` window shows a "Read me first" file and its background art shows the same three steps.
  - The welcome film's first setup screen says the approval was a one-time step and that updates install without it again (Sparkle replaces the app in place under the same signature; **unverified** whether Gatekeeper re-prompts after a Sparkle update of an un-notarised app, tested in Phase 3).

  Sparkle updates are verified by EdDSA plus the unchanged self-signed signature.
- **Updates:** Sparkle 2 appcast `appcast.xml` hosted on GitHub Releases in `github.com/mica-app/mica` (feed URL in Info.plist), each item signed with `sign_update` (EdDSA). Release notes from the changelog. Channels: stable and beta (separate appcast).
- **Homebrew cask:** not planned. Homebrew has been tightening rules on casks that fail Gatekeeper (**unverified** current policy), and Mica will never be notarised. A user-maintained tap is possible but is not part of the plan.

---

## 14. Phase 1 spikes (planned Dec 14–20; started early on 2026-12-06), in order

| # | Spike | Pass | Fail → |
| --- | --- | --- | --- |
| 1 | **HLS playback within budget.** Rust binary with objc2 in a **full-screen window on a Retina display with a populated Home in the back stack**. It plays a real YouTube `web_safari` HLS master, filtered to H.264 via the resource loader. On entering Watch the image cache is evicted and back-stack controllers released. Measure with the gate harness at 1080p30, 1080p60 (report only), 720p30 and audio only. Try forward buffers of 5, 10 and 20 s, and thumbnail decode at 1×, 1.5× and 2× | 1080p30 ≤ 100 MB peak over 60 s with no stalls on a 50 Mbps link; 720p30 ≤ 65 MB; audio only ≤ 30 MB and no decoder process; footprint back to the idle budget within 10 s of leaving Watch; Home at 1.5× decode within the 40 MB idle budget | Lower the buffer; drop resource-loader filtering and use `preferredMaximumResolution` only; if still over, report the numbers to the owner before Phase 2 |
| 2 | **objc2 coverage for AVKit, PiP, Now Playing.** Covers: manual `AVPictureInPictureController` on our `AVPlayerLayer`; `MPRemoteCommandCenter` + media keys; `AVRoutePickerView` + AirPlay of a resource-loader item; `MTAudioProcessingTap` on a **local file** (for volume boost on downloads); boundary observers from Rust blocks; `canPlayFastForward` on real YouTube HLS | All work from Rust with no Swift/ObjC shim, or with a shim under 200 lines | Write the missing parts as a small ObjC file compiled by `cc` in `mica-media/build.rs`; document which APIs |
| 3 | **Own Innertube client + JS strategy** (start of the extraction track). Covers: `mica-yt::innertube` with the `web_safari` and `android_vr` player calls and search, forked from rustypipe where it still works; deobfuscation forked onto rquickjs 0.15; fixtures recorded for every error class; QuickJS peak measured | 20 canary videos play via route 1 or 2; search works; deobfuscation peak ≤ 16 MB and released; fixtures for all `YtError` variants | Narrow 1.0 to what passes and report to the orchestrator; never re-add a rustypipe crate dependency as a shortcut |
| 4 | **AVFoundation MP4 mux with metadata.** Join itag 299 + 140 parts into MP4 with title, artist, date, artwork, chapters, `tx3g` subtitles; join AV1 4K into MP4; check playback in QuickTime and IINA/VLC | MP4 opens everywhere with metadata and artwork; chapters visible in QuickTime; join of a 1 h video under 10 s and under 40 MB extra RAM. 4K is **best effort** and not a pass condition | Chapters → `.m4v`; subtitles → sidecar `.srt` only; 4K hidden in the quality menu until it works |

The rest of Phase 1 (window and sidebar, SQLite, settings, CI with all gates) runs in parallel with the spikes; nothing in Phase 2 starts on a track whose spike failed without a recorded decision.

---

## 15. Risks and open technical decisions

| # | Risk or decision | Recommendation |
| --- | --- | --- |
| 1 | 1080p60 HLS cannot fit 90 MB: the decoder alone used 70 MB, and the network buffer and UI live in-process | Superseded 2026-12-07: gate raised to 100 MB and the default is the video's own frame rate (1080p60 for 60 fps uploads), gated; 1080p60 from real YouTube still to be measured |
| 2 | Idle 35 MB vs thumbnail memory (~15 MB for a full Home at 2× Retina, 32-bit) | Decode at 1.5×, 16:9 sources, 12 MB LRU cap; idle definition fixed by the owner (§1) |
| 3 | YouTube removes token-free routes (PO tokens / SABR everywhere) | Canary + signed rules to switch clients quickly; in-process BotGuard via QuickJS as a 1.x decision only if forced. No yt-dlp (cut) |
| 4 | rustypipe is effectively unmaintained: last release 2025-04-23, last code change 2025-06-18 (the 2026-08-03 commit is a licence-id change), CI failing, Renovate disabled | Own the Innertube client in `mica-yt` from day one, forking rustypipe modules where useful (extraction track, §6) |
| 5 | QuickJS in-process vs helper | In-process with memory limit, timeout and no host functions (§3); revisit only on a gate miss or CVE |
| 6 | Volume boost is impossible on HLS with AVPlayer (Apple docs: audio mix not supported for HLS) | Decided: downloaded/offline files only, hidden for streams (§7) |
| 7 | AirPlay with a resource-loader item | Rebuild the item from the plain HTTPS master when an AirPlay route is picked |
| 8 | yt-dlp cannot run inside the sandbox (likely) | Cut from 1.0; remove the Advanced row from the prototype and `DESIGN.md` |
| 9 | Never notarised (owner: no Apple Developer account, ever) | First launch needs System Settings → Open Anyway, explained on the download page, in the `.dmg` and in the welcome setup; no Homebrew cask; one permanent self-signed certificate whose loss would orphan installs, so the key is backed up twice offline (§13) |
| 10 | Memory meter cannot see the decoder process under sandbox | Show Mica's own footprint, labelled "Mica app memory, not including the system video decoder"; the gate harness covers the total |
| 11 | Hosted CI runners may not reflect hardware decode | Self-hosted runner on the M4 for the blocking RAM gate |
| 12 | Settings layout | Decided: separate window like System Settings (§4); `DESIGN.md` and the prototype need updating |
| 13 | AV1/VP9 4K mux | Best effort (owner): ship if spike 4 or Phase 2 makes it work, otherwise hidden in the menu |
| 14 | Commit attribution | Decided: no Claude credit in Mica commits or PRs (§16) |

---

## 16. Agent workflow

- **One orchestrator** (Opus) owns this plan, the schedule, merges to `main` and the gates. It reads the shared Linear memory doc and the repo doc ("Repo: mica") before work and records decisions there.
- **Parallel agents per track** in cmux panes (Sonnet for bulk work, never Fable unless the user asks), one git worktree and branch each. Phase 1: spikes 1–4 + foundations, with the **extraction track** (own Innertube client, spike 3 onward) continuing into Phase 2 as its own agent. Phase 2: four UI tracks plus extraction — browse (Home, Subscriptions, Search, Channel, Explore, sidebar), watch (player, Watch page, Shorts, PiP, Now Playing, add-ons), downloads (engine, mux, Downloads screen, folder access), input (commands, menus, ⌘K, shortcuts, accessibility). Each brief includes: the relevant sections of this file, the gate it must not break, "test windows never steal focus" (§12), and "report anything important back".
- **Light builds when the user is on the Mac**; heavy jobs (fuzz, RAM gate) when the user is away, following the Onyx helper budget (max 3 helpers).
- **Review:** the orchestrator reviews every change itself before merge (no CodeRabbit, owner decision 2026-12-06); findings fixed or answered, never ignored. Every limitation found in a report is an open bug and is fixed before a build is handed over.
- **Commits and PRs:** plain messages, with **no `Co-Authored-By` lines and no "Generated with Claude" lines** in commits or PR descriptions. This is confirmed by the owner on 2026-12-06 and overrides any default attribution reminder. It goes in every agent brief and in `AGENTS.md`.
- **Antigravity** (Google's agent IDE) is a **read-only design reviewer**: it looks at screenshots and the prototype and leaves comments; it never edits code, commits or runs builds. `AGENTS.md` in the repo must say so in its first lines, alongside the build, test and gate commands.

---

## 17. Crash handling

- **Rust panics:** release builds use `panic = "unwind"` (decided 2026-12-06; costs about 0.25 MB on the probe binary, 1,223,328 → 1,472,176 bytes). A panic hook appends the message, thread name and a short backtrace to `error_log` and `Library/Logs/Mica/crash.log`. A panic must never unwind into an Objective-C frame: every Rust function that Objective-C calls back into (`define_class!` methods, blocks passed to AppKit/AVFoundation, dispatch callbacks) wraps its body in `std::panic::catch_unwind`, logs, and aborts the process on a caught panic (so behaviour matches abort, without undefined behaviour).
- **Objective-C exceptions:** AppKit and AVFoundation can raise `NSException`, and an exception unwinding into Rust is undefined behaviour unless caught. Calls documented to throw (KVO setup, `AVAssetWriter` inputs, `NSKeyedUnarchiver`, collection-view batch updates) go through `objc2::exception::catch` (feature `exception`) at the FFI boundary; a caught exception becomes a Rust `Err`, logged and shown as the relevant error state. Precondition checks stay as a first line of defence. Verified 2026-12-06: `crates/mica-media/src/lib.rs` test `objc_exception_becomes_err` passes in debug and release.
- **Hangs:** a main-thread watchdog on the runtime pings the main queue every 2 s. Three missed pings write a "main thread stalled" entry with the current route.
- **Reports:** no crash uploader (no telemetry). macOS writes its own `.ips` reports to `~/Library/Logs/DiagnosticReports/` (Mica-*.ips). Help → "Report a problem" opens that folder and the error log, and "Copy for bug report" bundles the last 50 log rows with the app and macOS versions. The GitHub issue template asks for the `.ips` file. Release builds keep a `.dSYM` per version, attached to the GitHub Release, so the maintainers can symbolicate.

## 18. Localisation

- **1.0 ships in English**, built so that adding languages needs no code change.
- **Strings:** all user-facing text lives in `mica-app/strings/en.ftl` (Fluent, via the `fluent-bundle` crate; licence and size to check, **unverified**) or in Apple `.strings` files read with `NSBundle.localizedString`. Pick one in Phase 1; Fluent is recommended because plurals are handled in the string file. No string literals in view code; a CI grep enforces it. Sentence case per `DESIGN.md`.
- **Formatters:** numbers, view counts ("1.2M views"), durations, dates and relative ages ("3 days ago") come from Foundation formatters for the user's locale: `NSNumberFormatter` with compact style where available, `NSDateComponentsFormatter`, `NSRelativeDateTimeFormatter` and `NSByteCountFormatter` for download sizes. YouTube's preformatted strings are not shown.
- **YouTube locale:** Innertube requests send `hl` (UI language) and `gl` (region) from the system locale by default, both overridable in Settings → General. This also drives Trending and Explore content. RSS needs neither.
- **Layout:** Auto Layout with leading/trailing constraints only, so right-to-left languages mirror for free. The self-test runs once with a pseudo-locale (accented and 40 % longer strings) to catch clipping.

## 19. Legal

- **Licence:** the whole app is GPL-3.0, so source is published with every release. Forked rustypipe modules keep their GPL-3.0 headers and attribution.
- **Takedown plan:** YouTube clients have received DMCA notices on GitHub before (youtube-dl in 2020, later reinstated). Mica therefore:
  - mirrors the repository and release assets to Codeberg on every tag;
  - keeps the Sparkle appcast URL on a domain Mica controls, which redirects to GitHub Releases, so the feed can be moved without an app update (domain to choose, **open item**);
  - publishes the signed rules from both hosts.

  Mica avoids anything that circumvents DRM. It never touches DRM'd formats, which is one more reason `tv` without cookies is out.
- **Name:** Microsoft calls one of its Windows 11 design materials "Mica". It is a material name, not a product, and a different platform, but it shares search results. Before the public beta, run a trademark search (USPTO/EUIPO, software class 9) for "Mica" and settle the final name and the `mica-app` organisation; this is an **open item** for the owner. Never use YouTube's name or marks in the app name or icon.
- **Fonts:** Inter and Atkinson Hyperlegible are under the SIL Open Font License 1.1. The OFL text and copyright notices ship in `Contents/Resources/Licenses/` and appear in About → Acknowledgements. The fonts are not sold separately and keep their reserved names.
- **Data and API licences:** SponsorBlock data is CC BY-NC-SA 4.0. Mica is non-commercial and shows attribution in the Add-ons pane and About. RYD and DeArrow are credited in the same places.
- **Welcome music:** the ~1 MB track must be original or properly licensed. If it is generated, record the tool, its terms (commercial and redistribution use allowed, no claims on output) and the prompt in `assets/music/LICENSE.md`. Release it under CC BY 4.0 or CC0 so it can ship inside a GPL app. No track ships without that file.
- **Third-party notices:** `cargo about` generates `THIRD_PARTY_LICENSES.html` from `Cargo.lock` at bundle time (Sparkle's licence included), shown in About.

## 20. Owner decisions (2026-12-06)

| Topic | Decision | Where |
| --- | --- | --- |
| Default quality and RAM gate | 1080p at the video's own frame rate (60 fps stays 60; changed from 1080p30 on 2026-12-07), gated at ≤ 100 MB for 30 and 60 fps. Battery saver may cap at 30 fps, which lowers 60 fps uploads to 480p, so it is opt-in | §1, §7, §9, §14 |
| Apple Developer account | Never; one permanent self-signed certificate for the life of the app; the download page, `.dmg` and welcome setup explain first-open approval | §5, §13, §15 |
| Welcome film | Kept in 1.0; memory is transient and released after setup; tested per §12 | §4, §12 |
| Mini player | Cut from 1.0 | §4, §7 |
| Saved setups | Cut from 1.0 (`setup` table and export field removed) | §4, §5, §10 |
| Automatic PiP | Cut from 1.0; the manual PiP button stays | §7 |
| Volume boost | Downloaded and offline files only; hidden for streams | §7 |
| Speed | 0.25–2× guaranteed; up to 4× only when `canPlayFastForward` is true | §7 |
| Accent icon variants | Kept as planned | §10 |
| DeArrow | Kept, opt-in | §10 |
| 4K download muxing | Kept as best effort | §8, §14 |
| yt-dlp fallback, `tv` route | Cut from 1.0 (technical) | §6 |
| Commit attribution | No Claude credit (`Co-Authored-By` or "Generated with Claude") in commits or PRs | §16 |
| Idle gate definition | Home open, first screen of thumbnails loaded, 60 s after launch, no video loaded, window 1440 × 900 | §1 |
| Settings | Separate window like System Settings: 8 panes with coloured icon tiles, search across all settings, 900 × 660 default, size remembered, ⌘, | §4 |
| RAM gates raised | Idle 40 MB, 1080p30 100 MB, 720p30 65 MB, audio only 30 MB (from 35/90/45/25; 720p measured 51–53 MB) | §1 |
| Upscaling and frame interpolation (owner, 2026-12-07) | Two opt-in toggles in Settings > Playback, each with a plain warning that it uses more memory and battery and showing the extra memory: "Sharpen lower-resolution videos" (upscale to the window's size only when the video is below it; MetalFX spatial first, VideoToolbox super resolution if worth it) and "Smooth motion" (frame interpolation to 60 fps for 24–30 fps videos; warns about the soap-opera look on films). Built GPU-only: IOSurface/Metal end to end, YUV frames, a 2–3 frame pool, paused when the window is hidden. Estimates (unmeasured): +30–100 MB upscaling, +20–60 MB interpolation. Release: **1.0** (owner, 2026-12-07); built in the Phase 2 player track; accepted risk: about a week of schedule. **Built 2026-12-19 (`picture.rs`):** an `AVPlayerItemVideoOutput` (420v IOSurface frames) feeds `VTLowLatencySuperResolutionScaler` and `VTLowLatencyFrameInterpolation` on macOS 26+, or MetalFX spatial scaling after a VideoToolbox YUV-to-BGRA copy on older systems; the result is an IOSurface set as the contents of a layer over the player's own picture. Smooth motion is hidden below macOS 26. Measured on M4/macOS 27 (app + decoder): Sharpen +7 MB at 360p, +12 MB at 480p; Smooth motion +21 MB at 720p (3 interpolated frames, 60 fps from 24), +49 MB at 1080p (1 interpolated frame, 48 fps from 24, 17 ms per pair) | §7 |
| Memory ceiling for optional features (owner, 2026-12-07) | Any combination of opt-in features (4K, upscaling, interpolation, downloads running) must stay under **500 MB** total (app + decoder + helpers). The normal gates (40/100/65/30 MB) stay for the default experience. Plus a dedicated optimisation pass aiming below the gates, not just under them | §1 |
| Added to 1.0 (owner, 2026-12-07) | Hidden-window audio only, battery/idle behaviour, instant feel, disk caps, sleep timer, per-channel playback settings, word filters, viewing stats and limits, Takeout watch-history import, transcript search, on-device caption translation, Shortcuts and Spotlight, read-only live chat, Handoff (tracked in docs/review-followups.md). Chromecast: no | §4–§10 |
| 1440p and 4K playback (2026-12-07) | In 1.0, offered in the quality menu (not the default) when the display is larger than 1080p and the Mac decodes the format in hardware. Likely only AV1 variants of the HLS master on Macs with AV1 decoding (M3 and later; spike 4 found AV1 4K playable and VP9 4K not on M4); M1/M2 stay at 1080p60. Exempt from the 100 MB gate because the user chooses it, but measured and reported | §1, §7 |
| Live streams and new-upload alerts (2026-12-07) | In 1.0: live playback proven through the HLS route (including seeking back in the DVR window) and covered by the nightly live set; local macOS notifications when a subscribed channel with `notify` on uploads, from the RSS refresh. Read-only live chat was added to 1.0 later the same day (row above) | §6, §7, §10 |
| Deferred by owner (2026-12-07) | Made-for-kids playback (open bug from spike 3) and per-screen accessibility were offered for 1.0 and not chosen: made-for-kids stays a tracked open bug with a clear block screen; VoiceOver and keyboard work stays in Phase 5 | §6, §4 |
| Website | A static download site (what Mica does, screenshots, the intro film, download, install and first-open steps, FAQ) on GitHub Pages; built near 1.0 (owner: later), ships with 1.0. Not a browser version of the client | §15 |
| Platforms | Mac only for 1.0. Windows later, after Mac 1.0: shares mica-yt, mica-store and the download logic; needs its own interface and video player | §2 |
| Gates and minimum macOS (owner delegated, 2026-12-07) | 1080p60 gate 140 MB, 24–30 fps gate 100 MB (§1). Minimum macOS stays **14 (Sonoma)**: everything core works there. Features needing a newer macOS appear only where they work and are hidden elsewhere with no broken buttons: Smooth motion and on-device caption translation need macOS 26; Sharpen uses MetalFX with a YUV-to-RGB step on 14+ | §1, §13 |
| Curated 1.0 additions from the round 1 review (owner delegated, 2026-12-07) | Stable volume (YouTube's loudness tags drive `AVPlayer.volume`; on by default), "1080p Enhanced bitrate" as a quality-menu item, link intake (paste anywhere, drag a URL, `mica://`, Services), hold Space for 2×, full SponsorBlock categories behind a "More categories" disclosure (default stays sponsor only), copy text from video (Vision), study bookmarks with Markdown export, OPML import and export. **1.1:** most-replayed graph, multiview, silence skip, community posts, external-display dim | §7, §10 |
| Product organisation rules (owner delegated, 2026-12-07) | §21: five homes only, no new sidebar destinations, quiet defaults, progressive disclosure | §21 |
| Round 2 review, Gemini (2026-12-07) | 14 findings G-1 to G-14 tracked in `docs/review-followups.md` as **unverified** (read from the code, not measured; Gemini could not run its tests). Reports in `docs/reviews/`. Suggested order: correctness first (G-14 remote-command leak, G-8 request timeouts, G-5 thumbnail sizes, G-12 intro under Reduce Motion), then the biggest memory and energy items (G-1 resolution cap to the player's real size, G-2 AirPlay scan gating, G-3 thumbnail limits, G-4 and G-6), then startup, disk and mux polish (G-7, G-9, G-10, G-11, G-13). Each is measured before it is accepted | §6, §7, §9 |
| Build order revised: UI first (owner, 2026-12-08) | Build the foundation and the whole navigable UI first, with no video playback, no upscaling and no downloads, so the owner can judge navigation, the first-run intro and the launch animation. Spec and acceptance list: `docs/ui-build-1.md`. Playback, downloads, add-ons and the premium picture features follow after the owner has tested. The first-run intro is hosted from `design/welcome.html` in a `WKWebView` as an interim (no network, destroyed on close, the 60 MB intro gate waived for the interim; native rebuild tracked). A launch animation plays on every launch (Off, Quick default, Cinematic): an owner exception to the no-splash rule, never delaying boot. The player and download work continue on their branches meanwhile | §4, §9, §14 |
| Gemini feature list F-12 to F-28, sorted by the orchestrator under the owner's delegation (2026-12-08) | **1.0, quiet (Settings toggle, shortcut or an existing screen; no new sidebar item):** Thin mode (no thumbnails; saves 10–15 MB and bandwidth), preferred-speed toggle on G, E and Q triage keys on Subscriptions, save queue as playlist, hide unplayable members-only videos, hide view and like counts, exact upload dates, ratio bar under the dislike toggle, Stats HUD (shortcut and ⌘K only), audio-description track preference (part of the audio track picker), SponsorBlock `chapter` category under More categories, pinch-to-zoom and zoom-to-fill on the player (stretch: 1.1 if the schedule slips). **1.1:** native window tabs (needs a proven single-player pause), filmstrip zoom scrubber, multi-select batch actions and playlist sort, search and dedupe, DeArrow Casual mode, Touch ID lock for daily limits, cinema dim of other displays. **Rejected:** subscription topic groups (owner rejected groups earlier), ambient glow (DESIGN.md bans glow; costs energy), AirPods Spatial Audio toggle (a system setting an app cannot switch), "Made with AI" filter and channel-trailer hiding (data not shown to exist), 0.05× speed steps, full-video sponsor badges on thumbnails (a lookup per thumbnail). **Already planned:** content region (hl/gl in General), queue persistence, stop after this video (sleep timer). All unverified for Apple API and YouTube data availability until built | §7, §10, §21 |
| One-way YouTube sync in 1.0 (owner, 2026-12-19) | After an import the person may opt in to keeping Mica up to date with their YouTube account: Mica keeps only the Google session (never a password) in the macOS Keychain, per profile, and reads new history, subscriptions, Watch later and recommendations at launch and every 6 hours in a hidden, torn-down web view. Read-only: Mica never writes to YouTube. Off by default; Settings has Sync now and Sign out and forget. Two-way sync stays out of 1.0 | §5, §11 |
| Build order | Native Mac app directly (owner, 2026-12-07). A web version and a browser extension were both considered and dropped: the extension loses low memory, full downloads, AirPlay and the native feel, and a hosted site needs paid servers YouTube blocks. Windows gets its own standalone app after Mac 1.0. The mica-yt feed parsing written for the web version (browse, next, comments, channel, chapters) is kept for the app | §2, §19 |

`DESIGN.md` and the prototype still show the cut items: the mini-player row in the player menu, saved setups in Customize, auto-PiP in Settings, the yt-dlp row in Advanced, the boost slider on streams, and Settings as an in-content screen instead of its own window. They need a matching update in a separate change.


## 21. Product organisation rules (2026-12-07)

The owner asked that Mica stay easy to understand however many features it gains. These rules bind every screen and every new feature.

1. **Five homes only:** the sidebar (destinations), the player menu, Settings (8 panes with search across all settings), the ⌘K command bar, and right-click menus. Every feature lives in exactly one home and is findable from ⌘K and Settings search. **No new sidebar destinations in 1.0.**
2. **Quiet defaults.** New features are off unless they are invisible conveniences (stable volume, hold Space for 2×, link intake). Anything with a visible cost is off.
3. **Progressive disclosure.** Advanced options sit behind "More" or a disclosure. A Settings group shows at most 7 rows before "Show more". The player menu has at most 8 top-level items; quality, speed, captions and audio are submenus.
4. **One-line rule.** A feature most people would not understand in five seconds gets one plain line in Settings and no other UI.
5. **Teaching budget.** The first-run walkthrough teaches at most 6 things. A release's "What's new" sheet lists at most 3.
6. **Audit before 1.0.** Count interactive elements per screen and items per menu; any screen above 12 above the fold, or menu above 8, needs a written reason or a cut.

---

## Sources opened on 2026-12-06

- rustypipe on crates.io: https://crates.io/api/v1/crates/rustypipe (0.11.4, 2025-04-23, GPL-3.0)
- rustypipe docs: https://docs.rs/rustypipe/latest/rustypipe/ (features, PO token via `rustypipe-botguard`, `rss` feature)
- rustypipe repository: https://codeberg.org/ThetaDev/rustypipe (last commit 2026-08-03 is a licence-id change; last code change 2025-06-18 per review; CI failing)
- rustypipe Cargo.toml: https://codeberg.org/ThetaDev/rustypipe/raw/branch/main/Cargo.toml (rquickjs 0.9, reqwest 0.12, tokio)
- yt-dlp PO Token Guide: https://github.com/yt-dlp/yt-dlp/wiki/PO-Token-Guide
- rquickjs: https://crates.io/api/v1/crates/rquickjs (0.15.0, 2026-11-27, MIT)
- objc2-av-kit: https://crates.io/api/v1/crates/objc2-av-kit and features https://docs.rs/crate/objc2-av-kit/latest/features (0.3.2; AVPictureInPictureController, AVPlayerView, AVRoutePickerView features)
- objc2-media-player: https://crates.io/api/v1/crates/objc2-media-player (0.3.2)
- objc2-av-foundation: https://crates.io/api/v1/crates/objc2-av-foundation (0.3.2)
- objc2-app-kit: https://crates.io/api/v1/crates/objc2-app-kit (0.3.2)
- objc2-image-io: https://crates.io/api/v1/crates/objc2-image-io (0.3.2)
- dispatch2: https://crates.io/api/v1/crates/dispatch2 (0.3.1, 2026-02-26)
- rusqlite: https://crates.io/api/v1/crates/rusqlite (0.43.0, 2026-11-15, MIT, `bundled` feature)
- SponsorBlock API docs: https://wiki.sponsor.ajay.app/w/API_Docs
- Sparkle: https://github.com/sparkle-project/Sparkle and sandboxing guide https://sparkle-project.org/documentation/sandboxing/
- Return YouTube Dislike API: https://returnyoutubedislikeapi.com/swagger/index.html (page did not render; endpoint unverified)
- Apple, `AVPlayerItem.audioMix`: https://developer.apple.com/documentation/avfoundation/avplayeritem/audiomix (not supported for HLS)
- Apple, `AVPlayerItem.canPlayFastForward`: https://developer.apple.com/documentation/avfoundation/avplayeritem/canplayfastforward (rates above 2.0)
- Apple, `AVPictureInPictureController.startPictureInPicture()`: https://developer.apple.com/documentation/avkit/avpictureinpicturecontroller/startpictureinpicture() (macOS 10.15+, no gesture requirement stated)
