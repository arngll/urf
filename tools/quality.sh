#!/bin/sh
# quality.sh — runs the quality checks of docs/design/tools.md one after
# another, and makes one report.
#
# It runs verify-build (lint, test and the self-tests), coverage, metrics, the
# TLA+ check, the codec property check, the GPU shaders' agreement with
# their CPU implementations, the loom models, the Kani proofs, the
# fuzz targets, the mutants of the working change, the simulation, and
# the modem's decode, channel, IL2P, RS and real-time (bench) checks.
# QUALITY_GATES (a space-separated list of check names) runs others
# instead.  The live interop tests are not in the default list, because
# they need LinBPQ and JNOS2.
# Fuzzing is short here, with FUZZ_RUNS executions per target (default
# 10000); tools/fuzz.sh on its own runs its full time box.  Only the
# lines the working change touches are mutated; `tools/mutants.sh --run`
# mutates whole crates.  A check whose script does not exist is listed
# under `missing` and does not block.
#
# QUALITY_TIMEOUT (seconds), or QUALITY_TIMEOUT_<GATE> for one check,
# stops a check that runs longer; it then blocks.
#
# Each check's own report is kept in QUALITY_DIR (default
# target/quality) as <gate>.json, with what it wrote to standard error
# in <gate>.log.  Emits JSON; exit 0 = every check passed, exit 2 =
# blocked.  tools/quality.jq combines the reports, and
# tools/quality-test.sh specifies it.
cd "$(dirname "$0")/.." || exit 1

out=${QUALITY_DIR:-target/quality}
mkdir -p "$out" || exit 1
# When FUZZ_RUNS is set but empty, as tools/daily.sh may set it, each
# target runs its full time box.
export FUZZ_RUNS="${FUZZ_RUNS-10000}"

gates=${QUALITY_GATES:-verify-build coverage metrics tla proptests gpu loom kani fuzz mutants sim
  decode channel il2p rs bench}

for gate in $gates; do
  if [ ! -x "tools/$gate.sh" ]; then
    jq -nc -L tools --arg gate "$gate" 'include "quality"; missing($gate)'
    continue
  fi
  # QUALITY_TIMEOUT_<GATE> (upper-cased, - as _) or QUALITY_TIMEOUT is
  # the number of seconds a check may run.  After that it is stopped
  # (status 124, or 137 if it had to be killed) and blocks.  With neither
  # set there is no limit.
  var=QUALITY_TIMEOUT_$(printf '%s' "$gate" | tr '[:lower:]-' '[:upper:]_')
  limit=$(eval "printf '%s' \"\${$var:-\${QUALITY_TIMEOUT-}}\"")
  avar=QUALITY_ARGS_$(printf '%s' "$gate" | tr '[:lower:]-' '[:upper:]_')
  args=$(eval "printf '%s' \"\${$avar-}\"")
  if [ -n "$limit" ]; then
    timeout --kill-after=60 "$limit" "tools/$gate.sh" $args >"$out/$gate.json" 2>"$out/$gate.log"
  else
    "tools/$gate.sh" $args >"$out/$gate.json" 2>"$out/$gate.log"
  fi
  status=$?
  reports="$out/$gate.json"
  jq -s . "$reports" >/dev/null 2>&1 || reports=/dev/null
  jq -nc -L tools --arg gate "$gate" --argjson status "$status" \
    --arg path "$out/$gate.json" --slurpfile reports "$reports" '
    include "quality"; gate($gate; $status; $path; $reports)'
done | jq -s -c -L tools '
  include "quality";
  summary | ., if .blocked then "" | halt_error(2) else empty end'
