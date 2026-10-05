# metrics.jq — the pure half of the metrics ratchet.
#
# A snapshot is {functions: {key: [cyclomatic, cognitive, lines]},
# clones}.  A key names one function: file::containing_type::name, or
# file::Type as Trait::name for a function of a trait impl, and two
# functions sharing one fail the snapshot.
#
# An existing function's complexity may not rise, but its lines may: a
# function may grow in lines when growing makes sense, as when rustfmt
# breaks a struct literal onto one line per field (ukza-831.86).  A new
# function stays within the fixed limits.

def limits: [10, 15, 60];
def metric_names: ["cyclomatic", "cognitive", "lines"];
def ratchets: [true, true, false];

# Each function the analyzer reports, with the range of its
# declaration: the analyzer lists a file's functions in source order,
# as `function` in metrics-scopes.yml matches them.
def located($report; $scopes):
  ($scopes | map(select(.ruleId == "function")) | group_by(.file)
   | map({key: .[0].file, value: sort_by(.range.byteOffset.start)})
   | from_entries) as $declared
  | [$report.functions | group_by(.file)[] as $functions
     | ($declared[$functions[0].file] // []) as $declarations
     | if ($functions | map(.name))
          != ($declarations | map(.metaVariables.single.NAME.text))
       then error("the analyzer and the source disagree on the functions in \($functions[0].file)")
       else range(0; $functions | length) as $i
            | $functions[$i] + {range: $declarations[$i].range} end];

# The files of $files that are not test code throughout.  A
# `#[cfg(test)] mod name;` names the file name.rs beside the declaring
# module: next to lib.rs, main.rs or mod.rs, and in the directory named
# for any other file.
def measured_files($scopes; $files):
  $files
  - [$scopes[] | select(.ruleId == "test-module-file")
     | (.file | if test("(^|/)(lib|main|mod)\\.rs$") then sub("[^/]+$"; "")
                else sub("\\.rs$"; "/") end)
       + .metaVariables.single.NAME.text + ".rs"]
  - [$scopes[] | select(.ruleId == "test-crate") | .file];

def test_spans($scopes):
  [$scopes[] | select(.ruleId == "test-item")] | group_by(.file)
  | map({key: .[0].file, value: map(.range)}) | from_entries;

# The analyzer numbers a clone's lines counting neither blank lines nor
# comments: the line index of each line it counts, by file.
def code_lines($scopes):
  [$scopes[] | select(.ruleId == "source")
   | {key: .file,
      value: [.text | split("\n") | to_entries[]
              | select(.value | gsub("^\\s+|\\s+$"; "")
                       | length > 0 and (startswith("//") | not))
              | .key]}]
  | from_entries;

def in_test($spans; $function):
  any($spans[$function.file][]?;
      .byteOffset.start <= $function.range.byteOffset.start
      and .byteOffset.end >= $function.range.byteOffset.end);

def touches_test($spans; $lines; $file; $line; $size):
  any($lines[$file][$line - 1:$line - 1 + $size][] as $at
      | $spans[$file][]?
      | .start.line <= $at and .end.line >= $at; .);

def trait_impls($scopes):
  [$scopes[] | select(.ruleId == "trait-impl")] | group_by(.file)
  | map({key: .[0].file, value: .}) | from_entries;

# A function's key: file::containing_type::name, or for a function of a
# trait impl, whose Self type the analyzer leaves out of its
# containing_type, file::Type as Trait::name from the innermost impl
# around it.
def key($impls):
  . as $function
  | [$impls[.file][]?
     | select(.range.byteOffset.start <= $function.range.byteOffset.start
              and .range.byteOffset.end >= $function.range.byteOffset.end)]
  | max_by(.range.byteOffset.start)
  | if . == null
    then "\($function.file)::\($function.containing_type)::\($function.name)"
    else .metaVariables.single
         | "\($function.file)::\(.SELF.text | gsub("\\s+"; " ")) as \(.TRAIT.text | gsub("\\s+"; " "))::\($function.name)"
    end;

# The snapshot of $report, the analyzer's report of a tree, less every
# function and exact-clone pair in test code: in a file outside $tree
# (the files measured_files leaves) or in a `test-item` span.
def snapshot($report; $scopes; $tree):
  test_spans($scopes) as $spans
  | code_lines($scopes) as $lines
  | trait_impls($scopes) as $impls
  | ($tree | map({key: ., value: true}) | from_entries) as $measured
  | { functions:
        ([located($report; $scopes)[]
          | select($measured[.file] and (in_test($spans; .) | not))
          | {key: key($impls),
             value: [.cyclomatic_complexity, .cognitive_complexity,
                     .code_lines]}]
         | group_by(.key)
         | map(if length > 1 then error("two functions share the key \(.[0].key)")
               else .[0] end)
         | from_entries),
      clones:
        ([$report.duplication.clone_pairs[]
          | select(.clone_type == 1 and $measured[.file1] and $measured[.file2]
                   and (touches_test($spans; $lines; .file1; .line1; .similar_lines)
                        | not)
                   and (touches_test($spans; $lines; .file2; .line2; .similar_lines)
                        | not))]
         | length) };

def compare($base; $now):
  [ $now.functions | to_entries[] | .key as $key | .value as $current
    | $base.functions[$key] as $old
    | range(0; 3) as $m
    | (if $old == null then limits[$m]
       elif ratchets[$m] then $old[$m]
       else infinite end) as $limit
    | select($current[$m] > $limit)
    | {function: $key, metric: metric_names[$m], limit: $limit,
       current: $current[$m]} ]
  + (if $now.clones > $base.clones then
       [{function: null, metric: "clones", limit: $base.clones,
         current: $now.clones}]
     else [] end)
  | {blocked: (length > 0), violations: .};
