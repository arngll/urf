#!/bin/sh
# check.sh — quick compile check; emit JSON diagnostics only.
# Exit 0 = clean, exit 2 = errors/warnings.
cd "$(git rev-parse --show-toplevel)" || exit 1

cargo check -q --workspace --all-targets --message-format=json 2>/dev/null | jq -L tools -s '
  include "diagnostics";
  diagnostics
  | if length > 0 then ., "" | halt_error(2)
    else {ok: true, diagnostics: 0} end'
