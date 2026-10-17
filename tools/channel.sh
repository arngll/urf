#!/bin/sh
set -eu
cd "$(jj root 2>/dev/null || git rev-parse --show-toplevel)" || exit 1

blocked() {
    jq -cn --arg error "$1" '{blocked:true,violations:[$error]}'
    exit 2
}

seeds=$(seq 1 20)
baseline=tools/channel-baseline.json
allowed=tools/channel-allowed.json
every_phase=
recordings=
if [ "${1:-}" = --every-phase ]; then
    shift
    baseline=tools/channel-every-phase-baseline.json
    allowed=tools/channel-every-phase-allowed.json
    every_phase=--every-phase
    recordings=target/channel-every-phase
fi

channel_tmp=$(mktemp -d)
trap 'rm -rf "$channel_tmp"' EXIT HUP INT TERM

compare() {
    if ! jq -L tools -cs -f tools/channel.jq > "$channel_tmp/report.json"; then
        blocked 'invalid channel JSON'
    fi
    cat "$channel_tmp/report.json"
}

passed() {
    jq -e '.blocked == false' "$channel_tmp/report.json" >/dev/null
}

each_seed() {
    printf '%s\n' $seeds | xargs -n 1 -P "$jobs" sh -c "$1" sh || blocked "$2"
}

mode=${1:-check}
case "$mode" in
    --compare) [ "$#" -eq 1 ] || blocked 'unexpected arguments'; compare; passed || exit 2; exit 0 ;;
    --matrix|--measure-clean|--measure) [ "$#" -eq 1 ] || blocked 'unexpected arguments' ;;
    check|--rebaseline) [ "$#" -le 1 ] || blocked 'unexpected arguments' ;;
    *) blocked 'usage: channel.sh [--every-phase] [--compare | --rebaseline]' ;;
esac
jobs=${CHANNEL_JOBS:-8}
case "$jobs" in *[!0-9]*) blocked 'CHANNEL_JOBS must be a positive count' ;; esac
[ "$jobs" -gt 0 ] || blocked 'CHANNEL_JOBS must be a positive count'
. tools/helper-target.sh
if ! cargo build --release -q -p testutil --bin channel --message-format=json-render-diagnostics \
    > "$channel_tmp/build.json" 2> "$channel_tmp/build.log"; then
    blocked "channel build failed: $(cat "$channel_tmp/build.log")"
fi
channel=$(jq -r 'select(.reason == "compiler-artifact" and .target.name == "channel") | .executable' \
    "$channel_tmp/build.json")
[ -n "$channel" ] || blocked 'channel build reported no executable'
if [ "$mode" = --matrix ] || [ "$mode" = --measure-clean ] || [ "$mode" = --measure ]; then
    "$channel" $every_phase "$mode" || blocked 'channel measurement failed'
    exit 0
fi
export channel channel_tmp recordings
if [ -n "$every_phase" ]; then
    rm -rf "$recordings"
    each_seed '"$channel" --every-phase --seed "$1" --record "$recordings/$1" > /dev/null' \
        'channel recording failed'
    each_seed '"$channel" --every-phase --seed "$1" --replay "$recordings/$1" > "$channel_tmp/$1.json"' \
        'channel measurement failed'
else
    each_seed '"$channel" --seed "$1" > "$channel_tmp/$1.json"' 'channel measurement failed'
fi
for seed in $seeds; do cat "$channel_tmp/$seed.json"; done | jq -s '. as $reports |
    {seeds:map(.seed),cases:(.[0].cases | with_entries(.key as $case |
        .value |= {parameters,sent,decoded:[$reports[].cases[$case].decoded]}))}' \
    > "$channel_tmp/current.json"
if [ -f "$baseline" ]; then
    cp -f "$baseline" "$channel_tmp/baseline.json"
elif [ "$mode" = --rebaseline ]; then
    jq -L tools 'include "channel-defs"; {seeds,cases:(.cases | map_values({parameters,sent,minimum:0,sigma:0,wrong:wrong}))}' \
        "$channel_tmp/current.json" > "$channel_tmp/baseline.json"
else
    blocked "missing $baseline; initialize explicitly with --rebaseline"
fi
[ -f "$allowed" ] || blocked "missing $allowed"
jq -n --slurpfile baseline "$channel_tmp/baseline.json" --slurpfile current "$channel_tmp/current.json" \
    --slurpfile allowed "$allowed" \
    '{baseline:$baseline[0],current:$current[0],allowed:$allowed[0]}' > "$channel_tmp/input.json"
compare < "$channel_tmp/input.json"
if [ "$mode" = --rebaseline ]; then
    jq -L tools --slurpfile report "$channel_tmp/report.json" --slurpfile old "$channel_tmp/baseline.json" \
        'include "channel-defs"; {seeds,cases:(.cases | with_entries(.key as $case |
        .value |= {parameters,sent,
            minimum:kept_minimum($old[0].cases[$case]; $report[0].counts[$case]),
            sigma:$report[0].sigma[$case],wrong:$report[0].wrong[$case]}))}' \
        "$channel_tmp/current.json" > "$baseline"
elif ! passed; then
    exit 2
fi
