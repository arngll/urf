#!/bin/sh
# verify-build.sh — format, lint, document, test, doctest, and check
# for unused dependencies; emit a single JSON report.  A broken doc
# link is a diagnostic like a clippy warning.
# Exit 0 = clean, exit 2 = blocking issues found.
cd "$(git rev-parse --show-toplevel)" || exit 1

unset OTEL_EXPORTER_OTLP_ENDPOINT OTEL_SERVICE_NAME
export NEXTEST_EXPERIMENTAL_LIBTEST_JSON=1

cargo fmt --all
cargo clippy --fix --allow-dirty --workspace --all-targets >/dev/null 2>&1

build_log=$(mktemp)
trap 'rm -f "$build_log"' EXIT

{
  tools/metrics-test.sh >"$build_log" 2>&1
  jq -n --arg status "$?" --rawfile output "$build_log" \
    '{reason:"metrics_tests", status:($status | tonumber), report:($output | fromjson? // {error:$output})}'
  tools/test-test.sh >"$build_log" 2>&1
  jq -n --arg status "$?" --rawfile output "$build_log" \
    '{reason:"test_tests", status:($status | tonumber), report:($output | fromjson? // {error:$output})}'
  tools/metrics.sh >"$build_log" 2>&1
  jq -n --arg status "$?" --rawfile output "$build_log" \
    '{reason:"metrics", status:($status | tonumber), report:($output | fromjson? // {error:$output})}'
  cargo clippy -q --workspace --all-targets --message-format=json 2>/dev/null
  RUSTDOCFLAGS='-D warnings' cargo doc -q --no-deps --workspace --message-format=json 2>/dev/null
  machete=$(cargo machete 2>&1)
  jq -n -L tools --arg status "$?" --arg output "$machete" \
    'include "diagnostics"; machete_record | .status |= tonumber'
  cargo nextest run --workspace --message-format libtest-json-plus 2>"$build_log"
  printf '{"reason":"nextest","status":%d,"stderr":%s}\n' "$?" \
    "$(tail -n 30 "$build_log" | jq -Rs .)"
  cargo test -q --doc --workspace >"$build_log" 2>&1
  printf '{"reason":"doctest","status":%d,"output":%s}\n' "$?" \
    "$(tail -n 30 "$build_log" | jq -Rs .)"
} | jq -L tools -s '
  include "diagnostics";
  { clippy: diagnostics,
    metrics: ([.[] | select(.reason == "metrics")] | first | del(.reason)),
    metrics_tests: ([.[] | select(.reason == "metrics_tests")] | first | del(.reason)),
    test_tests: ([.[] | select(.reason == "test_tests")] | first | del(.reason)),
    tests: {
      passed:   [.[] | select(.type == "test" and .event == "ok")]      | length,
      failed:   [.[] | select(.type == "test" and .event == "failed")]  | length,
      not_run:  ([.[] | select(.type == "suite" and (.ignored // 0) > 0)
                      | {binary: "\(.nextest.crate)::\(.nextest.test_binary)", ignored}]
                 | group_by(.binary)
                 | map({binary: .[0].binary, ignored: (map(.ignored) | max)})),
      failures: [.[] | select(.type == "test" and .event == "failed")
                      | {name, exec_time, stdout}]},
    machete: ([.[] | select(.reason == "machete")] | first
              | if .status == 0 then {status} else . end),
    nextest: ([.[] | select(.reason == "nextest")] | first
              | if .status == 0 then {status} else . end),
    doctest: ([.[] | select(.reason == "doctest")] | first
              | if .status == 0 then {status} else . end)
  } | .tests.ignored = ([.tests.not_run[].ignored] | add // 0)
    | .tests.total = (.tests.passed + .tests.failed + .tests.ignored)
    | .blocked = ((.clippy | length) > 0 or .tests.failed > 0
                  or .metrics.status != 0 or .metrics.report.blocked != false
                  or .metrics_tests.status != 0 or .metrics_tests.report.blocked != false
                  or .test_tests.status != 0 or .test_tests.report.blocked != false
                  or .machete.status != 0 or .nextest.status != 0
                  or .doctest.status != 0 or .tests.total == 0)
    | ., if .blocked then "" | halt_error(2) else empty end'
