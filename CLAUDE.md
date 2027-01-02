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

## Rules

IMPORTANT: **OBEY THE HUMAN.**  Do what you are told.
IMPORTANT: **DO NOT DEFER, SKIP, OR "DECIDE" NOT TO DO SOMETHING**
unless approved by the user.

* Prioritize user requests over other activities.
* Large refactorings are expected.  Favor correctness over pragmatism.
* Cross-reference plans with this file and beads issues before
  implementing.  Read the step definition, not a summary of it.
* Do not invent terminology.  Do not be flowery.  Be concise,
  accurate, and use normal technical prose.

### Comments

* **Do not author comments.**  Moving existing comments is ok.
  Mechanical edits to keep an existing comment true (renaming a
  referenced variable and the like) are ok.  Writing new comment text
  yourself is not.  This holds in every crate, whatever a design doc
  or an issue asks.
* License comments at the top of a file are ok.
* `// SAFETY:` comments are exempt.  Write one on each `unsafe` block,
  saying why the block is sound.
* Leave the comments that are there alone.

### Self-review

1. **Before implementation** — state where the data/responsibility
   belongs and why.  Check against the design principles below.  If
   the answer optimizes for "smallest diff" rather than "correct
   architecture," reject it and redesign.
2. **Before committing** — read the diff.  Check every changed line
   against this document.  The user should not be your quality filter.
   Be adversarial in your self-review.

Abstraction has a cost — three clear lines beat a premature
abstraction.  But a newtype that adds semantic clarity is justified
even if used once.

### Plan execution

* Execute steps in order.  Each has a measurable completion criterion —
  a concrete end state, not a process description.
* Do not advance to step N+1 until step N's criterion is met.
* Subtask plans incorporate into any larger plan already in progress.

### Analyze what you touch

Every change is a review opportunity.  When modifying a function, ask:
does it belong here?  Are its types honest?  Is it doing work that
belongs in another layer?  If analysis reveals problems beyond the
current scope, create beads tasks — don't silently carry forward bad
design.

### Beads issue tracking

Beads (`bd`) is the single source of truth for all work items.  Every
plan step needs a beads issue.

**Hierarchy:** epic → feature → task (= commit).  Always set `--type`
and `--parent`.  `bd ready` for blocker-aware ready work; `bd blocked`
to verify dependencies; `bd dep add <blocked-id> <blocker-id>`.

**Priority:** P0 = blocker, P1 = current focus, P2 = important but not
blocking, P3 = future/exploratory.

**Workflow:**
1. `bd update <id> --claim`, then `bd show <id>` — read the actual
   issue, not your memory of it.
2. State the design in writing before touching any file.
3. Write the failing test first and commit it.  This applies to
   refactoring too — assert the new API shape.
4. Implement.
5. The fast tests of the crates you touched pass → commit (message
   references the task ID) → `bd close <id> -r "..."` → `bd blocked`.

If a step must be deferred or reinterpreted, get user approval.  Never
silently redefine, renumber, or skip steps.

### Jujutsu workflow

The workspace uses Jujutsu (`jj`), colocated with git.

* `main` has clean, atomic, **one-per-unit-of-work** commits.  Each
  commit is a meaningful piece of work — not a squashed megacommit.
* The working copy `@` is always your WIP.  New files are tracked
  automatically.
* Parallel work goes in a jj workspace (`jj workspace add`), never a
  git worktree.

**Committing workflow:**
1. Work in `@`.
2. `jj describe -m "message"`.
3. `jj bookmark set main -r @`.
4. `jj new` to start the next piece of work.
5. **Do NOT `jj squash` into a prior commit** unless you are folding
   genuinely intermediate jj changes (tiny fixups) into the current
   logical unit.

**Editor:** when jj must invoke an editor, use
`VISUAL=ed EDITOR=ed jj <cmd>` and pipe commands to stdin.  Prefer
`-m` to avoid the editor entirely.  Never set `jj config ui.editor`.

### Before every commit

* Run the fast tests of the crates you touched, `cargo clippy` on them
  with `--tests`, and `cargo fmt`.  Fix every finding.
