# Tools

## Problem

The workspace's tools came from three repositories, each with its
own `tools/`: ukza's (now the top-level `tools/`), usrv's
(`stationd/tools/`) and timberwolf's (`timberwolf/tools/`).  The
three grew the same gates separately: each has a `check.sh`,
`test.sh`, `lint.sh`, `coverage.sh`, `metrics.sh`, `tla.sh` and
`verify-build.sh`, written to its own layout and holding its own
thresholds and baselines.  Run in the workspace they test the wrong
things or nothing: their paths name `src/`, `noded/` and binaries of
the old repositories.

## Design

One `tools/` at the top of the workspace, flat, one script per gate.

### Conventions

Every gate script, as all three sets already do:

- Runs from the workspace root: `cd "$(git rev-parse --show-toplevel)"`.
- Covers the whole workspace by default, and takes crates to narrow
  it to (`-p CRATE`, repeatable), passed through to cargo where cargo
  does the work.
- Writes JSON to stdout, and nothing else there.
- Exits 0 when clean, 2 when the gate is blocked (it found something,
  or it could not run what it was asked to), 1 when the tool itself
  failed.
- Keeps shared jq in `tools/*.jq`, included with `jq -L tools`.
- Has a self-test, `tools/NAME-test.sh`, that runs in seconds against
  fixtures in `tools/testdata/NAME/` and touches no cargo build.

A gate's baselines and allow-lists are one file per gate
(`tools/NAME-baseline.json`, `tools/NAME-allowed.json`), keyed by
workspace-relative path (`ubbnode/src/mail/engine.rs`) or by crate
where the gate counts per crate; the real-time gate's is keyed by
machine (host name, with the CPU it was recorded on and the
conditions it was measured in), since a margin is a property of the
machine as much as of the code.  A baseline recorded under a layout
that no longer exists is rebased by the daily run, not by hand.

### Two loops

- **The edit/compile/test loop** runs `tools/check.sh` (compile and
  clippy diagnostics), `tools/lint.sh` (formatting and clippy) and
  `tools/test.sh -p CRATE…` (the tests of the crates a change
  touches).  `tools/verify-build.sh -p CRATE…` runs the three, and
  `tools/commit.sh` commits only when it passes.
- **The daily run**, `tools/daily.sh`, runs everything long, once a
  day: the whole workspace's tests, the live interop tests, Kani,
  loom, TLA+, the simulation seeds, property-test depth, the GPU
  shaders' agreement with their CPU implementations, mutation
  testing, coverage, metrics and fuzzing, and the modem's decode,
  channel, IL2P, RS and real-time gates.  It writes one JSON report,
  `target/daily/YYYY-MM-DD.json`, and exits 2 if any gate is blocked.

### Gates

| Gate | What it holds | Came from |
|---|---|---|
| `check.sh` | no compiler or clippy diagnostics | all three |
| `lint.sh` | formatting and clippy, fixing what they can | all three |
| `test.sh` | tests pass, through nextest | all three |
| `verify-build.sh` | check, lint and test, for the loop | all three |
| `commit.sh` | a jj commit that `verify-build.sh` allows | ukza, timberwolf |
| `daily.sh` | every long gate, once a day | new |
| `coverage.sh` | coverage ratchets against a baseline | all three |
| `metrics.sh` | function size and complexity ratchet | all three |
| `tla.sh` | TLC passes every model's configurations; `--traces`, the paired AX.25 tests' traces of the code match `ax25_connected.tla` | all three |
| `tla-traces.sh` | `tla.sh --traces`, so the daily batch runs it as a gate of its own (urf-ng4) | new |
| `interop.sh` | live tests against LinBPQ, JNOS2, Direwolf and the Linux kernel's AX.25, NET/ROM and ROSE, and between the workspace's daemons | ukza, usrv |
| `linux-vm.sh` | the QEMU guest that the live tests against the Linux kernel run on: whether it is up, starting it, stopping it | new |
| `fuzz.sh` | every fuzz target runs its time box clean | ukza, timberwolf |
| `kani.sh` | the Kani proofs listed in `kani.json` hold | ukza |
| `loom.sh` | the loom models listed in `loom.json` pass | ukza |
| `mutants.sh` | caught mutants ratchet against a baseline | ukza |
| `proptests.sh` | property tests run at depth | ukza |
| `gpu.sh` | every shader in `gpu.json` agrees with its CPU implementation; with no GPU each is skipped, not passed | timberwolf |
| `sim.sh` | the deterministic simulations' seeds: packetd's stations, and stationd's two stations forwarding mail | ukza |
| `quality.sh`, `inventory` | the gates' combined report | ukza |
| `decode.sh`, `channel.sh`, `il2p.sh`, `rs.sh` | the modem decodes its corpora and holds its channel minimums; IL2P and RS agree with their references | timberwolf |
| `bench.sh` | each receiver's real-time margin holds within 10% of this machine's baseline, measured on a preferred core of a cool, idle machine | timberwolf |

