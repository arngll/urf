include "metrics";

def snapshot:
  {schema: 1, analyzer: "rust-stats-generator fixture",
   roots: ["src", "noded", "ttylinkd"], exact_clone_blocks: 2,
   functions: []};

def baseline:
  snapshot | .functions = [.roots[] | {root: ., file: "main.rs", containing_type: "",
    name: "existing", cyclomatic_complexity: 3, cognitive_complexity: 4, code_lines: 12}];

def result($before; $after):
  compare($before; $after) | {blocked, metrics: [.violations[].metric]};

def check($name; $actual; $expected):
  {name: $name, actual: $actual, expected: $expected} | .passed = (.actual == .expected);

def existing_lines($base):
  [check("existing code_lines within 60";
     result($base | .functions[0].code_lines = 3; $base | .functions[0].code_lines = 10);
     {blocked:false, metrics:[]}),
   check("existing code_lines past 60";
     result($base | .functions[0].code_lines = 3; $base | .functions[0].code_lines = 61);
     {blocked:false, metrics:[]})];

baseline as $base |
[
  check("unchanged"; result($base; $base); {blocked:false, metrics:[]}),
  check("lower metrics"; result($base; $base | .functions[0].code_lines = 11);
    {blocked:false, metrics:[]}),
  (["cyclomatic_complexity", "cognitive_complexity", "code_lines"][] as $metric |
    check("existing " + $metric; result($base; $base | .functions[0][$metric] += 1);
      {blocked:true, metrics:[$metric]})),
  check("new at limits";
    result($base; $base | .functions += [.functions[0] | .name = "new" |
      .cyclomatic_complexity = 10 | .cognitive_complexity = 15 | .code_lines = 60]);
    {blocked:false, metrics:[]}),
  ({cyclomatic_complexity:11, cognitive_complexity:16, code_lines:61} | to_entries[] as $limit |
    check("new " + $limit.key;
      result($base; $base | .functions += [.functions[0] | .name = "new" | .[$limit.key] = $limit.value]);
      {blocked:true, metrics:[$limit.key]})),
  check("more exact clones"; result($base; $base | .exact_clone_blocks = 3);
    {blocked:true, metrics:["exact_clone_blocks"]}),
  check("fewer exact clones"; result($base; $base | .exact_clone_blocks = 1);
    {blocked:false, metrics:[]}),
  check("removed function"; result($base | .functions += [.functions[0] | .name = "extra"]; $base)
    ; {blocked:false, metrics:[]}),
  check("reordering does not change identity"; result($base; $base | .functions |= reverse);
    {blocked:false, metrics:[]}),
  check("same method on different implementors";
    result($base | .functions += [.functions[0] | .containing_type = "impl Show for A"];
      $base | .functions += [.functions[0] | .containing_type = "impl Show for B" | .code_lines = 61]);
    {blocked:true, metrics:["code_lines"]}),
  ([($base | del(.exact_clone_blocks)), ($base | .functions[0].code_lines = "12"),
    ($base | .functions += [.functions[0]]), ($base | .roots = ["src"]),
    ($base | .functions = []), ($base | .analyzer = "different"),
    ($base | .functions[0].file = "/outside.rs"),
    ($base | .functions[0].file = "../outside.rs"),
    ($base | .functions[0].cognitive_complexity = -1)][] as $invalid |
    check("reject invalid or incompatible snapshot";
      (try (compare($base; $invalid) | false) catch true); true))
] |
{passed: ([.[] | select(.passed)] | length), failures: [.[] | select(.passed | not)]} |
.blocked = (.failures | length > 0) |
., if .blocked then "" | halt_error(2) else empty end
