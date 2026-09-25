#!/bin/sh
set -eu
cd "$(dirname "$0")/.."

blocked() {
    jq -cn --arg error "$1" '{blocked:true,violations:[$error]}'
    exit 2
}

compare() {
    if ! jq -cs -f tools/decode.jq > "$decode_tmp/report.json"; then
        blocked 'invalid decode JSON'
    fi
    cat "$decode_tmp/report.json"
    jq -e '.blocked == false' "$decode_tmp/report.json" >/dev/null || exit 2
}

decode_tmp=$(mktemp -d)
trap 'rm -rf "$decode_tmp"' EXIT HUP INT TERM
mode=${1:-check}
case "$mode" in
    --compare) compare; exit 0 ;;
    check|--rebaseline) [ "$#" -le 1 ] || blocked 'unexpected arguments' ;;
    --phase-correction) [ "$#" -eq 2 ] || blocked 'expected phase correction' ;;
    *) blocked 'usage: decode.sh [--rebaseline | --phase-correction FACTOR]' ;;
esac
[ -f tools/decode-reference.json ] || blocked 'missing tools/decode-reference.json'
if ! cargo build --release -q -p testutil --bin decode --message-format=json-render-diagnostics \
    > "$decode_tmp/build.json" 2> "$decode_tmp/build.log"; then
    blocked "decoder build failed: $(cat "$decode_tmp/build.log")"
fi
decoder=$(jq -r 'select(.reason == "compiler-artifact" and .target.name == "decode") | .executable' \
    "$decode_tmp/build.json")
[ -n "$decoder" ] || blocked 'decoder build reported no executable'
for track in 01 02 03 04 05 06 07; do
    file="testdata/audio/wa8lmf${track}.wav"
    [ -f "$file" ] || blocked "missing $file"
    if [ "$mode" = --phase-correction ]; then
        "$decoder" "$file" --phase-correction "$2" > "$decode_tmp/frames.json" || blocked "decode failed: $file"
    else
        "$decoder" "$file" > "$decode_tmp/frames.json" || blocked "decode failed: $file"
    fi
    digest=$(sha256sum "$file" | cut -d ' ' -f 1)
    jq -cn --arg track "wa8lmf$track" --arg sha256 "$digest" --slurpfile frames "$decode_tmp/frames.json" \
        '{($track): {sha256:$sha256, frames:$frames[0]}}' >> "$decode_tmp/tracks.jsonl"
done
jq -s 'add' "$decode_tmp/tracks.jsonl" > "$decode_tmp/current.json"
if [ -f tools/decode-baseline.json ]; then
    cp -f tools/decode-baseline.json "$decode_tmp/baseline.json"
elif [ "$mode" = --rebaseline ]; then
    jq 'map_values({sha256,counts:(.frames | map_values(0))})' "$decode_tmp/current.json" > "$decode_tmp/baseline.json"
else
    blocked 'missing tools/decode-baseline.json; initialize explicitly with --rebaseline'
fi
jq -n --slurpfile baseline "$decode_tmp/baseline.json" --slurpfile current "$decode_tmp/current.json" \
    --slurpfile reference tools/decode-reference.json \
    '{baseline:$baseline[0],current:$current[0],reference:$reference[0]}' > "$decode_tmp/input.json"
compare < "$decode_tmp/input.json"
if [ "$mode" = --rebaseline ]; then
    jq 'map_values({sha256,counts:(.frames | map_values(unique_by(.hex) | length))})' "$decode_tmp/current.json" > tools/decode-baseline.json
fi
