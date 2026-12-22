#!/bin/sh
# bench.sh — the real-time check: every receiver in the modem keeps its
# real-time margin, the seconds of signal it processes in one second.
#
# It runs twmodem's realtime bench (timberwolf/modem/benches/realtime.rs:
# each receiver on a pinned transmission), reads criterion's estimates
# and compares each margin with this machine's entry in
# tools/bench-baseline.json, {MACHINE: {cpu, margins: {RECEIVER:
# margin}}}.  The check blocks when the high end of a margin's 95%
# confidence interval is more than 10% below its baseline, when a
# receiver in the baseline did not run, and when one that ran is not in
# the baseline.  Margins differ from machine to machine, so the baseline
# is keyed by host name (BENCH_MACHINE overrides it), and each entry
# names the CPU it was recorded on.  A machine with no entry, or with an
# entry from another CPU, blocks until `--rebaseline` records one, in a
# commit of its own.  There is one crate to bench, so it takes no -p.
# The comparison is tools/bench.jq; tools/bench-test.sh specifies it.
# Emits JSON; exit 0 = clean, exit 2 = blocked, exit 1 = the tool failed.
cd "$(dirname "$0")/.." || exit 1

MAX_LOAD=1
MAX_TCTL=70
WAIT_SECONDS=600
POLL_SECONDS=10
SAMPLE_SECONDS=1
FALLBACK_CORE=0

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

sys=${BENCH_SYS:-/sys}
proc=${BENCH_PROC:-/proc}
max_load=${BENCH_MAX_LOAD:-$MAX_LOAD}
max_tctl=${BENCH_MAX_TCTL:-$MAX_TCTL}
wait_seconds=${BENCH_WAIT:-$WAIT_SECONDS}
machine=${BENCH_MACHINE:-$(hostname)}
cpu=$(sed -n 's/^model name[[:space:]]*: //p' "$proc/cpuinfo" 2>/dev/null | head -n 1)
[ -n "$cpu" ] || cpu=$(uname -m)

preferred_core() {
  for key in amd_pstate_prefcore_ranking cpuinfo_max_freq; do
    best=$(for dir in "$sys"/devices/system/cpu/cpu[0-9]*; do
      [ -r "$dir/cpufreq/$key" ] && printf '%s %s\n' "${dir##*/cpu}" "$(cat "$dir/cpufreq/$key")"
    done | sort -k2,2nr -k1,1n | head -n 1 | cut -d ' ' -f 1)
    [ -z "$best" ] || { echo "$best"; return; }
  done
  echo "${BENCH_CORE:-$FALLBACK_CORE}"
}

tctl_sensor() {
  for label in "$sys"/class/hwmon/hwmon*/temp*_label; do
    [ -r "$label" ] || continue
    sensor="$(cat "${label%/*}/name") $(cat "$label")"
    case $sensor in
      "k10temp Tctl" | "coretemp Package id 0") printf '%s\n%s\n' "$sensor" "${label%_label}_input"; return ;;
    esac
  done
}

core=$(preferred_core)
cpufreq=$sys/devices/system/cpu/cpu$core/cpufreq
sensor=$(tctl_sensor | sed -n 1p)
tctl_input=$(tctl_sensor | sed -n 2p)
read_tctl() { [ -z "$tctl_input" ] || cat "$tctl_input"; }
read_load() { cut -d ' ' -f 1 "$proc/loadavg"; }
sample_frequency() { cat "$cpufreq/scaling_cur_freq" >>"$scratch/khz" 2>/dev/null; }

scratch=$(mktemp -d) || exit 1
sampler=
trap '[ -z "$sampler" ] || kill "$sampler" 2>/dev/null; rm -rf "$scratch"' EXIT

# Old results are removed, so that those of a receiver that is no longer
# benched are not read as results of this run.
results=${CARGO_TARGET_DIR:-target}/criterion/realtime
rm -rf "$results"
failed() {
  jq -nc --rawfile log "$scratch/log" '{blocked: true, error: ($log | .[-2000:])}'
  exit 1
}
cargo bench -p twmodem --bench realtime --no-run >"$scratch/log" 2>&1 || failed

waited=0
while :; do
  before=$(jq -nc -L tools --argjson core "$core" \
    --arg governor "$(cat "$cpufreq/scaling_governor" 2>/dev/null)" \
    --arg epp "$(cat "$cpufreq/energy_performance_preference" 2>/dev/null)" \
    --arg sensor "$sensor" --arg millidegrees "$(read_tctl)" --arg load "$(read_load)" '
    include "bench"; conditions($core; $governor; $epp; $sensor; $millidegrees; $load)') || exit 1
  problem=$(printf '%s' "$before" | jq -r -L tools --argjson load "$max_load" --argjson tctl "$max_tctl" '
    include "bench"; refusal($load; $tctl) // empty') || exit 1
  [ -n "$problem" ] && [ "$waited" -lt "$wait_seconds" ] || break
  sleep "$POLL_SECONDS"
  waited=$((waited + POLL_SECONDS))
done
if [ -n "$problem" ]; then
  jq -nc --arg machine "$machine" --arg cpu "$cpu" --arg problem "$problem" --argjson conditions "$before" \
    '{machine: $machine, cpu: $cpu, blocked: true, problem: $problem, conditions: $conditions}'
  exit 2
fi

sample_frequency
(while :; do sleep "$SAMPLE_SECONDS"; sample_frequency; done) >/dev/null 2>&1 &
sampler=$!
taskset -c "$core" cargo bench -p twmodem --bench realtime -- --noplot >"$scratch/log" 2>&1 || failed
kill "$sampler"
sampler=
sample_frequency
conditions=$(printf '%s' "$before" | jq -c -L tools --arg millidegrees "$(read_tctl)" \
  --arg load "$(read_load)" --rawfile khz "$scratch/khz" '
  include "bench"; measured($millidegrees; $load; $khz)') || exit 1

for dir in "$results"/*/*/new; do
  [ -f "$dir/benchmark.json" ] || continue
  jq -nc --slurpfile b "$dir/benchmark.json" --slurpfile e "$dir/estimates.json" \
    '{benchmark: $b[0], estimates: $e[0]}'
done | jq -sc -L tools 'include "bench"; map(margin)' >"$scratch/measured" || exit 1

if [ "$mode" = rebaseline ]; then
  jq -L tools --slurpfile measured "$scratch/measured" --arg machine "$machine" --arg cpu "$cpu" \
    --argjson conditions "$conditions" '
    include "bench"; rebaseline($measured[0]; .; $machine; $cpu; $conditions)' "$baseline" >"$scratch/baseline" &&
    mv -f "$scratch/baseline" "$baseline" || exit 1
  jq -c --arg machine "$machine" '{rebaselined: true, machine: $machine} + .[$machine]' "$baseline"
  exit 0
fi

jq -c -L tools --slurpfile measured "$scratch/measured" --arg machine "$machine" --arg cpu "$cpu" \
  --argjson conditions "$conditions" '
  include "bench";
  check($measured[0]; .; $machine; $cpu) + {conditions: $conditions}
  | ., if .blocked then "" | halt_error(2) else empty end' "$baseline"
