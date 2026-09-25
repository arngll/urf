#!/bin/sh
set -eu
cd "$(dirname "$0")/.."
metrics_test_tmp=$(mktemp -d)
trap 'rm -rf "$metrics_test_tmp"' EXIT HUP INT TERM
jq -n -L tools -f tools/metrics-tests.jq >"$metrics_test_tmp/unit.json"
mkdir -p "$metrics_test_tmp/project/tools" "$metrics_test_tmp/project/src" \
    "$metrics_test_tmp/project/audio/src" "$metrics_test_tmp/project/gpu/src"
cp -f tools/metrics.sh tools/metrics.jq tools/metrics-scopes.yml "$metrics_test_tmp/project/tools/"
printf 'fn main() {}\n' >"$metrics_test_tmp/project/audio/src/main.rs"
printf 'fn main() {}\n' >"$metrics_test_tmp/project/gpu/src/main.rs"
printf 'fn existing() {\n    let _ = 1;\n}\n' >"$metrics_test_tmp/project/src/lib.rs"
cat >"$metrics_test_tmp/project/Cargo.toml" <<'EOF'
[package]
name = "fixture"
version = "0.1.0"
edition = "2024"
[workspace]
members = ["audio", "gpu", "l2", "modem", "testutil"]
EOF
for metrics_crate in audio gpu l2 modem testutil; do
    mkdir -p "$metrics_test_tmp/project/$metrics_crate/src"
    printf '[package]\nname = "%s"\nversion = "0.1.0"\nedition = "2024"\n' "$metrics_crate" >"$metrics_test_tmp/project/$metrics_crate/Cargo.toml"
    printf 'fn main() {}\n' >"$metrics_test_tmp/project/$metrics_crate/src/main.rs"
done
printf 'fn main() {}\n' >"$metrics_test_tmp/project/build.rs"
metrics_cases=0

expect() {
    metrics_label=$1
    metrics_expected=$2
    shift 2
    if "$@" >"$metrics_test_tmp/result.json" 2>"$metrics_test_tmp/error"; then
        metrics_actual=0
    else
        metrics_actual=$?
    fi
    if [ "$metrics_actual" != "$metrics_expected" ] ||
        ! jq -e --argjson status "$metrics_expected" '.blocked == ($status != 0)' \
            "$metrics_test_tmp/result.json" >/dev/null; then
        jq -n --arg case "$metrics_label" --arg expected "$metrics_expected" \
            --arg actual "$metrics_actual" --rawfile output "$metrics_test_tmp/result.json" \
            --rawfile error "$metrics_test_tmp/error" \
            '{blocked:true, case:$case, expected:$expected, actual:$actual, output:$output, error:$error}'
        exit 2
    fi
    metrics_cases=$((metrics_cases + 1))
}

metrics_script="$metrics_test_tmp/project/tools/metrics.sh"
expect 'missing baseline' 2 sh "$metrics_script"
expect initialize 0 sh "$metrics_script" --rebaseline
cp -f "$metrics_test_tmp/project/tools/metrics-baseline.json" "$metrics_test_tmp/baseline.json"
expect unchanged 0 sh "$metrics_script"
jq -e '.roots == [".","audio","gpu","l2","modem","testutil"] and
    any(.functions[]; .root == "." and .file == "build.rs")' "$metrics_test_tmp/baseline.json" >/dev/null
for metrics_crate in audio gpu l2 modem testutil; do
    printf 'const BROKEN: = 1;\n' >"$metrics_test_tmp/project/$metrics_crate/src/unparsable.rs"
    expect "unmeasured $metrics_crate source blocks" 2 sh "$metrics_script"
    rm -f "$metrics_test_tmp/project/$metrics_crate/src/unparsable.rs"
done
printf 'const BROKEN: = 1;\n' >"$metrics_test_tmp/project/build.rs"
expect 'unmeasured build script blocks' 2 sh "$metrics_script"
printf 'fn main() {}\n' >"$metrics_test_tmp/project/build.rs"
cp -f "$metrics_test_tmp/project/src/lib.rs" "$metrics_test_tmp/lib.rs"
printf '#[cfg(test)] mod tests { fn excluded() { if true { panic!("excluded"); } } }\n' >>"$metrics_test_tmp/project/src/lib.rs"
expect 'inline test module excluded' 0 sh "$metrics_script"
cp -f "$metrics_test_tmp/lib.rs" "$metrics_test_tmp/project/src/lib.rs"
cp -f "$metrics_test_tmp/project/Cargo.toml" "$metrics_test_tmp/Cargo.toml"
sed 's/"testutil"/"testutil", "extra"/' "$metrics_test_tmp/Cargo.toml" >"$metrics_test_tmp/project/Cargo.toml"
mkdir -p "$metrics_test_tmp/project/extra/src"
printf '[package]\nname = "extra"\nversion = "0.1.0"\nedition = "2024"\n' >"$metrics_test_tmp/project/extra/Cargo.toml"
printf 'fn main() {}\n' >"$metrics_test_tmp/project/extra/src/main.rs"
expect 'new workspace crate cannot escape scope' 2 sh "$metrics_script"
cp -f "$metrics_test_tmp/Cargo.toml" "$metrics_test_tmp/project/Cargo.toml"
printf 'const BROKEN: = 1;\n' >"$metrics_test_tmp/project/src/unparsable.rs"
expect 'unmeasured source blocks' 2 sh "$metrics_script"
if ! jq -e '.unmeasured == ["src/unparsable.rs"]' "$metrics_test_tmp/result.json" >/dev/null; then
    cat "$metrics_test_tmp/result.json"
    exit 2
