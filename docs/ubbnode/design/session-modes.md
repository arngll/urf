# Session Mode Architecture

## Core Concept

A session is a lifecycle container; its **mode** determines behavior.
Transitions between modes happen based on protocol negotiation or
user commands.

## Problem

The current `Session` is a monolith.  Its `run()` method is a
read-parse-dispatch loop for node commands; mode-switching commands
(BBS, Chat, Connect) call into sub-methods (`bbs_mode`,
`chat_mode`, `connected_mode`) that run their own inner loops before
returning to the node command loop.  This has several consequences:

1. **Node mode is privileged.**  Every session starts in Node mode
   and always returns to it.  There is no way to start a session
   directly in BBS mode (e.g., a dedicated BBS telnet port) or to
   transition from BBS to Chat without going through Node.

2. **`Session` is a god-object.**  It holds the `Node` controller,
   which itself holds 12+ dependencies.  Every mode has access to
   everything, regardless of what it actually needs.

3. **Command dispatch is centralized.**  A single `dispatch_command`
   match with ~60 arms handles all node commands.  BBS has its own
   `TextUi` parser/dispatcher, creating an asymmetry: BBS is cleanly
   separated, but Node is not.

4. **Mode transitions are implicit.**  A mode "exits" by returning a
   reason string; the caller decides what to do next based on string
   matching (`"QUIT"` means disconnect).

## Design

### Session as lifecycle wrapper

A `Session` is a thin lifecycle container.  It owns:

- **IO** — the transport adapter (`Tty`).
- **State** — per-session metadata (callsign, sysop flag, idle
  timeout, listen mask, paclen, session key).
- **Mode cache** — a map of cached `Box<dyn Mode>` objects,
  indexed by mode kind.  Resumable modes (Node, BBS, Chat)
  persist here across transitions; ephemeral modes (Gateway,
  FBB, External) are created fresh each time.
- **ModeMaker** — a pure factory for constructing modes.

The session loop:

```rust
let mut next = initial;
loop {
    let current = cache.get_or_create(&next, &maker);
    let Some(leave) = current.run(&mut io, &mut state).await else { return };
    current.suspend(&mut io);
    next = match leave {
        Leave::To(to) => { trail.went(&next, &to); to }
        Leave::Back => match trail.back() { Some(back) => back, None => return },
    };
}
```

### Mode trait

```rust
/// Which mode to transition to.
enum Next {
    Node,
    Bbs,
    Chat,
    Gateway(station::Id),
    FbbRelay,
}

/// A session operating mode.
///
/// Each mode owns its command loop, parsing, dispatch, and any
/// persistent state.  Resumable modes are cached by the session
/// and resumed on re-entry.
trait Mode: Send {
    /// Run this mode until it decides to transition.
    ///
    /// Returns `Some(Leave::To(next))` to switch, `Some(Leave::Back)` to go back, or `None` to disconnect.
    async fn run(
        &mut self,
        tty: &mut Tty,
        state: &mut State,
    ) -> Option<Leave>;

    /// Called by the session after `run` returns `Some`.
    /// Push unconsumed bytes back via `io.unread`, release
    /// resources, etc.
    ///
    /// No default — every mode must implement this explicitly,
    /// even if the body is empty.  This prevents a new mode
    /// from silently inheriting a no-op when it should have
    /// handled cleanup.
    fn suspend(&mut self, tty: &mut Tty);
}
```

A mode runs until it decides to leave.  It returns
`Some(Leave::To(Next::*))` to go to a mode the caller asked for,
`Some(Leave::Back)` to leave for wherever the caller came from, or
`None` to end the session.  After `run` returns `Some`, the session
calls `suspend`
bytes back into IO via `unread`, releases resources, etc.

`suspend` has no default implementation.  Every mode must implement
it explicitly, even if the body is empty (`fn suspend(&mut self,
_tty: &mut Tty) {}`).  This forces each mode author to consider
cleanup requirements rather than silently inheriting a no-op.

### Leaving a mode goes back where the caller came from

The session keeps a trail of the resumable modes the caller came
through.  `Leave::To` from a resumable mode pushes that mode onto
the trail, unless the mode asked for is already on it, in which case
the trail is cut back to below it: going to a mode you came through
is going back to it.  Ephemeral modes (a call, a spawned program)
are never pushed, because there is nothing to resume.

