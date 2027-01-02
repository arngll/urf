# Tools

The scripts in `tools/` check the workspace: its formatting, its tests,
its coverage and complexity, its formal models, and the modem's
performance.  This document says what each script checks, how to run
it, and what the scripts have in common.

## Design

There is one `tools/` directory, at the top of the workspace.  It is
flat and holds one script for each check.

### Conventions

The check scripts have these conventions in common:

- A script runs from the workspace root, whatever directory it is
  started in.  It takes the root from its own path, or from `jj root`
  or, failing that, `git rev-parse --show-toplevel`.
- It covers every crate it applies to by default.  A script that can be
  limited to some crates takes `-p CRATE`, which can be repeated, and
  passes it through to cargo where cargo does the work.  In `tla.sh`,
  `-p` names a project under `docs/` instead.  The modem's checks,
  `gpu.sh`, `quality.sh` and `daily.sh` have no `-p`.
- It writes JSON to stdout, and nothing else there.
- It exits 0 when clean, 2 when the check is blocked (it found
  something, or it could not run what it was asked to run), and 1 when
  the tool itself failed.  Arguments that a script does not accept give
  1 from some scripts and 2 from others.
- Shared jq is kept in `tools/*.jq`, and included with `jq -L tools`.

A script's self-test is `tools/NAME-test.sh`, and `verify-build.sh` runs
all of them.  `inventory-test.sh` tests the comparison that `kani.sh` and
`loom.sh` share.  Most self-tests make their fixtures as they run; those
of `bench.sh`, `coverage.sh`, `fuzz.sh` and `metrics.sh` also read some
from `tools/testdata/`.  Where a script calls cargo, its self-test
usually puts a stub in cargo's place and finishes in seconds.  The
self-tests of `lint.sh`, `test.sh` and `interop.sh` run the real cargo on
small crates that they make, and can take minutes.  `check.sh`,
`commit.sh`, `verify-summary.sh`, `kani.sh`'s own handling of Kani's
output, and the modem's decode, channel, IL2P and RS checks have no
self-test.

A check that compares with an earlier measurement keeps it in
`tools/NAME-baseline.json`, and one that allows named exceptions lists
them in `tools/NAME-allowed.json`.  Entries are keyed by what the check
measures: a workspace-relative path (`ubbnode/src/bbs/mode.rs`), a
function or mutant in one, a crate where the check counts per crate, or
a track or channel case for the modem.  The real-time check's baseline
is keyed by machine instead, because a margin depends on the machine as
much as on the code.  Its key is the host name, and each entry records
the CPU and the conditions in which the margins were measured.

A baseline changes only when someone runs the script with
`--rebaseline`, in a commit of its own.  The daily run compares with the
baselines and never writes one, so after a change of layout that leaves
a baseline behind, the check stays blocked until it is recorded again.

### Two loops

- **The edit/compile/test loop** uses `tools/check.sh` (the compiler's
  diagnostics), `tools/lint.sh` (formatting, clippy, rustdoc and unused
  dependencies) and `tools/test.sh -p CRATE…` (the tests of the crates
  that a change touches).  `tools/verify-build.sh -p CRATE…` runs
  `lint.sh`, `test.sh` and the scripts' self-tests.  It leaves out
  `check.sh`, because clippy reports the same diagnostics.
  `tools/commit.sh` commits only when `verify-build.sh` passes.
- **The daily run**, `tools/daily.sh`, runs everything that takes long,
  once a day: the whole workspace's tests, the live interop tests, Kani,
  loom, TLA+, the simulation seeds, the codecs' property tests, the GPU
  shaders' agreement with their CPU implementations, mutation testing,
  coverage, metrics and fuzzing, and the modem's decode, channel,
  every-phase channel, IL2P, RS and real-time checks.  Mutation testing
  takes one crate a day, in turn.  Each check has a time limit.  The run
  writes one JSON report, `target/daily/YYYY-MM-DD.json`, keeps each
  check's own report and log in `target/daily/YYYY-MM-DD/`, and exits 2
  if any check is not clean.

### Checks

