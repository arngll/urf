# Workspace metrics ratchet

tools/metrics.sh runs the installed rust-stats-generator analyze --skip-tests
on temporary copies of Rust sources. The inventory includes the daemon,
audio, gpu, l2, modem and testutil crates, plus the root build script. Cargo
workspace metadata must agree with that inventory; a newly added member
blocks until the source scope is updated. Missing production-file
measurements also block. Source copies remain byte-for-byte unchanged.
After checking the complete function inventory, the jq adapter excludes
functions inside cfg(test) modules and standalone test functions using
ast-grep declaration ranges. Out-of-line test modules and their descendant
files are excluded by their module paths. cfg(not(test)) remains measured.

Exact clones are recounted from type-1 clone pairs, excluding pairs that
touch test code. The AST source text maps the analyzer's normalized line
coordinates (without blank lines or full-line comments) back to source
lines before checking test spans. Missing coordinates or an incomplete
clone inventory block the measurement. The test-exclusion fixture asserts
14 exact production identities and one production clone, including an
inline test clone separated from production by blank lines.

The normalized snapshot retains analyzer version, crate roots, relative
file paths, lexical function identities, cyclomatic complexity, cognitive
complexity, code lines and exact-clone count. ast-grep identifies module,
trait, impl and enclosing-function scopes in the analyzer's prepared source
copies. Its declaration order and function count must agree with the stock
report. This distinguishes identically named methods and nested functions
without modifying the analyzer. Ambiguous identities block rather than
merging measurements.

Existing functions may not increase in cyclomatic or cognitive complexity.
Their code lines are recorded but not limited: a function may grow in lines
when growing makes sense, as when rustfmt breaks a struct literal onto one
line per field after a field is added. The gate is for growth for its own
sake, which complexity measures better than length (Dan's ruling,
timberwolf-z1r.35). New functions
must stay at or below cyclomatic complexity 10, cognitive complexity 15 and
60 code lines. Exact-clone blocks may not increase. Source reordering does
not change identity; removing a function does not increase other functions'
allowances. Invalid snapshots and analyzer-version changes block.

--measure emits a normalized snapshot without modifying a baseline.
--rebaseline is the only baseline writer and must pass comparison against
an existing baseline before replacing it atomically. The first baseline
records existing measurements, including preexisting functions above new-code
limits. Baselines have their own commits. The normal check never updates one.

The fixture suite specifies 24 comparator outcomes and 25 stock-analyzer
cases: per-crate and build-script completeness, test exclusion, workspace
membership, identity stability, metric regressions, and refusal to
rebaseline regressions. The same scope adapter and comparison rules are
used by the established usrv metrics gate.

tools/verify-build.sh runs the metrics check and includes its status and
report in the aggregate JSON. Missing, malformed or blocked metrics reports
fail the build gate even when Rust tests pass. The reducer also requires
successful clippy and nextest process results and at least one executed
test; an aborted build cannot appear green merely because no test failures
were emitted. A fixture test specifies these failure combinations.

`.config/nextest.toml` turns off nextest's fail-fast, so a red run counts
and lists every test rather than those that finished before the first
failure. tools/test-test.sh runs tools/test.sh on a fixture crate with one
passing and two failing tests, one thread at a time, and requires passed 1
and failed 2. With a filter that matches nothing and with a config nextest
rejects, no test runs, and it requires a blocked report. tools/test.sh
records nextest's exit status under `nextest`, with the last lines of its
stderr when nonzero, and blocks on nonzero; the specification requires 100
for the red run, 4 when nothing matches, 96 for the rejected config with its
reason, and 137 for a nextest killed after one test passed.
tools/verify-build.sh runs it and blocks when it does not hold.

tools/lint.sh formats, applies clippy's machine-applicable fixes and prints
the diagnostics that remain on stdout, blocking when there are any.
tools/verify-build.sh runs it for its format and fix step. cargo clippy
--fix refuses a tree with no version control, and a jj workspace has a .jj
directory but no .git, so lint.sh passes --allow-no-vcs there: jj
snapshots the working copy, so the fix can be undone. Anywhere else cargo
decides. tools/lint-test.sh runs lint.sh on three copies of a fixture crate
whose one function compares a length with zero: in a jj workspace and in a
git repository the fix makes it `v.is_empty()` and nothing remains; in a
tree with neither the fix is refused, the source is unchanged, and lint.sh
reports clippy::len_zero and exits 2. tools/verify-build.sh runs it and
blocks when it does not hold.