* If the change alters behavior a design document governs, update the
  document in the same commit.
* If the change touches protocol logic a TLA+ model describes, review
  the model.  Disagreement between model and code is a bug.

### Slow checks run once a day

Mutation testing, TLA+, coverage, fuzzing, Kani, loom, deep property
tests and the tests of `interop` never block a commit, a merge or the
next step.  `tools/daily.sh` runs them together once a day, when the
machine is otherwise idle; act on its report.  Never wait on one.

### Memory

* **Beads memories** are for agent working state — workspace
  structure, command references, context for compaction recovery.
* **Design knowledge** belongs in `docs/<project>/design/`.
* **Future work** belongs in beads issues, not memory.

## The workspace

One Cargo workspace.  `docs/design/layering.md` says what each layer
is and may depend on.

| Crate | What it is |
|---|---|
| `urf` (+ `protocol`, `term`) | The core library every program shares, organized by modules: station types, each protocol's types and codec, circuits, the client of the packet interface, the attachment to packetd; `urf-term` is the terminal line discipline |
| `config` | The station's configuration: its types, its KDL parser and schema, and what it gives packetd; the package is `urf-config` |
| `mail` | Mail's types: a message and its header, its character set, e-mail addresses, hierarchical addresses, a delivery and its attachments; the package is `urf-mail` |
| `store` | What the services that keep a SQLite database share: the actor that owns the connection, the check of a schema's version, and the error a store returns; the package is `urf-store` |
| `api/*` | The gRPC interfaces: `packet` (the session interface), `station`, `user`, `messages`, `chat`, `modem`, `weather`, `aprs` |
| `packetd` (+ `protocol`) | The packet protocol stack: AX.25, NET/ROM, ROSE, FlexNet, ARNGLL, the packet switch and digipeating; and the programs `ipmodemd`, `ether` and `packetctl` |
| `call` | The terminal program that places one call through packetd for a person, on a split screen, and sends and receives files with YAPP; the package is `urf-call` |
| `timberwolf` (+ `modem`, `l2`, `audio`, `gpu`, `testutil`) | The modem |
| `stationd` (+ `session`) | The station daemon: calls over the air, talk, the heard list, the Internet listeners and the forwarding partners' timers.  It links `internet-utils` and `isp` below, and starts the programs `telnet`, `ssh`, `imap`, `nntp`, `pop3`, `smtp`, `ftp`, `relay`, `finger` and `term`; `stationd-session` is the library that runs the program of a session, which `telnet`, `ssh`, `webd`, `term` and `ubbnode` use too |
| `internet-utils` | What the Internet's servers share: serving, TLS, what stationd gives a program it starts for a connection, RFC 822 messages, the message store as files |
| `telnet`, `ssh` | The program that serves one connection of each protocol, which stationd starts: it logs the caller in and runs the service's program.  The packages are `urf-telnet` and `urf-ssh` |
| `sftp` | The program that serves one SFTP channel, which `ssh` starts; the package is `urf-sftp` |
| `imap`, `nntp`, `pop3`, `smtp`, `ftp`, `relay` | The program that serves one connection of each protocol, which stationd starts; `relay` is the FBB relay port.  The packages are `urf-imap`, `urf-nntp` and so on |
| `isp` | The gateway to an Internet mail provider, which runs in stationd; the package is `urf-isp` |
| `chatd` (+ `client`) | The service that has the chat and CONVERS conferences, their links, and the hub that publishes them |
| `userd` (+ `client`) | The service that keeps the station's users, their profiles and the White Pages, and knows who is connected |
| `finger` | The program that serves one finger connection, which stationd starts; the package is `urf-finger` |
| `term` | The program that answers one call over the air for a program that knows nothing of packetd, which stationd starts; the package is `urf-rf-term` |
| `forward` | The FBB, DIDADIT and ABTP forwarding protocols, without I/O, shared by the programs that call a partner and those that answer one; the package is `urf-forward` |
| `rfmsgsfwd` | The program that calls one forwarding partner over the air and exchanges messages with it, which messagesd starts |
| `messagesd` (+ `client`) | The service that keeps the station's messages, filters and routes them, and has the forwarding queue and its history |
| `webd` | The web server: the status and administration pages, webmail and the terminal over a WebSocket.  A service to which stationd passes each HTTP connection |
| `ubbnode` | The node and BBS application, one process per session |
| `aprsd` (+ `client`) | APRS; `aprsd/client` is the library by which other programs ask it, with the types of an APRS packet |
| `kissemud` | The TNC emulator |
| `ipgated` | IP over AX.25, NET/ROM, ROSE and ARNGLL on a TUN or TAP device |
| `lsockemud` | Linux's AX.25, NET/ROM and ROSE sockets without the kernel, served through packetd |
| `librax25` (+ `wire`) | The C library that gives unmodified programs those sockets by asking lsockemud |
| `testkit` | What the tests of every program share: the helpers of the live tests and, with its feature `services`, messagesd and userd run inside a test and the mail simulation |
| `interop` | Every test that starts another program: a test binary for each peer (`linbpq`, `jnos2`, `direwolf`, `opentnc`, `rax25`, `linux`, `libax25`, `fpac`, `fluxnet`, and `ours` for our own programs) and a module in it for each program of ours |

