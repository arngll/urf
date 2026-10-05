#!/bin/sh
# inventory-test.sh — specification for tools/inventory.jq, which holds
# the loom models and Kani harnesses that run to the inventory checked
# in beside them.  Each case states the exact result.  Emits JSON;
# exit 0 = every case holds, exit 2 = blocked.
cd "$(dirname "$0")/.." || exit 1

report=$(jq -nc -L tools '
  include "inventory";
  [
    {name: "everything listed ran and held",
     got: compare(["a", "b"]; [{name: "a", ok: true}, {name: "b", ok: true}]),
     want: {blocked: false, listed: 2, missing: [], unlisted: [], failed: []}},

    {name: "a listed one that did not run",
     got: compare(["a", "b"]; [{name: "a", ok: true}]),
     want: {blocked: true, listed: 2, missing: ["b"], unlisted: [], failed: []}},

    {name: "one that ran and is not listed",
     got: compare(["a"]; [{name: "a", ok: true}, {name: "new", ok: true}]),
     want: {blocked: true, listed: 1, missing: [], unlisted: ["new"], failed: []}},

    {name: "a listed one that ran and failed",
     got: compare(["a", "b"]; [{name: "a", ok: true}, {name: "b", ok: false}]),
     want: {blocked: true, listed: 2, missing: [], unlisted: [], failed: ["b"]}},

    {name: "nothing listed and nothing ran",
     got: compare([]; []),
     want: {blocked: true, listed: 0, missing: [], unlisted: [], failed: []}}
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
