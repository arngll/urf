def natural: type == "number" and . >= 0 and . < 67108864 and floor == .;
def path:
  type == "string" and length > 0 and
  (startswith("/") or startswith("gpu/") or (split("/") | any(. == "..")) | not);
def counts:
  type == "object" and (.covered | natural) and (.count | natural) and .covered <= .count;
def total: [.files[]] | {covered:(map(.covered)|add // 0),count:(map(.count)|add // 0)};
def valid:
  .schema == 1 and .scope == "workspace-cpu" and .excluded == ["gpu"] and
  (.sources | type == "array" and length > 0 and all(.[]; path) and length == (unique|length)) and
  (.files | type == "object" and all(.[]; counts)) and
  (.sources|sort) == (.files|keys) and (total | counts and .count > 0);
def ratio: if .count == 0 then {covered:1,count:1} else . end;
def percent: ratio | 100 * .covered / .count;

def compare($baseline; $current):
  if ((try ($baseline|valid) catch false) and (try ($current|valid) catch false)) | not then
    {blocked:true,violations:[{kind:"invalid",message:"invalid coverage snapshot"}]}
  else
    ($baseline|total) as $before | ($current|total) as $after |
    [
      (if $after.covered * $before.count < $before.covered * $after.count then
        {kind:"total",baseline:($before|percent),current:($after|percent)} else empty end),
      ($current.files|to_entries[] | .key as $file | (.value|ratio) as $now |
        $baseline.files[$file] as $old |
        if $old == null then
          if $now.covered * 5 < $now.count * 4 then
            {kind:"new_file",file:$file,limit:80,current:($now|percent)} else empty end
        else ($old|ratio) as $old |
          if ($now.covered*$old.count - $old.covered*$now.count)*200 < -($old.count*$now.count) then
            {kind:"file",file:$file,baseline:($old|percent),current:($now|percent),tolerance:0.5}
          else empty end
        end)
    ] as $violations |
    {blocked:($violations|length>0),violations:$violations,
     totals:{baseline:$before,current:$after}}
  end;

def measure:
  if counts then {covered,count,percent:percent}
  else error("invalid measured counts") end;
def summary:
  {lines:(.lines|measure),functions:(.functions|measure),regions:(.regions|measure)};
def totals:
  reduce .[] as $file
    ({lines:{covered:0,count:0},functions:{covered:0,count:0},regions:{covered:0,count:0}};
     reduce ["lines","functions","regions"][] as $kind (.;
       .[$kind].covered += $file[$kind].covered | .[$kind].count += $file[$kind].count))
  | summary;
def report($root; $scope; $sources):
  if .type != "llvm.coverage.json.export" or (.data|length) != 1 or
     (.data[0].files|type) != "array" then error("expected LLVM file coverage") else . end |
  [.data[0].files[] |
    if (.filename|startswith($root)) then . else error("source outside workspace") end |
    {file:(.filename|ltrimstr($root))} + (.summary|summary)] as $all |
  if ($all|map(.file)|unique|length) != ($all|length) then error("duplicate measured source") else . end |
  ($all|map(select(.file|startswith("gpu/")|not))) as $cpu |
  ($all|map(select(.file|startswith("gpu/")))) as $gpu |
  {schema:1,scope:"workspace-cpu",excluded:["gpu"],
   sources:($sources + [$cpu[].file]|unique),
   files:($cpu|map({key:.file,value:(.lines|{covered,count})})|from_entries)} as $snapshot |
  if ($snapshot|valid|not) then error("missing or invalid CPU measurement") else . end |
  {status:0,blocked:false,scope:$scope,totals:($cpu|totals),
   files:($cpu|sort_by(.lines.percent,.file)),
   excluded:[{crate:"gpu",reason:"Real-GPU tests are ignored; GPU coverage is outside the CPU ratchet.",
     ignored_tests:["gpu::tests::gpu_correlator_basic","gpu::ldpc::tests::gpu_ldpc_decode_clean",
       "gpu::viterbi::tests::gpu_viterbi_clean_decode"],files:($gpu|sort_by(.file))}],
   snapshot:(if $scope == "workspace-cpu" then $snapshot else null end)};
