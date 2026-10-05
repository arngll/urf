#!/bin/sh
# kani.sh — run every Kani proof harness in the protocol crate
# (`#[cfg(kani)] mod proofs` beside the code it proves) and report
# each one.  The harnesses that ran are held to tools/kani.json through
# tools/inventory.jq: one deleted, renamed or failing blocks, and so
# does a new one until it is listed.  Emits JSON, with the comparison
# under `inventory`; exit 0 = every listed harness verified, exit 2 =
# blocked.
cd "$(dirname "$0")/.." || exit 1

log=$(mktemp)
trap 'rm -f "$log"' EXIT

cargo kani -p protocol >"$log" 2>&1
status=$?

jq -R -s -c -L tools --argjson status "$status" --slurpfile listed tools/kani.json '
  include "inventory";
  split("\n") as $lines
  | [range(0; $lines | length) as $i
     | $lines[$i] | capture("^Checking harness (?<name>\\S+)\\.\\.\\.$")?
     | .name] as $names
  | [$lines[] | capture("^VERIFICATION:- (?<result>\\S+)$")? | .result] as $results
  | {harnesses: [range(0; $names | length) as $i
                 | {name: $names[$i], verified: ($results[$i] == "SUCCESSFUL")}],
     status: $status,
     error: (if $status != 0 and ($names | length) == 0
             then $lines | map(select(test("^error"))) | .[:10] | join("\n")
             else null end)}
  | .inventory = compare($listed[0]; [.harnesses[] | {name, ok: .verified}])
  | .blocked = (.status != 0 or .inventory.blocked)
  | ., if .blocked then "" | halt_error(2) else empty end' "$log"
