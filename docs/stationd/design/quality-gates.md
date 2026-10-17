# Deterministic quality gates

Bead `usrv-6so.189.1` makes the measurements behind `usrv-6so.158`,
`usrv-6so.163` and `usrv-6so.168` enforceable on subsequent changes.

## Code metrics

`tools/metrics.sh` copies the Rust sources of the workspace's member
crates, or of the crates `-p` names, into a temporary tree and runs `rust-stats-generator analyze
--skip-tests --format json` once over that tree. One analysis includes
clones between crates. Build output directories are excluded. Measurements
come from the installed stock analyzer, with its `--skip-tests` behavior.
It parses source without expanding macros or selecting platform features.

Before comparing functions, the wrapper compares the copied source inventory
with the report's file paths. An omitted source blocks both ordinary checks
and rebaselining, with its path in `unmeasured` and the analyzer's stderr in
`error`. Files under directories named `tests` are the only inventory
exceptions, matching the stock tool's `--skip-tests` exclusion. This includes
integration-test roots and nested unit/property-test directories.

`tools/metrics-baseline.json` contains sorted, timestamp-free records.
A function is identified by source root, relative file, enclosing modules
and functions, impl self type and trait, and function name. Ambiguous
identities stop the check; declaration order and source line numbers are
not identities. Each root must have function records, and invalid or
incomplete reports stop the check. `ast-grep` supplies the enclosing source
scopes that the stock report does not distinguish. Its function inventory
must match the analyzer's names and traversal order in each file before
the records can be compared.

