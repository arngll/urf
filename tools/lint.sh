#!/bin/sh
# lint.sh — rustfmt and clippy, fixing what they can, then rustdoc
# (a broken doc link is a diagnostic like a clippy warning) and
# cargo machete (an unused dependency); report what remains as JSON.
# Lighter than verify-build.sh (no tests).  Use for lint-only iteration.
#
# Usage: tools/lint.sh [--check] [-p CRATE]...
#   -p CRATE  lint, and fix, only these crates (default: the whole
#             workspace, and every path crate it depends on).
#   --check   fix nothing: leave the tree as it is and report what
#             rustfmt would reformat, as a finding.
# A fuzz/ cargo workspace beside a linted crate (packetd/fuzz,
# timberwolf/fuzz) is formatted and linted too, and its files are named
# with that directory.
# Exit 0 = clean, exit 2 = findings, exit 1 = bad usage.
cd "$(dirname "$0")/.." || exit 1
top=$(jj root 2>/dev/null || git rev-parse --show-toplevel 2>/dev/null) && cd "$top"

usage() {
  jq -nc --arg error "$1" '{error: $error, usage: "tools/lint.sh [--check] [-p CRATE]..."}'
  exit 1
}
packages=
check=
while [ $# -gt 0 ]; do
  case $1 in
    --check) check=1; shift ;;
    -p|--package) [ $# -ge 2 ] || usage "$1 needs a crate"
                  packages="$packages -p $2"; shift 2 ;;
    -p*) packages="$packages -p ${1#-p}"; shift ;;
    --package=*) packages="$packages -p ${1#--package=}"; shift ;;
    *) usage "unknown argument: $1" ;;
  esac
done
# $scope and $fmt_scope are lists of words, and are left unquoted on
# purpose where they are used.
scope=${packages:---workspace}
fmt_scope=${packages:---all}

# cargo clippy --fix refuses a tree with no version control that it
# recognizes, and a jj workspace has a .jj directory but no .git.  jj
# snapshots the working copy, so the fix can be undone there and is
# allowed.  Anywhere else cargo decides.
vcs=
if [ -d .jj ] && [ ! -e .git ]; then vcs=--allow-no-vcs; fi

# The workspace-relative directories of the fuzz/ workspaces to lint:
# every one in the tree, or with -p those beside the named crates.
if [ -z "$packages" ]; then
  fuzz=$(find . \( -name target -o -name .git -o -name .jj \) -prune \
      -o -path '*/fuzz/Cargo.toml' -print 2>/dev/null \
    | sed -e 's|^\./||' -e 's|Cargo.toml$||' | sort)
  machete_dirs=.
else
  # Without --no-deps, so that a path crate outside the members is found.
  dirs=$(cargo metadata -q --format-version 1 2>/dev/null \
    | jq -r --arg root "$PWD/" --arg names "$packages" '
        ($names | split(" ") | map(select(length > 0 and . != "-p"))) as $want
        | .packages[] | select(.source == null)
        | select(.name as $n | $want | index($n))
        | .manifest_path | ltrimstr($root) | rtrimstr("Cargo.toml")
        | if . == "" then "." else . end')
  fuzz=$(for d in $dirs; do [ -f "${d%/}/fuzz/Cargo.toml" ] && echo "${d%/}/fuzz/"; done)
  machete_dirs=$dirs
fi

log=$(mktemp) || exit 1
out=$(mktemp) || exit 1
trap 'rm -f "$log" "$out"' EXIT HUP INT TERM

# The record of cargo's exit status for the tool $1 in workspace $2.
process() {
  jq -nc -L tools --arg tool "$1" --arg root "$2" --argjson status "$3" \
    --rawfile stderr "$log" 'include "diagnostics"; process_record'
}
# Cargo's messages for the fuzz/ workspace $1, with that directory added
# as their root.
rooted() {
  jq -c --arg root "$1" '. + {root: $root}'
}

if [ -n "$check" ]; then
  # shellcheck disable=SC2086
  unformatted=$(
    cargo fmt $fmt_scope --check --message-format short 2>&1
    for f in $fuzz; do
      cargo fmt --manifest-path "${f}Cargo.toml" --check --message-format short 2>&1
    done)
  [ -z "$unformatted" ]
  fmt_status=$?
else
  # shellcheck disable=SC2086
  cargo fmt $fmt_scope >/dev/null 2>&1
  # shellcheck disable=SC2086
  cargo clippy --fix --allow-dirty $vcs $scope --all-targets >/dev/null 2>&1
  for f in $fuzz; do
    cargo fmt --manifest-path "${f}Cargo.toml" >/dev/null 2>&1
    # shellcheck disable=SC2086
    cargo clippy --fix --allow-dirty $vcs --manifest-path "${f}Cargo.toml" \
      --all-targets >/dev/null 2>&1
  done
  unformatted=
  fmt_status=0
fi

{
  jq -nc -L tools --argjson status "$fmt_status" --arg output "$unformatted" \
    --arg root "$PWD/" 'include "diagnostics"; rustfmt_record'
  # shellcheck disable=SC2086
  cargo clippy -q $scope --all-targets --message-format=json 2>"$log"
  process cargo-clippy "" $?
  for f in $fuzz; do
    cargo clippy -q --manifest-path "${f}Cargo.toml" --all-targets \
      --message-format=json >"$out" 2>"$log"
    status=$?
    rooted "$f" <"$out"
    process cargo-clippy "$f" $status
  done
  # shellcheck disable=SC2086
  RUSTDOCFLAGS='-D warnings' cargo doc -q --no-deps $scope --message-format=json 2>"$log"
  process cargo-doc "" $?
  if [ -z "$machete_dirs" ]; then
    :  # no crate -p names was found; cargo has said so above
  elif command -v cargo-machete >/dev/null 2>&1; then
    # shellcheck disable=SC2086
    machete=$(cargo machete $machete_dirs 2>&1)
    jq -nc -L tools --argjson status "$?" --arg output "$machete" \
      'include "diagnostics"; machete_record'
  else
    jq -nc -L tools --argjson status 1 --arg output "cargo-machete is not installed" \
      'include "diagnostics"; machete_record'
  fi
} | jq -L tools -s '
  include "diagnostics";
  findings + unformatted_files + unused_dependencies | verdict'
