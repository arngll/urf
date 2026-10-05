#!/bin/sh
# proptests.sh — the codec property gate.  Every type
# tools/proptests-codecs.yml finds reading or writing bytes must be in
# tools/proptests.json with a round-trip property and a never-panic
# property that nextest lists, or be marked covered by another codec,
# decode-only or not a codec, with the reason; and every proptest
# configuration runs at least 1024 cases.  The comparison is
# tools/proptests.jq; tools/proptests-test.sh specifies it.
# Emits JSON; exit 0 = clean, exit 2 = blocked.
cd "$(dirname "$0")/.." || exit 1

scratch=$(mktemp -d)
trap 'rm -rf "$scratch"' EXIT

ast-grep scan --rule tools/proptests-codecs.yml --json=stream protocol/src src \
    2>"$scratch/error" |
  jq -s -c '[.[] | select(.file | test("(^|/)(tests/|(tests|[0-9a-zA-Z_-]+[_-]tests)\\.rs$)") | not)
             | "\(.file)::\(.metaVariables.single.T.text)"] | unique' >"$scratch/codecs"

if ! cargo nextest list --workspace --message-format json >"$scratch/list" 2>>"$scratch/error"; then
  jq -nc --rawfile error "$scratch/error" '{blocked: true, error: ($error | .[-2000:])}'
  exit 2
fi
jq -c '[."rust-suites" | to_entries[] | .key as $binary
        | .value.testcases | keys[] | "\($binary) \(.)"]' "$scratch/list" >"$scratch/tests"

cases=$(sed -En 's/^pub\(crate\) const CASES: u32 = ([0-9_]+);$/\1/p' protocol/src/tests/strategy.rs | tr -d _)
rg --no-heading -o -r '$1' --glob '*.rs' 'with_cases\(([^)]*)\)' protocol/src src |
  jq -R -s -c --argjson strategy "${cases:-0}" '
    split("\n") | map(select(length > 0) | capture("^(?<file>[^:]+):(?<value>.*)$")
      | {file, cases: (if .value == "strategy::CASES" then $strategy
                       else (.value | gsub("_"; "") | tonumber? // 0) end)})' >"$scratch/cases"

jq -nc -L tools --slurpfile registry tools/proptests.json --slurpfile codecs "$scratch/codecs" \
  --slurpfile tests "$scratch/tests" --slurpfile cases "$scratch/cases" '
  include "proptests";
  check($registry[0]; $codecs[0]; $tests[0]; $cases[0])
  | ., if .blocked then "" | halt_error(2) else empty end'
