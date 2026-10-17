# Forward Session Architecture

## Overview

The forward session is the station's outbound message forwarding
system. It exchanges FBB-format messages with remote BBS stations on a
configurable schedule. The forwarding schedule runs in stationd
([session-manager.md](../../stationd/design/session-manager.md) 4.3,
urf-5l8.8); a BBS session in a spawned ubbnode that receives
forwarding reaches it through station.v1 `Forward`. The architecture
separates concerns into four layers:

1. **Forwarding** (`stationd/src/mail/forwarding.rs`) — timer
   scheduling, partner configuration, TX queue building
2. **Forward task** (`stationd/src/forward/task.rs`) — long-lived
   service spawning individual sessions
3. **State machine** (`urf::mail::session`) — pure protocol logic, no
   I/O
4. **Session runner** (`urf::mail::forward::session`, and
   `stationd::forward::session` for the outgoing call and its connect
   script) — async I/O wrapper driving the state machine

## File Locations

| Component        | Path                                      |
|------------------|-------------------------------------------|
| Task             | `stationd/src/forward/task.rs`            |
| Session runner   | `urf/src/mail/forward/session.rs`         |
| Outgoing call and connect script | `stationd/src/forward/session.rs` |
| Command types and handle | `urf/src/mail/forward.rs`         |
| Forwarding       | `stationd/src/mail/forwarding.rs`         |
| State machine    | `urf/src/mail/session.rs`                 |
| Receive over a session | `ubbnode/src/session/mode/fbb_relay.rs`, through `urf::station::forward` |
| Receive over TCP | `stationd/src/relay.rs`                   |

## Triggering Mechanism

### Timer-Based Scheduling

The forward task runs a 60-second interval timer.  On each tick it
calls `engine.timer_tick(elapsed, now)`, which counts each partner's
timer down.  A partner whose timer has run out is returned as ready,
if it is enabled and `now` falls in one of its `fwd_times`, and its
timer starts over from `fwd_interval`.

### Housekeeping

Optional periodic housekeeping (configurable interval or disabled). Runs
`engine.run_housekeeping()` to expire old messages and clean up BIDs,
and, with `maint.packet_log_days`, to delete packet logs older than
that.
A personal message queued for a partner lives by the not-forwarded
lifetime; one merely unread by the unread lifetime.
A personal message that expires unread and unforwarded is reported to
its sender in a non-delivery report from SYSTEM, once, as it is killed.
SYSTEM's own messages (reports and sysop notices) expire without being
reported on.

### Command-Driven Triggers

The forward task responds to `ForwardCommand` variants:

- `ReceiveMessage` — store an inbound forwarded message
- `Dispositions` — decide a partner's proposals
- `RoutePending` — route what the engine has not yet considered
- `ConfirmSent` — mark a message as delivered to a partner
- `RunHousekeeping` — a housekeeping run now
- `ForwardNow` — call a partner at once, the sysop's `FWD <partner> NOW`:
  whatever its interval, its queue or its enabled flag, as LinBPQ's
  menu command overrides them (`StartForwarding`, `BBSUtilities.c`
  7770-7800), unless a session to it is still running.  The task keeps
  each partner's running session, and a timer tick or a new message
  does not start a second one to a partner already being forwarded to
  (usrv-6so.218.2).
- `QueueFor` — queue messages for a partner by hand, the sysop's `FWD
  <partner> SEND <msglist>` (usrv-6so.218.3)
- `Reroute` — route again every message routed and not yet sent, the
  sysop's `REROUTEMSGS` (usrv-6so.218.4)
- `Reached`, `SessionEnded` — what a session reports back
- `Offer`, `IsPartner`, `Partners`, `Partner` — what the BBS and the
  admin pages ask about partners

## Connection Flow

```
Timer tick fires
  ↓
engine.timer_tick(elapsed, now) → ready partners
  ↓
For each ready partner:
  ├─ engine.remote_config(partner) — its Arc<ForwardRemoteConfig>
  ├─ engine.build_tx_queue(partner) — read message headers + bodies
  ├─ nothing queued and no reverse call due → skip
  ├─ a block with `abtp` → tokio::spawn(run_abtp_session(...))
  └─ else tokio::spawn(run_forward_session(...))
