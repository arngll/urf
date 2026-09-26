#!/bin/sh
# fuzz-test.sh — specification for the fuzz gate, through
# `tools/fuzz.sh --compare`: how a libFuzzer run's exit status and log
# read as a result, and how the results, the budgets and the targets
# fuzz/ has decide the gate.  The logs in tools/testdata/fuzz/ are the
# last 200 lines of real cargo-fuzz runs of a scratch crate, with the
# flags fuzz.sh passes: a clean run of 1000, a run its 2-second budget
# cut short, a panic, a hang, a 600 MB allocation and a build error.
# Each case states the exact report.  Emits JSON; exit 0 = every case
# holds, exit 2 = blocked.
cd "$(dirname "$0")/.." || exit 1

logs=tools/testdata/fuzz
cases=$(jq -nc --rawfile clean "$logs/clean.log" --rawfile short "$logs/short.log" \
  --rawfile crash "$logs/crash.log" --rawfile hang "$logs/hang.log" \
  --rawfile oom "$logs/oom.log" --rawfile broken "$logs/broken.log" '
  def budget: {runs: 1000, seconds: 60, max_len: 64};
  def gate($runs): {budgets: {t: budget}, listed: ["t"], runs: $runs, override: null};
  def run($status; $log): {target: "t", status: $status, log: $log};
  def artifacts: "/home/cross/tmp/claude-139393/props-fuzz-fixture/fuzz/artifacts";
  [
    {name: "a clean run of its budgeted executions passes",
     input: gate([run(0; $clean)]),
     want: {targets: [{target: "t", runs: 1000, done: 1000, seconds: 0, clean: true,
                       failure: null, evidence: []}],
            unbudgeted: [], missing: [], blocked: false}},

    {name: "a run its time budget stops short of its executions blocks",
     input: (gate([run(0; $short)]) | .budgets.t.runs = 1000000000),
     want: {targets: [{target: "t", runs: 1000000000, done: 502502, seconds: 3,
                       clean: false, failure: "short", evidence: []}],
            unbudgeted: [], missing: [], blocked: true}},

    {name: "FUZZ_RUNS replaces every budget'"'"'s executions",
     input: (gate([run(0; $short)]) | .budgets.t.runs = 1000000000 | .override = 1000),
     want: {targets: [{target: "t", runs: 1000, done: 502502, seconds: 3, clean: true,
                       failure: null, evidence: []}],
            unbudgeted: [], missing: [], blocked: false}},

    {name: "a panic is a crash, with its input",
     input: gate([run(1; $crash)]),
     want: {targets: [{target: "t", runs: 1000, done: 0, seconds: 0, clean: false,
                       failure: "crash", evidence: [
       "thread '"'"'<unnamed>'"'"' (2416913) panicked at fuzz_targets/crash.rs:2:75:",
       "==2416913== ERROR: libFuzzer: deadly signal",
       "SUMMARY: libFuzzer: deadly signal",
       "artifact_prefix='"'"'\(artifacts)/crash/'"'"'; Test unit written to \(artifacts)/crash/crash-5d1be7e9dda1ee8896be5b7e34a85ee16452a7b4"]}],
            unbudgeted: [], missing: [], blocked: true}},

    {name: "an input over ten seconds is a hang",
     input: gate([run(1; $hang)]),
     want: {targets: [{target: "t", runs: 1000, done: 0, seconds: 0, clean: false,
                       failure: "hang", evidence: [
       "artifact_prefix='"'"'\(artifacts)/hang/'"'"'; Test unit written to \(artifacts)/hang/timeout-5d1be7e9dda1ee8896be5b7e34a85ee16452a7b4",
       "==2417130== ERROR: libFuzzer: timeout after 11 seconds",
       "SUMMARY: libFuzzer: timeout"]}],
            unbudgeted: [], missing: [], blocked: true}},

    {name: "an allocation over the malloc limit is out of memory",
     input: gate([run(1; $oom)]),
     want: {targets: [{target: "t", runs: 1000, done: 0, seconds: 0, clean: false,
                       failure: "out of memory", evidence: [
       "==2418162== ERROR: libFuzzer: out-of-memory (malloc(629145600))",
       "artifact_prefix='"'"'\(artifacts)/oom/'"'"'; Test unit written to \(artifacts)/oom/oom-5d1be7e9dda1ee8896be5b7e34a85ee16452a7b4",
       "SUMMARY: libFuzzer: out-of-memory"]}],
            unbudgeted: [], missing: [], blocked: true}},

    {name: "a target that does not build is an error",
     input: gate([run(1; $broken)]),
     want: {targets: [{target: "t", runs: 1000, done: 0, seconds: 0, clean: false,
                       failure: "error", evidence: [
       "error[E0308]: mismatched types",
       "error: could not compile `fixture-fuzz` (bin \"broken\") due to 1 previous error"]}],
            unbudgeted: [], missing: [], blocked: true}},

    {name: "a target with no budget and a budget with no target block",
     input: {budgets: {t: budget, gone: budget}, listed: ["t", "new"],
             runs: [run(0; $clean)], override: null},
     want: {targets: [{target: "t", runs: 1000, done: 1000, seconds: 0, clean: true,
                       failure: null, evidence: []}],
            unbudgeted: ["new"], missing: ["gone"], blocked: true}},

    {name: "no targets block",
     input: {budgets: {}, listed: [], runs: [], override: null},
     want: {targets: [], unbudgeted: [], missing: [], blocked: true}}
  ]')

count=$(printf '%s' "$cases" | jq length)
i=0
while [ "$i" -lt "$count" ]; do
  case=$(printf '%s' "$cases" | jq -c ".[$i]")
  got=$(printf '%s' "$case" | jq -c .input | tools/fuzz.sh --compare 2>/dev/null)
  jq -nc --argjson case "$case" --arg got "$got" \
    '{name: $case.name, got: ($got | fromjson? // $got), want: $case.want}'
  i=$((i + 1))
done | jq -sc '
  map(select(.got != .want)) as $failures
  | {cases: length, failed: ($failures | length), failures: $failures,
     blocked: ($failures | length > 0)}
  | ., if .blocked then "" | halt_error(2) else empty end'
