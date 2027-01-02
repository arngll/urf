#!/bin/sh
# interop.sh — the live tests: build the workspace's binaries, build or
# find LinBPQ, JNOS2, Direwolf, OpenTNC, rax25, libax25, ax25-apps, ax25-tools
# and FPAC, then run every test of the package interop, which stands them up --
# packetd against LinBPQ, JNOS2, Direwolf, rax25, and Linux, FluxNet and OpenTNC
# in a virtual machine, lsockemud against programs built with libax25, and
# the workspace's daemons (stationd, ubbnode, kissemud, aprsd, ipgated)
# against a live packetd -- and the workspace's `#[ignore]`d unit tests.
#
#   tools/interop.sh [PEER]...
#
# PEER is one of interop's test binaries: linbpq, jnos2, direwolf,
# opentnc, rax25, linux, fluxnet, libax25, fpac or ours.  With any named, only their
# tests run.
#
# Emits the same JSON shape as test.sh, nextest's status included, with
# where it found packetd and each of the others.  Exit 0 = clean,
# 2 = blocked: an error, a failed test, no test run, nextest exiting
# nonzero, or a dependency missing; 1 = this script failed.
#
# The default nextest profile leaves the package interop out, so `cargo
# nextest run` does not run these tests.  Nothing ran them, and a
# broken one sat in the suite unnoticed, so this is what runs
# them, with the nextest profile named interop.
#
# The unit tests are selected with `--run-ignored only`: every ignored
# test in the workspace, not a list of binaries to keep in sync.  A list
# is the thing that rots.  What is left out is named in $skip below, and
# each skipped test is listed under `tests.skipped`:
#   - packetd's, stationd's and ubbnode's simulation modules: their
#     ignored tests are their seeds and the properties they do not yet
#     hold, and tools/sim.sh runs them;
#   - twgpu: its ignored tests need a real GPU, not a live daemon;
#   - twmodem's psk_clean and testutil's coverage_self_test_holds:
#     ignored as known failures, not as live tests.
#
# The workspace's binaries are built first and PACKETD_BIN names the
# directory they land in, which must hold packetd, ether and call
# (testkit/src/packetd.rs).
#
# LINBPQ_BIN, if set, is taken as the operator's word for where a
# built LinBPQ is, and is neither built over nor removed.  Otherwise
# LinBPQ is built into this script's own cache: it builds in place, so
# LINBPQ_SRC's tree is copied there first, and rebuilt only when the
# binary or the correction to its IP gateway is missing.  The
# makefile's last `sudo setcap` is taken out of the copy.
#
# JNOS2_BIN is the same for JNOS2, naming a built `jnos` itself.
# Otherwise JNOS2 is built into this script's cache from JNOS2_SRC's
# 2.0q tree, VE4KLM's AX.25 2.2 patch and the loose files that
# overlay it, as the architecture document records: gcc 14 and later
# refuse its implicit declarations, /var/lock is not ours for its
# serial locks, and it runs headless, with no console to take a
# terminal.
#
# Any of these programs that is not there -- no source, a
# LINBPQ_BIN, JNOS2_BIN, DIREWOLF_BIN or OPENTNC_BIN that names nothing built, or a
# build that fails -- is a missing dependency, not a failure: the tests
# that need it ($needs_* below) are not run, the reason is under
# `missing`, and the tests are listed under `tests.missing_dependency`
# with what they need.  Everything else still runs, and the gate is
# blocked.
#
# Serially: each test takes five to seven ports from `free_ports`,
# which can only probe a port and let it go, so the more at once the
# wider the window for something else to take one.
cd "$(jj root 2>/dev/null || git rev-parse --show-toplevel)" || exit 1

unset OTEL_EXPORTER_OTLP_ENDPOINT OTEL_SERVICE_NAME PROGRAMS_BUILT_WITH
export NEXTEST_EXPERIMENTAL_LIBTEST_JSON=1

skip='((package(packetd) | package(stationd) | package(ubbnode)) & test(/^sim_tests::/)) | package(twgpu) | binary_id(twmodem::psk_clean) | (binary_id(testutil::coverage_gate) & test(=coverage_self_test_holds))'
needs_linbpq='binary_id(interop::linbpq)'
needs_jnos2='binary_id(interop::jnos2)'
over_audio='(binary_id(interop::direwolf) & test(/^packetd::audio::/))'
needs_direwolf="(binary_id(interop::direwolf) & not $over_audio)"
needs_opentnc='binary_id(interop::opentnc)'
needs_rax25='binary_id(interop::rax25)'
built_with_libax25='(binary_id(interop::libax25) & test(/^lsockemud::built_with_libax25::/))'
needs_libax25='(binary_id(interop::libax25) & test(/^lsockemud::(built_with_libax25|built_with_librax25|libax25|answer|datagram)::/))'
needs_ax25apps='(binary_id(interop::libax25) & test(/^lsockemud::(built_with_libax25|call|listen|netrom|rose|axctl|ax25mond|ax25rtd)::/))'
needs_ax25tools='(binary_id(interop::libax25) & test(/^lsockemud::(built_with_libax25|ax25d|beacon|user_access|user_call|axparms|axctl|nrparms|rsparms|mheardd|ax25mond|axspawn|netromd|attach|kissparms|rxecho|axwrapper|axgetput|ttylinkd)::/))'
needs_fakeroot='(binary_id(interop::libax25) & test(/^lsockemud::(ax25d|user_access|axspawn|axwrapper|axgetput|ttylinkd)::/))'
needs_fpac="(binary_id(interop::fpac) | $built_with_libax25)"
needs_ax25apps_librax25='(binary_id(interop::libax25) & test(/^lsockemud::built_with_librax25::/))'
needs_linux_vm="(binary_id(interop::linux) | binary_id(interop::fluxnet) | $needs_opentnc | $over_audio)"

