# coverage.jq — the pure half of the coverage gate.  coverage.sh
# collects; this reduces an llvm-cov JSON export to a report, a report
# to a snapshot, and holds a snapshot to tools/coverage-baseline.json.
# tools/coverage-test.sh specifies every definition here.
#
# A snapshot is exact counts, never rounded percentages, so no
# floating-point rounding decides a comparison:
#
#   {schema: 2,
#    lines: [covered, count],          the workspace total, or null
#    files: {"packetd/src/x.rs": {lines: [covered, count],
#                                 functions: [covered, count]}}}
#
# keyed by workspace-relative path.  A file may lack "functions" (the
# baseline timberwolf kept counted lines only), and the total may be
# null (a baseline merged from the three repositories had none); either
# is then not held until the next --rebaseline records it.  Baselines
# converted from packetd's percentages hold them as counts out of 1000.
#
# The rules:
# - the workspace line total may not drop at all;
# - a file may drop at most half a point, in lines and in functions;
# - a file the baseline has not seen is new, and meets the floor of
#   new_floor/1 (a file with no executable lines meets every floor);
# - a file the baseline has seen and the run no longer measures is
#   gone, which is no violation (coverage.sh's source inventory
#   catches a file that is still there but went unmeasured);
# - code under an excluded tree (the GPU crate, whose tests need a
#   real GPU and are ignored) is reported apart and held to nothing.

def excluded_trees:
  [{tree: "timberwolf/gpu/",
    reason: "Real-GPU tests are ignored; GPU coverage is outside the ratchet.",
    ignored_tests: ["gpu::tests::gpu_correlator_basic",
                    "gpu::ldpc::tests::gpu_ldpc_decode_clean",
                    "gpu::viterbi::tests::gpu_viterbi_clean_decode"]}];
def excluded($file): any(excluded_trees[]; . as $t | $file | startswith($t.tree));

# The line coverage, in tenths of a percent, a new file must reach.
def new_floor($file):
  if $file | startswith("packetd/src/") then 800
  elif $file | startswith("timberwolf/") then 800
  else 0 end;

def complete_trees: ["packetd/protocol/src/", "urf/src/types/", "timberwolf/l2/src/"];
def complete($file): any(complete_trees[]; . as $t | $file | startswith($t));

def natural: type == "number" and . >= 0 and . < 67108864 and floor == .;
def pair: type == "array" and length == 2 and (.[0] | natural) and (.[1] | natural)
          and .[0] <= .[1];
def relpath:
  type == "string" and length > 0
  and (startswith("/") or (split("/") | any(. == ".." or . == "")) | not);
def valid:
  type == "object" and .schema == 2
  and (.lines == null or (.lines | pair))
  and (.files | type == "object")
  and all(.files | to_entries[];
          (.key | relpath) and (excluded(.key) | not)
          and (.value | type == "object" and (.lines | pair)
               and (.functions == null or (.functions | pair))));

# A count with nothing to count is fully covered.
def whole: if .[1] == 0 then [1, 1] else . end;
def percent: whole | (.[0] * 1000 / .[1] | round) / 10;
# $a below $b, exactly.
def below($a; $b): ($a | whole) as $a | ($b | whole) as $b | $a[0] * $b[1] < $b[0] * $a[1];

def compare($base; $now):
  if ((try ($base | valid) catch false) and (try ($now | valid) catch false)
      and $now.lines != null) | not then
    {blocked: true, violations: [{kind: "invalid", message: "invalid coverage snapshot"}]}
  else
    [ (if $base.lines != null and below($now.lines; $base.lines) then
         {kind: "total", file: null, metric: "lines",
          baseline: ($base.lines | percent), current: ($now.lines | percent)}
       else empty end),
      ($now.files | to_entries | sort_by(.key)[] | .key as $file | .value as $cur
       | $base.files[$file] as $old
       | if $old == null then
           select($cur.lines[1] > 0 and $cur.lines[0] * 1000 < new_floor($file) * $cur.lines[1])
           | {kind: "new_file", file: $file, metric: "lines",
              limit: (new_floor($file) / 10), current: ($cur.lines | percent)}
         else
           ("lines", "functions") as $m
           | select($old[$m] != null and $cur[$m] != null)
           | ($old[$m] | whole) as $o | ($cur[$m] | whole) as $c
           # current/now below old/before by more than half a point:
           # c0/c1 - o0/o1 < -1/200
           | select(($c[0] * $o[1] - $o[0] * $c[1]) * 200 < -($o[1] * $c[1]))
           | {kind: "file", file: $file, metric: $m, baseline: ($old[$m] | percent),
              current: ($cur[$m] | percent), tolerance: 0.5}
         end),
      ($now.files | to_entries | sort_by(.key)[]
       | select(complete(.key) and .value.lines[0] < .value.lines[1])
       | {kind: "incomplete", file: .key, metric: "lines", limit: 100,
          current: (.value.lines | percent)}) ]
    | {blocked: (length > 0), violations: .,
       lines: {baseline: (if $base.lines then $base.lines | percent else null end),
               current: ($now.lines | percent)}}
  end;

