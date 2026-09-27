#!/bin/sh
# coverage-test.sh — specification for the helper binaries the gates
# build: a test runs the helper tools/channel.sh just built,
# tools/decode.sh runs the decoder it just built, coverage reports the
# helper's source and every workspace package, and an instrumented
# helper and its profiles stay under the coverage target, under
# tools/coverage.sh and under a direct `cargo llvm-cov nextest` alike.
# It runs this repo's channel.sh, decode.sh, coverage.sh and test.sh on
# a fixture workspace with a root package and a testutil package whose
# channel helper a test runs through channel.sh and whose decode helper
# prints one fixed frame, with stale target/release/channel and
# target/release/decode planted first and a stub tools/metrics.sh that
# names the executable sources.
# Emits JSON; exit 0 = every case holds, exit 2 = blocked.
cd "$(dirname "$0")/.." || exit 1

unset GIT_DIR GIT_WORK_TREE CARGO_TARGET_DIR
fixture=$(mktemp -d) || exit 2
trap 'rm -rf "$fixture"' EXIT HUP INT TERM

mkdir -p "$fixture/tools" "$fixture/src" "$fixture/testutil/src/bin" "$fixture/testutil/tests" \
  "$fixture/target/release" "$fixture/testdata/audio"
cp tools/channel.sh tools/decode.sh tools/decode.jq tools/helper-target.sh \
  tools/coverage.sh tools/coverage.jq tools/test.sh "$fixture/tools/"
cat >"$fixture/Cargo.toml" <<'EOF'
[package]
name = "fixture"
version = "0.0.0"
edition = "2021"

[workspace]
members = ["testutil"]
resolver = "2"
EOF
cat >"$fixture/testutil/Cargo.toml" <<'EOF'
[package]
name = "testutil"
version = "0.0.0"
edition = "2021"
EOF
printf 'pub fn root() -> u8 {\n    1\n}\n' >"$fixture/src/lib.rs"
printf '#!/bin/sh\necho %s\n' \
  "'{\"functions\":[{\"file\":\"src/lib.rs\"},{\"file\":\"testutil/src/bin/channel.rs\"}]}'" \
  >"$fixture/tools/metrics.sh"
chmod +x "$fixture/tools/metrics.sh"
cat >"$fixture/testutil/src/bin/channel.rs" <<'EOF'
fn main() {
    println!("{{\"seed\":42}}");
}
EOF
cat >"$fixture/testutil/tests/channel_sweep.rs" <<'EOF'
#[test]
fn channel_sh_runs_the_helper() {
    let output = std::process::Command::new("sh")
        .args([concat!(env!("CARGO_MANIFEST_DIR"), "/../tools/channel.sh"), "--matrix"])
        .output()
        .unwrap();
    assert_eq!(String::from_utf8_lossy(&output.stdout), "{\"seed\":42}\n");
}
EOF
printf '#!/bin/sh\necho %s\n' "'{\"stale\":true}'" >"$fixture/target/release/channel"
chmod +x "$fixture/target/release/channel"
cp "$fixture/target/release/channel" "$fixture/stale-channel"
cat >"$fixture/testutil/src/bin/decode.rs" <<'EOF'
fn main() {
    println!("{{\"single\":[{{\"hex\":\"01\",\"well_formed\":true}}]}}");
}
EOF
printf '#!/bin/sh\necho %s\n' "'{\"single\":[]}'" >"$fixture/target/release/decode"
chmod +x "$fixture/target/release/decode"
empty=e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855
for track in 01 02 03 04 05 06 07; do
  : >"$fixture/testdata/audio/wa8lmf$track.wav"
  jq -cn --arg track "wa8lmf$track" --arg sha256 "$empty" \
    '{($track): {sha256: $sha256, frames: ["01"]}}' >>"$fixture/reference.jsonl"
done
mkdir -p "$fixture/snr/afsk-1200-ax25"
: >"$fixture/snr/afsk-1200-ax25/afsk_1200_ax25_00dB.wav"
printf -- '-- 2026-04-30 06:55:33.518 crc: 0x0 number: 1 byte count:  1\r\n................ | 01 \r\n' \
  | iconv -f UTF-8 -t UTF-16 >"$fixture/snr/decode.txt"
jq -s 'add' "$fixture/reference.jsonl" >"$fixture/tools/decode-reference.json"
printf '[]\n' >"$fixture/tools/decode-allowed.json"
jq --arg sha256 "$empty" 'map_values({sha256, counts: {single: 1}})
  + {afsk_1200_ax25_00dB: {sha256: $sha256, counts: {single: 1}}}' "$fixture/tools/decode-reference.json" \
  >"$fixture/tools/decode-baseline.json"
git -C "$fixture" init -q

tests() {
  jq -c --argjson status "$1" '{status: $status, blocked, passed: .tests.passed,
                               failed: .tests.failed}'
}

plain=$(cd "$fixture" && CARGO_TARGET_DIR="$fixture/plain" tools/test.sh 2>/dev/null)
plain=$(printf '%s' "$plain" | tests "$?")

