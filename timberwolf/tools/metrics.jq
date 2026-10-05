def identity: [.root, .file, .containing_type, .name] | tojson;

def count_value: type == "number" and . >= 0 and . < 9007199254740992 and floor == .;
def nonempty_string: type == "string" and length > 0;

def valid_snapshot:
  if .schema != 1 or (.analyzer | nonempty_string | not)
    or .roots != [".", "audio", "gpu", "l2", "modem", "testutil"]
    or (.exact_clone_blocks | count_value | not)
    or (.functions | type != "array") then error("invalid metrics snapshot header")
  elif (all(.functions[];
    (.root as $root | [".", "audio", "gpu", "l2", "modem", "testutil"] | index($root) != null)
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
  ($scopes | map(select(.ruleId | IN("function","module","trait","impl","trait_impl"))) | map(.file |= sub("^\\./"; "")) | group_by(.file) |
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
      else $function | ._range = $declaration.range | .containing_type =
        ([$nodes[] |
          select(.range.byteOffset.start < $declaration.range.byteOffset.start
            and .range.byteOffset.end >= $declaration.range.byteOffset.end)] |
         sort_by(.range.byteOffset.start) | map(scope_label) | join("::"))
      end
    end];

def test_metadata($scopes):
  ($scopes | map(.file |= sub("^\\./"; ""))) as $nodes |
  {spans:([$nodes[] | select(.ruleId == "test_module" or .ruleId == "test_function")] |
     group_by(.file) | map({key:.[0].file,value:map(.range)}) | from_entries),
   paths:[$nodes[] | select(.ruleId == "test_module" and (.text|contains("{")|not)) |
     (.file | if test("(^|/)(lib|main|mod)\\.rs$") then sub("[^/]+$"; "")
       else sub("\\.rs$"; "/") end) + .metaVariables.single.NAME.text],
   lines:([$nodes[] | select(.ruleId == "source") |
     {key:.file,value:(.text|split("\n")|to_entries|
       map(select(.value|gsub("^\\s+|\\s+$"; "")|length > 0 and (startswith("//")|not))|
         .key))}] | from_entries)};

def test_file($metadata; $file):
  any($metadata.paths[]; . as $path | $file == $path + ".rs" or ($file|startswith($path + "/")));

def test_function($metadata; $function):
  test_file($metadata; $function.file) or
  any($metadata.spans[$function.file][]?;
    .byteOffset.start <= $function._range.byteOffset.start and
    .byteOffset.end >= $function._range.byteOffset.end);

def test_clone($metadata; $file; $line; $size):
  $metadata.lines[$file] as $lines |
  if ($lines|type) != "array" or ($line|count_value|not) or $line < 1 or
     ($size|count_value|not) or $size < 1 or $line + $size - 1 > ($lines|length)
  then error("invalid clone coordinates for " + $file)
  else test_file($metadata; $file) or
    any($lines[$line-1:$line+$size-1][]; . as $line |
      any($metadata.spans[$file][]?; .start.line <= $line and .end.line >= $line))
  end;

def exclude_tests($scopes):
  test_metadata($scopes) as $metadata |
  if (.duplication.clone_pairs|type) != "array" or
    .duplication.type1_clones != ([.duplication.clone_pairs[]|select(.clone_type==1)]|length)
  then error("incomplete exact clone inventory") else . end |
  .functions |= map(select(test_function($metadata; .)|not)) |
  .duplication.type1_clones = ([.duplication.clone_pairs[] | select(.clone_type==1) | . as $clone |
    select((test_clone($metadata; $clone.file1; $clone.line1; $clone.similar_lines) or
      test_clone($metadata; $clone.file2; $clone.line2; $clone.similar_lines))|not)]|length);

def snapshot($analyzer; $scopes):
  if .file_count != (.files | length) or (.functions | type != "array")
    then error("incomplete analyzer report") else . end |
  qualify($scopes) |
  exclude_tests($scopes) |
  {schema:1, analyzer:$analyzer, roots:[".", "audio", "gpu", "l2", "modem", "testutil"],
   exact_clone_blocks:.duplication.type1_clones,
   functions:[.functions[] |
     (.file | split("/")) as $path |
     {root:(if (["audio","gpu","l2","modem","testutil"] | index($path[0])) != null then $path[0] else "." end), file:.file, containing_type, name,
      cyclomatic_complexity, cognitive_complexity, code_lines}] | sort_by(identity)} |
  valid_snapshot;
