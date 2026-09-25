#!/bin/sh
# coverage.sh — run the tests under cargo-llvm-cov and emit JSON:
# totals, then per-file line, function and region coverage, least
# covered first, paths relative to the workspace.
# Accepts optional args passed through to nextest (e.g., -p crate,
# -E filter, --run-ignored all).  Default: --workspace.
# Exit 0 = the tests passed, exit 2 = blocked (a test failed or
# nothing ran).  Coverage itself never blocks; the numbers are for
# reading.
#
# `--check` runs the whole workspace and holds the result to
# tools/coverage-baseline.json through tools/coverage.jq: the total may
# not drop, no file may drop more than half a point, and a new file
# meets a floor (90% of lines under protocol/src, 80% under src).
# tools/coverage-test.sh specifies it, and verify-build.sh applies the
# same check to its own test run.  `--rebaseline` rewrites the
# baseline, one file per line, in a commit of its own.
#
# `--inline-tests [path ...]` names, as file:line, each #[cfg(test)]
# module with an inline body (inline), each whose file of its own
# cargo-llvm-cov measures (measured), and each other #[cfg(test)] item,
# enum variant or match arm in a file it measures (items), by
# tools/coverage-inline.yml (default the workspace, less
# tools/testdata), and blocks when there is one.
# cargo-llvm-cov leaves tests.rs, *_tests.rs and tests/ out, so test
# code in a file so named is not measured; anywhere else it is
# measured as production code.
cd "$(dirname "$0")/.." || exit 1

unset OTEL_EXPORTER_OTLP_ENDPOINT OTEL_SERVICE_NAME
# The property tests draw the same cases on every run here, as in
# tools/verify-build.sh, so that a run measures the code, not the draw.
export PROPTEST_RNG_SEED="${PROPTEST_RNG_SEED:-0}"

mode=report
case $1 in
  --check|--rebaseline)
    mode=${1#--}
    shift
    if [ $# -gt 0 ]; then
      jq -nc --arg mode "$mode" \
        '{blocked: true, error: "--\($mode) measures the whole workspace and takes no other arguments"}'
      exit 2
    fi ;;
  --inline-tests)
    shift
    if [ $# -eq 0 ]; then set -- . --globs '!tools/testdata'; fi
    found=$(mktemp)
    error=$(mktemp)
    trap 'rm -f "$found" "$error"' EXIT
    ast-grep scan --rule tools/coverage-inline.yml --json=stream "$@" \
      </dev/null >"$found" 2>"$error"
    jq -sc --rawfile error "$error" '
      if $error != "" then {blocked: true, error: $error}
      else sort_by(.file, .range.start.line)
           | def named($rule):
               map(select(.ruleId == $rule) | "\(.file):\(.range.start.line + 1)");
             {inline: named("inline-test-module"),
              measured: named("measured-test-module"),
              items: named("test-item")}
           | {blocked: (.inline + .measured + .items | length > 0)} + . end
      | ., if .blocked then "" | halt_error(2) else empty end' "$found"
    exit ;;
esac
if [ $# -eq 0 ]; then set -- --workspace; fi
baseline=tools/coverage-baseline.json

report=$(mktemp)
summary=$(mktemp)
log=$(mktemp)
trap 'rm -f "$report" "$log" "$summary"' EXIT

cargo llvm-cov nextest --json --summary-only --output-path "$report" "$@" >"$log" 2>&1
status=$?
# No report at all: the build failed before llvm-cov wrote one.
[ -s "$report" ] || echo '{}' >"$report"

jq -c -L tools --arg root "$(pwd)/" --argjson status "$status" --rawfile log "$log" \
  'include "coverage"; summary($root; $status; $log)' "$report" >"$summary"

case $mode in
  report)
    cat "$summary"
    jq -e '.blocked | not' "$summary" >/dev/null || exit 2 ;;
  rebaseline)
    if jq -e '.blocked' "$summary" >/dev/null; then cat "$summary"; exit 2; fi
    jq -r -L tools 'include "coverage"; snapshot(.)
      | "{\"lines\": \(.lines),",
        " \"files\": {",
        (.files | to_entries | map("  \(.key | tojson): \(.value | tojson)")
         | join(",\n")),
        " }}"' "$summary" >"$baseline"
    jq -c '{rebaselined: true, lines: (.lines / 10), files: (.files | length)}' "$baseline" ;;
  check)
    if jq -e '.blocked' "$summary" >/dev/null; then cat "$summary"; exit 2; fi
    jq -c -L tools --slurpfile base "$baseline" '
      include "coverage"; check($base[0])
      | ., if .blocked then "" | halt_error(2) else empty end' "$summary" ;;
esac
