#!/bin/sh
# lint-test.sh — specification for tools/lint.sh: its clippy --fix step
# applies a fix in a jj workspace (a .jj directory and no .git) and in a
# git repository, and refuses in a tree with neither, which then reports
# the warning it left; and it lints a fuzz/ workspace beside the crate,
# naming its files under fuzz/.
# It runs this repo's lint.sh on copies of a fixture crate whose one
# function compares a length with zero; in the fuzz case the crate is
# clean and the same function is in fuzz/.
# Emits JSON; exit 0 = every case holds, exit 2 = blocked.
cd "$(dirname "$0")/.." || exit 1

unset GIT_DIR GIT_WORK_TREE
fixtures=$(mktemp -d) || exit 2
trap 'rm -rf "$fixtures"' EXIT HUP INT TERM

for tree in jj git neither; do
  mkdir -p "$fixtures/$tree/src" "$fixtures/$tree/tools"
  cp tools/lint.sh "$fixtures/$tree/tools/"
  cat >"$fixtures/$tree/Cargo.toml" <<'EOF'
[package]
name = "fixture"
version = "0.0.0"
edition = "2021"

[workspace]
EOF
  cat >"$fixtures/$tree/src/lib.rs" <<'EOF'
pub fn none(v: &[u8]) -> bool {
    v.len() == 0
}
EOF
done
mkdir -p "$fixtures/fuzzed/src" "$fixtures/fuzzed/tools" "$fixtures/fuzzed/fuzz"
cp tools/lint.sh "$fixtures/fuzzed/tools/"
cp "$fixtures/neither/Cargo.toml" "$fixtures/fuzzed/Cargo.toml"
printf 'pub fn none() {}\n' >"$fixtures/fuzzed/src/lib.rs"
sed 's/^name = "fixture"$/name = "fixture-fuzz"/' "$fixtures/neither/Cargo.toml" \
  >"$fixtures/fuzzed/fuzz/Cargo.toml"
cp -r "$fixtures/neither/src" "$fixtures/fuzzed/fuzz/src"
mkdir "$fixtures/jj/.jj"
git -C "$fixtures/git" init -q

run() {
  got=$(cd "$fixtures/$1" && CARGO_TARGET_DIR="$fixtures/$1/target" \
    tools/lint.sh 2>/dev/null)
  jq -nc --argjson status "$?" --arg got "$got" \
    --rawfile source "$fixtures/$1/src/lib.rs" \
    '{status: $status, report: ($got | fromjson? // {error: $got}),
      body: ($source | split("\n")[1])}'
}
jj=$(run jj)
git=$(run git)
neither=$(run neither)
fuzzed=$(run fuzzed)

report=$(jq -nc --argjson jj "$jj" --argjson git "$git" \
  --argjson neither "$neither" --argjson fuzzed "$fuzzed" '
  def fixed: {status: 0, report: {ok: true, diagnostics: 0},
              body: "    v.is_empty()"};
  [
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
     want: {status: 2, files: ["fuzz/src/lib.rs"], codes: ["clippy::len_zero"]}}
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
