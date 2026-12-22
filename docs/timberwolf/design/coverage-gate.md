# Coverage ratchet

`tools/coverage.sh` prevents CPU test coverage from falling. It uses the
installed cargo-llvm-cov and LLVM's report rather than interpreting
source lines itself. The script collects the measurements and replaces
the baseline atomically; the pure report and comparison functions are in
`tools/coverage.jq`.

## Scope and reporting

Without arguments the script measures the entire workspace, including
`build.rs`. It reports exact covered/count values and derived
percentages for lines, functions and regions. Per-file results use
repository-relative paths, sorted by line coverage and then by path.
Only line coverage determines the ratchet.

GPU tests need a real adapter and are currently ignored. The report
names those tests and keeps the measured results of the GPU files under
`excluded`. They do not enter the CPU totals or the baseline, and their
presence does not mean that the GPU tests pass.

The inventory of executable sources comes from the function measurements
of the metrics wrapper, leaving out GPU, benchmark and test source
files. Every remaining file with a function must appear in the LLVM
report. The snapshot also includes every other CPU file LLVM measured,
including files with no functions in the metrics inventory. Missing
measurements, duplicate file records, malformed counts, and paths
outside the repository block.

A filtered report, such as `tools/coverage.sh -p twmodem`, has no
baseline snapshot. `--check` and `--rebaseline` reject additional
arguments before running tests, so a partial run can neither update nor
satisfy the workspace baseline.

## Helper binaries and profiles

Some tests run a check script that builds its own release helper with
cargo, as `tools/channel.sh` builds the `channel` binary. cargo-llvm-cov
instruments through `RUSTC_WRAPPER` and sets no target directory for
child processes, and cargo's fingerprint ignores the wrapper. Under a
plain `cargo llvm-cov nextest`, such a helper is therefore built
instrumented into `target/release`. Its release objects are missing from
the report, and a later plain test run reuses the instrumented binary,
which writes `default_*.profraw` into its working directory.

`tools/coverage.sh` avoids this by collecting in cargo-llvm-cov's
external-binary mode. In one subshell it exports
`CARGO_TARGET_DIR=target/llvm-cov-target`, evaluates `cargo llvm-cov
show-env`, and runs `cargo llvm-cov clean --workspace` and `cargo
nextest run`. It then runs `cargo llvm-cov report` with one `-object` in
`LLVM_COV_FLAGS` for every executable at the top of
`target/llvm-cov-target/release`. Every process under the tests,
including a helper build, builds into the coverage target, and
`LLVM_PROFILE_FILE` points into it, so the report merges the debug test
objects with the release helper objects. cargo-llvm-cov splits
`LLVM_COV_FLAGS` on whitespace, so the repository path must not contain
spaces.

The `report` subcommand has no `--workspace`, and without a package
selection it reports only the root package. The workspace measurement
therefore passes `-p` for every package `cargo metadata` lists. A
filtered measurement passes its own arguments, which must be package
selections that both `nextest` and `report` accept.

`tools/channel.sh` and `tools/decode.sh` run the executable that cargo
reports for the build they just ran, read from
`--message-format=json-render-diagnostics`, rather than a fixed path
under `target/`. They honor `CARGO_TARGET_DIR` and never run a stale
binary.

`tools/coverage-test.sh` specifies this on a fixture workspace with a
stale `target/release/channel` and `target/release/decode` planted.
There `decode.sh` passes with the fixed frame its fixture decoder
prints, and a test runs the helper `channel.sh` just built. Coverage
reports the helper's source as 3/3 lines, the planted `channel` is left
untouched, no profile exists outside `target/llvm-cov-target`, and
workspace coverage reports the root package and testutil. A plain run
after coverage runs a helper without `__llvm_prf` symbols and leaves no
profile in the root. `tools/verify-build.sh` runs the test and blocks
when it does not hold.

A direct `cargo llvm-cov nextest` exports `CARGO_LLVM_COV` and its
wrapper but no target directory. The check scripts that build a helper
(`channel.sh`, `decode.sh`, `il2p.sh`, `rs.sh`) source
`tools/helper-target.sh`, which then points `CARGO_TARGET_DIR` at
cargo-llvm-cov's own `llvm-cov-target`, so the instrumented helper and
its profiles stay there as they do under `coverage.sh`. The fixture
specifies this too: after a direct run the planted
`target/release/channel` is untouched and no profile lies outside
`target/llvm-cov-target`.

## Exact bounds

A schema-1 snapshot records the `workspace-cpu` scope, the GPU
exclusion, the source paths and covered/count line measurements. The
source list must match the measured file keys, and the CPU total may not
be empty. Counts and their totals must be nonnegative integers below
2^26, and covered cannot exceed count. This bound keeps ratio
cross-products exact in jq's numeric representation.

The total covered/count ratio may not decrease. An existing file may
lose at most 0.5 percentage points. A new file needs at least 80 percent
of its executable lines covered. A file with zero executable lines has
nothing to cover and is treated as 100 percent. Removed source files
leave the total, but a missing measurement for an executable source that
still exists is an error.

Parsing and sans-IO protocol code must have every line covered: each
file under `packetd/protocol/src`, `urf/src/types` and
`timberwolf/l2/src` must have all of its executable lines covered,
whatever the baseline says. A file there with a line no test reaches
blocks `--check` as `incomplete`. A missed line gets a worked-example
test, or it is deleted as unreachable and the types changed so that it
cannot be written. llvm-cov counts a function by its best covered
instantiation, and counts a function linked into several test binaries
once per binary. One test binary, normally the crate's own unit tests,
must therefore reach every line of each function on one instantiation.
Kani proof modules are not compiled by a test run and are not measured.

Comparisons use integer cross-products, without rounding the displayed
percentages. For example, changing 160/200 to 159/200 loses exactly 0.5
points and meets the per-file bound, but still blocks if it lowers the
workspace total.

## Commands and baseline changes

- `tools/coverage.sh` measures without changing the baseline.
- `tools/coverage.sh --check` measures and compares with
  `tools/coverage-baseline.json`.
- `tools/coverage.sh --compare` reads one `{baseline,current}` JSON
  object from standard input and compares the two without compiling or
  running tests.
- `tools/coverage.sh --rebaseline` measures and writes a sorted snapshot
  atomically. An existing baseline must pass comparison before it is
  replaced. The first baseline records the measured state, including
  existing coverage below 80 percent.

A collection error or a violated bound produces JSON with `blocked:true`
and exit status 2. Only an explicit `--rebaseline` changes a baseline,
and the new baseline is committed separately from the implementation.
Tests specify exact thresholds, malformed snapshots, command scope,
missing measurements and GPU separation.
