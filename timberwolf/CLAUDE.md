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
* **Fix the system, not the test.**  Don't weaken assertions.
* **Test-first, always.**  Write test → see it fail → implement →
  see it pass.
* Doc tests keep documentation in sync.

### Quality gates

Every gate is a deterministic, measured bound.  A change may not make
any of them worse.  Each is a `tools/` script that emits JSON and
exits 2 when blocked; `tools/quality.sh` runs them all.  Scripts not
yet written are tracked under timberwolf-z1r.

| Gate | Tool | Script | Bound |
|------|------|--------|-------|
| Decode count | WA8LMF TNC test CD, KK4HEJ measured-SNR tracks | `decode.sh` | No track decodes fewer frames; FCS-valid frames that pass the AX.25 parser count, including frames absent from the reference. |
| Channel | seeded AWGN, offset, drift | `channel.sh` | Over noise seeds 1 to 20, no case's decode total falls more than 3 sigma below its baseline, nor the sum over the cases whose count varies with the seed; no wrong frame passes FCS. |
| IL2P differential | KK4HEJ il2p-test | `il2p.sh` | Every seeded packet encodes byte-identically (disputed PIDs and callsigns as il2p-test's Type 0), each coder decodes the other's output, and at every BER step timberwolf decodes every trial il2p-test decodes. |
| RS differential | KK4HEJ rs-test | `rs.sh` | At every error count up to the parity count, rs-test's decoder and timberwolf's both fail or correct each seeded IL2P and FX.25 block (at most 16 parity symbols) to the same codeword. |
| Coverage | cargo-llvm-cov | `coverage.sh --check` | The total never drops; no file drops more than 0.5 points; a new file has at least 80% lines. |
| Metrics | rust-stats-generator | `metrics.sh` | No existing function's cyclomatic or cognitive complexity rises (its length may grow); a new function stays at or under 10, 15 and 60 lines; exact clones do not increase. |
| Properties | proptest | `proptests.sh` | Every framing and FEC encode/decode pair round-trips and never panics, 1024 cases minimum; DSP blocks match their references within a stated tolerance. |
| GPU | wgpu | `gpu.sh` | Every shader agrees with its CPU implementation; no adapter reports skipped, not passed. |
| Concurrency | loom | `loom.sh` | Every lock, atomic and shared channel between the audio, DSP and TX threads has an exhaustive interleaving test. |
| Proofs | Kani | `kani.sh` | Every proof harness verifies. |
| Fuzzing | cargo-fuzz | `fuzz.sh` | Every decoder target runs the seeded executions `tools/fuzz.json` gives it (1e6; fewer for the targets too slow to reach it in an hour) within its time budget, without a crash, hang or OOM. |
| Specifications | TLA+ (`tlc`) | `tla.sh` | TLC runs asynchronously (`tla.sh --run`) and records each result with the hashes of the spec and config it checked.  The gate reads the record: every spec has a current result with its expected outcome. |
| Mutation | cargo-mutants | `mutants.sh` | The caught ratio never drops; a missed mutant is a bead or an allow-file entry with a reason. |
| Real time | criterion | `bench.sh` | No demodulator's real-time margin regresses more than 10% on the reference machine. |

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
`bd recall cargo-structured-output` for format details.

| Need | Script |
|------|--------|
| Compile check | `tools/check.sh` |
| Lint | `tools/lint.sh` |
| Test | `tools/test.sh [-p crate]` |
| Full validation | `tools/verify-build.sh` |
| Test coverage | `tools/coverage.sh [-p crate]` |
| TLA+ specifications | `tools/tla.sh [--run [config.cfg ...]]` |
| Fuzzing | `tools/fuzz.sh` (nightly, hours; `FUZZ_RUNS=N` for a short run) |

`coverage.sh` runs the tests under `cargo llvm-cov` and reports totals
and per-file line, function and region coverage, least covered first;
Use `--check` for the workspace CPU ratchet and `--rebaseline` for an
explicit baseline update. GPU measurements remain separately visible.
See [coverage gate](docs/design/coverage-gate.md) for scope and bounds.

All emit compact JSON; exit 0 = clean, exit 2 = blocked.
Each diagnostic: `{level, code, message, file, line, col, src, fix}`.

For tool decision tree (ast-grep vs rg vs ed etc.):
`bd recall agent-tool-preferences`.


<!-- BEGIN BEADS INTEGRATION v:1 profile:minimal hash:1105d646 -->
## Beads Issue Tracker

This project uses **bd (beads)** for issue tracking. Run `bd prime` to see full workflow context and commands.

### Quick Reference

```bash
bd ready              # Find available work
bd show <id>          # View issue details
bd update <id> --claim  # Claim work
bd close <id>         # Complete work
```

### Rules

- Use `bd` for ALL task tracking — do NOT use TodoWrite, TaskCreate, or markdown TODO lists
- Run `bd prime` for detailed command reference and session close protocol
- Use `bd remember` for persistent knowledge — do NOT use MEMORY.md files

**Architecture in one line:** issues live in a local Dolt DB; sync uses `refs/dolt/data` on your git remote; `.beads/issues.jsonl` is a passive export. See https://github.com/gastownhall/beads/blob/main/docs/core-concepts/sync-concepts.md for details and anti-patterns.

## Agent Context Profiles

The managed Beads block is task-tracking guidance, not permission to override repository, user, or orchestrator instructions.

- **Conservative (default)**: Use `bd` for task tracking. Do not run git commits, git pushes, or Dolt remote sync unless explicitly asked. At handoff, report changed files, validation, and suggested next commands.
- **Minimal**: Keep tool instruction files as pointers to `bd prime`; use the same conservative git policy unless active instructions say otherwise.
- **Team-maintainer**: Only when the repository explicitly opts in, agents may close beads, run quality gates, commit, and push as part of session close. A current "do not commit" or "do not push" instruction still wins.

## Session Completion

This protocol applies when ending a Beads implementation workflow. It is subordinate to explicit user, repository, and orchestrator instructions.

1. **File issues for remaining work** - Create beads for anything that needs follow-up
2. **Run quality gates** (if code changed) - Tests, linters, builds
3. **Update issue status** - Close finished work, update in-progress items
4. **Handle git/sync by active profile**:
   ```bash
   # Conservative/minimal/default: report status and proposed commands; wait for approval.
   git status

   # Team-maintainer opt-in only, unless current instructions forbid it:
   git pull --rebase
   git push
   git status
   ```
5. **Hand off** - Summarize changes, validation, issue status, and any blocked sync/commit/push step

**Critical rules:**
- Explicit user or orchestrator instructions override this Beads block.
- Do not commit or push without clear authority from the active profile or the current user request.
- If a required sync or push is blocked, stop and report the exact command and error.
<!-- END BEADS INTEGRATION -->
