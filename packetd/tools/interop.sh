#!/bin/sh
# interop.sh — build LinBPQ, then run the tests that stand one up.
# Emits the same JSON shape as test.sh, nextest's status included.
# Exit 0 = clean, 2 = blocked: an error, a failed test, no test run,
# or nextest exiting nonzero.
#
# These tests are `#[ignore]`d, so `cargo nextest run` reports them as
# ignored rather than counting them as passed.  Nothing ran them, and a
# broken one sat in the suite unnoticed (usrv-861), so this is what runs
# them.
#
# The selection is `--run-ignored only`: every ignored test in the
# workspace, not a list of binaries to keep in sync.  A list is the
# thing that rots.  The simulation's module is left out: its ignored
# tests are its seeds and the properties it does not yet hold, and
# tools/sim.sh is what runs it.
#
# LINBPQ_BIN, if set, is taken as the operator's word for where a
# built LinBPQ is, and is neither built over nor removed.  Otherwise
# LinBPQ is built into this script's own cache: it builds in place, so
# LINBPQ_SRC's tree is copied there first, and rebuilt only when the
# binary is missing.  The build's last `sudo setcap` fails without a
# terminal, after the binary is linked, so its exit status is not the
# build's.
#
# Serially: each test takes five to seven ports from `free_ports`,
# which can only probe a port and let it go, so the more at once the
# wider the window for something else to take one.
cd "$(git rev-parse --show-toplevel)" || exit 1

unset OTEL_EXPORTER_OTLP_ENDPOINT OTEL_SERVICE_NAME
export NEXTEST_EXPERIMENTAL_LIBTEST_JSON=1

if [ -n "$LINBPQ_BIN" ]; then
  # The operator said where it is.  Never build over it, and never
  # delete it: this script only ever removes the cache it makes itself.
  [ -x "$LINBPQ_BIN/linbpq" ] || {
    echo "LINBPQ_BIN=$LINBPQ_BIN holds no built linbpq" >&2
    exit 2
  }
else
  src=${LINBPQ_SRC:-/home/cross/reference/linbpq}
  build=${TMPDIR:-/tmp}/linbpq-interop-build
  if [ ! -x "$build/linbpq" ]; then
    [ -d "$src" ] || { echo "no LinBPQ source at $src (set LINBPQ_SRC)" >&2; exit 2; }
    rm -rf "$build" || exit 2
    cp -r "$src" "$build" || exit 2
    (cd "$build" && make -j"$(nproc)") >"$build/build.log" 2>&1
    [ -x "$build/linbpq" ] || {
      echo "LinBPQ did not build; see $build/build.log" >&2
      tail -n 20 "$build/build.log" >&2
      exit 2
    }
  fi
  export LINBPQ_BIN="$build"
fi

log=$(mktemp) || exit 2
trap 'rm -f "$log"' EXIT HUP INT TERM

{
  cargo nextest run --workspace --run-ignored only -E 'not test(/^sim::/)' --test-threads 1 \
    --cargo-message-format json --message-format libtest-json-plus 2>"$log"
  printf '{"reason":"nextest","status":%d,"stderr":%s}\n' "$?" \
    "$(tail -n 30 "$log" | jq -Rs .)"
} | jq -s '
  { linbpq: env.LINBPQ_BIN,
    errors: [.[] | select(.reason == "compiler-message") | .message
        | select(.level == "warning" or .level == "error")
        | (.spans[] | select(.is_primary)) as $primary
        | {level, code: .code.code, message: .message,
           file: $primary.file_name, line: $primary.line_start,
           col: $primary.column_start,
           src: ($primary.text[0].text // null),
           fix: ([.children[] | (.spans // [])[]
                  | .suggested_replacement // empty] | .[0] // null)}]
      | unique,
    tests: {
      passed:   [.[] | select(.type == "test" and .event == "ok")]      | length,
      failed:   [.[] | select(.type == "test" and .event == "failed")]  | length,
      failures: [.[] | select(.type == "test" and .event == "failed")
                      | {name, exec_time, stdout}]},
    nextest: ([.[] | select(.reason == "nextest")] | first
              | if .status == 0 then {status} else {status, stderr} end)
  } | .tests.ran = (.tests.passed + .tests.failed)
    | .blocked = ((.errors | length) > 0 or .tests.failed > 0 or .tests.ran == 0
                  or .nextest.status != 0)
    | ., if .blocked then "" | halt_error(2) else empty end'
