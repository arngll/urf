#!/bin/sh
# metrics-test.sh — specification for the metrics ratchet in
# metrics.sh and metrics.jq.  Each case states the exact result.
# Emits JSON; exit 0 = every case holds, exit 2 = blocked.
cd "$(dirname "$0")/.." || exit 1

fixture=$(tools/metrics.sh --functions tools/testdata/metrics 2>/dev/null |
  jq -c 'keys' 2>/dev/null)
[ -n "$fixture" ] || fixture='"metrics.sh --functions failed"'
unparsed=$(tools/metrics.sh --functions tools/testdata/metrics-unparsed 2>/dev/null |
  jq -c '{blocked, unmeasured}' 2>/dev/null)
[ -n "$unparsed" ] || unparsed='"metrics.sh --functions printed no report"'

report=$(jq -nc -L tools --argjson fixture "$fixture" --argjson unparsed "$unparsed" '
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
       {function: "a.rs::T::f", metric: "cyclomatic", limit: 3, current: 4}]}},

    {name: "an existing function rises in complexity alone",
     got: compare(snap({"a.rs::::f": [[3, 2, 10]]}; 5);
                  snap({"a.rs::::f": [[3, 3, 10]]}; 5)),
     want: {blocked: true, violations: [
       {function: "a.rs::::f", metric: "cognitive", limit: 2, current: 3}]}},

    {name: "an existing function grows in lines within 60",
     got: compare(snap({"a.rs::::f": [[3, 2, 3]]}; 5);
                  snap({"a.rs::::f": [[3, 2, 10]]}; 5)),
     want: {blocked: false, violations: []}},

    {name: "an existing function grows past 60 lines",
     got: compare(snap({"a.rs::::f": [[3, 2, 3]]}; 5);
                  snap({"a.rs::::f": [[3, 2, 61]]}; 5)),
     want: {blocked: false, violations: []}},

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

    {name: "a third colliding function over 60 lines",
     got: compare(snap({"h.rs::fmt :: Display::fmt": [[4, 3, 12], [1, 0, 3]]}; 5);
                  snap({"h.rs::fmt :: Display::fmt": [[4, 3, 12], [1, 0, 3], [1, 0, 61]]}; 5)),
     want: {blocked: true, violations: [
       {function: "h.rs::fmt :: Display::fmt", metric: "lines", limit: 60, current: 61}]}},

    {name: "a colliding function grows in lines beside a new one",
     got: compare(snap({"h.rs::fmt :: Display::fmt": [[4, 3, 12], [1, 0, 3]]}; 5);
                  snap({"h.rs::fmt :: Display::fmt": [[4, 3, 90], [1, 0, 3], [1, 0, 5]]}; 5)),
     want: {blocked: false, violations: []}},

    {name: "a removed function",
     got: compare(snap({"a.rs::::f": [[3, 2, 10]]}; 5); snap({}; 5)),
     want: {blocked: false, violations: []}},

    {name: "the snapshot keys by file, type and name",
     got: snapshot({
       functions: [
         {file: "src/x.rs", containing_type: "Port", name: "open",
          cyclomatic_complexity: 3, cognitive_complexity: 2, code_lines: 14},
         {file: "src/x.rs", containing_type: "", name: "main",
          cyclomatic_complexity: 1, cognitive_complexity: 0, code_lines: 4}],
       duplication: {type1_clones: 7}}),
     want: {functions: {"src/x.rs::::main": [[1, 0, 4]],
                        "src/x.rs::Port::open": [[3, 2, 14]]},
            clones: 7}},

    {name: "test modules, test files and cfg(test) items are not measured",
     got: $fixture,
     want: ["lib.rs::::open", "lib.rs::Port::close", "link.rs::::dial"]},

    {name: "a file the analyzer cannot parse blocks rather than vanishing",
     got: $unparsed,
     want: {blocked: true, unmeasured: ["broken.rs"]}}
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
