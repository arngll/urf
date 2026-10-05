#!/bin/sh
set -eu
cd "$(dirname "$0")/.."

fail() {
    jq -cn --arg error "$1" '{blocked:true,error:$error}'
    exit 2
}

mode=report
case "${1-}" in
    --check|--rebaseline|--compare) mode=${1#--}; shift ;;
esac
if [ "$mode" != report ] && [ "$#" -ne 0 ]; then
    fail 'ratchet requires complete workspace scope'
fi

coverage_tmp=$(mktemp -d) || fail 'cannot create coverage directory'
baseline_tmp=
trap 'rm -rf "$coverage_tmp"; if [ -n "$baseline_tmp" ]; then rm -f "$baseline_tmp"; fi' EXIT HUP INT TERM

if [ "$mode" = compare ]; then
    if ! jq -cs -L tools 'include "coverage";
        if length != 1 then error("expected one comparison")
        else compare(.[0].baseline; .[0].current) end' >"$coverage_tmp/result.json"; then
        fail 'invalid coverage comparison JSON'
    fi
    cat "$coverage_tmp/result.json"
    jq -e '.blocked == false' "$coverage_tmp/result.json" >/dev/null || exit 2
    exit 0
fi

scope=workspace-cpu
if [ "$#" -eq 0 ]; then
    set -- --workspace
else
    scope=filtered
fi
unset OTEL_EXPORTER_OTLP_ENDPOINT OTEL_SERVICE_NAME
coverage_target=$PWD/target/llvm-cov-target
status=0
(
    export CARGO_TARGET_DIR="$coverage_target" &&
    coverage_env=$(cargo llvm-cov show-env --export-prefix) &&
    eval "$coverage_env" &&
    cargo llvm-cov clean --workspace &&
    cargo nextest run "$@" &&
    if [ "$scope" = workspace-cpu ]; then
        set -- $(cargo metadata --no-deps --format-version 1 | jq -r '.packages[] | "-p", .name')
    fi &&
    LLVM_COV_FLAGS= &&
    if [ -d "$coverage_target/release" ]; then
        LLVM_COV_FLAGS=$(find "$coverage_target/release" -maxdepth 1 -type f -perm -u+x \
            -printf '-object=%p ')
    fi &&
    export LLVM_COV_FLAGS &&
    cargo llvm-cov report --include-build-script --json --summary-only \
        --output-path "$coverage_tmp/raw.json" "$@"
) >"$coverage_tmp/log" 2>&1 || status=$?
if [ "$status" -ne 0 ] || [ ! -s "$coverage_tmp/raw.json" ]; then
    fail "coverage collection failed (status $status): $(tail -n 30 "$coverage_tmp/log")"
fi

printf '%s\n' '[]' >"$coverage_tmp/sources.json"
if [ "$scope" = workspace-cpu ]; then
    if ! tools/metrics.sh --measure >"$coverage_tmp/metrics.json"; then
        fail "cannot enumerate executable sources: $(cat "$coverage_tmp/metrics.json")"
    fi
    if ! jq '[.functions[].file | select(
        (startswith("gpu/") or test("(^|/)(benches|tests)/|(^|/)tests\\.rs$")) | not)] | unique' \
        "$coverage_tmp/metrics.json" >"$coverage_tmp/sources.json"; then
        fail 'invalid executable source inventory'
    fi
fi
if ! jq -cs -L tools --arg root "$PWD/" --arg scope "$scope" \
    --slurpfile sources "$coverage_tmp/sources.json" \
    'include "coverage"; if length != 1 then error("expected one LLVM report")
     else .[0] | report($root; $scope; $sources[0]) end' \
    "$coverage_tmp/raw.json" >"$coverage_tmp/report.json" 2>"$coverage_tmp/error"; then
    fail "invalid coverage report: $(cat "$coverage_tmp/error")"
fi
if [ "$mode" = report ]; then
    cat "$coverage_tmp/report.json"
    exit 0
fi

jq -S '.snapshot' "$coverage_tmp/report.json" >"$coverage_tmp/current.json"
baseline=tools/coverage-baseline.json
if [ -f "$baseline" ]; then
    if ! jq -n -L tools --slurpfile baseline "$baseline" --slurpfile current "$coverage_tmp/current.json" \
        'include "coverage"; if ($baseline|length) != 1 then error("expected one baseline")
         else compare($baseline[0]; $current[0]) end' \
        >"$coverage_tmp/result.json" 2>"$coverage_tmp/error"; then
        fail "invalid coverage baseline: $(cat "$coverage_tmp/error")"
    fi
elif [ "$mode" = rebaseline ]; then
    printf '%s\n' '{"blocked":false,"initialized":true,"violations":[]}' >"$coverage_tmp/result.json"
else
    fail 'coverage baseline is missing; initialize explicitly with --rebaseline'
fi
if jq -e '.blocked == false' "$coverage_tmp/result.json" >/dev/null; then
    if [ "$mode" = rebaseline ]; then
        baseline_tmp=$(mktemp tools/coverage-baseline.json.XXXXXX) || fail 'cannot create baseline file'
        cp -f "$coverage_tmp/current.json" "$baseline_tmp" || fail 'cannot write coverage baseline'
        mv -f "$baseline_tmp" "$baseline" || fail 'cannot replace coverage baseline'
    fi
fi
jq -c --arg mode "$mode" --slurpfile result "$coverage_tmp/result.json" \
    '. + {mode:$mode,blocked:$result[0].blocked,comparison:$result[0]}' "$coverage_tmp/report.json"
jq -e '.blocked == false' "$coverage_tmp/result.json" >/dev/null || exit 2
