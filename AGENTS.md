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
2. **Test windows never steal focus or pop up, and test playback is always muted** (owner, 2026-12-09). Use `NSApplicationActivationPolicyAccessory`, never activate, keep test windows behind the desktop or off-screen. Bundles without test hooks (release, measure) show a normal window, so launch them only with `open -gj -n <app> --args ...` and kill every test instance as soon as its measurement ends (the owner saw stray test copies they could not quit, 2026-12-09).
3. **Memory gates are release gates** (technical plan §1): idle ≤ 50 MB (Home with first screen of thumbnails, 60 s after launch, 1440×900), playing 1080p ≤ 130 MB at 24–30 fps and ≤ 180 MB at 60 fps (video's own rate), including the app's own `VTDecoderXPCService`, 720p30 ≤ 85 MB, audio only ≤ 40 MB; back to ≤ 55 MB within 10 s of leaving Watch; no climb while playing (at 10 min within 10 MB of the 60 s reading). Raised by the owner 2026-12-09 from 40/100/140/65/30; idle raised again to 50 the same evening ("2–3 MB over is not a problem"). Measure with `spikes/measure_hls.sh` / `xtask gate ram` (count only decoder processes spawned during the run, one `footprint` call per pid).
4. **Every limitation you find is an open bug.** Report it; never hand over a build with a known flaw.
5. **Colours:** never red, pink, rose, magenta, salmon, peach, purple or indigo. Inter (400/600), sentence case, no monospace in the UI.
6. **Models:** Sonnet for bulk work, Opus for design-heavy work. Never Fable unless the user asks.
7. **Review:** the orchestrator (Claude) reviews every change itself before merging. Do not use CodeRabbit (owner decision, 2026-12-06).
8. Work in your own git worktree and branch; the orchestrator merges to `main`.
9. **Disk space and Google Drive (owner, 2026-12-07):** keep the Mac at 20 GB free or more (`df -h /` before anything over 500 MB). Large things that aren't code go to Google Drive, not the Mac: `~/Library/CloudStorage/GoogleDrive-*/My Drive/Claude/Mica/` with `test-media/`, `measurements/`, `screenshots/`, `builds/`, `backups/`. Drive streams files, so they cost no local space and open on demand (internet needed). Write there directly, or move and then delete the local copy. **Never** put in Drive: git repos or worktrees, `target/` or other build caches (delete or rebuild them), anything a build or test writes to continuously, or secrets, keys and tokens.
10. **GitHub (owner, 2026-12-07):** the code lives at https://github.com/mica-app/mica (public). The orchestrator pushes `main` after every merge and pushes paused or in-progress work as `wip/<name>` branches. Commits use the author `AashrithKrishna <223795050+AashrithKrishna@users.noreply.github.com>` (already set in this repo's git config); never commit a personal email address, home-folder paths, IP addresses, signed stream links, visitor ids or tokens. Helpers don't push.

## Quality toolkit and review gate (owner, 2026-12-08: use ECC fully, keep speed and quality)

**Tier 1, every commit (helpers, automatic):** `cargo fmt --all`, `cargo clippy --all-targets -- -D warnings`, `cargo test`. Use the installed skills while writing: `superpowers:test-driven-development` and `ecc:rust-testing` for logic, `ecc:rust-patterns` for ownership and errors, `ecc:rust-build-resolver` on build errors, `superpowers:systematic-debugging` on bugs, `superpowers:verification-before-completion` before saying anything is done or fixed.

**Tier 2, before reporting a milestone (helpers, self-check):** run `ecc:code-simplifier` on your own diff, `ecc:silent-failure-hunter` on error handling, and `ecc:comment-analyzer` to remove comments that restate code or have gone stale.

**Tier 3, asynchronous review (orchestrator, after the merge, in parallel with the next task):** `ecc:rust-reviewer` on every merge; add `ecc:security-reviewer` for anything touching the network, untrusted data, files or entitlements; `ecc:performance-optimizer` plus the `xtask` gates for memory-, startup- or energy-sensitive code; `ecc:type-design-analyzer` for new public types; `ecc:pr-test-analyzer` for test quality. UI: the impeccable native audit, `vectorlab-ux-skills:anti-slop`, `design-skills:accessibility-audit`. Copy: `humanizer`.

**Merge contract (owner suggestion, 2026-12-08, replaces waiting for a human gate on every merge):** a helper submits a branch as READY only after it has itself: rebased on `main`; run `cargo check --workspace`, `cargo test --workspace`, `cargo fmt --all -- --check` and `cargo clippy --workspace --all-targets -- -D warnings` on the rebased tree; run its Tier 2 self-checks; and scanned its diff for private data. The report says `READY <head>` with the test counts. The orchestrator then runs `scripts/verify-merge.sh <branch>`: one command that scans the diff, merges, builds and tests the merged tree, and undoes the merge if anything fails. If it passes, the branch is merged and pushed without further reading. Tier 3 reviewers (Rust, security) then run asynchronously on the merged diff and their findings are fixed forward by the author; they never hold up a merge. Must-fix findings are fixed before the next merge touching that area and always before a build is handed to the owner or released. Network, untrusted-data and file-handling code still gets its security review before a build is handed over.

**Tier 4, end of each build:** the full panel above over the whole milestone diff. Must-fix findings are fixed before the merge.

**Slop rules (code):** no comments that restate the code; no speculative options, wrappers or abstractions; no types without an invariant to enforce; no `unwrap`/`expect` on network, file or FFI results; no dead code; typed errors (`thiserror`); tests assert behaviour, not implementation; specific names. **UI:** no nested cards, no decorative glow or halo, no stock gradients, everything from `DESIGN.md` tokens; the impeccable hook's findings are fixed or answered.

**Speed rules:** reviewers run as background agents on Sonnet while the next task proceeds; they read only the diff (`git diff main...<branch>`), not the whole repository; findings are triaged into must-fix (correctness, security, gate regressions), should-fix and nit, and nits are ignored unless free; one review pass per diff unless must-fix changes were made.

**Merge check (orchestrator, learned 2026-12-08):** after every merge, before any push, run `cargo check --workspace` and the tests of every crate the merge touched, on the merged tree. Two branches that pass separately can break each other (the feed-hardening rename of `web_json` broke the window code, and main did not compile for about 20 minutes). Helpers run `cargo check --workspace` after every rebase.

**Third-party plugins and skills:** only from the Anthropic directory, or after the orchestrator has read the source. Nothing from random GitHub repositories: they can ship hooks and scripts that run on the owner's Mac.

## Speed rules for builds and handoffs (from the timing audit, 2026-12-08)

Measured in a 73-minute window: 53% waiting on events, 26% the orchestrator writing, 21% waiting on builds and tests. A helper also sat idle for 15 minutes because it stopped after each report and had to be resumed.

- **Build folders (changed 2026-12-16):** every helper builds in a `target/` folder inside its own worktree (`export CARGO_TARGET_DIR=$PWD/target`), because a shared folder mixed worktrees and once tested main with another helper's unfinished code. sccache keeps rebuilds quick. Delete the folder's `debug` part when a task ends. Merge checks use `target-verify`. For memory measurements use `MICA_PROFILE=measure cargo xtask bundle` (no fat LTO), and run a copy. Only the orchestrator's final check uses the full `release` profile. `target/sparkle` holds the update framework; keep it.
- **Builds:** `export RUSTC_WRAPPER=sccache CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=3` (sccache shares compiled dependencies across all worktrees, and skipping incremental caches saves disk). Never run a build or test over 60 seconds in the foreground when other work is waiting: run it in the background.
- **Continuous mode (helpers):** work through your whole remaining list without handing back. After each milestone, once your self-checks pass, make a commit whose message starts with `READY:` and keep going. The orchestrator merges READY commits while you work (`git rebase main` regularly and keep `cargo check --workspace` green). Hand back only when the list is done or you are blocked; cap one run at about 45 minutes of work.
- **At most 3 builders at once** (reviewers are short and do not count). More than that overloads the Mac and slows everyone.
- **Orchestrator:** no approval questions on matters the owner already delegated; decide, act and report. Helper briefs point to AGENTS.md and the docs instead of repeating them. Bookkeeping (Linear, plan) is batched per milestone.

## Shared board (owner suggestion, 2026-12-08)

`~/Personal/lowram-video/.shared/board.md` is a live shared memory for every agent on this Mac (local, gitignored, so it works across all worktrees at once). Read all of it when you start and the tail before every READY commit. Append one or two lines with `echo "$(date +%H:%M) [name] message" >> ~/Personal/lowram-video/.shared/board.md` for: API or behaviour changes others depend on, gotchas you hit, files you are about to change that others might too, and decisions. The orchestrator curates its "Standing facts" and promotes lasting facts to `docs/` and the Linear repo doc. It never holds secrets, tokens or personal data.

## Commands
- Build: `cargo build` · Test: `cargo test` · Lint: `cargo clippy --all-targets -- -D warnings` · Format: `cargo fmt --all`
- Release gates (as they land): `cargo xtask gate ram|size|start|contrast`
