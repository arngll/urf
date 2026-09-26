#!/bin/sh
# interop.sh — build ukza, then run the #[ignore]d tests that stand a
# live one up.  UKZA_SRC says where the ukza tree is.
# Exit 0 = clean, exit 2 = blocked.
cd "$(git rev-parse --show-toplevel)" || exit 1

unset OTEL_EXPORTER_OTLP_ENDPOINT OTEL_SERVICE_NAME
export NEXTEST_EXPERIMENTAL_LIBTEST_JSON=1

src=${UKZA_SRC:-/home/cross/projects/ukza}
[ -d "$src" ] || { echo "no ukza source at $src (set UKZA_SRC)" >&2; exit 2; }
(cd "$src" && cargo build --bins) >/dev/null 2>&1 || {
  echo "ukza did not build in $src" >&2
  (cd "$src" && cargo build --bins) 2>&1 | tail -n 20 >&2
  exit 2
}
export UKZA_BIN="$src/target/debug"

log=$(mktemp) || exit 2
trap 'rm -f "$log"' EXIT HUP INT TERM

live='binary(ukza) | binary(talk)'
{
  cargo nextest run --workspace --run-ignored only --test-threads 1 -E "$live" \
    --cargo-message-format json --message-format libtest-json-plus 2>"$log"
  printf '{"reason":"nextest","status":%d,"stderr":%s}\n' "$?" \
    "$(tail -n 30 "$log" | jq -Rs .)"
  cargo nextest list --workspace --run-ignored only -E "not ($live)" 2>/dev/null \
    | jq -R '{reason: "not_run", test: .}'
} | jq -L tools -s '
  include "diagnostics";
  { ukza: env.UKZA_BIN,
    errors: diagnostics,
    tests: {
      passed:   [.[] | select(.type == "test" and .event == "ok")]      | length,
      failed:   [.[] | select(.type == "test" and .event == "failed")]  | length,
      not_run:  [.[] | select(.reason == "not_run") | .test],
      failures: [.[] | select(.type == "test" and .event == "failed")
                      | {name, exec_time, stdout}]},
    nextest: ([.[] | select(.reason == "nextest")] | first
              | if .status == 0 then {status} else {status, stderr} end)
  } | .tests.ran = (.tests.passed + .tests.failed)
    | .blocked = ((.errors | length) > 0 or .tests.failed > 0 or .tests.ran == 0
      or .nextest.status != 0)
    | ., if .blocked then "" | halt_error(2) else empty end'
