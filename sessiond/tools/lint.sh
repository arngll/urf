#!/bin/sh
# lint.sh — clippy with auto-fix, rustdoc and cargo machete, then
# report remaining diagnostics as JSON.
# Lighter than verify-build.sh (no tests). Use for lint-only iteration.
cd "$(dirname "$0")/.." || exit 1

vcs=
if [ -d .jj ] && [ ! -e .git ]; then vcs=--allow-no-vcs; fi

if [ "$1" = --check ]; then
  unformatted=$(cargo fmt --all --check --message-format short 2>&1)
  fmt_status=$?
else
  cargo fmt --all
  cargo clippy --fix --allow-dirty $vcs --workspace --all-targets >/dev/null 2>&1
  unformatted=
  fmt_status=0
fi
{
  jq -n -L tools --arg status "$fmt_status" --arg output "$unformatted" \
    --arg root "$PWD/" 'include "diagnostics"; rustfmt_record | .status |= tonumber'
  cargo clippy -q --workspace --all-targets --message-format=json 2>/dev/null
  RUSTDOCFLAGS='-D warnings' cargo doc -q --no-deps --workspace --message-format=json 2>/dev/null
  machete=$(cargo machete 2>&1)
  jq -n -L tools --arg status "$?" --arg output "$machete" \
    'include "diagnostics"; machete_record | .status |= tonumber'
} | jq -L tools -s '
  include "diagnostics";
  diagnostics + unformatted_files + unused_dependencies
  | if length > 0 then ., ("" | halt_error(2))
    else {ok: true, diagnostics: 0} end'
