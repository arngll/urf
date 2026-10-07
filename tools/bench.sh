#!/bin/sh
# bench.sh — the real-time gate: every receiver the modem runs keeps
# its real-time margin, the seconds of signal it takes in a second.
#
# It runs twmodem's realtime bench (timberwolf/modem/benches/realtime.rs:
# each receiver on a pinned transmission), reads criterion's estimates
# and holds each margin to this machine's entry in
# tools/bench-baseline.json, {MACHINE: {cpu, margins: {RECEIVER:
# margin}}}.  A receiver blocks when the high end of its margin's 95%
# confidence interval is more than 10% below its baseline; one in the
# baseline that did not run, or one that ran and is not in it, blocks
# too.  Margins differ from machine to machine, so the baseline is per
# machine, keyed by host name (BENCH_MACHINE overrides it), with the
# CPU it was recorded on: a machine with no entry, or with an entry
# from another CPU, blocks until `--rebaseline` records one, in a
# commit of its own.  There is one crate to bench, so it takes no -p.
# The comparison is tools/bench.jq; tools/bench-test.sh specifies it.
# Emits JSON; exit 0 = clean, exit 2 = blocked, exit 1 = the tool failed.
cd "$(dirname "$0")/.." || exit 1

usage() {
  jq -nc --arg e "$1" '{blocked: true, error: "\($e); usage: tools/bench.sh [--rebaseline]"}'
  exit 2
}

baseline=tools/bench-baseline.json
[ -f "$baseline" ] || echo '{}' >"$baseline"
mode=check
while [ $# -gt 0 ]; do
  case $1 in
    --rebaseline) mode=rebaseline; shift ;;
    *) usage "unknown argument $1" ;;
  esac
done

machine=${BENCH_MACHINE:-$(hostname)}
cpu=$(sed -n 's/^model name[[:space:]]*: //p' /proc/cpuinfo 2>/dev/null | head -n 1)
[ -n "$cpu" ] || cpu=$(uname -m)

scratch=$(mktemp -d) || exit 1
trap 'rm -rf "$scratch"' EXIT

# Results of a receiver no longer benched must not be read as this run's.
results=${CARGO_TARGET_DIR:-target}/criterion/realtime
rm -rf "$results"
if ! cargo bench -p twmodem --bench realtime -- --noplot >"$scratch/log" 2>&1; then
  jq -nc --rawfile log "$scratch/log" '{blocked: true, error: ($log | .[-2000:])}'
  exit 1
fi

for dir in "$results"/*/*/new; do
  [ -f "$dir/benchmark.json" ] || continue
  jq -nc --slurpfile b "$dir/benchmark.json" --slurpfile e "$dir/estimates.json" \
    '{benchmark: $b[0], estimates: $e[0]}'
done | jq -sc -L tools 'include "bench"; map(margin)' >"$scratch/measured" || exit 1

if [ "$mode" = rebaseline ]; then
  jq -L tools --slurpfile measured "$scratch/measured" --arg machine "$machine" --arg cpu "$cpu" '
    include "bench"; rebaseline($measured[0]; .; $machine; $cpu)' "$baseline" >"$scratch/baseline" &&
    mv -f "$scratch/baseline" "$baseline" || exit 1
  jq -c --arg machine "$machine" '{rebaselined: true, machine: $machine} + .[$machine]' "$baseline"
  exit 0
fi

jq -c -L tools --slurpfile measured "$scratch/measured" --arg machine "$machine" --arg cpu "$cpu" '
  include "bench";
  check($measured[0]; .; $machine; $cpu)
  | ., if .blocked then "" | halt_error(2) else empty end' "$baseline"
