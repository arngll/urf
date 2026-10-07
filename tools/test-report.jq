# test-report.jq — the report of a nextest run: the compiler's
# warnings and errors, the test counts and failures, the binaries whose
# ignored tests did not run, the doctests when the caller ran them,
# and nextest's status, from cargo's and nextest's JSON messages
# slurped with the `{"reason":"nextest","status":N,"stderr":S}` record
# (and `{"reason":"doctest","status":N,"output":S}`) the caller
# appends.  Blocked on an error, a failed test, no test run, nextest
# exiting nonzero, or failed doctests.  tools/test.sh and
# tools/interop.sh use it; tools/test-test.sh and tools/interop-test.sh
# specify them.

include "diagnostics";

def report:
  { errors: diagnostics,
    tests: {
      passed:   [.[] | select(.type == "test" and .event == "ok")]      | length,
      failed:   [.[] | select(.type == "test" and .event == "failed")]  | length,
      ignored:  [.[] | select(.type == "test" and .event == "ignored")] | length,
      # nextest emits no per-test event for an ignored test, so the
      # binaries holding them are named from the suite events, one per
      # binary: each of a binary's suite events repeats its whole count.
      not_run:  ([.[] | select(.type == "suite" and (.ignored // 0) > 0)
                      | {binary: "\(.nextest.crate)::\(.nextest.test_binary)", ignored}]
                 | group_by(.binary)
                 | map({binary: .[0].binary, ignored: (map(.ignored) | max)})),
      failures: [.[] | select(.type == "test" and .event == "failed")
                      | {name, exec_time, stdout}]},
    nextest: ([.[] | select(.reason == "nextest")] | first
              | if .status == 0 then {status} else {status, stderr} end),
    doctest: ([.[] | select(.reason == "doctest")] | first
              | if . == null then null
                elif .status == 0 then {status} + (if .skipped then {skipped} else {} end)
                else {status, output} end)
  } | .tests.ignored = ([.tests.ignored, ([.tests.not_run[].ignored] | add // 0)] | max)
    | if .doctest == null then del(.doctest) else . end
    | .blocked = ((.errors | length) > 0 or .tests.failed > 0
      or (.tests.passed + .tests.failed) == 0 or .nextest.status != 0
      or (.doctest.status // 0) != 0);
