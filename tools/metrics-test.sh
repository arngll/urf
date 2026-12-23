#!/bin/sh
# metrics-test.sh — specification for the metrics check, tools/metrics.sh
# and tools/metrics.jq.  tools/metrics-tests.jq specifies the comparison
# case by case; the fixtures under tools/testdata/metrics* specify what a
# snapshot measures; and a scratch workspace of three crates, created
# here, specifies what the script does with a baseline.  There is no
# cargo build, since the script runs only `cargo metadata`.
# JSON on stdout; exit 0 = every case holds, 2 = one does not, 1 = the
# test itself failed.
cd "$(jj root 2>/dev/null || git rev-parse --show-toplevel)" || exit 1
here=$PWD

scratch=$(mktemp -d) || exit 1
trap 'rm -rf "$scratch"' EXIT HUP INT TERM

failed() {
  jq -nc --arg case "$1" --rawfile output "$scratch/out.json" --rawfile error "$scratch/error" \
    '{blocked: true, case: $case, output: $output, error: $error}'
  exit 2
}

# The comparison, case by case.
jq -n -L tools -f tools/metrics-tests.jq >"$scratch/unit.json" 2>"$scratch/error"
case $? in
  0) ;;
  2) cat "$scratch/unit.json"; exit 2 ;;
  *) : >"$scratch/out.json"; failed 'tools/metrics-tests.jq' ;;
esac

# What a snapshot of the fixtures measures.
fixtures=0
fixture() {
  # fixture NAME STATUS DIR JQ-FILTER WANT
  tools/metrics.sh --snapshot "$3" >"$scratch/out.json" 2>"$scratch/error"
  status=$?
  [ "$status" = "$2" ] &&
    jq -e --argjson want "$5" "$4 | . == \$want" "$scratch/out.json" >/dev/null 2>&1 ||
    failed "$1"
  fixtures=$((fixtures + 1))
}
fixture 'test modules, test files and cfg(test) items are measured apart' 0 \
  tools/testdata/metrics '{functions: (.functions | keys), clones}' '
  {"functions": ["again.rs::::twice", "lib.rs::::open", "lib.rs::impl Port::close",
                 "link.rs::::dial", "once.rs::::twice",
                 "shown.rs::impl fmt::Display for Open::fmt",
                 "shown.rs::impl fmt::Display for Shut::fmt"],
   "clones": {".": 1}}'
fixture 'test code is ratcheted, test module files, tests.rs and kani proofs included' 0 \
  tools/testdata/metrics '{tests: (.tests | keys), test_clones}' '
  {"tests": ["checks.rs::::checked", "copied.rs::module copied::twice", "lib.rs::::fixture",
             "lib.rs::::modelled", "lib.rs::impl Port::peek", "lib.rs::impl Port::probe",
             "lib.rs::impl Port::sound", "lib.rs::module inline::helper",
             "lib.rs::module inline::opens", "link/picking.rs::::picked", "models.rs::::model",
             "pathed/tests.rs::::pathed", "proofs.rs::::proved", "props.rs::::property",
             "tests.rs::::external"],
   "test_clones": {".": 2}}'
fixture 'a file the analyzer cannot parse blocks rather than vanishing' 2 \
  tools/testdata/metrics-unparsed '{blocked, unmeasured}' \
  '{"blocked": true, "unmeasured": ["broken.rs"]}'

# What the script does with a baseline, in a workspace of its own:
# crates alpha (with a crate inner nested in it) and beta.
ws=$scratch/ws
mkdir -p "$ws/tools" "$ws/alpha/src" "$ws/alpha/inner/src" "$ws/beta/src" || exit 1
cp tools/metrics.sh tools/metrics.jq tools/metrics-scopes.yml "$ws/tools/" || exit 1
printf '[workspace]\nmembers = ["alpha", "alpha/inner", "beta"]\nresolver = "3"\n' >"$ws/Cargo.toml"
for crate in alpha alpha/inner beta; do
  printf '[package]\nname = "%s"\nversion = "0.1.0"\nedition = "2024"\n' \
    "${crate#*/}" >"$ws/$crate/Cargo.toml"
done
printf 'fn existing() {\n    let _ = 1;\n}\n' >"$ws/alpha/src/lib.rs"
printf 'pub fn nested() {}\n' >"$ws/alpha/inner/src/lib.rs"
printf 'pub fn other() {}\n' >"$ws/beta/src/lib.rs"
printf 'fn main() {}\n' >"$ws/alpha/build.rs"
(cd "$ws" && git init -q . && printf 'target/\n' >.gitignore) || exit 1

