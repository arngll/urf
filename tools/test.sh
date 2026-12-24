#!/bin/sh
# test.sh — build + test in one pass, through nextest, then the
# doctests (which nextest does not run); emit JSON diagnostics and
# results.
# Usage: tools/test.sh [-p CRATE]... [NEXTEST ARGS]...
# Arguments pass through to nextest (-p crate, -E filter, ...); the
# crates named with -p (or --workspace) also scope the doctests.
# Default: --workspace.
# Exit 0 = clean, exit 2 = blocked: an error, a failed test, no test
# run, nextest exiting nonzero, or a doctest failing.  nextest's status
# is under `nextest`, with the last lines of its stderr when nonzero.
# `tests.not_run` lists the binaries with #[ignore]d tests that this run
# left out, so a clean report says what it does not cover.  It does not
# list the package interop, which the default nextest profile leaves out
# (tools/interop.sh runs it).  tools/test-report.jq makes the report, and
# tools/test-test.sh specifies it.
cd "$(dirname "$0")/.." || exit 1
top=$(jj root 2>/dev/null || git rev-parse --show-toplevel 2>/dev/null) && cd "$top"

unset OTEL_EXPORTER_OTLP_ENDPOINT OTEL_SERVICE_NAME
export NEXTEST_EXPERIMENTAL_LIBTEST_JSON=1

log=$(mktemp) || exit 1
trap 'rm -f "$log"' EXIT HUP INT TERM

if [ $# -eq 0 ]; then set -- --workspace; fi

# The doctests' scope: the -p crates, or the workspace.
scope=
prev=
for arg in "$@"; do
  case $prev in -p|--package) scope="$scope -p $arg" ;; esac
  case $arg in
    -p?*) scope="$scope -p ${arg#-p}" ;;
    --package=*) scope="$scope -p ${arg#--package=}" ;;
  esac
  prev=$arg
done
scope=${scope:---workspace}

{
  cargo nextest run "$@" --cargo-message-format json \
    --message-format libtest-json-plus 2>"$log"
  printf '{"reason":"nextest","status":%d,"stderr":%s}\n' "$?" \
    "$(tail -n 30 "$log" | jq -Rs .)"
  # shellcheck disable=SC2086 # $scope is words: -p CRATE ... or --workspace
  cargo test -q --doc $scope >"$log" 2>&1
  status=$?
  # A crate with no library has no doctests; cargo says so as an error.
  skipped=false
  if [ $status -ne 0 ] && grep -q 'no library targets found' "$log"; then
    status=0 skipped=true
  fi
  printf '{"reason":"doctest","status":%d,"skipped":%s,"output":%s}\n' \
    "$status" "$skipped" "$(tail -n 30 "$log" | jq -Rs .)"
} | jq -s -L tools '
  include "test-report";
  report | ., if .blocked then "" | halt_error(2) else empty end'
