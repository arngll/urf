#!/bin/sh
# proptests.sh — the codec property gate.  Every type
# tools/proptests-codecs.yml finds reading or writing bytes must be in
# tools/proptests.json with a round-trip property and a never-panic
# property that nextest lists, or be marked covered by another codec,
# decode-only or not a codec, with the reason; and every proptest
# configuration runs at least 1024 cases.  The comparison is
# tools/proptests.jq; tools/proptests-test.sh specifies it.
#
# The registry is keyed by workspace-relative path, "FILE::TYPE" for a
# method and "FILE::FUNCTION" for a free function, and names tests as
# nextest does, "BINARY TEST".  It scans the src/ of every crate the
# registry names a file in (packetd, its protocol crate and timberwolf's
# crates), or of the crates `-p CRATE` (repeatable) names, less test
# files, Kani's proofs.rs and loom's loom_models.rs; a crate added with
# -p must have its codecs registered.  A configuration of
# `strategy::CASES` cases counts the CASES its crate's
# src/tests/strategy.rs sets.
# Emits JSON; exit 0 = clean, exit 2 = blocked, exit 1 = the tool failed.
cd "$(dirname "$0")/.." || exit 1

usage() {
  jq -nc --arg e "$1" '{blocked: true, error: "\($e); usage: tools/proptests.sh [-p CRATE ...]"}'
  exit 2
}

crates=
while [ $# -gt 0 ]; do
  case $1 in
    -p) [ $# -ge 2 ] || usage "-p needs a crate"; crates="$crates $2"; shift 2 ;;
    *) usage "unknown argument $1" ;;
  esac
done

scratch=$(mktemp -d) || exit 1
trap 'rm -rf "$scratch"' EXIT

# "CRATE DIR/src" for the crates in scope.
if ! cargo metadata --no-deps --format-version 1 >"$scratch/metadata" 2>"$scratch/error"; then
  jq -nc --rawfile error "$scratch/error" '{blocked: true, error: ($error | .[-2000:])}'
  exit 1
fi
jq -r --arg root "$PWD/" --arg crates "$crates" --slurpfile registry tools/proptests.json '
  ($crates | split("\\s+"; null) | map(select(length > 0))) as $named
  | .packages[]
  | {name, src: "\(.manifest_path | ltrimstr($root) | rtrimstr("Cargo.toml"))src"}
  | select(if $named == [] then .src as $s | any($registry[0] | keys[]; startswith($s + "/"))
           else .name | IN($named[]) end)
  | "\(.name) \(.src)"' "$scratch/metadata" >"$scratch/scope" || exit 1
[ -s "$scratch/scope" ] || usage "no crate in scope"
roots=$(cut -d' ' -f2 "$scratch/scope")
packages=$(cut -d' ' -f1 "$scratch/scope" | sed 's/^/-p /')

ast-grep scan --rule tools/proptests-codecs.yml --json=stream $roots \
    2>"$scratch/error" |
  jq -s -c '[.[] | select(.file | test("(^|/)(tests/|(tests|proofs|loom_models|[0-9a-zA-Z_-]+[_-]tests)\\.rs$)") | not)
             | "\(.file)::\(.metaVariables.single.T.text)"] | unique' >"$scratch/codecs"

if ! cargo nextest list $packages --message-format json >"$scratch/list" 2>>"$scratch/error"; then
  jq -nc --rawfile error "$scratch/error" '{blocked: true, error: ($error | .[-2000:])}'
  exit 2
fi
jq -c '[."rust-suites" | to_entries[] | .key as $binary
        | .value.testcases | keys[] | "\($binary) \(.)"]' "$scratch/list" >"$scratch/tests"

for root in $roots; do
  cases=$(sed -En 's/^pub\(crate\) const CASES: u32 = ([0-9_]+);$/\1/p' \
    "$root/tests/strategy.rs" 2>/dev/null | tr -d _)
  rg --no-heading -o -r '$1' --glob '*.rs' 'with_cases\(([^)]*)\)' "$root" |
    jq -R -s -c --argjson strategy "${cases:-0}" '
      split("\n") | map(select(length > 0) | capture("^(?<file>[^:]+):(?<value>.*)$")
        | {file, cases: (if .value == "strategy::CASES" then $strategy
                         else (.value | gsub("_"; "") | tonumber? // 0) end)})'
done | jq -s -c 'add // []' >"$scratch/cases"

jq -nc -L tools --slurpfile registry tools/proptests.json --slurpfile codecs "$scratch/codecs" \
  --slurpfile tests "$scratch/tests" --slurpfile cases "$scratch/cases" --arg roots "$roots" '
  include "proptests";
  ($roots | split("\\s+"; null) | map(select(length > 0))) as $roots
  | check(scoped($registry[0]; $roots); $codecs[0]; $tests[0]; $cases[0])
  | ., if .blocked then "" | halt_error(2) else empty end'