cases=0
expect() {
  # expect NAME STATUS [ARG]... — run metrics.sh in the workspace
  name=$1 want=$2
  shift 2
  (cd "$ws" && sh tools/metrics.sh "$@") >"$scratch/out.json" 2>"$scratch/error"
  status=$?
  [ "$status" = "$want" ] &&
    jq -e --argjson status "$want" '(.blocked // false) == ($status != 0)' "$scratch/out.json" >/dev/null 2>&1 ||
    failed "$name"
  cases=$((cases + 1))
}
holds() {
  # holds NAME FILTER [FILE] — FILTER is true of the last output (or FILE)
  jq -e "$2" "${3:-$scratch/out.json}" >/dev/null 2>&1 || failed "$1"
}
baseline=$ws/tools/metrics-baseline.json
keep() { cp "$baseline" "$scratch/kept.json"; }
kept() { cmp -s "$scratch/kept.json" "$baseline" || failed "$1: the baseline changed"; }

expect 'a missing baseline blocks' 2
expect 'the first rebaseline records the workspace' 0 --rebaseline
holds 'the baseline names each crate and the build script' '
  (.functions | keys) == ["alpha/build.rs::::main", "alpha/inner/src/lib.rs::::nested",
                          "alpha/src/lib.rs::::existing", "beta/src/lib.rs::::other"]
  and .clones == {"alpha": 0, "beta": 0, "inner": 0}' "$baseline"
keep
expect unchanged 0
printf 'const BROKEN: = 1;\n' >"$ws/alpha/src/unparsable.rs"
expect 'an unmeasured source blocks' 2
holds 'the unmeasured source is named' '.unmeasured == ["alpha/src/unparsable.rs"]'
expect 'an unmeasured source blocks a rebaseline' 2 --rebaseline
kept 'an unmeasured source blocks a rebaseline'
rm "$ws/alpha/src/unparsable.rs"
for dir in alpha/tests alpha/src/module/tests beta/fuzz alpha/target; do
  mkdir -p "$ws/$dir"
  printf 'const BROKEN: = 1;\n' >"$ws/$dir/unparsable.rs"
  expect "$dir is not measured" 0
  rm -r "${ws:?}/$dir"
done
kept 'a check'
printf 'fn existing() { let _ = 1; }\n' >"$ws/alpha/src/lib.rs"
expect 'an improvement passes' 0
holds 'an improvement is counted' '.functions.improved == 1'
kept 'a check of an improvement'
expect 'a rebaseline records an improvement' 0 --rebaseline
holds 'the improvement is recorded' '.functions["alpha/src/lib.rs::::existing"] == [1, 0, 1]' "$baseline"
keep
printf 'fn existing() {\n    let _ = 1;\n}\n' >"$ws/alpha/src/lib.rs"
expect 'an existing function may grow in lines' 0
printf 'fn existing() { if true { let _ = 1; } }\n' >"$ws/alpha/src/lib.rs"
expect 'a rise in complexity blocks' 2
holds 'both complexities rose' '[.violations[] | [.function, .metric, .kind]] == [
  ["alpha/src/lib.rs::::existing", "cyclomatic", "existing"],
  ["alpha/src/lib.rs::::existing", "cognitive", "existing"]]'
expect 'a rebaseline refuses a rise' 2 --rebaseline
kept 'a refused rebaseline'
expect 'narrowed to another crate, the rise is not seen' 0 -p beta
expect 'narrowed to its crate, the rise blocks' 2 -p alpha
expect 'a nested crate is its own' 0 -p inner
expect 'a crate the workspace lacks blocks' 2 -p gamma
expect '--force alone is no mode' 2 --force
expect 'an unknown argument blocks' 2 --unknown
expect 'a forced rebaseline records the rise' 0 --rebaseline --force
holds 'the rise is recorded' '.functions["alpha/src/lib.rs::::existing"] == [2, 1, 1]' "$baseline"
printf 'fn existing() {\n    let _ = 1;\n}\n' >"$ws/alpha/src/lib.rs"
printf 'pub fn renamed() {}\n' >"$ws/beta/src/lib.rs"
expect 'a narrowed rebaseline' 0 -p alpha --rebaseline
holds 'a narrowed rebaseline keeps the other crates' '
  (.functions | keys) == ["alpha/build.rs::::main", "alpha/inner/src/lib.rs::::nested",
                          "alpha/src/lib.rs::::existing", "beta/src/lib.rs::::other"]
  and .functions["alpha/src/lib.rs::::existing"] == [1, 0, 3]' "$baseline"
