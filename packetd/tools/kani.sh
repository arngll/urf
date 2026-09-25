#!/bin/sh
# kani.sh — run every Kani proof harness in the protocol crate
# (`#[cfg(kani)] mod proofs` beside the code it proves) and report
# each one.  Emits JSON; exit 0 = every harness verified, exit 2 =
# blocked, and blocked too when none ran.
cd "$(dirname "$0")/.." || exit 1

log=$(mktemp)
trap 'rm -f "$log"' EXIT

cargo kani -p protocol >"$log" 2>&1
status=$?

jq -R -s -c --argjson status "$status" '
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
  | .blocked = (.status != 0 or (.harnesses | length) == 0
                or any(.harnesses[]; .verified | not))
  | ., if .blocked then "" | halt_error(2) else empty end' "$log"
