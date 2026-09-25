#!/bin/sh
# coverage.sh — run the tests under cargo-llvm-cov and emit JSON:
# totals, then per-file line, function and region coverage, least
# covered first, paths relative to the workspace.
# Accepts optional args passed through to nextest (e.g., -p crate,
# -E filter, --run-ignored all).  Default: --workspace.
# Exit 0 = the tests passed, exit 2 = blocked (a test failed or
# nothing ran).  Coverage itself never blocks; the numbers are for
# reading.
cd "$(dirname "$0")/.." || exit 1

unset OTEL_EXPORTER_OTLP_ENDPOINT OTEL_SERVICE_NAME

if [ $# -eq 0 ]; then set -- --workspace; fi

report=$(mktemp)
log=$(mktemp)
trap 'rm -f "$report" "$log"' EXIT

cargo llvm-cov nextest --json --summary-only --output-path "$report" "$@" >"$log" 2>&1
status=$?

if [ ! -s "$report" ]; then
  # No report at all: the build failed before llvm-cov wrote one.
  jq -cn --arg status "$status" --rawfile log "$log" \
    '{status: ($status | tonumber), totals: null, files: [], blocked: true,
      log: ($log | split("\n") | map(select(test("^(error|warning: unused|test result|FAIL|\\s+FAIL)|panicked"))) | .[:30] | join("\n"))}'
  exit 2
fi

root=$(pwd)
jq -c --arg root "$root/" --arg status "$status" --rawfile log "$log" '
  def pct(s): {covered: s.covered, count: s.count,
               percent: ((s.percent // 0) * 10 | round / 10)};
  (.data[0] // {files: [], totals: null}) as $d
  | { status: ($status | tonumber),
      totals: (if $d.totals then
                 {lines: pct($d.totals.lines),
                  functions: pct($d.totals.functions),
                  regions: pct($d.totals.regions)}
               else null end),
      files: ($d.files
              | map({file: (.filename | ltrimstr($root)),
                     lines: pct(.summary.lines),
                     functions: pct(.summary.functions),
                     regions: pct(.summary.regions)})
              | sort_by(.lines.percent, .file)),
      log: (if $status == "0" then null else ($log | split("\n") | map(select(test("^(error|warning: unused|test result|FAIL|\\s+FAIL)|panicked"))) | .[:30] | join("\n")) end) }
  | .blocked = (.status != 0 or .totals == null)
  | ., if .blocked then "" | halt_error(2) else empty end
' "$report"
