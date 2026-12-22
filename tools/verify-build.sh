#!/bin/sh
# verify-build.sh — the check for the edit/compile/test loop.  It formats
# and fixes the crates named (tools/lint.sh: rustfmt, clippy --fix,
# clippy, rustdoc, machete), tests them (tools/test.sh: nextest and the
# doctests), and runs every check's specification (tools/*-test.sh,
# seconds each, no workspace build).  tools/verify.jq makes a single JSON
# report of the results.
# Usage: tools/verify-build.sh [-p CRATE]...   (default: the workspace)
# Exit 0 = clean, exit 2 = blocking issues found, exit 1 = bad usage.
#
# To stay fast it does not run tools/check.sh, whose diagnostics clippy
# also reports, or anything long.  Coverage, mutants, fuzzing, TLA+,
# Kani, loom, the simulation, property-test depth, metrics, the modem's
# checks and the live interop tests all run once a day, in
# tools/daily.sh.
cd "$(dirname "$0")/.." || exit 1
top=$(jj root 2>/dev/null || git rev-parse --show-toplevel 2>/dev/null) && cd "$top"

unset OTEL_EXPORTER_OTLP_ENDPOINT OTEL_SERVICE_NAME

usage() {
  jq -nc --arg error "$1" '{error: $error, usage: "tools/verify-build.sh [-p CRATE]..."}'
  exit 1
}
packages=
while [ $# -gt 0 ]; do
  case $1 in
    -p|--package) [ $# -ge 2 ] || usage "$1 needs a crate"
                  packages="$packages -p $2"; shift 2 ;;
    -p*) packages="$packages -p ${1#-p}"; shift ;;
    --package=*) packages="$packages -p ${1#--package=}"; shift ;;
    *) usage "unknown argument: $1" ;;
  esac
done

log=$(mktemp) || exit 1
trap 'rm -f "$log"' EXIT HUP INT TERM

# Runs the rest of the arguments as a command, and prints the record of
# the check named $1.
record() {
  reason=$1
  shift
  "$@" >"$log" 2>/dev/null
  jq -nc --arg reason "$reason" --argjson status "$?" --rawfile output "$log" \
    '{reason: $reason, status: $status,
      report: ($output | fromjson? // {error: $output})}'
}

# Runs every check's specification, and prints one report of them:
# {specs: [{name, status, report}], failed: [name], blocked}.
specs() {
  for t in tools/*-test.sh; do
    [ -e "$t" ] || continue
    out=$("$t" 2>/dev/null)
    jq -nc --arg name "$(basename "$t" .sh)" --argjson status "$?" --arg out "$out" \
      '{name: $name, status: $status, report: ($out | fromjson? // {error: $out})}'
  done | jq -s -c '
    {specs: map(if .status == 0 then {name, status} else . end),
     failed: [.[] | select(.status != 0) | .name]}
    | .blocked = (.failed | length > 0)
    | ., if .blocked then "" | halt_error(2) else empty end'
}

{
  # shellcheck disable=SC2086 # $packages is words: -p CRATE ...
  record lint tools/lint.sh $packages
  # shellcheck disable=SC2086
  record tests tools/test.sh ${packages:---workspace}
  record specs specs
} | jq -s -L tools -f tools/verify.jq
