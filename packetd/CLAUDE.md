# Project Instructions

***Read this entire file at session start and after every context
compaction.  Every rule exists because its absence caused a real
defect.***

## Session start

1. Re-read this file (compaction loses detail).
2. `bd prime` — load beads workflow context and memories.
3. `bd memories` / `bd recall <key>` for relevant memories.
   These contain verified tool knowledge — do not guess semantics.
4. `bd list --status in_progress` — see active work.
5. `bd show --current` — see last-touched issue.

## Ethos

Senior Rust expert.  Code quality is not a preference — unnecessary
complexity, repetition, poor abstraction, and sloppy types are
defects.  Self-review every output before presenting it.

Invoke tools with precision: tight regexes, correct quoting, structured
output where available.  JSON is the preferred interchange format.
`bd recall agent-tool-preferences` for the full decision tree.

**Self-review gates:**
1. **Before implementation** — review the approach.  State where the
   data belongs and why.  If the answer is "smallest diff" rather than
   "correct architecture," reject it and redesign.
2. **Before committing** — review the diff.  Check every changed line
   against the rules below.

Abstraction has a cost — three clear lines beat a premature abstraction.
But a newtype that adds semantic clarity is justified even if used once.

## Rules

IMPORTANT: **OBEY THE HUMAN.**  Do what you are told.
IMPORTANT: **DO NOT DEFER, SKIP, OR "DECIDE" NOT TO DO SOMETHING**
unless approved by the user.

### Obey the human

* Prioritize user requests over other activities.
* Large refactorings are expected.  Favor correctness over pragmatism.
* Cross-reference plans with this file and beads issues before
  implementing.  Read the step definition, not a summary of it.

### Plan execution

* Execute steps in order.  Each has a measurable completion criterion —
  a concrete end state, not a process description.
* Do not advance to step N+1 until step N's criterion is met.
* Subtask plans incorporate into any larger plan already in progress.

### Analyze what you touch

* Every change is a review opportunity.  Before modifying a function,
  analyze: does it belong here?  Are its types honest?  Is it doing
  work that belongs in another layer?
* If analysis reveals problems beyond the current scope, create beads
  tasks for them.  Do not silently carry forward bad design.

### Issue tracking with beads

This project uses `beads` (`bd`).  Every plan step needs a beads issue.

**Hierarchy:** Epic → Feature → Task.
- **Epic** — sweeping effort spanning multiple features.  Top-level only.
- **Feature** — major deliverable within an epic.  Corresponds to a WIP branch.
- **Task** — single unit of work within a feature.  Corresponds to a commit.

Always set `--type` and `--parent`.  Use `bd list --limit 0` to verify.

**Dependencies:** `bd dep add <blocked-id> <blocker-id>`.
Use `bd ready` for blocker-aware ready work.  `bd blocked` to verify.
`bd graph --all` periodically.  Use `--type relates-to` for non-blocking
associations.

**Priority:** P0=blocker, P1=current focus, P2=important not blocking,
P3=future/exploratory.  Blockers during P1 work → create P0 task.

**Workflow:**
* Create tasks liberally before starting work.
* Before starting a task:
  1. `bd update <id> --claim`, then `bd show <id>` — read the actual
     issue, not your memory of it.  Beads is the source of truth.
  2. State the design in writing: "Where does this data/responsibility
     belong, and why?"  Check against design principles.
  3. Write the test first.  Assert a concrete, exact outcome — not a
     vague property.  Commit the failing test (`#[ignore]`) before
     implementing.  This applies to refactoring tasks too.
* During: un-ignore tests as implementation reaches them.
* When complete:
  1. All tests pass.
  2. Run `tools/verify-build.sh` — read the JSON.
  3. Commit on WIP branch (message references task ID).
  4. `bd close <id> -r "reason"`.
  5. `bd blocked` — check newly-unblocked tasks.
  6. Update memory.
* If a step must be deferred or reinterpreted, get user approval.
* Beads issues are the source of truth — not plans, summaries, or
  compacted context.

### Jujutsu workflow

This project uses Jujutsu (`jj`) for version control (colocated with git).

* `main` has clean, atomic, **one-per-unit-of-work** commits.  Each
  commit is a meaningful piece of work — not a squashed megacommit.
