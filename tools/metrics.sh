#!/bin/sh
# metrics.sh — the check on function size and complexity.
#
#   tools/metrics.sh [-p CRATE]...                    compare with the baseline
#   tools/metrics.sh [-p CRATE]... --rebaseline [--force]
#   tools/metrics.sh [-p CRATE]... --snapshot         print the measurements
#   tools/metrics.sh --snapshot DIR                   ... of every .rs under DIR
#
# rust-stats-generator measures every function of the workspace's
# member crates (or of the crates given with -p), except integration
# tests under tests/ and fuzz targets under fuzz/.  For a function in
# tools/metrics-baseline.json, neither the cyclomatic nor the cognitive
# complexity may rise, though its length may.  A function that is not in
# the baseline may not exceed a cyclomatic complexity of 10, a cognitive
# complexity of 15 and 60 lines.  No crate's count of exact-clone pairs
# may rise.  The same rules apply to test code, which is counted
# separately from the code that ships: test module files, tests.rs,
# `#![cfg(test)]` files, and items under #[cfg(test)], #[cfg(kani)] or
# #[test].  The comparison is tools/metrics.jq; tools/metrics-test.sh
# specifies both.
#
# ast-grep, with the rules of tools/metrics-scopes.yml, finds the test
# code and the scopes that each function's key is made from.  The
# analyzer silently leaves a file it cannot parse out of its report, so
# the run blocks unless every file measured is in the report.
#
# --rebaseline records the current tree, for the crates measured, when
# the comparison passes: improvements, removed functions, and new
# ones within their limits.  --force records it whatever the comparison
# says, as when the baseline was taken under a layout or analyzer that
# no longer exists.  With -p it leaves the clone counts as they were,
# since only a run of every crate sees the clones between crates.  A
# baseline change belongs in a commit of its own.
#
# JSON on stdout.  Exit 0 clean, 2 blocked, 1 the tool failed.
cd "$(jj root 2>/dev/null || git rev-parse --show-toplevel)" || exit 1

fail() {
  jq -nc --arg error "$1" '{blocked: true, error: $error}'
  exit 1
}
block() {
  jq -nc --arg error "$1" '{blocked: true, error: $error}'
  exit 2
}
usage='usage: tools/metrics.sh [-p CRATE]... [--rebaseline [--force] | --snapshot [DIR]]'

mode=check force=false dir= crates=
while [ $# -gt 0 ]; do
  case $1 in
    -p) [ $# -ge 2 ] || block "$usage"
        crates="$crates$2
"
        shift 2 ;;
    -p*) crates="$crates${1#-p}
"
        shift ;;
    --rebaseline) mode=rebaseline; shift ;;
    --force) force=true; shift ;;
    --snapshot)
      mode=snapshot; shift
      case ${1-} in ''|-*) ;; *) dir=$1; shift ;; esac ;;
    *) block "$usage" ;;
  esac
done
[ "$force" = false ] || [ "$mode" = rebaseline ] || block "$usage"
[ -z "$dir" ] || [ -z "$crates" ] || block "$usage"

tools=$PWD/tools
baseline=tools/metrics-baseline.json
scratch=$(mktemp -d) || fail 'cannot create a scratch directory'
trap 'rm -rf "$scratch"' EXIT HUP INT TERM

analyzer=$(rust-stats-generator --version 2>"$scratch/error") ||
  fail "cannot run rust-stats-generator: $(cat "$scratch/error")"

# The crates measured, as [{name, dir}], and all the members, which are
# needed to find the crate of a file: the member with the innermost
# directory that contains it.
if [ -n "$dir" ]; then
  [ -d "$dir" ] || block "no directory $dir"
  root=$dir
  echo '[{"name": ".", "dir": ""}]' >"$scratch/members.json"
  printf '.\n' >"$scratch/selected"
