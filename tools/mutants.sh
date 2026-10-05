#!/bin/sh
# mutants.sh — mutation testing of the protocol crate: how much of what
# the code does would the tests notice changing.  Property tests draw
# a fixed seed, so that caught means caught and not a lucky draw.
#
# With no arguments it is the gate for a change: only the lines the
# working change touches are mutated, and a mutant the tests miss
# blocks unless tools/mutants-allowed.json names it with the reason
# it is let stand.
#
# `--run` mutates the whole crate (hours; run it detached) and blocks
# when the share caught falls below tools/mutants-baseline.json, both
# counted without the mutants tools/mutants-allowed.json names, or a
# mutant missed is neither in the baseline's missed list nor allowed.
# `--rebaseline` records a whole run as the baseline, in a commit of
# its own.
#
# A mutant is named as tools/mutants.jq names it: cargo-mutants' name,
# less its line and column, and the line as the mutant changes it.
# tools/mutants-test.sh specifies it.
# The Kani harnesses in proofs.rs files are not built by the tests, so
# they are not mutated.
# Emits JSON; exit 0 = clean, exit 2 = blocked.
cd "$(dirname "$0")/.." || exit 1

export PROPTEST_RNG_SEED="${PROPTEST_RNG_SEED:-0}"
baseline=tools/mutants-baseline.json
allowed=tools/mutants-allowed.json
scratch=$(mktemp -d)
trap 'rm -rf "$scratch"' EXIT

mode=${1:-change}
case $mode in
  change)
    jj diff --no-pager --git -r @ >"$scratch/diff"
    set -- --in-diff "$scratch/diff" ;;
  --run|--rebaseline) set -- ;;
  *) jq -nc '{blocked: true, error: "usage: tools/mutants.sh [--run | --rebaseline]"}'; exit 2 ;;
esac

cargo mutants -p protocol --jobs "${MUTANTS_JOBS:-8}" --output "$scratch" --exclude '**/proofs.rs' "$@" \
  >"$scratch/log" 2>&1
status=$?

names() {
  [ -f "$scratch/mutants.out/$1.txt" ] || { echo '[]'; return; }
  jq -R -s -c -L tools --slurpfile mutants "$scratch/mutants.out/mutants.json" '
    include "mutants"; split("\n") | map(select(length > 0)) | named($mutants[0]) | sort' \
    "$scratch/mutants.out/$1.txt"
}
caught=$(names caught)
missed=$(names missed)
timeout=$(names timeout)
[ -f "$allowed" ] || echo '{}' >"$allowed"

if [ "$mode" = --rebaseline ]; then
  jq -n --argjson caught "$caught" --argjson missed "$missed" --argjson timeout "$timeout" '
    {caught: ($caught | length), missed: $missed, timeout: ($timeout | length)}' >"$baseline"
  jq -c '{rebaselined: true, caught, missed: (.missed | length)}' "$baseline"
  exit 0
fi

jq -nc --arg mode "$mode" --argjson status "$status" \
  --argjson caught "$caught" --argjson missed "$missed" --argjson timeout "$timeout" \
  --slurpfile allowed "$allowed" --slurpfile base "$( [ -f "$baseline" ] && echo "$baseline" || echo /dev/null)" '
  def counted: map(select(. as $name | $allowed[0] | has($name) | not));
  ($base[0] // {caught: 0, missed: []}) as $b
  | ($caught | length) as $c | ($missed | counted | length) as $m
  | ($b.missed | counted | length) as $bm
  | {mode: $mode, caught: $c, missed: ($missed | length), timeout: ($timeout | length),
     unexplained: [$missed[] | select(. as $name | ($allowed[0] | has($name)) or
                                      ($mode == "--run" and ($b.missed | index($name))) | not)]}
  | .ratio = (if ($c + $m) > 0 then ($c * 1000 / ($c + $m) | round / 10) else null end)
  | .baseline_ratio = (if ($b.caught + $bm) > 0
                       then ($b.caught * 1000 / ($b.caught + $bm) | round / 10) else null end)
  | .blocked = ((.unexplained | length) > 0
                or ($mode == "--run" and .baseline_ratio != null and .ratio < .baseline_ratio)
                or ($status != 0 and $status != 2 and $status != 3))
  | ., if .blocked then "" | halt_error(2) else empty end'
