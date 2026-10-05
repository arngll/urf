# quality.jq — what tools/quality.sh makes of each gate it ran, and of
# them all.  tools/quality-test.sh specifies it.

# One gate: `name` exited with `status` and wrote `reports` (its
# output, slurped) to `path`.  Held only on a zero status and one JSON
# report that says it is not blocked.
def gate(name; status; path; reports):
  (if (reports | length) == 1 and (reports[0] | type) == "object"
   then reports[0] else null end) as $own
  | {gate: name, status: status, report: path,
     blocked: (status != 0 or $own == null or $own.blocked != false)}
  + (if $own == null then {error: "not one JSON report"} else {} end);

# A gate with no script yet.
def missing(name): {gate: name, missing: true};

# Every gate's record, as `gate` and `missing` make them: blocked when
# any gate that ran is.
def summary:
  {gates: map(select(.missing | not) | {key: .gate, value: del(.gate)})
          | from_entries,
   missing: map(select(.missing) | .gate)}
  | .blocked = any(.gates[]; .blocked);
