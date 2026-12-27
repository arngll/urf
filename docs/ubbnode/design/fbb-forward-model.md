# FBB forwarding model

[`docs/ubbnode/formal/fbb_forward.tla`](/docs/ubbnode/formal/fbb_forward.tla)
is a TLA+ model that specifies the FBB forwarding exchange between two
BBSes: the SID exchange, proposal batches, the `FS` answers, the bodies,
the turns, `FF` and `FQ`, which side hangs up, and what happens when the
link is lost.  It is written from the protocol and from the decisions
made for ubbnode (listed under Sources), not from the code in
`urf_forward::session`, so that the code can be checked against it.  The
specification and its configurations have no comments beyond an SPDX
line, and this document explains them.

## Sources

- F6FBB, *FBB forward protocol* (f6fbb.org/protocole.html): up to five
  proposals a block; "When the other BBS has received all the messages
  in a block, it implicitly acknowledges by sending its proposal"; "If
  there are no message to send, it only sends a line: FF"; FQ after FF;
  `-` not wanted, `+` wanted, `=` "Defer ... as I'm already receiving
  it", `!offset` accepted from an offset.
- LinBPQ `FBBRoutines.c`: `FF` 284-307; `FS` 309-474, where `-` clears
  the partner's forward bit and settles the message (335-376), `=` sets
  `Defered` and keeps it (378-385), and `+` sends the body and sets
  `FBBMsgsSent` (411-415); `FQ` 476-484; a proposal is the receipt
  (486-491, 648-651); `F>` and the `FS` answer 790-864;
  `FlagSentMessages` 901-950; after the last body, propose or `FF`
  (`SetupNextFBBMessage`, 954-985); `FBBDoForward` 987-1055;
  `DoWeWantIt`, the BID check, 2101-2179.
- JNOS2 2.0q `fbbfwd.c`: a refused message is marked at once, since the
  partner "already told us no" (1076-1098); a deferred one is kept
  (1100-1140); the line after the bodies is the receipt (1149-1190);
  answering `FQ` with `FQ` was removed as incorrect (2517-2537).
- ubbnode, as [forward-session.md](../../messagesd/design/forward-session.md) describes: the
  partner's turn is the receipt; the side that reads `FQ` hangs up, and
  the side that sent it waits (`HANGUP_WAIT`); what a session writes
  reaches the partner before its disconnect.

In F6FBB's text, the side that sends `FQ` disconnects.  In ubbnode,
LinBPQ ("BPQ will close when it sees FQ", 297-300) and JNOS, it is the
side that reads `FQ` that disconnects.  The model follows ubbnode.

## State

Each BBS has a persistent queue of the messages it originated for its
partner (`queue`), the messages it settled as forwarded (`forwarded`) or
refused (`refused`), and the number of copies of each BID its store
holds (`held`).  During a session each side also has its phase, the
messages it has queued and not yet proposed in this session (`pending`),
the batch it proposed (`batch`), the bodies it sent and has no receipt
for (`sent`), and the bodies it expects (`expect`).  Each direction of
the link is an in-order sequence of records (`chan`): `SID`, a proposal
block, an `FS` answer, a body, `FF`, `FQ`, or the disconnect.  Counters
bound the faults: lost links, deferrals and failed stores.  `fqSeen` and
`talkedAfterFq` record what the property `NothingAfterFq` checks.

A proposal block is one record, because `FA`, `FB` and `FC` lines behave
alike for turns, receipts and settling.  The `F>` checksum is left to
the tests of `urf_forward::fbb::proposal`.  Which of B0, B1, B2 or `FC`
the SIDs agree on matters only to the body codec, so the model assumes
they have agreed.  A body is one record, because a partial body is never
stored.

## Actions

- `Call(b)`: `b`, which has something queued, calls the other side.  The
  callee sends its SID in its greeting, and the caller sends nothing
  yet.
- `ReadSid(b)`: the caller sends its SID and takes the first turn; the
  callee waits for proposals.
- `TakeTurn`: the side whose turn it is proposes the next batch of up to
  `Batch` messages from `pending`, or sends `FF` if nothing is left.
