#!/bin/sh
# loom.sh — run the loom models: every test in a `loom_models` module,
# built with `--cfg ukza_loom` so src/sync.rs gives them loom's primitives,
# which explore every interleaving of the threads each model starts.
# The build has a target directory of its own, so it leaves the usual
# one alone.  The models that ran are held to tools/loom.json through
# tools/inventory.jq: one deleted, renamed or failing blocks, and so
# does a new one until it is listed.  Emits JSON as tools/test.sh does,
# with the comparison under `inventory`; exit 0 = every listed model
# ran and held, exit 2 = blocked.  A tools/test.sh that exits
# nonzero blocks, and one that emits no report says so under `error`.
# A listing that fails names no model, so every listed one is missing.
cd "$(dirname "$0")/.." || exit 1

export RUSTFLAGS="${RUSTFLAGS:+$RUSTFLAGS }--cfg ukza_loom"
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-target/loom}"
filter='test(/::loom_models::/)'

names=$(cargo nextest list --workspace -E "$filter" --message-format json 2>/dev/null |
  jq -sc '[.[]."rust-suites"[] | .["binary-id"] as $binary | .testcases | to_entries[]
           | select(.value["filter-match"].status == "matches")
           | "\($binary) \(.key)"]')

report=$(tools/test.sh --workspace -E "$filter")
status=$?
printf '%s' "$report" |
  jq -sc -L tools --argjson names "$names" --argjson status "$status" \
    --slurpfile listed tools/loom.json '
    include "inventory";
    if length == 0 then
      {error: "tools/test.sh exited \($status) with no report", blocked: true}
    else .[0]
      | [.tests.failures[].name] as $failed
      | .inventory = compare($listed[0];
          [$names[] | (split(" ")[1]) as $path
           | {name: ., ok: ($failed | any(endswith("$" + $path)) | not)}])
      | .blocked = (.blocked or .inventory.blocked or $status != 0)
    end
    | ., if .blocked then "" | halt_error(2) else empty end'
