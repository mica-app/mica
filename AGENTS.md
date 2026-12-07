# Mica — instructions for every agent

**Antigravity and any other design reviewer: you are read-only.** Look at the prototype, screenshots and DESIGN.md and leave comments. Never edit code, commit, push or run builds.

## What Mica is
A free, GPL-3.0, native macOS YouTube client in Rust (AppKit through objc2, AVPlayer playback) that uses a fraction of a browser's memory. Read these before working:
- `PRODUCT.md` — product truth, users, brand rules.
- `DESIGN.md` — the design system; `design/mica.html` is the clickable prototype and the source of truth for layout.
- `docs/technical-plan.md` — architecture, crates, gates, Phase 1 spikes, decisions.
- Shared memory: Linear doc "Repo: Video client (lowram-video)" (team Ashclaude). Read it first; report anything important back to the orchestrator.

## Hard rules
1. **No Claude credit.** No `Co-Authored-By` lines and no "Generated with Claude" text in commits or PR descriptions. Plain commit messages only.
2. **Test windows never steal focus or pop up.** Use `NSApplicationActivationPolicyAccessory`, never activate, keep test windows behind the desktop or off-screen.
3. **Memory gates are release gates** (technical plan §1): idle ≤ 40 MB (Home with first screen of thumbnails, 60 s after launch, 1440×900), playing 1080p ≤ 100 MB at 24–30 fps and ≤ 140 MB at 60 fps (video's own rate), including the app's own `VTDecoderXPCService`, 720p30 ≤ 65 MB, audio only ≤ 30 MB. Measure with `spikes/measure_hls.sh` / `xtask gate ram` (count only decoder processes spawned during the run, one `footprint` call per pid).
4. **Every limitation you find is an open bug.** Report it; never hand over a build with a known flaw.
5. **Colours:** never red, pink, rose, magenta, salmon, peach, purple or indigo. Inter (400/600), sentence case, no monospace in the UI.
6. **Models:** Sonnet for bulk work, Opus for design-heavy work. Never Fable unless the user asks.
7. **Review:** the orchestrator (Claude) reviews every change itself before merging. Do not use CodeRabbit (owner decision, 2026-12-06).
8. Work in your own git worktree and branch; the orchestrator merges to `main`.
9. **Disk space and Google Drive (owner, 2026-12-07):** keep the Mac at 20 GB free or more (`df -h /` before anything over 500 MB). Large things that aren't code go to Google Drive, not the Mac: `~/Library/CloudStorage/GoogleDrive-*/My Drive/Claude/Mica/` with `test-media/`, `measurements/`, `screenshots/`, `builds/`, `backups/`. Drive streams files, so they cost no local space and open on demand (internet needed). Write there directly, or move and then delete the local copy. **Never** put in Drive: git repos or worktrees, `target/` or other build caches (delete or rebuild them), anything a build or test writes to continuously, or secrets, keys and tokens.
10. **GitHub (owner, 2026-12-07):** the code lives at https://github.com/mica-app/mica (public). The orchestrator pushes `main` after every merge and pushes paused or in-progress work as `wip/<name>` branches. Commits use the author `AashrithKrishna <223795050+AashrithKrishna@users.noreply.github.com>` (already set in this repo's git config); never commit a personal email address, home-folder paths, IP addresses, signed stream links, visitor ids or tokens. Helpers don't push.

## Commands
- Build: `cargo build` · Test: `cargo test` · Lint: `cargo clippy --all-targets -- -D warnings` · Format: `cargo fmt --all`
- Release gates (as they land): `cargo xtask gate ram|size|start|contrast`