```

### Session Startup

1. The station to call is the partner's id, or the first `C call` of
   its connect script
2. `connector.connect(endpoint)` → `Established { circuit, .. }`
3. Run the connect script, if any, on the circuit
4. `AwaitingSid::new_outgoing(&partner, tx_queue)`
5. Enter the event loop; our SID waits for the partner's SID and
   prompt

## TX Queue

Built from the message store. `engine.build_tx_queue(remote, messages)`
queries pending messages and constructs `TxEntry` values containing:

- **proposal** — FBB metadata (type, addresses, size, BID)
- **msg_id** — local database ID for confirmation
- **body** — the stored body, headed by this BBS's R: line ([r-lines](r-lines.md))
- **created** — timestamp
- **subject** — for B2 EM container

If a connect script completes successfully, `ScriptFlags` may include a
`msg_filter` limiting which message types to send, `text_forwarding`,
which makes the session MBL text mode, and `idle_time`, which bounds
each read of the session.  Without one a read is bounded by 900
seconds, LinBPQ's BBSIDLETIME (`BBSUtilities.c` 64, 9166), so a partner
that stops talking does not hold the link for ever (usrv-6so.193).

## ForwardHandle Interface

`ForwardHandle` is a cloneable command-channel wrapper following the
standard Handle pattern:

- `dispositions(proposals)` — decide a partner's proposals: a BID the
  store knows is declined, one it cannot check is deferred
  (`Forwarding::dispositions`)
- `receive_message(delivery)` — store an inbound message
- `route_pending()` — route what has not been considered
- `confirm_sent(msg_id, remote)` — mark an outgoing message delivered
- `run_housekeeping()` — a housekeeping run now
- `forward_now(remote)` — call a partner now; answers started, already
  forwarding, not a partner, or failed
- `queue_for(remote, msg_ids)` — queue messages for a partner; answers
  per message, or that there is no such partner
- `reached(remote)`, `session_ended(remote, destinations, outcome)` —
  what a session reports
- `offer(remote)`, `is_partner(remote)` — what the BBS asks when a
  station calls
- `partners()`, `partner(remote)` — each partner's config and what
  waits for it, for the admin pages

## State Machine

`mail::session` is pure logic (no I/O).  It models the FBB forwarding
protocol as typestate phases.
[fbb-forward-model.md](fbb-forward-model.md) specifies the exchange
between two BBSes in TLA+.

### Phases

- `AwaitingSid` — the caller says nothing until the partner's SID
  line, which ends the phase.  Lines before it are the partner's
  greeting.
- `AwaitingPrompt` — the partner's SID has said how bodies go; the
  line it ends with `>`, its prompt, draws our SID and our first
  turn, as LinBPQ's caller (`ProcessBBSConnectScript`, BBSUtilities.c)
  and JNOS2's (`ISPROMPT`, forward.c) answer it.  A SID sent on
  connecting reaches a BBS before its greeting, and LinBPQ
  6.0.25.39 faults on it in `ProcessLine` (BBSUtilities.c).
- `AwaitingFs` — waiting for the partner's `FS` line for a batch.  A
  batch ends at five proposals (LinBPQ `FBBHeaders[5]`) or with the
  message whose body takes the batch past the partner's
  `max_fbb_block_size`, as LinBPQ's ends past `MaxFBBBlockSize`, so a
  message larger than that goes alone.  Accepted bodies are encoded
  inline (FBB binary) or handed to `SendingDidadit` (DIDADIT).  The
  rest of the queue waits here for our next turn.
- `ReceivingProposals` — the partner's turn: its `FA`/`FB`/`FC` lines,
  then `F>`, or `FF`/`FQ`.  Its first line is the receipt for the
  bodies we sent (`MarkForwarded`).  The `F>` trailer must cancel the
  byte sum of the proposal lines with their CRs (`proposal::Checksum`,
  LinBPQ's rule); a mismatch is answered with
  `*** the proposal checksum does not match` and ends the session.
- `Deciding` — the proposals are in; the shell answers
  `decide(dispositions)`, which sends `FS` and expects bodies for what
  was accepted, or takes our turn when nothing was.

Turns (LinBPQ FBBRoutines.c `FBBDoForward` call sites): our turn
comes after the partner's bodies, after rejecting all of its
proposals, and after its `FF`.  With more to send we propose the next
batch; with nothing, we say `FF` after bodies and `FQ` after the
partner's `FF`.  On the partner's `FQ` what is still queued waits for
another session.
- `ReceivingBlocks` — bodies for the proposals we accepted, FBB
  binary.
- `ReceivingDidadit` — the same by DIDADIT block transfer.
- `SendingDidadit` — DIDADIT block transfer of our accepted bodies.
  After the last body the partner has the turn, as after FBB bodies,
  and its next line is the receipt (usrv-6so.189.33); what the
  DIDADIT session holds unread after its last block goes back to the
  line phase.
  The two DIDADIT phases share one driver that turns what the
  DIDADIT session sends and how it fails into the session's actions
  and hands each side only its own events.

### Bodies

The SIDs decide how a body is written, as LinBPQ's `Parse_SID`
(BBSUtilities.c) does, and `AwaitingSid` records the outcome as a
`Transfer`:

- Both offer `D`: `Transfer::Didadit`, bodies sent as they are.
- Both offer `2`: B2.  The message goes in a B2 `EM` container,
  proposed with `FC EM`, and the container is LZHUF-compressed with a
  CRC-16 in front.
- Both offer `B` and `1`: B1, the body LZHUF-compressed with a CRC-16
  in front.
- Both offer `B`: B0, the body LZHUF-compressed behind its four-byte
  length.
- Otherwise the session ends with `the partner's SID offers no
  compressed forwarding`.  LinBPQ no longer accepts uncompressed
  blocked forwarding either.

`mail::fbb::bodies::Bodies` packs a body to send and unpacks one
received; `mail::fbb::lzhuf` is the codec, byte-compatible with
LinBPQ's `LZHUF.c`.  `propose` packs each message of a batch once, so
the `FC` sizes are known when the proposal is written, and
`AwaitingFs` holds the batch as the bytes that go on the wire.

Our SID is an offer made to one partner (`SidFlags::offered_to`), as
LinBPQ's is (BBSUtilities.c, the `BBSSID` sends): always `F`, `H` and
`B`, since blocked compressed forwarding is the only kind here; `1`
when the partner's `forward_remote` block says `allow_b1`; `2` when it
says `allow_b2`; `D` when the block forwards FBB style, whether we
call or answer.  A caller no block names is offered `FHB`.
`ForwardHandle::offer` answers for a callsign.  The answering side
(the relay port, and a partner that answers the BBS welcome with its
SID) greets with the offer, agrees on
bodies the same way in `LinePhase::answering`, and then runs the same
state machine from the partner's turn (`apps::forward::session::answer`),
so it takes the partner's mail and proposes what is queued for it when
its turn comes.  The BBS hands both SIDs on in `Next::FbbRelay`.

The offer is open for the partner's `con_timeout` seconds, 120 for a
caller no block names (`sid::Offer`).  A caller that says nothing
before it closes is let go: the BBS bounds its first line, the relay
the caller's SID.  LinBPQ's `SIDResponseTimer` does the same from
`ConTimeout`.

### Interface

```rust
AwaitingSid::new_outgoing(partner: &ForwardRemoteConfig, tx_queue: Vec<TxEntry>) -> AwaitingSid
LinePhase::process_line(self, line: &str) -> (Vec<FwdAction>, Transition)
BinaryPhase::process_data(self, buf: &mut Vec<u8>) -> (Vec<FwdAction>, Transition)
Deciding::proposals(&self) -> &[Proposal]
Deciding::decide(self, dispositions: Vec<Disposition>) -> (Vec<FwdAction>, Transition)

