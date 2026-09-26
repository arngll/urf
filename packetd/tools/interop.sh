#!/bin/sh
# interop.sh — build LinBPQ and JNOS2, then run the tests that stand them up.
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
# JNOS2_BIN is the same for JNOS2, naming a built `jnos` itself.
# Otherwise JNOS2 is built into this script's cache from JNOS2_SRC's
# 2.0q tree, VE4KLM's AX.25 2.2 patch and the loose files that
# overlay it, as the architecture document records: gcc 14 and later
# refuse its implicit declarations, /var/lock is not ours for its
# serial locks, and it runs headless, with no console to take a
# terminal.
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

if [ -n "$JNOS2_BIN" ]; then
  [ -x "$JNOS2_BIN" ] || {
    echo "JNOS2_BIN=$JNOS2_BIN is no built jnos" >&2
    exit 2
  }
else
  src=${JNOS2_SRC:-/home/cross/reference/jnos2}
  build=${TMPDIR:-/tmp}/jnos2-interop-build
  if [ ! -x "$build/jnos" ]; then
    [ -d "$src/2.0q" ] || { echo "no JNOS2 source at $src (set JNOS2_SRC)" >&2; exit 2; }
    rm -rf "$build" || exit 2
    cp -r "$src/2.0q" "$build" || exit 2
    (
      cd "$build" &&
        tar xf "$src/jnos_ax25_v2.2_patch.3.tar" &&
        chmod -R u+w . &&
        cp "$src/lapb.c" "$src/ax25dump.c" "$src/trace.c" . &&
        sed -i 's|^PATCHES = .*|& -DAX25_V22_Sep2017 -Wno-error=implicit-function-declaration -DLOCKDIR=\\"/tmp\\"|' makefile &&
        ./configure &&
        sed -i 's|^#undef HEADLESS|#define HEADLESS|' config.h &&
        make -j"$(nproc)"
    ) >"$build.log" 2>&1
    [ -x "$build/jnos" ] || {
      echo "JNOS2 did not build; see $build.log" >&2
      tail -n 20 "$build.log" >&2
      exit 2
    }
  fi
  export JNOS2_BIN="$build/jnos"
fi

log=$(mktemp) || exit 2
trap 'rm -f "$log"' EXIT HUP INT TERM

{
  cargo nextest run --workspace --run-ignored only -E 'not test(/^sim_tests::/)' --test-threads 1 \
    --cargo-message-format json --message-format libtest-json-plus 2>"$log"
  printf '{"reason":"nextest","status":%d,"stderr":%s}\n' "$?" \
    "$(tail -n 30 "$log" | jq -Rs .)"
} | jq -s -L tools '
  include "test-report";
  {linbpq: env.LINBPQ_BIN, jnos2: env.JNOS2_BIN} + report
  | .tests.ran = (.tests.passed + .tests.failed)
  | ., if .blocked then "" | halt_error(2) else empty end'
