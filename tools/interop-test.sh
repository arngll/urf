#!/bin/sh
# interop-test.sh — specification for tools/interop.sh.  It runs this
# workspace's interop.sh and .config/nextest.toml on a fixture workspace
# shaped like this one: a package interop with a test binary for each
# peer, a packetd whose library has ignored tests, with a simulation
# module among them, and a twgpu and a
# twmodem psk_clean whose ignored tests fail if anything runs them.
# The fixture's tests check that PACKETD_BIN holds the built packetd and
# that LINBPQ_BIN, JNOS2_BIN, DIREWOLF_BIN, OPENTNC_BIN and RAX25_BIN name
# what they should, and one writes a file where PACKETD_TEST_LOGS says.
# LinBPQ, JNOS2, Direwolf, OpenTNC and rax25 are stubs: found in the cache,
# built from a stub LINBPQ_SRC, DIREWOLF_SRC, OPENTNC_SRC or RAX25_SRC, named
# by LINBPQ_BIN, JNOS2_BIN, DIREWOLF_BIN and OPENTNC_BIN, or missing.  No
# LinBPQ, JNOS2, Direwolf, OpenTNC, rax25 or packetd is started.
# Emits JSON; exit 0 = every case holds, exit 2 = blocked, 1 = this
# script failed.
cd "$(dirname "$0")/.." || exit 1

unset GIT_DIR GIT_WORK_TREE LINBPQ_BIN LINBPQ_SRC JNOS2_BIN JNOS2_SRC DIREWOLF_BIN DIREWOLF_SRC \
  OPENTNC_BIN OPENTNC_SRC ZEPHYR_BASE RAX25_BIN RAX25_SRC \
  LINUX_VM FIXTURE_VM PACKETD_TEST_LOGS FIXTURE_FAILS_WITH
fixture=$(mktemp -d) || exit 1
trap 'rm -rf "$fixture"' EXIT HUP INT TERM

f=$fixture
mkdir -p "$f/tools" "$f/.config" "$f/packetd/src" "$f/twgpu/src" \
  "$f/twmodem/src" "$f/twmodem/tests" "$f/testutil/src" "$f/testutil/tests" "$f/stubs/linbpq" "$f/stubs/empty" \
  "$f/stubs/linbpq-src" "$f/stubs/direwolf-src/src" "$f/stubs/path" "$f/stationd/src" "$f/ubbnode/src" \
  "$f/interop/src" "$f/interop/tests" || exit 1
cp tools/interop.sh tools/test-report.jq tools/diagnostics.jq "$f/tools/" || exit 1
cp .config/nextest.toml "$f/.config/" || exit 1
mkdir -p "$f/librax25/src" "$f/librax25/include/netax25" || exit 1
cp librax25/install.sh "$f/librax25/" || exit 1
printf '#define FIXTURE 1\n' >"$f/librax25/include/netax25/axlib.h"
: >"$f/librax25/src/lib.rs"
printf '#!/bin/sh\nexit 1\n' >"$f/stubs/linbpq/linbpq"
printf '#!/bin/sh\nexit 1\n' >"$f/stubs/jnos"
printf '#!/bin/sh\nexit 1\n' >"$f/stubs/direwolf"
printf '#!/bin/sh\nexit 1\n' >"$f/stubs/opentnc"
chmod +x "$f/stubs/linbpq/linbpq" "$f/stubs/jnos" "$f/stubs/direwolf" "$f/stubs/opentnc"
# LinBPQ's build links the binary, then sets its capabilities through sudo.
printf 'linbpq:\n\tprintf "#!/bin/sh\\n" >linbpq && chmod +x linbpq\n\tsudo setcap "CAP_NET_RAW=ep" linbpq\n' \
  >"$f/stubs/linbpq-src/makefile"
printf 'static VOID SendNetFrame(UCHAR * Block, DWORD Len)\r\n{\r\n\tif (Len > MAXDATA)\r\n\t\treturn;\r\n}\r\n' \
  >"$f/stubs/linbpq-src/IPCode.c"
cat >"$f/stubs/direwolf-src/CMakeLists.txt" <<'EOF'
cmake_minimum_required(VERSION 3.16)
project(direwolf NONE)
file(MAKE_DIRECTORY ${CMAKE_BINARY_DIR}/src)
add_custom_target(direwolf COMMAND cp /bin/true ${CMAKE_BINARY_DIR}/src/direwolf)
EOF
direwolf_source() {
  printf 'if (nchan %s && nchan < 16) {\n' "$1" >"$3/config.c"
  printf 'if (save_audio_config_p->chan_medium[chan] %s) {\n' "$2" >"$3/server.c"
  printf '#include "nettnc.h"\n%b\nvoid lm_data_request (int chan)\n{\n%b\tif (chan < 0 || chan >= 6) {\n\t}\n}\nvoid lm_seize_request (int chan)\n{\n%b\tif (chan < 0 || chan >= 6) {\n\t}\n}\n' \
    "$4" "$5" "$6" >"$3/tq.c"
}
direwolf_source '>= MAX_RADIO_CHANS' '== MEDIUM_RADIO' "$f/stubs/direwolf-src/src" '' '' ''
mkdir -p "$f/stubs/opentnc-src/src" "$f/stubs/opentnc-src/libcorrect" "$f/stubs/opentnc-src/zlib" \
  "$f/stubs/opentnc-bare/src" "$f/stubs/zephyr" "$f/opentnc-want" || exit 1
cat >"$f/stubs/opentnc-src/CMakeLists.txt" <<'EOF'
cmake_minimum_required(VERSION 3.16)
project(opentnc NONE)
file(MAKE_DIRECTORY ${CMAKE_BINARY_DIR}/zephyr)
add_custom_target(zephyr ALL COMMAND cp /bin/true ${CMAKE_BINARY_DIR}/zephyr/zephyr.exe)
EOF
: >"$f/stubs/opentnc-src/libcorrect/CMakeLists.txt"
: >"$f/stubs/opentnc-src/zlib/CMakeLists.txt"
cat >"$f/stubs/opentnc-src/src/board_posix.c" <<'EOF'
void board_set_tx_freq(uint32_t hz) {
  cycles_per_sine_step = sys_clock_hw_cycles_per_sec() / hz / sinetable_count;
}
    while (uart_poll_in(uart, &rx_buffer) == 0) {
      kiss_decode_bytes_from_host(&rx_buffer, 1);
    }
    int tx_avail = kiss_encode_bytes_to_host(tx_buffer, sizeof(tx_buffer));
  tnc_state.kiss_mode = true;
    LOG_DBG("Feeding samples");
    uint32_t cycle_delta =
        sys_clock_hw_cycles_per_sec() / (1200 * 8 * OVERSAMPLING);
    uint32_t steps_to_increment = cycle_delta / cycles_per_sine_step;
    offset = (offset + steps_to_increment) % sinetable_count;
    int16_t sample = sinetable[offset];
EOF
cp "$f/stubs/opentnc-src/CMakeLists.txt" "$f/stubs/opentnc-bare/" &&
  cp "$f/stubs/opentnc-src/src/board_posix.c" "$f/stubs/opentnc-bare/src/" || exit 1
