# Tools

## Problem

The workspace's tools came from three repositories, each with its
own `tools/`: ukza's (now the top-level `tools/`), usrv's
(`sessiond/tools/`) and timberwolf's (`timberwolf/tools/`).  The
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
machine (host name, with the CPU it was recorded on), since a margin
is a property of the machine as much as of the code.  A baseline recorded under a layout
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
| `interop.sh` | live tests against LinBPQ and JNOS2, and between the workspace's daemons | ukza, usrv |
| `fuzz.sh` | every fuzz target runs its time box clean | ukza, timberwolf |
| `kani.sh` | the Kani proofs listed in `kani.json` hold | ukza |
| `loom.sh` | the loom models listed in `loom.json` pass | ukza |
| `mutants.sh` | caught mutants ratchet against a baseline | ukza |
| `proptests.sh` | property tests run at depth | ukza |
| `gpu.sh` | every shader in `gpu.json` agrees with its CPU implementation; with no GPU each is skipped, not passed | timberwolf |
| `sim.sh` | the deterministic simulations' seeds: packetd's stations, and two ubbnode stations forwarding mail | ukza |
| `quality.sh`, `inventory` | the gates' combined report | ukza |
| `decode.sh`, `channel.sh`, `il2p.sh`, `rs.sh` | the modem decodes its corpora and holds its channel minimums; IL2P and RS agree with their references | timberwolf |
| `bench.sh` | each receiver's real-time margin holds within 10% of this machine's baseline | timberwolf |
