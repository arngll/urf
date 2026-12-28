#!/bin/sh
# daily-test.sh — specification for tools/daily.sh.  It runs every
# check, each under its timeout, and records each one's status (clean,
# blocked by exit 2 or by a report that says so, failed, timeout or
# missing) and report in one report, printed and written to
# DAILY_DIR/DATE.json.  It exits 2 when any check is not clean and 0
# when every one is.  It runs fuzzing for its full time box.
# The test runs this repo's daily.sh, quality.sh and quality.jq in a
# tree of stub checks, and does not run cargo.
# Emits JSON; exit 0 = every case holds, exit 2 = blocked.
cd "$(dirname "$0")/.." || exit 1

stubs=$(mktemp -d) || exit 2
trap 'rm -rf "$stubs"' EXIT HUP INT TERM
export GIT_CEILING_DIRECTORIES="$stubs"
mkdir "$stubs/tools" "$stubs/out"
cp tools/daily.sh tools/quality.sh tools/quality.jq "$stubs/tools/"
echo '{"a": {}, "b": {}}' >"$stubs/tools/mutants-baseline.json"
echo '{"c": []}' >"$stubs/tools/mutants-scope.json"
echo '{"a": {"x": {"seconds": 100}, "y": {"seconds": 30}}, "b": {"z": {"seconds": 7}}}' >"$stubs/tools/fuzz.json"

stub() {
  printf '#!/bin/sh\n%s\n' "$2" >"$stubs/tools/$1.sh"
  chmod +x "$stubs/tools/$1.sh"
}
stub test      'echo "{\"blocked\": false, \"tests\": 3}"'
stub interop   'echo "{\"blocked\": true}"; echo "no LinBPQ" >&2; exit 2'
stub kani      'echo "cargo kani: not installed" >&2; exit 1'
stub loom      'sleep 30; echo "{\"blocked\": false}"'
stub tla       'if [ "$1" = --run ]; then printf %s "${TLA_WORKERS-unset}" >out/tla-ran; echo "{\"ran\": true}"; exit 0; fi; echo "{\"blocked\": true}"'
stub coverage  'echo "{\"blocked\": false, \"args\": \"$*\"}"'
stub mutants   'echo "{\"blocked\": false, \"args\": \"$*\"}"'
stub proptests 'echo "{\"blocked\": false}"'
stub fuzz      'echo "{\"blocked\": false, \"runs\": \"${FUZZ_RUNS-unset}\", \"timeout\": \"$QUALITY_TIMEOUT_FUZZ\"}"'

run() {
  out=$(cd "$stubs" && env -u FUZZ_RUNS -u TLA_WORKERS DAILY_DIR="$stubs/out" DAILY_DATE=2026-01-02 \
    QUALITY_TIMEOUT_LOOM=1 tools/daily.sh "$@" 2>/dev/null)
  jq -nc --argjson status "$?" --arg out "$out" \
    '{status: $status, report: ($out | fromjson? // {error: $out})}'
}
all=$(run)
ran=$([ -f "$stubs/out/tla-ran" ] && echo true || echo false)
workers=$(cat "$stubs/out/tla-ran" 2>/dev/null)
rm -f "$stubs/out/tla-ran"
written=$(jq -c . "$stubs/out/2026-01-02.json" 2>/dev/null || echo null)
rm -f "$stubs/out/2026-01-02.json"
some=$(run test proptests fuzz)
unknown=$(run no-such-gate)
stub proptests 'printf "{\"blocked\": false, \"cases\": \"%0200000d\"}\n" 0'
(cd "$stubs" && DAILY_DIR="$stubs/out" DAILY_DATE=2026-01-03 tools/daily.sh proptests >/dev/null 2>&1)
large=$(jq -c '.gates[] | {gate, status, digits: (.report.cases | length)}' \
  "$stubs/out/2026-01-03.json" 2>/dev/null) || large=null
