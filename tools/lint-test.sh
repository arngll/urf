#!/bin/sh
# lint-test.sh — specification for tools/lint.sh:
# - --check leaves the tree as it found it, and blocks on an
#   unformatted file and on what clippy would fix;
# - its clippy --fix step applies a fix in a jj workspace (a .jj
#   directory and no .git) and in a git repository, and in a tree with
#   neither it refuses and reports the warning;
# - it lints a fuzz/ workspace beside the crate, naming its files
#   under fuzz/;
# - with -p it formats and fixes only the crate named, and leaves its
#   neighbor in the workspace as it was.
# It runs this repo's lint.sh on copies of fixture crates whose one
# function compares a length with zero.
# Emits JSON; exit 0 = every case holds, exit 2 = blocked.
cd "$(dirname "$0")/.." || exit 1

unset GIT_DIR GIT_WORK_TREE
fixtures=$(mktemp -d) || exit 2
trap 'rm -rf "$fixtures"' EXIT HUP INT TERM
# Each fixture is a tree of its own, so git must not find a repository
# that the temporary directory is inside.
export GIT_CEILING_DIRECTORIES="$fixtures"

manifest() {
  printf '[package]\nname = "%s"\nversion = "0.0.0"\nedition = "2021"\n' "$1"
}
crate() {
  mkdir -p "$1/src" "$1/tools"
  cp tools/lint.sh tools/diagnostics.jq "$1/tools/"
  { manifest fixture; printf '\n[workspace]\n'; } >"$1/Cargo.toml"
}
len_zero() {
  printf '%s\n' 'pub fn none(v: &[u8]) -> bool {' '    v.len() == 0' '}' >"$1"
}

crate "$fixtures/check"
printf '%s\n' 'pub fn given(x: u8) -> u8 { return x; }' >"$fixtures/check/src/lib.rs"
cp "$fixtures/check/src/lib.rs" "$fixtures/check/before.rs"
git -C "$fixtures/check" init -q

for tree in jj git neither; do
  crate "$fixtures/$tree"
  len_zero "$fixtures/$tree/src/lib.rs"
done
mkdir "$fixtures/jj/.jj"
git -C "$fixtures/git" init -q

crate "$fixtures/fuzzed"
printf 'pub fn none() {}\n' >"$fixtures/fuzzed/src/lib.rs"
mkdir -p "$fixtures/fuzzed/fuzz/src"
{ manifest fixture-fuzz; printf '\n[workspace]\n'; } >"$fixtures/fuzzed/fuzz/Cargo.toml"
len_zero "$fixtures/fuzzed/fuzz/src/lib.rs"

mkdir -p "$fixtures/narrow/tools" "$fixtures/narrow/a/src" "$fixtures/narrow/b/src"
cp tools/lint.sh tools/diagnostics.jq "$fixtures/narrow/tools/"
printf '[workspace]\nmembers = ["a", "b"]\nresolver = "2"\n' >"$fixtures/narrow/Cargo.toml"
for c in a b; do
  manifest "$c" >"$fixtures/narrow/$c/Cargo.toml"
  { printf '%s\n' 'pub fn spaced( ) {}'; cat <<'RS'
pub fn none(v: &[u8]) -> bool {
    v.len() == 0
}
RS
  } >"$fixtures/narrow/$c/src/lib.rs"
done
cp "$fixtures/narrow/b/src/lib.rs" "$fixtures/narrow/b-before.rs"
git -C "$fixtures/narrow" init -q

got=$(cd "$fixtures/check" && CARGO_TARGET_DIR="$fixtures/check/target" \
  tools/lint.sh --check 2>/dev/null)
check_status=$?
cmp -s "$fixtures/check/src/lib.rs" "$fixtures/check/before.rs"
unchanged=$?

# Lints tree $1 with the rest of the arguments, and prints the status,
# the report and the second line of the source.
fix() {
  tree=$1
  shift
  got=$(cd "$fixtures/$tree" && CARGO_TARGET_DIR="$fixtures/$tree/target" \
    tools/lint.sh "$@" 2>/dev/null)
  jq -nc --argjson status "$?" --arg got "$got" \
    --rawfile source "$fixtures/$tree/src/lib.rs" \
    '{status: $status, report: ($got | fromjson? // {error: $got}),
      body: ($source | split("\n")[1])}'
}
jj=$(fix jj)
git=$(fix git)
neither=$(fix neither)
fuzzed=$(fix fuzzed)
narrow=$(cd "$fixtures/narrow" && CARGO_TARGET_DIR="$fixtures/narrow/target" \
  tools/lint.sh -p a 2>/dev/null)
narrow_status=$?
cmp -s "$fixtures/narrow/b/src/lib.rs" "$fixtures/narrow/b-before.rs"
b_unchanged=$?

report=$(jq -nc --argjson status "$check_status" --argjson unchanged "$unchanged" \
  --arg got "$got" --argjson jj "$jj" --argjson git "$git" \
  --argjson neither "$neither" --argjson fuzzed "$fuzzed" \
  --arg narrow "$narrow" --argjson narrow_status "$narrow_status" \
  --argjson b_unchanged "$b_unchanged" \
  --rawfile a "$fixtures/narrow/a/src/lib.rs" '
  ($got | fromjson? // {error: $got}) as $report
  | def fixed: {status: 0, report: {ok: true, diagnostics: 0}, body: "    v.is_empty()"};
  [
    {name: "a check leaves the tree as it found it",
     got: {unchanged: ($unchanged == 0)},
     want: {unchanged: true}},
    {name: "a check blocks on an unformatted file and on what clippy would fix",
     got: {status: $status,
           found: ([$report | arrays | .[] | {code, file}] | sort)},
     want: {status: 2,
            found: [{code: "clippy::needless_return", file: "src/lib.rs"},
                    {code: "rustfmt", file: "src/lib.rs"}]}},
    {name: "the fix step applies its fix in a jj workspace",
     got: $jj, want: fixed},
    {name: "the fix step applies its fix in a git repository",
     got: $git, want: fixed},
    {name: "with neither, the fix step refuses and the warning is reported",
     got: ($neither | {status, codes: [.report | arrays | .[].code], body}),
     want: {status: 2, codes: ["clippy::len_zero"], body: "    v.len() == 0"}},
    {name: "a fuzz/ workspace is linted and its warning named under fuzz/",
     got: ($fuzzed | {status, files: [.report | arrays | .[].file],
                      codes: [.report | arrays | .[].code]}),
     want: {status: 2, files: ["fuzz/src/lib.rs"], codes: ["clippy::len_zero"]}},
    {name: "-p formats and fixes the crate named, and only it",
     got: {status: $narrow_status, report: ($narrow | fromjson? // {error: $narrow}),
           a: $a, b_unchanged: ($b_unchanged == 0)},
     want: {status: 0, report: {ok: true, diagnostics: 0},
            a: "pub fn spaced() {}\npub fn none(v: &[u8]) -> bool {\n    v.is_empty()\n}\n",
            b_unchanged: true}}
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
