#!/bin/sh
# loom.sh — run the loom models: every test in a `loom_models` module,
# which explores every interleaving of the threads the model starts.
# tools/loom.json lists them by crate, with the cfgs the crate's build
# needs to swap loom's primitives in for std's:
#
#   {"packetd": {"cfg": ["packetd_loom"],
#                "models": ["packetd::bin/packetd acks::loom_models::...", ...]}}
#
# packetd's src/sync.rs gives its models loom's primitives under
# `--cfg packetd_loom`.  A model is named as nextest names it, "BINARY
# TEST".  Loom runs on every crate in loom.json and every crate with a
# `loom_models` module under its src/, or only on the crates given with
# `-p CRATE` (repeatable).  Each crate is built with its own cfgs added
# to RUSTFLAGS, in a target directory of its own (target/loom/CRATE, or
# $CARGO_TARGET_DIR/CRATE), so the usual one is left alone.
# tools/inventory.jq compares the models that ran with loom.json.  A
# model that was deleted, renamed or failed blocks, and so does a new one
# until it is listed.  Emits JSON, with each crate's tools/test.sh report
# under `crates` and the comparison under `inventory`; exit 0 = every
# listed model ran and passed, exit 2 = blocked.
#
# A tools/test.sh that exits nonzero blocks.  If it emits no report, its
# crate's `error` says so and the crate's models count as failed.  If
# nextest cannot list a crate's tests, every model in loom.json for that
# crate is reported as missing.
cd "$(dirname "$0")/.." || exit 1

usage() {
  jq -nc --arg e "$1" '{blocked: true, error: "\($e); usage: tools/loom.sh [-p CRATE ...]"}'
  exit 2
}

listed=tools/loom.json
crates=
while [ $# -gt 0 ]; do
  case $1 in
    -p) [ $# -ge 2 ] || usage "-p needs a crate"; crates="$crates $2"; shift 2 ;;
    *) usage "unknown argument $1" ;;
  esac
done

scratch=$(mktemp -d) || exit 1
trap 'rm -rf "$scratch"' EXIT

if [ -z "$crates" ]; then
  cargo metadata --no-deps --format-version 1 >"$scratch/metadata" 2>"$scratch/error" || {
    jq -nc --rawfile e "$scratch/error" '{blocked: true, error: ($e | .[-2000:])}'; exit 1; }
  modelled=$(jq -r '.packages[] | "\(.name) \(.manifest_path | rtrimstr("Cargo.toml"))src"' \
    "$scratch/metadata" | while read -r name src; do
      rg -q --glob '*.rs' '\bmod loom_models\b' "$src" 2>/dev/null && echo "$name"
    done)
  crates=$( { jq -r 'keys[]' "$listed"; printf '%s\n' $modelled; } | sort -u)
fi

filter='test(/::loom_models::/)'
rustflags=$RUSTFLAGS
targets=${CARGO_TARGET_DIR:-target/loom}
for crate in $crates; do
  flags=$(jq -r --arg c "$crate" '(.[$c].cfg // [])[] | "--cfg \(.)"' "$listed" | tr '\n' ' ')
  flags=${flags% }
  export RUSTFLAGS="${rustflags:+$rustflags }$flags"
  [ -n "$RUSTFLAGS" ] || unset RUSTFLAGS
  export CARGO_TARGET_DIR="$targets/$crate"

  names=$(cargo nextest list -p "$crate" -E "$filter" --message-format json 2>/dev/null |
    jq -sc '[.[]."rust-suites"[] | .["binary-id"] as $binary | .testcases | to_entries[]
             | select(.value["filter-match"].status == "matches")
             | "\($binary) \(.key)"]')
  [ -n "$names" ] || names='[]'

  report=$(tools/test.sh -p "$crate" -E "$filter")
  status=$?
  printf '%s' "$report" |
    jq -sc --arg crate "$crate" --argjson names "$names" --argjson status "$status" '
      {crate: $crate, names: $names, status: $status,
       report: (if length == 0
                then {error: "tools/test.sh exited \($status) with no report", blocked: true}
                else .[0] end)}'
done | jq -sc -L tools --slurpfile listed "$listed" --arg crates "$crates" '
  include "inventory";
  ($crates | split("\\s+"; null) | map(select(length > 0))) as $in
  | {crates: map({key: .crate, value: .report}) | from_entries,
     inventory: compare(
       [$listed[0] | to_entries[] | select(.key | IN($in[])) | .value.models[]];
       [.[] | .report as $r | [$r.tests.failures[]?.name] as $failed
        | .names[] | (split(" ")[1]) as $path
        | {name: .,
           ok: ($r.error == null and ($failed | any(endswith("$" + $path)) | not))}]),
     statuses: map(.status)}
  | .blocked = (any(.crates[]; .blocked != false) or .inventory.blocked
                or any(.statuses[]; . != 0))
  | del(.statuses)
  | ., if .blocked then "" | halt_error(2) else empty end'