Designs live in `docs/<project>/design/`, TLA+ models in
`docs/<project>/formal/`.  Reference C sources: LinBPQ at
`/home/cross/reference/linbpq`, JNOS2 at `/home/cross/reference/jnos2`,
FPAC at `/home/cross/reference/fpac`.  The ROSE specification is at
`/home/cross/reference/rose-spec`.
Each source file: SPDX identifier + minimal copyright boilerplate.

Callsigns and NET/ROM aliases always fold to uppercase ASCII.

## Design principles

Interior code receives parsed types and never re-checks them.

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

* **Use the ecosystem.**  Prefer crates and std over hand-rolling.

* **Errors, not panics.**  Core logic returns `Result`.  Only panic
  for truly unrecoverable corruption.

* **Keep it small.**  Short functions, dependency injection, named
  constants, `const` where possible.

## Code standards

* Wire-format types at protocol boundaries only; application code uses
  semantic types (`station::Id`).
* `Bytes`/`BytesMut` for buffers crossing task/layer boundaries;
  `Vec<u8>` for local construction.
* Every `.clone()` justified — borrow if only reading.
  `&str` over `&String`, `&[T]` over `&Vec<T>`.
* Iterator chains over counted loops when clearer.
* Right combinator for error handling — no `unwrap` where `?` works.
* Repeated patterns (>2) → extract and name the abstraction.
* Self-documenting signatures: `port: port::Num` not `port: u8`.  If
  you need to read the body to know how to call it, the signature is
  wrong.
* Minimize `pub`.  Default to `pub(crate)`.
* `src`/`dst` for packet fields; `local`/`remote` for logical
  endpoints.  `station::Id` instances are `.id`, not `.call`.
* The module tree is the architecture diagram.  Modules are
  namespaces — don't repeat hierarchy: `ax25::station::Id` not
  `Ax25StationId`.  Import namespace prefixes to make provenance clear.
* Names come from packet radio (AX.25, NET/ROM, FBB, digipeat), not
  from implementation (manager, handler, processor, util).
* Cancellation safety — use `cancel-safe-futures` where appropriate.

## Testing

A test is a specification.  Write the answer down.

* **Test-first, always.**  Write test → see it fail → implement → see
  it pass.
* **Assert exact outcomes** — literal expected values, not vague
  properties.  `assert_eq!(f(x), "expected")` not
  `assert!(f(x).contains(...))`.
* **Never re-derive expected values using code under test.**
* **Assert the output when output is the product** — display strings,
  wire bytes, file formats.
* **A test that can't fail is not a test.**
* **Prefer compiler enforcement** over source-text assertions.
* **Unit tests = worked examples; property tests = theorems.**  Use
  both.  `proptest` for protocol parsing, frame encoding, routing, at
  1024 cases or more.
* **Non-determinism is a design smell.**  Inject the dependency
  (clock, RNG) so the test controls it.  Fix the code, not the test.
