# Project Instructions

Read this entire document before starting any task.  Re-read after
every context compaction — don't rely on summaries.

## Session start

1. Run `bd prime` to load beads workflow context.
2. Run `bd memories` / `bd recall <key>` for tool usage references.
3. Run `bd list --status in_progress` and `bd show --current`.

## Rules

**OBEY THE HUMAN.**  Do what you are told.  Do not defer, skip, or
"decide" not to do something unless the user approves.  Large
refactorings are expected — favor correctness over pragmatism.

Do not invent terminology.  Do not be flowery.  Be concise, accurate,
and use normal technical prose.

### Comments

* **Do not author comments unless explicitly approved by the user.**
  Moving existing comments is ok.  Mechanical edits to keep an
  existing comment true (renaming a referenced variable and the like)
  are ok.  Writing new comment text yourself is not.
* License comments at the top of a file are ok.

### Self-review

The following are mandatory:

1. **Before implementation** — state where the data/responsibility
   belongs and why.  Check against the design principles below.
   If the answer optimizes for "smallest diff" rather than "correct
   architecture," reject it and redesign.
2. **Before committing** — read the diff.  Check every changed line
   against this document.  The user should not be your quality filter.
   Be adversarial in your self-review.

### Analyze what you touch

Every change is a review opportunity.  When modifying a function,
ask: does it belong here?  Are its types honest?  Are there latent
design problems?  If so, create beads tasks — don't silently carry
forward bad design.

### Beads issue tracking

Beads (`bd`) is the single source of truth for all work items.

**Hierarchy:** epic → feature (= WIP branch) → task (= commit).
Always set `--type` and `--parent`.  Use `bd ready` for
blocker-aware ready work; `bd blocked` to verify dependencies.

**Priority:** P0 = blocker, P1 = current focus, P2 = important but
not blocking, P3 = future/exploratory.

**Workflow:**
1. `bd update <id> --claim`, then `bd show <id>` — read the actual
   issue, not your memory of it.
2. State the design in writing before touching any file.
3. Write the failing test first (`#[ignore]`), commit it.
   This applies to refactoring too — assert the new API shape.
4. Implement; un-ignore tests as you go.
5. All tests pass → `/review` → commit (message references task ID)
   → `bd close <id> -r "..."` → `bd blocked` → update memory.

Never silently redefine, renumber, or skip steps.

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

Run `tools/verify-build.sh` — it emits JSON (clippy diagnostics,
test counts, failure output).  Exit 2 = blocked.  Fix all issues
before committing.  If the change touches behavior governed by a
`docs/design/` document, update the doc in the same commit.

### Memory and persistence

- **Serena memories:** agent working state only (tool references,
  command syntax).
- **Design knowledge:** `docs/design/` — durable project artifacts.
- **Future work:** beads issues, not memory.
- Update memory after every completed step.

## Project identity

`usrv`, the packet-radio session daemon, and `noded`, the
node/BBS/mail application — two binaries over one library, extracted
from `ubpq-rs` (itself descended from `linbpq`, G8BPQ) and split per
`docs/design/session-daemon.md`.  Reference trees:
`/home/cross/projects/ubpq` (read-only archive of the source code),
`/home/cross/projects/ukza` (the protocol engine usrv will speak
gRPC to).  Reference C source:
`/home/cross/reference/linbpq`.  License: MIT.
Each source file: SPDX identifier + minimal copyright boilerplate.

## Design principles

These are the project's architectural foundations.  Interior code
receives parsed types and never re-checks them.

* **Parse, don't validate.**  A parsed type is proof of validity.
  `TryFrom`, newtypes, enums, and typestate at system boundaries.

  Smell tests — if any appear, parsing was bypassed:
  - `if x > 0` on a value that should be `NonZero*`
  - A `String` always uppercased — should be a newtype
  - `Result` where the caller always `unwrap()`s — the type is lying
  - `match` with `_ =>` "can't happen" — the enum is wrong
  - `u16` where only 1–15 are valid — bounded newtype or enum
  - Fields that must be set together — `Option<SubStruct>` or typestate

* **Functional core, imperative shell.**  Pure logic in the center,
  IO at the edges.  Sans-IO for protocol implementations.

