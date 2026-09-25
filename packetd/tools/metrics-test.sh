#!/bin/sh
# metrics-test.sh — specification for the metrics ratchet in
# metrics.jq.  Each case compares a baseline snapshot with a current
# one and states the exact report.  Emits JSON; exit 0 = every case
# holds, exit 2 = blocked.
cd "$(dirname "$0")/.." || exit 1

report=$(jq -nc -L tools '
  include "metrics";
  def snap($f; $c): {functions: $f, clones: $c};
  [
    {name: "unchanged",
     got: compare(snap({"a.rs::::f": [[3, 2, 10]]}; 5);
                  snap({"a.rs::::f": [[3, 2, 10]]}; 5)),
     want: {blocked: false, violations: []}},

    {name: "an existing function grows",
     got: compare(snap({"a.rs::T::f": [[3, 2, 10]]}; 5);
                  snap({"a.rs::T::f": [[4, 2, 11]]}; 5)),
     want: {blocked: true, violations: [
       {function: "a.rs::T::f", metric: "cyclomatic", limit: 3, current: 4},
       {function: "a.rs::T::f", metric: "lines", limit: 10, current: 11}]}},

    {name: "an existing function shrinks",
     got: compare(snap({"a.rs::::f": [[9, 9, 90]]}; 5);
                  snap({"a.rs::::f": [[2, 1, 5]]}; 4)),
     want: {blocked: false, violations: []}},

    {name: "a new function within the limits",
     got: compare(snap({}; 5); snap({"b.rs::::g": [[10, 15, 60]]}; 5)),
     want: {blocked: false, violations: []}},

    {name: "a new function over every limit",
     got: compare(snap({}; 5); snap({"b.rs::::g": [[11, 16, 61]]}; 5)),
     want: {blocked: true, violations: [
       {function: "b.rs::::g", metric: "cyclomatic", limit: 10, current: 11},
       {function: "b.rs::::g", metric: "cognitive", limit: 15, current: 16},
       {function: "b.rs::::g", metric: "lines", limit: 60, current: 61}]}},

    {name: "clones increase",
     got: compare(snap({}; 5); snap({}; 6)),
     want: {blocked: true, violations: [
       {function: null, metric: "clones", limit: 5, current: 6}]}},

    {name: "colliding functions reordered",
     got: compare(snap({"h.rs::fmt :: Display::fmt": [[1, 0, 3], [4, 3, 12]]}; 5);
                  snap({"h.rs::fmt :: Display::fmt": [[4, 3, 12], [1, 0, 3]]}; 5)),
     want: {blocked: false, violations: []}},

    {name: "a third colliding function is new",
     got: compare(snap({"h.rs::fmt :: Display::fmt": [[4, 3, 12], [1, 0, 3]]}; 5);
                  snap({"h.rs::fmt :: Display::fmt": [[4, 3, 12], [1, 0, 3], [12, 0, 3]]}; 5)),
     want: {blocked: true, violations: [
       {function: "h.rs::fmt :: Display::fmt", metric: "cyclomatic", limit: 10, current: 12}]}},

    {name: "a removed function",
     got: compare(snap({"a.rs::::f": [[3, 2, 10]]}; 5); snap({}; 5)),
     want: {blocked: false, violations: []}},

    {name: "the snapshot keys by file, type and name and drops test modules",
     got: snapshot(["src/x/tests.rs"]; {
       functions: [
         {file: "src/x.rs", containing_type: "Port", name: "open",
          cyclomatic_complexity: 3, cognitive_complexity: 2, code_lines: 14},
         {file: "src/x.rs", containing_type: "", name: "main",
          cyclomatic_complexity: 1, cognitive_complexity: 0, code_lines: 4},
         {file: "src/x/tests.rs", containing_type: "", name: "opens",
          cyclomatic_complexity: 1, cognitive_complexity: 0, code_lines: 9}],
       duplication: {type1_clones: 7}}),
     want: {functions: {"src/x.rs::::main": [[1, 0, 4]],
                        "src/x.rs::Port::open": [[3, 2, 14]]},
            clones: 7}}
  ]
  | map(select(.got != .want) | {name, got, want}) as $failures
  | {cases: length, failed: ($failures | length), failures: $failures,
     blocked: ($failures | length > 0)}
  | ., if .blocked then "" | halt_error(2) else empty end
' 2>&1)
status=$?
if printf '%s' "$report" | jq -e 'objects' >/dev/null 2>&1; then
  printf '%s\n' "$report"
  exit $status
fi
jq -nc --arg error "$report" '{blocked: true, error: $error}'
exit 2