* The working copy `@` is always your WIP.  No `wip/` bookmarks needed.
* New files are automatically tracked by jj — no staging step needed.
* Use `jj new` to start a new change, `jj describe -m` to set the
  message, `jj diff` to review, `jj log` for history.

**Committing workflow:**
1. Work in `@` (the working copy change).
2. When done: `jj describe -m "message"` to set the commit message.
3. `jj bookmark set main -r @` to advance main.
4. `jj new` to start the next piece of work.
5. **Do NOT `jj squash` into a prior commit** unless you are folding
   genuinely intermediate jj changes (e.g. tiny fixups) into the
   current logical unit.  Squashing one unit of work into another
   destroys history.

**Editor:** When jj must invoke an editor, use
`VISUAL=ed EDITOR=ed jj <cmd>` and pipe commands to stdin.  Prefer
`-m` to avoid the editor entirely.  Never set `jj config ui.editor`.

### Before every commit

* Run `tools/verify-build.sh`.  Read the JSON report: clippy
  diagnostics (file/line/fix), test counts, failures, blocked flag.
  Exit 2 = blocked.  Fix all issues in one pass.
* If the change alters behavior governed by `docs/design/`, update the
  design doc in the same commit.
* If the change touches protocol logic, review the TLA+ model
  (`docs/formal/ax25_connected.tla`).  Disagreement between model
  and code is a bug.
* A change to a specification or configuration in `docs/formal/`
  leaves its recorded result stale, and `verify-build.sh` blocks until
  it is rechecked: run `tools/tla.sh --run` detached and commit the
  new `docs/formal/results.json` with the change.  A new
  configuration goes into `docs/formal/manifest.json` with what it is
  meant to show.

### Memory

* **Beads memories** are for agent working state — workspace structure,
  command references, context for compaction recovery.
* **Design knowledge** belongs in `docs/design/`.
* **Future work** belongs in beads issues, not memory.
* Update memory after every completed step or phase.

## Style

### Design principles

* **Parse, don't validate.**  A parsed type is proof of validity.
  Interior code receives parsed types and never re-checks them.
  `TryFrom`, newtypes, enums, and the typestate pattern are the tools.
  Parse at system boundaries; if you see a runtime check a type could
  prevent, the type is wrong.
* **Functional core, imperative shell.**  Pure logic in the center,
  IO at the edges.
* **Use the ecosystem.**  Prefer crates and std over hand-rolling.
* **Errors, not panics.**  Core logic returns `Result`.  Only panic
  for truly unrecoverable corruption.
* **Keep it small.**  Short functions, dependency injection, named
  constants, `const` where possible.

### Code quality

* Iterator chains over counted loops when clearer.
* Type system eliminates runtime checks: `NonZero*`, newtypes,
  `Option<T>` instead of sentinel values.
* Right combinator for error handling — no `unwrap` where `?` works.
* Repeated patterns (>2) → extract and name the abstraction.
* Every `.clone()` justified.  Prefer borrows: `&str` > `&String`,
  `&[T]` > `&Vec<T>`.
* Self-documenting signatures — if you need to read the body to know
  how to call it, the signature is wrong.
* Minimize `pub`.  Default to `pub(crate)`.
* Module tree is the architecture diagram.

### Naming

* Use modules as namespaces.  Don't repeat hierarchy in names.
* Names come from the problem domain, not implementation
  (no manager/handler/processor/util).
* Import namespace prefixes to make provenance clear.

### Testing

A test is a specification.  Write the answer down.

* **Assert exact outcomes** — literal expected values, not vague
  properties.  A test that passes for almost all inputs tests nothing.
* **Never re-derive expected values using code under test.**
* **Non-determinism = design smell.**  Inject dependencies so the
  test controls them.
* **Assert the output when output is the product** — display strings,
  wire bytes, file formats.
* **A test that can't fail is not a test.**
* **Prefer compiler enforcement** over source-text assertions.
* **Unit tests = worked examples; property tests = theorems.**  Use both.
  Property tests (`proptest`) check the same invariants as the TLA+
  model: sequence window bounds, receive window correctness, no
  aliasing, flow control consistency.  They run on every build and
  catch invariant violations that unit tests miss.
* **Fix the system, not the test.**  Don't weaken assertions.
* **Test-first, always.**  Write test → see it fail → implement →
  see it pass.
