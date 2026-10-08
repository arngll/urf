#!/bin/sh
# coderabbit:ignore — internal build tool, not production code.
# verify-summary.sh — run tools/verify-build.sh (with its arguments,
# -p CRATE...) and emit a compact JSON summary.  Exits as it does.
cd "$(dirname "$0")/.." || exit 1
top=$(jj root 2>/dev/null || git rev-parse --show-toplevel 2>/dev/null) && cd "$top"

report=$(tools/verify-build.sh "$@" 2>/dev/null)
status=$?
printf '%s\n' "$report" | jq -c '{clippy: (.clippy | length), build: (.build | length),
  passed: .tests.passed, failed: .tests.failed, ignored: .tests.ignored,
  doctest: .doctest.status, blocked: .blocked}' || exit 1
exit $status
