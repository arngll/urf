# Workspace metrics ratchet

`tools/metrics.sh` runs the installed `rust-stats-generator analyze
--skip-tests` on temporary, byte-for-byte copies of the Rust sources.
The inventory of sources is the daemon, audio, gpu, l2, modem and
testutil crates and the root build script. It must agree with Cargo's
workspace metadata, so a newly added member blocks the check until the
source scope is updated. A production file without measurements also
blocks. After checking that the function inventory is complete, the jq
adapter uses ast-grep's declaration ranges to exclude functions inside
`cfg(test)` modules and standalone test functions. Out-of-line test
modules and the files beneath them are excluded by their module paths.
`cfg(not(test))` code is still measured.

Exact clones are recounted from the analyzer's type-1 clone pairs,
leaving out pairs that touch test code. The analyzer numbers lines
without counting blank lines or full-line comments, so its coordinates
are first mapped back to source lines using the source text in the AST.
Missing coordinates or an incomplete clone inventory block the
measurement. The test-exclusion fixture asserts 14 exact production
identities and one production clone, and includes an inline test clone
separated from production code by blank lines.

The normalized snapshot holds the analyzer version, crate roots,
relative file paths, lexical function identities, cyclomatic complexity,
cognitive complexity, code lines and exact-clone count. To tell apart
identically named methods and nested functions without modifying the
analyzer, ast-grep finds the module, trait, impl and enclosing-function
scopes in the source copies the analyzer reads. Its declaration order
and function count must agree with the stock report. An ambiguous
identity blocks, because its measurements would otherwise be merged.

Existing functions may not increase in cyclomatic or cognitive
complexity. Their code lines are recorded but not limited: a function
may grow in lines when growing makes sense, as when rustfmt breaks a
struct literal onto one line per field after a field is added. The check
is for growth for its own sake, which complexity measures better than
length. New functions must stay at or below cyclomatic complexity 10,
cognitive complexity 15 and 60 code lines. Exact-clone blocks may not
increase. Reordering the source does not change a function's identity,
and removing a function does not raise the allowance of any other.
Invalid snapshots and changes of analyzer version block.

`--snapshot` prints a normalized snapshot and modifies no baseline. Only
`--rebaseline` writes the baseline. If one exists, the measurements must
pass comparison with it before it is replaced, atomically. The first
baseline records whatever is measured, including functions already above
the limits for new code. A change of baseline is a commit of its own.

The fixture suite specifies 24 comparator outcomes and 25 stock-analyzer
cases: completeness per crate and for the build script, test exclusion,
workspace membership, identity stability, metric regressions, and
refusal to rebaseline regressions.

`tools/verify-build.sh` runs the metrics check and includes its status
and report in the aggregate JSON. A missing, malformed or blocked
metrics report fails the build even when the Rust tests pass. The
reducer also requires successful clippy and nextest process results and
at least one executed test, because an aborted build emits no test
failures and would otherwise look green. A fixture test specifies these
combinations of failures.

`.config/nextest.toml` turns off nextest's fail-fast, so a red run
counts and lists every test rather than only those that finished before
the first failure. `tools/test.sh` records nextest's exit status under
`nextest`, with the last lines of its stderr when the status is nonzero,
and blocks on a nonzero status. `tools/test-test.sh` specifies this by
running `tools/test.sh` on a fixture crate with one passing and two
failing tests, one thread at a time. It requires passed 1, failed 2 and
nextest status 100. No test runs with a filter that matches nothing or
with a config nextest rejects, so for those it requires a blocked
report, with status 4 for the filter and 96 for the config, along with
nextest's reason. For a nextest killed after one test passed it requires
137.

`tools/lint.sh` formats, applies clippy's machine-applicable fixes and
prints the diagnostics that remain on stdout, blocking when there are
any. `tools/verify-build.sh` runs it for its format and fix step. `cargo
clippy --fix` refuses a tree with no version control, and a jj workspace
has a `.jj` directory but no `.git`. There `lint.sh` passes
`--allow-no-vcs`, because jj snapshots the working copy and the fix can
be undone. Anywhere else cargo decides.

`tools/lint-test.sh` runs `lint.sh` on three copies of a fixture crate
whose one function compares a length with zero. In a jj workspace and in
a git repository the fix makes it `v.is_empty()` and nothing remains. In
a tree with neither, the fix is refused, the source is unchanged, and
`lint.sh` reports `clippy::len_zero` and exits 2.

`tools/verify-build.sh` runs `tools/test-test.sh` and
`tools/lint-test.sh`, and blocks when either does not hold.
