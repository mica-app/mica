# Product

<!-- impeccable:product-schema 1 -->

## Platform

macos (native AppKit through objc2; not a web view). Closest shipped guidance: Apple Human Interface Guidelines for macOS.

## Stack

Rust core, AppKit UI through the objc2 crates, AVPlayer for playback, SQLite for local data. Decided in the plan (see Evidence on Hand).

## Users

Designed around four groups, all confirmed 2026-12-06:

- **Heavy watchers:** hours a day on YouTube; want it fast, ad-free, keyboard-driven and comfortable over long sessions.
- **Background listeners:** music, podcasts and talks while working; audio-only, queue and menu-bar control matter most.
- **Learners:** tutorials, lectures, courses; transcripts, chapters, speed and precise seeking matter most.
- **Privacy-minded people:** YouTube without tracking or an account; trust and clarity matter most.

Main watching situations to design the best moments for: lean-back long videos (theatre and full screen), quick browsing and triage of the feed, and focused study. Side-by-side watching while working is supported (picture in picture; the mini player was cut from 1.0) but is not a lead moment.

## Product Purpose

Mica is a free, native Mac app for browsing and watching YouTube that uses a fraction of a browser's memory (measured 84–89 MB playing 1080p and 15–41 MB idle on an Apple M4, video decoder included; a browser tab is roughly 500 MB–1 GB, not yet measured with the same method) and includes what YouTube Premium charges for plus the add-ons people install separately. Success: people stop opening YouTube in a browser and enjoy using Mica more than the original.

## Positioning

The only native macOS YouTube client built for near-zero RAM, with no account, no tracking and no ads, where Premium features and the usual extensions are built in and everything about the look, layout and behaviour can be shaped to the person.

## Operating Context

- Used for hours at a time, often in full screen or theatre, and for quick feed triage several times a day.
- Keyboard-heavy users; a ⌘K command bar and rebindable shortcuts are core.
- Network failures and YouTube blocking are normal operating conditions, not edge cases.
- Antigravity (Google's agent IDE) is used only to review designs and screenshots; Claude designs and builds.

## Capabilities and Constraints

- Version 1.0 scope: the plan doc's feature set plus everything added since (docs/technical-plan.md §20 and docs/review-followups.md).
- RAM budgets are release gates: about 45 MB idle, 130 MB or less playing 1080p at 24–30 fps and 180 MB or less at 60 fps (the video's own frame rate), 85 MB at 720p30, 40 MB audio-only, and no growth over a long video (raised by the owner, 2026-12-09).
- Default playback is 1080p at the video's own frame rate (60 fps stays 60). 1440p and 4K are a quality-menu choice on large displays where the Mac decodes them in hardware (likely AV1, M3 and later). Optional Sharpen (upscaling) and Smooth motion (frame interpolation) toggles ship in 1.0. Any mix of optional features stays under 500 MB.
- No account in 1.0. iCloud sync and an optional Connect YouTube account come in 1.1.
- Customization covers look, layout and behaviour. Automation rules are not a 1.0 goal.
- Must not resemble YouTube: no YouTube name, red, play-button mark or look-alike layout.
- No Apple Developer account, ever (owner decision): one permanent self-signed certificate; first open needs approval in System Settings, explained on the download page and in the .dmg.

## Brand Commitments

- Name: Mica, after the mineral that splits into thin, light sheets. Sibling to the user's Onyx browser.
- Sentence case everywhere; plain, specific copy.
- Binding colour exclusions: no pink, rose, blush, magenta, salmon or peach (including tints), no purple or indigo, no red.
- Binding type constraints: Inter variable with the optical-size axis, tight negative tracking on headings, at most two weights, no monospace in the UI.
- Layout reference for Mica (2026-12-06, overrides the earlier Linear reference for this app): YouTube's familiar layout and conventions (top search, sidebar order, 3x3 grid then a Shorts row, watch page with Up next). The user rejected extra concepts such as subscription groups: keep it easy for playing. Identity comes from colour, logo and icons, never YouTube's red or marks.
- Default theme: Cinema (blue-black #111417, screen white #E9ECEE, amber #E8A33D). Default app icon: Reel-less.
- No fake loaders; busy states on slow actions instead. **Owner exception, 2026-12-08:** a short branded launch animation on every launch (Off, Quick by default, Cinematic), shown only while the app really boots and never delaying it; spec in docs/ui-build-1.md. Light and dark themes, following the system first, choice saved, no flash.
- Deliberate exception, requested 2026-12-06 and reworked 2026-12-07: an interactive cinematic setup walkthrough on first launch only (design/welcome.html: living background, generated music, real choices with live previews, try-it scenes), always skippable, replayable from Help, calm under Reduce Motion, 60 fps on Retina.
- The app icon is customizable: several designs plus accent-following variants (Dock icon only; the Finder icon stays default).

## Evidence on Hand

- Plan doc: https://claude.ai/artifact/UaPAxURAw8rji4p3yBQLdS (Mica: end-to-end plan).
- RAM measurements and test player: `lowplay.swift`, `measure.sh`, `results.txt` in this folder (2026-12-06, Apple M4).
- Feature research from two agents (FreeTube, NewPipe, Piped, Yattee, Grayjay trackers), summarised in the plan doc.
- Logo, app icons (design/icons), the clickable prototype (design/mica.html), 54 screenshots (design/screens) and the intro exist. No testimonials or users yet; do not invent any.

## Product Principles

1. **Light by design:** every feature earns its memory; the RAM budget is a product feature, not an engineering detail.
2. **Yours to shape:** look, layout and behaviour bend to the person, with sensible defaults so nobody has to configure anything.
3. **Nothing leaves the Mac:** no account, no tracking; anything that would share data is opt-in and explained.
4. **Honest when things break:** YouTube blocks and failures get plain explanations and a next step, never a blank or broken screen.
5. **Delight in the details:** small, unexpected conveniences people did not know they needed.

## Accessibility & Inclusion

WCAG 2.2 AA and Apple's accessibility guidelines at 1.0: full VoiceOver, keyboard-only use, system caption styles, Reduce Motion, Reduce Transparency, text size up to 200%, colour never the only signal.