cat >"$f/opentnc-want/board_posix.c" <<'EOF'
void board_set_tx_freq(uint32_t hz) {
  cycles_per_sine_step = hz;
}
    while ((tnc_state.kiss_mode || ring_buf_space_get(&host_inputbuffer) > 0) && uart_poll_in(uart, &rx_buffer) == 0) {
      if (tnc_state.kiss_mode) kiss_decode_bytes_from_host(&rx_buffer, 1); else ring_buf_put(&host_inputbuffer, &rx_buffer, 1);
    }
    int tx_avail = kiss_encode_bytes_to_host(tx_buffer, sizeof(tx_buffer));
    if (tx_avail <= 0) tx_avail = ring_buf_get(&host_outputbuffer, tx_buffer, sizeof(tx_buffer));
  tnc_state.kiss_mode = false;
    LOG_DBG("Feeding samples");
    k_sleep(K_MSEC(5));
    const int sample_rate = BAUDRATE * 8 * OVERSAMPLING;
    offset = (offset + cycles_per_sine_step * sinetable_count) % (sinetable_count * sample_rate);
    int16_t sample = sinetable[offset / sample_rate];
EOF
printf '#!/bin/sh\n: >"%s/sudo-ran"\n' "$f" >"$f/stubs/path/sudo"
chmod +x "$f/stubs/path/sudo"
mkdir -p "$f/vm" "$f/default-vm" && : >"$f/vm/ssh_config" && : >"$f/default-vm/ssh_config" || exit 1
cat >"$f/tools/linux-vm.sh" <<EOF
#!/bin/sh
dir=\${LINUX_VM:-$f/default-vm}
printf '%s\\n' "\$1" >>"$f/vm-calls"
case \$1:\${FIXTURE_VM:-warm} in
  start:absent) jq -nc --arg dir "\$dir" '{dir: \$dir, blocked: true, error: "no Linux VM at \\(\$dir) (set LINUX_VM)"}'; exit 2 ;;
  start:cold) jq -nc --arg dir "\$dir" '{dir: \$dir, started: true, up: true, blocked: false}' ;;
  start:warm) jq -nc --arg dir "\$dir" '{dir: \$dir, started: false, up: false, blocked: false}' ;;
  stop:*) jq -nc --arg dir "\$dir" '{dir: \$dir, stopped: true, pid: 1}' ;;
esac
EOF
chmod +x "$f/tools/linux-vm.sh"

cat >"$f/Cargo.toml" <<'EOF'
[workspace]
members = ["interop", "packetd", "stationd", "librax25", "testutil", "twgpu", "twmodem", "ubbnode"]
resolver = "2"
EOF
for p in interop packetd stationd librax25 testutil twgpu twmodem ubbnode; do
  printf '[package]\nname = "%s"\nversion = "0.0.0"\nedition = "2021"\n' "$p" \
    >"$f/$p/Cargo.toml"
done
printf '[lib]\nname = "rax25"\ncrate-type = ["cdylib"]\n' >>"$f/librax25/Cargo.toml"
: >"$f/twmodem/src/lib.rs"
: >"$f/testutil/src/lib.rs"
: >"$f/stationd/src/lib.rs"
: >"$f/ubbnode/src/lib.rs"
: >"$f/interop/src/lib.rs"
echo 'fn main() {}' >"$f/packetd/src/main.rs"
cat >"$f/packetd/src/lib.rs" <<'EOF'
#[test]
#[ignore]
fn a_finds_packetd_where_packetd_bin_says_and_keeps_its_logs_where_packetd_test_logs_says() {
    let dir = std::env::var("PACKETD_BIN").unwrap();
    assert!(std::path::Path::new(&dir).join("packetd").is_file());
    let logs = std::env::var("PACKETD_TEST_LOGS").unwrap();
    std::fs::write(std::path::Path::new(&logs).join("kept-by-a-test"), "").unwrap();
}

#[test]
#[ignore]
fn z_kills_the_runner_when_asked() {
    if std::env::var_os("FIXTURE_KILL").is_some() {
        let runner = std::os::unix::process::parent_id().to_string();
        std::process::Command::new("kill").args(["-KILL", &runner]).status().unwrap();
    }
}

#[cfg(test)]
mod sim_tests {
    #[test]
    #[ignore]
    fn seeds() {
        panic!("tools/sim.sh runs the seeds");
    }
}
EOF
cat >"$f/interop/tests/linbpq.rs" <<'EOF'
fn linbpq_is_there() {
    let dir = std::env::var("LINBPQ_BIN").unwrap();
    assert!(std::path::Path::new(&dir).join("linbpq").is_file());
}

mod ipgated {
    #[test]
    fn stands_linbpq_up() {
        crate::linbpq_is_there();
    }
}

mod packetd {
    mod digipeat {
        #[test]
        fn stands_linbpq_up() {
            crate::linbpq_is_there();
        }
    }

    #[test]
    fn stands_linbpq_up() {
        crate::linbpq_is_there();
    }
}

mod stationd {
    #[test]
    fn stands_linbpq_up() {
        crate::linbpq_is_there();
    }
}
EOF
{
  for p in ipgated packetd stationd; do
    cat <<EOF
mod $p {
    #[test]
    fn stands_jnos2_up() {
        assert!(std::path::Path::new(&std::env::var("JNOS2_BIN").unwrap()).is_file());
    }
}
EOF
  done
} >"$f/interop/tests/jnos2.rs"
cat >"$f/interop/tests/direwolf.rs" <<'EOF'
mod packetd {
    mod audio {
        #[test]
        fn stands_the_linux_vm_up() {
            let dir = std::env::var("LINUX_VM").unwrap();
            assert!(std::path::Path::new(&dir).join("ssh_config").is_file());
        }
    }

