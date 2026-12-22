#!/bin/sh
# check.sh — quick compile check; emit JSON diagnostics only.
# Usage: tools/check.sh [-p CRATE]...   (default: the whole workspace)
# Exit 0 = clean, exit 2 = errors/warnings, or cargo failed without
# reporting one (as when -p names a crate that is not in the workspace),
# exit 1 = bad usage.
cd "$(dirname "$0")/.." || exit 1
top=$(jj root 2>/dev/null || git rev-parse --show-toplevel 2>/dev/null) && cd "$top"

usage() {
  jq -nc --arg error "$1" '{error: $error, usage: "tools/check.sh [-p CRATE]..."}'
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
scope=${packages:---workspace}

log=$(mktemp) || exit 1
trap 'rm -f "$log"' EXIT HUP INT TERM

{
  # shellcheck disable=SC2086 # $scope is words: -p CRATE ... or --workspace
  cargo check -q $scope --all-targets --message-format=json 2>"$log"
  jq -nc -L tools --arg tool cargo-check --argjson status "$?" \
    --rawfile stderr "$log" --arg root "" 'include "diagnostics"; process_record'
} | jq -L tools -s 'include "diagnostics"; findings | verdict'
