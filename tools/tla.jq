# tla.jq — the calculations of the TLA+ check, tools/tla.sh.
#
# Every project keeps its models in docs/<project>/formal.  TLC is too
# slow to run on every commit, so tla.sh --run records what it found
# in that directory's results.json, keyed by configuration, with the
# SHA-256 of the specification and configuration it checked.  The
# check compares that record with the directory's manifest.json, which
# says what each configuration is meant to show: that its invariants
# and properties hold ({expect: "holds"}), or that TLC finds a named
# invariant, action property or temporal property violated ({expect:
# "violates", invariant: NAME}).  A configuration with a seeded bug,
# which exists to show that a property or guard is needed, must find that
# violation.

# The first capture of $pattern matched against a whole line of the
# input, or null.
def capture_line($pattern):
  [split("\n")[] | match("^" + $pattern + "$") | .captures[0].string] | first;

def has_line($pattern): any(split("\n")[]; test("^" + $pattern + "$"));

def without_comments:
  [split("\n")[]
   | gsub("(?<string>\"(\\\\.|[^\"\\\\])*\")|\\\\\\*.*$"; .string // "")
   | sub("[ \t]+$"; "")
   | select(. != "")]
  | join("\n");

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

# The result of a run, from TLC's output and exit status.  TLC does not
# name a violated temporal property, so the result names it only when
# $properties, those of the configuration, has exactly one.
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

# The check of one formal directory.  $manifest is {config: {spec,
# expect, invariant?}}, $results is {config: {tla, cfg, outcome,
# invariant, ...}}, and $disk is {config: {tla, cfg}}, the current hashes
# of every configuration in the directory.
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

# A formal directory, {dir, manifest, results, disk}, with only the
# configurations of the specifications in $specs (all of them when
# $specs is empty).  A configuration that is not in the manifest is
# taken to belong to the specification that its name begins with.
def narrow($specs):
  if ($specs | length) == 0 then . else
    .manifest as $m
    | def wanted:
        . as $c
        | ($m[$c].spec) as $s
        | if $s != null then any($specs[]; . == $s)
          else any($specs[]; . as $p | $c == "\($p).cfg" or ($c | startswith("\($p)_"))) end;
    .manifest |= with_entries(select(.key | wanted))
    | .disk |= with_entries(select(.key | wanted))
  end;

# The checks of all the formal directories, combined.  $formals is [{dir,
# manifest, results, disk}].  A problem names its configuration by its
# path, <dir>/<config>, which tla.sh --run accepts.
def check_all($formals):
  [ $formals[] | .dir as $dir
    | check(.manifest; .results; .disk)
    | .problems |= map(.config = "\($dir)/\(.config)") ]
  | {blocked: any(.[]; .blocked), configs: (map(.configs) | add // 0),
     problems: (map(.problems) | add // [])};

# --- trace validation (tla.sh --traces) ---

def quickest_first($seconds):
  sort_by([$seconds[.] == null, $seconds[.] // 0, .]);

def tla_value:
  if type == "string" then tojson
  elif type == "boolean" then (if . then "TRUE" else "FALSE" end)
  else tostring end;

# One observation of a trace as a TLA+ record: strings quoted,
# booleans TRUE or FALSE, numbers as they are.
def tla_record:
  "[" + (to_entries | map("\(.key) |-> \(.value | tla_value)") | join(", ")) + "]";

# The text of the module ax25_trace_data for a trace's observations,
# $rows.
def trace_module($rows):
  "---- MODULE ax25_trace_data ----\n"
  + "EXTENDS Sequences\n"
  + "Trace == <<\n"
  + ($rows | map("    " + tla_record) | join(",\n"))
  + "\n>>\n====\n";

# The TLC configuration that checks a trace.  N2 and the modulus are from
# the trace's header, $header, except that the first observation of a
# link that is up, if there is one, gives the modulus.  The window is the
# largest observed.
def trace_config($header; $rows):
  ([$rows[] | select(.m != null) | .m] | first // $header.modulus) as $modulus
  | ([$rows[] | .ws // empty] | max // 1) as $window
  | [ "CONSTANTS",
      "    Modulus = \($modulus)",
      "    MaxWindowSize = \($window)",
      "    MaxRetries = \($header.n2)",
      "    MaxFrames = 1000000",
      "    MaxDecompressBuf = 1",
      "    UpCapacity = 2",
      "    AnswersCrossingDisc = TRUE",
      "    BoundReestablish = TRUE",
      "    RecallsUnacknowledged = TRUE",
      "    MaxHidden = \($window + 3)",
      "INIT TraceInit",
      "NEXT TraceNext",
      "VIEW TraceView",
      "CONSTRAINT TraceConstraint",
      "INVARIANT TraceComplete" ]
  | join("\n") + "\n";

# The result for a trace, from TLC's output and exit status: accepted
# when TLC matched the whole trace, rejected when its search ended
# without doing so, and an error otherwise.
def trace_verdict($status):
  if test("(?m)^Error: Invariant TraceComplete is violated\\.$") then "accepted"
  elif $status == 0 and test("(?m)^Model checking completed\\. No error has been found\\.$")
    then "rejected"
  else "error" end;
