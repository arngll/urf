# tla.jq — the pure half of the TLA+ gate.
#
# TLC is too slow to run on every commit, so tla.sh --run records what
# it found in docs/formal/results.json, keyed by configuration, with
# the SHA-256 of the specification and configuration it checked.  The
# gate reads that record against docs/formal/manifest.json, which says
# what each configuration is meant to show: that its invariants and
# properties hold, or that TLC finds a named invariant, action
# property or temporal property violated.  A configuration that exists
# to catch a seeded bug is held to catching it.

# The first capture of $pattern matched against a whole line of the
# input, or null.
def capture_line($pattern):
  [split("\n")[] | match("^" + $pattern + "$") | .captures[0].string] | first;

def has_line($pattern): any(split("\n")[]; test("^" + $pattern + "$"));

# The names a TLC configuration lists under PROPERTY or PROPERTIES.
def properties:
  ["CONSTANT", "CONSTANTS", "INIT", "NEXT", "SPECIFICATION", "INVARIANT", "INVARIANTS",
   "PROPERTY", "PROPERTIES", "SYMMETRY", "VIEW", "CONSTRAINT", "CONSTRAINTS",
   "ACTION_CONSTRAINT", "ACTION_CONSTRAINTS", "CHECK_DEADLOCK", "POSTCONDITION",
   "ALIAS"] as $keywords
  | reduce (split("\n")[] | sub("\\\\\\*.*$"; "") | [splits("[ \t]+")] | map(select(. != ""))[])
    as $word ({in: false, names: []};
      if $keywords | index([$word]) then .in = ($word == "PROPERTY" or $word == "PROPERTIES")
      elif .in then .names += [$word]
      else . end)
  | .names;

# TLC's output and exit status, read as a result.  TLC does not name a
# violated temporal property, so the result names it only when the
# configuration's $properties hold exactly one.
def parse($status; $properties):
  has_line("Error: Temporal properties were violated\\.") as $temporal
  | (capture_line("Error: Invariant (\\S+) is violated\\.")
     // capture_line("Error: Action property (\\S+) is violated\\.")) as $named
  | { tlc: capture_line("TLC2 Version (\\S+) .*"),
      outcome: (if $status == 0
                   and has_line("Model checking completed\\. No error has been found\\.")
                  then "holds"
                elif $named != null or $temporal then "violates"
                else "error" end),
      invariant: ($named
                  // (if $temporal
                      then (if ($properties | length) == 1 then $properties[0]
                            else "temporal properties" end)
                      else null end)),
      generated: (capture_line("(\\d+) states generated.*") | if . then tonumber else . end),
      distinct: (capture_line("\\d+ states generated, (\\d+) distinct states found.*")
                 | if . then tonumber else . end),
      depth: (capture_line("The depth of the complete state graph search is (\\d+)\\.")
              | if . then tonumber else . end) };

# $manifest: {config: {spec, expect, invariant?}}; $results: {config:
# {tla, cfg, outcome, invariant, ...}}; $disk: {config: {tla, cfg}},
# the hashes of every configuration in docs/formal as it stands.
def check($manifest; $results; $disk):
  def problem($config; $what): {config: $config, problem: $what, expected: null, got: null};
  [ ($manifest + $disk | keys[]) as $config
    | $manifest[$config] as $want
    | $results[$config] as $got
    | if $want == null then problem($config; "not in the manifest")
      elif $disk[$config] == null then problem($config; "not on disk")
      elif $got == null then problem($config; "no result")
      elif $got.tla != $disk[$config].tla or $got.cfg != $disk[$config].cfg
        then problem($config; "stale")
      elif $got.outcome != $want.expect or $got.invariant != $want.invariant
        then {config: $config, problem: "unexpected",
              expected: {outcome: $want.expect, invariant: $want.invariant},
              got: {outcome: $got.outcome, invariant: $got.invariant}}
      else empty end ]
  | {blocked: (length > 0), configs: ($manifest | length), problems: .};
