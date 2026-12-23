# metrics-tests.jq — specification for the calculations of the metrics
# check, tools/metrics.jq.  Each case states the exact result.
# Run as `jq -n -L tools -f tools/metrics-tests.jq`; tools/metrics-test.sh
# runs it with the cases that measure fixtures.
include "metrics";

def snap($functions; $clones):
  {analyzer: "rust-stats-generator fixture", functions: $functions, tests: {},
   clones: $clones, test_clones: {}};
def snap($functions): snap($functions; {a: 5});
def verdict: {blocked, violations: [.violations[] | {function, crate, metric, limit, current}
                                    | with_entries(select(.value != null))]};
def declared($rule; $start; $end; $name):
  {ruleId: $rule, file: "src/x.rs",
   range: {byteOffset: {start: $start, end: $end},
           start: {line: 0, column: 0}, end: {line: 0, column: 0}},
   metaVariables: {single: {NAME: {text: $name}}}};
def implemented($start; $end; $type; $trait):
  {ruleId: "trait_impl", file: "src/x.rs",
   range: {byteOffset: {start: $start, end: $end}},
   metaVariables: {single: {SELF: {text: $type}, TRAIT: {text: $trait}}}};
def measured($name; $metrics):
  {file: "src/x.rs", name: $name, cyclomatic_complexity: $metrics[0],
   cognitive_complexity: $metrics[1], code_lines: $metrics[2]};
def report($functions):
  {file_count: 1, files: [{path: "src/x.rs"}], functions: $functions,
   duplication: {type1_clones: 0, clone_pairs: []}};
def crates: [{name: "x", dir: "src"}];
def measure($functions; $scopes):
  snapshot(report($functions); $scopes; crates; crates; "fixture") | {functions, tests};
def none: {blocked: false, violations: []};

