# metrics.jq — the pure half of the metrics ratchet.
#
# A snapshot is {functions: {key: [[cyclomatic, cognitive, lines], ...]},
# clones}.  The key is file::containing_type::name.  rust-stats-generator
# drops the Self type from a trait impl's containing_type, so two impls
# of one trait in one file share a key.  A key therefore holds a list,
# and the list is compared as a multiset, one metric at a time.  Where
# the current list is longer than the baseline's, the extra entries are
# new functions: each adds the fixed limit to the pool of values the
# current list must fit under, largest against largest.

def limits: [10, 15, 60];
def metric_names: ["cyclomatic", "cognitive", "lines"];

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
  [ $now.functions | to_entries[] | .key as $key | .value as $cur
    | ($base.functions[$key] // []) as $old
    | range(0; 3) as $m
    | ([$old[][$m]]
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
