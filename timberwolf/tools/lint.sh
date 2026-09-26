#!/bin/sh
# lint.sh — clippy with auto-fix, then report remaining diagnostics as JSON.
# Lighter than verify-build.sh (no tests). Use for lint-only iteration.
cd "$(dirname "$0")/.." || exit 1

vcs=
if [ -d .jj ] && [ ! -e .git ]; then vcs=--allow-no-vcs; fi

# The fuzz targets are a cargo workspace of their own, fuzz/, checked
# with the same stable toolchain when the tree has one.
fuzz=
if [ -f fuzz/Cargo.toml ]; then fuzz=fuzz/Cargo.toml; fi

cargo fmt
[ -z "$fuzz" ] || cargo fmt --manifest-path "$fuzz"
cargo clippy --fix --allow-dirty $vcs --workspace --all-targets >/dev/null 2>&1
[ -z "$fuzz" ] || cargo clippy --fix --allow-dirty $vcs --manifest-path "$fuzz" \
  --all-targets >/dev/null 2>&1
{
  cargo clippy -q --workspace --all-targets --message-format=json
  [ -z "$fuzz" ] || cargo clippy -q --manifest-path "$fuzz" --all-targets --message-format=json
} 2>/dev/null | jq -s '
  [.[] | select(.reason == "compiler-message")
      | (if (.manifest_path // "") | endswith("/fuzz/Cargo.toml") then "fuzz/" else "" end)
        as $root
      | .message
      | select(.level == "warning" or .level == "error")
      | (.spans[] | select(.is_primary)) as $primary
      | {level, code: .code.code, message: .message,
         file: ($root + $primary.file_name), line: $primary.line_start,
         col: $primary.column_start,
         src: ($primary.text[0].text // null),
         fix: ([.children[] | (.spans // [])[]
                | .suggested_replacement // empty] | .[0] // null)}]
  | unique
  | if length > 0 then ., ("" | halt_error(2))
    else {ok: true, diagnostics: 0} end'
