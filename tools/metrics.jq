# metrics.jq — the calculations of the metrics check, tools/metrics.sh.
# tools/metrics-tests.jq and tools/metrics-test.sh specify it.
#
# A snapshot is
#
#   {analyzer, functions: {KEY: [cyclomatic, cognitive, lines]},
#    tests: {KEY: [...]}, clones: {CRATE: n}, test_clones: {CRATE: n}}
#
# A KEY names one function: its workspace-relative file, the scopes
# around it from the outside in, and its name, joined by `::`, as in
# `aprsd/src/dupe.rs::impl Default for DupeFilter::default` or
# `urf/src/lib.rs::module tests::function outer::inner`.  It does not
# include declaration order or line numbers.  Where two functions would
# share a key, as the variants of a function under #[cfg(unix)] and
# #[cfg(not(unix))] do, each key ends in the cfg attributes on the
# function and its scopes.  If two functions still share a key, the
# snapshot fails.
#
# `functions` has the code that ships, and `tests` the functions of test
# code: test module files, `tests.rs`, files marked `#![cfg(test)]`,
# and items under `#[cfg(test)]`, `#[cfg(kani)]` or `#[test]`.  The same
# rules apply to both.  `clones` counts exact-clone pairs within code
# that ships, and `test_clones` those that touch test code, each by the
# crate of the pair's first file.
#
# An existing function's complexity may not rise, but its lines may: a
# function may grow in lines when growing makes sense, as when rustfmt
# breaks a struct literal onto one line per field.  A new function, one
# that is not in the baseline, must stay within the fixed limits.  A
# crate with no clone count in the baseline is new, and its clones are
# not checked.

def limits: [10, 15, 60];
def metric_names: ["cyclomatic", "cognitive", "lines"];
def ratchets: [true, true, false];

def count_value: type == "number" and . >= 0 and . < 9007199254740992 and floor == .;

# The file a key names.
def key_file: split("::")[0];

# The crate of a workspace-relative file: the member with the innermost
# directory that contains it.  $crates is [{name, dir}], with dir "" for
# the root.
def crate_of($crates):
  . as $file
  | [$crates[] | .dir as $dir | select($dir == "" or ($file | startswith($dir + "/")))]
  | if . == [] then null else max_by(.dir | length) | .name end;

def by_file: group_by(.file) | map({key: .[0].file, value: .}) | from_entries;

def scope_label:
  .metaVariables.single as $vars
  | if .ruleId == "trait_impl" then "impl " + $vars.TRAIT.text + " for " + $vars.SELF.text
    elif .ruleId == "impl" then "impl " + $vars.SELF.text
    else .ruleId + " " + $vars.NAME.text end
  | gsub("\\s+"; " ");

