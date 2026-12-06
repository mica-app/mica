#!/bin/zsh
# Runs a player harness and reports peak memory of the app and of the decoder processes it owns
# (attributed by responsible pid, so other apps' decoders never count), sampled every 0.25 s with one
# footprint call per pid. Implementation: xtask/src/measure.rs. Logs go to a fresh temp directory.
# Usage: measure_hls.sh <label> <src> <seconds> <maxHeight> <buffer> [video|audio|idle|spike2]
# Env: MICA_BIN = harness binary (default: the Swift hls_check next to this script); MICA_* go to the harness.
label=$1; shift
exec cargo run --quiet --manifest-path "${0:A:h}/../Cargo.toml" -p xtask -- \
  measure "$label" "${MICA_BIN:-${0:A:h}/hls_check}" "$@"
