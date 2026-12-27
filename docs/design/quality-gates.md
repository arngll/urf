# Deterministic quality checks

These checks make measurements of the code enforceable on subsequent
changes.

## Code metrics

`tools/metrics.sh` copies the Rust sources of the workspace's member
crates, or of the crates `-p` names, into a temporary tree and runs
`rust-stats-generator analyze --skip-tests --format json` once over that
tree. Because there is one analysis, it finds clones between crates.
Build output directories are excluded. Measurements come from the
installed stock analyzer, which parses source without expanding macros
or selecting platform features.

Before comparing functions, the wrapper compares the copied source
inventory with the report's file paths. If a source is missing from the
report, both ordinary checks and rebaselining are blocked, with its path
in `unmeasured` and the analyzer's stderr in `error`. Files under
directories named `tests` are the only inventory exceptions, matching
the stock tool's `--skip-tests` exclusion. This includes
integration-test roots and nested unit/property-test directories.

`tools/metrics-baseline.json` contains sorted, timestamp-free records. A
function is identified by source root, relative file, enclosing modules
and functions, impl self type and trait, and function name. Declaration
order and source line numbers are not part of the identity. If an
identity is ambiguous, the check stops. Each root must have function
records, and invalid or incomplete reports stop the check. `ast-grep`
supplies the enclosing source scopes that the stock report does not
distinguish. Its function inventory must match the analyzer's names and
traversal order in each file before the records can be compared.

Existing functions may not exceed their baseline cyclomatic complexity
or cognitive complexity. Their length is recorded but not limited: a
function may grow in lines when growing makes sense, as when rustfmt
breaks a struct literal onto one line per field after a field is added.
The check catches growth for its own sake, which complexity
measures better than length. New functions may have at most 10
cyclomatic complexity, 15 cognitive complexity and 60 body lines. Length
is the analyzer's `code_lines` field: this version counts the whole
body, including blank lines and comments. The number of exact clone
pairs in each crate may not exceed that crate's baseline. Test code is
held to the same limits, but its functions and clones are counted apart
from the code that ships. Documentation coverage is excluded.

