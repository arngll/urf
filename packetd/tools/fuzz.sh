#!/bin/sh
# fuzz.sh — run every fuzz target in fuzz/ for a fixed number of
# executions from a fixed seed, starting from a scratch copy of its
# corpus in fuzz/corpus/ so that the corpus checked in never changes
# under a run.  FUZZ_RUNS sets the executions per target (default
# 1000000).  A crash, hang or out-of-memory leaves its input in
# fuzz/artifacts/<target>/, to become a regression test.
# Emits JSON; exit 0 = every target ran clean, exit 2 = blocked.
cd "$(dirname "$0")/.." || exit 1

runs=${FUZZ_RUNS:-1000000}
scratch=$(mktemp -d)
trap 'rm -rf "$scratch"' EXIT

for target in $(cargo +nightly fuzz list 2>/dev/null); do
  mkdir -p "$scratch/$target"
  cp fuzz/corpus/"$target"/* "$scratch/$target/" 2>/dev/null
  cargo +nightly fuzz run "$target" "$scratch/$target" -- \
    -runs="$runs" -seed=1 -max_len=512 -timeout=10 -rss_limit_mb=2048 \
    >"$scratch/$target.log" 2>&1
  jq -Rsc --arg target "$target" --argjson status "$?" '
    {target: $target, clean: ($status == 0),
     done: ([match("Done (\\d+) runs"; "g").captures[0].string | tonumber] | first // 0),
     failure: (if $status == 0 then null
               else split("\n") | map(select(test("ERROR: libFuzzer|panicked at|SUMMARY:|Test unit written")))
                    | .[:6] | join("\n") end)}' "$scratch/$target.log"
done | jq -sc --argjson runs "$runs" '
  {runs: $runs, targets: ., blocked: (length == 0 or any(.[]; .clean | not))}
  | ., if .blocked then "" | halt_error(2) else empty end'
