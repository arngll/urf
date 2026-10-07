#!/bin/sh
# verify-build-test.sh — specification for tools/verify.jq, the
# summary tools/verify-build.sh makes of its lint, test and
# specification records: clean only when all three are there, each
# exited 0 with a report that is neither an error nor blocked, and a
# test ran; lint's findings are listed under `clippy`.  It replaces timberwolf's
# testutil/tests/verify_gate.rs, which held the same of the old loop's
# records.  No cargo; jq only.
# Emits JSON; exit 0 = every case holds, exit 2 = blocked.
cd "$(dirname "$0")/.." || exit 1

cases=$(jq -nc '
  def records: [
    {reason: "lint", status: 0, report: {ok: true, diagnostics: 0}},
    {reason: "tests", status: 0,
     report: {errors: [], tests: {passed: 3, failed: 0, ignored: 0, not_run: [], failures: []},
              nextest: {status: 0}, doctest: {status: 0}, blocked: false}},
    {reason: "specs", status: 0,
     report: {specs: [{name: "lint-test", status: 0}], failed: [], blocked: false}}];
  def finding: {level: "warning", code: "clippy::len_zero", message: "m",
                file: "urf/src/lib.rs", line: 1, col: 1, src: null, fix: null};
  {name: "clean records are clean", in: records,
   want: {status: 0, blocked: false, clippy: 0}},
  (range(0; 3) as $i | records[$i].reason as $r
   | {name: "\($r) exiting 2 blocks", in: (records | .[$i].status = 2)},
     {name: "\($r) exiting 1 blocks", in: (records | .[$i].status = 1)},
     {name: "a blocked \($r) report blocks", in: (records | .[$i].report.blocked = true)},
     {name: "a \($r) report that is an error blocks",
      in: (records | .[$i].report = {error: "no JSON"})},
     {name: "a missing \($r) record blocks", in: (records | del(.[$i]))}
   | . + {want: {status: 2, blocked: true, clippy: 0}}),
  {name: "a run in which no test ran blocks",
   in: (records | .[1].report.tests.passed = 0),
   want: {status: 2, blocked: true, clippy: 0}},
  {name: "lint findings block, listed under clippy",
   in: (records | .[0] = {reason: "lint", status: 2, report: [finding]}),
   want: {status: 2, blocked: true, clippy: 1}},
  {name: "a failing specification blocks",
   in: (records | .[2] = {reason: "specs", status: 2,
                          report: {specs: [], failed: ["lint-test"], blocked: true}}),
   want: {status: 2, blocked: true, clippy: 0}}' 2>&1) || {
  jq -nc --arg error "$cases" '{blocked: true, error: $error}'
  exit 2
}

printf '%s\n' "$cases" | while IFS= read -r case; do
  got=$(printf '%s' "$case" | jq -c '.in[]' | jq -s -c -L tools -f tools/verify.jq 2>/dev/null)
  printf '%s' "$case" | jq -c --argjson status "$?" --arg got "$got" '
    ($got | fromjson? // {error: $got}) as $r
    | {name, want, got: {status: $status, blocked: $r.blocked, clippy: ($r.clippy | length?)}}'
done | jq -s -c '
  map(select(.got != .want)) as $failures
  | {cases: length, failed: ($failures | length), failures: $failures,
     blocked: ($failures | length > 0)}
  | ., if .blocked then "" | halt_error(2) else empty end'
