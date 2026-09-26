#!/bin/sh
# fuzz.sh — the fuzz gate.  It runs every target in fuzz/ once, for the
# executions and within the seconds tools/fuzz.json gives it, from a
# fixed seed and a scratch copy of its corpus in fuzz/corpus/, so the
# corpus checked in never changes under a run.  FUZZ_RUNS replaces
# every target's executions for a short run.  A crash, hang or
# out-of-memory leaves its input in fuzz/artifacts/<target>/, to become
# a regression test.  tools/fuzz.jq reads the runs; `--compare` reads
# {budgets, listed, runs, override} on standard input instead of
# running anything, and tools/fuzz-test.sh specifies it that way.
# Needs a nightly toolchain and cargo-fuzz; takes hours, so run it
# detached.  Emits JSON; exit 0 = clean, exit 2 = blocked.
cd "$(dirname "$0")/.." || exit 1

report() {
  jq -c -L tools 'include "fuzz"; report | ., if .blocked then "" | halt_error(2) else empty end'
}

case "${1-}" in
  --compare) report; exit ;;
  '') ;;
  *) jq -nc '{blocked: true, error: "usage: tools/fuzz.sh [--compare]"}'; exit 2 ;;
esac

scratch=$(mktemp -d) || exit 2
trap 'rm -rf "$scratch"' EXIT HUP INT TERM

if ! cargo +nightly fuzz list >"$scratch/listed" 2>"$scratch/error"; then
  jq -nc --rawfile error "$scratch/error" '{blocked: true, error: $error}'
  exit 2
fi

# The budget tools/fuzz.json gives target $1 for $2: runs, seconds or max_len.
budget() {
  jq -r --arg t "$1" --arg k "$2" '.[$t][$k] // empty' tools/fuzz.json
}

for target in $(cat "$scratch/listed"); do
  seconds=$(budget "$target" seconds)
  [ -n "$seconds" ] || continue
  runs=${FUZZ_RUNS:-$(budget "$target" runs)}
  mkdir -p "$scratch/corpus/$target"
  cp fuzz/corpus/"$target"/* "$scratch/corpus/$target/" 2>/dev/null
  cargo +nightly fuzz run "$target" "$scratch/corpus/$target" -- \
    -runs="$runs" -seed=1 -max_len="$(budget "$target" max_len)" -max_total_time="$seconds" \
    -timeout=10 -rss_limit_mb=2048 -malloc_limit_mb=512 >"$scratch/log" 2>&1
  status=$?
  tail -n 200 "$scratch/log" >"$scratch/tail"
  jq -nc --arg target "$target" --argjson status "$status" --rawfile log "$scratch/tail" \
    '{target: $target, status: $status, log: $log}'
done >"$scratch/runs"

jq -n --slurpfile budgets tools/fuzz.json --rawfile listed "$scratch/listed" \
  --slurpfile runs "$scratch/runs" --arg override "${FUZZ_RUNS-}" '
  {budgets: $budgets[0], listed: ($listed | split("\n") | map(select(length > 0))),
   runs: $runs, override: ($override | tonumber? // null)}' | report
