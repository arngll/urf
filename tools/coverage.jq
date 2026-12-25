# coverage.jq — the calculations of the coverage check.  coverage.sh runs
# the tests; this file reduces an llvm-cov JSON export to a report and a
# report to a snapshot, and compares a snapshot with
# tools/coverage-baseline.json.  tools/coverage-test.sh specifies every
# definition here.
#
# A snapshot holds exact counts and not rounded percentages, so that
# floating-point rounding does not affect a comparison:
#
#   {schema: 2,
#    lines: [covered, count],          the workspace total, or null
#    files: {"packetd/src/x.rs": {lines: [covered, count],
#                                 functions: [covered, count]}}}
#
# Files are keyed by workspace-relative path.  In a baseline a file may
# lack "functions", and the total may be null.  Either is then not
# compared until the next --rebaseline records it.
#
# The rules:
# - the workspace line total may not drop at all;
# - a file may drop at most half a point, in lines and in functions;
# - a file that is not in the baseline is new, and must reach the floor
#   given by new_floor/1 (a file with no executable lines always does);
# - a file that is in the baseline and is no longer measured is taken to
#   have been removed, which is no violation (coverage.sh's source
#   inventory catches a file that is still there but went unmeasured);
# - code under an excluded tree (the GPU crate, whose tests need a
#   real GPU and are ignored) is reported separately, with no bound.

def excluded_trees:
  [{tree: "timberwolf/gpu/",
    reason: "Real-GPU tests are ignored; GPU coverage is outside the ratchet.",
    ignored_tests: ["gpu::tests::gpu_correlator_basic",
                    "gpu::ldpc::tests::gpu_ldpc_decode_clean",
                    "gpu::viterbi::tests::gpu_viterbi_clean_decode"]}];
def excluded($file): any(excluded_trees[]; . as $t | $file | startswith($t.tree));

# The line coverage that a new file must reach, in tenths of a percent.
def new_floor($file):
  if $file | startswith("packetd/protocol/") then 900 else 800 end;

def complete_trees:
  ["packetd/protocol/src/",
   "timberwolf/l2/src/",
   "urf/src/station.rs",
   "urf/src/station/callsign_tests.rs",
   "urf/src/station/testing.rs",
   "urf/src/netrom.rs",
   "urf/src/netrom/addresses.rs",
   "urf/src/netrom/alias.rs",
   "urf/src/netrom/routing.rs",
   "urf/src/netrom/testing.rs",
   "urf/src/rose.rs",
   "urf/src/rose/address_tests.rs",
   "urf/src/rose/testing.rs",
   "urf/src/arngll.rs",
   "urf/src/arngll/testing.rs",
   "urf/src/arngll/eui.rs",
   "urf/src/arngll/eui/tests.rs",
   "urf/src/arngll/ham_addr.rs",
   "urf/src/arngll/ham_addr/tests.rs",
   "urf/src/arngll/ham_char.rs",
   "urf/src/arngll/ham_char/tests.rs",
   "urf/src/port.rs",
   "urf/src/interface.rs",
   "urf/src/time.rs",
   "urf/src/duration.rs",
   "urf/src/ip.rs",
   "urf/src/arp.rs",
   "urf/src/monitor.rs",
   "urf/src/monitor/testing.rs",
   "urf/src/circuit.rs",
   "urf/src/convers.rs",
   "urf/src/mail/message.rs",
   "urf/src/mail/message/area.rs",
   "urf/src/mail/message/properties.rs",
   "urf/src/mail/message/sequence.rs",
   "urf/src/mail/message/testing.rs",
   "mail/src/ha.rs",
   "mail/src/ha/tables.rs",
   "userd/client/src/wp/record.rs",
   "userd/client/src/profile/user.rs",
   "userd/client/src/profile/testing.rs",
   "messagesd/client/src/fwd_history.rs",
   "mail/src/abtp.rs",
   "mail/src/abtp/testing.rs",
   "urf/src/mail/email.rs",
   "urf/src/store/mheard/entry.rs",
   "aprsd/client/src/lib.rs",
   "aprsd/client/src/wire.rs",
   "urf/src/geo.rs",
   "userd/client/src/srp.rs"];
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

# A file with nothing to count is taken as fully covered.
def whole: if .[1] == 0 then [1, 1] else . end;
def percent: whole | (.[0] * 1000 / .[1] | round) / 10;
# Whether $a is below $b, compared without rounding.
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

# The files that a test run must measure, from the matches of
# coverage-sources.yml: every file with a function body, except the
# modules declared under #[cfg(test)], #[cfg(kani)] or
# #[cfg(all(test, x))] and everything beneath them.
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

# The report that coverage.sh prints.  It holds the totals and per-file
# measures of an llvm-cov JSON export, least covered first, with paths
# relative to $root; the files of the excluded trees; the lines of the
# test log that say why a run failed; and every file of $sources that
# the run did not measure.  An export that cannot be read is an error,
# so that coverage.sh exits 1.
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

# Compares a report with the baseline snapshot $base.  Each source file
# that was not measured is a violation too.
def check($base):
  (.unmeasured // []) as $unmeasured
  | compare($base; snapshot(.))
  | .violations += [$unmeasured[] | {kind: "unmeasured", file: .}]
  | .blocked = (.violations | length > 0);

# The text of the baseline file.  It has one source file to a line,
# sorted, so that the diff of a rebaseline can be read file by file.
def baseline_text:
  "{\"schema\": 2,",
  " \"lines\": \(.lines | tojson),",
  " \"files\": {",
  (.files | to_entries | map("  \(.key | tojson): \(.value | tojson)") | join(",\n")),
  " }}";
