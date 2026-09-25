#!/bin/sh
# test.sh — build + test in one pass; emit JSON diagnostics and results.
# Accepts optional args passed through to nextest (e.g., -p crate, filter).
# Default: --workspace. Exit 0 = clean, exit 2 = blocked.
cd "$(git rev-parse --show-toplevel)" || exit 1

unset OTEL_EXPORTER_OTLP_ENDPOINT OTEL_SERVICE_NAME
export NEXTEST_EXPERIMENTAL_LIBTEST_JSON=1

log=$(mktemp) || exit 2
trap 'rm -f "$log"' EXIT HUP INT TERM

if [ $# -eq 0 ]; then set -- --workspace; fi
{
  cargo nextest run "$@" --cargo-message-format json \
    --message-format libtest-json-plus 2>"$log"
  printf '{"reason":"nextest","status":%d,"stderr":%s}\n' "$?" \
    "$(tail -n 30 "$log" | jq -Rs .)"
} | jq -L tools -s '
  include "diagnostics";
  { errors: diagnostics,
    tests: {
      passed:   [.[] | select(.type == "test" and .event == "ok")]      | length,
      failed:   [.[] | select(.type == "test" and .event == "failed")]  | length,
      not_run:  ([.[] | select(.type == "suite" and (.ignored // 0) > 0)
                      | {binary: "\(.nextest.crate)::\(.nextest.test_binary)", ignored}]
                 | group_by(.binary)
                 | map({binary: .[0].binary, ignored: (map(.ignored) | max)})),
      failures: [.[] | select(.type == "test" and .event == "failed")
                      | {name, exec_time, stdout}]},
    nextest: ([.[] | select(.reason == "nextest")] | first
              | if .status == 0 then {status} else {status, stderr} end)
  } | .tests.ignored = ([.tests.not_run[].ignored] | add // 0)
    | .blocked = ((.errors | length) > 0 or .tests.failed > 0
      or (.tests.passed + .tests.failed) == 0 or .nextest.status != 0)
    | ., if .blocked then "" | halt_error(2) else empty end'
