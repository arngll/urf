#!/bin/sh
# sim-test.sh — specification for tools/sim.sh: a tools/test.sh that
# exits nonzero with no report blocks, and the report says so; a clean
# report passes; a failing seed is named; -p runs only the simulation it
# names, and an unknown simulation is refused.  It runs this repo's
# sim.sh beside a tools/test.sh that prints $REPORT and exits $STATUS,
# for every simulation.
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
  status=$1 report=$2
  shift 2
  got=$(STATUS=$status REPORT=$report "$fixture/tools/sim.sh" "$@" 2>/dev/null)
  jq -nc --argjson status "$?" --arg got "$got" \
    '{status: $status, report: ($got | fromjson? // {error: $got})}'
}
silent=$(run 1 '')
failed=$(run 2 '{"errors": [], "blocked": true, "nextest": {"status": 100},
  "tests": {"passed": 0, "failed": 1, "ignored": 0, "failures": [{"stdout":
  "thread panicked:\nseed 17: ran otherwise the second time (ROSE)\n"}]}}')
clean=$(run 0 '{"errors": [], "blocked": false, "nextest": {"status": 0},
  "tests": {"passed": 1, "failed": 0, "ignored": 0, "failures": []}}')
alone=$(run 0 '{"errors": [], "blocked": false, "nextest": {"status": 0},
  "tests": {"passed": 1, "failed": 0, "ignored": 0, "failures": []}}' -p stationd)
unknown=$(run 0 '' -p timberwolf)

report=$(jq -nc --argjson silent "$silent" --argjson clean "$clean" --argjson failed "$failed" \
  --argjson alone "$alone" --argjson unknown "$unknown" '
  def both($each): {simulations: {packetd: $each, stationd: $each, ubbnode: $each}, blocked: $each.blocked};
  {first: 0, seeds: 500, errors: [], nextest: {status: 0}, failure: null, ran: 1,
   blocked: false} as $held
  | [
    {name: "a test.sh that exits nonzero with no report blocks",
     got: $silent,
     want: {status: 2,
            report: both({error: "tools/test.sh exited 1 with no report",
                          blocked: true})}},
    {name: "a clean report passes",
     got: $clean,
     want: {status: 0, report: both($held)}},
    {name: "a failing seed is named",
     got: $failed,
     want: {status: 2,
            report: both({first: 0, seeds: 500, errors: [],
                          nextest: {status: 100},
                          failure: {seed: "17",
                                    why: "ran otherwise the second time (ROSE)"},
                          ran: 1, blocked: true})}},
    {name: "-p runs the simulation it names alone",
     got: $alone,
     want: {status: 0, report: {simulations: {stationd: $held}, blocked: false}}},
    {name: "a simulation there is none of is refused",
     got: $unknown,
     want: {status: 2,
            report: {blocked: true,
                     error: "no simulation timberwolf; usage: tools/sim.sh [-p packetd|stationd|ubbnode]..."}}}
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