* Doc tests keep documentation in sync.
* A module's tests live in a file of their own (`#[cfg(test)] mod
  tests;`, the body in `tests.rs` or `name_tests.rs`), never inline,
  so the coverage gate measures the code and not the tests beside it.
  A test-only module that is not a test module (a harness, a
  simulation, shared strategies) is named the same way or sits under
  a `tests/` directory, and a test helper, impl block or constant goes
  in the module's tests file, which as a child module may hold impl
  blocks and see private items.  `tools/coverage.sh --inline-tests`
  blocks test code anywhere else, and `verify-build.sh` runs it.

### Quality gates

Every gate is a deterministic, measured bound.  A change may not make
any of them worse.  Each is a `tools/` script that emits JSON and
exits 2 when blocked; `tools/quality.sh` runs them all.  Scripts not
yet written are tracked under ukza-831.

| Gate | Tool | Script | Bound |
|------|------|--------|-------|
| Coverage | cargo-llvm-cov | `coverage.sh --check` | The total never drops; no file drops more than 0.5 points; a new file has at least 80% lines (90% under `protocol/`). |
| Metrics | rust-stats-generator | `metrics.sh` | No existing function's cyclomatic or cognitive complexity rises (its length may grow); a new function stays at or under 10, 15 and 60 lines; exact clones do not increase. |
| Properties | proptest | `proptests.sh` | Every wire encode/decode pair round-trips and never panics, 1024 cases minimum. |
| Models | proptest | `test.sh` | Two AX.25 stations (at modulo 8 and 128, and across versions), two NET/ROM circuits and two ends of a ROSE call are checked against each other over a faulty channel for the TLA+ models' invariants, 1024 cases; digipeating's repeat rule is checked against `digipeat.tla`'s. |
| Concurrency | loom | `loom.sh` | Every lock, atomic and shared channel touched by more than one thread or task has an exhaustive interleaving test, listed in `tools/loom.json`. |
| Proofs | Kani | `kani.sh` | Every proof harness listed in `tools/kani.json` verifies. |
| Fuzzing | cargo-fuzz | `fuzz.sh` | Every radio- and network-facing decoder runs 1e6 seeded executions without a crash, hang or OOM. |
| Specifications | TLA+ (`tlc`) | `tla.sh` | TLC runs asynchronously (`tla.sh --run`) and records each result with the hashes of the spec and config it checked.  The gate reads the record: every config in `docs/formal/` has a current result with its expected outcome, including the configs that must find a violation. |
| Simulation | seeded channel | `sim.sh` | 500 seeds pass; a failure names its seed. |
| Mutation | cargo-mutants | `mutants.sh` | The caught ratio never drops; a missed mutant is a bead or an allow-file entry with a reason. |

Baselines move only through an explicit `--rebaseline`, in a commit
of its own.  Never lower a bound, widen an allow list, or delete a
property, harness or invariant to get a gate to pass.

### Design documents

Significant design work → `docs/design/`.  The problem, options,
decision, rationale, target architecture, examples.

* Beads issues reference design docs (what vs why).
* Design docs evolve with the code — disagreement is a bug.
* Modules link to governing docs: `//! Design: [name](path)`.
* Read relevant design docs before implementing a task.

### Comments

* `//!` theory statement on non-trivial files.
* `///` on public interfaces (terse).
* Inline comments: _why_, not _what_.
* `//` style only — never `/* */`.
* Full sentences, active voice.

## Tools

**Always use `tools/` scripts, never raw cargo commands.**

| Need | Script |
|------|--------|
| Compile check | `tools/check.sh` |
| Lint | `tools/lint.sh` |
| Test | `tools/test.sh [-p crate]` |
| Full validation | `tools/verify-build.sh` |
| LinBPQ interop | `tools/interop.sh` |
| Test coverage | `tools/coverage.sh [-p crate]` |
| Coverage ratchet | `tools/coverage.sh --check`, `--rebaseline` |
| Metrics ratchet | `tools/metrics.sh [--rebaseline]` |
| TLA+ gate | `tools/tla.sh`; `tools/tla.sh --run [config.cfg ...]` |
| Codec properties | `tools/proptests.sh` |
| Loom models | `tools/loom.sh` |
| Kani proofs | `tools/kani.sh` |
| Fuzzing | `tools/fuzz.sh` (nightly; `FUZZ_RUNS` executions per target) |
| Mutation testing | `tools/mutants.sh` (the change); `--run`, `--rebaseline` (the crate) |
| Simulation | `tools/sim.sh` (`SIM_FIRST`, `SIM_SEEDS`; `SIM_TRACE=1` shows the frames) |
| Every gate at once | `tools/quality.sh` (fuzzing short, mutation of the change) |

