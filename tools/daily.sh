#!/bin/sh
# daily.sh — the daily run: every long check, once a day, each under a
# timeout, with one JSON report of them all written to
# target/daily/YYYY-MM-DD.json and printed.
# Usage: tools/daily.sh [GATE]...   (default: every check below)
#
# The checks, in order: the whole workspace's tests (test), the live
# interop tests, Kani, loom, TLA+, the simulation seeds, property-test
# depth, the GPU shaders' agreement with their CPU implementations
# (skipped, not passed, with no GPU), mutation testing, coverage,
# metrics, fuzzing (each target's full time box), the modem's decode,
# channel and every-phase channel, IL2P and RS checks, and its real-time
# margins (bench).
# tools/quality.sh runs them one after another.  This script sets each
# one's timeout, keeps its report and log in target/daily/YYYY-MM-DD/,
# and combines the reports into one for the day.
#
# Each check's entry is {gate, status, exit, blocked, report}.  The status
# is "clean", "blocked" (exit 2, or a report that is blocked or not
# one JSON object), "failed" (any other exit), "timeout", or "missing"
# ({gate, status: "missing"}: there is no such script).  `report` is the
# check's own JSON, and `log` has the last lines of its stderr when it is
# not clean.  Any status other than clean blocks the run.
#
# Environment:
#   DAILY_DIR                where the reports go (default target/daily)
#   DAILY_DATE               the report's date (default today, UTC)
#   QUALITY_TIMEOUT          seconds for every check without its own
#   QUALITY_TIMEOUT_<GATE>   seconds for that check (default below)
#   FUZZ_RUNS                executions per fuzz target (default: its time box)
#   URF_STORE_ROUNDS         rounds of each two-process store test (default 1000)
# Exit 0 = every check clean, exit 2 = a check not clean, exit 1 = this
# script, or tools/quality.sh, failed.  tools/daily-test.sh specifies it.
cd "$(dirname "$0")/.." || exit 1
top=$(jj root 2>/dev/null || git rev-parse --show-toplevel 2>/dev/null) && cd "$top"

dir=${DAILY_DIR:-target/daily}
date=${DAILY_DATE:-$(date -u +%Y-%m-%d)}

fuzz_build=7200
fuzz_budgets=$(jq -e '[.[][].seconds] | add' tools/fuzz.json) || {
  jq -nc '{error: "cannot add up the budgets in tools/fuzz.json"}'
  exit 1
}

# Each entry is name:default-seconds.  interop is given an hour, and time
# for the first build of LinBPQ and JNOS2.
all="test:7200 interop:7200 kani:7200 loom:3600 tla:7200 tla-traces:7200 sim:3600
proptests:3600 gpu:1800 mutants:28800 coverage:7200 metrics:1800 fuzz:$((fuzz_budgets + fuzz_build))
decode:3600 channel:3600 channel-every-phase:7200 il2p:1800 rs:1800 bench:1800"

if [ $# -gt 0 ]; then
  wanted=
  for g in "$@"; do
    entry=$(printf '%s\n' $all | grep -x "$g:[0-9]*") || {
      jq -nc --arg error "no gate $g" '{error: $error}'
      exit 1
    }
    wanted="$wanted $entry"
  done
  all=$wanted
fi

gates=
for entry in $all; do
  gate=${entry%%:*}
  var=QUALITY_TIMEOUT_$(printf '%s' "$gate" | tr '[:lower:]-' '[:upper:]_')
  eval "export $var=\"\${$var:-\${QUALITY_TIMEOUT:-${entry#*:}}}\""
  gates="$gates $gate"
done

mkdir -p "$dir/$date" || exit 1
export QUALITY_ARGS_COVERAGE="${QUALITY_ARGS_COVERAGE---check}"
export URF_STORE_ROUNDS="${URF_STORE_ROUNDS:-1000}"
mutated=$(jq -rn --slurpfile b tools/mutants-baseline.json --slurpfile s tools/mutants-scope.json \
  --argjson day "$(( $(date -u -d "$date" +%s) / 86400 ))" '$b[0] + $s[0] | keys | .[$day % length]')
export QUALITY_ARGS_MUTANTS="${QUALITY_ARGS_MUTANTS---run -p $mutated}"
case " $gates " in
*" tla "*)
  TLA_WORKERS="${TLA_WORKERS:-24}" timeout --kill-after=60 "$QUALITY_TIMEOUT_TLA" tools/tla.sh --run \
    >"$dir/$date/tla-run.json" 2>"$dir/$date/tla-run.log"
  ;;
esac
summary=$(QUALITY_DIR="$dir/$date" QUALITY_GATES="$gates" FUZZ_RUNS="${FUZZ_RUNS-}" \
  tools/quality.sh 2>"$dir/$date/quality.log")
status=$?
if ! printf '%s' "$summary" | jq -e 'objects | has("gates")' >/dev/null 2>&1; then
  jq -nc --arg date "$date" --argjson status "$status" --arg output "$summary" \
    '{date: $date, error: "tools/quality.sh made no report", status: $status,
      output: $output, blocked: true}' | tee "$dir/$date.json"
  exit 1
fi

# The day's report contains each check's own report and log.
for gate in $gates; do
  report=$(jq -s -c 'if length == 0 then null elif length == 1 then .[0] else . end' "$dir/$date/$gate.json" \
    2>/dev/null) || report=null
  [ -n "$report" ] || report=null
  log=$(tail -n 30 "$dir/$date/$gate.log" 2>/dev/null)
  jq -nc --arg gate "$gate" --argjson report "$report" --arg log "$log" \
    '{gate: $gate, report: $report, log: $log}'
done | jq -s --arg date "$date" --argjson summary "$summary" '
  map(.gate as $g
      | ($summary.gates[$g]) as $q
      | if $q == null then {gate: $g, status: "missing", blocked: true}
        else {gate: $g,
              status: (if $q.blocked | not then "clean"
                       elif $q.status == 124 or $q.status == 137 then "timeout"
                       elif $q.status == 2 or $q.status == 0 then "blocked"
                       else "failed" end),
              exit: $q.status, blocked: $q.blocked, report: .report}
             + (if $q.blocked then {log} else {} end)
             + (if $q.error then {error: $q.error} else {} end)
        end)
  | {date: $date, gates: .,
     clean: [.[] | select(.status == "clean") | .gate],
     not_clean: [.[] | select(.status != "clean") | {gate, status}]}
  | .blocked = (.not_clean | length > 0)' >"$dir/$date.json.new" || exit 1
mv "$dir/$date.json.new" "$dir/$date.json" || exit 1
cat "$dir/$date.json"
if jq -e '.blocked' "$dir/$date.json" >/dev/null; then exit 2; fi
exit 0
