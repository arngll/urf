# Tools

The scripts in `tools/` check the workspace: its formatting, its tests,
its coverage and complexity, its formal models, and the modem's
performance.  This document says what each script checks, how to run
it, and what the scripts have in common.

## Design

There is one `tools/` directory, at the top of the workspace.  It is
flat and holds one script for each check.

### Conventions

Every check script:

- Runs from the workspace root: `cd "$(git rev-parse --show-toplevel)"`.
- Covers the whole workspace by default.  `-p CRATE`, which can be
  repeated, limits it to the crates named, and is passed through to
  cargo where cargo does the work.
- Writes JSON to stdout, and nothing else there.
- Exits 0 when clean, 2 when the check is blocked (it found something,
  or it could not run what it was asked to run), and 1 when the tool
  itself failed.
- Keeps shared jq in `tools/*.jq`, included with `jq -L tools`.
- Has a self-test, `tools/NAME-test.sh`, that runs in seconds against
  fixtures in `tools/testdata/NAME/` and touches no cargo build.

Each check keeps its baseline in one file and its allow-list in another
(`tools/NAME-baseline.json`, `tools/NAME-allowed.json`).  Entries are
keyed by workspace-relative path (`ubbnode/src/bbs/mode.rs`), or by
crate where the check counts per crate.  The real-time check's baseline
is keyed by machine instead, because a margin depends on the machine as
much as on the code.  Its key is the host name, and each entry records
the CPU and the conditions in which the margins were measured.  When a
baseline was recorded under a layout that no longer exists, the daily
run rebases it; nobody does so by hand.

### Two loops

- **The edit/compile/test loop** uses `tools/check.sh` (compile and
  clippy diagnostics), `tools/lint.sh` (formatting and clippy) and
  `tools/test.sh -p CRATE…` (the tests of the crates that a change
  touches).  `tools/verify-build.sh -p CRATE…` runs the three, and
  `tools/commit.sh` commits only when it passes.
- **The daily run**, `tools/daily.sh`, runs everything that takes long,
  once a day: the whole workspace's tests, the live interop tests, Kani,
  loom, TLA+, the simulation seeds, property-test depth, the GPU
  shaders' agreement with their CPU implementations, mutation testing,
  coverage, metrics and fuzzing, and the modem's decode, channel, IL2P,
  RS and real-time checks.  It writes one JSON report,
  `target/daily/YYYY-MM-DD.json`, and exits 2 if any check is blocked.

### Checks

| Script | What it checks |
|---|---|
| `check.sh` | There are no compiler or clippy diagnostics. |
| `lint.sh` | Formatting and clippy are clean.  It fixes what they can fix. |
| `test.sh` | The tests pass, run through nextest. |
| `verify-build.sh` | Runs check, lint and test, for the edit/compile/test loop. |
| `commit.sh` | Makes a jj commit if `verify-build.sh` passes. |
| `daily.sh` | Runs every long check, once a day. |
| `coverage.sh` | Coverage does not fall below its baseline. |
| `metrics.sh` | Function size and complexity do not rise above their baseline. |
| `tla.sh` | TLC passes every model's configurations.  With `--traces`, the traces that the paired AX.25 tests take of the code match `ax25_connected.tla`. |
| `tla-traces.sh` | Runs `tla.sh --traces`, so that the daily run has it as a check of its own. |
| `interop.sh` | The live tests pass: against LinBPQ, JNOS2, Direwolf and the Linux kernel's AX.25, NET/ROM and ROSE, and between the workspace's daemons. |
| `linux-vm.sh` | Reports whether the QEMU guest that the live tests against the Linux kernel run on is up, starts it, and stops it. |
| `fuzz.sh` | Every fuzz target runs for its time box without a finding. |
| `kani.sh` | The Kani proofs listed in `kani.json` hold. |
| `loom.sh` | The loom models listed in `loom.json` pass. |
| `mutants.sh` | The proportion of mutants caught does not fall below its baseline. |
| `proptests.sh` | The property tests pass when run at depth. |
| `gpu.sh` | Every shader in `gpu.json` agrees with its CPU implementation.  On a machine with no GPU, each is reported as skipped, not as passed. |
| `sim.sh` | The deterministic simulations pass on their seeds.  There are two: packetd's stations, and stationd's two stations forwarding mail. |
| `quality.sh` | Runs the checks one after another and combines their reports. |
| `decode.sh`, `channel.sh`, `il2p.sh`, `rs.sh` | The modem decodes its corpora and holds its channel minimums, and IL2P and RS agree with their references. |
| `bench.sh` | Each receiver's real-time margin holds within 10% of this machine's baseline, measured on a preferred core of a cool, idle machine. |

`metrics.sh` counts exact clones by crate.  A clone whose two copies are
in different crates counts against the crate of the first file, and only
when every crate is measured.  A run narrowed with `-p` counts the clones
inside each crate that it measures, so naming a second crate does not
change the first one's count, and only a run of the whole workspace finds
a clone between two crates.

`linux-vm.sh status|start|stop` is not a check itself; `interop.sh`
calls it.  The guest is kept in the directory that `LINUX_VM` names,
`/home/cross/tmp/linux-vm` by default.  The README there says how the
image was built and how QEMU runs it; the script does not build it.

`status` reports whether the directory is there, whether the QEMU whose
process id is in `qemu.pid` is running, and whether the guest answers
ssh.  It exits 0 only when the guest answers.

`start` starts QEMU if none is running, and waits for the guest to
answer.  It then runs the guest's `up.sh` unless `ax0` is already there,
so it is safe to use on a guest that is up.  If the guest does not
answer within `LINUX_VM_BOOT_SECONDS`, 180 by default, `start` reports
blocked and stops the QEMU it started.

`stop` stops the QEMU that `qemu.pid` names and waits for it to exit.
If the process that the file names is not QEMU, the script treats the
guest as not running, and `stop` leaves that process alone.

`linux-vm-test.sh` is the script's specification.  It runs the script on
a fixture directory with stubs for QEMU and ssh, and starts no guest.

`interop.sh` builds Direwolf with cmake from `DIREWOLF_SRC`,
`/home/cross/reference/direwolf` by default.  It builds in a copy of the
source under `direwolf-interop-build` in its cache, and leaves the
build's output in `direwolf-interop-build.log` beside it.  The build
turns off gpsd, hamlib, gpiod and DNS-SD, because the tests use none of
them, and because with DNS-SD Direwolf would announce itself on the
local network.  `DIREWOLF_BIN`, if set, names a built `direwolf` to use
instead.  When there is no source, or the build fails, or `DIREWOLF_BIN`
names nothing that can be run, the script does not run
`packetd::direwolf`.  It lists it under `tests.missing_dependency`, with
the reason under `missing`, as it does for LinBPQ's tests.

The tests run against a corrected Direwolf.  Its `NCHANNEL` command maps
a channel to a KISS TNC reached over TCP, which lets packetd reach
Direwolf through `axinetd` with no audio between them.  Direwolf,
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

Because of these edits, Direwolf in the tests differs in two ways from
Direwolf on the air.  A request to seize a channel is granted at once,
so Direwolf acknowledges sooner than it would if it had to wait for a
radio channel to clear.  Also, nothing reports the channel busy, so
Direwolf never pauses T1.

A `DIREWOLF_BIN` without the correction makes the tests fail, because
Direwolf refuses the callsign they register.  If the copy in the cache
lacks the correction, the script builds it again.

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
