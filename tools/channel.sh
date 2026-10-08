#!/bin/sh
set -eu
cd "$(jj root 2>/dev/null || git rev-parse --show-toplevel)" || exit 1

blocked() {
    jq -cn --arg error "$1" '{blocked:true,violations:[$error]}'
    exit 2
}

seeds=$(seq 1 20)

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
. tools/helper-target.sh
if ! cargo build --release -q -p testutil --bin channel --message-format=json-render-diagnostics \
    > "$channel_tmp/build.json" 2> "$channel_tmp/build.log"; then
    blocked "channel build failed: $(cat "$channel_tmp/build.log")"
fi
channel=$(jq -r 'select(.reason == "compiler-artifact" and .target.name == "channel") | .executable' \
    "$channel_tmp/build.json")
[ -n "$channel" ] || blocked 'channel build reported no executable'
if [ "$mode" = --matrix ] || [ "$mode" = --measure-clean ] || [ "$mode" = --measure ]; then
    "$channel" "$mode" || blocked 'channel measurement failed'
    exit 0
fi
pids=
failed=
for seed in $seeds; do
    "$channel" --seed "$seed" > "$channel_tmp/$seed.json" &
    pids="$pids $!"
done
for pid in $pids; do
    wait "$pid" || failed=1
done
[ -z "$failed" ] || blocked 'channel measurement failed'
for seed in $seeds; do cat "$channel_tmp/$seed.json"; done | jq -s '. as $reports |
    {seeds:map(.seed),cases:(.[0].cases | with_entries(.key as $case |
        .value |= {parameters,sent,decoded:[$reports[].cases[$case].decoded]}))}' \
    > "$channel_tmp/current.json"
if [ -f tools/channel-baseline.json ]; then
    cp -f tools/channel-baseline.json "$channel_tmp/baseline.json"
elif [ "$mode" = --rebaseline ]; then
    jq '{seeds,cases:(.cases | map_values({parameters,sent,minimum:0,sigma:0}))}' "$channel_tmp/current.json" > "$channel_tmp/baseline.json"
else
    blocked 'missing tools/channel-baseline.json; initialize explicitly with --rebaseline'
fi
[ -f tools/channel-allowed.json ] || blocked 'missing tools/channel-allowed.json'
jq -n --slurpfile baseline "$channel_tmp/baseline.json" --slurpfile current "$channel_tmp/current.json" \
    --slurpfile allowed tools/channel-allowed.json \
    '{baseline:$baseline[0],current:$current[0],allowed:$allowed[0]}' > "$channel_tmp/input.json"
compare < "$channel_tmp/input.json"
if [ "$mode" = --rebaseline ]; then
    jq --slurpfile report "$channel_tmp/report.json" '{seeds,cases:(.cases | with_entries(.key as $case |
        .value |= {parameters,sent,minimum:$report[0].counts[$case],sigma:$report[0].sigma[$case]}))}' \
        "$channel_tmp/current.json" > tools/channel-baseline.json
fi
