{ clippy: ([.[] | select(.reason == "compiler-message")
        | (if (.manifest_path // "") | endswith("/fuzz/Cargo.toml") then "fuzz/" else "" end)
          as $root
        | .message
        | select(.level == "warning" or .level == "error")
        | (.spans[] | select(.is_primary)) as $primary
        | {level, code: .code.code, message: .message,
           file: ($root + $primary.file_name), line: $primary.line_start,
           col: $primary.column_start,
           src: ($primary.text[0].text // null),
           fix: ([.children[] | (.spans // [])[]
                  | .suggested_replacement // empty] | .[0] // null)}]
      | unique),
    il2p: ([.[] | select(.reason == "il2p")] | first | del(.reason)),
    rs: ([.[] | select(.reason == "rs")] | first | del(.reason)),
    metrics: ([.[] | select(.reason == "metrics")] | first | del(.reason)),
    tla_tests: ([.[] | select(.reason == "tla_tests")] | first | del(.reason)),
    tla: ([.[] | select(.reason == "tla")] | first | del(.reason)),
    fuzz_tests: ([.[] | select(.reason == "fuzz_tests")] | first | del(.reason)),
    test_tests: ([.[] | select(.reason == "test_tests")] | first | del(.reason)),
    lint_tests: ([.[] | select(.reason == "lint_tests")] | first | del(.reason)),
    coverage_tests: ([.[] | select(.reason == "coverage_tests")] | first | del(.reason)),
    clippy_process: ([.[] | select(.reason == "clippy_status")] | first | del(.reason)),
    nextest: ([.[] | select(.reason == "nextest")] | first | del(.reason)),
    tests: {
      passed:   [.[] | select(.type == "test" and .event == "ok")]      | length,
      failed:   [.[] | select(.type == "test" and .event == "failed")]  | length,
      ignored:  [.[] | select(.type == "test" and .event == "ignored")] | length,
      failures: [.[] | select(.type == "test" and .event == "failed")
                      | {name, exec_time, stdout}]}
  } | .blocked = ((.clippy | length) > 0 or .tests.failed > 0
      or .il2p.status != 0 or .il2p.report.blocked != false
      or .rs.status != 0 or .rs.report.blocked != false
      or .metrics.status != 0 or .metrics.report.blocked != false
      or .tla_tests.status != 0 or .tla_tests.report.blocked != false
      or .tla.status != 0 or .tla.report.blocked != false
      or .fuzz_tests.status != 0 or .fuzz_tests.report.blocked != false
      or .test_tests.status != 0 or .test_tests.report.blocked != false
      or .lint_tests.status != 0 or .lint_tests.report.blocked != false
      or .coverage_tests.status != 0 or .coverage_tests.report.blocked != false
      or .clippy_process.status != 0 or .nextest.status != 0
      or (.tests.passed + .tests.failed) == 0)
    | ., if .blocked then "" | halt_error(2) else empty end