| Script | What it checks |
|---|---|
| `check.sh` | `cargo check` gives no errors or warnings. |
| `lint.sh` | rustfmt, clippy, rustdoc and cargo-machete find nothing.  It fixes what rustfmt and clippy can fix, or, with `--check`, fixes nothing. |
| `test.sh` | The tests pass, run through nextest, and so do the doctests. |
| `verify-build.sh` | Runs lint, test and the self-tests, for the edit/compile/test loop. |
| `verify-summary.sh` | Runs `verify-build.sh` and gives a shorter report. |
| `commit.sh` | Makes a jj commit if `verify-build.sh` passes. |
| `daily.sh` | Runs every long check, once a day. |
| `coverage.sh` | With `--check`, coverage does not fall below its baseline.  Without it, the script reports coverage and compares it with nothing. |
| `metrics.sh` | No function's complexity and no crate's count of exact clones rises above its baseline, and a new function is within the limits on complexity and length. |
| `tla.sh` | Every model's configurations have a current result from TLC, and it is the one that `manifest.json` expects.  `--run` runs TLC.  With `--traces`, the traces that the paired AX.25 tests take of the code match `ax25_connected.tla`. |
| `tla-traces.sh` | Runs `tla.sh --traces`, so that the daily run has it as a check of its own. |
| `interop.sh` | The tests of the package `interop` pass: against LinBPQ, JNOS2, Direwolf, OpenTNC, rax25 and the Linux kernel's AX.25, NET/ROM and ROSE, with the programs of ax25-apps, ax25-tools and FPAC on lsockemud, and between the workspace's daemons.  So do the ignored unit tests that make network devices or start packetd. |
| `linux-vm.sh` | Reports whether the QEMU guest that the live tests against the Linux kernel run on is up, starts it, and stops it. |
| `fuzz.sh` | Every fuzz target runs the number of executions that `fuzz.json` gives it, within its time limit and without a finding. |
| `kani.sh` | The Kani proofs listed in `kani.json` hold. |
| `loom.sh` | The loom models listed in `loom.json` pass. |
| `mutants.sh` | The tests catch the mutants of the lines that the working change touches.  With `--run`, the proportion caught in each crate does not fall below its baseline. |
| `proptests.sh` | Every codec that the rules in `proptests-codecs.yml` find is registered in `proptests.json` with the property tests that cover it, those tests exist, and every property runs at least 1024 cases.  It does not run them; `test.sh` does. |
| `gpu.sh` | Every shader in `gpu.json` agrees with its CPU implementation.  On a machine with no GPU, each is reported as skipped, not as passed. |
| `sim.sh` | The deterministic simulations pass on their seeds.  There are three: packetd's stations, stationd's two stations forwarding mail by FBB, and ubbnode's two stations forwarding it by ABTP. |
| `quality.sh` | Runs the checks one after another and combines their reports.  `daily.sh` runs them through it. |
| `decode.sh`, `channel.sh`, `il2p.sh`, `rs.sh` | The modem decodes its corpora and holds its channel minimums, and IL2P and RS agree with their references. |
| `channel-every-phase.sh` | Runs `channel.sh --every-phase`, which has a baseline and an allow-list of its own, so that the daily run has it as a check of its own. |
| `bench.sh` | Each receiver's real-time margin holds within 10% of this machine's baseline, measured on a preferred core of a cool, idle machine. |

`metrics.sh` counts exact clones by crate.  A clone whose two copies are
in different crates counts against the crate of the first file, and only
when every crate is measured.  A run narrowed with `-p` counts the clones
inside each crate that it measures, so naming a second crate does not
change the first one's count, and only a run of the whole workspace finds
a clone between two crates.  Such a narrowed count may be too low, so
`--rebaseline` with `-p` records the functions of the crates it measures
and leaves every clone count in the baseline as it was.  Recording a
change in the clone counts takes a `--rebaseline` of the whole workspace.

`helper-target.sh` is not run on its own.  The scripts that build a
helper program with cargo source it, so that a helper built during a
coverage run goes to the coverage target directory.

`linux-vm.sh status|start|stop` is not a check itself; `interop.sh`
calls it.  The guest is kept in the directory that `LINUX_VM` names,
`/home/cross/tmp/linux-vm` by default.  The README there says what the
image holds and how QEMU runs it; the script does not build it.  Besides
gcc and the AX.25 tools, the tests over audio need two things of the
guest: Debian's `direwolf` package, and a kernel that has the
`snd-aloop` module.  The script does not look for either.  Those tests
run `interop/src/guest/files/audio.sh` in the guest, which fails and
names whichever is missing.

