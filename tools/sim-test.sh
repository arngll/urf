#!/bin/sh
# sim-test.sh — specification for tools/sim.sh: a tools/test.sh that
# exits nonzero with no report blocks, and says so; a clean report
# passes; and a failing seed is named.  It runs this repo's sim.sh beside a tools/test.sh that
# prints $REPORT and exits $STATUS.
# Emits JSON; exit 0 = every case holds, exit 2 = blocked.
cd "$(dirname "$0")/.." || exit 1

unset SIM_FIRST SIM_SEEDS
fixture=$(mktemp -d) || exit 2
trap 'rm -rf "$fixture"' EXIT HUP INT TERM

mkdir "$fixture/tools"
cp tools/sim.sh "$fixture/tools/"
printf '#!/bin/sh\nprintf %%s "$REPORT"\nexit "$STATUS"\n' >"$fixture/tools/test.sh"
chmod +x "$fixture/tools/test.sh"

run() {
  got=$(STATUS=$1 REPORT=$2 "$fixture/tools/sim.sh" 2>/dev/null)
  jq -nc --argjson status "$?" --arg got "$got" \
    '{status: $status, report: ($got | fromjson? // {error: $got})}'
}
silent=$(run 1 '')
failed=$(run 2 '{"errors": [], "blocked": true, "nextest": {"status": 100},
  "tests": {"passed": 0, "failed": 1, "ignored": 0, "failures": [{"stdout":
  "thread panicked:\nseed 17: ran otherwise the second time (ROSE)\n"}]}}')
clean=$(run 0 '{"errors": [], "blocked": false, "nextest": {"status": 0},
  "tests": {"passed": 1, "failed": 0, "ignored": 0, "failures": []}}')

report=$(jq -nc --argjson silent "$silent" --argjson clean "$clean" --argjson failed "$failed" '
  [
    {name: "a test.sh that exits nonzero with no report blocks",
     got: $silent,
     want: {status: 2,
            report: {error: "tools/test.sh exited 1 with no report",
                     blocked: true}}},
    {name: "a clean report passes",
     got: $clean,
     want: {status: 0,
            report: {first: 0, seeds: 500, errors: [],
                     nextest: {status: 0}, failure: null, ran: 1,
                     blocked: false}}},
    {name: "a failing seed is named",
     got: $failed,
     want: {status: 2,
            report: {first: 0, seeds: 500, errors: [],
                     nextest: {status: 100},
                     failure: {seed: "17",
                               why: "ran otherwise the second time (ROSE)"},
                     ran: 1, blocked: true}}}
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