    #[test]
    fn stands_direwolf_up() {
        assert!(std::path::Path::new(&std::env::var("DIREWOLF_BIN").unwrap()).is_file());
    }
}
EOF
cat >"$f/interop/tests/opentnc.rs" <<'EOF'
mod packetd {
    mod audio {
        #[test]
        fn stands_opentnc_up() {
            assert!(std::path::Path::new(&std::env::var("OPENTNC_BIN").unwrap()).is_file());
            let dir = std::env::var("LINUX_VM").unwrap();
            assert!(std::path::Path::new(&dir).join("ssh_config").is_file());
        }
    }
}
EOF
cat >"$f/interop/tests/rax25.rs" <<'EOF'
mod packetd {
    #[test]
    fn runs_the_examples_of_rax25() {
        let dir = std::env::var("RAX25_BIN").unwrap();
        for program in ["async_client", "async_server", "kiss_loss_proxy"] {
            assert!(std::path::Path::new(&dir).join(program).is_file());
        }
    }
}
EOF
cat >"$f/interop/tests/linux.rs" <<'EOF'
mod packetd {
    #[test]
    fn stands_the_linux_vm_up() {
        let dir = std::env::var("LINUX_VM").unwrap();
        assert!(std::path::Path::new(&dir).join("ssh_config").is_file());
    }
}
EOF
cat >"$f/interop/tests/fluxnet.rs" <<'EOF'
mod packetd {
    #[test]
    fn stands_the_linux_vm_up() {
        let dir = std::env::var("LINUX_VM").unwrap();
        assert!(std::path::Path::new(&dir).join("ssh_config").is_file());
    }
}
EOF
cat >"$f/interop/tests/ours.rs" <<'EOF'
mod packetd {
    #[test]
    fn finds_packetd_where_packetd_bin_says() {
        let dir = std::env::var("PACKETD_BIN").unwrap();
        assert!(std::path::Path::new(&dir).join("packetd").is_file());
    }
}
EOF
runs_a_program() {
  cat <<EOF
    mod $1 {
        #[test]
        fn runs_a_program() {
            let fails_with = std::env::var("FIXTURE_FAILS_WITH");
            let fails = fails_with.is_ok() && fails_with == std::env::var("PROGRAMS_BUILT_WITH");
            assert!(!(fails && module_path!().ends_with("::call")));
        }
    }
EOF
}
runs_in_the_first_pass_only() {
  cat <<EOF
    mod $1 {
        #[test]
        fn runs_in_the_first_pass_only() {
            assert!(std::env::var_os("PROGRAMS_BUILT_WITH").is_none());
        }
    }
EOF
}
runs_in_the_second_pass_only() {
  cat <<EOF
    mod $1 {
        #[test]
        fn runs_in_the_second_pass_only() {
            assert_eq!(std::env::var("PROGRAMS_BUILT_WITH").as_deref(), Ok("librax25"));
        }
    }
EOF
}
{
  echo 'mod lsockemud {'
  for t in call listen netrom rose axctl ax25mond ax25rtd ax25d beacon user_access user_call axparms \
    nrparms rsparms mheardd axspawn netromd attach kissparms rxecho axwrapper axgetput ttylinkd; do
    runs_a_program "$t"
  done
  for t in built_with_libax25 libax25 answer datagram; do
    runs_in_the_first_pass_only "$t"
  done
  runs_in_the_second_pass_only built_with_librax25
  echo '}'
} >"$f/interop/tests/libax25.rs"
{
  echo 'mod lsockemud {'
  runs_a_program calls
  echo '}'
} >"$f/interop/tests/fpac.rs"
cat >"$f/twgpu/src/lib.rs" <<'EOF'
#[test]
#[ignore]
fn needs_a_gpu() {
    panic!("no GPU here");
}
EOF
cat >"$f/twmodem/tests/psk_clean.rs" <<'EOF'
#[test]
#[ignore]
fn a_known_failure() {
    panic!("known failure");
}
EOF
cat >"$f/testutil/tests/coverage_gate.rs" <<'EOF'
#[test]
#[ignore]
fn coverage_self_test_holds() {
    panic!("not a live test");
}
EOF
git -C "$f" init -q || exit 1

peers=
# run NAME [VAR=VALUE]...: interop.sh in the fixture, for $peers, with a
# fresh TMPDIR for its caches, under the environment given.
run() {
  tmp="$f/tmp-$1"
  shift
  mkdir -p "$tmp"
  got=$(cd "$f" && env PATH="$f/stubs/path:$PATH" TMPDIR="$tmp" CARGO_TARGET_DIR="$f/target" \
    DIREWOLF_BIN="$f/stubs/direwolf" OPENTNC_BIN="$f/stubs/opentnc" "$@" tools/interop.sh $peers 2>/dev/null)
  jq -nc --argjson status "$?" --arg got "$got" \
    '{status: $status, report: ($got | fromjson? // {error: $got})}'
}

ax25apps_programs='bin/call bin/listen sbin/ax25mond sbin/ax25rtctl sbin/ax25rtd'
ax25tools_programs='bin/axgetput bin/bget bin/bput bin/mheard sbin/ax25_call sbin/ax25d sbin/axctl
  sbin/axparms sbin/axspawn sbin/axwrapper sbin/beacon sbin/kissparms sbin/mheardd
  sbin/netrom_call sbin/netromd sbin/nrattach sbin/nrparms sbin/rose_call sbin/rsattach
  sbin/rsdwnlnk sbin/rsparms sbin/rxecho sbin/ttylinkd'
ax25apps_prefix=ax25-apps-interop-0ebb5a1-a98e2af
ax25tools_prefix=ax25-tools-interop-5b4b17b-a98e2af
headers=$(sha256sum <"$f/librax25/include/netax25/axlib.h" | cut -c1-8)
ax25apps_librax25_prefix=ax25-apps-interop-0ebb5a1-librax25-$headers
ax25tools_librax25_prefix=ax25-tools-interop-5b4b17b-librax25-$headers
stub_libraries() {
  c="$f/tmp-$1"
  mkdir -p "$c/libax25-interop-a98e2af/lib" || exit 1
  : >"$c/libax25-interop-a98e2af/lib/libax25.so"
  for b in $ax25apps_programs; do
    install -D "$f/stubs/jnos" "$c/$ax25apps_prefix/$b" &&
      install -D "$f/stubs/jnos" "$c/$ax25apps_librax25_prefix/$b" || exit 1
  done
  for b in $ax25tools_programs; do
    install -D "$f/stubs/jnos" "$c/$ax25tools_prefix/$b" &&
      install -D "$f/stubs/jnos" "$c/$ax25tools_librax25_prefix/$b" || exit 1
  done
  for b in async_client async_server kiss_loss_proxy; do
    install -D "$f/stubs/jnos" "$c/rax25-interop-8e81f8f/target/debug/examples/$b" || exit 1
  done
  install -D "$f/stubs/jnos" "$c/fpac-interop-v4.2.2-a98e2af/sbin/fpad" &&
    install -D "$f/stubs/jnos" "$c/fpac-interop-v4.2.2-librax25-$headers/sbin/fpad" || exit 1
}
for c in cached built stale no-linbpq neither killed rejected own-logs; do stub_libraries "$c"; done

corrected=$(printf 'static VOID SendNetFrame(UCHAR * Block, DWORD Len)\r\n{\r\n\tBlock += sizeof(void *) - 4;\r\n\tif (Len > MAXDATA)\r\n\t\treturn;\r\n}\r\n')
mkdir -p "$f/tmp-cached/linbpq-interop-build" "$f/tmp-cached/jnos2-interop-build" \
  "$f/tmp-stale/linbpq-interop-build"
cp "$f/stubs/linbpq/linbpq" "$f/tmp-cached/linbpq-interop-build/"
printf '%s\n' "$corrected" >"$f/tmp-cached/linbpq-interop-build/IPCode.c"
cp "$f/stubs/linbpq/linbpq" "$f/stubs/linbpq-src/IPCode.c" "$f/tmp-stale/linbpq-interop-build/"
cp "$f/stubs/jnos" "$f/tmp-cached/jnos2-interop-build/"
mkdir -p "$f/tmp-cached/interop-logs" "$f/own-logs"
: >"$f/tmp-cached/interop-logs/from-an-earlier-run"
: >"$f/own-logs/from-an-earlier-run"
cached=$(run cached LINBPQ_SRC=/nonexistent JNOS2_SRC=/nonexistent)
cached_logs=$(ls "$f/tmp-cached/interop-logs" | jq -Rnc '[inputs]')
own_logs_run=$(run own-logs LINBPQ_BIN="$f/stubs/linbpq" JNOS2_BIN="$f/stubs/jnos" \
  PACKETD_TEST_LOGS="$f/own-logs")
