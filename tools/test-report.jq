# test-report.jq — the report of a nextest run: the compiler's
# warnings and errors, the test counts and failures, the binaries whose
# ignored tests did not run, the doctests when the caller ran them,
# and nextest's status.  The input is cargo's and nextest's JSON
# messages, slurped with the records that the caller appends,
# `{"reason":"nextest","status":N,"stderr":S}` and, if it ran the
# doctests, `{"reason":"doctest","status":N,"output":S}`.  The report is
# blocked on an error, a failed test, no test run, nextest exiting
# nonzero, or failed doctests.  tools/test.sh and
# tools/interop.sh use it; tools/test-test.sh and tools/interop-test.sh
# specify them.

include "diagnostics";

def report:
  [.[] | select(.type == "test" and (.event == "ok" or .event == "failed"))
       | .name | split("$")[0]] as $ran
  | { errors: diagnostics,
    tests: {
      passed:   [.[] | select(.type == "test" and .event == "ok")]      | length,
      failed:   [.[] | select(.type == "test" and .event == "failed")]  | length,
      # nextest emits no per-test event for an ignored test, so the
      # binaries that contain them are found from the suite events.  Each
      # suite event of a binary repeats its whole count, so only one per
      # binary is used.
      not_run:  ([.[] | select(.type == "suite")
                      | {binary: "\(.nextest.crate)::\(.nextest.test_binary)", test_count, ignored}]
                 | group_by(.binary)
                 | map(.[0].binary as $binary
                       | (map(.test_count) | max) as $selected
                       | ($ran | map(select(. == $binary)) | length) as $finished
                       | {binary: $binary,
                          ignored: ([(map(.ignored) | max) // 0, $selected - $finished] | min)}
                       | select(.ignored > 0))),
      failures: [.[] | select(.type == "test" and .event == "failed")
                      | {name, exec_time, stdout}]},
    nextest: ([.[] | select(.reason == "nextest")] | first
              | if .status == 0 then {status} else {status, stderr} end),
    doctest: ([.[] | select(.reason == "doctest")] | first
              | if . == null then null
                elif .status == 0 then {status} + (if .skipped then {skipped} else {} end)
                else {status, output} end)
  } | .tests.ignored = ([.tests.not_run[].ignored] | add // 0)
    | if .doctest == null then del(.doctest) else . end
    | .blocked = ((.errors | length) > 0 or .tests.failed > 0
      or (.tests.passed + .tests.failed) == 0 or .nextest.status != 0
      or (.doctest.status // 0) != 0);