`audio.sh` loads `snd-aloop` with `timer_source=hrtimer`, and loads it
again if it is there with another source.  The module's own timer runs
on the kernel's tick, which in the guest comes 250 times a second.  With
that timer timberwolf logged 73 overruns and underruns in 34 seconds and
lost frames, and with the high-resolution timer most runs had none.

The tests against FluxNet need a release of FluxNet in the guest, built
in `/home/ham/fluxnet` with Erlang and Elixir.  The README in the
guest's directory says how it was built.  The script does not look for
it.  Those tests run `interop/src/guest/files/fluxnet.sh` in the guest,
which fails and says so when the release is missing.  FluxNet listens
on the UDP port that the guest's `ax25ipd` has, so `fluxnet.sh` stops
`ax25ipd` before it starts FluxNet, and the reset that begins every
test in the guest stops a FluxNet that an earlier test left.

`status` reports whether the directory is there, whether the guest's
QEMU is running, and whether the guest answers ssh.  It exits 0 only when
the guest answers.  The guest's QEMU is the process whose id is in
`qemu.pid`, provided that it is a QEMU and has the directory's
`disk.qcow2` open.

`start` starts QEMU if none is running, and waits for the guest to
answer.  It then runs the guest's `up.sh` unless `ax0` is already there,
so it is safe to use on a guest that is up.  In its report `started`
says whether it started QEMU, and `up` whether it ran `up.sh`.  `start`
reports blocked when the guest does not answer within
`LINUX_VM_BOOT_SECONDS`, 180 by default, when `up.sh` fails, and when a
signal ends it.  It then stops QEMU if it had started it, and leaves a
guest that was already running as it was.

`stop` stops the guest's QEMU and waits for it to exit.  If the process
that `qemu.pid` names is not the guest's QEMU, the script treats the
guest as not running, and `stop` leaves that process alone.  A QEMU that
has not exited after `LINUX_VM_STOP_SECONDS`, 30 by default, is reported
as an error with exit status 1.

There is one guest, and one run uses it at a time.  A script that uses
the guest passes its process id to `start` in `LINUX_VM_FOR`, and while
that process lives `start` and `stop` report blocked to any caller that
does not pass the same id.  `interop.sh` does this, so a second run
reports the guest as a missing dependency, and cannot stop it under the
first.  `start` and `stop` hold a lock on the directory while they work,
so two that are begun together take turns.

`linux-vm-test.sh` is the script's specification.  It runs the script on
a fixture directory with stubs for QEMU and ssh, and starts no guest.

`interop.sh` runs the package `interop` with the nextest profile of the
same name.  The default profile leaves that package out, so no other
check runs its tests.  The package has a test binary for each peer, and
`interop.sh linbpq jnos2` runs those two alone.  With no peer named, the
script also runs the workspace's `#[ignore]`d unit tests, apart from
the simulation's seeds, the tests that need a GPU and the known failure,
which it lists under `tests.skipped`.

