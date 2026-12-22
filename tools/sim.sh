#!/bin/sh
# sim.sh — the simulation check.  It runs SIM_SEEDS seeds (default 500),
# from SIM_FIRST (default 0), of each deterministic simulation, and
# checks the simulation's properties for every seed:
#
#   packetd  packetd/src/sim_tests.rs and sim_tests/: a run of two or
#            three stations over a faulty channel
#   stationd stationd/src/sim_tests.rs and sim_tests/: two stations
#            forwarding mail to each other, by FBB or ABTP, over a
#            faulty link
#
# A seed runs the same way every time.  A failure names its seed, and
# SIM_FIRST=<seed> SIM_SEEDS=1 runs that seed alone.  Every seed that is a
# multiple of 50 runs twice, and blocks unless both runs are the same.
# SIM_TRACE=1 shows each of packetd's frames as it is sent and heard (with
# tools/test.sh, whose report quotes the failing test's output).
# stationd's simulation is built optimized, because its ABTP handshakes
# are slow otherwise, but keeps debug assertions and overflow checks.  It
# is built with --cfg tokio_unstable, which lets it seed the runtime's own
# choices, in a target directory of its own (target/sim/stationd, or
# $CARGO_TARGET_DIR/stationd), so the usual one is left alone.
# A tools/test.sh that exits nonzero blocks, and if it emits no report,
# its simulation's `error` says so.
#
#   tools/sim.sh [-p packetd|stationd]...   the simulations named, or both
#
# Emits JSON, each simulation's report under `simulations`; exit 0 =
# every seed passed, exit 2 = blocked.
cd "$(dirname "$0")/.." || exit 1

usage() {
  jq -nc --arg e "$1" '{blocked: true, error: "\($e); usage: tools/sim.sh [-p packetd|stationd]..."}'
  exit 2
}

export SIM_FIRST="${SIM_FIRST:-0}"
export SIM_SEEDS="${SIM_SEEDS:-500}"

simulations=
while [ $# -gt 0 ]; do
  case $1 in
    -p) [ $# -ge 2 ] || usage "-p needs a simulation"
        case $2 in
          packetd|stationd) simulations="$simulations $2" ;;
          *) usage "no simulation $2" ;;
        esac
        shift 2 ;;
    *) usage "unknown argument $1" ;;
  esac
done
[ -n "$simulations" ] || simulations="packetd stationd"

targets=${CARGO_TARGET_DIR:-target/sim}
stationd_flags="--cfg tokio_unstable -C debug-assertions=on -C overflow-checks=on"
for simulation in $simulations; do
  case $simulation in
    packetd)
      report=$(tools/test.sh -p packetd -E 'test(=sim_tests::tests::seeds)' --run-ignored all) ;;
    stationd)
      report=$(RUSTFLAGS="${RUSTFLAGS:+$RUSTFLAGS }$stationd_flags" \
        CARGO_TARGET_DIR="$targets/stationd" \
        tools/test.sh -p stationd -E 'test(=sim_tests::tests::seeds)' --run-ignored all \
          --cargo-profile release) ;;
  esac
  status=$?
  printf '%s' "$report" |
    jq -sc --arg simulation "$simulation" --argjson first "$SIM_FIRST" \
      --argjson seeds "$SIM_SEEDS" --argjson status "$status" '
      if length == 0 then
        {error: "tools/test.sh exited \($status) with no report", blocked: true}
      else .[0]
        | {first: $first, seeds: $seeds,
           errors: [.errors[]? | .message],
           nextest: .nextest,
           failure: ([.tests.failures[]?.stdout
                      | capture("seed (?<seed>[0-9]+): (?<why>[^\n]*)")?]
                     | first)}
        + {ran: (.tests.passed + .tests.failed)}
        | .blocked = ((.errors | length) > 0 or .ran != 1 or .failure != null
                      or .nextest.status != 0 or $status != 0)
      end
      | {($simulation): .}'
done | jq -sc '
  {simulations: add}
  | .blocked = any(.simulations[]; .blocked)
  | ., if .blocked then "" | halt_error(2) else empty end'