- `ReadProps(b)`: `b` reads the partner's proposals, which are also
  the receipt for the bodies in its `sent`.  It answers `-` for a
  message whose BID it holds or that its filters refuse, and `+` or `=`
  for any other.  A proposal with a name or a message type that is not
  one, or with a size that the store does not take, is answered `-` too,
  and the model counts it among those that the filters refuse.
  When to answer `=` is the environment's choice, and the number of
  deferrals is bounded.  If `b` accepted anything, it waits for the
  bodies, and otherwise it takes the turn.
- `ReadFs(b)`: `b` reads the answers and sends the bodies that were
  accepted.  A `-` settles its message as refused, and a `=` leaves its
  message queued.  The turn then passes to the partner.
- `ReadBody(b)`: `b` stores the body, or fails to (the number of
  failures is bounded).  A failed store ends the session without a
  receipt.  After the last body, `b` takes the turn.
- `ReadFf(b)`: the `FF` is the receipt for what `b` sent.  `b` proposes
  what it has left, or sends `FQ` and waits if there is nothing.
- `ReadFq(b)`: the `FQ` is the receipt for what `b` sent, and `b` then
  hangs up (`HangUp`).
- `Drain`, `HangupTimeout`, `ReadDisc`, `Ended`: the side that sent `FQ`
  reads and drops what arrives until the partner closes, or closes the
  link itself when `HANGUP_WAIT` runs out.  A side that reads the
  disconnect closes, and once both have closed the link is down.
- `LinkLost`: the link fails in any state (bounded).  Everything in
  flight and every session variable is lost; the queues and stores are
  kept.

## What must hold

A message must be marked forwarded only after the partner has accepted
and received it, and no BID may be delivered twice.  The model separates
two ways a message leaves the queue: *forwarded*, which needs the
partner's receipt, and *refused*, which needs the partner's `-`.  A
refusal settles the message, as LinBPQ and JNOS do.

| Property | Statement | Seeded bug that breaks it |
|---|---|---|
| `ForwardedOnlyWhenReceived` | a forwarded message is held by the partner | `fbb_forward_mark_on_send.cfg`: marked when the body is sent; `fbb_forward_store_error_receipt.cfg`: the receipt given after a failed store |
| `NoBidDeliveredTwice` | no store holds a BID twice | `fbb_forward_no_bid_check.cfg`: a held BID accepted again after a receipt was lost |
| `NoMessageLost` | a message is queued, held by the partner, or one its filters refuse | `fbb_forward_defer_settles.cfg`: `=` settled like `-` |
| `TurnsAgree` | the two directions never carry a turn at the same time, and both sides never wait with nothing in flight unless an `FQ` has been sent | `fbb_forward_proposer_takes_turn.cfg`: the proposer also takes the turn after an all-rejecting `FS`, as LinBPQ does only for RMS Express and PAT (466-472) |
| `NothingAfterFq` | nobody sends a turn after an `FQ` | `fbb_forward_fq_echo.cfg`: `FQ` answered with `FQ` |
| `EverySessionEnds` | a link that is up goes down | `fbb_forward_nobody_hangs_up.cfg`: the side that reads `FQ` does not hang up, and the side that sent it has no timer |
| `EveryQueuedMessageSettles` | a queued message leaves the queue | `fbb_forward_reject_keeps_queued.cfg`: a refusal leaves the message queued |
| `AcceptedIsDeliveredOrRetried` | a body in flight ends held by the partner, or queued for another session | `fbb_forward_mark_on_send_live.cfg` |

The liveness properties hold under weak fairness of every action except
the faults.  TLC names a violated liveness property only as "Temporal
properties were violated", so each configuration with a seeded liveness
bug checks only the property it is meant to break (see
[quality-gates.md](../../design/quality-gates.md)).

`fbb_forward.cfg` checks all the properties with three messages one way
and two the other, batches of two, a refusing filter, and up to two lost
links, two deferrals and two failed stores.  `fbb_forward_batches.cfg`
does the same with batches of one.

## A proposal with no BID

