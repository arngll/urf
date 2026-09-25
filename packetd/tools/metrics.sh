#!/bin/sh
# metrics.sh — the metrics ratchet.  rust-stats-generator measures
# every function that ships; no existing function's cyclomatic or
# cognitive complexity may rise above tools/metrics-baseline.json (its
# length may grow), a new function may not exceed 10, 15 and 60
# lines, and exact-clone blocks may not increase.  The comparison is
# tools/metrics.jq; tools/metrics-test.sh specifies it.
#
# The analyzer's `--skip-tests` leaves test modules in, so the tree is
# copied and stripped first: integration tests under tests/, fuzz
# targets under fuzz/, every tests.rs, test module files and files marked
# `#![cfg(test)]` are dropped, and tools/metrics-strip.yml removes every
# `#[cfg(test)]` item from the rest.  A file the analyzer cannot parse
# drops out of its report without a word, so every file left in the
# stripped tree must be in the report, or the run blocks.
#
# `--rebaseline` rewrites the baseline from the tree as it stands, one
# function per line, and belongs in a commit of its own.
# `--functions [dir]` prints the snapshot of dir (default the
# workspace) without comparing.
# Emits JSON; exit 0 = clean, exit 2 = blocked.
tools=$(cd "$(dirname "$0")" && pwd) || exit 1
cd "$tools/.." || exit 1

baseline=tools/metrics-baseline.json
scratch=$(mktemp -d)
trap 'rm -rf "$scratch"' EXIT

# A `#[cfg(test)] mod name;` names the file name.rs beside the
# declaring module: next to lib.rs, main.rs or mod.rs, and in the
# directory named for any other file.
test_files() {
  rg -U --no-heading -o -r '$1' --glob '*.rs' \
      '#\[cfg\((?:test|kani|all\(test, [a-z_]+\))\)\]\s*\n\s*mod (\w+);' . |
    sed -E 's~^\./~~; s~(^|/)(lib|main|mod)\.rs:~\1~; s~\.rs:~/~; s~$~.rs~'
  rg -l --glob '*.rs' '^#!\[cfg\(test\)\]' . | sed 's~^\./~~'
}

snapshot() (
  cd "$1" || exit 1
  rg --files --glob '*.rs' --glob '!tools/testdata' --glob '!tests/' --glob '!fuzz/' --glob '!tests.rs' | tar -cf - -T - | tar -xf - -C "$scratch/tree" &&
  test_files | (cd "$scratch/tree" && xargs -r rm -f) &&
  ast-grep scan --rule "$tools/metrics-strip.yml" -U "$scratch/tree" >/dev/null 2>"$scratch/error" &&
  rust-stats-generator analyze --format json --skip-tests "$scratch/tree" \
    >"$scratch/report.json" 2>>"$scratch/error" &&
  (cd "$scratch/tree" && rg --files --glob '*.rs') >"$scratch/files" &&
  jq -c -L "$tools" --rawfile files "$scratch/files" --rawfile error "$scratch/error" '
    include "metrics";
    ($files | split("\n") | map(select(length > 0))) as $tree
    | ($tree - [.files[].path] | sort) as $unmeasured
    | if $unmeasured == [] then snapshot(.)
      else {blocked: true, unmeasured: $unmeasured, error: $error}
           | ., ("" | halt_error(2)) end' "$scratch/report.json"
)

mkdir "$scratch/tree"

# The snapshot of $1 into now.json, or its blocked report and exit 2.
take() {
  snapshot "$1" >"$scratch/now.json" && return
  if [ -s "$scratch/now.json" ]; then
    cat "$scratch/now.json"
  else
    jq -nc --rawfile error "$scratch/error" '{blocked: true, error: $error}'
  fi
  exit 2
}
case $1 in
  --functions)
    take "${2:-.}"
    jq -c '.functions' "$scratch/now.json" ;;
  --rebaseline)
    take .
    jq -r '
      "{\"clones\": \(.clones),",
      " \"functions\": {",
      (.functions | to_entries | map("  \(.key | tojson): \(.value | tojson)")
       | join(",\n")),
      " }}"' "$scratch/now.json" >"$baseline"
    jq -c '{rebaselined: true, functions: (.functions | length), clones}' "$baseline" ;;
  *)
    take .
    jq -c -L tools --slurpfile base "$baseline" '
      include "metrics";
      compare($base[0]; .) + {functions: (.functions | length),
                              clones: {baseline: $base[0].clones, current: .clones}}
      | ., if .blocked then "" | halt_error(2) else empty end' "$scratch/now.json" ;;
esac
