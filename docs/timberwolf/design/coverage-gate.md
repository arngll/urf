# Coverage ratchet

The coverage gate prevents reduced CPU test coverage. It uses the installed
cargo-llvm-cov and LLVM report rather than interpreting source lines itself.
Collection and atomic baseline replacement belong in tools/coverage.sh.
The pure report and comparison functions live in tools/coverage.jq.

## Scope and reporting

Without arguments the script measures the entire workspace, including build.rs.
It reports exact covered/count values and derived percentages for lines,
functions and regions. Per-file results use repository-relative paths and sort
by line coverage, then path. Only line coverage determines the ratchet.

GPU tests need a real adapter and are currently ignored. The report names those
tests and retains the measured GPU file results under excluded. GPU measurements
do not enter CPU totals or the baseline; this does not claim that GPU tests pass.

The executable source inventory comes from the stock metrics wrapper's current
function measurements. GPU, benchmark and test source files are excluded from
that inventory. Every remaining function-bearing file must appear in the LLVM
report. The snapshot also includes all CPU files measured by LLVM, including
files with no functions in the metrics inventory. Missing measurements, duplicate
file records, malformed counts, and paths outside the repository block.

Filtered reporting, such as tools/coverage.sh -p twmodem, remains available.
Filtered reports have no baseline snapshot. --check and --rebaseline reject
additional arguments before running tests, so partial runs cannot update or
satisfy the workspace baseline.

## Helper binaries and profiles

Some tests run a gate script that builds its own release helper with cargo,
such as tools/channel.sh building the channel binary. cargo-llvm-cov
instruments through RUSTC_WRAPPER and sets no target directory for child
processes, and cargo's fingerprint ignores the wrapper. Under a plain
cargo llvm-cov nextest, such a helper is therefore built instrumented into
target/release; its release objects are missing from the report, and a later
plain test run reuses the instrumented binary, which writes default_*.profraw
into its working directory.

tools/coverage.sh collects in cargo-llvm-cov's external-binary mode instead.
In one subshell it exports CARGO_TARGET_DIR=target/llvm-cov-target, evaluates
cargo llvm-cov show-env, runs cargo llvm-cov clean --workspace and
cargo nextest run, then runs cargo llvm-cov report with one -object for every
executable at the top of target/llvm-cov-target/release in LLVM_COV_FLAGS.
The report subcommand has no --workspace; without a package selection it
reports only the root package. The workspace measurement passes -p for every
package cargo metadata lists, and a filtered measurement passes its own
arguments, so those must be package selections both nextest and report accept.
Every process under the tests, helper builds included, builds into the
coverage target, LLVM_PROFILE_FILE points into it, and the report merges the
debug test objects with the release helper objects. cargo-llvm-cov splits
LLVM_COV_FLAGS on whitespace, so the repository path must not contain spaces.

Gate scripts, tools/channel.sh and tools/decode.sh, run the executable cargo
reports for the build they just ran, read from
--message-format=json-render-diagnostics, rather than a fixed path under
target/. They honor CARGO_TARGET_DIR and never run a stale binary.

tools/coverage-test.sh specifies this on a fixture workspace with a stale
target/release/channel and target/release/decode planted: decode.sh passes
with the fixed frame its fixture decoder prints, a test runs the helper
channel.sh just built, coverage reports the helper's source as 3/3 lines,
the planted channel is left untouched, no profile exists outside
target/llvm-cov-target, workspace coverage reports the root package and
testutil, and a plain run after coverage runs a helper without __llvm_prf
symbols and leaves no profile in the root. tools/verify-build.sh runs it and
blocks when it does not hold.

A direct cargo llvm-cov nextest exports CARGO_LLVM_COV and its wrapper but
no target directory. The gate scripts that build a helper (channel.sh,
decode.sh, il2p.sh, rs.sh) source tools/helper-target.sh, which then points
CARGO_TARGET_DIR at cargo-llvm-cov's own llvm-cov-target, so the
instrumented helper and its profiles stay there as under coverage.sh. The
fixture specifies it: after a direct run the planted target/release/channel
is untouched and no profile lies outside target/llvm-cov-target.

A checkout that ran coverage before this change may hold an instrumented
target/release/channel that cargo still considers fresh. Remove it once with
cargo clean --release -p testutil.

## Exact bounds

A schema-1 snapshot records workspace-cpu scope, the GPU exclusion, source paths
and covered/count line measurements. The source list must match the measured
file keys. A nonempty CPU total is required. Counts and their totals must be
nonnegative integers below 2^26; covered cannot exceed count. This bound keeps
ratio cross-products exact in jq's numeric representation.

The total covered/count ratio may not decrease. An existing file may lose at
most 0.5 percentage points. A new file needs at least 80 percent of its executable
lines covered. A file with zero executable lines has no uncovered obligations
and is treated as 100 percent. Removed source files leave the total; a missing
measurement for an existing executable source is an error.

Parsing and sans-IO protocol code is held to every line: each file under
packetd/protocol/src, urf/src/types and timberwolf/l2/src must have all of its
executable lines covered, whatever the baseline says. A file there with a line
no test reaches blocks --check as incomplete (usrv-6so.189.73). A missed line
gets a worked-example test, or it is deleted as unreachable and the types
changed so that it cannot be written. llvm-cov counts a function by its best
covered instantiation, and a function linked into several test binaries once
per binary, so one test binary, normally the crate's own unit tests, must reach
every line of each function on one instantiation. Kani proof modules are not
compiled by a test run and are not measured.

Comparisons use integer cross-products, without rounding displayed percentages.
For example, changing 160/200 to 159/200 loses exactly 0.5 points and meets the
per-file bound, but still blocks if it lowers the workspace total.

## Commands and baseline changes

- tools/coverage.sh measures without changing the baseline.
- tools/coverage.sh --check measures and compares tools/coverage-baseline.json.
- tools/coverage.sh --compare reads one {baseline,current} JSON object from
  standard input and compares it without compiling or running tests.
- tools/coverage.sh --rebaseline measures and writes a sorted snapshot atomically.
  An existing baseline must pass comparison before replacement. Initial creation
  records the measured state, including existing coverage below 80 percent.

A collection error or a violated bound produces JSON with blocked:true and
exit status 2. A baseline is changed only by explicit --rebaseline and committed
separately from implementation. Tests specify exact thresholds, malformed
snapshots, command scope, missing measurements and GPU separation.
