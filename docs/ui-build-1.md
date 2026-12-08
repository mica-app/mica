# UI build 1: foundation and navigation, no playback

Owner decision, 2026-12-08. The owner wants a build they can install to judge whether Mica is easy to navigate, to see the first-run intro, and to see a launch animation. No video plays in this build. This replaces the earlier slice order; playback, downloads and the premium picture features come after the owner has tested navigation.

## In scope

**Foundation** (technical plan §2–§5, §11): `mica-core` (runtime, `Http` with the host allowlist and body caps, typed settings, command registry), `mica-store` (SQLite, migrations, the tables below), design tokens generated from `DESIGN.md` with a build-time contrast check, theme engine (6 palettes, accent, font, density), `xtask` gates for contrast, size and start.

**Screens, all in AppKit, layout from `design/mica.html` (the source of truth):** window with sidebar (full and 72 pt rail), top bar and search with suggestions, Home, Search, Channel, Subscriptions, Explore, Shorts (grid only, no player), History, Playlists and a playlist, Watch later, Downloads (empty state), Help (replay intro, shortcuts, error log), Settings (its own window, 8 panes, search across all settings), Customize drawer, the ⌘K command bar, block and error screens, the memory meter in the sidebar footer.

**Watch page without playback:** title, channel row, action pills, description with chapters, comments, Up next. Where the player goes, show the thumbnail and one line: "Playback arrives in the next build". It is a real screen so navigation can be judged.

**Data:** real YouTube data from `mica-yt` (search, channel, topic channels, comments, related). Home is the latest from local subscriptions, else the five topic channels (plan §6, `W-6`: topic channels use Innertube browse cached in SQLite, not RSS). Subscriptions, history, playlists and settings live in SQLite. Importers: Google Takeout `subscriptions.csv` and OPML (pure functions, shown as counts before anything is written).

**SQLite tables for this build:** `setting`, `shortcut`, `channel`, `subscription`, `video`, `feed_item`, `progress`, `history` (+ FTS5), `playlist`, `playlist_item`, `queue_item`, `blocked_channel`, `hidden_video`, `search_history`, `http_cache` (capped), `error_log`.

## Out of scope for this build

Video playback, picture in picture, AirPlay, downloads, Sharpen, Smooth motion, 1440p and 4K, SponsorBlock and other add-ons that need playback, live streams, new-upload notifications, the quiet extras that need playback.

## Launch animation (every launch)

A short branded moment, like Opera's startup animation, shown while the app really boots. Owner exception to the "no splash screen" brand rule.

- **Setting** (Settings → General, "Launch animation"): **Off**, **Quick** (default), **Cinematic**.
- **Quick:** the Mica mark (six petals and the amber core) assembles in the window the moment the process starts (target < 100 ms to first draw), holds until Home is ready, minimum 0.6 s, then dissolves into Home. Typical 0.6–1.0 s.
- **Cinematic:** about 2.5 s with the same mark and a soft sound. Any key or click skips it.
- It is the real window, not a separate splash window. It never delays the app: boot work runs in parallel, and the animation ends when Home content is ready (plus the minimum).
- Reduce Motion: a still mark that fades. No animation, no sound.
- Never shown on the first launch (the intro plays instead).
- Native Core Animation, no web view. Transient memory released after it ends; it must not push idle above 40 MB.
- The cold-start gate (< 0.5 s) is measured to Home content ready, and the animation's minimum hold is reported separately.

## First-run intro

Interim, to get it in front of the owner early: host the bundled `design/welcome.html` in a `WKWebView` in its own window on first launch, replayable from Help. Requirements:
- No network. Bundle the Inter font locally (the HTML currently links Google Fonts; remove that), and deny every non-file request.
- The choices (layout preset, theme, appearance, accent, Shorts, toggles, import choice) go to Rust through a `WKScriptMessageHandler` as JSON and are written to settings. The Takeout import opens a native file panel.
- The web view and its processes are destroyed when the intro closes; measure and record the transient peak and the idle footprint afterwards (≤ 40 MB).
- The 60 MB intro gate is waived for this interim. A native rebuild stays on the 1.0 list (`docs/review-followups.md`). Plan §21 limits the intro to teaching at most 6 things; reconcile the scenes when porting.

## Controls for features that arrive later (no dead buttons)

Anything that needs video or a later feature must be honest, never silent:
- The control is shown dimmed with one plain line saying when it arrives ("Arrives with playback", "Arrives with downloads"). It never looks clickable and does nothing.
- Settings rows for those features exist and save their values (so the owner can judge the Settings layout and search), each marked the same way. They are found by Settings search and ⌘K like any other.
- Buttons on cards and the Watch page for playback, Download, picture in picture, AirPlay, quality, speed and captions follow the same rule. The Continue watching row appears only once there is progress, so it stays hidden in this build.
- Display-only add-on data (dislike counts, DeArrow titles and thumbnails) may show if the foundation lands in time; SponsorBlock and anything that acts on playback stays inactive.

## Accessibility as built (not saved for the end)

Every control has a label and role; arrow keys move in grids; Tab order per screen; visible focus ring; announcements for toasts and errors; Reduce Motion and Reduce Transparency honoured. Plan §4 describes each pattern.

## Gates for this build

Idle ≤ 40 MB with the first screen of thumbnails (after the intro is closed); cold start < 0.5 s to Home content; `xtask gate contrast` green; `cargo test`, clippy `-D warnings`, fmt, deny green. Reviewer findings that apply: O-3 (BGRA IOSurface thumbnails), O-6 (CGPath icons), G-3 (thumbnail concurrency and generation), E-4 (minimum window 720 × 480), E-7 (autoreleasepool, catch_unwind), E-5 (contrast), W-9 (downloads folder).

## What the owner will test (acceptance)

1. Install, first open, the intro, then Home.
2. Launch animation: each of Off, Quick, Cinematic; Reduce Motion.
3. Move between every sidebar item and back (⌘[ and ⌘], mouse buttons, swipe).
4. Search with suggestions, filters, open a channel and a video page.
5. Subscribe, import a Takeout file, see the Subscriptions screen and "all caught up".
6. Add to Watch later and a playlist; open History; hide a channel.
7. ⌘K: reach any screen or setting by typing.
8. Settings window: search for a setting, change a theme, accent and layout and see it apply at once.
9. Keyboard only, and VoiceOver on Home, Search and Settings.
10. Resize from full screen down to the minimum window.

## Tracks and helpers

1. **Foundation** (`mica-core`, `mica-store`, tokens, gates).
2. **Window and screens** (`mica-app`), built against the foundation's traits with in-memory stubs until the foundation lands.
3. **Intro and launch animation** (starts when a helper slot is free).