expect 'the other crate holds its new function' 0
holds 'the renamed function is new and the old one removed' \
  '.functions.added == 1 and .functions.removed == 1'
expect 'a rebaseline' 0 --rebaseline
keep
jq '.analyzer = "rust-stats-generator 0.0.0"' "$baseline" >"$scratch/other.json" &&
  cp "$scratch/other.json" "$baseline"
expect 'another analyzer blocks' 2
holds 'another analyzer is named' '[.violations[].metric] == ["analyzer"]'
cp "$scratch/kept.json" "$baseline"
printf 'fn invalid(\n' >"$ws/alpha/src/lib.rs"
expect 'invalid Rust blocks' 2
printf 'fn existing() {\n    let _ = 1;\n}\n' >"$ws/alpha/src/lib.rs"

mkdir -p "$ws/gamma/src"
printf '[package]\nname = "gamma"\nversion = "0.1.0"\nedition = "2024"\n' >"$ws/gamma/Cargo.toml"
sed 's/"beta"\]/"beta", "gamma"]/' "$ws/Cargo.toml" >"$scratch/Cargo.toml" &&
  cp "$scratch/Cargo.toml" "$ws/Cargo.toml"
{
  printf 'pub fn long() {\n'
  for i in $(seq 1 61); do printf '    let _x%s = %s;\n' "$i" "$i"; done
  printf '}\n'
} >"$ws/gamma/src/lib.rs"
expect 'a new crate is measured, and its new function held to the limits' 2
holds 'the new function is named' '[.violations[] | [.function, .metric, .kind]] == [
  ["gamma/src/lib.rs::::long", "lines", "new"]] and .clones.gamma == {baseline: null, current: 0}'
printf 'pub fn short() {}\n' >"$ws/gamma/src/lib.rs"
expect 'a new crate within the limits' 0

cat >"$ws/beta/src/lib.rs" <<'EOF'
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
expect 'distinct implementors and modules' 0 --rebaseline
keep
cat >"$ws/beta/src/lib.rs" <<'EOF'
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
expect 'reordered functions keep their keys' 0
cat >"$ws/beta/src/lib.rs" <<'EOF'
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
expect 'one implementor rises while another falls' 2
holds 'the implementor that rose is named' '[.violations[] | [.function, .metric]] == [
  ["beta/src/lib.rs::impl Show for A::same", "cyclomatic"],
  ["beta/src/lib.rs::impl Show for A::same", "cognitive"]]'
cat >"$ws/beta/src/lib.rs" <<'EOF'
#[cfg(unix)]
pub fn pty() {}
#[cfg(not(unix))]
pub fn pty() {}
EOF
expect 'cfg variants of a function' 0 -p beta --snapshot
holds 'cfg variants are keyed apart' \
  '(.functions | keys) == ["beta/src/lib.rs::::pty #[cfg(not(unix))]", "beta/src/lib.rs::::pty #[cfg(unix)]"]'

