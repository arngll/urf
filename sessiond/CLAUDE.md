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

### Self-review

Two gates, both mandatory:

1. **Before implementation** — state where the data/responsibility
   belongs and why.  Check against the design principles below.
   If the answer optimizes for "smallest diff" rather than "correct
   architecture," reject it and redesign.
2. **Before committing** — read the diff.  Check every changed line
   against this document.  The user should not be your quality filter.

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

`usrv`, the standalone session server extracted from `ubpq-rs`
(itself descended from `linbpq`, G8BPQ).  Reference trees:
`/home/cross/projects/ubpq` (read-only archive of the source code),
`/home/cross/projects/ukza` (the protocol engine usrv will speak
gRPC to).  Reference C source:
`/home/cross/reference/linbpq`.  License: GPL v3.0 (no AGPL).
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
  - `lint.sh`: fmt + clippy --fix + clippy
  - `test.sh`: build + test (`-p crate` to scope)
  - `verify-build.sh`: full validation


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
