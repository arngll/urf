#!/bin/sh
set -eu
cd "$(jj root 2>/dev/null || git rev-parse --show-toplevel)" || exit 1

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

# decode.txt lists modem-test-snr's frames as hex dumps: a "-- ... byte
# count: N" line, then lines of 16 ASCII columns, " | ", and N hex bytes in
# three-column fields.  Print each frame as one lowercase hex string.
snr_frames() {
    iconv -f UTF-16 -t UTF-8 "$1" | tr -d '\r' | awk '
        /^-- .* byte count: *[0-9]+$/ { count = $NF; hex = ""; next }
        count > 0 && substr($0, 17, 3) == " | " {
            for (i = 20; count > 0 && i + 1 <= length($0); i += 3) {
                byte = substr($0, i, 2)
                gsub(/ /, "0", byte)
                hex = hex tolower(byte)
                count--
            }
            if (count == 0) print hex
        }'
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
[ -f tools/decode-allowed.json ] || blocked 'missing tools/decode-allowed.json'
snr=${MODEM_TEST_SNR:-/home/cross/reference/ninocarrillo/modem-test-snr}
[ -f "$snr/decode.txt" ] || blocked "missing $snr/decode.txt"
. tools/helper-target.sh
if ! cargo build --release -q -p testutil --bin decode --message-format=json-render-diagnostics \
    > "$decode_tmp/build.json" 2> "$decode_tmp/build.log"; then
    blocked "decoder build failed: $(cat "$decode_tmp/build.log")"
fi
decoder=$(jq -r 'select(.reason == "compiler-artifact" and .target.name == "decode") | .executable' \
    "$decode_tmp/build.json")
[ -n "$decoder" ] || blocked 'decoder build reported no executable'
# decode_track TRACK FILE [MODEM]: decode FILE with the six AFSK paths,
# or with the PSK modem MODEM.
decode_track() {
    if [ -n "${3:-}" ]; then
        "$decoder" "$2" --modem "$3" > "$decode_tmp/frames.json" || blocked "decode failed: $2"
    elif [ "$mode" = --phase-correction ]; then
        "$decoder" "$2" --phase-correction "$phase" > "$decode_tmp/frames.json" || blocked "decode failed: $2"
    else
        "$decoder" "$2" > "$decode_tmp/frames.json" || blocked "decode failed: $2"
    fi
    digest=$(sha256sum "$2" | cut -d ' ' -f 1)
    jq -cn --arg track "$1" --arg sha256 "$digest" --slurpfile frames "$decode_tmp/frames.json" \
        '{($track): {sha256:$sha256, frames:$frames[0]}}' >> "$decode_tmp/tracks.jsonl"
}
phase=${2:-}
for track in 01 02 03 04 05 06 07; do
    file="timberwolf/testdata/audio/wa8lmf${track}.wav"
    [ -f "$file" ] || blocked "missing $file"
    decode_track "wa8lmf$track" "$file"
done
snr_frames "$snr/decode.txt" | jq -Rsc 'split("\n") | map(select(length > 0))' > "$decode_tmp/snr-frames.json"
jq -e 'length > 0' "$decode_tmp/snr-frames.json" > /dev/null || blocked "no frames in $snr/decode.txt"
# The modem-test-snr sets, as directory:modem.  The AFSK set names no
# modem.
for set in afsk-1200-ax25: bpsk-1200-IL2Pc:bpsk1200 qpsk-3600-IL2Pc:qpsk3600; do
    directory=${set%%:*}
    for file in "$snr/$directory"/*.wav; do
        [ -f "$file" ] || blocked "missing $snr/$directory audio"
        track=$(basename "$file" .wav)
        decode_track "$track" "$file" "${set#*:}"
        jq -cn --arg track "$track" --arg sha256 "$digest" --slurpfile frames "$decode_tmp/snr-frames.json" \
            '{($track): {sha256:$sha256, frames:$frames[0], exact:true}}' >> "$decode_tmp/snr-reference.jsonl"
    done
done
jq -s 'add' "$decode_tmp/tracks.jsonl" > "$decode_tmp/current.json"
if [ -f tools/decode-baseline.json ]; then
    cp -f tools/decode-baseline.json "$decode_tmp/baseline.json"
elif [ "$mode" = --rebaseline ]; then
    echo '{}' > "$decode_tmp/baseline.json"
else
    blocked 'missing tools/decode-baseline.json; initialize explicitly with --rebaseline'
fi
if [ "$mode" = --rebaseline ]; then
    jq --slurpfile current "$decode_tmp/current.json" \
        '($current[0] | with_entries(.value = {sha256:.value.sha256, counts:(.value.frames | map_values(0))})) * .' \
        "$decode_tmp/baseline.json" > "$decode_tmp/extended.json"
    mv "$decode_tmp/extended.json" "$decode_tmp/baseline.json"
fi
jq -s 'add' tools/decode-reference.json "$decode_tmp/snr-reference.jsonl" > "$decode_tmp/reference.json"
jq -n --slurpfile baseline "$decode_tmp/baseline.json" --slurpfile current "$decode_tmp/current.json" \
    --slurpfile reference "$decode_tmp/reference.json" --slurpfile allowed tools/decode-allowed.json \
    '{baseline:$baseline[0],current:$current[0],reference:$reference[0],allowed:$allowed[0]}' > "$decode_tmp/input.json"
compare < "$decode_tmp/input.json"
if [ "$mode" = --rebaseline ]; then
    jq --slurpfile report "$decode_tmp/report.json" \
        'map_values({sha256}) | with_entries(.value.counts = $report[0].counts[.key])' \
        "$decode_tmp/current.json" > tools/decode-baseline.json
fi
