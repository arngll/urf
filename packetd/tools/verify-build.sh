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
cd "$(git rev-parse --show-toplevel)" || exit 1

unset OTEL_EXPORTER_OTLP_ENDPOINT OTEL_SERVICE_NAME
export NEXTEST_EXPERIMENTAL_LIBTEST_JSON=1

cargo fmt
cargo clippy --fix --allow-dirty --workspace --all-targets >/dev/null 2>&1

build_log=$(mktemp)
trap 'rm -f "$build_log"' EXIT

{
  cargo clippy -q --workspace --all-targets --message-format=json 2>/dev/null
  RUSTDOCFLAGS='-D warnings' cargo doc -q --no-deps --workspace --message-format=json 2>/dev/null
  cargo nextest run --workspace --message-format libtest-json-plus 2>"$build_log"
  printf '{"reason":"nextest","status":%d,"stderr":%s}\n' "$?" \
    "$(tail -n 30 "$build_log" | jq -Rs .)"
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
      not_run:  ([.[] | select(.type == "suite" and (.ignored // 0) > 0)
                      | {binary: .nextest.test_binary, ignored}]
                 | group_by(.binary)
                 | map({binary: .[0].binary, ignored: (map(.ignored) | max)})),
      failures: [.[] | select(.type == "test" and .event == "failed")
                      | {name, exec_time, stdout}]},
    nextest: ([.[] | select(.reason == "nextest")] | first
              | if .status == 0 then {status} else . end)
  } | .tests.ignored = ([.tests.not_run[].ignored] | add // 0)
    | .tests.ran = (.tests.passed + .tests.failed + .tests.ignored)
    | .blocked = ((.clippy | length) > 0 or .tests.failed > 0
                  or .nextest.status != 0 or .tests.ran == 0)
    | ., if .blocked then "" | halt_error(2) else empty end'
