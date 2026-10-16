#!/bin/sh
# fuzz.sh — the fuzz gate.  It runs every target of every fuzz crate
# in the workspace once (a crate here is the directory holding a
# cargo-fuzz fuzz/: packetd, stationd, timberwolf and urf), for the executions and
# within the seconds tools/fuzz.json gives it under its crate, from a
# fixed seed and a scratch copy of its corpus in CRATE/fuzz/corpus/, so
# the corpus checked in never changes under a run.
#
#   tools/fuzz.sh [-p CRATE]...    run the crates named, or every one
#   tools/fuzz.sh --compare        report on {budgets, listed, unlisted,
#                                  runs, override} read from stdin
#
# FUZZ_RUNS replaces every target's executions for a short run.  A
# crash, hang or out-of-memory leaves its input in
# CRATE/fuzz/artifacts/<target>/, to become a regression test.
# tools/fuzz.jq reads the runs; `--compare` runs nothing, and
# tools/fuzz-test.sh specifies the gate that way and, with a stub
# cargo, how this script drives cargo-fuzz.
#
# The gate blocks on a crash, a hang, an out-of-memory, a run its time
# budget stopped short of its executions, a target a crate has that
# tools/fuzz.json does not budget, a budget with no target, or a crate
# whose targets could not be listed.  docs/timberwolf/design/fuzz-gate.md
# says how the budgets were measured; packetd's protocol parsers have
# the million executions packetd ran them for, in a 900-second box, and
# ubbnode's parsers were measured as timberwolf's were.
#
# Needs a nightly toolchain and cargo-fuzz; takes hours, so run it
# detached.  Emits JSON; exit 0 = clean, 2 = blocked, 1 = this script
# failed.
cd "$(jj root 2>/dev/null || git rev-parse --show-toplevel)" || exit 1

report() {
  jq -c -L tools 'include "fuzz"; report | ., if .blocked then "" | halt_error(2) else empty end'
}

usage() {
  jq -nc '{blocked: true, error: "usage: tools/fuzz.sh [-p CRATE]... | --compare"}'
  exit 2
}
only=
case "${1-}" in
  --compare) [ $# -eq 1 ] || usage; report; exit ;;
esac
while [ $# -gt 0 ]; do
  case $1 in
    -p) [ $# -ge 2 ] || usage; only="$only $2"; shift 2 ;;
    *) usage ;;
  esac
done

scratch=$(mktemp -d) || exit 1
trap 'rm -rf "$scratch"' EXIT HUP INT TERM

# The fuzz crates: every fuzz/ whose manifest says cargo-fuzz, named by
# the directory holding it.
{ jj file list 2>/dev/null || git ls-files --cached --others --exclude-standard; } |
  grep '/fuzz/Cargo\.toml$' | sort | while read -r manifest; do
  grep -q '^cargo-fuzz *= *true' "$manifest" || continue
  echo "${manifest%/fuzz/Cargo.toml}"
done >"$scratch/crates" || exit 1
if [ -n "$only" ]; then
  for crate in $only; do
    grep -qx "$crate" "$scratch/crates" ||
      { jq -nc --arg c "$crate" '{blocked: true, error: "no fuzz crate \($c)"}'; exit 2; }
  done
  printf '%s\n' $only >"$scratch/crates"
fi

# The budget tools/fuzz.json gives target $2 of crate $1 for $3: runs,
# seconds or max_len.
budget() {
  jq -r --arg c "$1" --arg t "$2" --arg k "$3" '.[$c][$t][$k] // empty' tools/fuzz.json
}

: >"$scratch/listed"
: >"$scratch/unlisted"
: >"$scratch/runs"
while read -r crate; do
  if ! (cd "$crate" && cargo +nightly fuzz list) >"$scratch/targets" 2>"$scratch/error"; then
    jq -nc --arg crate "$crate" --rawfile error "$scratch/error" '{($crate): $error}' \
      >>"$scratch/unlisted"
    continue
  fi
  jq -Rsc --arg crate "$crate" '{($crate): split("\n") | map(select(length > 0))}' \
    "$scratch/targets" >>"$scratch/listed"
  for target in $(cat "$scratch/targets"); do
    seconds=$(budget "$crate" "$target" seconds)
    [ -n "$seconds" ] || continue
    runs=${FUZZ_RUNS:-$(budget "$crate" "$target" runs)}
    max_len=$(budget "$crate" "$target" max_len)
    corpus=$scratch/corpus/$crate/$target
    mkdir -p "$corpus"
    cp "$crate/fuzz/corpus/$target"/* "$corpus/" 2>/dev/null
    (cd "$crate" && cargo +nightly fuzz run "$target" "$corpus" -- \
      -runs="$runs" -seed=1 -max_len="$max_len" \
      -max_total_time="$seconds" -timeout=10 -rss_limit_mb=2048 -malloc_limit_mb=512) \
      >"$scratch/log" 2>&1
    status=$?
    tail -n 200 "$scratch/log" >"$scratch/tail"
    jq -nc --arg crate "$crate" --arg target "$target" --argjson status "$status" \
      --rawfile log "$scratch/tail" '{crate: $crate, target: $target, status: $status, log: $log}' \
      >>"$scratch/runs"
  done
done <"$scratch/crates"

jq -n --slurpfile budgets tools/fuzz.json --rawfile crates "$scratch/crates" \
  --slurpfile listed "$scratch/listed" --slurpfile unlisted "$scratch/unlisted" \
  --slurpfile runs "$scratch/runs" --arg override "${FUZZ_RUNS-}" --arg only "$only" '
  ($crates | split("\n") | map(select(length > 0))) as $crates
  | {budgets: ($budgets[0]
               | if $only == "" then . else with_entries(select(.key as $k | $crates | index($k))) end),
     listed: ($listed | add // {}), unlisted: ($unlisted | add // {}),
     runs: $runs, override: ($override | tonumber? // null)}' | report
