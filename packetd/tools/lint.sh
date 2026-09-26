#!/bin/sh
# lint.sh — clippy with auto-fix, then report remaining diagnostics as JSON.
# Lighter than verify-build.sh (no tests). Use for lint-only iteration.
cd "$(dirname "$0")/.." || exit 1

# cargo clippy --fix refuses a tree with no version control it knows,
# and a jj workspace has a .jj directory but no .git; jj snapshots the
# working copy, so there the fix can be undone and is allowed.
# Anywhere else cargo decides (ukza-831.106).
vcs=
if [ -d .jj ] && [ ! -e .git ]; then vcs=--allow-no-vcs; fi

cargo fmt
cargo clippy --fix --allow-dirty $vcs --workspace --all-targets >/dev/null 2>&1
cargo clippy -q --workspace --all-targets --message-format=json 2>/dev/null | jq -s '
  [.[] | select(.reason == "compiler-message") | .message
      | select(.level == "warning" or .level == "error")
      | (.spans[] | select(.is_primary)) as $primary
      | {level, code: .code.code, message: .message,
         file: $primary.file_name, line: $primary.line_start,
         col: $primary.column_start,
         src: ($primary.text[0].text // null),
         fix: ([.children[] | (.spans // [])[]
                | .suggested_replacement // empty] | .[0] // null)}]
  | unique
  | if length > 0 then ., ("" | halt_error(2))
    else {ok: true, diagnostics: 0} end'
