# metrics.jq — the pure half of the metrics ratchet.
#
# A snapshot is {functions: {key: [[cyclomatic, cognitive, lines], ...]},
# clones}.  The key is file::containing_type::name.  rust-stats-generator
# drops the Self type from a trait impl's containing_type, so two impls
# of one trait in one file share a key (ukza-831.87).  A key therefore
# holds a list.  Entries equal in all three metrics in the baseline and
# the current list cancel first; the rest are compared as a multiset,
# one metric at a time.  Where the current list is longer than the
# baseline's, the extra entries are new functions: each adds the fixed
# limit to the pool of values the current list must fit under, largest
# against largest.
#
# An existing function's complexity may not rise, but its lines may: a
# function may grow in lines when growing makes sense, as when rustfmt
# breaks a struct literal onto one line per field (ukza-831.86).  An
# existing entry therefore adds no bound on lines to the pool.

def limits: [10, 15, 60];
def metric_names: ["cyclomatic", "cognitive", "lines"];
def ratchets: [true, true, false];

def unmatched($old; $cur):
  reduce $cur[] as $entry ({old: $old, cur: []};
    (.old | index([$entry])) as $i
    | if $i == null then .cur += [$entry] else .old |= del(.[$i]) end);

def snapshot($report):
  { functions:
      ([$report.functions[]
        | {key: "\(.file)::\(.containing_type)::\(.name)",
           value: [.cyclomatic_complexity, .cognitive_complexity,
                   .code_lines]}]
       | group_by(.key)
       | map({key: .[0].key, value: [.[].value] | sort})
       | from_entries),
    clones: $report.duplication.type1_clones };

def compare($base; $now):
  [ $now.functions | to_entries[] | .key as $key
    | unmatched($base.functions[$key] // []; .value) as {old: $old, cur: $cur}
    | range(0; 3) as $m
    | ([$old[] | if ratchets[$m] then .[$m] else infinite end]
       + [range(0; [($cur | length) - ($old | length), 0] | max)
          | limits[$m]]
       | sort | reverse) as $pool
    | [$cur[][$m]] | sort | reverse
    | to_entries[]
    | $pool[.key] as $limit
    | select(.value > $limit)
    | {function: $key, metric: metric_names[$m], limit: $limit,
       current: .value} ]
  + (if $now.clones > $base.clones then
       [{function: null, metric: "clones", limit: $base.clones,
         current: $now.clones}]
     else [] end)
  | {blocked: (length > 0), violations: .};