decode=$(cd "$fixture" && CARGO_TARGET_DIR="$fixture/plain" MODEM_TEST_SNR="$fixture/snr" tools/decode.sh 2>/dev/null)
decode=$(printf '%s' "$decode" | jq -c --argjson status "$?" '{status: $status, blocked, violations}')

(cd "$fixture" && tools/coverage.sh -p testutil >"$fixture/coverage.json" 2>/dev/null)
coverage=$(jq -c --argjson status "$?" '{status: $status,
  helper: ([.files[]? | select(.file == "testutil/src/bin/channel.rs") | .lines
           | {covered, count}] | first)}' "$fixture/coverage.json" 2>/dev/null ||
  jq -Rsc '{error: .}' "$fixture/coverage.json")
helpers=$(cd "$fixture" && find . -path ./plain -prune -o -name channel -type f -print \
  | sed 's|^\./||' | sort | jq -Rsc 'split("\n") | map(select(length > 0))')
if cmp -s "$fixture/stale-channel" "$fixture/target/release/channel"; then
  planted=true
else
  planted=false
fi
profiles=$(cd "$fixture" && find . -name '*.profraw' ! -path './target/llvm-cov-target/*' \
  | sed 's|^\./||' | sort | jq -Rsc 'split("\n") | map(select(length > 0))')

(cd "$fixture" && tools/coverage.sh >"$fixture/workspace.json" 2>/dev/null)
workspace=$(jq -c --argjson status "$?" '{status: $status, files: ([.files[]?.file] | sort)}' \
  "$fixture/workspace.json" 2>/dev/null || jq -Rsc '{error: .}' "$fixture/workspace.json")

(cd "$fixture" && cargo llvm-cov nextest -p testutil >"$fixture/direct.log" 2>&1)
direct=$?
if cmp -s "$fixture/stale-channel" "$fixture/target/release/channel"; then
  direct_planted=true
else
  direct_planted=false
fi
direct_profiles=$(cd "$fixture" && find . -name '*.profraw' ! -path './target/llvm-cov-target/*' \
  | sed 's|^\./||' | sort | jq -Rsc 'split("\n") | map(select(length > 0))')

after=$(cd "$fixture" && tools/test.sh 2>/dev/null)
after=$(printf '%s' "$after" | tests "$?")
root_profiles=$(cd "$fixture" && find . -maxdepth 1 -name '*.profraw' \
  | sed 's|^\./||' | sort | jq -Rsc 'split("\n") | map(select(length > 0))')
symbols=$(nm "$fixture/target/release/channel" 2>/dev/null | grep -c __llvm_prf)

report=$(jq -nc --argjson plain "$plain" --argjson decode "$decode" \
  --argjson coverage "$coverage" \
  --argjson helpers "$helpers" --argjson planted "$planted" \
  --argjson profiles "$profiles" --argjson workspace "$workspace" \
  --argjson after "$after" \
  --argjson direct "$direct" --argjson direct_planted "$direct_planted" \
  --argjson direct_profiles "$direct_profiles" \
  --argjson root_profiles "$root_profiles" --argjson symbols "$symbols" '
  [
    {name: "a test runs the helper channel.sh just built",
     got: $plain,
     want: {status: 0, blocked: false, passed: 1, failed: 0}},
    {name: "decode.sh runs the decoder it just built",
     got: $decode,
     want: {status: 0, blocked: false, violations: []}},
    {name: "coverage reports the helper source",
     got: $coverage,
     want: {status: 0, helper: {covered: 3, count: 3}}},
    {name: "coverage builds helpers only under the coverage target",
     got: {helpers: $helpers, planted: $planted},
     want: {helpers: ["target/llvm-cov-target/debug/channel",
                      "target/llvm-cov-target/release/channel",
                      "target/release/channel"],
            planted: true}},
    {name: "profiles stay under the coverage output directory",
     got: $profiles,
     want: []},
    {name: "workspace coverage reports every package",
     got: $workspace,
     want: {status: 0, files: ["src/lib.rs", "testutil/src/bin/channel.rs",
                               "testutil/src/bin/decode.rs"]}},
    {name: "a direct cargo llvm-cov nextest builds helpers only under its coverage target",
     got: {status: $direct, planted: $direct_planted, profiles: $direct_profiles},
     want: {status: 0, planted: true, profiles: []}},
    {name: "a test after coverage runs an uninstrumented helper and writes no profile",
     got: ($after + {root_profiles: $root_profiles, instrumented_symbols: $symbols}),
     want: {status: 0, blocked: false, passed: 1, failed: 0,
            root_profiles: [], instrumented_symbols: 0}}
  ]
  | map(select(.got != .want) | {name, got, want}) as $failures
  | {cases: length, failed: ($failures | length), failures: $failures,
     blocked: ($failures | length > 0)}
  | ., if .blocked then "" | halt_error(2) else empty end
' 2>&1)
status=$?
if printf '%s' "$report" | jq -e 'objects' >/dev/null 2>&1; then
  printf '%s\n' "$report"
  exit $status
fi
jq -nc --arg error "$report" '{blocked: true, error: $error}'
exit 2