# Each function of $report with its declaration's range and the scopes
# around it.  The analyzer lists a file's functions in source order, the
# same order as the matches of the `function` rule.
def qualify($report; $nodes):
  ($nodes | map(select(.ruleId | IN("function", "module", "trait", "impl", "trait_impl")))
   | by_file) as $files
  | ($nodes | map(select(.ruleId == "cfg")) | by_file) as $cfgs
  | [$report.functions | group_by(.file)[] as $functions
     | ($files[$functions[0].file] // []) as $scopes
     | ($scopes | map(select(.ruleId == "function")) | sort_by(.range.byteOffset.start))
         as $declarations
     | if ($functions | map(.name))
          != ($declarations | map(.metaVariables.single.NAME.text))
       then error("the analyzer and the source disagree on the functions in \($functions[0].file)")
       else range(0; $functions | length) as $i
         | $declarations[$i].range as $range
         | $functions[$i] + {
             range: $range,
             scope: ([$scopes[]
                      | select(.range.byteOffset.start < $range.byteOffset.start
                               and .range.byteOffset.end >= $range.byteOffset.end)]
                     | sort_by(.range.byteOffset.start) | map(scope_label) | join("::")),
             cfg: ([$cfgs[$functions[0].file][]?
                    | select(.range.byteOffset.start <= $range.byteOffset.start
                             and .range.byteOffset.end >= $range.byteOffset.end)]
                   | sort_by(.range.byteOffset.start)
                   | map(.metaVariables.multi.secondary[]? | .text | select(startswith("#[cfg")))
                   | join(" "))}
       end];

# Where test code is.  `files` lists each file that is entirely test
# code: a `tests.rs`, a file marked `#![cfg(test)]`, and the file of a
# `#[cfg(test)] mod name;` with every module under it.  That file is
# name.rs or name/mod.rs, next to a declaring lib.rs, main.rs or mod.rs,
# and otherwise in the directory named for the declaring file.  `spans`
# has each file's test items, outermost first.  An item under an
# attribute such as `#[cfg(test)]` has a header, from the attribute to
# the item's own first line.
def test_code($nodes; $paths):
  ([$nodes[] | select(.ruleId == "test-module-file")
    | (.file | if test("(^|/)(lib|main|mod)\\.rs$") then sub("[^/]+$"; "")
               else sub("\\.rs$"; "/") end)
      + .metaVariables.single.NAME.text]) as $modules
  | ([$nodes[] | select(.ruleId == "test-crate") | .file]) as $crates
  | ([$nodes[] | select(.ruleId == "test-attribute")] | by_file
     | map_values(map(.range.start.line))) as $attributes
  | {files: ([$paths[]
              | select(test("(^|/)tests\\.rs$")
                       or (. as $f | $crates | index($f) != null)
                       or (. as $f | any($modules[]; . as $m | $f == $m + ".rs" or ($f | startswith($m + "/")))))
              | {key: ., value: true}] | from_entries),
     spans: ([$nodes[] | select(.ruleId == "test-item" or .ruleId == "test-function")]
             | by_file
             | with_entries(.key as $file | .value |= (
                 map(.range.start.line as $item
                     | {bytes: .range.byteOffset, item: $item, end: .range.end.line,
                        start: (if .ruleId == "test-item"
                                then ([$attributes[$file][]? | select(. <= $item)] | max // $item)
                                else $item end),
                        header: (.ruleId == "test-item")})
                 | sort_by(.start, - .end))))};

def in_test($code; $function):
  $code.files[$function.file]
  or any($code.spans[$function.file][]?;
         .bytes.start <= $function.range.byteOffset.start
         and .bytes.end >= $function.range.byteOffset.end);

# For each file, the source line of each line that the analyzer counts,
# and whether that line only closes delimiters.  The analyzer numbers a
# clone's lines without counting blank lines or `//` comments.
def code_lines($nodes):
  [$nodes[] | select(.ruleId == "source")
   | .range.start.line as $first
   | {key: .file,
      value: ([.text | split("\n") | to_entries[]
               | select(.value | test("^\\s*(//.*)?$") | not)
               | {line: (.key + $first),
                  closing: (.value | test("^\\s*[\\])}]+[;,]?\\s*$"))}])}]
  | from_entries;

# The code lines of one side of a clone pair.
def clone_side($lines; $file; $line; $size):
  $lines[$file] as $code
  | if ($code | type) != "array" or ($line | count_value | not) or $line < 1
       or ($size | count_value | not) or $size < 1 or $line + $size - 1 > ($code | length)
    then error("invalid clone coordinates for \($file)")
    else $code[$line - 1:$line - 1 + $size] end;

# The part of its file that a source line is in: "outside" test code, a
# test item's "header", or the test code of one file or outermost item.
def region($code; $file; $at):
  if $code.files[$file] then "file"
  else first($code.spans[$file][]? | select(.start <= $at and $at <= .end)
             | if .header and $at <= .item then "header" else "item \(.item)" end)
       // "outside" end;

# Decides whether an exact clone pair counts, and whether as test code.
# It counts when two things are true.  In each file, six consecutive
# lines of it are all outside test code or all inside one test item, and
# none of the six is in a test item's header.  And at least half its
# lines are more than closing delimiters, since those match any other
# lines that close the same depth at the same indentation.  A pair with
# any line in test code counts as test code.
def judge($code; $lines):
  . as $pair
  | clone_side($lines; .file1; .line1; .similar_lines) as $one
  | clone_side($lines; .file2; .line2; .similar_lines) as $two
  | [range(0; .similar_lines) as $i
     | [region($code; $pair.file1; $one[$i].line), region($code; $pair.file2; $two[$i].line)]]
    as $sides
  | (reduce $sides[] as $side ({run: 0, longest: 0, last: null};
       if any($side[]; . == "header") then .run = 0 | .last = null
       elif $side == .last then .run += 1
       else .run = 1 | .last = $side end
       | .longest = ([.longest, .run] | max))
     | .longest) as $run
  | ([$one[] | select(.closing | not)] | length) as $code_lines
  | {test: any($sides[]; . != ["outside", "outside"]),
     counts: ($run >= 6 and $code_lines * 2 >= .similar_lines)};

def sorted_object: to_entries | sort_by(.key) | from_entries;

# The snapshot of $report, the analyzer's report of the files of
# $crates ([{name, dir}]), with $scopes, the matches of
# metrics-scopes.yml.  `files` lists the files measured; the baseline
# leaves it out.
def snapshot($report; $scopes; $crates; $members; $analyzer):
  if $report.file_count != ($report.files | length) or ($report.functions | type) != "array"
  then error("incomplete analyzer report")
  elif ($report.duplication.clone_pairs | type) != "array"
       or $report.duplication.type1_clones
          != ([$report.duplication.clone_pairs[] | select(.clone_type == 1)] | length)
  then error("incomplete exact clone inventory")
  else . end
  | ($scopes | map(.file |= sub("^\\./"; ""))) as $nodes
  | [$report.files[].path] as $paths
  | test_code($nodes; $paths) as $code
  | code_lines($nodes) as $lines
  | (qualify($report; $nodes)
     | map({key: "\(.file)::\(.scope)::\(.name)", cfg, test: in_test($code; .),
            value: [.cyclomatic_complexity, .cognitive_complexity, .code_lines]})
     | group_by(.key)
     | map(if length > 1 then map(.key += (if .cfg == "" then "" else " \(.cfg)" end)) else . end)
     | flatten | group_by(.key)
     | map(if length > 1 then error("two functions share the key \(.[0].key)") else .[0] end))
    as $measured
  | ([$crates[].name] | unique | map({key: ., value: 0}) | from_entries) as $none
  | ([$report.duplication.clone_pairs[] | select(.clone_type == 1)
      | judge($code; $lines)
        + {crate: (.file1 | crate_of($crates)), other: (.file2 | crate_of($crates))}
      | select(.counts and (.crate == .other or $crates == $members))]) as $pairs
  | def tally($test):
      reduce ($pairs[] | select(.test == $test) | .crate) as $crate ($none; .[$crate] += 1);
    {analyzer: $analyzer,
     functions: ($measured | map(select(.test | not) | {key, value}) | from_entries),
     tests: ($measured | map(select(.test) | {key, value}) | from_entries),
     clones: tally(false),
     test_clones: tally(true),
     files: ($paths | sort)};

def valid_baseline:
  def metrics: type == "object"
    and all(.[]; type == "array" and length == 3 and all(.[]; count_value));
  def counts: type == "object" and all(.[]; count_value);
  if type == "object" and (.analyzer | type) == "string"
     and (.functions | metrics) and (.tests | metrics)
     and (.clones | counts) and (.test_clones | counts)
  then . else error("invalid metrics baseline") end;

# Whether a key's file is in one of the crates that $scope selects.  A
# null $scope selects everything; otherwise it is
# {crates: all [{name, dir}], selected: names}.
def in_scope($scope):
  $scope == null
  or ((key_file | crate_of($scope.crates)) as $crate | $scope.selected | index($crate) != null);

def compare_functions($section; $before; $after):
  [$after | to_entries[] | .key as $key | .value as $current
   | $before[$key] as $old
   | range(0; 3) as $m
   | (if $old == null then limits[$m]
      elif ratchets[$m] then $old[$m]
      else infinite end) as $limit
   | select($current[$m] > $limit)
   | {function: $key, section: $section, metric: metric_names[$m],
      kind: (if $old == null then "new" else "existing" end),
      baseline: $old[$m], limit: $limit, current: $current[$m]}];

def function_summary($before; $after; $scope):
  {current: ($after | length),
   added: ([$after | keys[] | select($before[.] == null)] | length),
   removed: ([$before | keys[] | select($after[.] == null and in_scope($scope))] | length),
   improved: ([$after | to_entries[] | .key as $key | .value as $now
               | select($before[$key] != null)
               | select(any(range(0; 3); $now[.] < $before[$key][.]))] | length)};

def compare_clones($metric; $before; $after):
  [$after | to_entries[] | select($before[.key] != null and .value > $before[.key])
   | {crate: .key, metric: $metric, kind: "existing",
      baseline: $before[.key], limit: $before[.key], current: .value}];

def clone_summary($before; $after):
  $after | with_entries(.value = {baseline: $before[.key], current: .value});

# Compares $now, a snapshot of the crates in $scope (see in_scope), with
# the baseline $base.
def compare($base; $now; $scope):
  ($base | valid_baseline) as $base
  | (if $base.analyzer != $now.analyzer
     then [{metric: "analyzer", kind: "existing",
            baseline: $base.analyzer, current: $now.analyzer}]
     else [] end
     + compare_functions("functions"; $base.functions; $now.functions)
     + compare_functions("tests"; $base.tests; $now.tests)
     + compare_clones("clones"; $base.clones; $now.clones)
     + compare_clones("test_clones"; $base.test_clones; $now.test_clones)) as $violations
  | {blocked: ($violations | length > 0),
     violations: $violations,
     functions: function_summary($base.functions; $now.functions; $scope),
     tests: function_summary($base.tests; $now.tests; $scope),
     clones: clone_summary($base.clones; $now.clones),
     test_clones: clone_summary($base.test_clones; $now.test_clones)};

def compare($base; $now): compare($base; $now; null);

# The baseline $base with its functions in the crates in $scope replaced
# by those of $now, and its clone counts too when $scope is null.  With no
# $base, it is what $now has of these.
def rebase($base; $now; $scope):
  ($base // {analyzer: $now.analyzer, functions: {}, tests: {}, clones: {}, test_clones: {}}
   | valid_baseline)
  | .analyzer = $now.analyzer
  | .functions = ((.functions | with_entries(select(.key | in_scope($scope) | not)))
                  + $now.functions)
  | .tests = ((.tests | with_entries(select(.key | in_scope($scope) | not))) + $now.tests)
  | if $scope == null
    then .clones += $now.clones | .test_clones += $now.test_clones
    else . end
  | {analyzer, clones: (.clones | sorted_object), test_clones: (.test_clones | sorted_object),
     functions: (.functions | sorted_object), tests: (.tests | sorted_object)};

# A baseline as metrics.sh writes it: one function per line.
def baseline_text:
  def lines: to_entries | map("  \(.key | tojson): \(.value | tojson)") | join(",\n");
  "{\"analyzer\": \(.analyzer | tojson),",
  " \"clones\": \(.clones | tojson),",
  " \"test_clones\": \(.test_clones | tojson),",
  " \"functions\": {",
  (.functions | lines),
  " },",
  " \"tests\": {",
  (.tests | lines),
  " }}";
