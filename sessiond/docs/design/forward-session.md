# Forward Session Architecture

## Overview

The forward session is ubpq-rs's outbound message forwarding system. It
exchanges FBB-format messages with remote BBS stations on a configurable
schedule. The architecture separates concerns into four layers:

1. **ForwardEngine** (mail crate) — timer scheduling, remote configuration,
   TX queue building
2. **ForwardTask** (apps crate) — long-lived service spawning individual
   sessions
3. **ForwardSession** (mail crate) — pure state machine (protocol logic,
   no I/O)
4. **Session runner** (apps crate) — async I/O wrapper driving the state
   machine

## File Locations

| Component       | Path                                      |
|-----------------|-------------------------------------------|
| Task            | `apps/src/forward/task.rs`                |
| Session runner  | `apps/src/forward/session.rs`             |
| Module exports  | `apps/src/forward/mod.rs`                 |
| Command types   | `core/src/tasks/services/forward.rs`      |
| Engine          | `mail/src/engine.rs`                      |
| State machine   | `mail/src/session.rs`                     |

## Triggering Mechanism

### Timer-Based Scheduling

The forward task runs a 60-second interval timer. On each tick it calls
`engine.timer_tick(60)`, which decrements per-remote countdown timers.
Remotes with timers ≤ 0 are returned as "ready" and the timer resets to
`partner.fwd_interval`.

### Housekeeping

Optional periodic housekeeping (configurable interval or disabled). Runs
`engine.run_housekeeping()` to expire old messages and clean up BIDs.

### Command-Driven Triggers

The forward task responds to `ForwardCommand` variants:

- `ReceiveMessage` — store inbound forwarded messages
- `ConfirmSent` — mark a message as delivered to a remote
- `RunHousekeeping` — manual housekeeping request
- Query commands (remote count, forward queue, etc.)

## Connection Flow

```
Timer tick fires
  ↓
engine.timer_tick(60) → ready remotes
  ↓
For each ready remote:
  ├─ verify remote is still configured
  ├─ engine.build_tx_queue(remote) — read message headers + bodies
  ├─ engine.remote_script(remote) — get optional connect script
  └─ tokio::spawn(run_forward_session(...))
```

### Session Startup

1. Parse destination callsign to `station::Id`
2. L4 connect → `(SessionKey, mpsc::Receiver<SessionEvent>)`
3. Wait for Connected event
4. Run connect script (if present)
5. Create `ForwardSession` state machine with TX queue
6. Call `on_connected()` — state machine emits initial SID
7. Enter main event loop

## TX Queue

Built from the message store. `engine.build_tx_queue(remote, messages)`
queries pending messages and constructs `TxEntry` values containing:

- **proposal** — FBB metadata (type, addresses, size, BID)
- **msg_id** — local database ID for confirmation
- **body** — full serialized message bytes
- **created** — timestamp
- **subject** — for B2 EM container
- **compressed_body** — optional pre-compressed B2 body (populated during
  session)

If a connect script completes successfully, `ScriptFlags` may include a
`msg_filter` limiting which message types to send.

## ForwardHandle Interface

`ForwardHandle` is a cloneable command-channel wrapper following the
standard Handle pattern:

- `receive_message(...)` — store inbound messages
- `confirm_sent(msg_id, remote)` — mark outgoing message as delivered
- `run_housekeeping()` — trigger manual housekeeping
- `remote_count()`, `remotes()`, `fwd_queue()`, `fwd_queue_detail(bbs)`,
  `fwd_queue_counts()` — query methods

## State Machine

`ForwardSession` is pure logic (no I/O). It models the FBB forwarding
protocol FSM.

### States

- `SendingSid` / `AwaitingSid` — SID exchange
- `SendingProposals` / `AwaitingFs` — send proposals, wait for
  accept/reject
- `SendingBodies` — transmit message bodies
- `ReceivingProposals` / `ReceivingBodies` — receive remote's messages
- `Done` — session complete

### Interface

```rust
fn new_outgoing(tx_queue: Vec<TxEntry>) -> Self
fn on_connected() -> Vec<FwdAction>
fn process_line(&mut self, line: &str) -> Vec<FwdAction>
fn process_data(&mut self, data: &[u8]) -> Vec<FwdAction>
fn on_disconnected() -> Vec<FwdAction>
fn expects_binary() -> bool
fn state() -> FwdState
```

### Actions

```rust
pub enum FwdAction {
    Send(Vec<u8>),
    StoreMessage { ... },
    MarkForwarded { msg_id },
    Close,
    Error(String),
}
```

## Session Event Loop

The session runner dispatches I/O events to the state machine:

- `SessionEvent::Data` → line-buffered or binary dispatch depending on
  `session.expects_binary()`
- `SessionEvent::Disconnected` → `session.on_disconnected()`
- `SessionEvent::ConnectFailed` → error return

Actions are dispatched via handles:

- `Send(data)` → `session_data(session_key, data)`
- `StoreMessage` → `fwd_handle.receive_message(...)`
- `MarkForwarded` → `fwd_handle.confirm_sent(msg_id, remote)`
- `Close` / `Error` → return from loop

## Message Confirmation Flow

1. State machine receives remote's "FS" (accept/reject) for a proposal
2. If accepted, emits `FwdAction::MarkForwarded { msg_id }`
3. Session runner calls `fwd_handle.confirm_sent(msg_id, remote)`
4. ForwardTask receives `ForwardCommand::ConfirmSent`
5. Task calls `messages.confirm_sent(msg_id, &remote)` to update store

## Connect Script Support

Optional BBS-command connect script runs before the FBB session:

- Drives a `ScriptExecutor` state machine
- Can emit `Send(data)`, `StartTimer(seconds)`, `CheckInterlock`, etc.
- Returns `ScriptFlags` on completion (may include `msg_filter`)
- Failure or timeout aborts the session

## Design Principles

### Separation of Concerns

- **Engine** = scheduling + TX queue building (no protocol knowledge)
- **Session FSM** = protocol logic (no I/O, no store knowledge)
- **Task** = command processing + session spawning (coordinator)
- **Runner** = async I/O + action dispatch (thin wrapper)

### Decomposed Handles

Unlike older parts of the system, the session runner uses narrow handles:

- `ForwardHandle` — store mutations
- `ax25::Handle` — port interlock (connect script only)
- L4 session via `SessionKey` + event channel

### Pure Async I/O

All session I/O is async via tokio channels. No synchronous blocking.
Cancellation via `CancellationToken` propagates from main.

## Configuration

```kdl
forward_remotes {
    remote id="W1AW" {
        fwd_interval 3600  // seconds
        connect_script { ... }
    }
}
```

Per-remote timing managed by `fwd_timers: Vec<u32>` in the engine.
Timers decremented on each 60-second tick; when ≤ 0, session fires and
timer resets.

## ABTP Equivalent Strategy

For ABTP outbound forwarding, follow the same pattern:

1. `AbtpEngine` — timer scheduling + TX queue building
2. `AbtpTask` — spawns `run_abtp_session`
3. `AbtpSession` — pure state machine
4. `AbtpHandle` — command channel
5. Session runner follows same event loop pattern

Key differences: ABTP-specific protocol (not FBB), different store
patterns, script support likely reusable.