`NoBidDeliveredTwice` requires that every proposal is checked by its
BID, so every proposal must have one.  The BID is a mandatory field of
an FBB proposal.  LinBPQ ends the session with "Proposal format error"
when the field is missing (`FBBRoutines.c` 584-597) and checks every BID
with `DoWeWantIt` (617, 2101-2179); JNOS2 reads the BID by position
(`fbbfwd.c` 628) and checks every proposal with `msgidcheck` (1445).
Neither derives a key from the other fields, and no such key would work,
because two different messages can have the same sender, recipient,
address and size.

In our code, `proposal::Message` and `Proposal::Encapsulated` therefore
hold a `Bid`, not an `Option`.  The parser refuses a proposal line that
has no BID field, and the session ends.  A new message (`message::New`)
made without a BID is given one as it is stored, and the BID is recorded,
as LinBPQ gives its own messages one when they are made
(`BBSUtilities.c` 6233).

LinBPQ also ends the session when a proposal's BID is longer than twelve
characters, so a `Bid` holds at most twelve octets.  We do not end the
session for a longer one.  We answer that proposal with `-`, so that the
partner stops offering it
([forward-session.md](../../messagesd/design/forward-session.md)).  The
BID a new message is given is `<number>_<BBS call>`, as in
`1234_N7LEM-1`.  Once the number is too long for that to fit, it is
`BBS_` and eight characters of a hash of the number and the BBS call:
message 12345 at N7LEM-1 is `BBS_ENFG8KVZ`.
The whole call, with its SSID, is in both forms, so that two BBSes of one
operator do not give the same BID to two messages.

Every message in the store was given its BID before it was written.  A
stored message (`message::Header`) therefore also holds a `Bid`, not an
`Option`, and reading a row whose BID is not one is an error.  If this
BBS is offered a message that it once forwarded, it refuses the message
by its BID.

## Out of scope

The model leaves out:

- restart offsets (`!offset`, `A`), which ubbnode answers but never asks
  for.  The answer is the header with the offset, a block of the body's
  first six octets, and then the body from the offset on
  ([forward-session.md](../../messagesd/design/forward-session.md));
- the body codecs;
- a wrong `F>` checksum, a proposal or an `FS` line that does not parse,
  and a command out of turn.  Each ends the session as a lost link does.
  The first two are in the partner's turn, which serves as the receipt
  first;
- DIDADIT, MBL and ABTP;
- more than two BBSes, simultaneous sessions, call collisions and
  LinBPQ's TempBID `=`;
- routing;
- connect scripts, forward times, reverse calls and idle timers.

## The code

| Model | Code |
|---|---|
| `Call` | `messagesd/src/calls.rs` starting `rfmsgsfwd`, whose `Forward::run` is the caller; the callee in `urf_relay` (the SID and `>` greeting) or ubbnode's `Next::FbbRelay` into `messagesd_client::forward::session::answer` |
| `ReadSid` | `urf_forward::session`'s `AwaitingSid::process_line` and `AwaitingPrompt::process_line`; `LinePhase::answering` |
| `TakeTurn` | `urf_forward::session`'s `our_turn`, `propose`, `Queue::next_batch` |
| `ReadProps` | `ReceivingProposals::process_line` and `confirmed`, `Transition::Decide` in `messagesd_client::forward::session::run_phases`, `messagesd`'s `Forwarding::dispositions`, `Deciding::decide` |
| `ReadFs` | `AwaitingFs::process_line`, `partners_turn` |
| `ReadBody` | `ReceivingBlocks::process_data`, `FwdAction::StoreMessage` in `dispatch_fwd_actions` and `ForwardHandle::store`, which ends the session on a failed store, `messagesd`'s `Forwarding::receive_message` |
| `ReadFf`, `ReadFq` | `ReceivingProposals::process_line` |
| `Drain`, `HangUp`, `HangupTimeout` | `messagesd_client::forward::session::hang_up` and `HANGUP_WAIT` |
| `LinkLost`, `ReadDisc` | `run_phases` on `Received::Reset`, `Lost` and `Closed` |
| settling as forwarded | `FwdAction::MarkForwarded`, `ForwardHandle::confirm_sent`, the store's `confirm_sent` |
| settling as refused | `FwdAction::MarkRefused` from `AwaitingFs::process_line`, `ForwardHandle::confirm_sent`, the store's `confirm_sent` |