The stock analyzer's clone detection reads every line of a file, test
modules included, and extends each match as far as the lines agree. The
closing braces at the end of a file's code, joined to its `#[cfg(test)]
mod tests { use super::*;` header, count as a clone of every other file
that ends the same way. The wrapper finds each `#[cfg(test)]`
module with `ast-grep` and maps its lines to the analyzer's numbering,
which omits blank and `//` lines. It counts an exact clone pair only
when six consecutive lines of it stay, in each file, inside one test
module or outside all of them, and none of the six is a test module's
attribute or `mod` line. A duplicated block of test code counts, but a
match that only reaches across a header does not.

A match that is mostly closing delimiters does not count either. The
analyzer matches any six lines that agree. A line that is only `}`, `)`
or `]`, with at most a `;` or `,` after it, agrees with every other at
the same indentation, so two unrelated functions that close the same
depth of nesting at once count as a clone. The wrapper lists each file's
closing lines in the analyzer's numbering and counts a pair only when at
least half of its lines are something else. `tools/metrics-test.sh`
holds a fixture of two functions, one of nested `if`s and one of `for`,
`while`, `loop` and `match`, whose only shared lines are a run of six
closing braces. It counts no clone there, and still counts one for a
duplicated six-line function whose last line is its `}`.

An ordinary check never writes the baseline. `tools/metrics.sh
--rebaseline` creates the initial snapshot, or, after a passing
comparison, records improvements, removes deleted functions and includes
new functions within their limits. It refuses increases, unless `--force`
is given too, which records the tree whatever the comparison says. That
is for a baseline taken under a layout or analyzer that no longer
exists. The baseline is replaced atomically, and its diff must be
reviewed and committed on its own. Both modes emit JSON, and exit 2 on a
violation or a source the analyzer left out, and 1 when the analysis
itself failed.

`tools/metrics-test.sh` checks the comparison policy using exact
synthetic snapshots. `tools/verify-build.sh` runs these tests, and
`tools/daily.sh` runs the metrics check itself.

## Test runs

`.config/nextest.toml` turns off nextest's fail-fast, so every tool that
runs nextest runs the whole suite after a failure, and a red report
counts and lists every test. It also terminates a test that runs an hour
(sixty periods of 60 seconds), so a hung test fails the run with its
name instead of hanging it. The slowest real tests, the ABTP handshake
properties, have taken 20 minutes on a loaded machine.

`tools/test.sh` records nextest's exit status under `nextest`, with the
last lines of its standard error when the status is not zero. It blocks
when that status is not zero, or when no test passed or failed. It lists
under `not_run` each test binary with tests it ignored, and how many.
The default nextest profile leaves out the package `interop`, whose
tests start other programs, and `not_run` does not list it.

`tools/test-test.sh` runs `tools/test.sh` on a fixture crate with one
passing and two failing tests, one thread at a time, and requires passed
1, failed 2, both failures listed, nextest status 100, and the fixture's
two ignored tests under `not_run`. It also requires a blocked report
with nextest's status for a filter that matches nothing (4), for a
config nextest rejects (96, with the reason as the last line of its
standard error), and for a nextest killed after one test passed (137,
passed 1). A hung test, run with the configuration's period cut to one
second and its limit to two, must be terminated and listed as the one
failure (100). The fixture has a package `interop` whose test fails, and
a run of the whole workspace must leave it out.

`tools/interop.sh` records nextest's status the same way and blocks on
it. `tools/interop-test.sh` runs it on a fixture workspace that has a
package `interop` and some ignored unit tests, one of which kills
nextest when asked. It requires the 40
tests that passed before the kill to be counted and nextest status 137.
It also runs it with a config nextest rejects (96, with its reason).
The fixture's `interop` has a test for each program test that runs a
second time with programs built with librax25. A test that fails only in
that pass must block the run and be listed under `built_with_librax25`,
with none failed under `tests`.

`tools/verify-build.sh` runs `tools/lint.sh` and `tools/test.sh` rather
than repeating their steps, on the crates `-p` names or on the whole
workspace, and reports their output under `lint` and `tests`. It runs
`tools/lint.sh` without `--check`, so it formats and fixes the crates it
checks. It then runs every `tools/*-test.sh`, the tests of the checks
themselves, and reports them under `specs`. Any of the three blocks.
What takes long, metrics and TLA+ among it, runs in `tools/daily.sh`
instead.

Every tool runs in a jj workspace, which has a `.jj` directory and no
`.git`. A tool goes to the directory above its own, or asks `jj root`
and, where that fails, git. The fixtures of `tools/test-test.sh` and
`tools/interop-test.sh` are such trees.

## Lint runs

`tools/lint.sh` formats the workspace and applies clippy's fixes before
it reports what is left. `tools/lint.sh --check` changes nothing, so the
check never edits the tree it measures. It reports each file rustfmt
would change as a `rustfmt` diagnostic, and reports every clippy warning
instead of fixing it. `tools/lint-test.sh` runs the check on a fixture
crate with one unformatted file holding a needless `return`, and
requires the file unchanged, a blocked report and exactly the
`clippy::needless_return` and `rustfmt` diagnostics.

`cargo clippy --fix` refuses a tree with no version control it knows, as
in a jj workspace, so there lint.sh passes `--allow-no-vcs`: jj
snapshots the working copy, so the fix can be undone. Anywhere else
cargo decides.
`tools/lint-test.sh` also runs the fix on three copies of a fixture
crate whose one function compares a length with zero. In a jj workspace
and in a git repository the fix makes it `v.is_empty()` and nothing
remains. In a tree with neither, the fix is refused, the source is
unchanged, and lint.sh reports `clippy::len_zero` and exits 2.

## TLA+ specifications

The specifications live in `docs/<project>/formal`, one `.tla` file per
model and one or more `.cfg` files per specification. Each directory's
`manifest.json` names, for each configuration, its specification and
what TLC must find: `holds`, or `violates` with the invariant or
property it must find violated. A configuration that seeds a bug must
therefore catch it.

TLC is too slow to run on every commit, so `tools/tla.sh --run
[config.cfg ...]` runs it asynchronously, one configuration at a time,
on the named configurations or on every one without a current result. It
uses `TLA_WORKERS` threads (default 8) and keeps TLC's state in a
scratch directory. It records each result in that directory's
`results.json` with the SHA-256 of the specification and the
configuration it checked. Long runs go detached:

