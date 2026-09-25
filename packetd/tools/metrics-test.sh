#!/bin/sh
# metrics-test.sh — specification for the metrics ratchet in
# metrics.sh and metrics.jq.  Each case states the exact result.
# Emits JSON; exit 0 = every case holds, exit 2 = blocked.
cd "$(dirname "$0")/.." || exit 1

fixture=$(tools/metrics.sh --snapshot tools/testdata/metrics 2>/dev/null |
  jq -c '{functions: (.functions | keys), clones}' 2>/dev/null)
[ -n "$fixture" ] || fixture='"metrics.sh --snapshot failed"'
unparsed=$(tools/metrics.sh --snapshot tools/testdata/metrics-unparsed 2>/dev/null |
  jq -c '{blocked, unmeasured}' 2>/dev/null)
[ -n "$unparsed" ] || unparsed='"metrics.sh --snapshot printed no report"'

report=$(jq -nc -L tools --argjson fixture "$fixture" --argjson unparsed "$unparsed" '
  include "metrics";
  def snap($f; $c): {functions: $f, clones: $c};
  def declared($rule; $start; $end; $name):
    {ruleId: $rule, file: "src/x.rs",
     range: {byteOffset: {start: $start, end: $end}},
     metaVariables: {single: {NAME: {text: $name}}}};
  def implemented($start; $end; $type; $trait):
    {ruleId: "trait-impl", file: "src/x.rs",
     range: {byteOffset: {start: $start, end: $end}},
     metaVariables: {single: {SELF: {text: $type}, TRAIT: {text: $trait}}}};
  def measured($name; $type; $metrics):
    {file: "src/x.rs", containing_type: $type, name: $name,
     cyclomatic_complexity: $metrics[0], cognitive_complexity: $metrics[1],
     code_lines: $metrics[2]};
  [
    {name: "unchanged",
     got: compare(snap({"a.rs::::f": [3, 2, 10]}; 5);
                  snap({"a.rs::::f": [3, 2, 10]}; 5)),
     want: {blocked: false, violations: []}},

    {name: "an existing function grows",
     got: compare(snap({"a.rs::T::f": [3, 2, 10]}; 5);
                  snap({"a.rs::T::f": [4, 2, 11]}; 5)),
     want: {blocked: true, violations: [
       {function: "a.rs::T::f", metric: "cyclomatic", limit: 3, current: 4}]}},

    {name: "an existing function rises in complexity alone",
     got: compare(snap({"a.rs::::f": [3, 2, 10]}; 5);
                  snap({"a.rs::::f": [3, 3, 10]}; 5)),
     want: {blocked: true, violations: [
       {function: "a.rs::::f", metric: "cognitive", limit: 2, current: 3}]}},

    {name: "an existing function grows in lines within 60",
     got: compare(snap({"a.rs::::f": [3, 2, 3]}; 5);
                  snap({"a.rs::::f": [3, 2, 10]}; 5)),
     want: {blocked: false, violations: []}},

    {name: "an existing function grows past 60 lines",
     got: compare(snap({"a.rs::::f": [3, 2, 3]}; 5);
                  snap({"a.rs::::f": [3, 2, 61]}; 5)),
     want: {blocked: false, violations: []}},

    {name: "an existing function shrinks",
     got: compare(snap({"a.rs::::f": [9, 9, 90]}; 5);
                  snap({"a.rs::::f": [2, 1, 5]}; 4)),
     want: {blocked: false, violations: []}},

    {name: "a new function within the limits",
     got: compare(snap({}; 5); snap({"b.rs::::g": [10, 15, 60]}; 5)),
     want: {blocked: false, violations: []}},

    {name: "a new function over every limit",
     got: compare(snap({}; 5); snap({"b.rs::::g": [11, 16, 61]}; 5)),
     want: {blocked: true, violations: [
       {function: "b.rs::::g", metric: "cyclomatic", limit: 10, current: 11},
       {function: "b.rs::::g", metric: "cognitive", limit: 15, current: 16},
       {function: "b.rs::::g", metric: "lines", limit: 60, current: 61}]}},

    {name: "clones increase",
     got: compare(snap({}; 5); snap({}; 6)),
     want: {blocked: true, violations: [
       {function: null, metric: "clones", limit: 5, current: 6}]}},

    {name: "a function of one impl rises beside another impl of its trait",
     got: compare(snap({"h.rs::Open as Display::fmt": [1, 0, 3],
                        "h.rs::Shut as Display::fmt": [4, 3, 12]}; 5);
                  snap({"h.rs::Open as Display::fmt": [4, 0, 3],
                        "h.rs::Shut as Display::fmt": [1, 3, 12]}; 5)),
     want: {blocked: true, violations: [
       {function: "h.rs::Open as Display::fmt", metric: "cyclomatic", limit: 1, current: 4}]}},

    {name: "a new impl of a trait beside an existing one",
     got: compare(snap({"h.rs::Open as Display::fmt": [4, 3, 12]}; 5);
                  snap({"h.rs::Open as Display::fmt": [4, 3, 90],
                        "h.rs::Shut as Display::fmt": [1, 0, 61]}; 5)),
     want: {blocked: true, violations: [
       {function: "h.rs::Shut as Display::fmt", metric: "lines", limit: 60, current: 61}]}},

    {name: "a removed function",
     got: compare(snap({"a.rs::::f": [3, 2, 10]}; 5); snap({}; 5)),
     want: {blocked: false, violations: []}},

    {name: "the snapshot keys by file, type and name, less test items",
     got: snapshot(
       {files: [{path: "src/x.rs"}],
        functions: [measured("open"; "Port"; [3, 2, 14]),
                    measured("probe"; "Port"; [2, 1, 5]),
                    measured("main"; ""; [1, 0, 4])],
        duplication: {clone_pairs: []}};
       [declared("function"; 10; 40; "open"),
        declared("function"; 50; 70; "probe"),
        declared("function"; 80; 90; "main"),
        declared("test-item"; 45; 75; null)];
       ["src/x.rs"]),
     want: {functions: {"src/x.rs::::main": [1, 0, 4],
                        "src/x.rs::Port::open": [3, 2, 14]},
            clones: 0}},

    {name: "a function of a trait impl is keyed by its type and trait",
     got: snapshot(
       {files: [{path: "src/x.rs"}],
        functions: [measured("fmt"; "fmt :: Display"; [1, 0, 3]),
                    measured("fmt"; "fmt :: Display"; [2, 1, 5])],
        duplication: {clone_pairs: []}};
       [declared("function"; 20; 40; "fmt"),
        declared("function"; 70; 90; "fmt"),
        implemented(10; 45; "Open"; "fmt::Display"),
        implemented(60; 95; "Shut<T,\n    U>"; "fmt::Display")];
       ["src/x.rs"]),
     want: {functions: {"src/x.rs::Open as fmt::Display::fmt": [1, 0, 3],
                        "src/x.rs::Shut<T, U> as fmt::Display::fmt": [2, 1, 5]},
            clones: 0}},

    {name: "two functions share a key",
     got: (try snapshot(
             {files: [{path: "src/x.rs"}],
              functions: [measured("f"; ""; [1, 0, 3]), measured("f"; ""; [1, 0, 4])],
              duplication: {clone_pairs: []}};
             [declared("function"; 10; 20; "f"), declared("function"; 30; 40; "f")];
             ["src/x.rs"])
           catch .),
     want: "two functions share the key src/x.rs::::f"},

    {name: "the analyzer and the source disagree on the functions in a file",
     got: (try snapshot(
             {files: [{path: "src/x.rs"}],
              functions: [measured("open"; "Port"; [3, 2, 14])],
              duplication: {clone_pairs: []}};
             [declared("function"; 10; 40; "close")];
             ["src/x.rs"])
           catch .),
     want: "the analyzer and the source disagree on the functions in src/x.rs"},

    {name: "test modules, test files and cfg(test) items are not measured",
     got: $fixture,
     want: {functions: ["again.rs::::twice", "lib.rs::::open", "lib.rs::Port::close",
                        "link.rs::::dial", "once.rs::::twice",
                        "shown.rs::Open as fmt::Display::fmt",
                        "shown.rs::Shut as fmt::Display::fmt"],
            clones: 1}},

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
