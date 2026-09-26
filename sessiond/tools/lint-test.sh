#!/bin/sh
cd "$(dirname "$0")/.." || exit 1

unset GIT_DIR GIT_WORK_TREE
fixture=$(mktemp -d) || exit 2
trap 'rm -rf "$fixture"' EXIT HUP INT TERM

crate() {
  mkdir -p "$1/src" "$1/tools"
  cp tools/lint.sh tools/diagnostics.jq "$1/tools/"
  cat >"$1/Cargo.toml" <<'TOML'
[package]
name = "fixture"
version = "0.0.0"
edition = "2021"

[workspace]
TOML
}

crate "$fixture/check"
printf '%s\n' 'pub fn given(x: u8) -> u8 { return x; }' >"$fixture/check/src/lib.rs"
cp "$fixture/check/src/lib.rs" "$fixture/check/before.rs"
git -C "$fixture/check" init -q

got=$(cd "$fixture/check" && CARGO_TARGET_DIR="$fixture/check/target" tools/lint.sh --check 2>/dev/null)
status=$?
cmp -s "$fixture/check/src/lib.rs" "$fixture/check/before.rs"
unchanged=$?

for tree in jj git neither; do
  crate "$fixture/$tree"
  printf '%s\n' 'pub fn none(v: &[u8]) -> bool {' '    v.len() == 0' '}' >"$fixture/$tree/src/lib.rs"
done
mkdir "$fixture/jj/.jj"
git -C "$fixture/git" init -q

fix() {
  got=$(cd "$fixture/$1" && CARGO_TARGET_DIR="$fixture/$1/target" tools/lint.sh 2>/dev/null)
  jq -nc --argjson status "$?" --arg got "$got" \
    --rawfile source "$fixture/$1/src/lib.rs" \
    '{status: $status, report: ($got | fromjson? // {error: $got}),
      body: ($source | split("\n")[1])}'
}
jj=$(fix jj)
git=$(fix git)
neither=$(fix neither)

report=$(jq -nc --argjson status "$status" --argjson unchanged "$unchanged" \
  --arg got "$got" --argjson jj "$jj" --argjson git "$git" --argjson neither "$neither" '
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
     want: {status: 2, codes: ["clippy::len_zero"], body: "    v.len() == 0"}}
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