else
  root=.
  cargo metadata --no-deps --offline --format-version 1 >"$scratch/metadata.json" \
    2>"$scratch/error" || fail "cannot read the workspace: $(cat "$scratch/error")"
  jq -c '.workspace_root as $root
    | .workspace_members as $members
    | [.packages[] | select(.id as $id | $members | index($id) != null)
       | {name, dir: (.manifest_path | ltrimstr($root) | ltrimstr("/")
                      | sub("/?Cargo\\.toml$"; ""))}]' \
    "$scratch/metadata.json" >"$scratch/members.json" 2>"$scratch/error" ||
    fail "cannot read the workspace: $(cat "$scratch/error")"
  if [ -n "$crates" ]; then
    printf '%s' "$crates" >"$scratch/selected"
  else
    jq -r '.[].name' "$scratch/members.json" >"$scratch/selected"
  fi
  unknown=$(jq -r --rawfile selected "$scratch/selected" '
    [.[].name] as $names
    | $selected | split("\n") | map(select(length > 0 and (. as $n | $names | index($n) == null)))
    | join(" ")' "$scratch/members.json") || fail 'cannot read the workspace members'
  [ -z "$unknown" ] || block "no workspace crate $unknown"
fi
jq -c --rawfile selected "$scratch/selected" '
  ($selected | split("\n") | map(select(length > 0))) as $names
  | map(select(.name as $n | $names | index($n) != null))' \
  "$scratch/members.json" >"$scratch/crates.json" || fail 'cannot select crates'

# The files measured: each .rs file of the crates, except integration
# tests and fuzz targets.
jq -r '.[] | if .dir == "" then "." else .dir end' "$scratch/crates.json" >"$scratch/dirs" ||
  fail 'cannot list crate directories'
set --
while IFS= read -r crate_dir; do set -- "$@" "$crate_dir"; done <"$scratch/dirs"
(cd "$root" && rg --files --glob '*.rs' --glob '!tests/' --glob '!fuzz/' "$@") \
  >"$scratch/listed" 2>"$scratch/error"
[ $? -le 1 ] || fail "cannot list the sources: $(cat "$scratch/error")"
jq -R -r --slurpfile members "$scratch/members.json" --slurpfile crates "$scratch/crates.json" \
  -L tools 'include "metrics";
  sub("^\\./"; "") | select(crate_of($members[0]) as $c | $crates[0] | any(.name == $c))' \
  "$scratch/listed" >"$scratch/selected-files" 2>"$scratch/error" ||
  fail "cannot select the sources: $(cat "$scratch/error")"
sort -u "$scratch/selected-files" >"$scratch/files" || fail 'cannot sort the sources'

mkdir "$scratch/src" || fail 'cannot create the source copy'
(cd "$root" && tar -cf - -T "$scratch/files") | tar -xf - -C "$scratch/src" 2>"$scratch/error" ||
  fail "cannot copy the sources: $(cat "$scratch/error")"

rust-stats-generator analyze "$scratch/src" --skip-tests --format json \
  --output "$scratch/report.json" >/dev/null 2>"$scratch/error" ||
  fail "analysis failed: $(cat "$scratch/error")"
jq -c --rawfile files "$scratch/files" --rawfile error "$scratch/error" '
  ($files | split("\n") | map(select(length > 0))) - [.files[].path] | sort
  | {blocked: (length > 0), unmeasured: ., error: $error}' \
  "$scratch/report.json" >"$scratch/measured.json" 2>"$scratch/error" ||
  fail "invalid analyzer report: $(cat "$scratch/error")"
if jq -e .blocked "$scratch/measured.json" >/dev/null; then
  cat "$scratch/measured.json"
  exit 2
fi

(cd "$scratch/src" && ast-grep scan --rule "$tools/metrics-scopes.yml" --json=compact .) \
  >"$scratch/scopes.json" 2>"$scratch/error" ||
  fail "cannot find the scopes: $(cat "$scratch/error")"
jq -c -L tools --arg analyzer "$analyzer" --slurpfile scopes "$scratch/scopes.json" \
  --slurpfile crates "$scratch/crates.json" --slurpfile members "$scratch/members.json" '
  include "metrics"; snapshot(.; $scopes[0]; $crates[0]; $members[0]; $analyzer)' \
  "$scratch/report.json" >"$scratch/now.json" 2>"$scratch/error" ||
  fail "cannot measure: $(cat "$scratch/error")"

if [ "$mode" = snapshot ]; then
  jq -c 'del(.files)' "$scratch/now.json"
  exit 0
fi

# The crates this run is limited to, which decide the baseline entries it
# compares.
if [ -n "$crates" ]; then
  jq -c --slurpfile crates "$scratch/crates.json" \
    '{crates: ., selected: [$crates[0][].name]}' "$scratch/members.json" >"$scratch/scope.json"
else
  echo null >"$scratch/scope.json"
fi

if [ -f "$baseline" ]; then
  jq -c -L tools --slurpfile base "$baseline" --slurpfile scope "$scratch/scope.json" '
    include "metrics"; compare($base[0]; .; $scope[0])' \
    "$scratch/now.json" >"$scratch/result.json" 2>"$scratch/error" ||
    block "cannot compare with $baseline: $(cat "$scratch/error")"
elif [ "$mode" = rebaseline ]; then
  echo '{"blocked": false, "initialized": true}' >"$scratch/result.json"
else
  block "no $baseline: tools/metrics.sh --rebaseline records one"
fi

if [ "$mode" = check ] || { [ "$force" = false ] && jq -e .blocked "$scratch/result.json" >/dev/null; }; then
  jq -c --arg mode "$mode" '. + {mode: $mode}' "$scratch/result.json"
  if jq -e .blocked "$scratch/result.json" >/dev/null; then exit 2; fi
  exit 0
fi

if [ -f "$baseline" ]; then cp "$baseline" "$scratch/base.json"; else echo null >"$scratch/base.json"; fi
jq -r -L tools --slurpfile base "$scratch/base.json" --slurpfile scope "$scratch/scope.json" '
  include "metrics"; rebase($base[0]; .; $scope[0]) | baseline_text' \
  "$scratch/now.json" >"$scratch/baseline.json" 2>"$scratch/error" ||
  fail "cannot rebaseline: $(cat "$scratch/error")"
jq -e . "$scratch/baseline.json" >/dev/null 2>&1 || fail 'the new baseline is not JSON'
cp "$scratch/baseline.json" "$baseline.new" && mv -f "$baseline.new" "$baseline" ||
  fail "cannot write $baseline"
jq -c --slurpfile result "$scratch/result.json" --arg forced "$force" '
  {blocked: false, mode: "rebaseline", forced: ($forced == "true"),
   was: ($result[0] | del(.blocked)),
   functions: (.functions | length), tests: (.tests | length),
   clones: ([.clones[]] | add), test_clones: ([.test_clones[]] | add)}' "$baseline"
