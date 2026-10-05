include "coverage";

def base:
  {schema:1,scope:"workspace-cpu",excluded:["gpu"],
   sources:["src/a.rs","src/b.rs"],
   files:{"src/a.rs":{covered:160,count:200},"src/b.rs":{covered:160,count:200}}};

def result($before; $after):
  compare($before; $after) | {blocked,kinds:([.violations[].kind]|sort)};

def check($name; $actual; $expected):
  {name:$name,actual:$actual,expected:$expected} | .passed=(.actual==$expected);

base as $base |
[
  check("unchanged";result($base;$base);{blocked:false,kinds:[]}),
  check("improved";result($base;$base|.files["src/a.rs"].covered=161);{blocked:false,kinds:[]}),
  check("exact half-point per-file decrease";
    result($base;$base|.files["src/a.rs"].covered=159|.files["src/b.rs"].covered=161);
    {blocked:false,kinds:[]}),
  check("larger per-file decrease despite unchanged total";
    result($base;$base|.files["src/a.rs"].covered=158|.files["src/b.rs"].covered=162);
    {blocked:true,kinds:["file"]}),
  check("any total decrease";
    result($base;$base|.files["src/a.rs"].covered=159);
    {blocked:true,kinds:["total"]}),
  check("sub-rounding total decrease";
    ($base|.files|=map_values({covered:80000,count:100000})) as $fine |
    result($fine;$fine|.files["src/a.rs"].covered=79999);
    {blocked:true,kinds:["total"]}),
  check("new file at eighty";
    result($base;$base|.sources+=["src/new.rs"]|.files["src/new.rs"]={covered:80,count:100});
    {blocked:false,kinds:[]}),
  check("new file below eighty";
    result($base;$base|.sources+=["src/new.rs"]|.files["src/new.rs"]={covered:79,count:100});
    {blocked:true,kinds:["new_file","total"]}),
  check("new file with zero executable lines";
    result($base;$base|.sources+=["src/new.rs"]|.files["src/new.rs"]={covered:0,count:0});
    {blocked:false,kinds:[]}),
  check("removed source";
    result($base;$base|.sources=["src/b.rs"]|del(.files["src/a.rs"]));
    {blocked:false,kinds:[]}),
  check("missing measured source";
    result($base;$base|del(.files["src/a.rs"]));
    {blocked:true,kinds:["invalid"]}),
  check("new unmeasured source";
    result($base;$base|.sources+=["src/new.rs"]);
    {blocked:true,kinds:["invalid"]}),
  ([
    ($base|.schema=2),
    ($base|.scope="filtered"),
    ($base|.excluded=[]),
    ($base|.files["src/a.rs"].covered=201),
    ($base|.files["src/a.rs"].covered=-1),
    ($base|.files["src/a.rs"].count=1.5),
    ($base|.files["src/a.rs"].count="200"),
    ($base|.sources+=["src/a.rs"]),
    ($base|.sources=["../a.rs","src/b.rs"]|.files["../a.rs"]=.files["src/a.rs"]|del(.files["src/a.rs"])),
    ($base|.sources=["/a.rs","src/b.rs"]|.files["/a.rs"]=.files["src/a.rs"]|del(.files["src/a.rs"])),
    ($base|.sources+=["gpu/src/lib.rs"]|.files["gpu/src/lib.rs"]={covered:0,count:10}),
    ($base|.sources=[]|.files={})
   ] | to_entries[] as $invalid |
    check("invalid snapshot " + ($invalid.key|tostring);
      result($base;$invalid.value);{blocked:true,kinds:["invalid"]}))
] |
{passed:([.[]|select(.passed)]|length),failures:[.[]|select(.passed|not)]} |
.blocked=(.failures|length>0) |
., if .blocked then ""|halt_error(2) else empty end
