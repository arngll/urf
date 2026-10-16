#!/bin/sh
# kani.sh — run every Kani proof harness in the workspace
# (`#[cfg(kani)] mod proofs` beside the code it proves) and report
# each one.  tools/kani.json lists the harnesses by crate:
#
#   {"urf": ["mail::protocol::didadit::session::proofs::a_span_of_bytes_reaches_its_end_exactly_when_the_end_is_within_the_limit", ...]}
#
# Kani runs on every crate kani.json names and every crate whose
# src/ holds a `cfg(kani)`, or on the crates `-p CRATE` (repeatable)
# names.  Each crate's Kani runs from its own directory, so that the
# options its Cargo.toml gives under [package.metadata.kani] apply (Kani
# reads them only for the package it is run in).  The harnesses that
# ran, named "CRATE HARNESS", are held to kani.json through tools/inventory.jq: one deleted, renamed or failing
# blocks, and so does a new one until it is listed.  Emits JSON, with
# the comparison under `inventory`; exit 0 = every listed harness
# verified, exit 2 = blocked, exit 1 = the tool failed.
#
# KANI_JOBS (default 4) harnesses run at once.  Kani's terse output,
# the only one it allows in parallel, names each harness as it starts
# and, in its closing summary, each one that failed; a harness verified
# when its crate's run completed and did not name it failed.
cd "$(dirname "$0")/.." || exit 1

usage() {
  jq -nc --arg e "$1" '{blocked: true, error: "\($e); usage: tools/kani.sh [-p CRATE ...]"}'
  exit 2
}

listed=tools/kani.json
crates=
while [ $# -gt 0 ]; do
  case $1 in
    -p) [ $# -ge 2 ] || usage "-p needs a crate"; crates="$crates $2"; shift 2 ;;
    *) usage "unknown argument $1" ;;
  esac
done

scratch=$(mktemp -d) || exit 1
trap 'rm -rf "$scratch"' EXIT

cargo metadata --no-deps --format-version 1 >"$scratch/metadata" 2>"$scratch/error" || {
  jq -nc --rawfile e "$scratch/error" '{blocked: true, error: ($e | .[-2000:])}'; exit 1; }
if [ -z "$crates" ]; then
  proving=$(jq -r '.packages[] | "\(.name) \(.manifest_path | rtrimstr("Cargo.toml"))src"' \
    "$scratch/metadata" | while read -r name src; do
      rg -q --glob '*.rs' 'cfg\(kani\)' "$src" 2>/dev/null && echo "$name"
    done)
  crates=$( { jq -r 'keys[]' "$listed"; printf '%s\n' $proving; } | sort -u)
fi

for crate in $crates; do
  dir=$(jq -r --arg c "$crate" '.packages[] | select(.name == $c)
    | .manifest_path | rtrimstr("/Cargo.toml")' "$scratch/metadata")
  (cd "${dir:-.}" &&
    cargo kani -p "$crate" -j "${KANI_JOBS:-4}" --output-format=terse) >"$scratch/log" 2>&1
  status=$?
  jq -R -s -c --arg crate "$crate" --argjson status "$status" '
    split("\n") as $lines
    | [$lines[] | capture("^(Thread [0-9]+: )?Checking harness (?<name>\\S+)\\.\\.\\.$")? | .name]
      as $names
    | [$lines[] | capture("^Verification failed for - (?<name>\\S+)$")? | .name] as $failed
    | any($lines[]; startswith("Complete - ")) as $complete
    | {crate: $crate, status: $status,
       harnesses: [$names[] | {name: ., verified: ($complete and (IN($failed[]) | not))}],
       error: (if $status != 0 and ($names | length) == 0
               then $lines | map(select(test("^error"))) | .[:10] | join("\n")
               else null end)}' "$scratch/log" || exit 1
done | jq -s -c -L tools --slurpfile listed "$listed" --arg crates "$crates" '
  include "inventory";
  ($crates | split("\\s+"; null) | map(select(length > 0))) as $in
  | {crates: map({key: .crate, value: {status, error}}) | from_entries,
     harnesses: [.[] | .crate as $c | .harnesses[] | {crate: $c, name, verified}]}
  | .inventory = compare([$listed[0] | to_entries[] | select(.key | IN($in[]))
                          | .key as $c | .value[] | "\($c) \(.)"];
                         [.harnesses[] | {name: "\(.crate) \(.name)", ok: .verified}])
  | .blocked = (any(.crates[]; .status != 0) or .inventory.blocked)
  | ., if .blocked then "" | halt_error(2) else empty end'