`linux-vm.sh status|start|stop` is not a gate; `interop.sh` calls it.
The guest is the directory `LINUX_VM` names, `/home/cross/tmp/linux-vm`
by default, whose README says how the image was built and how QEMU runs
it; the script does not build it.  `status` reports whether the
directory is there, whether the QEMU that its `qemu.pid` names is
running, and whether the guest answers ssh, and exits 0 only when the
guest answers.  `start` starts QEMU when none is running, waits for the
guest to answer, and runs the guest's `up.sh` unless `ax0` is already
there, so it is safe on a guest that is up.  A guest that does not
answer within `LINUX_VM_BOOT_SECONDS`, 180 by default, blocks, and the
QEMU started for it is stopped.  `stop` stops the QEMU that `qemu.pid`
names and waits for it to exit.  A pid file that names a process that
is not QEMU is not a running guest, and `stop` leaves that process
alone.  `linux-vm-test.sh` is the script's specification: it runs it on
a fixture directory with stubs for QEMU and ssh, and starts no guest.

`interop.sh` builds Direwolf with cmake from `DIREWOLF_SRC`,
`/home/cross/reference/direwolf` by default, in a copy of the source
under `direwolf-interop-build` in its cache, and leaves the build's
output in `direwolf-interop-build.log` beside it.  gpsd, hamlib, gpiod
and DNS-SD are turned off: the tests use none of them, and with DNS-SD
Direwolf would announce itself on the local network.  `DIREWOLF_BIN`,
if set, names a built `direwolf` to use instead.  When there is no
source, or the build fails, or `DIREWOLF_BIN` names nothing that can be
run, `packetd::direwolf` is not run and is listed under
`tests.missing_dependency`, with the reason under `missing`, as
LinBPQ's tests are.

The Direwolf the tests run against is a corrected one.  Its `NCHANNEL`
command maps a channel to a KISS TNC reached over TCP, which lets
packetd reach Direwolf through `axinetd` with no audio between them,
but Direwolf runs connected mode only on the channels of its own
modems: on a network channel it refuses to register a callsign, and
stops at an assertion when a client asks it to connect.  So the script
edits its copy before building it.  `config.c` lets `NCHANNEL` take a
channel number that Direwolf otherwise keeps for a modem, because the
arrays and assertions of its connected mode cover only those numbers.
`server.c` registers a callsign on any channel that is in use.  `tq.c`
sends a connected-mode frame for a network channel the way it already
sends a UI frame, to the TNC, and confirms a request to seize such a
channel at once, since a network channel has no transmitter to wait
for.  `ax25_link.c`, which holds the link layer the tests are about, is
built as it comes.

Two things differ from Direwolf on the air because of this.  A seized
channel is Direwolf's at once, so it acknowledges sooner than it would
after waiting for a radio channel to clear.  And nothing reports the
channel busy, so Direwolf never pauses T1.  A `DIREWOLF_BIN` without
the correction makes the tests fail, because Direwolf refuses the
callsign they register.  A copy in the cache without the correction is
built again.

### Real-time measurement conditions

A margin measured on a hot or busy machine reads low.  On the
Ryzen 9 5950X (amd-pstate-epp, `powersave` governor, EPP
`balance_performance`) one single-threaded run takes Tctl from 67 to
86 °C and caps the boost clock: the bench's core ran at a median of
about 4.3 GHz, not 5.09, and the baseline's own code read 6–11% under
its baseline (timberwolf-z1r.143).  So `bench.sh` controls and
records the conditions it measures in.

- **Build first.**  `cargo bench --no-run` builds the bench before
  anything is checked, so the build's heat and load are not measured.
- **Pin to a preferred core.**  The run goes under `taskset -c CORE`.
  CORE is the lowest-numbered CPU of the highest
  `cpufreq/amd_pstate_prefcore_ranking` in sysfs (cores 0, 6, 16 and
  22 on the 5950X); without a ranking, of the highest
  `cpufreq/cpuinfo_max_freq`; without either, `BENCH_CORE`, or 0.
- **Refuse a busy or hot machine.**  Before the run, the one-minute
  load average (`/proc/loadavg`) must be at most `MAX_LOAD` (1) and
  the package temperature at most `MAX_TCTL` (70 °C).  The
  temperature is hwmon's `k10temp` `Tctl`, or `coretemp`
  `Package id 0`; a machine with neither is not refused for heat.
  `BENCH_MAX_LOAD` and `BENCH_MAX_TCTL` override the bounds.
  `bench.sh` polls every 10 s for up to `BENCH_WAIT` seconds (600 by
  default) for the machine to settle, then reports blocked (exit 2)
  with the reason, `too busy to measure: load 2.5 is above 1` or
  `too hot to measure: k10temp Tctl 75 C is above 70 C`, and the
  conditions it read.  Like every slow check it blocks nothing else.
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

`BENCH_SYS` and `BENCH_PROC` move the roots it reads `/sys` and
`/proc` from; `tools/bench-test.sh` points them at fake trees, with a
stub `cargo` and `taskset` first on `PATH`.
