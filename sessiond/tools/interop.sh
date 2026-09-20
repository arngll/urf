#!/bin/sh
# interop.sh — build ukza, then run the #[ignore]d tests that stand a
# live one up.  UKZA_SRC says where the ukza tree is.
# Exit 0 = clean, exit 2 = blocked.
cd "$(git rev-parse --show-toplevel)" || exit 1

unset OTEL_EXPORTER_OTLP_ENDPOINT OTEL_SERVICE_NAME
export NEXTEST_EXPERIMENTAL_LIBTEST_JSON=1

src=${UKZA_SRC:-/home/cross/projects/ukza}
[ -d "$src" ] || { echo "no ukza source at $src (set UKZA_SRC)" >&2; exit 2; }
(cd "$src" && cargo build --bins) >/dev/null 2>&1 || {
  echo "ukza did not build in $src" >&2
  (cd "$src" && cargo build --bins) 2>&1 | tail -n 20 >&2
  exit 2
}
export UKZA_BIN="$src/target/debug"

cargo nextest run --workspace --run-ignored only --test-threads 1 \
  --cargo-message-format json --message-format libtest-json-plus 2>/dev/null | jq -s '
  { ukza: env.UKZA_BIN,
    errors: [.[] | select(.reason == "compiler-message") | .message
        | select(.level == "warning" or .level == "error")
        | (.spans[] | select(.is_primary)) as $primary
        | {level, code: .code.code, message: .message,
           file: $primary.file_name, line: $primary.line_start,
           col: $primary.column_start,
           src: ($primary.text[0].text // null),
           fix: ([.children[] | (.spans // [])[]
                  | .suggested_replacement // empty] | .[0] // null)}]
      | unique,
    tests: {
      passed:   [.[] | select(.type == "test" and .event == "ok")]      | length,
      failed:   [.[] | select(.type == "test" and .event == "failed")]  | length,
      failures: [.[] | select(.type == "test" and .event == "failed")
                      | {name, exec_time, stdout}]}
  } | .tests.ran = (.tests.passed + .tests.failed)
    | .blocked = ((.errors | length) > 0 or .tests.failed > 0 or .tests.ran == 0)
    | ., if .blocked then "" | halt_error(2) else empty end'
