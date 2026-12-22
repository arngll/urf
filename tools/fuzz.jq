# fuzz.jq — the calculations of the fuzz check: how a libFuzzer run's
# exit status and log are turned into a result, and how the check decides
# from the results, the budgets in tools/fuzz.json and the targets of
# each fuzz crate.  tools/fuzz-test.sh specifies it.

# The runs libFuzzer finished and the seconds it took, from its last
# "Done N runs in T second(s)" line, or zeros when there is no such line.
def done_line:
  [match("Done (\\d+) runs in (\\d+) second"; "g") | .captures | map(.string | tonumber)]
  | last // [0, 0];

# What stopped a run that exited nonzero, from the messages of libFuzzer
# or cargo in its log.
def kind:
  if test("libFuzzer: timeout") then "hang"
  elif test("libFuzzer: out-of-memory") then "out of memory"
  elif test("ERROR: libFuzzer|panicked at|ERROR: AddressSanitizer") then "crash"
  else "error" end;

# The lines of a log that say what went wrong, at most six.
def evidence:
  split("\n")
  | map(select(test("ERROR: libFuzzer|ERROR: AddressSanitizer|panicked at|SUMMARY:|Test unit written|^error")))
  | .[:6];

# One target's result, from its run {crate, target, status, log} and
# $runs, the number of executions it must reach.
def result($runs):
  (.log | done_line) as [$done, $seconds]
  | {crate, target, runs: $runs, done: $done, seconds: $seconds}
  + if .status != 0 then
      {clean: false, failure: (.log | kind), evidence: (.log | evidence)}
    elif $done < $runs then
      {clean: false, failure: "short", evidence: []}
    else
      {clean: true, failure: null, evidence: []}
    end;

# The "crate/target" names of a {crate: [target]} or {crate: {target: _}}.
def names:
  [to_entries[] | .key as $crate
   | .value | (if type == "object" then keys else . end)[] | "\($crate)/\(.)"];

# The report of the check, from the input {budgets: {crate: {target:
# {runs, seconds, max_len}}}, listed: {crate: [targets in its fuzz/]},
# unlisted: {crate: why `cargo fuzz list` failed}, runs: [{crate, target,
# status, log}], override: the runs that every target must reach in place
# of those in its budget, or null}.  A crate is named by the directory its
# fuzz/ is in.  A crate whose targets could not be listed blocks, and its
# budgets are not reported as missing.
def report:
  .budgets as $budgets
  | .override as $override
  | (.unlisted // {}) as $unlisted
  | ([.runs[] | result($override // $budgets[.crate][.target].runs)]) as $targets
  | {targets: $targets,
     unbudgeted: ((.listed | names) - ($budgets | names)),
     missing: (($budgets | with_entries(select(.key | in($unlisted) | not)) | names)
               - (.listed | names)),
     unlisted: $unlisted}
  | .blocked = (($targets | length) == 0
                or any($targets[]; .clean | not)
                or (.unbudgeted | length) > 0
                or (.missing | length) > 0
                or (.unlisted | length) > 0);