fi
expect 'unmeasured source blocks rebaseline' 2 sh "$metrics_script" --rebaseline
cmp -s "$metrics_test_tmp/baseline.json" "$metrics_test_tmp/project/tools/metrics-baseline.json"
rm -f "$metrics_test_tmp/project/src/unparsable.rs"
mkdir -p "$metrics_test_tmp/project/audio/tests"
printf 'const BROKEN: = 1;\n' >"$metrics_test_tmp/project/audio/tests/unparsable.rs"
expect 'integration tests are excluded' 0 sh "$metrics_script"
mkdir -p "$metrics_test_tmp/project/src/module/tests"
printf 'const BROKEN: = 1;\n' >"$metrics_test_tmp/project/src/module/tests/unparsable.rs"
expect 'nested test directories are excluded' 0 sh "$metrics_script"
cmp -s "$metrics_test_tmp/baseline.json" "$metrics_test_tmp/project/tools/metrics-baseline.json"
printf 'fn existing() { let _ = 1; }\n' >"$metrics_test_tmp/project/src/lib.rs"
expect improvement 0 sh "$metrics_script"
cmp -s "$metrics_test_tmp/baseline.json" "$metrics_test_tmp/project/tools/metrics-baseline.json"
expect rebaseline 0 sh "$metrics_script" --rebaseline
jq -e '.functions[] | select(.root == ".") | .code_lines == 1' \
    "$metrics_test_tmp/project/tools/metrics-baseline.json" >/dev/null
cp -f "$metrics_test_tmp/project/tools/metrics-baseline.json" "$metrics_test_tmp/baseline.json"
printf 'fn existing() {\n    let _ = 1;\n}\n' >"$metrics_test_tmp/project/src/lib.rs"
expect regression 2 sh "$metrics_script"
jq -e '[.violations[].metric] == ["code_lines"]' "$metrics_test_tmp/result.json" >/dev/null
expect 'rebaseline refuses increases' 2 sh "$metrics_script" --rebaseline
cmp -s "$metrics_test_tmp/baseline.json" "$metrics_test_tmp/project/tools/metrics-baseline.json"
printf 'fn invalid(\n' >"$metrics_test_tmp/project/src/lib.rs"
expect 'invalid Rust source' 2 sh "$metrics_script"
expect 'unknown argument' 2 sh "$metrics_script" --unknown
rm -f "$metrics_test_tmp/project/tools/metrics-baseline.json"
cat >"$metrics_test_tmp/project/src/lib.rs" <<'EOF'
trait Show { fn same(); }
struct A;
struct B;
impl Show for A { fn same() {} }
impl Show for B { fn same() {
    let _ = 1;
} }
mod a { fn same() {} }
mod b { fn same() {} }
EOF
expect 'distinct implementors and modules' 0 sh "$metrics_script" --rebaseline
cat >"$metrics_test_tmp/project/src/lib.rs" <<'EOF'
mod b { fn same() {} }
mod a { fn same() {} }
struct B;
struct A;
trait Show { fn same(); }
impl Show for B { fn same() {
    let _ = 1;
} }
impl Show for A { fn same() {} }
EOF
expect 'reordered source functions' 0 sh "$metrics_script"
cat >"$metrics_test_tmp/project/src/lib.rs" <<'EOF'
mod b { fn same() {} }
mod a { fn same() {} }
struct B;
struct A;
trait Show { fn same(); }
impl Show for B { fn same() {} }
impl Show for A { fn same() {
    let _ = 1;
} }
EOF
expect 'one implementor grows while another shrinks' 2 sh "$metrics_script"
jq -e '[.violations[] | {scope:.function.containing_type,metric}] ==
    [{scope:"impl Show for A",metric:"code_lines"}]' "$metrics_test_tmp/result.json" >/dev/null
jq --argjson integration "$metrics_cases" '. + {integration_passed:$integration}' "$metrics_test_tmp/unit.json"