`Leave::Back` pops the trail.  A chat user typing `/B`, a CONVERS
caller the conference lets go, a call the far end hangs up and an
idle timeout in any of them all go back.  When the trail is empty
the caller began the session in this mode -- they dialed the chat
or CONVERS address, or a gateway service, directly -- and going
back ends the session, as LinBPQ disconnects a caller who leaves
an application they connected to by its own callsign.

### Mode cache: the mode IS the state

Session holds a cache of mode objects.  Resumable modes (Node,
BBS, Chat) are created on first entry and cached — re-entering
a mode resumes the existing object with all its state intact.
Ephemeral modes (Gateway, FBB, External) are created fresh each
time and not cached.

```rust
// BBS → Node → BBS:
// BbsMode sits in the cache while NodeMode runs.
// On re-entry, BbsMode resumes with its TextUi, Bbs
// controller, last_listed, last_read all intact.

// FBB → BBS:
// FbbRelay returns Next::Bbs.  Session looks up the
// cached BbsMode — all state preserved.  No reconstruction.
```

This eliminates separate cross-mode state objects (no `ModeState`,
no `anymap`, no manual entry/exit synchronization).  The mode
*is* the state.

### Modes

| Mode | Entry | Dependencies | Cached? |
|------|-------|-------------|---------|
| Node | Default for interactive sessions | `NodeController` (station queries + actions) | Yes |
| BBS | `B` command from Node, or direct entry | `TextUi` (owns `Bbs` controller) | Yes |
| Chat | `C CHAT` from Node | chat handle | Yes |
| FbbMailRelay | SID received in BBS, or direct relay entry | message store, forward handle | No |
| Gateway | `C <call>` from Node | L4 mux connect | No |
| External | Pipe to subprocess | subprocess handle | No |
| TTYLink | Sysop page | page channel | No |
| ABTP | ABTP mail relay protocol | (future) | No |

Modes do not construct other modes.  They return `Next::*` and
the session handles construction via `ModeMaker`.

### ModeMaker: sourcing mode construction

A **`ModeMaker`** struct holds all the cloneable views and handles
needed to construct any mode.  Its fields are **private**; the only
public interface is factory methods that return `Box<dyn Mode>`.

`ModeMaker` is `Clone` — all its fields are cheap to clone (handles
are `Arc`-wrapped internally, views are clone-cheap, config is
`&'static`).  It contains no mutable state; it is a pure factory.
Each session gets a clone.

```rust
/// Constructs session modes from shared station state.
///
/// Fields are private.  Contains no mutable state; purely a
/// factory.  Modes never hold or see the ModeMaker.
#[derive(Clone)]
struct ModeMaker {
    // private: views, handles, config, store handles, etc.
}

impl ModeMaker {
    fn node(&self) -> Box<dyn Mode> { ... }
    fn bbs(&self) -> Option<Box<dyn Mode>> { ... }
    fn chat(&self) -> Option<Box<dyn Mode>> { ... }
    fn gateway(&self, dst: station::Id) -> Box<dyn Mode> { ... }
    fn fbb_relay(&self) -> Box<dyn Mode> { ... }
}
```

Modes never hold or see `ModeMaker`.  They just return `Next::*`.
Session owns the `ModeMaker` and calls it when a mode needs to
be created.

### Infallible mode transitions

Mode transitions are **infallible**.  `get_or_create` always
returns a `Box<dyn Mode>`, even when construction would fail
(e.g., BBS is not configured, Chat is disabled).  When a
`ModeMaker` factory method returns `None`, `get_or_create`
produces an **error stub** — a trivial mode whose `run` method
writes an error message to `io` (e.g., "BBS is not available")
and goes back (`Leave::Back`).  A stub produced for
a resumable kind is cached like any resumable mode, so the
failed factory is not retried; an ephemeral stub lives only in
the ephemeral slot and is overwritten by the next ephemeral
creation.

Going back is the right fallback wherever the request came from:
a user at the node who asks for an unconfigured BBS returns to
the node, and a session that began in a mode that cannot be built
has nowhere to go back to and ends.  `get_or_create` needs no
fallback argument.  A mode that must hang up whatever the trail
holds (a refused ABTP or DIDADIT caller) is built as `HangUp`,
whose `run` returns `None`.

This keeps the session loop simple -- no `Result`, no error
propagation, no fallback matrix.  The stub is a real `Mode`
that participates normally in the session loop; it just happens
to do nothing useful.

### Command parsing per mode

Each mode owns its command parsing.  There is no centralized
`command::parse` shared across modes.  Each mode that handles
text input has a `TextUi` (or equivalent) that wraps its
controller:

- **Node mode** has its own `TextUi` layer (analogous to
  `bbs::TextUi`) that wraps a controller and a parser.  The
  existing winnow parser in `command/parse.rs` becomes the
  *node* command parser specifically.
- **BBS mode** has `bbs::TextUi`, which wraps the `Bbs`
  controller and does its own parsing internally.
- **Chat mode** has its own `TextUi` — chat is a pub-sub
  consumer (publish = send, subscribe = listen), with a thin
  command parser for `/quit`, `/msg`, etc.  Uses a line-oriented
  reader (`Framed<_, LinesCodec>` or equivalent).  The
  controller/view split supports both text and web UIs.
- **Gateway mode** has no command parsing — it's a raw byte relay.

### Session State

`State` remains on the session, not on modes.  It holds
per-session metadata that persists across mode transitions:

```rust
struct State {
    id: station::Id,        // who is this user
    sysop: bool,            // elevated privileges
    session_key: Option<SessionKey>,
    listen_mask: u64,
    paclen: u16,
    idle_timeout: Duration,
    last_activity: Instant,
    node_id: station::Id,   // the station's own ID
}
```

Modes receive `&mut State` and can read/modify these fields (e.g.,
BBS checks `sysop`, Node updates `listen_mask`).

### Initial mode selection

Different entry points create sessions with different initial
modes:

```rust
let maker = ModeMaker::new(/* views, handles, config */);

// Interactive telnet/SSH: start in Node mode
let session = Session::new(io, state, maker, Next::Node);

// Dedicated BBS port: start in BBS mode
let session = Session::new(io, state, maker, Next::Bbs);

// Relay port: start in FbbMailRelay mode
let session = Session::new(io, state, maker, Next::FbbRelay);
```

The `SessionPolicy` and transport servers (telnet, SSH) choose the
initial mode based on port configuration.

### Relationship to existing BBS MVC

The BBS is the *reference* for this pattern.  `Bbs` (controller) is
IO-unaware, receives only its 4 dependencies, and returns structured
data.  `TextUi` wraps `Bbs`, owns parsing, and produces `Response`
values.  `LineMode<TextUi>` implements `Mode` and handles IO via the
session's `Tty`.

### Line modes

The node and the BBS are the two line-oriented modes, and one driver
runs both: `session::mode::line::LineMode<U: LineUi>`.  The driver
owns what the two had each written: the prompt, the read with the
idle timeout (`Timeout`, then the session ends), the goodbye on
`Response::Disconnect` (`73 de unode`), sending each `Response`, and
the loop that collects lines after a command asked for them.  The UI
says what is its own through `LineUi`: its greeting on first entry,
its prompt, `process_line`, what it wants collected after a line
(`to_collect`, `begin`, `collected`: the node collects one line of
SRP proof after PASSWORD, the BBS a subject and body after SEND), and
an `aside`, what it does while waiting for a line: the node prints
frames heard on the ports LISTEN named, the BBS hangs up when a
forwarding partner never answers its SID.  Macro definitions are the
command stack's: `def` opens one and every line until `end` goes to
it, so neither UI collects them and no prompt is shown meanwhile.

Node mode should follow the same layering:
- A controller with query/action methods on station state (no IO).
- A mode struct that implements `Mode`, owns the controller, owns
  parsing via the winnow-based command parser, and manages IO.

### Composable state objects

The `ModeMaker`'s internal fields should come from independently
constructed state objects:

```
Sessions::new() → SessionsView (readers)
                → Sessions (owner, given to circuit_mux)

RoutingTables::new() → RoutingView (readers)
                     → RoutingTables (owner, given to netrom)
```

Each data object is created independently.  The owner (the task that
writes to it) gets the writable handle.  Readers get views.  The
`ModeMaker` collects views from all these independent objects.
There is no coupling between unrelated state.

## Mode entry paths

- **Interactive** (telnet, SSH, radio): Node → BBS → (SID received)
  → FbbMailRelay
- **Relay port** (raw TCP): auth → Gateway (if password$port$call)
  or FbbMailRelay directly
- **Outgoing forwarding**: timer-triggered, uses existing
  ForwardSession

## BBS/Forwarding protocol flow

- BBS **sends its SID first** as part of welcome (before reading
  client input).
- If client responds with a SID (`[...$]`), session transitions
  BBS → FbbMailRelay.
- If client sends a text command, stays in BBS mode.
- This matches BPQ32's `ProcessLine` in BBSUtilities.c.
- FbbMailRelay is a top-level mode, not a sub-protocol of BBS.
  It can be entered from BBS (SID detection), from a relay port
  (direct entry), or from a dedicated SSID connect.  When entered
  from BBS, the BBS mode object stays in the cache — all state
  intact when the session returns to BBS.

