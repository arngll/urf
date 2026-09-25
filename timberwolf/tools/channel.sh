#!/bin/sh
set -eu
cd "$(dirname "$0")/.."

blocked() {
    jq -cn --arg error "$1" '{blocked:true,violations:[$error]}'
    exit 2
}

channel_tmp=$(mktemp -d)
trap 'rm -rf "$channel_tmp"' EXIT HUP INT TERM

compare() {
    if ! jq -cs -f tools/channel.jq > "$channel_tmp/report.json"; then
        blocked 'invalid channel JSON'
    fi
    cat "$channel_tmp/report.json"
    jq -e '.blocked == false' "$channel_tmp/report.json" >/dev/null || exit 2
}

mode=${1:-check}
case "$mode" in
    --compare) [ "$#" -eq 1 ] || blocked 'unexpected arguments'; compare; exit 0 ;;
    --matrix|--measure-clean|--measure) [ "$#" -eq 1 ] || blocked 'unexpected arguments' ;;
    check|--rebaseline) [ "$#" -le 1 ] || blocked 'unexpected arguments' ;;
    *) blocked 'usage: channel.sh [--compare | --rebaseline]' ;;
esac
if ! cargo build --release -q -p testutil --bin channel > "$channel_tmp/build.log" 2>&1; then
    blocked "channel build failed: $(cat "$channel_tmp/build.log")"
fi
if [ "$mode" = --matrix ] || [ "$mode" = --measure-clean ] || [ "$mode" = --measure ]; then
    target/release/channel "$mode" || blocked 'channel measurement failed'
    exit 0
fi
target/release/channel > "$channel_tmp/current.json" || blocked 'channel measurement failed'
if [ -f tools/channel-baseline.json ]; then
    cp -f tools/channel-baseline.json "$channel_tmp/baseline.json"
elif [ "$mode" = --rebaseline ]; then
    jq '{seed,cases:(.cases | map_values({parameters,sent,minimum:0}))}' "$channel_tmp/current.json" > "$channel_tmp/baseline.json"
else
    blocked 'missing tools/channel-baseline.json; initialize explicitly with --rebaseline'
fi
jq -n --slurpfile baseline "$channel_tmp/baseline.json" --slurpfile current "$channel_tmp/current.json" \
    '{baseline:$baseline[0],current:$current[0]}' > "$channel_tmp/input.json"
compare < "$channel_tmp/input.json"
if [ "$mode" = --rebaseline ]; then
    jq '{seed,cases:(.cases | map_values({parameters,sent,minimum:(.decoded | unique | length)}))}' \
        "$channel_tmp/current.json" > tools/channel-baseline.json
fi
