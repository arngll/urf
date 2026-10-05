#!/bin/sh
# metrics.sh — the metrics ratchet.  rust-stats-generator measures
# every function that ships; no existing function's cyclomatic or
# cognitive complexity may rise above tools/metrics-baseline.json (its
# length may grow), a new function may not exceed 10, 15 and 60
# lines, and exact-clone blocks may not increase.  The comparison is
# tools/metrics.jq; tools/metrics-test.sh specifies it.
#
# The analyzer's `--skip-tests` leaves test modules in, so it measures
# the tree as it stands and metrics.jq takes test code out of its
# report: integration tests under tests/, fuzz targets under fuzz/,
# every tests.rs, test module files and files marked `#![cfg(test)]`,
# and every function and exact-clone pair inside a `#[cfg(test)]` item,
# by the ast-grep matches of tools/metrics-scopes.yml.  A file the
# analyzer cannot parse drops out of its report without a word, so
# every file left must be in the report, or the run blocks.
#
# `--rebaseline` rewrites the baseline from the tree as it stands, one
# function per line, and belongs in a commit of its own.
# `--snapshot [dir]` prints the snapshot of dir (default the
# workspace) without comparing.
# Emits JSON; exit 0 = clean, exit 2 = blocked.
tools=$(cd "$(dirname "$0")" && pwd) || exit 1
cd "$tools/.." || exit 1

baseline=tools/metrics-baseline.json
scratch=$(mktemp -d)
trap 'rm -rf "$scratch"' EXIT

snapshot() (
  cd "$1" || exit 1
  rg --files --glob '*.rs' --glob '!tools/testdata' --glob '!tests/' --glob '!fuzz/' --glob '!tests.rs' \
    >"$scratch/files" &&
  ast-grep scan --rule "$tools/metrics-scopes.yml" --json=compact . \
    >"$scratch/scopes.json" 2>"$scratch/error" &&
  rust-stats-generator analyze --format json --skip-tests . \
    >"$scratch/report.json" 2>>"$scratch/error" &&
  jq -c -L "$tools" --rawfile files "$scratch/files" --slurpfile scopes "$scratch/scopes.json" \
      --rawfile error "$scratch/error" '
    include "metrics";
    measured_files($scopes[0]; $files | split("\n") | map(select(length > 0))) as $tree
    | ($tree - [.files[].path] | sort) as $unmeasured
    | if $unmeasured == [] then snapshot(.; $scopes[0]; $tree)
      else {blocked: true, unmeasured: $unmeasured, error: $error}
           | ., ("" | halt_error(2)) end' "$scratch/report.json" 2>>"$scratch/error"
)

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
  --snapshot)
    take "${2:-.}"
    cat "$scratch/now.json" ;;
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