[ -n "$large" ] || large=null
echo '{"a": {"x": {}}}' >"$stubs/tools/fuzz.json"
unbudgeted=$(run fuzz)

report=$(jq -nc --argjson all "$all" --argjson written "$written" --argjson ran "$ran" \
  --arg workers "$workers" \
  --argjson some "$some" --argjson unknown "$unknown" --argjson large "$large" \
  --argjson unbudgeted "$unbudgeted" '
  def gate($name): $all.report.gates[] | select(.gate == $name);
  [
    {name: "every gate is run, in order",
     got: [$all.report.gates[].gate],
     want: ["test", "interop", "kani", "loom", "tla", "tla-traces", "sim", "proptests",
            "gpu", "mutants", "coverage", "metrics", "fuzz", "decode", "channel",
            "channel-every-phase", "il2p", "rs", "bench"]},
    {name: "each gate has its status",
     got: [$all.report.gates[] | {(.gate): .status}] | add,
     want: {test: "clean", interop: "blocked", kani: "failed", loom: "timeout",
            tla: "blocked", "tla-traces": "missing", sim: "missing", proptests: "clean", gpu: "missing",
            mutants: "clean",
            coverage: "clean", metrics: "missing",
            decode: "missing", channel: "missing",
            "channel-every-phase": "missing", il2p: "missing",
            rs: "missing", bench: "missing", fuzz: "clean"}},
    {name: "a missing gate is recorded as missing, and nothing else",
     got: gate("sim"), want: {gate: "sim", status: "missing", blocked: true}},
    {name: "a gate keeps its report and exit",
     got: (gate("test") | {exit, report}),
     want: {exit: 0, report: {blocked: false, tests: 3}}},
    {name: "a gate not clean keeps its stderr",
     got: (gate("interop") | {exit, report, log}),
     want: {exit: 2, report: {blocked: true}, log: "no LinBPQ"}},
    {name: "a gate that failed keeps its stderr and no report",
     got: (gate("kani") | {exit, log, report}),
     want: {exit: 1, log: "cargo kani: not installed", report: null}},
    {name: "a gate past its timeout is stopped",
     got: (gate("loom") | {exit, blocked}), want: {exit: 124, blocked: true}},
    {name: "TLC runs the models before the TLA+ gate reads their results",
     got: $ran, want: true},
    {name: "TLC runs the daily models on 24 workers of the idle machine",
     got: $workers, want: "24"},
    {name: "coverage is held to its baseline",
     got: (gate("coverage") | .report.args), want: "--check"},
    {name: "mutation testing mutates the whole of one crate a day, in turn",
     got: (gate("mutants") | .report.args), want: "--run -p b"},
    {name: "fuzzing runs its full time box",
     got: (gate("fuzz") | .report.runs), want: ""},
    {name: "fuzzing may run for the sum of its budgets and two hours of building",
     got: (gate("fuzz") | .report.timeout), want: "7337"},
    {name: "budgets that cannot be read stop the run, exit 1",
     got: $unbudgeted,
     want: {status: 1, report: {error: "cannot add up the budgets in tools/fuzz.json"}}},
    {name: "a gate not clean blocks the run, exit 2",
     got: {status: $all.status, blocked: $all.report.blocked, date: $all.report.date},
     want: {status: 2, blocked: true, date: "2026-01-02"}},
    {name: "the report is written to DAILY_DIR/DATE.json as printed",
     got: ($written == $all.report), want: true},
    {name: "every gate clean, exit 0",
     got: {status: $some.status, blocked: $some.report.blocked,
           clean: $some.report.clean},
     want: {status: 0, blocked: false, clean: ["test", "proptests", "fuzz"]}},
    {name: "an unknown gate is a usage error, exit 1",
     got: $unknown.status, want: 1},
    {name: "a report too long to pass as one argument is kept",
     got: $large, want: {gate: "proptests", status: "clean", digits: 200000}}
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