`interop.sh` builds ax25-apps, ax25-tools and FPAC twice, once with
`libax25` and once with the workspace's librax25 in its place.  It tells
the tests where the second builds are in `AX25APPS_LIBRAX25_PREFIX`,
`AX25TOOLS_LIBRAX25_PREFIX` and `FPAC_LIBRAX25_PREFIX`, and where
librax25 is installed in `LIBRAX25_PREFIX`.
[linux-sockets](../lsockemud/design/linux-sockets.md#testing) describes
both builds.

After the run of all the live tests, the script runs those that use the
three packages a second time, with `PROGRAMS_BUILT_WITH` set to
`librax25`, which has them run the second builds.  The report keeps the
two apart.  `tests` counts the first pass alone, and
`built_with_librax25` has the second pass's `passed`, `failed` and
`failures`, with nextest's status under `nextest`.  A failure in either
pass blocks.  The second pass does not run when `libax25` or one of the
second builds is missing, which blocks and is reported under `missing`,
or when peers are named and neither `libax25` nor `fpac` is one of
them.  The report then has no
`built_with_librax25`.

`interop.sh` has every test keep the logs of the processes it starts.
It sets `PACKETD_TEST_LOGS` to `interop-logs` in its cache, empties that
directory when a run begins, and names it as `test_logs` in its report.
Each test's logs are in a directory of their own there.  The test prints
that directory's name, so the output of a failed test in the report says
where its logs are.  The directory is in the cache and not under
`target/` because the tests bind Unix-domain sockets beside their logs,
and the path of such a socket must be shorter than 108 bytes.  When
`PACKETD_TEST_LOGS` is already set, the script uses that directory and
removes nothing from it.

`interop.sh` builds Direwolf with cmake from `DIREWOLF_SRC`,
`/home/cross/reference/direwolf` by default.  It builds in a copy of the
source under `direwolf-interop-build` in its cache, and leaves the
build's output in `direwolf-interop-build.log` beside it.  The build
turns off gpsd, hamlib, gpiod and DNS-SD, because the tests use none of
them, and because with DNS-SD Direwolf would announce itself on the
local network.  `DIREWOLF_BIN`, if set, names a built `direwolf` to use
instead.  When there is no source, or the build fails, or `DIREWOLF_BIN`
names nothing that can be run, the script does not run the tests of
`interop::direwolf`, apart from those over audio.  It lists them under
`tests.missing_dependency`, with the reason under `missing`, as it does
for LinBPQ's tests.

The tests run against a corrected Direwolf.  Its `NCHANNEL` command maps
a channel to a KISS TNC reached over TCP, which lets packetd reach
Direwolf through `ipmodemd` with no audio between them.  Direwolf,
however, runs connected mode only on the channels of its own modems.  On
a network channel it refuses to register a callsign, and stops at an
assertion when a client asks it to connect.  The script therefore edits
its copy before building it:

- `config.c` lets `NCHANNEL` take a channel number that Direwolf
  otherwise keeps for a modem, because the arrays and assertions of its
  connected mode cover only those numbers.
- `server.c` registers a callsign on any channel that is in use.
- `tq.c` sends a connected-mode frame for a network channel to the TNC,
  the way it already sends a UI frame.  It also confirms a request to
  seize such a channel at once, since a network channel has no
  transmitter to wait for.

`ax25_link.c`, which holds the link layer the tests are about, is not
changed.

`interop.sh` builds three of the example programs of rax25, Thomas
Habets's AX.25 library in Rust: `async_server`, `async_client` and
`kiss_loss_proxy`.  It takes the commit the script pins from `RAX25_SRC`,
`/home/cross/reference/rax25` by default, and builds it unchanged in
`rax25-interop-` and the commit in its cache, with the build's output in
a `.log` beside that directory.  The first build downloads the crates
that rax25's `Cargo.lock` names.  The tests find the programs in the
directory that `RAX25_BIN` names, which the script sets.  When there is
no source or the build fails, the tests of `interop::rax25` are listed
as Direwolf's are.

Because of these edits, Direwolf in the tests differs in two ways from
Direwolf on the air.  A request to seize a channel is granted at once,
so Direwolf acknowledges sooner than it would if it had to wait for a
radio channel to clear.  Also, nothing reports the channel busy, so
Direwolf never pauses T1.  Neither applies to the tests in
`interop/tests/direwolf/packetd/audio.rs`.  They run the Direwolf that
is installed in the Linux guest, uncorrected, on a channel of its own
modem, where it hears packetd over audio.  They therefore need the guest
and not `DIREWOLF_BIN`, and when there is no guest the script lists them
under `tests.missing_dependency` with the tests of `interop::linux`.

A `DIREWOLF_BIN` without the correction makes the tests fail, because
Direwolf refuses the callsign they register.  If the copy in the cache
lacks the correction, the script builds it again.

`interop.sh` builds OpenTNC for a PC, which is Zephyr's `native_sim`
board, with cmake from `OPENTNC_SRC`, `/home/cross/reference/opentnc` by
default, whose two submodules must be checked out.  The build needs
Zephyr 4.5.1, and the script does not fetch it.  `ZEPHYR_BASE` names
Zephyr's tree, which is `zephyr-interop-4.5.1/zephyr` in the cache by
default, and if there is a `venv/bin` beside the tree, the script puts it
first in the path, for the Python modules that Zephyr's build uses.  The
script builds in a copy of the source under `opentnc-interop-build` in its
cache, and leaves the build's output in `opentnc-interop-build.log` beside
it.  `OPENTNC_BIN`, if set, names a built `zephyr.exe` to use instead.
When there is no source, its submodules are missing, there is no Zephyr,
or the build fails, the tests of `interop::opentnc` are listed as
Direwolf's are.

Those tests also need the Linux guest.  OpenTNC is tested as a station on
the air, with its own modem and its own AX.25, and not as a KISS TNC.  It
runs in the guest beside timberwolf, and the two hear each other on the
loopback sound card.  The PC build reads the audio it receives from one
file and writes what it sends to another, and
`interop/src/guest/files/opentnc.py` carries both between those files
and the card.  The same program serves OpenTNC's console on a TCP port,
which is how a test types its commands.

The tests run against a corrected OpenTNC.  Every correction is in
`board_posix.c`, which only the PC build has, and none is in its modem or
its AX.25:

- The PC build gives what arrives on its serial port to the KISS decoder
  and sends only what the KISS encoder has, so its console cannot be
  reached.  The copy starts out of KISS mode, and while it is out of KISS
  mode it passes the octets to and from the console.  It takes an octet
  from the port only when the console has room for it, so that a text
  typed faster than the link carries it is not lost.
- The thread that reads the received audio never gives way while audio
  keeps arriving, and nothing else runs.  The copy has it sleep for five
  milliseconds after each block.
- The PC build works out the step through its sine table in whole cycles
  of a clock of 1 MHz, and the tone meant to be 2200 Hz comes out near
  3.9 kHz.  The copy counts the phase exactly.

The build also sets Zephyr's clock to 1000 ticks a second.  If the copy
in the cache lacks the corrections, the script builds it again.

### Real-time measurement conditions

A margin measured on a hot or busy machine reads low.  On the Ryzen 9
5950X (amd-pstate-epp, `powersave` governor, EPP `balance_performance`),
for example, one single-threaded run takes Tctl from 67 to 86 °C and
caps the boost clock.  The bench's core then ran at a median of about
4.3 GHz rather than 5.09, and the same code that the baseline was
recorded from measured 6–11% under that baseline.  `bench.sh` therefore
controls and records the conditions it measures in.

- **Build first.**  `cargo bench --no-run` builds the bench before
  anything is checked, so the build's heat and load are not measured.
- **Pin to a preferred core.**  The bench runs under `taskset -c CORE`.
  CORE is the lowest-numbered of the CPUs with the highest
  `cpufreq/amd_pstate_prefcore_ranking` in sysfs (cores 0, 6, 16 and 22
  on the 5950X).  On a machine without a ranking, the script uses the
  highest `cpufreq/cpuinfo_max_freq` instead, and on one with neither,
  CORE is `BENCH_CORE`, or 0.
- **Refuse a busy or hot machine.**  Before the run, the one-minute load
  average (`/proc/loadavg`) must be at most `MAX_LOAD` (1) and the
  package temperature at most `MAX_TCTL` (70 °C).  The temperature is
  read from hwmon, as `k10temp` `Tctl` or `coretemp` `Package id 0`; a
  machine with neither is not refused for heat.  `BENCH_MAX_LOAD` and
  `BENCH_MAX_TCTL` override the bounds.  `bench.sh` polls every 10 s for
  up to `BENCH_WAIT` seconds (600 by default) for the machine to settle.
  If it does not, the script reports blocked (exit 2) with the
  conditions it read and the reason, which is
  `too busy to measure: load 2.5 is above 1` or
  `too hot to measure: k10temp Tctl 75 C is above 70 C`.  Like every
  slow check, it blocks nothing else.
- **Record the conditions.**  The report's `conditions` hold the core,
  the core's governor and EPP, the temperature sensor and its reading
  before and after the run, the core's median `scaling_cur_freq`
  during the run in MHz (sampled each second), and the load before
  and after:

  ```json
  {"core": 0, "governor": "powersave", "epp": "balance_performance",
   "temperature": {"sensor": "k10temp Tctl", "before": 62.5, "after": 86.1},
   "load": {"before": 0.21, "after": 1.04}, "frequency_mhz": 4312}
  ```

  `--rebaseline` writes the same object into the machine's entry in
  `bench-baseline.json`, beside `cpu` and `margins`.

`BENCH_SYS` and `BENCH_PROC` name directories for the script to read in
place of `/sys` and `/proc`.  `tools/bench-test.sh` points them at fake
trees, and puts a stub `cargo` and `taskset` first on `PATH`.