* **CSP-style concurrency.**  State owned by a task, channels between
  tasks.  Model queues as channels, cleanup as RAII/`Drop`.

* **Handle pattern.**  Every task-owned subsystem exposes a `Handle`
  wrapping its command channel.  Callers use typed methods on the
  handle — never construct command enums or send on raw channels.

* **Data structures first.**  If the code is ugly, the data
  structures are wrong.  Redesign the data, not the code.

* **Absence over presence.**  Delete aggressively.  Every line earns
  its place.

* **Names teach the domain.**  Names from packet radio (AX.25,
  NET/ROM, FBB, digipeat), not from implementation (manager,
  handler, processor, util).

## Code standards

* Wire-format types (`WireId`) at protocol boundaries only;
  application code uses semantic types (`station::Id`).
* `Bytes`/`BytesMut` for buffers crossing task/layer boundaries;
  `Vec<u8>` for local construction.
* Every `.clone()` justified — borrow if only reading.
  `&str` over `&String`, `&[T]` over `&Vec<T>`.
* API signatures self-documenting: `port: port::Num` not `port: u8`.
* Minimize `pub`.  Default to `pub(crate)`.
* `src`/`dst` for packet fields; `local`/`remote` for logical
  endpoints.  `station::Id` instances are `.id`, not `.call`.
* Module namespaces — don't repeat hierarchy:
  `ax25::station::Id` not `Ax25StationId`.
* Cancellation safety — use `cancel-safe-futures` where appropriate.

## Testing

A test is a specification.  Write the answer down.

* **Assert exact outcomes.**  Literal expected values, not vague
  properties.  `assert_eq!(f(x), "expected")` not
  `assert!(f(x).contains(...))`.
* **Compiler enforcement over grep assertions.**  The right test for
  "field X is gone" is that callers compile without it.
* **Unit tests = worked examples; property tests = theorems.**
  `proptest` for protocol parsing, frame encoding, routing.
* **Non-determinism is a design smell.**  Inject the dependency
  (clock, RNG) so the test controls it.  Fix the code, not the test.
* **Integration tests prove interop.**  End-to-end with FBB, LinBPQ,
  Direwolf via TCP modems.

## Design documents

Significant design work → `docs/design/`.  The issue says *what*;
the doc says *why*.  Link code to docs with
`//! Design: [name](/docs/design/name.md)`.  Read relevant design
docs before implementing — they override memory and summaries.

## Comments

* `//!` theory statement on non-trivial files.
* `///` on public interfaces.  Inline: *why*, not *what*.
* `//` only — never `/* */`.  Full sentences, active voice.

## Tool preferences

JSON output for all tools that support it.  `bd recall <key>` for
detailed usage references.

* `ast-grep`: default for structural code search/rewrite
  (`--json=stream`).
* `rg`: fast regex for non-code text (`--json`).
* Serena MCP: symbol navigation, find-references, rename-symbol.
* `tools/` build scripts (all emit JSON, exit 0 = clean, 2 = blocked):
  - `check.sh`: quick compile check
  - `lint.sh`: fmt + clippy --fix + clippy; `--check` fixes nothing and
    only reports (verify-build runs it that way)
  - `test.sh`: build + test (`-p crate` to scope)
  - `verify-build.sh`: full validation.  Its `not_run` names the
    binaries whose tests it did not run, and how many — a clean
    report is not a complete one.
  - `interop.sh`: builds ukza and runs the `#[ignore]`d tests that
    stand a live one up.  Nothing else runs them.
  - `coverage.sh`: the tests under `cargo llvm-cov`; totals and
    per-file line, function and region coverage, least covered first.
    It blocks only when a test fails, never on the numbers.  The
    quality sweeps read it: [quality-sweeps](/docs/sessiond/design/quality-sweeps.md).
  - `tla.sh`: the TLA+ gate.  It reads `docs/formal/results.json`
    against `docs/formal/manifest.json` and the specs on disk, and
    blocks on a missing, stale or unexpected result; `tla.sh --run
    [config.cfg ...]` runs TLC (TLA_WORKERS threads, default 8) and
    records each result.  Run it detached; some take hours.