## Relay port (from BPQ32 TelnetV6.c analysis)

- `DataSocket_ReadRelay`: raw TCP (no telnet IAC), callsign+password
  auth.
- After auth, transparent byte pipe (LoginState=2, "Data. FBB is
  binary").
- Normal mode: enters FbbMailRelay directly (no BBS mode).
- Gateway mode: password contains `$` → parse `password$port$call`
  → outbound L4 connect.
- The relay never interprets commands; it's a transport, not a mode.

## Cooked and raw mode

Interactive modes (Node, BBS, Chat) share common terminal
behavior: character echo, backspace/delete handling, `^W` (word
kill), `^U` (line kill), line accumulation until CR/LF.  This is
**cooked mode** — the IO adapter processes control characters and
presents complete lines to the mode.

Non-interactive modes (Gateway, FBB, ABTP) need **raw mode** —
bytes pass through without interpretation.

"Raw" operates at two levels:

1. **Transport level** — telnet suppresses IAC processing and
   negotiation; SSH suppresses nothing (already binary-clean).
2. **IO level** — suppresses echo, line editing, and control
   character processing.  `read_raw_bytes` returns bytes as
   received; `read_line` is not used.

These two levels are coupled: entering raw mode at the IO level
should also switch the transport.

The switch is **explicit**: modes call `io.set_raw(true)` or
`io.set_raw(false)` at the start of `run`.  This is the first
thing a mode does — declare its terminal discipline.  In cooked
mode (`set_raw(false)`), the IO adapter handles echo, line
editing, and control characters; `read_line` returns complete
lines.  In raw mode (`set_raw(true)`), all processing is
suppressed; `read_raw_bytes` returns bytes as received.

The cooked-mode line editing behavior is shared infrastructure
that all interactive modes inherit through the IO adapter — it
is not reimplemented per mode.

## IO and mode transitions

`Tty` provides an `unread` method for pushing unconsumed
bytes back into the input stream:

```rust
impl Tty {
    fn read_line(&mut self) -> ...;
    fn send(&mut self, text: &str) -> ...;
    fn send_raw(&mut self, bytes: &[u8]) -> ...;
    fn read_raw_bytes(&mut self, buf: &mut [u8]) -> ...;

    /// Switch between cooked and raw terminal discipline.
    /// Cooked (false): echo, line editing, control chars.
    /// Raw (true): bytes pass through unprocessed.
    /// Also switches the transport level (e.g., telnet IAC).
    fn set_raw(&mut self, raw: bool);

    /// Push unconsumed bytes back into the input stream.
    /// The next read (line or raw) drains these before
    /// reading new data from the transport.
    fn unread(&mut self, bytes: &[u8]);
}
```

This solves the buffered-bytes problem across mode transitions.
When a line-oriented mode (BBS) detects that the remote sent a
SID and transitions to a binary mode (FbbMailRelay), its `suspend`
method pushes unconsumed bytes back via `unread`.  The next mode
reads them naturally — no `Vec<u8>` passed between
modes.

## Key design points

- Outbound connects (Gateway, forwarding) go through `l4::mux`, not
  `StationHandle`.
- Raw mode toggle needed on transport for forwarding/ABTP (telnet
  stops IAC processing; NOP on SSH).
- `RelayAPPL` is always "BBS" in practice; configurable but never
  set to anything else.

## Migration path

The transformation from the current `Session` monolith to this
architecture is incremental:

1. **Define `Mode` trait, `Next` enum, and mode cache.**
2. **Extract `BbsMode`** — wrap the existing `bbs_mode` /
   `bbs_command_loop` / `dispatch_bbs_line` methods into a `Mode`
   impl.  This is the easiest because `TextUi` already exists.
3. **Extract `ChatMode`** — wrap `chat_mode` / `chat_relay`.
4. **Extract `GatewayMode`** — wrap `connected_mode` /
   `connected_setup` / `connected_relay`.
5. **Extract `NodeMode`** — the remaining `run` / `dispatch_command`
   becomes `NodeMode::run`.  The `Node` controller is its
   operational dependency.
6. **Build `ModeMaker`** — collect views from independently
   constructed state objects; implement factory methods.
7. **Rewrite `Session::run`** as the thin mode-switching loop
   with mode cache.
8. **Wire initial mode selection** into telnet/SSH servers and
   `SessionPolicy`.

Each step is independently testable.  Modes can be tested by
constructing them with mock/minimal dependencies and driving IO
through the `mock_io` adapter that already exists.

## Relationship to other design docs

- [architecture.md](/docs/design/layering.md) — overall system architecture.

## Update: application factories behind AppModes (2026-09-02)

Session-daemon phase 1 ([session-daemon](../../stationd/design/session-daemon.md),
usrv-h6i) split mode construction in two.  `ModeMaker` (implemented
as `Maker`) retains only the machinery modes — gateway, L2 connect,
FBB stub, spawn, ABTP — and holds only daemon-side state
(`StationView`, `EngineHandles`).  Resumable application modes
(Node, BBS, Chat) are constructed through an `AppModes` registry: a
`Kind → factory` map the binary assembles via `apps::app_modes()`
and hands to every `Session`.  The mode adapters live with their
applications (`apps/node/mode.rs`, `apps/bbs/mode.rs`); the
machinery compiles without them.  Infallible transitions are
unchanged: an unregistered kind yields the same error stub as a
declining factory, and a stub created for a resumable kind is cached
like any resumable mode.

## Update: naming (2026-09-03)

Owner rulings.  `SessionPolicy` — the configuration-level initial
mode selector — is not a policy but an initial mode: it is now
`session::mode::Initial`, converted with `Next::from`.  The
unrelated engine-session routing hook, formerly also named
`SessionPolicy` (in `core/policy.rs`), is `core::session::Router`
with `core::session::Info` (`local`/`remote` endpoints) and
`core::session::Kind`; its placeholder implementation is
`apps::session_router::InteractiveRouter`.

## Update: a connection attempt is abandonable (2026-09-08)

`Maker::place_call` awaited the engine's `Connect` with nothing
reading the terminal, so an operator who mistyped a callsign waited
out the engine's whole retry schedule with no way out but dropping the
session.  It now takes the session's `Tty` and races the connect
against a watch for the interrupt byte, 0x03: the first to finish
decides.  On the interrupt the attempt is dropped, which ends the
`Connect` call and with it the link the engine was placing, the
operator is told `Connect canceled`, and the mode falls back to the
node.  Anything typed before the interrupt is put back with `unread`,
so nothing the operator sent is lost.

The watch reads raw bytes, so the terminal goes to raw for the length
of the attempt and back afterwards.  A read that finds the stream
finished does not abandon the attempt: the watch simply never
completes, and the connect decides alone.  The select is biased on
the connect, so an engine that answers at once is never made to wait
and nothing typed ahead is touched.  What the watch has read lives
outside it, in the caller, since a future that loses a race is
dropped where it stands: whoever wins, those bytes go back with
`unread` and nothing the operator sent is lost.  `Tty` brings the
terminal to the mode the session asked for at the next read *or*
write, so the notice is written as any other line is and the line
ending is converted (usrv-5zx).

The interrupt means this only while the attempt is outstanding.  Once
the connection is up the watch is gone, the gateway relays lines, and
0x03 is data like any other byte -- which is what an operator wants
when the far end is a node that has its own use for it.

## Update: `Initial` is gone (2026-09-17)

`session::mode::Initial` had no caller but its own tests: the session
router maps each configured service to the `Next` a session starts in
(`apps::session_router`).  It is deleted.  `Next::FbbRelay` holds the
partner's SID flags, parsed from the line that brought the BBS there,
so the receive loop agrees on how bodies are compressed (usrv-eb0).

## Update: one session per process (2026-10-16)

ubbnode is the program stationd spawns for each session
([session-manager.md](../../stationd/design/session-manager.md),
urf-5l8.10).  A process runs one `Session`, over its standard input
and output, for the caller the `URF_` environment names; there is no
listener, router or `ModeMaker` shared between sessions.  The initial
mode is the program's argument, `ubbnode node|bbs|chat|convers|abtp|gateway
NAME` (`ubbnode/src/program.rs`), which stationd's router chooses
from the service the caller reached.  The session's `Tty` is
`urf::tty::remote`'s, so cooked and raw, and echo, go to stationd's
discipline through station.v1 `Tty`.  `Next::Call` places its call
through station.v1 `Call`; the Chat and CONVERS modes subscribe to
stationd's conference events and ask through station.v1 `Conferences`; the spawn mode and `Next::Spawn` are deleted, since
stationd spawns.  `Next` is `Node`, `Bbs`, `Chat`, `Convers`,
`ConversAddress`, `Call`, `FbbRelay`, `Abtp` and `Didadit`; the
External and TTYLink rows of the table above were never built.
