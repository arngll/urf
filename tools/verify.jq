# verify.jq — tools/verify-build.sh's report, from the records it
# slurps: {reason: "lint"|"tests"|"specs", status: N, report: R}, R
# being tools/lint.sh's, tools/test.sh's and the specifications' JSON
# (or {error: TEXT} when one printed none).  Blocked when a record is
# missing, a gate exits nonzero, a report is an error or blocked, or no
# test ran.  tools/verify-build-test.sh specifies it.

def gate($name): [.[] | select(.reason == $name)] | first;

# A gate's record is clean when it exited 0 with a report that is
# neither an error nor blocked.
def clean:
  . != null and .status == 0
  and (.report | type == "object" and (has("error") | not)
       and (.blocked // false) == false);

gate("lint") as $lint
| gate("tests") as $tests
| gate("specs") as $specs
| { clippy: ($lint.report | if type == "array" then . else [] end),
    lint: ($lint | if . == null then null
                   elif clean then {status}
                   else {status} + (if .report | type == "object" then {report} else {} end) end),
    build: ($tests.report.errors // []),
    tests: ($tests.report.tests // {passed: 0, failed: 0, ignored: 0}),
    nextest: ($tests.report.nextest // null),
    doctest: ($tests.report.doctest // null),
    specs: ($specs | if . == null then null
                     elif clean then {status, failed: []}
                     else {status} + (.report | objects | {failed, specs, error}
                                      | with_entries(select(.value != null))) end)
  }
  + (if $tests != null and ($tests.report | type == "object" and has("error"))
     then {error: $tests.report.error} else {} end)
  | .blocked = (($lint | clean | not) or ($tests | clean | not)
               or ($specs | clean | not)
               or (.tests.passed + .tests.failed) == 0)
  | ., if .blocked then "" | halt_error(2) else empty end
