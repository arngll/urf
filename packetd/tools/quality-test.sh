#!/bin/sh
# quality-test.sh — specification for tools/quality.jq, which makes one
# report of every quality gate's.  Each case states the exact result.
# Emits JSON; exit 0 = every case holds, exit 2 = blocked.
cd "$(dirname "$0")/.." || exit 1

report=$(jq -nc -L tools '
  include "quality";
  [
    {name: "a gate that exited cleanly and says it is not blocked",
     got: gate("kani"; 0; "k.json"; [{blocked: false}]),
     want: {gate: "kani", status: 0, report: "k.json", blocked: false}},

    {name: "a gate that says it is blocked",
     got: gate("kani"; 0; "k.json"; [{blocked: true}]),
     want: {gate: "kani", status: 0, report: "k.json", blocked: true}},

    {name: "a gate that exited otherwise than cleanly, whatever it says",
     got: gate("kani"; 2; "k.json"; [{blocked: false}]),
     want: {gate: "kani", status: 2, report: "k.json", blocked: true}},

    {name: "a report that does not say",
     got: gate("kani"; 0; "k.json"; [{harnesses: []}]),
     want: {gate: "kani", status: 0, report: "k.json", blocked: true}},

    {name: "no report",
     got: gate("kani"; 0; "k.json"; []),
     want: {gate: "kani", status: 0, report: "k.json", blocked: true,
            error: "not one JSON report"}},

    {name: "two reports",
     got: gate("kani"; 0; "k.json"; [{blocked: false}, {blocked: false}]),
     want: {gate: "kani", status: 0, report: "k.json", blocked: true,
            error: "not one JSON report"}},

    {name: "every gate held, one not yet written",
     got: ([gate("loom"; 0; "l.json"; [{blocked: false}]), missing("sim")] | summary),
     want: {gates: {loom: {status: 0, report: "l.json", blocked: false}},
            missing: ["sim"], blocked: false}},

    {name: "one gate blocked",
     got: ([gate("loom"; 0; "l.json"; [{blocked: false}]),
            gate("kani"; 2; "k.json"; [{blocked: true}])] | summary),
     want: {gates: {loom: {status: 0, report: "l.json", blocked: false},
                    kani: {status: 2, report: "k.json", blocked: true}},
            missing: [], blocked: true}}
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