own_logs=$(ls "$f/own-logs" | jq -Rnc '[inputs]')
built=$(run built LINBPQ_SRC="$f/stubs/linbpq-src" JNOS2_BIN="$f/stubs/jnos")
built_source=$(cat "$f/tmp-built/linbpq-interop-build/IPCode.c")
stale=$(run stale LINBPQ_SRC="$f/stubs/linbpq-src" JNOS2_BIN="$f/stubs/jnos")
stale_source=$(cat "$f/tmp-stale/linbpq-interop-build/IPCode.c")
sudo_ran=false
[ ! -e "$f/sudo-ran" ] || sudo_ran=true
no_linbpq=$(run no-linbpq LINBPQ_SRC="$f/nonexistent" JNOS2_BIN="$f/stubs/jnos")
neither=$(run neither LINBPQ_BIN="$f/stubs/empty" JNOS2_SRC="$f/nonexistent")
killed=$(run killed LINBPQ_BIN="$f/stubs/linbpq" JNOS2_BIN="$f/stubs/jnos" FIXTURE_KILL=1)

vm() {
  rm -f "$f/vm-calls"
  stub_libraries "$1"
  got=$(run "$1" LINBPQ_BIN="$f/stubs/linbpq" JNOS2_BIN="$f/stubs/jnos" FIXTURE_VM="$2" \
    LINUX_VM="$3")
  calls=$(jq -Rsc 'split("\n") | map(select(length > 0))' "$f/vm-calls" 2>/dev/null || echo '[]')
  jq -nc --argjson got "$got" --argjson calls "$calls" '$got + {calls: $calls}'
}
vm_absent=$(vm vm-absent absent "$f/no-vm")
vm_cold=$(vm vm-cold cold "$f/vm")
vm_warm=$(vm vm-warm warm "$f/vm")

mkdir -p "$f/stubs/ax25-src" "$f/stubs/autotools" || exit 1
printf '#!/bin/sh\n' >"$f/stubs/autotools/autoreconf"
cat >"$f/stubs/ax25-src/configure" <<'EOF'
#!/bin/sh
printf '%s\n' "$@" >arguments
for argument in "$@"; do
  case $argument in --prefix=*) prefix=${argument#--prefix=} ;; esac
done
for directory in . call listen ax25mond ax25rtd ax25 ax25/axgetput kiss netrom rose tcpip user_call; do
  mkdir -p "$directory"
  { printf 'prefix = %s\n' "$prefix"; cat rules.mk; } >"$directory/Makefile"
done
EOF
cat >"$f/stubs/ax25-src/rules.mk" <<'EOF'
call_programs = bin/call
listen_programs = bin/listen
ax25mond_programs = sbin/ax25mond
ax25rtd_programs = sbin/ax25rtd sbin/ax25rtctl
axgetput_programs = bin/axgetput bin/bget bin/bput
installed = for p in $(1); do [ $$p = "$(FIXTURE_UNBUILT)" ] || install -D /bin/true $(prefix)/$$p; done

all scm-version.h install-man: ;
install: ; $(call installed,$($(notdir $(CURDIR))_programs) $(if $(findstring fpac,$(notdir $(CURDIR))),sbin/fpad))
install-binPROGRAMS: ; $(call installed,$(addprefix bin/,$(bin_PROGRAMS)))
install-sbinPROGRAMS: ; $(call installed,$(addprefix sbin/,$(sbin_PROGRAMS)))
EOF
chmod +x "$f/stubs/autotools/autoreconf" "$f/stubs/ax25-src/configure"
git -C "$f/stubs/ax25-src" init -q && git -C "$f/stubs/ax25-src" add . &&
  git -C "$f/stubs/ax25-src" -c user.name=fixture -c user.email=fixture@localhost \
    -c commit.gpgsign=false commit -qm sources &&
  git -C "$f/stubs/ax25-src" -c tag.gpgsign=false tag 0ebb5a1 &&
  git -C "$f/stubs/ax25-src" -c tag.gpgsign=false tag 5b4b17b &&
  git -C "$f/stubs/ax25-src" -c tag.gpgsign=false tag v4.2.2 || exit 1
ax25_built() {
  got=$(run "$1" LINBPQ_BIN="$f/stubs/linbpq" JNOS2_BIN="$f/stubs/jnos" \
    PATH="$f/stubs/autotools:$f/stubs/path:$PATH" AX25APPS_SRC="$f/stubs/ax25-src" \
    AX25TOOLS_SRC="$f/stubs/ax25-src" FIXTURE_UNBUILT="$2")
  apps=$(cd "$f/tmp-$1/$ax25apps_prefix" && find . -type f | sort | jq -Rn '[inputs[2:]]')
  tools=$(cd "$f/tmp-$1/$ax25tools_prefix" && find . -type f | sort | jq -Rn '[inputs[2:]]')
  jq -nc --argjson got "$got" --argjson apps "$apps" --argjson tools "$tools" \
    '$got + {apps: $apps, tools: $tools}'
}
ax25_programs() {
  stub_libraries "$1"
  rm "$f/tmp-$1/$ax25apps_prefix/$2" "$f/tmp-$1/$ax25tools_prefix/$3" || exit 1
  ax25_built "$1" "$4"
}
ax25_other_revision() {
  stub_libraries "$1"
  mv "$f/tmp-$1/$ax25apps_prefix" "$f/tmp-$1/ax25-apps-interop-0000000-a98e2af" &&
    mv "$f/tmp-$1/$ax25tools_prefix" "$f/tmp-$1/ax25-tools-interop-0000000-a98e2af" || exit 1
  ax25_built "$1" ''
}
ax_stale=$(ax25_programs ax-stale sbin/ax25rtctl sbin/ttylinkd '')
ax_no_listen=$(ax25_programs ax-no-listen bin/listen sbin/ttylinkd bin/listen)
ax_no_axctl=$(ax25_programs ax-no-axctl bin/call sbin/axctl sbin/axctl)
ax_other=$(ax25_other_revision ax-other)

configured() {
  jq -Rn '[inputs]' "$f/tmp-ax-librax25/$1-build/arguments"
}
built_with_librax25() {
  c="$f/tmp-ax-librax25"
  stub_libraries ax-librax25
  rm -r "$c/$ax25apps_librax25_prefix" "$c/$ax25tools_librax25_prefix" \
    "$c/fpac-interop-v4.2.2-librax25-$headers" || exit 1
  got=$(run ax-librax25 LINBPQ_BIN="$f/stubs/linbpq" JNOS2_BIN="$f/stubs/jnos" \
    PATH="$f/stubs/autotools:$f/stubs/path:$PATH" AX25APPS_SRC="$f/stubs/ax25-src" \
    AX25TOOLS_SRC="$f/stubs/ax25-src" FPAC_SRC="$f/stubs/ax25-src")
  apps=$(cd "$c/$ax25apps_librax25_prefix" && find . -type f | sort | jq -Rn '[inputs[2:]]')
  tools=$(cd "$c/$ax25tools_librax25_prefix" && find . -type f | sort | jq -Rn '[inputs[2:]]')
  jq -nc --argjson got "$got" --argjson apps "$apps" --argjson tools "$tools" \
    --arg alias "$(readlink "$c/librax25-interop/lib/rax25/libax25.so")" \
    --argjson apps_configured "$(configured "$ax25apps_librax25_prefix")" \
    --argjson tools_configured "$(configured "$ax25tools_librax25_prefix")" \
    --argjson fpac_configured "$(configured "fpac-interop-v4.2.2-librax25-$headers")" \
    '$got + {apps: $apps, tools: $tools, alias: $alias,
             configured: {apps: $apps_configured, tools: $tools_configured, fpac: $fpac_configured}}'
}
ax_librax25=$(built_with_librax25)

