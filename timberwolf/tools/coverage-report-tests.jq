include "coverage-report";

def counts($covered; $count): {covered:$covered,count:$count};
def file($name; $covered; $count):
  {filename:("/project/"+$name),summary:{
    lines:counts($covered;$count),functions:counts(1;2),regions:counts(3;4)}};
def fixture:
  {type:"llvm.coverage.json.export",data:[{files:[
    file("src/a.rs";80;100),file("gpu/src/lib.rs";0;200)]}]};
def normalized($input; $sources):
  $input | report("/project/";"workspace-cpu";$sources);
def check($name; $actual; $expected):
  {name:$name,actual:$actual,expected:$expected} | .passed=(.actual==$expected);
def rejected($input; $sources):
  try (normalized($input;$sources)|false) catch true;

fixture as $raw |
[
  check("GPU excluded from CPU totals";
    normalized($raw;["src/a.rs"])|.totals.lines;
    {covered:80,count:100,percent:80}),
  check("GPU results remain visible";
    normalized($raw;["src/a.rs"])|.excluded[0]|{crate,lines:.files[0].lines};
    {crate:"gpu",lines:{covered:0,count:200,percent:0}}),
  check("exact portable snapshot";
    normalized($raw;["src/a.rs"])|.snapshot;
    {schema:1,scope:"workspace-cpu",excluded:["gpu"],sources:["src/a.rs"],
     files:{"src/a.rs":{covered:80,count:100}}}),
  check("missing executable source";rejected($raw;["src/a.rs","src/b.rs"]);true),
  check("duplicate file";rejected($raw|.data[0].files+=[.data[0].files[0]];["src/a.rs"]);true),
  check("outside workspace";rejected($raw|.data[0].files[0].filename="/other/src/a.rs";[]);true),
  check("invalid count";rejected($raw|.data[0].files[0].summary.lines.covered=101;[]);true),
  check("no data";rejected($raw|.data=[];[]);true),
  check("empty CPU measurement";rejected($raw|.data[0].files=[.data[0].files[1]];[]);true),
  check("filtered report has no ratchet snapshot";
    $raw|report("/project/";"filtered";[])|.snapshot;null)
] |
{passed:([.[]|select(.passed)]|length),failures:[.[]|select(.passed|not)]} |
.blocked=(.failures|length>0) |
., if .blocked then ""|halt_error(2) else empty end
