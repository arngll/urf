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
if [ "${1-}" = --test-exclusion ]; then
    mkdir -p "$metrics_test_tmp/project/src/device/checks" \
        "$metrics_test_tmp/project/src/aux/verify"
    cat >"$metrics_test_tmp/project/src/lib.rs" <<'RUST'
fn production() {}
#[cfg(not(test))]
mod runtime { fn kept() {} }
#[cfg(test)]
mod inline { fn excluded_inline() {} }
#[cfg(test)]
#[allow(dead_code)]
// SPDX-License-Identifier: MIT
mod decorated { fn excluded_decorated() {} }
#[test]
#[allow(dead_code)]
// SPDX-License-Identifier: MIT
fn excluded_function() {}
#[cfg(test)]
mod tests;
#[cfg(test)]
#[allow(dead_code)]
// SPDX-License-Identifier: MIT
mod hidden_a;
#[cfg(test)]
mod hidden_b;
mod device;
mod aux;
mod inline_a;
mod inline_b;
mod prod_a;
mod prod_b;
RUST
    printf 'fn excluded_standalone() {}\n' >"$metrics_test_tmp/project/src/tests.rs"
    cat >"$metrics_test_tmp/project/src/device.rs" <<'RUST'
fn device_keep() {}
#[cfg(test)]
mod checks;
RUST
    printf 'fn excluded_device() {}\nmod child;\n' >"$metrics_test_tmp/project/src/device/checks.rs"
    printf 'fn excluded_child() {}\n' >"$metrics_test_tmp/project/src/device/checks/child.rs"
    cat >"$metrics_test_tmp/project/src/aux/mod.rs" <<'RUST'
fn aux_keep() {}
#[cfg(test)]
mod verify;
RUST
    printf 'fn excluded_mod_file() {}\nmod child;\n' >"$metrics_test_tmp/project/src/aux/verify/mod.rs"
    printf 'fn excluded_mod_child() {}\n' >"$metrics_test_tmp/project/src/aux/verify/child.rs"
    for side in a b; do
        cat >"$metrics_test_tmp/project/src/prod_$side.rs" <<'RUST'
fn duplicated(value: u64) -> u64 {
    let first = value.wrapping_mul(3);
    let second = first.wrapping_add(5);
    let third = second.rotate_left(7);
    let fourth = third ^ value;
    let fifth = fourth.wrapping_mul(11);
    let sixth = fifth.rotate_right(13);
    sixth ^ first
}
RUST
        cat >"$metrics_test_tmp/project/src/hidden_$side.rs" <<'RUST'
fn duplicated_test(value: u64) -> u64 {
    let alpha = value.wrapping_add(17);
    let beta = alpha.rotate_left(19);
    let gamma = beta.wrapping_mul(23);
    let delta = gamma ^ value;
    let epsilon = delta.rotate_right(29);
    let zeta = epsilon.wrapping_add(31);
    zeta ^ alpha
}
RUST
        printf 'fn anchor_%s() {}\n\n\n\n\n\n\n\n\n\n\n\n\n\n\n\n\n\n\n\n#[cfg(test)]\nmod cases {\n' "$side" >"$metrics_test_tmp/project/src/inline_$side.rs"
        cat "$metrics_test_tmp/project/src/hidden_$side.rs" >>"$metrics_test_tmp/project/src/inline_$side.rs"
        printf '}\n' >>"$metrics_test_tmp/project/src/inline_$side.rs"
    done
    sh "$metrics_script" --measure >"$metrics_test_tmp/current.json"
    jq '
      [.functions[] | [.file,.containing_type,.name]] as $actual |
      [
        ["audio/src/main.rs","","main"],
        ["build.rs","","main"],
        ["gpu/src/main.rs","","main"],
        ["l2/src/main.rs","","main"],
        ["modem/src/main.rs","","main"],
        ["src/aux/mod.rs","","aux_keep"],
        ["src/device.rs","","device_keep"],
        ["src/inline_a.rs","","anchor_a"],
        ["src/inline_b.rs","","anchor_b"],
        ["src/lib.rs","","production"],
        ["src/lib.rs","module runtime","kept"],
        ["src/prod_a.rs","","duplicated"],
        ["src/prod_b.rs","","duplicated"],
        ["testutil/src/main.rs","","main"]
      ] as $expected |
      {blocked:(($actual|sort) != ($expected|sort) or .exact_clone_blocks != 1),
       expected:$expected, actual:$actual, exact_clone_blocks, expected_clone_blocks:1} |
      ., if .blocked then ""|halt_error(2) else empty end
      ' "$metrics_test_tmp/current.json"
    exit 0
fi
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
expect 'longer existing function' 0 sh "$metrics_script"
cmp -s "$metrics_test_tmp/baseline.json" "$metrics_test_tmp/project/tools/metrics-baseline.json"
printf 'fn existing() { if true { let _ = 1; } }\n' >"$metrics_test_tmp/project/src/lib.rs"
expect regression 2 sh "$metrics_script"
jq -e '[.violations[].metric] == ["cognitive_complexity","cyclomatic_complexity"]' "$metrics_test_tmp/result.json" >/dev/null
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
    if true {}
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
    if true {}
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
    if true {}
} }
EOF
expect 'one implementor grows while another shrinks' 2 sh "$metrics_script"
jq -e '[.violations[] | {scope:.function.containing_type,metric}] ==
    [{scope:"impl Show for A",metric:"cognitive_complexity"},
     {scope:"impl Show for A",metric:"cyclomatic_complexity"}]' "$metrics_test_tmp/result.json" >/dev/null
jq --argjson integration "$metrics_cases" '. + {integration_passed:$integration}' "$metrics_test_tmp/unit.json"