stub_libraries ax-no-librax25
printf 'compile_error!("no librax25");\n' >"$f/librax25/src/lib.rs"
ax_no_librax25=$(run ax-no-librax25 LINBPQ_BIN="$f/stubs/linbpq" JNOS2_BIN="$f/stubs/jnos")
: >"$f/librax25/src/lib.rs"

for c in both-builds librax25-fails no-librax25-fpac; do stub_libraries "$c"; done
rm -r "$f/tmp-no-librax25-fpac/fpac-interop-v4.2.2-librax25-$headers" || exit 1
both_builds=$(run both-builds LINBPQ_BIN="$f/stubs/linbpq" JNOS2_BIN="$f/stubs/jnos" \
  PROGRAMS_BUILT_WITH=librax25)
librax25_fails=$(run librax25-fails LINBPQ_BIN="$f/stubs/linbpq" JNOS2_BIN="$f/stubs/jnos" \
  FIXTURE_FAILS_WITH=librax25)
no_librax25_fpac=$(run no-librax25-fpac LINBPQ_BIN="$f/stubs/linbpq" JNOS2_BIN="$f/stubs/jnos" \
  FPAC_SRC="$f/nonexistent")
mkdir -p "$f/stubs/rax25-src/src" "$f/stubs/rax25-src/examples" || exit 1
printf '[package]\nname = "rax25"\nversion = "0.0.0"\nedition = "2021"\n[features]\nasync = []\n[workspace]\n' \
  >"$f/stubs/rax25-src/Cargo.toml"
: >"$f/stubs/rax25-src/src/lib.rs"
for b in async_client async_server kiss_loss_proxy; do
  echo 'fn main() {}' >"$f/stubs/rax25-src/examples/$b.rs"
done
(cd "$f/stubs/rax25-src" && cargo generate-lockfile --offline 2>/dev/null) &&
  git -C "$f/stubs/rax25-src" init -q && git -C "$f/stubs/rax25-src" add . &&
  git -C "$f/stubs/rax25-src" -c user.name=fixture -c user.email=fixture@localhost \
    -c commit.gpgsign=false commit -qm sources &&
  git -C "$f/stubs/rax25-src" -c tag.gpgsign=false tag 8e81f8f || exit 1
rax25() {
  stub_libraries "$1"
  rm -r "$f/tmp-$1/rax25-interop-8e81f8f" || exit 1
  run "$1" LINBPQ_BIN="$f/stubs/linbpq" JNOS2_BIN="$f/stubs/jnos" RAX25_SRC="$2"
}
rax25_built=$(rax25 rax25-built "$f/stubs/rax25-src")
rax25_absent=$(rax25 rax25-absent "$f/nonexistent")
direwolf() {
  name=$1
  shift
  stub_libraries "$name"
  run "$name" LINBPQ_BIN="$f/stubs/linbpq" JNOS2_BIN="$f/stubs/jnos" DIREWOLF_BIN= "$@"
}
direwolf_text() {
  cat "$1/config.c" "$1/server.c" "$1/tq.c"
}
mkdir -p "$f/direwolf-want" "$f/tmp-dw-cached/direwolf-interop-build/src" \
  "$f/tmp-dw-cached/direwolf-interop-build/build/src" \
  "$f/tmp-dw-stale/direwolf-interop-build/build/src" || exit 1
direwolf_source '> 0' '!= MEDIUM_NONE' "$f/direwolf-want" '#include "dlq.h"\n' \
  '\tif (save_audio_config_p->chan_medium[chan] == MEDIUM_NETTNC) { tq_append (chan, prio, pp); return; }\n' \
  '\tif (save_audio_config_p->chan_medium[chan] == MEDIUM_NETTNC) { dlq_seize_confirm (chan); return; }\n'
cp "$f/direwolf-want/"*.c "$f/tmp-dw-cached/direwolf-interop-build/src/"
cp -r "$f/stubs/direwolf-src/src" "$f/tmp-dw-stale/direwolf-interop-build/"
for c in dw-cached dw-stale; do
  cp "$f/stubs/direwolf" "$f/tmp-$c/direwolf-interop-build/build/src/"
done
dw_cached=$(direwolf dw-cached DIREWOLF_SRC=/nonexistent)
dw_built=$(direwolf dw-built DIREWOLF_SRC="$f/stubs/direwolf-src")
dw_stale=$(direwolf dw-stale DIREWOLF_SRC="$f/stubs/direwolf-src")
dw_absent=$(direwolf dw-absent DIREWOLF_SRC="$f/nonexistent")
dw_unbuilt=$(direwolf dw-unbuilt DIREWOLF_BIN="$f/stubs/empty/direwolf")
dw_want=$(direwolf_text "$f/direwolf-want")
dw_built_source=$(direwolf_text "$f/tmp-dw-built/direwolf-interop-build/src")
dw_stale_source=$(direwolf_text "$f/tmp-dw-stale/direwolf-interop-build/src")
opentnc() {
  name=$1
  shift
  stub_libraries "$name"
  run "$name" LINBPQ_BIN="$f/stubs/linbpq" JNOS2_BIN="$f/stubs/jnos" OPENTNC_BIN= \
    ZEPHYR_BASE="$f/stubs/zephyr" "$@"
}
mkdir -p "$f/tmp-ot-cached/opentnc-interop-build/src" \
  "$f/tmp-ot-cached/opentnc-interop-build/build/zephyr" \
  "$f/tmp-ot-stale/opentnc-interop-build/build/zephyr" || exit 1
cp "$f/opentnc-want/board_posix.c" "$f/tmp-ot-cached/opentnc-interop-build/src/"
cp -r "$f/stubs/opentnc-src/src" "$f/tmp-ot-stale/opentnc-interop-build/"
for c in ot-cached ot-stale; do
  cp "$f/stubs/opentnc" "$f/tmp-$c/opentnc-interop-build/build/zephyr/zephyr.exe"
done
ot_cached=$(opentnc ot-cached OPENTNC_SRC=/nonexistent)
ot_built=$(opentnc ot-built OPENTNC_SRC="$f/stubs/opentnc-src")
ot_stale=$(opentnc ot-stale OPENTNC_SRC="$f/stubs/opentnc-src")
ot_absent=$(opentnc ot-absent OPENTNC_SRC="$f/nonexistent")
ot_bare=$(opentnc ot-bare OPENTNC_SRC="$f/stubs/opentnc-bare")
ot_no_zephyr=$(opentnc ot-no-zephyr OPENTNC_SRC="$f/stubs/opentnc-src" ZEPHYR_BASE="$f/nonexistent")
ot_unbuilt=$(opentnc ot-unbuilt OPENTNC_BIN="$f/stubs/empty/opentnc")
ot_want=$(cat "$f/opentnc-want/board_posix.c")
ot_built_source=$(cat "$f/tmp-ot-built/opentnc-interop-build/src/board_posix.c")
ot_stale_source=$(cat "$f/tmp-ot-stale/opentnc-interop-build/src/board_posix.c")
for c in two-peers fpac-only; do stub_libraries "$c"; done
peers='linbpq jnos2'
two_peers=$(run two-peers LINBPQ_BIN="$f/stubs/linbpq" JNOS2_BIN="$f/stubs/jnos")
peers=fpac
fpac_only=$(run fpac-only LINBPQ_BIN="$f/stubs/linbpq" JNOS2_BIN="$f/stubs/jnos")
peers=nonesuch
no_such_peer=$(run no-such-peer)
peers=
printf '[profile.default]\nfail-fast = "sometimes"\n' >"$f/.config/nextest.toml"
rejected=$(run rejected LINBPQ_BIN="$f/stubs/linbpq" JNOS2_BIN="$f/stubs/jnos")