usage() {
  jq -nc '{blocked: true, error: "usage: tools/interop.sh [PEER]..., PEER being linbpq, jnos2, direwolf, opentnc, rax25, linux, fluxnet, libax25, fpac or ours"}'
  exit 2
}
selected=
for peer in "$@"; do
  case $peer in
    linbpq | jnos2 | direwolf | opentnc | rax25 | linux | fluxnet | libax25 | fpac | ours)
      selected="${selected:+$selected | }binary_id(interop::$peer)" ;;
    *) usage ;;
  esac
done
if [ -n "$selected" ]; then
  selection='-p interop'
else
  selection=--workspace
  selected='package(interop)'
fi

cache=${TMPDIR:-/tmp}

unbuilt() {
  directory=$1
  shift
  for program in "$@"; do
    [ -x "$directory/$program" ] || printf '%s ' "$program"
  done
}

linbpq_missing=
if [ -n "$LINBPQ_BIN" ]; then
  # The operator said where it is.  Never build over it, and never
  # delete it: this script only ever removes the cache it makes itself.
  [ -x "$LINBPQ_BIN/linbpq" ] || linbpq_missing="LINBPQ_BIN=$LINBPQ_BIN holds no built linbpq"
else
  src=${LINBPQ_SRC:-/home/cross/reference/linbpq}
  build=$cache/linbpq-interop-build
  correction='Block += sizeof(void *) - 4;'
  if [ -x "$build/linbpq" ] && grep -qsF "$correction" "$build/IPCode.c"; then
    :
  elif [ ! -d "$src" ]; then
    linbpq_missing="no LinBPQ source at $src (set LINBPQ_SRC or LINBPQ_BIN)"
  else
    rm -rf "$build" && cp -r "$src" "$build" || exit 1
    (
      cd "$build" &&
        rm -f linbpq &&
        sed -i '/sudo setcap/d' makefile &&
        sed -i "/^static VOID SendNetFrame(/,/^}/s/^\tif (Len > MAXDATA)\(\r*\)\$/\t$correction\1\n&/" IPCode.c &&
        grep -F "$correction" IPCode.c &&
        make -j"$(nproc)"
    ) >"$build/build.log" 2>&1
    [ -x "$build/linbpq" ] || {
      linbpq_missing="LinBPQ did not build; see $build/build.log"
      tail -n 20 "$build/build.log" >&2
    }
  fi
  [ -n "$linbpq_missing" ] || export LINBPQ_BIN="$build"
fi

jnos2_missing=
if [ -n "$JNOS2_BIN" ]; then
  [ -x "$JNOS2_BIN" ] || jnos2_missing="JNOS2_BIN=$JNOS2_BIN is no built jnos"
else
  src=${JNOS2_SRC:-/home/cross/reference/jnos2}
  build=$cache/jnos2-interop-build
  if [ -x "$build/jnos" ]; then
    :
  elif [ ! -d "$src/2.0q" ]; then
    jnos2_missing="no JNOS2 source at $src (set JNOS2_SRC or JNOS2_BIN)"
  else
    rm -rf "$build" && cp -r "$src/2.0q" "$build" || exit 1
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
      jnos2_missing="JNOS2 did not build; see $build.log"
      tail -n 20 "$build.log" >&2
    }
  fi
  [ -n "$jnos2_missing" ] || export JNOS2_BIN="$build/jnos"
fi

direwolf_missing=
if [ -n "$DIREWOLF_BIN" ]; then
  [ -x "$DIREWOLF_BIN" ] || direwolf_missing="DIREWOLF_BIN=$DIREWOLF_BIN is no built direwolf"
