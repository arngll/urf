#!/bin/sh
# coverage.sh — the coverage gate.  Runs the tests under
# cargo-llvm-cov and emits JSON: totals, then per-file line, function
# and region coverage, least covered first, paths relative to the
# workspace, the GPU crate's files apart (its tests need a real GPU).
#
#   tools/coverage.sh [-p CRATE]... [NEXTEST ARGS]
#       report: the whole workspace, or the crates named.  Coverage
#       itself never blocks a report; the numbers are for reading.
#   tools/coverage.sh --check
#       measures the whole workspace and holds it to
#       tools/coverage-baseline.json by tools/coverage.jq: the line
#       total may not drop at all, no file may drop more than half a
#       point in lines or functions, a file the baseline has not seen
#       meets its floor (90% of lines under packetd/protocol/src, 80%
#       under packetd/src and timberwolf, none elsewhere), and every
#       source holding a function (tools/coverage-sources.yml) must be
#       measured.
#   tools/coverage.sh --rebaseline
#       measures the whole workspace and rewrites the baseline, one
#       file per line, in a commit of its own (the daily run does so
#       when a layout change leaves the baseline behind).
#   tools/coverage.sh --compare
#       holds the snapshot .current to .baseline, both read from
#       stdin as one JSON object; runs no tests.
#   tools/coverage.sh --inline-tests [path ...]
#       names, as file:line, each #[cfg(test)] module with an inline
#       body (inline), each in a file of its own that cargo-llvm-cov
#       measures (measured), and each other #[cfg(test)] item, enum
#       variant or match arm in a file it measures (items), by
#       tools/coverage-inline.yml, and blocks when there is one.
#       cargo-llvm-cov leaves tests.rs, *_tests.rs and tests/ out, so
#       test code anywhere else is measured as production code.  By
#       default it scans the trees that keep their tests out of line,
#       packetd and proto; the rest keep small test modules inline by
#       choice (usrv-6so.189.27), so their per-file figures count
#       their test code.
#
# The tests run with the coverage environment of `cargo llvm-cov
# show-env` in target/llvm-cov-target, so a helper binary a test
# builds (tools/helper-target.sh) is instrumented there, never in
# target/release, and its coverage is reported with the rest.
#
# Exit 0 = clean, 2 = blocked (a test failed, nothing was measured, or
# the ratchet found a violation), 1 = the tool itself failed.
# tools/coverage-test.sh specifies it.
cd "$(jj root 2>/dev/null || git rev-parse --show-toplevel)" || exit 1

blocked() {
  jq -nc --arg error "$1" '{blocked: true, error: $error}'
  exit 2
}
failed() {
  jq -nc --arg error "$1" '{blocked: true, error: $error}'
  exit 1
}

scratch=$(mktemp -d) || failed 'cannot create a scratch directory'
trap 'rm -rf "$scratch"' EXIT HUP INT TERM

mode=report
case $1 in
  --check|--rebaseline)
    mode=${1#--}
    shift
    [ $# -eq 0 ] || blocked 'ratchet requires complete workspace scope' ;;
  --compare)
    jq -c -L tools 'include "coverage"; compare(.baseline; .current)' \
      >"$scratch/result" 2>"$scratch/error" || failed "invalid comparison: $(cat "$scratch/error")"
    cat "$scratch/result"
    jq -e '.blocked == false' "$scratch/result" >/dev/null || exit 2
    exit 0 ;;
  --inline-tests)
    shift
    if [ $# -eq 0 ]; then set -- packetd proto --globs '!tools/testdata'; fi
    ast-grep scan --rule tools/coverage-inline.yml --json=stream "$@" \
      </dev/null >"$scratch/found" 2>"$scratch/error"
    jq -sc --rawfile error "$scratch/error" '
      if $error != "" then {blocked: true, error: $error}
      else sort_by(.file, .range.start.line)
           | def named($rule):
               map(select(.ruleId == $rule) | "\(.file):\(.range.start.line + 1)");
             {inline: named("inline-test-module"),
              measured: named("measured-test-module"),
              items: named("test-item")}
           | {blocked: (.inline + .measured + .items | length > 0)} + . end
      | ., if .blocked then "" | halt_error(2) else empty end' "$scratch/found"
    exit ;;
esac

# -p CRATE narrows the run and the report; every argument goes to
# nextest as given (-E filter, --run-ignored all).
packages=
n=$#
while [ "$n" -gt 0 ]; do
  arg=$1
  shift
  n=$((n - 1))
  case $arg in
    -p|--package)
      [ "$n" -gt 0 ] || blocked "$arg needs a crate"
      packages="$packages $1"
      set -- "$@" "$arg" "$1"
      shift
      n=$((n - 1)) ;;
    *) set -- "$@" "$arg" ;;
  esac