report=$(jq -nc --arg f "$f" --argjson cached "$cached" --argjson built "$built" \
  --argjson cached_logs "$cached_logs" --argjson own_logs_run "$own_logs_run" \
  --argjson own_logs "$own_logs" \
  --argjson no_linbpq "$no_linbpq" --argjson neither "$neither" \
  --argjson killed "$killed" --argjson rejected "$rejected" \
  --argjson vm_absent "$vm_absent" --argjson vm_cold "$vm_cold" --argjson vm_warm "$vm_warm" \
  --argjson dw_cached "$dw_cached" --argjson dw_built "$dw_built" --argjson dw_stale "$dw_stale" \
  --argjson dw_absent "$dw_absent" --argjson dw_unbuilt "$dw_unbuilt" --arg dw_want "$dw_want" \
  --arg dw_built_source "$dw_built_source" --arg dw_stale_source "$dw_stale_source" \
  --argjson ot_cached "$ot_cached" --argjson ot_built "$ot_built" --argjson ot_stale "$ot_stale" \
  --argjson ot_absent "$ot_absent" --argjson ot_bare "$ot_bare" \
  --argjson ot_no_zephyr "$ot_no_zephyr" --argjson ot_unbuilt "$ot_unbuilt" \
  --arg ot_want "$ot_want" --arg ot_built_source "$ot_built_source" \
  --arg ot_stale_source "$ot_stale_source" \
  --argjson ax_stale "$ax_stale" --argjson ax_no_listen "$ax_no_listen" \
  --argjson ax_no_axctl "$ax_no_axctl" --argjson ax_other "$ax_other" \
  --argjson ax_librax25 "$ax_librax25" --argjson ax_no_librax25 "$ax_no_librax25" \
  --argjson both_builds "$both_builds" --argjson librax25_fails "$librax25_fails" \
  --argjson no_librax25_fpac "$no_librax25_fpac" \
  --argjson rax25_built "$rax25_built" --argjson rax25_absent "$rax25_absent" \
  --argjson two_peers "$two_peers" --argjson fpac_only "$fpac_only" \
  --argjson no_such_peer "$no_such_peer" \
  --arg headers "$headers" \
  --argjson stale "$stale" --argjson sudo_ran "$sudo_ran" --arg corrected "$corrected" \
  --arg built_source "$built_source" --arg stale_source "$stale_source" '
  def counts: {status, blocked: .report.blocked,
               passed: .report.tests.passed, failed: .report.tests.failed,
               nextest: .report.nextest.status};
  def found: {packetd: .report.packetd, linbpq: .report.linbpq, jnos2: .report.jnos2,
              missing: .report.missing,
              missing_dependency: .report.tests.missing_dependency};
  def skipped: ["packetd sim_tests::seeds", "testutil::coverage_gate coverage_self_test_holds",
                "twgpu needs_a_gpu", "twmodem::psk_clean a_known_failure"];
  def needs($binary; $test; $needs): {test: "\($binary) \($test)", needs: $needs};
  def linbpq_tests: ["ipgated", "packetd::digipeat", "packetd", "stationd"]
    | map(needs("interop::linbpq"; "\(.)::stands_linbpq_up"; "linbpq"));
  def jnos2_tests: ["ipgated", "packetd", "stationd"]
    | map(needs("interop::jnos2"; "\(.)::stands_jnos2_up"; "jnos2"));
  def vm: {status, passed: .report.tests.passed, failed: .report.tests.failed,
           linux_vm: .report.linux_vm, missing: .report.missing.linux_vm,
           missing_dependency: [.report.tests.missing_dependency[] | select(.needs == "linux_vm")],
           calls};
  def direwolf: {status, passed: .report.tests.passed, failed: .report.tests.failed,
                 direwolf: .report.direwolf, missing: .report.missing.direwolf,
                 missing_dependency: [.report.tests.missing_dependency[]? | select(.needs == "direwolf")]};
  def opentnc: {status, passed: .report.tests.passed, failed: .report.tests.failed,
                opentnc: .report.opentnc, missing: .report.missing.opentnc,
                missing_dependency: [.report.tests.missing_dependency[]? | select(.needs == "opentnc")]};
  def rax25: {status, passed: .report.tests.passed, failed: .report.tests.failed,
              rax25: .report.rax25, missing: .report.missing,
              missing_dependency: .report.tests.missing_dependency};
  def two_passes: {status, blocked: .report.blocked, missing: .report.missing,
                   passed: .report.tests.passed, failed: .report.tests.failed,
                   built_with_libax25: (.report.built_with_libax25
                     | if . == null then null
                       else {passed, failed, failures: [.failures[].name]} end),
                   built_with_librax25: (.report.built_with_librax25
                     | if . == null then null
                       else {passed, failed, failures: [.failures[].name],
                             nextest: .nextest.status} end)};
  def ax25: {status, missing: .report.missing, apps, tools};
  def apps: ["bin/call", "bin/listen", "sbin/ax25mond", "sbin/ax25rtctl", "sbin/ax25rtd"];
  def tools: ["bin/axgetput", "bin/bget", "bin/bput", "bin/mheard", "sbin/ax25_call", "sbin/ax25d",
              "sbin/axctl", "sbin/axparms", "sbin/axspawn", "sbin/axwrapper", "sbin/beacon",
              "sbin/kissparms", "sbin/mheardd", "sbin/netrom_call", "sbin/netromd",
              "sbin/nrattach", "sbin/nrparms", "sbin/rose_call", "sbin/rsattach",
              "sbin/rsdwnlnk", "sbin/rsparms", "sbin/rxecho", "sbin/ttylinkd"];
  def direwolf_runs($bin): {status: 0, passed: 44, failed: 0, direwolf: $bin, missing: null,
                            missing_dependency: []};
  def direwolf_waits($why): {status: 2, passed: 43, failed: 0, direwolf: null, missing: $why,
                             missing_dependency: [needs("interop::direwolf"; "packetd::stands_direwolf_up"; "direwolf")]};
  def opentnc_runs($bin): {status: 0, passed: 44, failed: 0, opentnc: $bin, missing: null,
                           missing_dependency: []};
  def opentnc_waits($why): {status: 2, passed: 43, failed: 0, opentnc: null, missing: $why,
                            missing_dependency: [needs("interop::opentnc"; "packetd::audio::stands_opentnc_up"; "opentnc")]};
  [
    {name: "every test of interop and every ignored test runs but the skipped, which are named",
     got: ($cached | counts + {skipped: .report.tests.skipped}),
     want: {status: 0, blocked: false, passed: 44, failed: 0, nextest: 0,
            skipped: skipped}},
    {name: "of the ignored tests, those that ran are not counted as ignored",
     got: ($cached | {ignored: .report.tests.ignored, not_run: .report.tests.not_run}),
     want: {ignored: 1, not_run: [{binary: "packetd::packetd", ignored: 1}]}},
    {name: "LinBPQ and JNOS2 already in the cache are used, and packetd is built",
     got: ($cached | found),
     want: {packetd: "\($f)/target/debug",
            linbpq: "\($f)/tmp-cached/linbpq-interop-build",
            jnos2: "\($f)/tmp-cached/jnos2-interop-build/jnos",
            missing: {}, missing_dependency: []}},
    {name: "tests keep their logs in a directory of the cache, emptied when the run starts, and the report names it",
     got: {test_logs: $cached.report.test_logs, kept: $cached_logs},
     want: {test_logs: "\($f)/tmp-cached/interop-logs", kept: ["kept-by-a-test"]}},
    {name: "a PACKETD_TEST_LOGS already set is where the logs are kept, and nothing there is removed",
     got: {test_logs: $own_logs_run.report.test_logs, kept: $own_logs},
     want: {test_logs: "\($f)/own-logs", kept: ["from-an-earlier-run", "kept-by-a-test"]}},
    {name: "the LinBPQ built has its gateway corrected for 64 bits, and sudo is never run",
     got: {source: $built_source, sudo: $sudo_ran},
     want: {source: $corrected, sudo: false}},
    {name: "a LinBPQ cached without the correction is built again with it",
     got: {source: $stale_source, linbpq: $stale.report.linbpq, passed: $stale.report.tests.passed},
     want: {source: $corrected, linbpq: "\($f)/tmp-stale/linbpq-interop-build", passed: 44}},
    {name: "LinBPQ is built from LINBPQ_SRC into the cache",
     got: ($built | counts + found),
     want: {status: 0, blocked: false, passed: 44, failed: 0, nextest: 0,
            packetd: "\($f)/target/debug",
            linbpq: "\($f)/tmp-built/linbpq-interop-build",
            jnos2: "\($f)/stubs/jnos", missing: {}, missing_dependency: []}},
    {name: "no LinBPQ source blocks its tests as a missing dependency, and the rest run",
     got: ($no_linbpq | counts + found),
     want: {status: 2, blocked: true, passed: 40, failed: 0, nextest: 0,
            packetd: "\($f)/target/debug", linbpq: null, jnos2: "\($f)/stubs/jnos",
            missing: {linbpq: "no LinBPQ source at \($f)/nonexistent (set LINBPQ_SRC or LINBPQ_BIN)"},
            missing_dependency: linbpq_tests}},
    {name: "a LINBPQ_BIN with nothing built and no JNOS2 source block both",
     got: ($neither | counts + found),
     want: {status: 2, blocked: true, passed: 37, failed: 0, nextest: 0,
            packetd: "\($f)/target/debug", linbpq: null, jnos2: null,
            missing: {linbpq: "LINBPQ_BIN=\($f)/stubs/empty holds no built linbpq",
                      jnos2: "no JNOS2 source at \($f)/nonexistent (set JNOS2_SRC or JNOS2_BIN)"},
            missing_dependency: (linbpq_tests + jnos2_tests)}},
    {name: "a nextest killed partway blocks with its status",
     got: ($killed | counts),
     want: {status: 2, blocked: true, passed: 43, failed: 0, nextest: 137}},
    {name: "a nextest config nextest rejects blocks and says why",
     got: ($rejected | counts
           + {why: (.report.nextest.stderr // "" | split("\n")
                    | map(select(length > 0)) | last)}),
     want: {status: 2, blocked: true, passed: 0, failed: 0, nextest: 96,
            why: "  profile.default.fail-fast: invalid type: string \"sometimes\", expected a boolean or { max-fail = ... }"}},
    {name: "a Linux VM that cannot be brought up leaves its tests unrun, listed with the reason",
     got: ($vm_absent | vm),
     want: {status: 2, passed: 40, failed: 0, linux_vm: null,
            missing: "no Linux VM at \($f)/no-vm (set LINUX_VM)",
            missing_dependency: [needs("interop::direwolf"; "packetd::audio::stands_the_linux_vm_up"; "linux_vm"),
                                 needs("interop::fluxnet"; "packetd::stands_the_linux_vm_up"; "linux_vm"),
                                 needs("interop::linux"; "packetd::stands_the_linux_vm_up"; "linux_vm"),
                                 needs("interop::opentnc"; "packetd::audio::stands_opentnc_up"; "linux_vm")],
            calls: ["start"]}},
    {name: "a Linux VM interop.sh starts is named to its tests and stopped at the end",
     got: ($vm_cold | vm),
     want: {status: 0, passed: 44, failed: 0, linux_vm: "\($f)/vm", missing: null,
            missing_dependency: [], calls: ["start", "stop"]}},
    {name: "a Linux VM that was already running is named to its tests and left running",
     got: ($vm_warm | vm),
     want: {status: 0, passed: 44, failed: 0, linux_vm: "\($f)/vm", missing: null,
            missing_dependency: [], calls: ["start"]}},
    {name: "ax25-apps and ax25-tools cached without one of their programs are built again with them all",
     got: ($ax_stale | ax25),
     want: {status: 0, missing: {}, apps: apps, tools: tools}},
    {name: "ax25-apps and ax25-tools cached from another revision are not used, and the pinned ones are built",
     got: ($ax_other | ax25),
     want: {status: 0, missing: {}, apps: apps, tools: tools}},
    {name: "a program ax25-apps does not build is named as what is missing",
     got: ($ax_no_listen | ax25),
     want: {status: 2,
            missing: {ax25apps: "ax25-apps did not build bin/listen; see \($f)/tmp-ax-no-listen/ax25-apps-interop-0ebb5a1-a98e2af-build.log"},
            apps: (apps - ["bin/listen"]), tools: tools}},
    {name: "a program ax25-tools does not build is named as what is missing",
     got: ($ax_no_axctl | ax25),
     want: {status: 2,
            missing: {ax25tools: "ax25-tools did not build sbin/axctl; see \($f)/tmp-ax-no-axctl/ax25-tools-interop-5b4b17b-a98e2af-build.log"},
            apps: apps, tools: (tools - ["sbin/axctl"])}},
    ("\($f)/tmp-ax-librax25" as $c
     | {name: "ax25-apps, ax25-tools and FPAC are built with librax25 installed under a prefix, and with no libax25",
        got: ($ax_librax25
              | {status, missing: .report.missing, librax25: .report.librax25,
                 ax25apps: .report.ax25apps_librax25, ax25tools: .report.ax25tools_librax25,
                 fpac: .report.fpac_librax25, apps, tools, alias, configured}),
        want: ("CPPFLAGS=-I\($c)/librax25-interop/include/rax25" as $include
               | "LDFLAGS=-L\($c)/librax25-interop/lib/rax25 -Wl,-rpath,\($c)/librax25-interop/lib" as $link
               | "\($c)/ax25-apps-interop-0ebb5a1-librax25-\($headers)" as $apps
               | "\($c)/ax25-tools-interop-5b4b17b-librax25-\($headers)" as $tools
               | "\($c)/fpac-interop-v4.2.2-librax25-\($headers)" as $fpac
               | {status: 0, missing: {}, librax25: "\($c)/librax25-interop",
                  ax25apps: $apps, ax25tools: $tools, fpac: $fpac,
                  apps: apps, tools: tools, alias: "../librax25.so",
                  configured: {
                    apps: ["--prefix=\($apps)",
                           "CPPFLAGS=-I\($apps)-build/include -I\($c)/librax25-interop/include/rax25",
                           $link],
                    tools: ["--prefix=\($tools)", $include, $link],
                    fpac: ["--prefix=\($fpac)", "--sysconfdir=\($fpac)/etc",
                           "--localstatedir=\($fpac)/var", $include, $link]}})}),
    {name: "a librax25 that does not build is missing, and so is what is built with it",
     got: ($ax_no_librax25 | {status, missing: .report.missing}),
     want: {status: 2,
            missing: {librax25: "librax25 did not build; see \($f)/tmp-ax-no-librax25/librax25-interop.log",
                      ax25apps_librax25: "ax25-apps needs librax25, which is missing",
                      ax25tools_librax25: "ax25-tools needs librax25, which is missing",
                      fpac_librax25: "FPAC needs librax25, which is missing"}}},
    {name: "the tests of ax25-apps, ax25-tools and FPAC run twice, built with libax25 and built with librax25, and each run is reported apart",
     got: ($both_builds | two_passes),
     want: {status: 0, blocked: false, missing: {}, passed: 44, failed: 0,
            built_with_libax25: {passed: 25, failed: 0, failures: []},
            built_with_librax25: {passed: 25, failed: 0, failures: [], nextest: 0}}},
    {name: "a program test that fails only when built with librax25 blocks, and leaves the first pass clean",
     got: ($librax25_fails | two_passes),
     want: {status: 2, blocked: true, missing: {}, passed: 44, failed: 0,
            built_with_libax25: {passed: 25, failed: 0, failures: []},
            built_with_librax25: {passed: 24, failed: 1, failures: ["interop::libax25$lsockemud::call::runs_a_program"], nextest: 100}}},
    {name: "with one of the packages not built with librax25, the second pass does not run",
     got: ($no_librax25_fpac | two_passes),
     want: {status: 2, blocked: true,
            missing: {fpac_librax25: "no FPAC v4.2.2 at \($f)/nonexistent (set FPAC_SRC)"},
            passed: 44, failed: 0,
            built_with_libax25: {passed: 25, failed: 0, failures: []},
            built_with_librax25: null}},
    {name: "the peers named are the only ones whose tests run, and with none of the programs among them there is no second pass",
     got: ($two_peers | two_passes + {skipped: .report.tests.skipped}),
     want: {status: 0, blocked: false, missing: {}, passed: 7, failed: 0,
            built_with_libax25: null, built_with_librax25: null, skipped: []}},
    {name: "a peer whose programs are built with librax25 too has a second pass of its own tests",
     got: ($fpac_only | two_passes),
     want: {status: 0, blocked: false, missing: {}, passed: 1, failed: 0,
            built_with_libax25: {passed: 1, failed: 0, failures: []},
            built_with_librax25: {passed: 1, failed: 0, failures: [], nextest: 0}}},
    {name: "a peer that is not one of them blocks and says which there are",
     got: $no_such_peer,
     want: {status: 2, report: {blocked: true,
            error: "usage: tools/interop.sh [PEER]..., PEER being linbpq, jnos2, direwolf, opentnc, rax25, linux, fluxnet, libax25, fpac or ours"}}},
    {name: "the examples of rax25 are built from RAX25_SRC into the cache",
     got: ($rax25_built | rax25),
     want: {status: 0, passed: 44, failed: 0,
            rax25: "\($f)/tmp-rax25-built/rax25-interop-8e81f8f/target/debug/examples",
            missing: {}, missing_dependency: []}},
    {name: "no rax25 source leaves its tests unrun, listed with the reason",
     got: ($rax25_absent | rax25),
     want: {status: 2, passed: 43, failed: 0, rax25: null,
            missing: {rax25: "no rax25 8e81f8f at \($f)/nonexistent (set RAX25_SRC)"},
            missing_dependency: [needs("interop::rax25"; "packetd::runs_the_examples_of_rax25"; "rax25")]}},
    {name: "a corrected Direwolf already in the cache is used",
     got: ($dw_cached | direwolf),
     want: direwolf_runs("\($f)/tmp-dw-cached/direwolf-interop-build/build/src/direwolf")},
    {name: "Direwolf is built from DIREWOLF_SRC, corrected to run connected mode on a network channel",
     got: ($dw_built | direwolf + {source: $dw_built_source}),
     want: (direwolf_runs("\($f)/tmp-dw-built/direwolf-interop-build/build/src/direwolf")
            + {source: $dw_want})},
    {name: "a Direwolf cached without the correction is built again with it",
     got: ($dw_stale | direwolf + {source: $dw_stale_source}),
     want: (direwolf_runs("\($f)/tmp-dw-stale/direwolf-interop-build/build/src/direwolf")
            + {source: $dw_want})},
    {name: "no Direwolf source leaves its tests unrun, listed with the reason",
     got: ($dw_absent | direwolf),
     want: direwolf_waits("no Direwolf source at \($f)/nonexistent (set DIREWOLF_SRC or DIREWOLF_BIN)")},
    {name: "a DIREWOLF_BIN with nothing built leaves its tests unrun, listed with the reason",
     got: ($dw_unbuilt | direwolf),
     want: direwolf_waits("DIREWOLF_BIN=\($f)/stubs/empty/direwolf is no built direwolf")},
    {name: "a corrected OpenTNC already in the cache is used",
     got: ($ot_cached | opentnc),
     want: opentnc_runs("\($f)/tmp-ot-cached/opentnc-interop-build/build/zephyr/zephyr.exe")},
    {name: "OpenTNC is built from OPENTNC_SRC, corrected to serve its console and to send its two tones",
     got: ($ot_built | opentnc + {source: $ot_built_source}),
     want: (opentnc_runs("\($f)/tmp-ot-built/opentnc-interop-build/build/zephyr/zephyr.exe")
            + {source: $ot_want})},
    {name: "an OpenTNC cached without the corrections is built again with them",
     got: ($ot_stale | opentnc + {source: $ot_stale_source}),
     want: (opentnc_runs("\($f)/tmp-ot-stale/opentnc-interop-build/build/zephyr/zephyr.exe")
            + {source: $ot_want})},
    {name: "no OpenTNC source leaves its tests unrun, listed with the reason",
     got: ($ot_absent | opentnc),
     want: opentnc_waits("no OpenTNC source at \($f)/nonexistent (set OPENTNC_SRC or OPENTNC_BIN)")},
    {name: "an OpenTNC source without its submodules leaves its tests unrun, listed with the reason",
     got: ($ot_bare | opentnc),
     want: opentnc_waits("the submodules of OpenTNC are not checked out at \($f)/stubs/opentnc-bare")},
    {name: "no Zephyr to build OpenTNC with leaves its tests unrun, listed with the reason",
     got: ($ot_no_zephyr | opentnc),
     want: opentnc_waits("no Zephyr at \($f)/nonexistent to build OpenTNC with (set ZEPHYR_BASE or OPENTNC_BIN)")},
    {name: "an OPENTNC_BIN with nothing built leaves its tests unrun, listed with the reason",
     got: ($ot_unbuilt | opentnc),
     want: opentnc_waits("OPENTNC_BIN=\($f)/stubs/empty/opentnc is no built OpenTNC")}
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
