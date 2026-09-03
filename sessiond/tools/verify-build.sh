#!/bin/sh
# verify-build.sh — format, lint, test; emit a single JSON report.
# Exit 0 = clean, exit 2 = blocking issues found.
cd "$(git rev-parse --show-toplevel)" || exit 1

unset OTEL_EXPORTER_OTLP_ENDPOINT OTEL_SERVICE_NAME
export NEXTEST_EXPERIMENTAL_LIBTEST_JSON=1

cargo fmt --all
cargo clippy --fix --allow-dirty --workspace --all-targets >/dev/null 2>&1

{
  cargo clippy -q --workspace --all-targets --message-format=json 2>/dev/null
  cargo nextest run --workspace --message-format libtest-json-plus 2>/dev/null
} | jq -s '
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
      ignored:  [.[] | select(.type == "test" and .event == "ignored")] | length,
      failures: [.[] | select(.type == "test" and .event == "failed")
                      | {name, exec_time, stdout}]}
  } | .blocked = ((.clippy | length) > 0 or .tests.failed > 0
      or (.tests.passed + .tests.failed) == 0)
    | ., if .blocked then "" | halt_error(2) else empty end'
