# coverage.jq — the pure half of the coverage ratchet.
#
# A snapshot is {lines, files: {path: [lines, functions]}}, every
# figure a percentage in integer tenths, so 89.4% is 894 and no
# floating-point rounding decides a comparison.  The workspace total
# may not drop at all; a file may drop at most half a point in either
# measure; a file the baseline has not seen meets a floor: 90% of its
# lines under protocol/src, 80% under src, none elsewhere.

def tenths: . * 10 | round;
def percent: . / 10;

def snapshot($report):
  { lines: ($report.totals.lines.percent | tenths),
    files: ($report.files
            | map({key: .file,
                   value: [(.lines.percent | tenths),
                           (.functions.percent | tenths)]})
            | sort_by(.key) | from_entries) };

def floor($file):
  if $file | startswith("protocol/src/") then 900
  elif $file | startswith("src/") then 800
  else 0 end;

def compare($base; $now):
  [ (if $now.lines < $base.lines then
       {file: null, metric: "lines", limit: ($base.lines | percent),
        current: ($now.lines | percent)}
     else empty end),
    ($now.files | to_entries | sort_by(.key)[] | .key as $file | .value as $cur
     | $base.files[$file] as $old
     | if $old == null then
         select($cur[0] < floor($file))
         | {file: $file, metric: "lines", limit: (floor($file) | percent),
            current: ($cur[0] | percent)}
       else
         range(0; 2) as $m
         | select($old[$m] - $cur[$m] > 5)
         | {file: $file, metric: ["lines", "functions"][$m],
            limit: ($old[$m] - 5 | percent), current: ($cur[$m] | percent)}
       end) ]
  | {blocked: (length > 0), violations: .};

# The summary coverage.sh prints: an llvm-cov JSON export reduced to
# totals and per-file measures, paths relative to $root, least covered
# first, with the lines of the test log that say why a run failed.
def summary($root; $status; $log):
  def pct(s): {covered: s.covered, count: s.count,
               percent: ((s.percent // 0) * 10 | round / 10)};
  (.data[0] // {files: [], totals: null}) as $d
  | { status: $status,
      totals: (if $d.totals then
                 {lines: pct($d.totals.lines),
                  functions: pct($d.totals.functions),
                  regions: pct($d.totals.regions)}
               else null end),
      files: ($d.files
              | map({file: (.filename | ltrimstr($root)),
                     lines: pct(.summary.lines),
                     functions: pct(.summary.functions),
                     regions: pct(.summary.regions)})
              | sort_by(.lines.percent, .file)),
      log: (if $status == 0 then null
            else $log | split("\n")
                 | map(select(test("^(error|warning: unused|test result|FAIL|\\s+FAIL)|panicked")))
                 | .[:30] | join("\n") end) }
  | .blocked = (.status != 0 or .totals == null);

# A summary held to a baseline snapshot.
def check($base):
  snapshot(.) as $now
  | compare($base; $now)
    + {lines: {baseline: ($base.lines | percent), current: ($now.lines | percent)}};
