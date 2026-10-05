def identity: [.root, .file, .containing_type, .name] | tojson;

def count_value: type == "number" and . >= 0 and . < 9007199254740992 and floor == .;
def nonempty_string: type == "string" and length > 0;

def valid_snapshot:
  if .schema != 1 or (.analyzer | nonempty_string | not)
    or .roots != ["src", "noded", "ttylinkd"]
    or (.exact_clone_blocks | count_value | not)
    or (.functions | type != "array") then error("invalid metrics snapshot header")
  elif (all(.functions[];
    (.root == "src" or .root == "noded" or .root == "ttylinkd")
    and (.file | nonempty_string)
    and (.file | startswith("/") or (split("/") | any(. == "..")) | not)
    and (.containing_type | type == "string") and (.name | nonempty_string)
    and (.cyclomatic_complexity | count_value)
    and (.cognitive_complexity | count_value) and (.code_lines | count_value)) | not)
    then error("invalid function metrics")
  elif (.functions | group_by(identity) | any(length != 1)) then error("duplicate function identity")
  elif . as $snapshot | any(.roots[]; . as $root | all($snapshot.functions[]; .root != $root))
    then error("a source root has no function metrics")
  else . end;

def function_index: reduce .functions[] as $function ({}; .[$function | identity] = $function);

def compare($baseline; $current):
  ($baseline | valid_snapshot) as $base |
  ($current | valid_snapshot) as $now |
  if $base.analyzer != $now.analyzer then error("analyzer version differs from baseline") else . end |
  ($base | function_index) as $before |
  ($now | function_index) as $after |
  {cyclomatic_complexity: 10, cognitive_complexity: 15, code_lines: 60} as $limits |
  [ $now.functions[] as $function |
    ($function | identity) as $id |
    $before[$id] as $old |
    (if $old == null then $limits
     else $old | {cyclomatic_complexity, cognitive_complexity} end) as $bounds |
    ($bounds | keys[]) as $metric |
    $bounds[$metric] as $limit |
    select($function[$metric] > $limit) |
    {function: ($function | {root, file, containing_type, name}), metric: $metric,
     kind: (if $old == null then "new" else "existing" end),
     baseline: $old[$metric], limit: $limit, current: $function[$metric]}
  ] as $functions |
  {violations: ($functions +
    if $now.exact_clone_blocks > $base.exact_clone_blocks then
      [{metric:"exact_clone_blocks", baseline:$base.exact_clone_blocks,
        limit:$base.exact_clone_blocks, current:$now.exact_clone_blocks}]
    else [] end),
   functions: {
     current: ($now.functions | length),
     added: ([$after | keys[] | select($before[.] == null)] | length),
     removed: ([$before | keys[] | select($after[.] == null)] | length),
     improved: ([$after | keys[] as $id | select($before[$id] != null) |
       select(any($limits | keys[]; . as $metric | $after[$id][$metric] < $before[$id][$metric]))] | length)
   },
   exact_clone_blocks: {baseline:$base.exact_clone_blocks, current:$now.exact_clone_blocks}}
  | .blocked = (.violations | length > 0);

def scope_label:
  .metaVariables.single as $vars |
  if .ruleId == "trait_impl" then "impl " + $vars.TRAIT.text + " for " + $vars.SELF.text
  elif .ruleId == "impl" then "impl " + $vars.SELF.text
  else .ruleId + " " + $vars.NAME.text end | gsub("\\s+"; " ");

def qualify($scopes):
  ($scopes | map(.file |= sub("^\\./"; "")) | group_by(.file) |
    map({key:.[0].file, value:.}) | from_entries) as $files |
  .functions |= [group_by(.file)[] as $functions |
    ($files[$functions[0].file] // []) as $nodes |
    ($nodes | map(select(.ruleId == "function")) | sort_by(.range.byteOffset.start)) as $declarations |
    if ($functions | length) != ($declarations | length) then
      error("function inventory differs for " + $functions[0].file)
    else range(0; $functions | length) as $index |
      $functions[$index] as $function | $declarations[$index] as $declaration |
      if $function.name != $declaration.metaVariables.single.NAME.text then
        error("function order differs for " + $function.file)
      else $function | .containing_type =
        ([$nodes[] |
          select(.range.byteOffset.start < $declaration.range.byteOffset.start
            and .range.byteOffset.end >= $declaration.range.byteOffset.end)] |
         sort_by(.range.byteOffset.start) | map(scope_label) | join("::"))
      end
    end];

def test_modules($matches; $dropped):
  ($dropped | split("\n") | map(select(length > 0) | split(":") |
    {file: (.[0] | sub("^\\./"; "")), line: (.[1] | tonumber)}) |
    group_by(.file) | map({key: .[0].file, value: map(.line)}) | from_entries) as $blank |
  $matches | map(.file |= sub("^\\./"; "")) | group_by(.file) | map(
    .[0].file as $file |
    ($blank[$file] // []) as $gone |
    def kept($raw): $raw - ([$gone[] | select(. < $raw)] | length);
    ([.[] | select(.ruleId == "test_attribute") | .range.start.line + 1] | sort) as $attributes |
    {key: $file, value: [.[] | select(.ruleId == "test_module") |
      (.range.start.line + 1) as $header |
      ([$attributes[] | select(. < $header)] | last) as $attribute |
      {attribute: kept($attribute), header: kept($header), end: kept(.range.end.line + 1)}]}) |
  from_entries;

def region($modules; $file; $line):
  first(($modules[$file] // [])[] | select(.attribute <= $line and $line <= .end) |
    if $line <= .header then "header" else .header end) // "outside";

def clone_lines($modules):
  . as $pair |
  reduce (range(0; .similar_lines) |
    [region($modules; $pair.file1; $pair.line1 + .), region($modules; $pair.file2; $pair.line2 + .)])
    as $sides ({run: 0, longest: 0, sides: null};
      if any($sides[]; . == "header") then .run = 0 | .sides = null
      elif $sides == .sides then .run += 1
      else .run = 1 | .sides = $sides end |
      .longest = ([.longest, .run] | max)) |
  .longest;

def closing_lines($raw):
  $raw | split("\n") | map(select(length > 0) | split(":") |
    {file: .[0], line: (.[1] | tonumber)}) |
  group_by(.file) | map({key: .[0].file, value: map(.line)}) | from_entries;

def mostly_code($closing):
  (($closing[.file1] // []) as $lines |
    [range(.line1; .line1 + .similar_lines) | select(. as $line | $lines | index($line) | not)] |
    length) * 2 >= .similar_lines;

def exact_clone_blocks($modules; $closing):
  [.duplication.clone_pairs[] |
    select(.clone_type == 1 and clone_lines($modules) >= 6 and mostly_code($closing))] | length;

def snapshot($analyzer; $scopes; $modules; $closing):
  if .file_count != (.files | length) or (.functions | type != "array")
    then error("incomplete analyzer report") else . end |
  qualify($scopes) |
  {schema:1, analyzer:$analyzer, roots:["src", "noded", "ttylinkd"],
   exact_clone_blocks:exact_clone_blocks($modules; $closing),
   functions:[.functions[] |
     (.file | split("/")) as $path |
     {root:$path[0], file:($path[1:] | join("/")), containing_type, name,
      cyclomatic_complexity, cognitive_complexity, code_lines}] | sort_by(identity)} |
  valid_snapshot;
