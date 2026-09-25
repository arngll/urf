#!/bin/sh
# quality.sh — every quality gate, one after another, and one report.
# CLAUDE.md's Quality gates table names them and their bounds.
#
# verify-build (format, lint, tests under coverage, the metrics, codec
# property and TLA+ gates and the specifications of the gates), the
# loom models, the Kani proofs, the fuzz targets, the mutants of the
# working change, and the simulation.  Fuzzing is short here,
# FUZZ_RUNS executions a target (default 10000); tools/fuzz.sh on its
# own runs the full million.  Mutation is of the lines the working
# change touches; `tools/mutants.sh --run` mutates the whole crate.
# A gate whose script is not yet written is named under `missing`
# (tracked under ukza-831) and does not block.
#
# Each gate's own report is kept in QUALITY_DIR (default
# target/quality) as <gate>.json, with what it wrote to standard error
# in <gate>.log.  Emits JSON; exit 0 = every gate held, exit 2 =
# blocked.  What it makes of the reports is tools/quality.jq, which
# tools/quality-test.sh specifies.
cd "$(dirname "$0")/.." || exit 1

out=${QUALITY_DIR:-target/quality}
mkdir -p "$out" || exit 1
export FUZZ_RUNS="${FUZZ_RUNS:-10000}"

for gate in verify-build loom kani fuzz mutants sim; do
  if [ ! -x "tools/$gate.sh" ]; then
    jq -nc -L tools --arg gate "$gate" 'include "quality"; missing($gate)'
    continue
  fi
  "tools/$gate.sh" >"$out/$gate.json" 2>"$out/$gate.log"
  status=$?
  reports=$(jq -s -c . "$out/$gate.json" 2>/dev/null) || reports='[]'
  jq -nc -L tools --arg gate "$gate" --argjson status "$status" \
    --arg path "$out/$gate.json" --argjson reports "$reports" '
    include "quality"; gate($gate; $status; $path; $reports)'
done | jq -s -c -L tools '
  include "quality";
  summary | ., if .blocked then "" | halt_error(2) else empty end'
