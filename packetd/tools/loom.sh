#!/bin/sh
# loom.sh — run the loom models: every test in a `loom_models` module,
# built with `--cfg ukza_loom` so src/sync.rs gives them loom's primitives,
# which explore every interleaving of the threads each model starts.
# The build has a target directory of its own, so it leaves the usual
# one alone.  Emits JSON as tools/test.sh does; exit 0 = every model
# holds, exit 2 = blocked, and blocked too when no model ran.
cd "$(dirname "$0")/.." || exit 1

export RUSTFLAGS="${RUSTFLAGS:+$RUSTFLAGS }--cfg ukza_loom"
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-target/loom}"

tools/test.sh --workspace -E 'test(/::loom_models::/)' |
  jq -c '.blocked = (.blocked or .tests.passed == 0)
         | ., if .blocked then "" | halt_error(2) else empty end'