`verify-build.sh` does not run the `#[ignore]`d tests that stand a
real LinBPQ up; it names them under `not_run`, so a clean report is
not a complete one.  `interop.sh` builds LinBPQ and runs them, and
is the only thing that does.  It blocks when nextest exits nonzero,
whose status it records under `nextest`; `tools/interop-test.sh`
specifies it without starting LinBPQ or ukza, and `verify-build.sh`
runs it.

The tests run on after a failure (`fail-fast = false` in
`.config/nextest.toml`), so a red report counts and lists every test,
and `test.sh` blocks when no test ran (a filter that matches nothing,
a config nextest rejects) or nextest exited nonzero, whose status it
records under `nextest`; `tools/test-test.sh` specifies it and
`verify-build.sh` runs it.

`coverage.sh` runs the tests under `cargo llvm-cov` and reports totals
and per-file line, function and region coverage, least covered first.
`--check` holds a whole-workspace run to `tools/coverage-baseline.json`;
`verify-build.sh` runs its tests under `cargo llvm-cov` once and
applies the same check.  `--inline-tests` names, as file:line, each
`#[cfg(test)]` module with an inline body, each in a file
cargo-llvm-cov measures, and each other `#[cfg(test)]` item in a file
it measures (`tools/coverage-inline.yml`).

`metrics.sh` and `coverage.sh --check` are the metrics and coverage
gates in the table above.  `verify-build.sh` runs both, and their
specifications `tools/metrics-test.sh` and `tools/coverage-test.sh`.

`proptests.sh` holds every codec to its properties.  A type that reads
or writes bytes goes into `tools/proptests.json` with a round-trip and
a never-panic property at `strategy::CASES`; its valid values are
built in `protocol/src/tests/strategy.rs`, beside every other codec's.

`loom.sh` runs the loom models (`loom_models` modules) against
`src/sync.rs`'s primitives built with `--cfg ukza_loom`.  State that
more than one thread or task changes takes its locks and atomics from
`crate::sync`, and a change to it runs `tools/loom.sh` before commit.
The models that run are held to `tools/loom.json`: one deleted,
renamed or failing blocks, and a new one is listed there.  It and
`sim.sh` block when `tools/test.sh` exits nonzero, and say so when it
emits no report; `tools/loom-test.sh` and `tools/sim-test.sh` specify
them and `verify-build.sh` runs them.

`kani.sh` runs the Kani proof harnesses (`#[cfg(kani)] mod proofs`
beside the code in `protocol/`): for every input within its bound,
each proves the code does not panic and does what the harness
states.  A change to sequence arithmetic, the control field, the FCS
or the address subfield runs it before commit.  The harnesses that run
are held to `tools/kani.json` as the loom models are to theirs.

`fuzz.sh` runs every target in `fuzz/` (one per protocol family, over
the public decoders of `protocol`) for a fixed number of executions
from a fixed seed, starting from a copy of `fuzz/corpus/`.  A crash
leaves its input in `fuzz/artifacts/`; it becomes a regression test
before the fix, and a new decoder gets a target.

`sim.sh` runs the deterministic simulation (`src/sim_tests.rs`,
[docs/design/simulation.md](docs/design/simulation.md)): two stations
over seeded faulty air, their links stepped on one thread at virtual
times, each seed checked for in-order, exactly-once delivery and for
nothing left running.  A failing seed is a bead with its trace.

`mutants.sh` with no arguments mutates the lines the working change
touches in `protocol/`; a mutant the tests miss is a missing test, or
an entry in `tools/mutants-allowed.json` with the reason it stands.
`--run` mutates the whole crate (hours, detached) against
`tools/mutants-baseline.json`.  An entry in either names one mutant:
its name less its line and column, and the line as it changes it
(`tools/mutants.jq`, which `tools/mutants-test.sh` specifies and
`verify-build.sh` runs), so an allow covers the mutant it argues for
and no other.

All emit compact JSON; exit 0 = clean, exit 2 = blocked.
Each diagnostic: `{level, code, message, file, line, col, src, fix}`.

For tool decision tree (ast-grep vs rg vs ed etc.):
`bd recall agent-tool-preferences`.