enum Transition { Line(LinePhase), Binary(BinaryPhase), Decide(Deciding), Done(End) }
enum End { Disconnect, PartnerDisconnects }
```

The runner owns one receive buffer.  A line phase takes lines off
its front; a binary phase eats the frames it understands off its
front and leaves the rest, so a partner's next line that arrives in
the same chunk as the last body is still there for the line phase
(usrv-xli).  A frame split across chunks stays in the buffer until
the rest arrives.

### Actions

```rust
pub enum FwdAction {
    Send(Vec<u8>),
    StoreMessage(Delivery),
    MarkForwarded { msg_id },
    Error(session::Error),
}
```

## Session Event Loop

The session runner (`apps::forward::session::run_phases`) reads the
circuit and dispatches to the current phase:

- `Received::Data` → appended to the buffer, then the phase runs
  until it wants more input
- `Received::Reset`, `Received::Lost`, `Received::Closed`, or nothing
  heard for the idle time → `End::Disconnect`.  What ends the
  session is `mail::forward::Gone`, which the connect script and the
  ABTP runners read the circuit through as well (`Gone::heard`)
- `Transition::Decide(deciding)` → `fwd_handle.dispositions(...)`,
  then `deciding.decide(...)` before reading more
- `Transition::Done(end)` → `hang_up`: on `PartnerDisconnects` wait
  up to `HANGUP_WAIT` for the partner to close, then disconnect

Actions are dispatched via handles:

- `Send(data)` → the circuit
- `StoreMessage` → `fwd_handle.store(...)`, which the ABTP answerer
  uses too: a message stored, one whose BID the store already holds,
  and one the filters refuse are all settled, so the session goes on;
  a store that fails ends it
- `MarkForwarded` → `fwd_handle.confirm_sent(msg_id, remote)`
- `MarkRefused` → `fwd_handle.confirm_sent(msg_id, remote)`, not
  counted in the session's delivered bytes
- `Error` → the runner's own `Error`, and the session ends

## Message Confirmation Flow

1. State machine receives remote's "FS" (accept/reject) for a proposal
   and sends the accepted bodies.  A refused proposal (`-`) settles
   its message at once with `FwdAction::MarkRefused { msg_id }`, as
   LinBPQ (FBBRoutines.c:335-376) and JNOS2 (fbbfwd.c:1076-1098) do,
   so it leaves the partner's queue and is not reported undelivered;
   a deferred one (`=`) stays queued (usrv-6so.189.31)
2. The partner's next line (its proposals, `FF` or `FQ`) is the
   receipt: the state machine emits `FwdAction::MarkForwarded { msg_id }`
   for each body sent (usrv-43f)
3. Session runner calls `fwd_handle.confirm_sent(msg_id, remote)`
4. ForwardTask receives `ForwardCommand::ConfirmSent`
5. Task calls `messages.confirm_sent(msg_id, &remote)` to update store

In MBL text mode the partner's next prompt after a message is its
receipt, and the message is marked forwarded then, not when it is
sent (usrv-6so.189.34).

## Connect Script Support

Optional BBS-command connect script runs before the FBB session:

- A parsed `Script` starts into a `Running` typestate: awaiting a
  line, paused, interlocked, done, retry, or failed, each with only
  the transition it can take, so the runner sends what it is given
  and answers only what the script waits for
- Returns `ScriptFlags` on completion (may include `msg_filter`)
- Failure or timeout aborts the session

The keywords, as LinBPQ spells them: `TIMES hhmm hhmm` skips the
session outside the band; the first `C call` is the station the
session calls and each later one is sent as a line and answered by
the far end; `ELSE DELAY n` waits `n` seconds after an error line
(BUSY, FAILURE, and the like) and starts the script over; `PAUSE n`
waits `n` seconds, still reading the link, so a hang-up during the
pause ends the script at once; `MSGTYPE B P T` limits what is sent
(an `R` is accepted; the session gives the partner the turn
regardless); `SKIPCON` sends the next `C` without waiting for its
answer; `SKIPPROMPT` sends any other line without waiting;
`TEXTFORWARDING` makes the session MBL text mode; `INTERLOCK n`
aborts when the engine has a circuit up on port `n`; `IDLETIME n`
bounds each read of the session; `NEEDLF` ends the lines the script
sends with CR LF.  Anything else is sent as typed.
The whole script, retries included, must finish within the partner's
`con_timeout`.  The runner is given the time it started at and keeps
its own clock from there; `TIMES` is judged in UTC like `fwd_times`,
by the same `TimeBand`.

## Design Principles

### Separation of Concerns

- **Engine** = scheduling + TX queue building (no protocol knowledge)
- **Session FSM** = protocol logic (no I/O, no store knowledge)
- **Task** = command processing + session spawning (coordinator)
- **Runner** = async I/O + action dispatch (thin wrapper)

### Decomposed Handles

Unlike older parts of the system, the session runner uses narrow handles:

- `ForwardHandle` — store mutations
- `Connector::status` — port interlock (connect script only)
- the `transport::Circuit` the connector established

### Pure Async I/O

All session I/O is async on the circuit.  No synchronous blocking.
The forward task stops on the station's cancellation token; a
session that is running ends when its circuit does.

## Configuration

```kdl
services {
    bbs {
        forward_remote {
            id "W1AW"
            fwd_interval "1h"
            connect_script { - "C RELAY"; - "C W1AW" }
        }
    }
}
station { id "N7LEM" }
```

The engine keeps one `Vec<Scheduled>`, each a partner's
`Arc<ForwardRemoteConfig>` with its countdown timer and when a call
last reached it.  The timer counts down on each 60-second tick; when
it runs out a session fires and it starts over.  A partner with
`enabled #false` is never called and nothing is routed to it, though
it is answered when it calls.  A partner with `fwd_times` is called
only when the tick falls inside one of its bands (UTC, whole minutes,
a band may pass midnight), as LinBPQ's `FWDTimerProc` checks
`FWDBands`.
A partner with nothing queued is called anyway when it has
`reverse_flag` and `rev_fwd_interval` has passed since a call last
reached it (`ForwardHandle::reached`, sent once the connection and
its script are up), so it can send us its mail: LinBPQ's `ReverseFlag`
and `LastReverseForward`.  An ABTP partner is not, since an ABTP
caller only sends.