done
if [ -n "$packages" ]; then
  scope=filtered
else
  scope=workspace
  set -- --workspace "$@"
fi

unset OTEL_EXPORTER_OTLP_ENDPOINT OTEL_SERVICE_NAME
# The property tests draw the same cases on every run, as in
# tools/test.sh, so that a run measures the code, not the draw.
export PROPTEST_RNG_SEED="${PROPTEST_RNG_SEED:-0}"

metadata=$(cargo metadata --no-deps --format-version 1) || failed 'cargo metadata failed'
if [ "$scope" = workspace ]; then
  packages=$(printf '%s' "$metadata" | jq -r '.packages[].name')
fi

# The source inventory: every file under a member's src/ (and its
# build script) with a function a run must measure.
printf '[]\n' >"$scratch/sources.json"
if [ "$scope" = workspace ]; then
  printf '%s' "$metadata" | jq -r --arg root "$PWD/" \
    '.packages[].manifest_path | ltrimstr($root) | sub("Cargo.toml$"; "")
     | (. + "src"), (. + "build.rs")' >"$scratch/roots"
  set -f
  roots=
  for root in $(cat "$scratch/roots"); do
    [ -e "$root" ] && roots="$roots $root"
  done
  # shellcheck disable=SC2086
  ast-grep scan --rule tools/coverage-sources.yml --json=stream $roots \
    </dev/null >"$scratch/inventory" 2>"$scratch/error" &&
  jq -sc -L tools 'include "coverage"; sources(.)' "$scratch/inventory" \
    >"$scratch/sources.json" 2>>"$scratch/error" ||
    failed "cannot take the source inventory: $(cat "$scratch/error")"
  set +f
fi

coverage_target=$PWD/target/llvm-cov-target
status=0
(
  export CARGO_TARGET_DIR="$coverage_target" &&
  coverage_env=$(cargo llvm-cov show-env --export-prefix) &&
  eval "$coverage_env" &&
  cargo llvm-cov clean --workspace &&
  cargo nextest run "$@"
) >"$scratch/log" 2>&1 || status=$?

if [ "$status" -eq 0 ]; then
  # Helpers the tests built in release are objects of their own.
  # shellcheck disable=SC2086
  (
    export CARGO_TARGET_DIR="$coverage_target" &&
    coverage_env=$(cargo llvm-cov show-env --export-prefix) &&
    eval "$coverage_env" &&
    LLVM_COV_FLAGS= &&
    if [ -d "$coverage_target/release" ]; then
      LLVM_COV_FLAGS=$(find "$coverage_target/release" -maxdepth 1 -type f -perm -u+x \
        -printf '-object=%p ')
    fi &&
    export LLVM_COV_FLAGS &&
    cargo llvm-cov report --include-build-script --json --summary-only \
      --output-path "$scratch/raw.json" $(printf -- '-p %s ' $packages)
  ) >>"$scratch/log" 2>&1 || failed "cargo llvm-cov report failed: $(tail -n 30 "$scratch/log")"
fi
# No report at all: the build or a test failed before one was written.
[ -s "$scratch/raw.json" ] || echo '{}' >"$scratch/raw.json"

jq -c -L tools --arg root "$PWD/" --argjson status "$status" --rawfile log "$scratch/log" \
  --slurpfile sources "$scratch/sources.json" --arg scope "$scope" \
  'include "coverage"; report($root; $status; $log; $sources[0]) + {scope: $scope}' \
  "$scratch/raw.json" >"$scratch/report.json" 2>"$scratch/error" ||
  failed "invalid coverage report: $(cat "$scratch/error")"

baseline=tools/coverage-baseline.json
case $mode in
  report)
    cat "$scratch/report.json"
    jq -e '.blocked | not' "$scratch/report.json" >/dev/null || exit 2 ;;
  rebaseline)
    if jq -e '.blocked or .unmeasured != []' "$scratch/report.json" >/dev/null; then
      cat "$scratch/report.json"
      exit 2
    fi
    jq -r -L tools 'include "coverage"; snapshot(.) | baseline_text' "$scratch/report.json" \
      >"$scratch/baseline" || failed 'cannot write the baseline'
    mv -f "$scratch/baseline" "$baseline" || failed 'cannot replace the baseline'
    jq -c '{rebaselined: true, lines: .lines, files: (.files | length)}' "$baseline" ;;
  check)
    if jq -e '.blocked' "$scratch/report.json" >/dev/null; then
      cat "$scratch/report.json"
      exit 2
    fi
    [ -f "$baseline" ] || blocked 'coverage baseline is missing; initialize it with --rebaseline'
    jq -c -L tools --slurpfile base "$baseline" '
      include "coverage"; {scope, totals, excluded} + check($base[0])
      | ., if .blocked then "" | halt_error(2) else empty end' "$scratch/report.json" ;;
esac