else
  src=${DIREWOLF_SRC:-/home/cross/reference/direwolf}
  build=$cache/direwolf-interop-build
  direwolf=$build/build/src/direwolf
  network='save_audio_config_p->chan_medium[chan] == MEDIUM_NETTNC'
  send="if ($network) { tq_append (chan, prio, pp); return; }"
  seize="if ($network) { dlq_seize_confirm (chan); return; }"
  if [ -x "$direwolf" ] && grep -qsF "$seize" "$build/src/tq.c"; then
    :
  elif [ ! -d "$src" ]; then
    direwolf_missing="no Direwolf source at $src (set DIREWOLF_SRC or DIREWOLF_BIN)"
  else
    rm -rf "$build" && cp -r "$src" "$build" || exit 1
    (
      cd "$build" &&
        sed -i 's/nchan >= MAX_RADIO_CHANS/nchan > 0/' src/config.c &&
        sed -i 's/chan_medium\[chan\] == MEDIUM_RADIO/chan_medium[chan] != MEDIUM_NONE/' src/server.c &&
        sed -i -e 's/^#include "nettnc.h"/&\n#include "dlq.h"/' \
          -e "/^void lm_data_request (/,/^}/s/^\tif (chan < 0 /\t$send\n&/" \
          -e "/^void lm_seize_request (/,/^}/s/^\tif (chan < 0 /\t$seize\n&/" src/tq.c &&
        grep -F 'nchan > 0' src/config.c &&
        grep -F 'chan_medium[chan] != MEDIUM_NONE' src/server.c &&
        grep -F "$send" src/tq.c &&
        grep -F "$seize" src/tq.c &&
        cmake -S . -B build -DUNITTEST=OFF -DOPTIONAL_DNSSD=OFF -DCMAKE_DISABLE_FIND_PACKAGE_GPSD=ON \
          -DCMAKE_DISABLE_FIND_PACKAGE_hamlib=ON -DCMAKE_DISABLE_FIND_PACKAGE_gpiod=ON &&
        cmake --build build --target direwolf -j "$(nproc)"
    ) >"$build.log" 2>&1
    [ -x "$direwolf" ] || {
      direwolf_missing="Direwolf did not build; see $build.log"
      tail -n 20 "$build.log" >&2
    }
  fi
  [ -n "$direwolf_missing" ] || export DIREWOLF_BIN="$direwolf"
fi

opentnc_missing=
if [ -n "$OPENTNC_BIN" ]; then
  [ -x "$OPENTNC_BIN" ] || opentnc_missing="OPENTNC_BIN=$OPENTNC_BIN is no built OpenTNC"