    setsid nohup tools/tla.sh --run >/dev/null 2>&1 &

`tools/tla.sh` with no arguments is the check. It blocks when a
configuration is missing from the manifest or the disk, has no result,
has a result for a specification or configuration since edited, or
found other than what the manifest says. `tools/tla.jq` holds its pure
half: reading TLC's output as a result, and deciding the check from the
manifest, the results and the hashes on disk.

TLC names a violated invariant and a violated action property, but it
reports a violated liveness property only as "Temporal properties were
violated". The check names it from the configuration: when the
configuration checks a single property, the violation is that
property's, and otherwise it is recorded as `temporal properties`. A
configuration that seeds a liveness bug therefore checks only the
property it breaks.

`tools/tla-test.sh` specifies `tla.jq` with exact results. Most
specifications have comments that say what the module models and what its
variables stand for. The reasoning behind a model and its citations are
in its design document. `tools/verify-build.sh` runs
`tools/tla-test.sh`, and `tools/daily.sh` runs `tools/tla.sh`.

## Mail simulation

`testkit/src/simulation.rs` is a deterministic simulation of two
stations, N7LEM and NJ7P, forwarding mail to each other in one process.
Each has in-memory stores and `messagesd`'s forward task. The test that
runs the simulation gives it the program that carries a station's calls
and what answers the other's. There are two such tests, because the code that
answers a partner by ABTP is ubbnode's, and stationd does not depend on
ubbnode. In stationd's (`stationd/src/sim_tests.rs`), stationd's timers
run the queues, the forward task starts a forward for each call, and the
answering side's FBB protocol (`messagesd_client::forward::session`)
answers them. In ubbnode's (`ubbnode/src/sim_tests.rs`), a loop runs a
forward each minute while anything is queued, and ubbnode's answering of
ABTP (`ubbnode/src/session/mode/abtp/answering.rs`) answers.

In the station `messagesd` and each `rfmsgsfwd` are
processes of their own; here the forward task and `rfmsgsfwd`'s library
are on the same runtime, and the handle's commands are read directly,
because a socket between them would let the order of a run vary.
Between the stations, in place of packetd, is a connector whose
circuits pass each piece sent through a faulty link.

Everything runs on one current-thread tokio runtime with its clock
paused, so time is virtual and only the scheduler determines a run's
order. The stores answer on their own threads, but a caller waits for
each answer, so they add no order of their own. `userd`'s accounts,
which the answering station asks for the ABTP challenge and the proof,
are served on this runtime and asked on it. The answering side awaits
those answers, and while a runtime with a paused clock waits for another
thread it moves its clock to the next timer; asked of a server on a
thread of its own, the caller's 300 s limit on the handshake passed
before the arithmetic was done. Every choice is drawn
from the seed: what each station posts and when (one to four personal
messages of up to 3,000 bytes in the first twenty minutes), whether a
call is answered, and what becomes of each piece. In stationd's
simulation the seed also picks the protocol both stations forward by:
FBB with LZHUF bodies (B0), B1 or B2. In ubbnode's it is always ABTP.
DIDADIT is not among them: each station's block for the other says
`allow_didadit #false`, because two of our stations that both offer
DIDADIT use it whatever else they offer. The ABTP caller's ephemeral is
drawn from the generator of what places the calls and the answering station's
challenge from `userd`'s. Both generators are seeded from the
run, so a handshake's bytes are the same each time too.

For the first thirty minutes the link fails as packetd would report it
at the session interface. A call goes unanswered (one in eight), and
each piece is delayed by 20 ms to 2 s, in order, or is lost in one of
three ways: with the link reset (`Reset` at both ends, 3%), with the
loss reported (`Lost` at the far end, 2%), or with the link (`Closed`
with `LinkFailure` at both ends, 3%). AX.25 and NET/ROM repair loss,
corruption and reordering on the air beneath the circuit, and only these
four faults reach a session. After thirty minutes the link is clean, and
the stations run on until four hours have passed, so that whatever was
left is tried again, by stationd's forward timer every five minutes and
by ubbnode's loop every minute.

At the end, for each station's posts, the station holds none still
queued for the other, the other holds exactly one message with each
post's BID, and the poster counts each forwarded. No circuit is still
carrying. A run that holds returns its trace, one line for each call and
each piece's fate with its virtual time, length and digest. Every seed
that is a multiple of 50 runs twice and must trace the same way. A
violation panics with `seed N: why`.

stationd's ordinary test runs seeds 1 to 4, which include each of its
protocols, and ubbnode's runs seed 3. The ignored `seeds` test of each
runs `SIM_SEEDS` from `SIM_FIRST`, and `tools/sim.sh` runs both beside
packetd's. It builds them optimized, with debug
assertions and overflow checks, because the ABTP handshake's arithmetic
is slow unoptimized. It also builds with `--cfg tokio_unstable`, under
which a simulation seeds the runtime's own random choices (which
`select!` branch it polls first).

## Installed tools

The checks use `rust-stats-generator`, `ast-grep`, `rg` and `jq`, and
the TLA+ check also `tlc`, `sha256sum` and `flock`, from the command
search path. The metrics check does not build, patch or install the
analyzer. The snapshot records the stock analyzer version, currently
0.1.0. A version mismatch stops comparison until the measurements are
reviewed and the baseline explicitly migrated.

The stock tool still reports inline test functions with `--skip-tests`.
Those measurements stay in the baseline while the defect is unresolved.
The wrapper rejects incomplete parse reports and ambiguous identities
instead of dropping records or merging different functions.