# The files of the source inventory (coverage-sources.yml's matches)
# that hold executable code a test run must measure: a file with a
# function body, less those a test run never compiles, the modules
# declared under #[cfg(test)], #[cfg(kani)] or #[cfg(all(test, x))]
# and everything beneath them.
def sources($matches):
  def stem: sub("\\.rs$"; "");
  def dir: split("/") | .[:-1] | join("/");
  ($matches | map(select(.ruleId == "gated-module")
                  | .file as $f
                  | (.text | capture("\\bmod\\s+(?<n>[A-Za-z0-9_]+)").n) as $n
                  | (if ($f | split("/") | last) as $b
                        | ["lib.rs", "main.rs", "mod.rs"] | index($b)
                     then $f | dir else $f | stem end) + "/" + $n)) as $gated
  | [$matches[] | select(.ruleId == "source-fn") | .file]
  | unique
  | map(select(. as $f | (excluded($f) | not)
                and all($gated[]; . as $g | $f != $g + ".rs" and ($f | startswith($g + "/") | not))));

def measure($s):
  if [$s.covered, $s.count] | pair then
    {covered: $s.covered, count: $s.count, percent: ([$s.covered, $s.count] | percent)}
  else error("invalid measured counts: \($s | tojson)") end;
def counts: [.covered, .count];

# The report coverage.sh prints: an llvm-cov JSON export reduced to
# totals and per-file measures, paths relative to $root, least covered
# first, the excluded trees apart, the lines of the test log that say
# why a run failed, and every source of $sources the run left
# unmeasured.  A report it cannot read is an error, for exit 1.
def resolved: split("/") | reduce .[] as $s ([]; if $s == ".." then .[:-1] else . + [$s] end) | join("/");

def report($root; $status; $log; $sources):
  if (.data | type) == "array" and (.data | length) > 1 then error("expected one llvm-cov export")
  else . end
  | (.data[0].files // [])
  | map(if .filename | startswith($root) then . else error("source outside the workspace: \(.filename)") end
        | {file: (.filename | ltrimstr($root) | resolved),
           lines: measure(.summary.lines), functions: measure(.summary.functions),
           regions: measure(.summary.regions)})
  | if (map(.file) | unique | length) != length then error("duplicate measured source") else . end
  | map(select(excluded(.file) | not)) as $files
  | map(select(excluded(.file))) as $out
  | { status: $status,
      totals: (if $files == [] then null
               else reduce ("lines", "functions", "regions") as $k ({};
                      .[$k] = measure({covered: ($files | map(.[$k].covered) | add),
                                       count: ($files | map(.[$k].count) | add)})) end),
      files: ($files | sort_by(.lines.percent, .file)),
      excluded: [excluded_trees[] | . as $t
                 | {tree, reason, ignored_tests,
                    files: ($out | map(select(.file | startswith($t.tree))) | sort_by(.file))}],
      unmeasured: ($sources - ($files | map(.file))),
      log: (if $status == 0 then null
            else $log | split("\n")
                 | map(select(test("^(error|warning: unused|test result|FAIL|\\s+FAIL)|panicked")))
                 | .[:30] | join("\n") end) }
  | .blocked = (.status != 0 or .totals == null);
def summary($root; $status; $log): report($root; $status; $log; []);

def snapshot($report):
  { schema: 2,
    lines: ($report.totals.lines | counts),
    files: ($report.files
            | map({key: .file, value: {lines: (.lines | counts),
                                       functions: (.functions | counts)}})
            | sort_by(.key) | from_entries) };

# A report held to a baseline snapshot, with every source it left
# unmeasured.
def check($base):
  (.unmeasured // []) as $unmeasured
  | compare($base; snapshot(.))
  | .violations += [$unmeasured[] | {kind: "unmeasured", file: .}]
  | .blocked = (.violations | length > 0);

# The baseline file: one file per line, sorted, so a rebaseline's diff
# reads file by file.
def baseline_text:
  "{\"schema\": 2,",
  " \"lines\": \(.lines | tojson),",
  " \"files\": {",
  (.files | to_entries | map("  \(.key | tojson): \(.value | tojson)") | join(",\n")),
  " }}";
