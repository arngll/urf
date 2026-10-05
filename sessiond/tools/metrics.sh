#!/bin/sh
set -eu
cd "$(dirname "$0")/.."

fail() {
    jq -n --arg error "$1" '{blocked:true, error:$error}'
    exit 2
}

case "${1-}" in
    '') mode=check ;;
    --rebaseline) mode=rebaseline ;;
    *) fail 'usage: tools/metrics.sh [--rebaseline]' ;;
esac
[ "$#" -le 1 ] || fail 'usage: tools/metrics.sh [--rebaseline]'

metrics_tmp=$(mktemp -d) || fail 'cannot create analysis directory'
baseline_tmp=
trap 'rm -rf "$metrics_tmp"; if [ -n "$baseline_tmp" ]; then rm -f "$baseline_tmp"; fi' EXIT HUP INT TERM
analyzer=rust-stats-generator
if ! version=$("$analyzer" --version 2>"$metrics_tmp/error"); then
    fail "cannot run rust-stats-generator: $(cat "$metrics_tmp/error")"
fi
metrics_project=$PWD

mkdir -p "$metrics_tmp/sources" || fail 'cannot create source directory'
if ! rg --files --no-ignore src noded ttylinkd -g '*.rs' -g '!**/target/**' >"$metrics_tmp/files"; then
    fail 'cannot enumerate Rust sources'
fi
while IFS= read -r file; do
    mkdir -p "$metrics_tmp/sources/$(dirname "$file")" || fail "cannot create directory for $file"
    cp -f "$file" "$metrics_tmp/sources/$file" || fail "cannot copy $file"
done <"$metrics_tmp/files"

if ! "$analyzer" analyze "$metrics_tmp/sources" --skip-tests --format json \
    --output "$metrics_tmp/report.json" >"$metrics_tmp/stdout" 2>"$metrics_tmp/error"; then
    fail "analysis failed: $(cat "$metrics_tmp/error")"
fi
if ! jq -s --rawfile sources "$metrics_tmp/files" --rawfile error "$metrics_tmp/error" '
    if length != 1 or (.[0].files | type) != "array" then error("expected source file inventory")
    else .[0] |
      ($sources | split("\n") | map(select(length > 0 and
        (test("(^|/)tests/") | not)))) as $expected |
      ($expected - [.files[].path] | sort) as $unmeasured |
      {blocked:($unmeasured | length > 0), unmeasured:$unmeasured, error:$error}
    end' "$metrics_tmp/report.json" >"$metrics_tmp/completeness.json" 2>"$metrics_tmp/completeness-error"; then
    fail "invalid source inventory: $(cat "$metrics_tmp/completeness-error")"
fi
if jq -e '.blocked' "$metrics_tmp/completeness.json" >/dev/null; then
    cat "$metrics_tmp/completeness.json"
    exit 2
fi
if ! (cd "$metrics_tmp/sources" && ast-grep scan --rule "$metrics_project/tools/metrics-scopes.yml" \
    --json=compact .) >"$metrics_tmp/scopes.json" 2>"$metrics_tmp/error"; then
    fail "cannot identify functions: $(cat "$metrics_tmp/error")"
fi
if ! (cd "$metrics_tmp/sources" && ast-grep scan --rule "$metrics_project/tools/metrics-test-modules.yml" \
    --json=compact .) >"$metrics_tmp/test-modules.json" 2>"$metrics_tmp/error"; then
    fail "cannot identify test modules: $(cat "$metrics_tmp/error")"
fi
if ! jq -r '[.[].file] | unique[]' "$metrics_tmp/test-modules.json" \
    >"$metrics_tmp/test-files" 2>"$metrics_tmp/error"; then
    fail "invalid test module report: $(cat "$metrics_tmp/error")"
fi
: >"$metrics_tmp/blank-lines"
while IFS= read -r file; do
    (cd "$metrics_tmp/sources" && rg -n -H --no-heading '^\s*(//.*)?$' "$file") \
        >>"$metrics_tmp/blank-lines" 2>"$metrics_tmp/error" ||
        [ $? -eq 1 ] || fail "cannot find blank lines in $file: $(cat "$metrics_tmp/error")"
done <"$metrics_tmp/test-files"
: >"$metrics_tmp/closing-lines"
while IFS= read -r file; do
    (cd "$metrics_tmp/sources" && rg -v '^\s*(//.*)?$' "$file" |
        rg -n --no-heading '^\s*[\])}]+[;,]?\s*$') >"$metrics_tmp/closing" 2>"$metrics_tmp/error" ||
        [ $? -eq 1 ] || fail "cannot find closing lines in $file: $(cat "$metrics_tmp/error")"
    awk -v file="$file" '{print file ":" $0}' "$metrics_tmp/closing" >>"$metrics_tmp/closing-lines"
done <"$metrics_tmp/files"
if ! jq -s -S -L tools --arg analyzer "$version" \
    --slurpfile scopes "$metrics_tmp/scopes.json" \
    --slurpfile modules "$metrics_tmp/test-modules.json" \
    --rawfile blank "$metrics_tmp/blank-lines" \
    --rawfile closing "$metrics_tmp/closing-lines" \
    'include "metrics"; if length != 1 then error("expected one report") else .[0] | snapshot($analyzer; $scopes[0]; test_modules($modules[0]; $blank); closing_lines($closing)) end' \
    "$metrics_tmp/report.json" >"$metrics_tmp/current.json" 2>"$metrics_tmp/error"; then
    fail "invalid analysis: $(cat "$metrics_tmp/error")"
fi

baseline=tools/metrics-baseline.json
if [ -f "$baseline" ]; then
    if ! jq -n -L tools --slurpfile baseline "$baseline" --slurpfile current "$metrics_tmp/current.json" \
        'include "metrics"; if ($baseline | length) != 1 or ($current | length) != 1
         then error("expected one snapshot") else compare($baseline[0]; $current[0]) end' \
        >"$metrics_tmp/result.json" 2>"$metrics_tmp/error"; then
        fail "cannot compare metrics: $(cat "$metrics_tmp/error")"
    fi
elif [ "$mode" = rebaseline ]; then
    printf '%s\n' '{"blocked":false,"initialized":true}' >"$metrics_tmp/result.json"
else
    fail 'metrics baseline is missing; use tools/metrics.sh --rebaseline to initialize it'
fi

if jq -e '.blocked' "$metrics_tmp/result.json" >/dev/null; then
    cat "$metrics_tmp/result.json"
    exit 2
fi
if [ "$mode" = rebaseline ]; then
    baseline_tmp=$(mktemp tools/metrics-baseline.json.XXXXXX) || fail 'cannot create baseline file'
    cp -f "$metrics_tmp/current.json" "$baseline_tmp" || fail 'cannot write baseline'
    mv -f "$baseline_tmp" "$baseline" || fail 'cannot replace baseline'
fi
jq --arg mode "$mode" '. + {mode:$mode}' "$metrics_tmp/result.json"