* **Fix the system, not the test.**  Don't weaken assertions.
* **Integration tests prove interop**: end to end with LinBPQ, JNOS2,
  FBB and Direwolf.
* Small test modules may stay inline; split a module's tests into a
  file of their own (`tests.rs` or `name_tests.rs`) when the file is
  long (1k+ lines) and test code is about half of it or more.
  `packetd` and `proto` keep every test out of line.

## Quality checks

Each check is a `tools/` script that emits JSON and exits 0 when
clean, 2 when blocked, 1 when the tool failed.  A change may not make
any of them worse.  Baselines move only through an explicit
`--rebaseline`, in a commit of its own.  Never lower a bound, widen an
allow list, or delete a property, harness or invariant to get a check
to pass.

| Check | Tool | Script | Bound |
|---|---|---|---|
| Tests | nextest | `test.sh [-p crate]` | Every test passes; a run with no tests blocks. |
| Lint | clippy, rustfmt, cargo-machete | `lint.sh` | No finding. |
| Coverage | cargo-llvm-cov | `coverage.sh --check` | The total never drops; no file drops more than 0.5 points; a new file has at least 80% lines (90% under `packetd/protocol/`).  Inline test modules count as measured. |
| Metrics | rust-stats-generator | `metrics.sh` | No existing function's cyclomatic or cognitive complexity rises; a new function stays at or under 10, 15 and 60 lines; exact clones do not increase. |
| Properties | proptest | `proptests.sh` | Every encode/decode pair in `tools/proptests.json` round-trips and never panics, 1024 cases minimum. |
| Concurrency | loom | `loom.sh` | Every model in `tools/loom.json` passes. |
| Proofs | Kani | `kani.sh` | Every harness in `tools/kani.json` verifies. |
| Fuzzing | cargo-fuzz | `fuzz.sh` | Every target in `tools/fuzz.json` runs its seeded executions without a crash, hang or OOM. |
| Specifications | TLA+ (`tlc`) | `tla.sh`; `tla.sh --run [config]` | Every configuration in `docs/*/formal/` has a current result with the outcome its manifest expects. |
| Simulation | seeded channel | `sim.sh` | Every seed passes; a failure names its seed. |
| Mutation | cargo-mutants | `mutants.sh` (the change); `--run`, `--rebaseline` | The caught ratio never drops; a missed mutant is a bead or an allow-file entry with a reason. |
| Interop | LinBPQ, JNOS2, Direwolf, OpenTNC, rax25, Linux, libax25, FPAC, FluxNet, our own programs | `interop.sh [peer]` | Every test of `interop` passes.  Nothing else runs them. |
| Decode count | WA8LMF TNC test CD, KK4HEJ tracks | `decode.sh` | No track decodes fewer frames. |
| Channel | seeded AWGN, offset, drift | `channel.sh` | Over noise seeds 1 to 20, no case's decode total falls more than 3 sigma below its baseline; no wrong frame passes FCS unless `tools/channel-allowed.json` names it. |
| IL2P differential | KK4HEJ il2p-test | `il2p.sh` | Every seeded packet encodes byte-identically and each coder decodes the other's output. |
| RS differential | KK4HEJ rs-test | `rs.sh` | Both decoders fail or correct each seeded block to the same codeword. |
| GPU | wgpu | `gpu.sh` | Every shader agrees with its CPU implementation. |
| Real time | criterion | `bench.sh` | No receiver's real-time margin regresses more than 10% on this machine's baseline. |

`tools/daily.sh` runs them all and writes each report under
`target/daily/<date>/`.

## Design documents

Significant design work → `docs/<project>/design/`.  The problem,
options, decision, rationale, target architecture, examples.  The
issue says *what*; the doc says *why*.  Design docs evolve with the
code — disagreement is a bug.  Read the relevant design docs before
implementing; they override memory and summaries.

## Tool preferences

JSON output for all tools that support it.  `bd recall
agent-tool-preferences` for the decision tree.

* `ast-grep`: structural code search/rewrite (`--json=stream`).
* `rg`: fast regex for non-code text (`--json`).
* Serena MCP: symbol navigation, find-references, rename-symbol.