# Exact clones are counted separately in code that ships and in test code.
clone_files() {
  cat >"$ws/beta/src/alpha.rs" <<EOF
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
  cat >"$ws/beta/src/beta.rs" <<EOF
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
clones() {
  # clones NAME CLONES TEST-CLONES — beta's counts
  expect "$1" 0 -p beta --snapshot
  holds "$1" ".clones.beta == $2 and .test_clones.beta == $3"
}
printf 'mod alpha;\nmod beta;\n' >"$ws/beta/src/lib.rs"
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
clones 'closing lines that run into a test module header are no clone' 0 0
clone_files "$shared" ''
clones 'a duplicated block of code that ships is a clone' 1 0
clone_files '' "$checked"
clones 'a duplicated block in two test modules is a test clone' 0 1
clone_files '' '' "$checked"
clones 'a duplicated block just inside two test modules is a test clone' 0 1
cat >"$ws/beta/src/alpha.rs" <<'EOF'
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
cat >"$ws/beta/src/beta.rs" <<'EOF'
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
clones 'a run of closing delimiters in two files is no clone' 0 0
rm "$ws/beta/src/alpha.rs" "$ws/beta/src/beta.rs"
printf '%s' "$shared" >"$ws/alpha/src/shared.rs"
printf '%s' "$shared" >"$ws/beta/src/shared.rs"
expect 'a block duplicated in two crates, with every crate measured' 0 --snapshot
holds 'the clone counts in the crate of its first file' \
  '.clones == {"alpha": 1, "beta": 0, "gamma": 0, "inner": 0}'
expect 'a block duplicated in two crates, with those two measured' 0 -p alpha -p beta --snapshot
holds 'narrowed, a clone between two crates counts in neither' '.clones == {"alpha": 0, "beta": 0}'
expect 'a forced rebaseline records a clone between two crates' 0 --rebaseline --force
expect 'narrowed to the crate the clone counts in, a rebaseline passes' 0 -p alpha --rebaseline
holds 'a narrowed rebaseline keeps the clone counts' \
  '.clones == {"alpha": 1, "beta": 0, "gamma": 0, "inner": 0}' "$baseline"
expect 'with every crate measured, the clone is in the baseline' 0
rm "$ws/alpha/src/shared.rs" "$ws/beta/src/shared.rs"

# Test code is measured separately, wherever it is.
src=$ws/beta/src
mkdir -p "$src/device/checks" "$src/aux/verify"
cat >"$src/lib.rs" <<'RUST'
fn production() {}
#[cfg(not(test))]
mod runtime { fn kept() {} }
#[cfg(test)]
mod inline { fn excluded_inline() {} }
#[cfg(test)]
#[allow(dead_code)]
// SPDX-License-Identifier: ISC
mod decorated { fn excluded_decorated() {} }
#[test]
#[allow(dead_code)]
// SPDX-License-Identifier: ISC
fn excluded_function() {}
#[cfg(test)]
mod tests;
#[cfg(test)]
#[allow(dead_code)]
// SPDX-License-Identifier: ISC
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
printf 'fn excluded_standalone() {}\n' >"$src/tests.rs"
printf 'fn device_keep() {}\n#[cfg(test)]\nmod checks;\n' >"$src/device.rs"
printf 'fn excluded_device() {}\nmod child;\n' >"$src/device/checks.rs"
printf 'fn excluded_child() {}\n' >"$src/device/checks/child.rs"
printf 'fn aux_keep() {}\n#[cfg(test)]\nmod verify;\n' >"$src/aux/mod.rs"
printf 'fn excluded_mod_file() {}\nmod child;\n' >"$src/aux/verify/mod.rs"
printf 'fn excluded_mod_child() {}\n' >"$src/aux/verify/child.rs"
for side in a b; do
  cat >"$src/prod_$side.rs" <<'RUST'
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
  cat >"$src/hidden_$side.rs" <<'RUST'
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
  {
    printf 'fn anchor_%s() {}\n\n\n\n\n\n\n\n\n\n\n\n\n\n\n\n\n\n\n\n#[cfg(test)]\nmod cases {\n' "$side"
    cat "$src/hidden_$side.rs"
    printf '}\n'
  } >"$src/inline_$side.rs"
done
expect 'test code is measured apart' 0 -p beta --snapshot
holds 'code that ships, and its one clone' '
  (.functions | keys) == ["beta/src/aux/mod.rs::::aux_keep", "beta/src/device.rs::::device_keep",
    "beta/src/inline_a.rs::::anchor_a", "beta/src/inline_b.rs::::anchor_b",
    "beta/src/lib.rs::::production", "beta/src/lib.rs::module runtime::kept",
    "beta/src/prod_a.rs::::duplicated", "beta/src/prod_b.rs::::duplicated"]
  and .clones.beta == 1'
holds 'test code, and its clones' '
  (.tests | keys) == ["beta/src/aux/verify/child.rs::::excluded_mod_child",
    "beta/src/aux/verify/mod.rs::::excluded_mod_file",
    "beta/src/device/checks.rs::::excluded_device",
    "beta/src/device/checks/child.rs::::excluded_child",
    "beta/src/hidden_a.rs::::duplicated_test", "beta/src/hidden_b.rs::::duplicated_test",
    "beta/src/inline_a.rs::module cases::duplicated_test",
    "beta/src/inline_b.rs::module cases::duplicated_test",
    "beta/src/lib.rs::::excluded_function", "beta/src/lib.rs::module decorated::excluded_decorated",
    "beta/src/lib.rs::module inline::excluded_inline", "beta/src/tests.rs::::excluded_standalone"]
  and .test_clones.beta > 0'

jq -c --argjson fixtures "$fixtures" --argjson cases "$cases" \
  '. + {fixtures: $fixtures, integration: $cases}' "$scratch/unit.json"
