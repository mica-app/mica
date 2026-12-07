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

Main watching situations to design the best moments for: lean-back long videos (theatre and full screen), quick browsing and triage of the feed, and focused study. Side-by-side watching while working is supported (PiP, mini player) but is not a lead moment.

## Product Purpose

Mica is a free, native Mac app for browsing and watching YouTube that uses a fraction of a browser's memory (measured 41–87 MB while playing, against 500 MB–1 GB for a browser tab) and includes what YouTube Premium charges for plus the add-ons people install separately. Success: people stop opening YouTube in a browser and enjoy using Mica more than the original.

## Positioning

The only native macOS YouTube client built for near-zero RAM, with no account, no tracking and no ads, where Premium features and the usual extensions are built in and everything about the look, layout and behaviour can be shaped to the person.

## Operating Context

- Used for hours at a time, often in full screen or theatre, and for quick feed triage several times a day.
- Keyboard-heavy users; a ⌘K command bar and rebindable shortcuts are core.
- Network failures and YouTube blocking are normal operating conditions, not edge cases.
- Antigravity (Google's agent IDE) is used only to review designs and screenshots; Claude designs and builds.

## Capabilities and Constraints

- Version 1.0 scope: 35 features plus a reliability layer, listed in the plan doc's Feature set.
- RAM budgets are release gates: about 40 MB idle, 100 MB or less playing 1080p at the video's own frame rate (30 or 60 fps), 65 MB at 720p30, 30 MB audio-only.
- Playback tops out at 1080p60 (H.264 HLS); 4K only for downloads where possible.
- No account in 1.0. iCloud sync and an optional Connect YouTube account come in 1.1.
- Customization covers look, layout and behaviour. Automation rules are not a 1.0 goal.
- Must not resemble YouTube: no YouTube name, red, play-button mark or look-alike layout.
- Open decision: Apple Developer account for notarisation (before beta).

## Brand Commitments

- Name: Mica, after the mineral that splits into thin, light sheets. Sibling to the user's Onyx browser.
- Sentence case everywhere; plain, specific copy.
- Binding colour exclusions: no pink, rose, blush, magenta, salmon or peach (including tints), no purple or indigo, no red.
- Binding type constraints: Inter variable with the optical-size axis, tight negative tracking on headings, at most two weights, no monospace in the UI.
- Layout reference for Mica (2026-12-06, overrides the earlier Linear reference for this app): YouTube's familiar layout and conventions (top search, sidebar order, 3x3 grid then a Shorts row, watch page with Up next). The user rejected extra concepts such as subscription groups: keep it easy for playing. Identity comes from colour, logo and icons, never YouTube's red or marks.
- Default theme: Cinema (blue-black #111417, screen white #E9ECEE, amber #E8A33D). Default app icon: Reel-less.
- No splash screen or fake loader; busy states on slow actions instead. Light and dark themes, following the system first, choice saved, no flash.
- Deliberate exception, requested 2026-12-06: a cinematic welcome film on first launch only (immersive background, original background music, a short tour of the main features), always skippable, replayable from Help, stills under Reduce Motion.
- The app icon is customizable: several designs plus accent-following variants (Dock icon only; the Finder icon stays default).

## Evidence on Hand

- Plan doc: https://claude.ai/artifact/UaPAxURAw8rji4p3yBQLdS (Mica: end-to-end plan).
- RAM measurements and test player: `lowplay.swift`, `measure.sh`, `results.txt` in this folder (2026-12-06, Apple M4).
- Feature research from two agents (FreeTube, NewPipe, Piped, Yattee, Grayjay trackers), summarised in the plan doc.
- No logo, icon, screenshots, testimonials or users yet. Do not invent any.

## Product Principles

1. **Light by design:** every feature earns its memory; the RAM budget is a product feature, not an engineering detail.
2. **Yours to shape:** look, layout and behaviour bend to the person, with sensible defaults so nobody has to configure anything.
3. **Nothing leaves the Mac:** no account, no tracking; anything that would share data is opt-in and explained.
4. **Honest when things break:** YouTube blocks and failures get plain explanations and a next step, never a blank or broken screen.
5. **Delight in the details:** small, unexpected conveniences people did not know they needed.

## Accessibility & Inclusion

WCAG 2.2 AA and Apple's accessibility guidelines at 1.0: full VoiceOver, keyboard-only use, system caption styles, Reduce Motion, Reduce Transparency, text size up to 200%, colour never the only signal.
