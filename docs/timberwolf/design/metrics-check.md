# Workspace metrics ratchet

`tools/metrics.sh` runs the installed `rust-stats-generator analyze
--skip-tests` on temporary, byte-for-byte copies of the Rust sources.
It measures every member that Cargo's workspace metadata lists, or only
the crates named with `-p`, so a crate added to the workspace is
measured without any change to the script.  Every `.rs` file of a crate
is measured, a build script included, except integration tests under
`tests/` and fuzz targets under `fuzz/`.  The analyzer leaves a file it
cannot parse out of its report without saying so, so the check blocks
unless every file it copied is in the report.

Test code is measured too, and held to the same rules, but it is counted
apart from the code that ships.  ast-grep, with the rules in
`tools/metrics-scopes.yml`, finds it: functions under `#[test]`, items
under `#[cfg(test)]` or `#[cfg(kani)]`, files marked `#![cfg(test)]`,
`tests.rs`, and the files of test modules with every module beneath
them.  `cfg(not(test))` code counts as code that ships.

Exact clones are recounted from the analyzer's type-1 clone pairs.  A
pair with any line in test code is counted as a test clone.  The
analyzer numbers lines without counting blank lines or full-line
comments, so its coordinates are first mapped back to source lines using
the source text in the AST.  A pair counts only if six consecutive lines
of it lie in one piece of code in each file, all outside test code or
all inside one test item, and if at least half of its lines are more
than closing delimiters.  Coordinates outside the file or an incomplete
clone inventory make the measurement fail.

The snapshot holds the analyzer's version, a record of each function's
cyclomatic complexity, cognitive complexity and code lines, and the
number of exact clones in each crate, with test code in records of its
own.  A function's key is its file's path in the workspace, the modules,
traits, impls and functions around it, and its name.  ast-grep finds
these scopes in the source copies the analyzer reads, and its functions
must agree with the analyzer's in order and number.  The key does not
depend on the position in the file, so reordering the source does not
change it.  Where two functions would have the same key, as the
variants of a function under `#[cfg(unix)]` and `#[cfg(not(unix))]` do,
the `cfg` attributes are added to it.  If two functions still share a
key the measurement fails, because their records would otherwise be
merged.

Existing functions may not increase in cyclomatic or cognitive
complexity. Their code lines are recorded but not limited: a function
may grow in lines when growing makes sense, as when rustfmt breaks a
struct literal onto one line per field after a field is added. The check
is for growth for its own sake, which complexity measures better than
length. New functions must stay at or below cyclomatic complexity 10,
cognitive complexity 15 and 60 code lines. Exact-clone blocks may not
increase, in any crate.  Removing a function does not raise the
allowance of any other.  A crate with no clone count in the baseline is
new, and its clones are not checked.  An invalid baseline and a change
of analyzer version block.

`--snapshot` prints a normalized snapshot and modifies no baseline. Only
`--rebaseline` writes the baseline. If one exists, the measurements must
pass comparison with it before it is replaced, atomically. The first
baseline records whatever is measured, including functions already above
the limits for new code.  With `-p`, only the entries of the crates
named are replaced.  `--rebaseline --force` records the measurements
whatever the comparison says.  It is for a baseline that was taken under
a layout or an analyzer that no longer exists.  A change of baseline is
a commit of its own.

`tools/metrics-test.sh` specifies the check.  The comparison is
specified case by case in `tools/metrics-tests.jq`, and what a snapshot
measures by the fixtures under `tools/testdata/metrics*`.  A scratch
workspace of three crates specifies what the script does with a
baseline: which files it measures, the narrowing to a crate, the
stability of the keys, regressions, and the refusal to rebaseline them.

`tools/daily.sh` runs the metrics check once a day, with the other long
checks.  `tools/verify-build.sh` is the check for the edit, compile and
test loop.  It runs `tools/lint.sh`, `tools/test.sh` and every check's
specification (`tools/*-test.sh`), and `tools/verify.jq` makes one
report of them.  The report is blocked when any of the three is missing,
exits nonzero, or reports an error, and also when no test ran, because
an aborted build emits no test failures and would otherwise look green.
`tools/verify-build-test.sh` specifies these combinations of failures.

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

`tools/lint-test.sh` runs `lint.sh` on copies of a fixture crate whose
one function compares a length with zero. In a jj workspace and in a git
repository the fix makes it `v.is_empty()` and nothing remains. In a
tree with neither, the fix is refused, the source is unchanged, and
`lint.sh` reports `clippy::len_zero` and exits 2.