else
  src=${OPENTNC_SRC:-/home/cross/reference/opentnc}
  zephyr=${ZEPHYR_BASE:-$cache/zephyr-interop-4.5.1/zephyr}
  build=$cache/opentnc-interop-build
  opentnc=$build/build/zephyr/zephyr.exe
  console='if (tnc_state.kiss_mode) kiss_decode_bytes_from_host(\&rx_buffer, 1); else ring_buf_put(\&host_inputbuffer, \&rx_buffer, 1);'
  room='(tnc_state.kiss_mode || ring_buf_space_get(\&host_inputbuffer) > 0) \&\& uart_poll_in(uart, \&rx_buffer) == 0'
  output='if (tx_avail <= 0) tx_avail = ring_buf_get(\&host_outputbuffer, tx_buffer, sizeof(tx_buffer));'
  phase='offset = (offset + cycles_per_sine_step * sinetable_count) % (sinetable_count * sample_rate);'
  if [ -x "$opentnc" ] && grep -qsF "$phase" "$build/src/board_posix.c"; then
    :
  elif [ ! -d "$src" ]; then
    opentnc_missing="no OpenTNC source at $src (set OPENTNC_SRC or OPENTNC_BIN)"
  elif [ ! -e "$src/libcorrect/CMakeLists.txt" ] || [ ! -e "$src/zlib/CMakeLists.txt" ]; then
    opentnc_missing="the submodules of OpenTNC are not checked out at $src"
  elif [ ! -d "$zephyr" ]; then
    opentnc_missing="no Zephyr at $zephyr to build OpenTNC with (set ZEPHYR_BASE or OPENTNC_BIN)"
  else
    rm -rf "$build" && cp -r "$src" "$build" || exit 1
    (
      cd "$build" &&
        sed -i -e "s/^\\( *\\)kiss_decode_bytes_from_host(&rx_buffer, 1);/\\1$console/" \
          -e "s/^    while (uart_poll_in(uart, &rx_buffer) == 0) {/    while ($room) {/" \
          -e "s/^\\( *\\)int tx_avail = kiss_encode_bytes_to_host(tx_buffer, sizeof(tx_buffer));/&\\n\\1$output/" \
          -e 's/^  tnc_state.kiss_mode = true;/  tnc_state.kiss_mode = false;/' \
          -e 's/^\( *\)LOG_DBG("Feeding samples");/&\n\1k_sleep(K_MSEC(5));/' \
          -e 's|^  cycles_per_sine_step = sys_clock_hw_cycles_per_sec() / hz / sinetable_count;|  cycles_per_sine_step = hz;|' \
          -e '/^    uint32_t cycle_delta =$/,/^        sys_clock_hw_cycles_per_sec/d' \
          -e '/^    uint32_t steps_to_increment = cycle_delta/d' \
          -e "s|^    offset = (offset + steps_to_increment) % sinetable_count;|    const int sample_rate = BAUDRATE * 8 * OVERSAMPLING;\\n    $phase|" \
          -e 's|^    int16_t sample = sinetable\[offset\];|    int16_t sample = sinetable[offset / sample_rate];|' src/board_posix.c &&
        grep -F 'else ring_buf_put(&host_inputbuffer, &rx_buffer, 1);' src/board_posix.c &&
        grep -F 'ring_buf_space_get(&host_inputbuffer) > 0' src/board_posix.c &&
        grep -F 'tx_avail = ring_buf_get(&host_outputbuffer' src/board_posix.c &&
        grep -F 'tnc_state.kiss_mode = false;' src/board_posix.c &&
        grep -F 'k_sleep(K_MSEC(5));' src/board_posix.c &&
        grep -F 'cycles_per_sine_step = hz;' src/board_posix.c &&
        grep -F "$phase" src/board_posix.c &&
        grep -F 'sinetable[offset / sample_rate]' src/board_posix.c &&
        ! grep -F 'steps_to_increment' src/board_posix.c &&
        PATH=${zephyr%/*}/venv/bin:$PATH ZEPHYR_BASE=$zephyr ZEPHYR_TOOLCHAIN_VARIANT=host \
          cmake -G Ninja -S . -B build -DBOARD=native_sim/native/64 \
          -DCMAKE_POLICY_VERSION_MINIMUM=3.5 -DCONFIG_SYS_CLOCK_TICKS_PER_SEC=1000 &&
        cmake --build build
    ) >"$build.log" 2>&1
    [ -x "$opentnc" ] || {
      opentnc_missing="OpenTNC did not build; see $build.log"
      tail -n 20 "$build.log" >&2
    }
  fi
  [ -n "$opentnc_missing" ] || export OPENTNC_BIN="$opentnc"
fi

target=$(cargo metadata --no-deps --format-version 1 | jq -r .target_directory) || exit 1

libax25_pin=a98e2af
ax25apps_pin=0ebb5a1
ax25tools_pin=5b4b17b
fpac_pin=v4.2.2
rax25_pin=8e81f8f

libax25_missing=
src=${LIBAX25_SRC:-/home/cross/reference/libax25}
prefix=$cache/libax25-interop-$libax25_pin
build=$prefix-build
if [ -e "$prefix/lib/libax25.so" ]; then
  :
elif ! git -C "$src" cat-file -e "$libax25_pin^{commit}" 2>/dev/null; then
  libax25_missing="no libax25 $libax25_pin at $src (set LIBAX25_SRC)"
else
  rm -rf "$build" "$prefix" && mkdir "$build" || exit 1
  (
    git -C "$src" archive "$libax25_pin" | tar x -C "$build" &&
      cd "$build" &&
      printf 'int axsock_debug;\n' >>axconfig.c &&
      autoreconf --install --force &&
      ./configure --prefix="$prefix" --sysconfdir="$prefix/etc" &&
      make -j"$(nproc)" &&
      make install &&
      install -m 644 netax25/wampes_client.h "$prefix/include/netax25/"
  ) >"$build.log" 2>&1
  [ -e "$prefix/lib/libax25.so" ] || {
    libax25_missing="libax25 did not build; see $build.log"
    tail -n 20 "$build.log" >&2
  }
fi
[ -n "$libax25_missing" ] || export LIBAX25_PREFIX="$prefix"

rax25_missing=
src=${RAX25_SRC:-/home/cross/reference/rax25}
build=$cache/rax25-interop-$rax25_pin
rax25_programs='async_client async_server kiss_loss_proxy'
if [ -z "$(unbuilt "$build/target/debug/examples" $rax25_programs)" ]; then
  :
elif ! git -C "$src" cat-file -e "$rax25_pin^{commit}" 2>/dev/null; then
  rax25_missing="no rax25 $rax25_pin at $src (set RAX25_SRC)"
else
  rm -rf "$build" && mkdir "$build" || exit 1
  (
    git -C "$src" archive "$rax25_pin" | tar x -C "$build" &&
      cd "$build" &&
      cargo build --locked --features async --target-dir "$build/target" \
        --example async_client --example async_server --example kiss_loss_proxy
  ) >"$build.log" 2>&1
  missing=$(unbuilt "$build/target/debug/examples" $rax25_programs)
  [ -z "$missing" ] || {
    rax25_missing="rax25 did not build ${missing% }; see $build.log"
    tail -n 20 "$build.log" >&2
  }
fi
[ -n "$rax25_missing" ] || export RAX25_BIN="$build/target/debug/examples"

librax25_missing=
librax25_prefix=$cache/librax25-interop
librax25_headers=$(cat librax25/include/netax25/*.h | sha256sum | cut -c1-8)
rm -rf "$librax25_prefix"
{
  cargo build --package librax25 --lib &&
    librax25/install.sh "$target/debug/librax25.so" "$librax25_prefix"
} >"$librax25_prefix.log" 2>&1 || {
  librax25_missing="librax25 did not build; see $librax25_prefix.log"
  tail -n 20 "$librax25_prefix.log" >&2
}
[ -n "$librax25_missing" ] || export LIBRAX25_PREFIX="$librax25_prefix"

libax25_cppflags="-I$LIBAX25_PREFIX/include"
libax25_ldflags="-L$LIBAX25_PREFIX/lib -Wl,-rpath,$LIBAX25_PREFIX/lib"
librax25_cppflags="-I$librax25_prefix/include/rax25"
librax25_ldflags="-L$librax25_prefix/lib/rax25 -Wl,-rpath,$librax25_prefix/lib"

ax25apps_programs='bin/call bin/listen sbin/ax25mond sbin/ax25rtd sbin/ax25rtctl'
build_ax25apps() {
  prefix=$1
  cppflags=$2
  ldflags=$3
  src=${AX25APPS_SRC:-/home/cross/reference/ax25-apps}
  build=$prefix-build
  if [ -z "$(unbuilt "$prefix" $ax25apps_programs)" ]; then
    return
  elif ! git -C "$src" cat-file -e "$ax25apps_pin^{commit}" 2>/dev/null; then
    echo "no ax25-apps $ax25apps_pin at $src (set AX25APPS_SRC)"
    return
  fi
  rm -rf "$build" "$prefix" && mkdir -p "$build/include" || exit 1
  (
    git -C "$src" archive "$ax25apps_pin" | tar x -C "$build" &&
      ln -s "$(pkg-config --variable=includedir ncursesw)" "$build/include/ncursesw" &&
      cd "$build" &&
      autoreconf --install --force &&
      ./configure --prefix="$prefix" \
        CPPFLAGS="-I$build/include $cppflags" \
        LDFLAGS="$ldflags" &&
      for directory in call listen ax25mond ax25rtd; do
        make -C "$directory" -j"$(nproc)" &&
          make -C "$directory" install || exit 1
      done
  ) >"$build.log" 2>&1
  missing=$(unbuilt "$prefix" $ax25apps_programs)
  [ -z "$missing" ] || {
    echo "ax25-apps did not build ${missing% }; see $build.log"
    tail -n 20 "$build.log" >&2
  }
}

ax25apps_prefix=$cache/ax25-apps-interop-$ax25apps_pin-$libax25_pin
if [ -n "$libax25_missing" ]; then
  ax25apps_missing="ax25-apps needs libax25, which is missing"
else
  ax25apps_missing=$(build_ax25apps "$ax25apps_prefix" "$libax25_cppflags" "$libax25_ldflags") || exit 1
fi
[ -n "$ax25apps_missing" ] || export AX25APPS_PREFIX="$ax25apps_prefix"

ax25apps_prefix=$cache/ax25-apps-interop-$ax25apps_pin-librax25-$librax25_headers
if [ -n "$librax25_missing" ]; then
  ax25apps_librax25_missing="ax25-apps needs librax25, which is missing"
else
  ax25apps_librax25_missing=$(build_ax25apps "$ax25apps_prefix" "$librax25_cppflags" "$librax25_ldflags") || exit 1
fi
[ -n "$ax25apps_librax25_missing" ] || export AX25APPS_LIBRAX25_PREFIX="$ax25apps_prefix"

fakeroot_missing=
command -v fakeroot >/dev/null ||
  fakeroot_missing="ax25d sets its service's groups, which only root may, and there is no fakeroot"

ax25tools_programs='sbin/ax25d sbin/axctl sbin/axparms sbin/axspawn sbin/axwrapper sbin/beacon
  sbin/mheardd sbin/rxecho bin/mheard bin/axgetput bin/bget bin/bput sbin/kissparms sbin/netromd
  sbin/nrattach sbin/nrparms sbin/rsattach sbin/rsdwnlnk sbin/rsparms sbin/ttylinkd
  sbin/ax25_call sbin/netrom_call sbin/rose_call'
build_ax25tools() {
  prefix=$1
  cppflags=$2
  ldflags=$3
  src=${AX25TOOLS_SRC:-/home/cross/reference/ax25-tools}
  build=$prefix-build
  if [ -z "$(unbuilt "$prefix" $ax25tools_programs)" ]; then
    return
  elif ! git -C "$src" cat-file -e "$ax25tools_pin^{commit}" 2>/dev/null; then
    echo "no ax25-tools $ax25tools_pin at $src (set AX25TOOLS_SRC)"
    return
  fi
  rm -rf "$build" "$prefix" && mkdir "$build" || exit 1
  (
    git -C "$src" archive "$ax25tools_pin" | tar x -C "$build" &&
      cd "$build" &&
      autoreconf --install --force &&
      ./configure --prefix="$prefix" \
        CPPFLAGS="$cppflags" \
        LDFLAGS="$ldflags" &&
      make scm-version.h &&
      make -C ax25 -j"$(nproc)" install-sbinPROGRAMS install-binPROGRAMS install-man \
        sbin_PROGRAMS="ax25d axctl axparms axspawn axwrapper beacon mheardd rxecho" \
        bin_PROGRAMS="mheard" &&
      make -C ax25/axgetput -j"$(nproc)" install &&
      make -C kiss -j"$(nproc)" install-sbinPROGRAMS install-man sbin_PROGRAMS="kissparms" \
        kissparms_OBJECTS="kissparms.o" &&
      make -C netrom -j"$(nproc)" install-sbinPROGRAMS install-man \
        sbin_PROGRAMS="netromd nrattach nrparms" &&
      make -C rose -j"$(nproc)" install-sbinPROGRAMS install-man \
        sbin_PROGRAMS="rsattach rsdwnlnk rsparms" &&
      make -C tcpip -j"$(nproc)" install-sbinPROGRAMS install-man sbin_PROGRAMS="ttylinkd" &&
      make -C user_call -j"$(nproc)" install-sbinPROGRAMS \
        sbin_PROGRAMS="ax25_call netrom_call rose_call"
  ) >"$build.log" 2>&1
  missing=$(unbuilt "$prefix" $ax25tools_programs)
  [ -z "$missing" ] || {
    echo "ax25-tools did not build ${missing% }; see $build.log"
    tail -n 20 "$build.log" >&2
  }
}

ax25tools_prefix=$cache/ax25-tools-interop-$ax25tools_pin-$libax25_pin
if [ -n "$libax25_missing" ]; then
  ax25tools_missing="ax25-tools needs libax25, which is missing"
else
  ax25tools_missing=$(build_ax25tools "$ax25tools_prefix" "$libax25_cppflags" "$libax25_ldflags") ||
    exit 1
fi
[ -n "$ax25tools_missing" ] || export AX25TOOLS_PREFIX="$ax25tools_prefix"

ax25tools_prefix=$cache/ax25-tools-interop-$ax25tools_pin-librax25-$librax25_headers
if [ -n "$librax25_missing" ]; then
  ax25tools_librax25_missing="ax25-tools needs librax25, which is missing"
else
  ax25tools_librax25_missing=$(build_ax25tools "$ax25tools_prefix" "$librax25_cppflags" \
    "$librax25_ldflags") || exit 1
fi
[ -n "$ax25tools_librax25_missing" ] || export AX25TOOLS_LIBRAX25_PREFIX="$ax25tools_prefix"

build_fpac() {
  prefix=$1
  cppflags=$2
  ldflags=$3
  sysconfdir=$4
  src=${FPAC_SRC:-/home/cross/reference/fpac}
  build=$prefix-build
  if [ -x "$prefix/sbin/fpad" ]; then
    return
  elif ! git -C "$src" cat-file -e "$fpac_pin^{commit}" 2>/dev/null; then
    echo "no FPAC $fpac_pin at $src (set FPAC_SRC)"
    return
  fi
  rm -rf "$build" "$prefix" && mkdir "$build" || exit 1
  (
    git -C "$src" archive "$fpac_pin" | tar x -C "$build" &&
      cd "$build" &&
      autoreconf --install --force &&
      ./configure --prefix="$prefix" --sysconfdir="$sysconfdir" \
        --localstatedir="$prefix/var" \
        CPPFLAGS="$cppflags" \
        LDFLAGS="$ldflags" &&
      make -j"$(nproc)" &&
      make install
  ) >"$build.log" 2>&1
  [ -x "$prefix/sbin/fpad" ] || {
    echo "FPAC did not build; see $build.log"
    tail -n 20 "$build.log" >&2
  }
}

fpac_prefix=$cache/fpac-interop-$fpac_pin-$libax25_pin
if [ -n "$libax25_missing" ]; then
  fpac_missing="FPAC needs libax25, which is missing"
else
  fpac_missing=$(build_fpac "$fpac_prefix" "$libax25_cppflags" "$libax25_ldflags" \
    "$LIBAX25_PREFIX/etc") || exit 1
fi
[ -n "$fpac_missing" ] || export FPAC_PREFIX="$fpac_prefix"

fpac_prefix=$cache/fpac-interop-$fpac_pin-librax25-$librax25_headers
if [ -n "$librax25_missing" ]; then
  fpac_librax25_missing="FPAC needs librax25, which is missing"
else
  fpac_librax25_missing=$(build_fpac "$fpac_prefix" "$librax25_cppflags" "$librax25_ldflags" \
    "$fpac_prefix/etc") || exit 1
fi
[ -n "$fpac_librax25_missing" ] || export FPAC_LIBRAX25_PREFIX="$fpac_prefix"

linux_vm_missing=
linux_vm_started=false
vm=$(LINUX_VM_FOR=$$ tools/linux-vm.sh start 2>/dev/null)
if [ "$(printf '%s' "$vm" | jq -r '.blocked' 2>/dev/null)" = false ]; then
  linux_vm_started=$(printf '%s' "$vm" | jq -r .started)
  LINUX_VM=$(printf '%s' "$vm" | jq -r .dir)
  export LINUX_VM
else
  linux_vm_missing=$(printf '%s' "$vm" | jq -r '.error' 2>/dev/null)
  [ -n "$linux_vm_missing" ] || linux_vm_missing="tools/linux-vm.sh start failed: $vm"
fi
trap '[ "$linux_vm_started" != true ] || LINUX_VM_FOR=$$ tools/linux-vm.sh stop >/dev/null' EXIT HUP INT TERM
[ -z "$linbpq_missing" ] || unset LINBPQ_BIN
[ -z "$jnos2_missing" ] || unset JNOS2_BIN
[ -z "$direwolf_missing" ] || unset DIREWOLF_BIN
[ -z "$opentnc_missing" ] || unset OPENTNC_BIN
[ -z "$rax25_missing" ] || unset RAX25_BIN
[ -z "$libax25_missing" ] || unset LIBAX25_PREFIX
[ -z "$ax25apps_missing" ] || unset AX25APPS_PREFIX
[ -z "$ax25tools_missing" ] || unset AX25TOOLS_PREFIX
[ -z "$fpac_missing" ] || unset FPAC_PREFIX
[ -z "$librax25_missing" ] || unset LIBRAX25_PREFIX
[ -z "$ax25apps_librax25_missing" ] || unset AX25APPS_LIBRAX25_PREFIX
[ -z "$ax25tools_librax25_missing" ] || unset AX25TOOLS_LIBRAX25_PREFIX
[ -z "$fpac_librax25_missing" ] || unset FPAC_LIBRAX25_PREFIX
[ -z "$linux_vm_missing" ] || unset LINUX_VM

# The tests to run: everything selected but what waits on a missing
# dependency.
waiting=
[ -z "$linbpq_missing" ] || waiting=$needs_linbpq
[ -z "$jnos2_missing" ] || waiting="${waiting:+$waiting | }$needs_jnos2"
[ -z "$direwolf_missing" ] || waiting="${waiting:+$waiting | }$needs_direwolf"
[ -z "$opentnc_missing" ] || waiting="${waiting:+$waiting | }$needs_opentnc"
[ -z "$rax25_missing" ] || waiting="${waiting:+$waiting | }$needs_rax25"
[ -z "$libax25_missing" ] || waiting="${waiting:+$waiting | }$needs_libax25"
[ -z "$ax25apps_missing" ] || waiting="${waiting:+$waiting | }$needs_ax25apps"
[ -z "$ax25tools_missing" ] || waiting="${waiting:+$waiting | }$needs_ax25tools"
[ -z "$fakeroot_missing" ] || waiting="${waiting:+$waiting | }$needs_fakeroot"
[ -z "$fpac_missing" ] || waiting="${waiting:+$waiting | }$needs_fpac"
[ -z "$ax25apps_librax25_missing" ] || waiting="${waiting:+$waiting | }$needs_ax25apps_librax25"
[ -z "$linux_vm_missing" ] || waiting="${waiting:+$waiting | }$needs_linux_vm"
run="($selected)${waiting:+ & not ($waiting)} & not ($needs_ax25apps_librax25)"

programs="($needs_ax25apps | $needs_ax25tools | $needs_fpac)"
[ -z "$fakeroot_missing" ] || programs="($programs & not ($needs_fakeroot))"
programs_with_librax25="(($programs & not ($built_with_libax25)) | $needs_ax25apps_librax25)"
programs_missing="$libax25_missing$ax25apps_librax25_missing"
programs_missing="$programs_missing$ax25tools_librax25_missing$fpac_librax25_missing"

export PACKETD_BIN="$target/debug"

if [ -z "${PACKETD_TEST_LOGS-}" ]; then
  export PACKETD_TEST_LOGS="$cache/interop-logs"
  rm -rf "$PACKETD_TEST_LOGS"
fi
mkdir -p "$PACKETD_TEST_LOGS" || exit 1

log=$(mktemp) || exit 1
trap 'rm -f "$log"; [ "$linux_vm_started" != true ] || LINUX_VM_FOR=$$ tools/linux-vm.sh stop >/dev/null' EXIT HUP INT TERM

# list REASON NEEDS NEXTEST_ARG...: the tests nextest selects, as
# {reason, test, needs} records.
list() {
  reason=$1
  needs=$2
  shift 2
  cargo nextest list "$@" -T oneline 2>/dev/null |
    jq -Rc --arg reason "$reason" --arg needs "$needs" \
      '{reason: $reason, test: .} + if $needs == "" then {} else {needs: $needs} end'
}

list_live() {
  # shellcheck disable=SC2086
  list "$1" "$2" $selection --profile interop -E "($selected) & ($3)"
}

run() {
  cargo nextest run "$@" \
    --cargo-message-format json --message-format libtest-json-plus 2>>"$log"
}

nextest_record() {
  printf '{"reason":"nextest","status":%d,"stderr":%s}\n' "$1" \
    "$(tail -n 30 "$log" | jq -Rs .)"
}

live_tests() {
  : >"$log"
  # shellcheck disable=SC2086
  run $selection --profile interop -E "$1"
}

unit_tests() {
  run --workspace --test-threads 1 --run-ignored only --no-tests pass -E "not ($skip)"
}

{
  cargo build --workspace --bins --message-format json 2>"$log"
  status=$?
  printf '{"reason":"build","status":%d,"stderr":%s}\n' "$status" \
    "$(tail -n 30 "$log" | jq -Rs .)"
  if [ "$status" -eq 0 ]; then
    live_tests "$run"
    status=$?
    if [ "$selection" = --workspace ]; then
      unit_tests
      units=$?
      [ "$status" -ne 0 ] || status=$units
    fi
    nextest_record "$status"
    list_live built_with_libax25 '' "$programs & ($run)"
    if [ -z "$programs_missing" ] && [ -n "$(list_live selected '' "$programs_with_librax25")" ]; then
      (
        export PROGRAMS_BUILT_WITH=librax25
        live_tests "($selected) & $programs_with_librax25"
        nextest_record "$?"
      ) | jq -c '{reason: "built_with_librax25", message: .}'
    fi
  fi
  [ "$selection" != --workspace ] || list skipped '' --workspace --run-ignored only -E "$skip"
  [ -z "$linbpq_missing" ] || list_live missing_dependency linbpq "$needs_linbpq"
  [ -z "$jnos2_missing" ] || list_live missing_dependency jnos2 "$needs_jnos2"
  [ -z "$direwolf_missing" ] || list_live missing_dependency direwolf "$needs_direwolf"
  [ -z "$opentnc_missing" ] || list_live missing_dependency opentnc "$needs_opentnc"
  [ -z "$rax25_missing" ] || list_live missing_dependency rax25 "$needs_rax25"
  [ -z "$libax25_missing" ] || list_live missing_dependency libax25 "$needs_libax25"
  [ -z "$ax25apps_missing" ] || list_live missing_dependency ax25apps "$needs_ax25apps"
  [ -z "$ax25tools_missing" ] || list_live missing_dependency ax25tools "$needs_ax25tools"
  [ -z "$fakeroot_missing" ] || list_live missing_dependency fakeroot "$needs_fakeroot"
  [ -z "$fpac_missing" ] || list_live missing_dependency fpac "$needs_fpac"
  [ -z "$ax25apps_librax25_missing" ] ||
    list_live missing_dependency ax25apps_librax25 "$needs_ax25apps_librax25"
  [ -z "$linux_vm_missing" ] || list_live missing_dependency linux_vm "$needs_linux_vm"
} | jq -s -L tools --arg linbpq "$linbpq_missing" --arg jnos2 "$jnos2_missing" \
  --arg direwolf "$direwolf_missing" --arg opentnc "$opentnc_missing" --arg rax25 "$rax25_missing" \
  --arg libax25 "$libax25_missing" --arg ax25apps "$ax25apps_missing" \
  --arg ax25tools "$ax25tools_missing" --arg fakeroot "$fakeroot_missing" \
  --arg fpac "$fpac_missing" --arg linux_vm "$linux_vm_missing" \
  --arg librax25 "$librax25_missing" --arg ax25apps_librax25 "$ax25apps_librax25_missing" \
  --arg ax25tools_librax25 "$ax25tools_librax25_missing" \
  --arg fpac_librax25 "$fpac_librax25_missing" '
  include "test-report";
  [.[] | select(.reason == "built_with_librax25") | .message] as $built_with_librax25
  | map(select(.reason != "built_with_librax25"))
  | . as $in
  | [.[] | select(.reason == "built_with_libax25") | .test | sub(" "; "$")] as $with_libax25
  | ([.[] | select(.reason == "build")] | first) as $build
  | {packetd: env.PACKETD_BIN, linbpq: env.LINBPQ_BIN, jnos2: env.JNOS2_BIN,
     direwolf: env.DIREWOLF_BIN, opentnc: env.OPENTNC_BIN, rax25: env.RAX25_BIN,
     libax25: env.LIBAX25_PREFIX, ax25apps: env.AX25APPS_PREFIX, ax25tools: env.AX25TOOLS_PREFIX,
     fpac: env.FPAC_PREFIX, linux_vm: env.LINUX_VM,
     librax25: env.LIBRAX25_PREFIX, ax25apps_librax25: env.AX25APPS_LIBRAX25_PREFIX,
     ax25tools_librax25: env.AX25TOOLS_LIBRAX25_PREFIX, fpac_librax25: env.FPAC_LIBRAX25_PREFIX,
     test_logs: env.PACKETD_TEST_LOGS,
     missing: ({linbpq: $linbpq, jnos2: $jnos2, direwolf: $direwolf, opentnc: $opentnc, rax25: $rax25,
                libax25: $libax25, ax25apps: $ax25apps,
                ax25tools: $ax25tools, fakeroot: $fakeroot, fpac: $fpac, linux_vm: $linux_vm,
                librax25: $librax25, ax25apps_librax25: $ax25apps_librax25,
                ax25tools_librax25: $ax25tools_librax25, fpac_librax25: $fpac_librax25}
       | with_entries(select(.value != "")))}
    + report
  | if $build.status == 0 then . else .build = $build end
  | .tests.ran = (.tests.passed + .tests.failed)
  | .tests.skipped = [$in[] | select(.reason == "skipped") | .test]
  | .tests.missing_dependency = [$in[] | select(.reason == "missing_dependency") | {test, needs}]
  | .blocked = (.blocked or (.missing | length) > 0)
  | if $with_libax25 == [] then . else
      .built_with_libax25 =
        ([$in[] | select(.type == "test" and (.name | IN($with_libax25[])))]
         | {passed: (map(select(.event == "ok")) | length),
            failed: (map(select(.event == "failed")) | length),
            failures: [.[] | select(.event == "failed") | {name, exec_time, stdout}]})
    end
  | if $built_with_librax25 == [] then . else
      ($built_with_librax25 | report) as $second
      | .built_with_librax25 = (($second.tests | {passed, failed, failures})
                                + {nextest: $second.nextest})
      | .blocked = (.blocked or $second.blocked)
    end
  | ., if .blocked then "" | halt_error(2) else empty end'
