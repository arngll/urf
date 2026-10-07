#!/bin/sh
# bench-test.sh — specification for tools/bench.jq: the real-time
# margin it reads from criterion's files, and when a margin blocks.
# Each case states the exact outcome, from the criterion files in
# tools/testdata/bench/realtime: afsk1200 takes two seconds of signal
# in 19 to 21 ms (a margin of 100, from 95.24 to 105.26), g3ruh9600
# one second in 9.5 to 10.5 ms (the same).  No cargo.
# Emits JSON; exit 0 = every case holds, exit 2 = blocked.
cd "$(dirname "$0")/.." || exit 1

benches=$(for dir in tools/testdata/bench/realtime/*/*/new; do
  jq -nc --slurpfile b "$dir/benchmark.json" --slurpfile e "$dir/estimates.json" \
    '{benchmark: $b[0], estimates: $e[0]}'
done | jq -sc .) || exit 2

report=$(jq -nc -L tools --argjson benches "$benches" '
  include "bench";
  ($benches | map(margin)) as $measured
  | def here($margins): {prithvi: {cpu: "Ryzen", margins: $margins}};
  def held($margins): check($measured; here($margins); "prithvi"; "Ryzen");
  [
    {name: "a margin is the seconds of signal over the mean time, bounded by its interval",
     got: ($measured | map(map_values(if type == "number" then round2 else . end))),
     want: [{name: "afsk1200", margin: 100, low: 95.24, high: 105.26},
            {name: "g3ruh9600", margin: 100, low: 95.24, high: 105.26}]},

    {name: "margins within 10% of their baseline hold",
     got: held({afsk1200: 110, g3ruh9600: 100}) | {blocked, regressed},
     want: {blocked: false, regressed: []}},

    {name: "a margin whose interval reaches 90% of its baseline holds, though its estimate is below",
     got: held({afsk1200: 115, g3ruh9600: 100}) | {blocked, regressed},
     want: {blocked: false, regressed: []}},

    {name: "a margin whose whole interval is more than 10% below its baseline blocks",
     got: held({afsk1200: 120, g3ruh9600: 100}) | {blocked, regressed},
     want: {blocked: true,
            regressed: [{name: "afsk1200", baseline: 120, margin: 100, high: 105.26}]}},

    {name: "a receiver in the baseline that did not run blocks",
     got: held({afsk1200: 100, g3ruh9600: 100, psk: 3}) | {blocked, missing, unlisted},
     want: {blocked: true, missing: ["psk"], unlisted: []}},

    {name: "a receiver that ran and is not in the baseline blocks",
     got: held({afsk1200: 100}) | {blocked, missing, unlisted},
     want: {blocked: true, missing: [], unlisted: ["g3ruh9600"]}},

    {name: "a machine with no baseline blocks and says so",
     got: check($measured; here({afsk1200: 100, g3ruh9600: 100}); "other"; "Ryzen")
          | {blocked, problem},
     want: {blocked: true,
            problem: "no baseline for other; record one with tools/bench.sh --rebaseline"}},

    {name: "a baseline recorded on another CPU blocks and says so",
     got: check($measured; here({afsk1200: 100, g3ruh9600: 100}); "prithvi"; "Xeon")
          | {blocked, problem},
     want: {blocked: true,
            problem: "the baseline for prithvi was recorded on Ryzen; record one with tools/bench.sh --rebaseline"}},

    {name: "rebaselining records this machine and keeps the others",
     got: rebaseline($measured; {other: {cpu: "Xeon", margins: {afsk1200: 7}}}; "prithvi"; "Ryzen"),
     want: {other: {cpu: "Xeon", margins: {afsk1200: 7}},
            prithvi: {cpu: "Ryzen", margins: {afsk1200: 100, g3ruh9600: 100}}}}
  ]
  | map(select(.got != .want) | {name, got, want}) as $failures
  | {cases: length, failed: ($failures | length), failures: $failures,
     blocked: ($failures | length > 0)}
  | ., if .blocked then "" | halt_error(2) else empty end
' 2>&1)
status=$?
if printf '%s' "$report" | jq -e 'objects' >/dev/null 2>&1; then
  printf '%s\n' "$report"
  exit $status
fi
jq -nc --arg error "$report" '{blocked: true, error: $error}'
exit 2