## ABTP

A partner whose block has `abtp` is called by
`stationd::forward::abtp::run_abtp_session` from the same timer and the
same TX queue, and dials and hangs up through the same
`stationd::forward::{dial, disconnect}` as the FBB runner, which
open and close the session's `Ledger`; the sans-IO sequencer is `mail::abtp::Outbound` over
`mail::abtp::AbtpSession`, and the runner follows the same event
loop pattern.  See [abtp-wiring.md](abtp-wiring.md).

## FBB transfer headers

The binary transfer codec rejects titles containing NUL and restart offsets
above 999999. Its header reserves six ASCII digits and a NUL for the offset,
matching LinBPQ's seven-byte field. A title's NUL terminates the title, so it
cannot also occur inside it. These checks happen before header bytes are
returned; the caller receives a transfer error instead of a malformed frame.
Titles remain limited to 247 bytes and a restart cannot exceed the body length.

LZHUF decompression checks the expanded byte count against the declared size.
The compression library can return a short body after reaching EOF or finish
a back-reference beyond the declared size. The wrapper rejects either result:
short output is truncated; excess output is a size mismatch. The declared size
must also fit the caller's limit before decompression starts.

The B2 container's `To:` names the recipient and the BBS it is
addressed to as `CALL@BBS`, as LinBPQ writes it, and is read back the
same way, so a message forwarded over B2 keeps its `@BBS`
(usrv-6so.210).

The B2 container parses header lines as UTF-8 and treats the body and file
attachments as bytes. Each payload consumes up to its declared number of bytes
from the remaining container. A short body or attachment retains what arrived;
an attachment after the buffer is exhausted is empty. JNOS2's `fbbfwd.c` records
that RMS Express and WL2K can declare a body two bytes longer than the data,
and accepts early EOF for both bodies and attachments. LinBPQ also accepts
these containers. Transfer checksums and LZHUF length checks still detect
transport truncation. Binary data in a body or attachment does not affect
header text decoding.
