# quality.jq — the records that tools/quality.sh makes of each check it
# ran, and its report of them all.  tools/quality-test.sh specifies it.

# The record of one check: `name` exited with `status` and wrote
# `reports` (its output, slurped) to `path`.  It passed only if the
# status is zero and the output is one JSON report that is not blocked.
def gate(name; status; path; reports):
  (if (reports | length) == 1 and (reports[0] | type) == "object"
   then reports[0] else null end) as $own
  | {gate: name, status: status, report: path,
     blocked: (status != 0 or $own == null or $own.blocked != false)}
  + (if $own == null then {error: "not one JSON report"} else {} end);

# A check whose script does not exist.
def missing(name): {gate: name, missing: true};

# The report of all the records that `gate` and `missing` make.  It is
# blocked when any check that ran is.
def summary:
  {gates: map(select(.missing | not) | {key: .gate, value: del(.gate)})
          | from_entries,
   missing: map(select(.missing) | .gate)}
  | .blocked = any(.gates[]; .blocked);
