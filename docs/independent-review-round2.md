# Mica independent review, round 2: hunt and prove

Written 2026-12-07 by the orchestrator (Claude) for the same independent reviewer (Antigravity). Read `docs/independent-review-brief.md` first (it still holds the product, ground rules and architecture), then `docs/reviews/2026-12-07-antigravity-round-1.md` (your own round 1), then this file. Where this file and the brief disagree, this file is newer and wins.

## Part A. What changed since round 1

The owner delegated the decisions below to the orchestrator on 2026-12-07. All are in `docs/technical-plan.md` §1, §20 and §21 and `docs/review-followups.md`.

1. **Release gates now:** idle ≤ 40 MB; 1080p at 24–30 fps ≤ 100 MB; **1080p at 60 fps ≤ 140 MB** (was 100, because your measured 118–138 MB shows the system decoder alone takes 69–78 MB); 720p30 ≤ 65 MB; audio only ≤ 30 MB. Any mix of opt-in features stays under 500 MB. A decoder is healthy if its footprint is ≤ 12 MB ten seconds after playback stops (it need not exit).
2. **Minimum macOS is 14 (Sonoma).** Everything core works there. Features that need a newer macOS appear only where they work and are hidden, with no broken buttons, elsewhere: Smooth motion and on-device caption translation need macOS 26; Sharpen works on macOS 14+ through MetalFX with a YUV-to-RGB step.
3. **Curated feature additions for 1.0** (from your round 1): stable volume (loudness tags), "1080p Enhanced bitrate" as a quality-menu item, link intake (paste anywhere, drag a URL, `mica://`, Services), hold Space for 2×, the full SponsorBlock categories behind a "More categories" disclosure, copy text from video (Vision), study bookmarks with Markdown export, OPML import and export. **For 1.1:** most-replayed graph, multiview, silence skip, community posts, external-display dim.
4. **Product organisation rules** (plan §21): five homes only (sidebar, player menu, Settings with search, ⌘K, right-click menus); no new sidebar destinations; quiet defaults; progressive disclosure; the player menu has at most 8 top-level items; the intro teaches at most 6 things.
5. Every round 1 finding is now a tracked item in `docs/review-followups.md`.

## Part B. The prompt for round 2 (also pasted by the owner)

Your round 1 report found real problems. Round 2 is different: **hunt deeper, and prove everything with measurements**. Assume the plan and code are still wrong in ways neither of us has found, and that some of your own round 1 claims are wrong too.

Work through these tasks, in this order of value:

**T1. Re-prove your own round 1.** Re-run each measurement behind your top 10 findings three times. For each, report median and spread. List every claim that does not reproduce, or reproduces differently. Say plainly which findings you now trust less.

**T2. Optimisation experiments, with before and after numbers.** Work in your own clone (never the owner's working folder). Fix the RAM harness first (sum app plus decoder sampled at the same instant every 0.25 s, no `yt-dlp`, decoder judged by footprint). Then try, and keep only what the numbers support:
1. **Decoder side.** What really changes `VTDecoderXPCService` memory at 1080p60? Compare H.264 variants and levels, HEVC if the master has it, AV1 through DASH on this M4, different `preferredMaximumResolution` values, and different surface settings. Report decoder MB per option.
2. **App side.** Cap or shrink `MediaToolbox`'s backward buffer if any API allows it (segment length, `AVAssetResourceLoader` behaviour, item settings). Re-measure after O-2, O-3, O-5 and O-6 are applied together.
3. **Energy.** Use `powermetrics` or Activity Monitor energy impact for: 1080p60 playback, idle Home, hidden-window audio only. Find the top three energy costs.
4. **Startup.** Cold start to the first Home frame, measured when the machine's load average is below 3. Say what dominates.
5. **Network.** Bytes per minute while playing and idle, wasted prefetch, connection reuse, RSS refresh cost.
6. **Size.** Binary size per crate and dependency (`cargo bloat` or similar), fonts, assets; a path to a `.dmg` under 15 MB.

**T3. Is it too busy? Is it navigable?** Audit `design/mica.html` and plan §21 against the new feature list. Count interactive elements per screen and menu items per menu. Flag any screen or menu that would overwhelm, any feature with no home or two homes, any dead end, and anything a first-time user would not understand in five seconds. Propose removals or merges before you propose anything new.

**T4. Cost and availability of every 1.0 feature added in Part A.** For each: memory, energy, the macOS version it needs, and whether it works from Rust through `objc2` without a shim. Reject or move to 1.1 any that costs visible smoothness or battery.

**T5. Hunt where round 1 did not look:** the first-run path through Gatekeeper and the `.dmg`; Sparkle updates without notarisation; data safety (SQLite corruption, export and import round trips, backups); offline behaviour and error states; accessibility specifics for custom views; YouTube breaking changes (what is the fastest safe path from "YouTube changed" to "users have a fix"); and legal or terms-of-service risks that would hurt a public project.

**Constraints (same as before).** Never trade away the premium feel for memory: visible cost means opt-in or rejected. Respect the decisions in Part A and the brief's Part 4; challenge one only with new evidence, labelled "CHALLENGE TO DECISION". Do not propose a web version, browser extension, hosted server, Apple Developer account, Chromecast or CodeRabbit. Every finding must name a location, a cause, a proof (command and numbers) and which existing screen it lives on if it adds a feature.

**Output.** One report, `docs/reviews/round-2-<name>.md` in your clone, also printed in full. Sections: (1) top 10 findings ranked by value; (2) T1 reproduction table; (3) optimisation experiments with before, after and run count; (4) T3 navigation audit; (5) T4 feature cost table; (6) T5 findings; (7) challenges to decisions; (8) what you could not test and why; (9) what you checked and found fine. Be brutal on ranking: five proven findings beat fifty guesses.

## Part C. Ground rules (unchanged, plus)

- Clone fresh from GitHub: `git clone https://github.com/mica-app/mica ~/Personal/mica-review2`. The repository is public. Do not use the old clone: it has the pre-cleanup history. Do not read or write `~/Personal/lowram-video`.
- Light builds (`-j 4`), hidden test windows, no PiP window on screen, 20 GB free, test media to Google Drive or deleted, delete `target/` when finished.
- Never commit, push or open a pull request. Report only.
- If the load average is above 3, say your timings are unreliable.
