#!/bin/sh
# sim.sh — the simulation gate: SIM_SEEDS seeds (default 500), from
# SIM_FIRST (default 0), of packetd's deterministic simulation
# (packetd/src/sim_tests.rs and sim_tests/), each a run of two or three
# stations over a faulty channel, checked for its properties.  A seed runs the same way every time, so a failure names
# its seed, and SIM_FIRST=<seed> SIM_SEEDS=1 runs it alone; every seed a
# multiple of 50 runs twice, and blocks unless it runs the same way;
# SIM_TRACE=1 shows each frame as it is sent and heard (with tools/test.sh, whose
# report quotes the failing test's output).
# A tools/test.sh that exits nonzero blocks, and one that emits no
# report says so under `error`.
# Emits JSON; exit 0 = every seed held, exit 2 = blocked.
# It takes no arguments: the simulation is packetd's alone.
cd "$(dirname "$0")/.." || exit 1

export SIM_FIRST="${SIM_FIRST:-0}"
export SIM_SEEDS="${SIM_SEEDS:-500}"

report=$(tools/test.sh -p packetd -E 'test(=sim_tests::tests::seeds)' --run-ignored all)
status=$?
printf '%s' "$report" |
  jq -sc --argjson first "$SIM_FIRST" --argjson seeds "$SIM_SEEDS" \
    --argjson status "$status" '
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
    | ., if .blocked then "" | halt_error(2) else empty end'
