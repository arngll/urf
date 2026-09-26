# fuzz.jq — the pure half of the fuzz gate: how a libFuzzer run's exit
# status and log read as a result, and how the results, the budgets in
# tools/fuzz.json and the targets fuzz/ has decide the gate.
# tools/fuzz-test.sh specifies it.

# The runs libFuzzer finished and the seconds it took, from its last
# "Done N runs in T second(s)" line; zeros when it never got there.
def done_line:
  [match("Done (\\d+) runs in (\\d+) second"; "g") | .captures | map(.string | tonumber)]
  | last // [0, 0];

# What stopped a run that exited nonzero, as libFuzzer or cargo put it.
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

# One target's result: its run {target, status, log} against the
# executions it must reach.
def result($runs):
  (.log | done_line) as [$done, $seconds]
  | {target, runs: $runs, done: $done, seconds: $seconds}
  + if .status != 0 then
      {clean: false, failure: (.log | kind), evidence: (.log | evidence)}
    elif $done < $runs then
      {clean: false, failure: "short", evidence: []}
    else
      {clean: true, failure: null, evidence: []}
    end;

# The gate: {budgets: {target: {runs, seconds, max_len}}, listed:
# [targets fuzz/ has], runs: [{target, status, log}], override: runs
# every target must reach instead of its budget's, or null}.
def report:
  .budgets as $budgets
  | .override as $override
  | ([.runs[] | result($override // $budgets[.target].runs)]) as $targets
  | {targets: $targets,
     unbudgeted: (.listed - ($budgets | keys)),
     missing: (($budgets | keys) - .listed)}
  | .blocked = (($targets | length) == 0
                or any($targets[]; .clean | not)
                or (.unbudgeted | length) > 0
                or (.missing | length) > 0);