[
  {name: "unchanged",
   got: compare(snap({"a.rs::::f": [3, 2, 10]}); snap({"a.rs::::f": [3, 2, 10]})) | verdict,
   want: none},

  {name: "an existing function rises in both complexities",
   got: compare(snap({"a.rs::impl T::f": [3, 2, 10]}); snap({"a.rs::impl T::f": [4, 3, 11]}))
        | verdict,
   want: {blocked: true, violations: [
     {function: "a.rs::impl T::f", metric: "cyclomatic", limit: 3, current: 4},
     {function: "a.rs::impl T::f", metric: "cognitive", limit: 2, current: 3}]}},

  {name: "an existing function rises in cognitive complexity alone",
   got: compare(snap({"a.rs::::f": [3, 2, 10]}); snap({"a.rs::::f": [3, 3, 10]})) | verdict,
   want: {blocked: true, violations: [
     {function: "a.rs::::f", metric: "cognitive", limit: 2, current: 3}]}},

  {name: "an existing function grows in lines within 60",
   got: compare(snap({"a.rs::::f": [3, 2, 3]}); snap({"a.rs::::f": [3, 2, 10]})) | verdict,
   want: none},

  {name: "an existing function grows past 60 lines",
   got: compare(snap({"a.rs::::f": [3, 2, 3]}); snap({"a.rs::::f": [3, 2, 61]})) | verdict,
   want: none},

  {name: "an existing function shrinks, and clones fall",
   got: compare(snap({"a.rs::::f": [9, 9, 90]}); snap({"a.rs::::f": [2, 1, 5]}; {a: 4}))
        | {verdict: verdict, improved: .functions.improved},
   want: {verdict: none, improved: 1}},

  {name: "a new function at the limits",
   got: compare(snap({}); snap({"b.rs::::g": [10, 15, 60]})) | verdict,
   want: none},

  ({cyclomatic: [11, 15, 60], cognitive: [10, 16, 60], lines: [10, 15, 61]} | to_entries[]
   | {name: "a new function over the \(.key) limit",
      got: compare(snap({}); snap({"b.rs::::g": .value})) | verdict,
      want: {blocked: true, violations: [
        {function: "b.rs::::g", metric: .key,
         limit: ({cyclomatic: 10, cognitive: 15, lines: 60}[.key]),
         current: ({cyclomatic: 11, cognitive: 16, lines: 61}[.key])}]}}),

  {name: "a new test function over a limit",
   got: compare(snap({}); snap({}) | .tests = {"b.rs::module tests::t": [1, 0, 61]})
        | {blocked, sections: [.violations[].section]},
   want: {blocked: true, sections: ["tests"]}},

  {name: "an existing test function rises",
   got: compare(snap({}) | .tests = {"b.rs::module tests::t": [1, 0, 90]};
                snap({}) | .tests = {"b.rs::module tests::t": [2, 0, 90]})
        | {blocked, metrics: [.violations[] | [.section, .metric, .kind]]},
   want: {blocked: true, metrics: [["tests", "cyclomatic", "existing"]]}},

  {name: "clones increase in a crate",
   got: compare(snap({}); snap({}; {a: 6})) | verdict,
   want: {blocked: true, violations: [{crate: "a", metric: "clones", limit: 5, current: 6}]}},

  {name: "test clones increase in a crate",
   got: compare(snap({}) | .test_clones = {a: 1}; snap({}) | .test_clones = {a: 2})
        | [.violations[].metric],
   want: ["test_clones"]},

  {name: "a crate the baseline has no clone count for is new",
   got: compare(snap({}); snap({}; {a: 5, b: 9}) | .test_clones = {b: 3})
        | {verdict: verdict, clones: .clones.b, test_clones: .test_clones.b},
   want: {verdict: none, clones: {baseline: null, current: 9},
          test_clones: {baseline: null, current: 3}}},

  {name: "a function of one impl rises beside another impl of its trait",
   got: compare(snap({"h.rs::impl Display for Open::fmt": [1, 0, 3],
                      "h.rs::impl Display for Shut::fmt": [4, 3, 12]});
                snap({"h.rs::impl Display for Open::fmt": [4, 0, 3],
                      "h.rs::impl Display for Shut::fmt": [1, 3, 12]})) | verdict,
   want: {blocked: true, violations: [
     {function: "h.rs::impl Display for Open::fmt", metric: "cyclomatic", limit: 1, current: 4}]}},

  {name: "a new impl of a trait beside an existing one",
   got: compare(snap({"h.rs::impl Display for Open::fmt": [4, 3, 12]});
                snap({"h.rs::impl Display for Open::fmt": [4, 3, 90],
                      "h.rs::impl Display for Shut::fmt": [1, 0, 61]})) | verdict,
   want: {blocked: true, violations: [
     {function: "h.rs::impl Display for Shut::fmt", metric: "lines", limit: 60, current: 61}]}},

  {name: "a removed function",
   got: compare(snap({"a.rs::::f": [3, 2, 10]}); snap({})) | {verdict: verdict, removed: .functions.removed},
   want: {verdict: none, removed: 1}},

  {name: "narrowed to a crate, functions of other crates are not removed",
   got: compare(snap({"a/x.rs::::f": [1, 0, 1], "b/x.rs::::g": [1, 0, 1]});
                snap({"a/x.rs::::f": [1, 0, 1]});
                {crates: [{name: "a", dir: "a"}, {name: "b", dir: "b"}], selected: ["a"]})
        | .functions.removed,
   want: 0},

  {name: "a different analyzer blocks",
   got: compare(snap({}); snap({}) | .analyzer = "rust-stats-generator 9") | [.violations[].metric],
   want: ["analyzer"]},

  ([({} | .analyzer = 1), (snap({}) | del(.clones)), (snap({"a.rs::::f": [1, 0]})),
    (snap({"a.rs::::f": [1, 0, -1]})), (snap({"a.rs::::f": [1, 0, "3"]})),
    (snap({}) | .tests = []), (snap({}; {a: 1.5}))][]
   | {name: "an invalid baseline fails", got: (try (compare(.; snap({})) | "compared") catch .),
      want: "invalid metrics baseline"}),

  {name: "rebasing a narrowed run keeps the other crates and every clone count",
   got: rebase(snap({"a/x.rs::::f": [9, 9, 9], "b/x.rs::::g": [1, 0, 1]}; {a: 2, b: 3});
               snap({"a/x.rs::::h": [1, 1, 1]}; {a: 1});
               {crates: [{name: "a", dir: "a"}, {name: "b", dir: "b"}], selected: ["a"]})
        | {functions, clones},
   want: {functions: {"a/x.rs::::h": [1, 1, 1], "b/x.rs::::g": [1, 0, 1]}, clones: {a: 2, b: 3}}},

  {name: "rebasing a narrowed run records no clone count for a new crate",
   got: rebase(snap({}; {a: 2}) | .test_clones = {a: 1};
               snap({}; {b: 0}) | .test_clones = {b: 0};
               {crates: [{name: "a", dir: "a"}, {name: "b", dir: "b"}], selected: ["b"]})
        | {clones, test_clones},
   want: {clones: {a: 2}, test_clones: {a: 1}}},

  {name: "a first baseline from a narrowed run has no clone counts",
   got: rebase(null; snap({"a/x.rs::::f": [1, 0, 1]}; {a: 0}) | .test_clones = {a: 0};
               {crates: [{name: "a", dir: "a"}, {name: "b", dir: "b"}], selected: ["a"]})
        | {functions, clones, test_clones},
   want: {functions: {"a/x.rs::::f": [1, 0, 1]}, clones: {}, test_clones: {}}},

  {name: "rebasing a run of the whole workspace replaces the clone counts",
   got: rebase(snap({}; {a: 2, b: 3}) | .test_clones = {a: 1, b: 1};
               snap({}; {a: 1, b: 3}) | .test_clones = {a: 0, b: 1}; null)
        | {clones, test_clones},
   want: {clones: {a: 1, b: 3}, test_clones: {a: 0, b: 1}}},

  {name: "the snapshot keys by file, scopes and name, test items apart",
   got: measure([measured("open"; [3, 2, 14]), measured("probe"; [2, 1, 5]),
                 measured("main"; [1, 0, 4])];
                [declared("function"; 10; 40; "open"), declared("function"; 50; 70; "probe"),
                 declared("function"; 80; 90; "main"), declared("module"; 0; 45; "port"),
                 declared("test-item"; 45; 75; null)]),
   want: {functions: {"src/x.rs::::main": [1, 0, 4], "src/x.rs::module port::open": [3, 2, 14]},
          tests: {"src/x.rs::::probe": [2, 1, 5]}}},

  {name: "a function of a trait impl is keyed by its trait and type",
   got: measure([measured("fmt"; [1, 0, 3]), measured("fmt"; [2, 1, 5])];
                [declared("function"; 20; 40; "fmt"), declared("function"; 70; 90; "fmt"),
                 implemented(10; 45; "Open"; "fmt::Display"),
                 implemented(60; 95; "Shut<T,\n    U>"; "fmt::Display")]) | .functions,
   want: {"src/x.rs::impl fmt::Display for Open::fmt": [1, 0, 3],
          "src/x.rs::impl fmt::Display for Shut<T, U>::fmt": [2, 1, 5]}},

  {name: "variants under cfg attributes are keyed by them",
   got: measure([measured("f"; [1, 0, 3]), measured("f"; [1, 0, 4])];
                [declared("function"; 10; 20; "f"), declared("function"; 30; 40; "f"),
                 (declared("cfg"; 10; 20; null)
                  | .metaVariables.multi.secondary = [{text: "#[cfg(unix)]"}]),
                 (declared("cfg"; 30; 40; null)
                  | .metaVariables.multi.secondary = [{text: "#[cfg(not(unix))]"}])])
        | .functions,
   want: {"src/x.rs::::f #[cfg(not(unix))]": [1, 0, 4], "src/x.rs::::f #[cfg(unix)]": [1, 0, 3]}},

  {name: "two functions share a key",
   got: (try measure([measured("f"; [1, 0, 3]), measured("f"; [1, 0, 4])];
                     [declared("function"; 10; 20; "f"), declared("function"; 30; 40; "f")])
         catch .),
   want: "two functions share the key src/x.rs::::f"},

  {name: "the analyzer and the source disagree on the functions in a file",
   got: (try measure([measured("open"; [3, 2, 14])]; [declared("function"; 10; 40; "close")])
         catch .),
   want: "the analyzer and the source disagree on the functions in src/x.rs"},

  {name: "an incomplete clone inventory fails",
   got: (try (snapshot(report([]) | .duplication.type1_clones = 1; []; crates; crates; "fixture")
              | "measured") catch .),
   want: "incomplete exact clone inventory"},

  {name: "clone coordinates past the end of a file fail",
   got: (try (snapshot(report([]) | .duplication = {type1_clones: 1, clone_pairs: [
                {file1: "src/x.rs", line1: 1, file2: "src/x.rs", line2: 2,
                 similar_lines: 6, clone_type: 1}]};
               [{ruleId: "source", file: "src/x.rs", text: "a\nb\n",
                 range: {start: {line: 0}}}]; crates; crates; "fixture") | "measured")
         catch .),
   want: "invalid clone coordinates for src/x.rs"}
]
| map(select(.got != .want) | {name, got, want}) as $failures
| {passed: (length - ($failures | length)), failed: ($failures | length), failures: $failures,
   blocked: ($failures | length > 0)}
| ., if .blocked then "" | halt_error(2) else empty end
