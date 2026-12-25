# Coverage ratchet

`tools/coverage.sh` prevents CPU test coverage from falling. It uses the
installed cargo-llvm-cov and LLVM's report rather than interpreting
source lines itself. The script collects the measurements and replaces
the baseline atomically; the pure report and comparison functions are in
`tools/coverage.jq`.

## Scope and reporting

Without arguments the script measures the entire workspace, including
each crate's build script. It reports exact covered/count values and
derived percentages for lines, functions and regions. Per-file results
use repository-relative paths, sorted by line coverage and then by path.
The ratchet compares lines and functions.  Regions are only reported.

The GPU tests need a real adapter, so an ordinary test run ignores them
and `tools/gpu.sh` runs those that compare a shader with its CPU
implementation.  The coverage report names three of the ignored tests
and keeps the measured results of the GPU files under `excluded`.  They
do not enter the CPU totals or the baseline, and their presence does not
mean that the GPU tests pass.

The inventory of executable sources is taken by ast-grep with the rules
in `tools/coverage-sources.yml`.  It holds every file under a member's
`src/`, and its build script, that contains a function with a body,
leaving out test files, the GPU crate, and modules that an ordinary test
run does not compile, such as Kani proofs and loom models.  Every file
in it must appear in the LLVM report.  The snapshot also includes every
other CPU file LLVM measured.  An inventory file with no measurement
blocks `--check` and `--rebaseline`.

A filtered report, such as `tools/coverage.sh -p twmodem`, is not
compared with the baseline. `--check` and `--rebaseline` reject
additional arguments before running tests, so a partial run can neither
update nor satisfy the workspace baseline.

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

The `report` subcommand has no `--workspace`.  The workspace measurement
therefore passes `-p` for every package `cargo metadata` lists. A
filtered measurement passes the crates named with `-p`, while all of its
arguments go to nextest.

`tools/channel.sh` and `tools/decode.sh` run the executable that cargo
reports for the build they just ran, read from
`--message-format=json-render-diagnostics`, rather than a fixed path
under `target/`. They honor `CARGO_TARGET_DIR` and never run a stale
binary.

A direct `cargo llvm-cov nextest` exports `CARGO_LLVM_COV` and its
wrapper but no target directory. The check scripts that build a helper
(`channel.sh`, `decode.sh`, `il2p.sh`, `rs.sh`) source
`tools/helper-target.sh`, which then points `CARGO_TARGET_DIR` at
cargo-llvm-cov's own `llvm-cov-target`, so the instrumented helper and
its profiles stay there as they do under `coverage.sh`.

## Exact bounds

A snapshot, of schema 2, records the covered and total line counts of
the workspace, and for each source file its covered and total counts of
lines and of functions.  The counts are nonnegative integers below 2^26,
and covered cannot exceed the total. This bound keeps ratio
cross-products exact in jq's numeric representation.  In a baseline the
workspace total or a file's function counts may be missing, and are then
not compared until the next `--rebaseline` records them.

The workspace's ratio of covered lines may not decrease. An existing
file may lose at most 0.5 percentage points in lines, and as much in
functions. A new file must have at least 80 percent of its executable
lines covered under `packetd/src` and `timberwolf`, and 90 percent under
`packetd/protocol`.  Elsewhere a new file has no minimum. A file with
zero executable lines has nothing to cover and is treated as 100
percent. Removed source files leave the total, but a source that still
exists and was not measured is a violation.

Parsing and sans-IO protocol code must have every line covered: each
file under `packetd/protocol/src` and `timberwolf/l2/src`, and each of
the files that define the types shared through `urf`, must have all of
its executable lines covered, whatever the baseline says.
`complete_trees` in `tools/coverage.jq` lists them. A file there with a
line no test reaches blocks `--check` as `incomplete`. A missed line
gets a worked-example test, or it is deleted as unreachable and the
types changed so that it cannot be written. llvm-cov counts a function
by its best covered instantiation, and counts a function linked into
several test binaries once per binary. One test binary, normally the
crate's own unit tests, must therefore reach every line of each function
on one instantiation. Kani proof modules are not compiled by a test run
and are not measured.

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
  atomically.  It does not compare the measurements with the old
  baseline, so it also records coverage that has fallen.  It writes
  nothing when a test failed or a source was not measured.
- `tools/coverage.sh --inline-tests` lists the test code that
  cargo-llvm-cov would measure as production code, by default in
  `packetd` and `proto`, and blocks when there is any.

A failed test or a violated bound produces JSON with `blocked:true` and
exit status 2. When the tool itself fails, for example because the
report from cargo-llvm-cov cannot be read, has two records for one file,
malformed counts or a path outside the repository, the exit status is 1.
Only an explicit `--rebaseline` changes a baseline, and the new baseline
is committed separately from the implementation.

`tools/coverage-test.sh` specifies the comparison, the report, the
source inventory, and the modes that run no tests, each case with its
exact result.  It builds nothing, and does not specify the handling of
helper binaries described above. `tools/verify-build.sh` runs it and
blocks when it does not hold.
