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
