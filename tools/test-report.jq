# test-report.jq — the report of a nextest run: the compiler's
# warnings and errors, the test counts and failures, and nextest's
# status, from cargo's and nextest's JSON messages slurped with the
# `{"reason":"nextest","status":N,"stderr":S}` record the caller
# appends.  Blocked on an error, a failed test, no test run, or nextest
# exiting nonzero.  tools/test.sh and tools/interop.sh use it;
# tools/test-test.sh and tools/interop-test.sh specify them.

def report:
  { errors: [.[] | select(.reason == "compiler-message") | .message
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
      ignored:  [.[] | select(.type == "test" and .event == "ignored")] | length,
      failures: [.[] | select(.type == "test" and .event == "failed")
                      | {name, exec_time, stdout}]},
    nextest: ([.[] | select(.reason == "nextest")] | first
              | if .status == 0 then {status} else {status, stderr} end)
  } | .blocked = ((.errors | length) > 0 or .tests.failed > 0
      or (.tests.passed + .tests.failed) == 0 or .nextest.status != 0);