Existing functions may not exceed their baseline cyclomatic complexity or
cognitive complexity. Their length is recorded but not limited: a function
may grow in lines when growing makes sense, as when rustfmt breaks a struct
literal onto one line per field after a field is added. The gate is for
growth for its own sake, which complexity measures better than length
(Dan's ruling, `usrv-6so.189.26`). New functions may have at most 10
cyclomatic complexity, 15 cognitive complexity and 60 body lines.
Length is the analyzer's `code_lines` field: this version counts the whole
body, including blank lines and comments. The total number of exact clone
blocks may not exceed the baseline. Documentation coverage is excluded,
pending the decision in `usrv-6so.167`.

The stock analyzer's clone detection reads every line of a file, test
modules included, and extends each match as far as the lines agree, so
the closing braces at the end of a file's code joined to its
`#[cfg(test)] mod tests { use super::*;` header count as a clone of
every other file that ends the same way (`usrv-6so.189.16`). The
wrapper finds each `#[cfg(test)]` module with `ast-grep`, maps its lines
to the analyzer's numbering, which omits blank and `//` lines, and
counts an exact clone pair only when six consecutive lines of it stay,
in each file, inside one test module or outside all of them, and none of
the six is a test module's attribute or `mod` line. A duplicated block
of test code counts; a match that only reaches across a header does not.

Nor does a match that is mostly closing delimiters.  The analyzer
matches any six lines that agree, and a line that is only `}`, `)` or
`]`, with at most a `;` or `,` after it, agrees with every other at the
same indentation, so two unrelated functions that close the same depth
of nesting at once count as a clone (usrv-6so.189.64).  The wrapper
lists each file's closing lines in the analyzer's numbering and counts
a pair only when at least half of its lines are something else.
`tools/metrics-test.sh` holds a fixture of two functions, one of nested
`if`s and one of `for`, `while`, `loop` and `match`, whose only shared
lines are a run of six closing braces: it counts no clone, and a
duplicated six-line function, the last line its `}`, still counts one.

An ordinary check never writes the baseline. `tools/metrics.sh --rebaseline`
creates the initial snapshot, or, after a passing comparison, records
improvements, removes deleted functions and includes new functions within
their limits. It refuses complexity increases even when explicitly rebaselining.
The baseline is replaced atomically and its diff must be reviewed and
committed with the source change. Both modes emit JSON and exit 2 on a
violation or a failed analysis.

`tools/metrics-test.sh` checks the comparison policy using exact synthetic
snapshots. `tools/verify-build.sh` runs these tests and the metrics check as
blocking sections alongside the Rust checks.

## Test runs

`.config/nextest.toml` turns off nextest's fail-fast, so every tool that
runs nextest runs the whole suite after a failure, and a red report counts
and lists every test. It also terminates a test that runs an hour (sixty
periods of 60 seconds), so a hung test fails the run with its name instead
of hanging it; the slowest real tests, the ABTP handshake properties, have
taken 20 minutes on a loaded machine. `tools/test.sh` records nextest's exit
status under`nextest`, with the last lines of its standard error when the status is not
zero, and blocks when that status is not zero or when no test passed or
failed. `tools/test-test.sh` runs `tools/test.sh` on a fixture crate with one
passing and two failing tests, one thread at a time, and requires passed 1,
failed 2, both failures listed and nextest status 100. It also requires a
blocked report with nextest's status for a filter that matches nothing (4), a
config nextest rejects (96, with the reason as the last line of its standard
error), a nextest killed after one test passed (137, passed 1), and a hung
test, run with the configuration's period cut to one second and its limit
to two, terminated and listed as the one failure (100).
`tools/test.sh` lists under `not_run` each test binary with tests it
ignored, and how many; `tools/test-test.sh` requires the fixture's two
ignored tests there.
`tools/interop.sh` records nextest's status the same way and blocks on it;
`tools/interop-test.sh` runs it on a fixture crate whose `ukza` test binary
holds a passing ignored test and one that kills nextest after it, and
requires passed 1 and nextest status 137, then a config nextest rejects (96,
with its reason).
`tools/verify-build.sh` runs `tools/lint.sh --check` and
`tools/test.sh --workspace` rather than repeating their steps, reports their
output under `lint` and `tests`, and runs `tools/test-test.sh` and
`tools/interop-test.sh` as blocking sections.
Every tool finds the tree from its own path, not from git, so each runs in
a jj workspace, which has a `.jj` directory and no `.git`; the fixtures of
`tools/test-test.sh` and `tools/interop-test.sh` are such trees.

## Lint runs

`tools/lint.sh` formats the workspace and applies clippy's fixes before it
reports what is left. `tools/lint.sh --check` changes nothing: it reports each
file rustfmt would change as a `rustfmt` diagnostic, and every clippy warning
instead of fixing it, so the gate never edits the tree it measures.
`tools/lint-test.sh` runs the check on a fixture crate with one unformatted
file holding a needless `return`, and requires the file unchanged, a blocked
report and exactly the `clippy::needless_return` and `rustfmt` diagnostics.
`tools/lint.sh` finds the tree from its own path, not from git, so it runs
in a jj workspace, which has a `.jj` directory and no `.git`.  `cargo clippy
--fix` refuses a tree with no version control, so there lint.sh passes
`--allow-no-vcs`: jj snapshots the working copy, so the fix can be undone.
Anywhere else cargo decides.  `tools/lint-test.sh` also runs the fix on
three copies of a fixture crate whose one function compares a length with
zero: in a jj workspace and in a git repository the fix makes it
`v.is_empty()` and nothing remains; in a tree with neither the fix is
refused, the source is unchanged, and lint.sh reports `clippy::len_zero`
and exits 2 (usrv-6so.189.63, as timberwolf-z1r.51).
`tools/verify-build.sh` runs it as a blocking section.

## TLA+ specifications

The specifications live in `docs/<project>/formal`, one `.tla` file per
model and one or more `.cfg` files per specification. Each directory's
`manifest.json` names, for each configuration, its specification and what TLC must find:
`holds`, or `violates` with the invariant or property it must find
violated. A configuration that seeds a bug is held to catching it.

TLC is too slow to run on every commit, so `tools/tla.sh --run
[config.cfg ...]` runs it asynchronously, one configuration at a time,
on the named configurations or on every one without a current result.
It uses `TLA_WORKERS` threads (default 8) and keeps TLC's state in a
scratch directory. It records each result in that directory's `results.json`
with the SHA-256 of the specification and the configuration it checked.
Long runs go detached:

    setsid nohup tools/tla.sh --run >/dev/null 2>&1 &

`tools/tla.sh` with no arguments is the gate. It blocks when a
configuration is missing from the manifest or the disk, has no result,
has a result for a specification or configuration since edited, or
found other than what the manifest says. `tools/tla.jq` holds its pure
half: reading TLC's output as a result, and deciding the gate from the
manifest, the results and the hashes on disk.

TLC names a violated invariant and a violated action property, but a
violated liveness property only as "Temporal properties were violated".
The gate names it by the configuration: when the configuration checks a
single property, the violation is that property's; otherwise it is
recorded as `temporal properties`. A configuration that seeds a
liveness bug therefore checks the one property it breaks.

`tools/tla-test.sh` specifies `tla.jq` with exact results. The
specification and configuration files carry an SPDX line only; each
model's reasoning and citations are in its design document.
`tools/verify-build.sh` runs `tools/tla-test.sh` and `tools/tla.sh` as
blocking sections.

## Mail simulation

`stationd/src/sim_tests.rs` is a deterministic simulation of two
stations, N7LEM and NJ7P, forwarding mail to each other
(usrv-6so.189.13; moved from ubbnode by urf-5l8.8).  Each is stationd's
forwarding as `main.rs` wires it: in-memory stores, its forward task,
and the answering side's FBB and ABTP protocols
(`urf::mail::forward`) that answer the other's calls, in one process.  Between them, in place of the engine, is a
connector whose circuits pass each piece sent through a faulty link.
Everything runs on one current-thread tokio runtime with its clock
paused, so time is virtual and a run's order is the scheduler's alone;
the stores answer on their own threads, but a caller waits for each
answer, so they add no order of their own.  Every choice is drawn from
the seed: what each station posts and when (one to four personal
messages of up to 3,000 bytes in the first twenty minutes), whether a
call is answered, and what becomes of each piece.  The seed also picks
the protocol both stations forward by: FBB with LZHUF bodies (B0), B1,
B2, or ABTP.  DIDADIT is not among them: our BBS never offers it, so
two of our stations never use it.  The ABTP caller's ephemeral and
the answering station's challenge are drawn from generators seeded from
the run, the forward task's and the identity store's, so a handshake's
bytes are the same each time too.

For the first thirty minutes the link fails as the engine would report
it at the session interface: a call goes unanswered (one in eight), and
each piece is delayed by 20 ms to 2 s, in order, or lost with the link
reset (`Reset` at both ends, 3%), lost and said to be (`Lost` at the far
end, 2%), or lost with the link (`Closed` with `LinkFailure` at both
ends, 3%).  Loss, corruption and reordering on the air are AX.25's and
NET/ROM's to repair beneath the circuit; what reaches a session of
them is these four.  After thirty minutes the link is clean, and the
stations run on until four hours have passed, so that the forward
timer (every five minutes) retries whatever was left.

At the end, for each station's posts: the station holds none still
queued for the other, the other holds exactly one message with each
post's BID, and the poster counts each forwarded.  No circuit is still
carrying.  A run that holds returns its trace, one line for each call
and each piece's fate with its virtual time, length and digest; every
seed a multiple of 50 runs twice and must trace the same way.  A
violation panics with `seed N: why`.  The ordinary test runs seeds 1 to
4, one of each protocol; the ignored `seeds` test runs `SIM_SEEDS`
from `SIM_FIRST`, and `tools/sim.sh` runs it beside packetd's.  It
builds stationd's optimized, with debug assertions and overflow checks,
because the ABTP handshake's arithmetic is slow unoptimized, and with
`--cfg tokio_unstable`, under which the simulation also seeds the
runtime's own random choices (which `select!` branch it polls first).

## Installed tools

The gates use `rust-stats-generator`, `ast-grep`, `rg` and `jq`, and the
TLA+ gate also `tlc`, `sha256sum` and `flock`, from the command search
path. The metrics gate does not build, patch or install the analyzer.
The snapshot records the stock analyzer version, currently 0.1.0; a version
mismatch stops comparison until the measurements are reviewed and the
baseline explicitly migrated.

`usrv-6so.189.16` records observed stock-tool limitations, including inline
test functions still reported with `--skip-tests`. Those measurements stay
in the baseline while the defect is unresolved. The wrapper rejects
incomplete parse reports and ambiguous identities instead of dropping
records or merging different functions.
