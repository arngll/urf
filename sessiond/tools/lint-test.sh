#!/bin/sh
cd "$(dirname "$0")/.." || exit 1

unset GIT_DIR GIT_WORK_TREE
fixture=$(mktemp -d) || exit 2
trap 'rm -rf "$fixture"' EXIT HUP INT TERM

mkdir -p "$fixture/src" "$fixture/tools"
cp tools/lint.sh tools/diagnostics.jq "$fixture/tools/"
cat >"$fixture/Cargo.toml" <<'TOML'
[package]
name = "fixture"
version = "0.0.0"
edition = "2021"

[workspace]
TOML
printf '%s\n' 'pub fn given(x: u8) -> u8 { return x; }' >"$fixture/src/lib.rs"
cp "$fixture/src/lib.rs" "$fixture/before.rs"
git -C "$fixture" init -q

got=$(cd "$fixture" && CARGO_TARGET_DIR="$fixture/target" tools/lint.sh --check 2>/dev/null)
status=$?
cmp -s "$fixture/src/lib.rs" "$fixture/before.rs"
unchanged=$?

report=$(jq -nc --argjson status "$status" --argjson unchanged "$unchanged" \
  --arg got "$got" '
  ($got | fromjson? // {error: $got}) as $report
  | [
    {name: "a check leaves the tree as it found it",
     got: {unchanged: ($unchanged == 0)},
     want: {unchanged: true}},
    {name: "a check blocks on an unformatted file and on what clippy would fix",
     got: {status: $status,
           found: ([$report | arrays | .[] | {code, file}] | sort)},
     want: {status: 2,
            found: [{code: "clippy::needless_return", file: "src/lib.rs"},
                    {code: "rustfmt", file: "src/lib.rs"}]}}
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
