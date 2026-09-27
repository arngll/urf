#!/bin/sh
# verify-build.sh — format, lint, document, test; emit a single JSON
# report.  A broken doc link is a diagnostic like a clippy warning.
# Exit 0 = clean, exit 2 = blocking issues found.
#
# A report with no tests in it is a blocked report: nextest emits no
# test events when the test targets fail to build, and that failure
# must not pass as clean.  The build's last lines are quoted so the
# reader sees why.
#
# `not_run` names the binaries holding tests this did not run, and how
# many, so a clean report says what it does not cover.  They are the
# `#[ignore]`d ones that stand a real LinBPQ up; `tools/interop.sh`
# runs them.  The count comes from the suite events because nextest
# emits no per-test event for an ignored test, and its `filtered_out`
# underflows past zero.  A binary can report more than one suite event,
# each repeating that binary's whole ignored count, so they are taken
# one per binary rather than added up.
#
# The metrics ratchet (tools/metrics.sh), the TLA+ gate (tools/tla.sh,
# which reads recorded TLC results and runs no model), the codec
# property gate (tools/proptests.sh) and the specifications of the
# gates run first.  The tests run once, under cargo-llvm-cov, and
# their coverage is held to tools/coverage-baseline.json as
# `tools/coverage.sh --check` holds its own run.  With the gates,
# `tools/coverage.sh --inline-tests` blocks a test module whose body
# is inline, which the coverage gate would measure as the code around
# it.  Any gate blocking
# blocks the build.
cd "$(git rev-parse --show-toplevel)" || exit 1

unset OTEL_EXPORTER_OTLP_ENDPOINT OTEL_SERVICE_NAME
# The property tests draw the same cases on every run here, so that
# what the coverage gate measures is the code and not the draw;
# tools/test.sh leaves them random to keep exploring.
export PROPTEST_RNG_SEED="${PROPTEST_RNG_SEED:-0}"
export NEXTEST_EXPERIMENTAL_LIBTEST_JSON=1

tools/lint.sh >/dev/null 2>&1

build_log=$(mktemp)
coverage=$(mktemp)
trap 'rm -f "$build_log" "$coverage"' EXIT

# The report of the gate named $1, run as the rest of the arguments.
gate() {
  name=$1
  shift
  "$@" >"$build_log" 2>&1
  jq -nc --arg gate "$name" --arg status "$?" --rawfile out "$build_log" \
    '{reason: $gate, status: ($status | tonumber),
      report: ($out | fromjson? // {blocked: true, error: $out})}'
}

{
  for gate in metrics-test coverage-test tla-test mutants-test proptests-test inventory-test quality-test test-test lint-test sim-test loom-test interop-test metrics tla proptests; do
    gate "$gate" "tools/$gate.sh"
  done
  gate inline-tests tools/coverage.sh --inline-tests
  cargo clippy -q --workspace --all-targets --message-format=json 2>/dev/null
  RUSTDOCFLAGS='-D warnings' cargo doc -q --no-deps --workspace --message-format=json 2>/dev/null
  cargo llvm-cov nextest --json --summary-only --output-path "$coverage" \
    --workspace --message-format libtest-json-plus 2>"$build_log"
  printf '{"reason":"nextest","status":%d,"stderr":%s}\n' "$?" \
    "$(tail -n 30 "$build_log" | jq -Rs .)"
  [ -s "$coverage" ] || echo '{}' >"$coverage"
  jq -c -L tools --arg root "$(pwd)/" --slurpfile base tools/coverage-baseline.json '
    include "coverage";
    {reason: "coverage",
     report: (summary($root; 0; "")
              | if .totals then check($base[0])
                else {blocked: true, error: "no coverage report"} end)}' "$coverage"
} | jq -s '
  def gate($name): [.[] | select(.reason == $name)] | first | .report;
  { clippy: ([.[] | select(.reason == "compiler-message") | .message
        | select(.level == "warning" or .level == "error")
        | (.spans[] | select(.is_primary)) as $primary
        | {level, code: .code.code, message: .message,
           file: $primary.file_name, line: $primary.line_start,
           col: $primary.column_start,
           src: ($primary.text[0].text // null),
           fix: ([.children[] | (.spans // [])[]
                  | .suggested_replacement // empty] | .[0] // null)}]
      | unique),
    tests: {
      passed:   [.[] | select(.type == "test" and .event == "ok")]      | length,
      failed:   [.[] | select(.type == "test" and .event == "failed")]  | length,
      not_run:  ([.[] | select(.type == "suite" and (.ignored // 0) > 0)
                      | {binary: .nextest.test_binary, ignored}]
                 | group_by(.binary)
                 | map({binary: .[0].binary, ignored: (map(.ignored) | max)})),
      failures: [.[] | select(.type == "test" and .event == "failed")
                      | {name, exec_time, stdout}]},
    metrics: gate("metrics"),
    metrics_spec: gate("metrics-test"),
    coverage: gate("coverage"),
    coverage_spec: gate("coverage-test"),
    inline_tests: gate("inline-tests"),
    tla: gate("tla"),
    tla_spec: gate("tla-test"),
    mutants_spec: gate("mutants-test"),
    proptests: gate("proptests"),
    proptests_spec: gate("proptests-test"),
    inventory_spec: gate("inventory-test"),
    quality_spec: gate("quality-test"),
    test_spec: gate("test-test"),
    lint_spec: gate("lint-test"),
    sim_spec: gate("sim-test"),
    loom_spec: gate("loom-test"),
    interop_spec: gate("interop-test"),
    nextest: ([.[] | select(.reason == "nextest")] | first
              | if .status == 0 then {status} else . end)
  } | .tests.ignored = ([.tests.not_run[].ignored] | add // 0)
    | .tests.ran = (.tests.passed + .tests.failed + .tests.ignored)
    | .blocked = ((.clippy | length) > 0 or .tests.failed > 0
                  or .nextest.status != 0 or .tests.ran == 0
                  or .metrics.blocked != false
                  or .metrics_spec.blocked != false
                  or .coverage.blocked != false
                  or .coverage_spec.blocked != false
                  or .inline_tests.blocked != false
                  or .tla.blocked != false
                  or .tla_spec.blocked != false
                  or .mutants_spec.blocked != false
                  or .proptests.blocked != false
                  or .proptests_spec.blocked != false
                  or .inventory_spec.blocked != false
                  or .quality_spec.blocked != false
                  or .test_spec.blocked != false
                  or .lint_spec.blocked != false
                  or .sim_spec.blocked != false
                  or .loom_spec.blocked != false
                  or .interop_spec.blocked != false)
    | ., if .blocked then "" | halt_error(2) else empty end'
