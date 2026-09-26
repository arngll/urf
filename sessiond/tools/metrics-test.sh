#!/bin/sh
set -eu
cd "$(dirname "$0")/.."
metrics_test_tmp=$(mktemp -d)
trap 'rm -rf "$metrics_test_tmp"' EXIT HUP INT TERM
jq -n -L tools -f tools/metrics-tests.jq >"$metrics_test_tmp/unit.json"
mkdir -p "$metrics_test_tmp/project/tools" "$metrics_test_tmp/project/src" \
    "$metrics_test_tmp/project/noded/src" "$metrics_test_tmp/project/ttylinkd/src"
cp -f tools/metrics.sh tools/metrics.jq tools/metrics-scopes.yml tools/metrics-test-modules.yml "$metrics_test_tmp/project/tools/"
printf 'fn main() {}\n' >"$metrics_test_tmp/project/noded/src/main.rs"
printf 'fn main() {}\n' >"$metrics_test_tmp/project/ttylinkd/src/main.rs"
printf 'fn existing() {\n    let _ = 1;\n}\n' >"$metrics_test_tmp/project/src/lib.rs"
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
printf 'const BROKEN: = 1;\n' >"$metrics_test_tmp/project/src/unparsable.rs"
expect 'unmeasured source blocks' 2 sh "$metrics_script"
if ! jq -e '.unmeasured == ["src/unparsable.rs"]' "$metrics_test_tmp/result.json" >/dev/null; then
    cat "$metrics_test_tmp/result.json"
    exit 2
fi
expect 'unmeasured source blocks rebaseline' 2 sh "$metrics_script" --rebaseline
cmp -s "$metrics_test_tmp/baseline.json" "$metrics_test_tmp/project/tools/metrics-baseline.json"
rm -f "$metrics_test_tmp/project/src/unparsable.rs"
mkdir -p "$metrics_test_tmp/project/noded/tests"
printf 'const BROKEN: = 1;\n' >"$metrics_test_tmp/project/noded/tests/unparsable.rs"
expect 'integration tests are excluded' 0 sh "$metrics_script"
mkdir -p "$metrics_test_tmp/project/src/module/tests"
printf 'const BROKEN: = 1;\n' >"$metrics_test_tmp/project/src/module/tests/unparsable.rs"
expect 'nested test directories are excluded' 0 sh "$metrics_script"
cmp -s "$metrics_test_tmp/baseline.json" "$metrics_test_tmp/project/tools/metrics-baseline.json"
printf 'fn existing() { let _ = 1; }\n' >"$metrics_test_tmp/project/src/lib.rs"
expect improvement 0 sh "$metrics_script"
cmp -s "$metrics_test_tmp/baseline.json" "$metrics_test_tmp/project/tools/metrics-baseline.json"
expect rebaseline 0 sh "$metrics_script" --rebaseline
jq -e '.functions[] | select(.root == "src") | .code_lines == 1' \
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
clone_files() {
    cat >"$metrics_test_tmp/project/src/alpha.rs" <<EOF
${1}pub fn alpha() {
    for _ in 0..1 {
        if true {
            let _ = 1;
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
${3-}
    #[test]
    fn alpha_runs() {
        alpha();
    }
${2}}
EOF
    cat >"$metrics_test_tmp/project/src/beta.rs" <<EOF
${1}pub(crate) fn beta() {
    while false {
        loop {
            break;
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
${3-}
    const TIMES: usize = 2;
    #[test]
    fn beta_runs() {
        for _ in 0..TIMES {
            beta();
        }
    }
${2}}
EOF
}
exact_clones() {
    rm -f "$metrics_test_tmp/project/tools/metrics-baseline.json"
    expect "$1" 0 sh "$metrics_script" --rebaseline
    if ! jq -e --argjson count "$2" '.exact_clone_blocks == $count' \
        "$metrics_test_tmp/project/tools/metrics-baseline.json" >/dev/null; then
        jq -n --arg case "$1" --argjson expected "$2" \
            --slurpfile baseline "$metrics_test_tmp/project/tools/metrics-baseline.json" \
            '{blocked:true, case:$case, expected:$expected, actual:$baseline[0].exact_clone_blocks}'
        exit 2
    fi
}
shared='pub fn shared() -> u8 {
    let a = 1;
    let b = 2;
    let c = a + b;
    c
}
'
checked='    #[test]
    fn checked() {
        let a = 1;
        let b = 2;
        assert_eq!(a + b, 3);
    }
'
clone_files '' ''
exact_clones 'a shared tail into a test module is no clone' 0
clone_files "$shared" ''
exact_clones 'a duplicated production block is a clone' 1
clone_files '' "$checked"
exact_clones 'a duplicated block in two test modules is a clone' 1
clone_files '' '' "$checked"
exact_clones 'a duplicated block just inside two test modules is a clone' 1
cat >"$metrics_test_tmp/project/src/alpha.rs" <<'EOF'
pub fn alpha(x: u8) -> u8 {
    if x > 1 {
        if x > 2 {
            if x > 3 {
                if x > 4 {
                    if x > 5 {
                        if x > 6 {
                            return 6;
                        }
                    }
                }
            }
        }
    }
    0
}
EOF
cat >"$metrics_test_tmp/project/src/beta.rs" <<'EOF'
pub fn beta(items: &[u8]) -> usize {
    let mut seen = 0;
    for item in items {
        while seen < 3 {
            loop {
                match item {
                    9 => break,
                    _ => {
                        if seen < 9 {
                            seen += 1;
                        }
                    }
                }
            }
        }
    }
    seen
}
EOF
exact_clones 'a run of closing delimiters in two files is no clone' 0
rm -f "$metrics_test_tmp/project/src/alpha.rs" "$metrics_test_tmp/project/src/beta.rs"
jq --argjson integration "$metrics_cases" '. + {integration_passed:$integration}' "$metrics_test_tmp/unit.json"
