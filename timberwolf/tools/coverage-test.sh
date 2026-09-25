#!/bin/sh
# coverage-test.sh — specification for the helper binaries the gates
# build: a test runs the helper tools/channel.sh just built, coverage
# reports the helper's source, and an instrumented helper and its
# profiles stay under the coverage target.
# It runs this repo's channel.sh, coverage.sh and test.sh on a fixture
# workspace whose testutil package has a channel helper and a test that
# runs channel.sh, with a stale target/release/channel planted first.
# Emits JSON; exit 0 = every case holds, exit 2 = blocked.
cd "$(dirname "$0")/.." || exit 1

unset GIT_DIR GIT_WORK_TREE CARGO_TARGET_DIR
fixture=$(mktemp -d) || exit 2
trap 'rm -rf "$fixture"' EXIT HUP INT TERM

mkdir -p "$fixture/tools" "$fixture/testutil/src/bin" "$fixture/testutil/tests" \
  "$fixture/target/release"
cp tools/channel.sh tools/coverage.sh tools/coverage.jq tools/test.sh "$fixture/tools/"
cat >"$fixture/Cargo.toml" <<'EOF'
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
git -C "$fixture" init -q

tests() {
  jq -c --argjson status "$1" '{status: $status, blocked, passed: .tests.passed,
                               failed: .tests.failed}'
}

plain=$(cd "$fixture" && CARGO_TARGET_DIR="$fixture/plain" tools/test.sh 2>/dev/null)
plain=$(printf '%s' "$plain" | tests "$?")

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

after=$(cd "$fixture" && tools/test.sh 2>/dev/null)
after=$(printf '%s' "$after" | tests "$?")
root_profiles=$(cd "$fixture" && find . -maxdepth 1 -name '*.profraw' \
  | sed 's|^\./||' | sort | jq -Rsc 'split("\n") | map(select(length > 0))')
symbols=$(nm "$fixture/target/release/channel" 2>/dev/null | grep -c __llvm_prf)

report=$(jq -nc --argjson plain "$plain" --argjson coverage "$coverage" \
  --argjson helpers "$helpers" --argjson planted "$planted" \
  --argjson profiles "$profiles" --argjson after "$after" \
  --argjson root_profiles "$root_profiles" --argjson symbols "$symbols" '
  [
    {name: "a test runs the helper channel.sh just built",
     got: $plain,
     want: {status: 0, blocked: false, passed: 1, failed: 0}},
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
