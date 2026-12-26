#!/bin/sh
# mutants.sh — mutation testing, which measures how many small changes
# to the code the tests would notice.  It mutates the crates in
# tools/mutants-baseline.json and tools/mutants-scope.json, or those
# given with `-p CRATE` (repeatable), each on its own.
# tools/mutants-scope.json gives, by crate, the files that the crate's
# mutants are taken from, as workspace-relative globs
# (`{"urf-store": ["store/src/**"]}`); a crate that is not in it is
# mutated whole.
# Property tests draw a fixed seed, so that caught means caught and not
# a lucky draw.
#
# With no mode it checks a change: only the lines the working change
# touches are mutated, and a mutant the tests miss blocks unless
# tools/mutants-allowed.json lists it with the reason it is allowed.
#
# `--run` mutates the whole of each crate (hours; run it detached).  It
# blocks when the share of a crate's mutants that were caught falls below
# its baseline in tools/mutants-baseline.json, both counted without the
# mutants in tools/mutants-allowed.json, and when a missed mutant is
# neither in the crate's baseline missed list nor allowed.
# `--rebaseline` records a whole run of each crate as its baseline, in a
# commit of its own; `--rebaseline -p CRATE` adds a crate to the check.
#
# The baseline is keyed by crate, {CRATE: {caught, missed, timeout}}.
# tools/mutants.jq names a mutant by cargo-mutants' name for it, whose
# path is workspace-relative, without the line and column, followed by
# the line as the mutant changes it.  tools/mutants-test.sh specifies it.
# The Kani harnesses in proofs.rs files are not built by the tests, so
# they are not mutated.
# Emits JSON; exit 0 = clean, exit 2 = blocked, exit 1 = the tool failed.
cd "$(dirname "$0")/.." || exit 1

usage() {
  jq -nc --arg e "$1" '{blocked: true, error: "\($e); usage: tools/mutants.sh [-p CRATE ...] [--run | --rebaseline]"}'
  exit 2
}

export PROPTEST_RNG_SEED="${PROPTEST_RNG_SEED:-0}"
baseline=tools/mutants-baseline.json
allowed=tools/mutants-allowed.json
scope=tools/mutants-scope.json
[ -f "$baseline" ] || echo '{}' >"$baseline"
[ -f "$allowed" ] || echo '{}' >"$allowed"
[ -f "$scope" ] || echo '{}' >"$scope"

mode=change crates=
while [ $# -gt 0 ]; do
  case $1 in
    -p) [ $# -ge 2 ] || usage "-p needs a crate"; crates="$crates $2"; shift 2 ;;
    --run|--rebaseline) mode=$1; shift ;;
    *) usage "unknown argument $1" ;;
  esac
done
[ -n "$crates" ] || crates=$(jq -rn --slurpfile b "$baseline" --slurpfile s "$scope" \
  '$b[0] + $s[0] | keys[]')
[ -n "$crates" ] || usage "no crate has a baseline; name one with -p"

scratch=$(mktemp -d) || exit 1
trap 'rm -rf "$scratch"' EXIT

if [ "$mode" = change ]; then
  jj diff --no-pager --git -r @ >"$scratch/diff" || exit 1
fi

# The names of the mutants that cargo-mutants listed in $1's outcome file
# $2.
names() {
  [ -f "$1/mutants.out/$2.txt" ] || { echo '[]'; return; }
  jq -R -s -c -L tools --slurpfile mutants "$1/mutants.out/mutants.json" '
    include "mutants"; split("\n") | map(select(length > 0)) | named($mutants[0]) | sort' \
    "$1/mutants.out/$2.txt"
}

capped=
if systemd-run --user --scope --quiet true 2>/dev/null; then
  capped="systemd-run --user --scope --quiet -p MemoryMax=${MUTANTS_MEMORY_MAX:-32G} -p MemorySwapMax=0 -p OOMPolicy=continue"
fi

for crate in $crates; do
  out=$scratch/$crate
  mkdir -p "$out"
  if [ "$mode" = change ]; then set -- --in-diff "$scratch/diff"; else set --; fi
  set -f
  for glob in $(jq -r --arg c "$crate" '(.[$c] // [])[]' "$scope"); do
    set -- "$@" --file "$glob"
  done
  set +f
  $capped cargo mutants -p "$crate" --jobs "${MUTANTS_JOBS:-8}" --output "$out" --gitignore true \
    --exclude '**/proofs.rs' "$@" >"$out/log" 2>&1
  status=$?
  for outcome in caught missed timeout; do names "$out" "$outcome" >"$out/$outcome.json"; done
  jq -nc --arg crate "$crate" --argjson status "$status" --arg mode "$mode" \
    --slurpfile caught "$out/caught.json" --slurpfile missed "$out/missed.json" \
    --slurpfile timeout "$out/timeout.json" \
    '{crate: $crate, status: $status, caught: $caught[0], missed: $missed[0],
      timeout: $timeout[0]}
     | .refused = if .status | IN(0, 2, 3) | not then "cargo mutants exited \(.status)"
                  elif $mode != "change" and (.caught + .missed + .timeout | length) == 0
                  then "cargo mutants tested no mutant"
                  else null end'
done >"$scratch/runs"

if [ "$mode" = --rebaseline ]; then
  jq -sc 'map(select(.refused != null) | {key: .crate, value: .refused}) | from_entries
          | select(length > 0) | {rebaselined: false, blocked: true, refused: .}
          | ., ("" | halt_error(2))' "$scratch/runs" || exit 2
  jq -s --slurpfile base "$baseline" '
    reduce .[] as $r ($base[0];
      .[$r.crate] = {caught: ($r.caught | length), missed: $r.missed,
                     timeout: ($r.timeout | length)})' "$scratch/runs" >"$scratch/baseline" &&
    mv -f "$scratch/baseline" "$baseline" || exit 1
  jq -c --arg crates "$crates" '
    {rebaselined: true,
     crates: with_entries(select(.key | IN($crates | split("\\s+"; null)[]))
                          | .value |= {caught, missed: (.missed | length)})}' "$baseline"
  exit 0
fi

jq -sc --arg mode "$mode" --slurpfile allowed "$allowed" --slurpfile base "$baseline" '
  def counted: map(select(. as $name | $allowed[0] | has($name) | not));
  def ratio($c; $m): if ($c + $m) > 0 then ($c * 1000 / ($c + $m) | round / 10) else null end;
  map(. as $r
      | ($base[0][$r.crate] // {caught: 0, missed: []}) as $b
      | ($r.caught | length) as $c | ($r.missed | counted | length) as $m
      | {caught: $c, missed: ($r.missed | length), timeout: ($r.timeout | length),
         unexplained: [$r.missed[] | select(. as $name | ($allowed[0] | has($name)) or
                                            ($mode == "--run" and ($b.missed | index($name))) | not)],
         ratio: ratio($c; $m),
         baseline_ratio: ratio($b.caught; $b.missed | counted | length),
         status: $r.status, refused: $r.refused}
      | .blocked = ((.unexplained | length) > 0
                    or ($mode == "--run" and .baseline_ratio != null and .ratio < .baseline_ratio)
                    or .refused != null)
      | {key: $r.crate, value: .})
  | {mode: $mode, crates: from_entries}
  | .blocked = any(.crates[]; .blocked)
  | ., if .blocked then "" | halt_error(2) else empty end' "$scratch/runs"
