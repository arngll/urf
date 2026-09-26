#!/bin/sh
# verify-build.sh — format, lint, document, test, doctest, and check
# for unused dependencies; emit a single JSON report.  A broken doc
# link is a diagnostic like a clippy warning.
# Exit 0 = clean, exit 2 = blocking issues found.
cd "$(git rev-parse --show-toplevel)" || exit 1

unset OTEL_EXPORTER_OTLP_ENDPOINT OTEL_SERVICE_NAME

build_log=$(mktemp)
trap 'rm -f "$build_log"' EXIT

record() {
  reason=$1
  shift
  "$@" >"$build_log" 2>&1
  jq -n --arg reason "$reason" --arg status "$?" --rawfile output "$build_log" \
    '{reason: $reason, status: ($status | tonumber),
      report: ($output | fromjson? // {error: $output})}'
}

{
  record lint tools/lint.sh --check
  record tests tools/test.sh --workspace
  record metrics_tests tools/metrics-test.sh
  record test_tests tools/test-test.sh
  record interop_tests tools/interop-test.sh
  record lint_tests tools/lint-test.sh
  record metrics tools/metrics.sh
  record tla_tests tools/tla-test.sh
  record tla tools/tla.sh
  cargo test -q --doc --workspace >"$build_log" 2>&1
  printf '{"reason":"doctest","status":%d,"output":%s}\n' "$?" \
    "$(tail -n 30 "$build_log" | jq -Rs .)"
} | jq -s '
  INDEX(.reason) | map_values(del(.reason))
  | .blocked = ([.lint, .tests, .metrics_tests, .test_tests, .interop_tests, .lint_tests,
                 .metrics, .tla_tests, .tla, .doctest]
                | any(. == null or .status != 0 or (.report | objects | has("error"))))
  | { lint: .lint.report,
      build: .tests.report.errors,
      tests: .tests.report.tests,
      nextest: .tests.report.nextest,
      metrics, metrics_tests, test_tests, interop_tests, lint_tests, tla, tla_tests,
      doctest: (.doctest | if .status == 0 then {status} else . end),
      blocked }
  | ., if .blocked then "" | halt_error(2) else empty end'
