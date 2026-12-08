#!/bin/zsh
# Merge a helper branch into main only if the merged tree passes every automatic check.
# Usage: scripts/verify-merge.sh <branch>
# On any failure the merge is undone and main is left exactly as it was.
# Does not push: the orchestrator pushes after reading the result.
set -u
B="${1:?usage: scripts/verify-merge.sh <branch>}"
cd "$(git rev-parse --show-toplevel)" || exit 2
START=$(git rev-parse HEAD)
export CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-3}" CARGO_INCREMENTAL=0
command -v sccache >/dev/null && export RUSTC_WRAPPER=sccache

fail() { echo "FAIL: $1"; git merge --abort 2>/dev/null; git reset --hard -q "$START"; exit 1; }

[ -z "$(git status --porcelain --untracked-files=no)" ] || { echo "FAIL: main has uncommitted changes"; exit 2; }

echo "== private data in the branch diff"
if git diff "main...$B" | grep -E '^\+' | grep -qE 'aashrithk10|/Users/aashrith|vanir@|AIza[0-9A-Za-z_-]{20,}|BEGIN [A-Z ]*PRIVATE KEY'; then
  fail "private data in the diff"
fi

echo "== merge"
git merge --no-edit "$B" >/dev/null 2>&1 || fail "merge conflict: $(git diff --name-only --diff-filter=U | tr '\n' ' ')"

echo "== cargo clippy (also compiles the whole workspace)"
CL=$(cargo clippy --workspace --all-targets -- -D warnings 2>&1)
if echo "$CL" | grep -qE '^error'; then echo "$CL" | grep -E '^error' | head -5; fail "does not compile or clippy findings"; fi
echo "== cargo test --workspace"
cargo test --workspace --no-fail-fast 2>&1 | tee /tmp/verify-merge-test.log | grep -E '^test result|FAILED|panicked' | head -20
grep -qE 'FAILED|panicked' /tmp/verify-merge-test.log && fail "tests failed"
echo "== cargo fmt --check"
cargo fmt --all -- --check >/dev/null 2>&1 || fail "format check failed"

echo "OK: $B merged at $(git rev-parse --short HEAD); not pushed"
