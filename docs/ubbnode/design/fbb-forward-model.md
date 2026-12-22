# FBB forwarding model

[`docs/ubbnode/formal/fbb_forward.tla`](/docs/ubbnode/formal/fbb_forward.tla)
is a TLA+ model that specifies the FBB forwarding exchange between two
BBSes: the SID exchange, proposal batches, the `FS` answers, the bodies,
the turns, `FF` and `FQ`, who hangs up, and lost links.  It is written
from the protocol and from the decisions made for ubbnode (listed under
Sources), not from the code in `urf::mail::session`, so that the code
can be checked against it.  The specification and its configurations
have no comments beyond an SPDX line, and this document explains them.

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
- ubbnode, as [forward-session.md](forward-session.md) describes: the
  partner's turn is the receipt; the side that reads `FQ` hangs up, and
  the side that sent it waits (`HANGUP_WAIT`); what a session writes
  reaches the partner before its disconnect.

In F6FBB's text, the side that sends `FQ` disconnects.  In ubbnode,
LinBPQ ("BPQ will close when it sees FQ", 297-300) and JNOS the side
that reads it does, and the model follows ubbnode.

## State

Each BBS has a persistent queue of the messages it originated for its
partner (`queue`), the messages it settled as forwarded (`forwarded`) or
refused (`refused`), and the number of copies of each BID its store
holds (`held`).  A session adds, for each side, its phase, the session's
copy of the queue not yet proposed (`pending`), the batch it proposed
(`batch`), the bodies it sent and holds no receipt for (`sent`), and the
bodies it expects (`expect`).  Each direction of the link is an in-order
sequence of records (`chan`): `SID`, a proposal block, an `FS` answer, a
body, `FF`, `FQ`, or the disconnect.  Counters bound the faults: lost
links, deferrals and failed stores.  `fqSeen` and `talkedAfterFq` record
what the property `NothingAfterFq` checks.

A proposal block is one record, because `FA`, `FB` and `FC` lines behave
alike for turns, receipts and settling.  The `F>` checksum is left to
the tests of `urf::mail::fbb::proposal`.  Which of B0, B1, B2 or `FC`
the SIDs agree on matters only to the body codec, so the model assumes
they have agreed.  A body is one record, because a partial body is never
stored.

## Actions

- `Call(b)`: `b` calls with something queued.  The callee sends its SID
  in its greeting; the caller says nothing yet.
- `ReadSid(b)`: the caller sends its SID and takes the first turn; the
  callee waits for proposals.
- A turn (`TakeTurn`): propose the next batch of up to `Batch` from
  `pending`, or say `FF` with nothing left.
- `ReadProps(b)`: the proposals are the receipt for `b`'s `sent`.  `b`
  answers `-` for a BID it holds or its filters refuse, `+` or `=`
  otherwise (a deferral is the environment's choice, bounded); with
  anything accepted it expects the bodies, else it takes the turn.
- `ReadFs(b)`: send the accepted bodies; a `-` settles the message as
  refused, a `=` leaves it queued; the partner has the turn.
- `ReadBody(b)`: store the body, or fail to (bounded).  A failed store
  ends the session without a receipt.  After the last body `b` takes the
  turn.
- `ReadFf(b)`: the `FF` is the receipt; `b` proposes what is left, or
  says `FQ` and waits.
- `ReadFq(b)`: the `FQ` is the receipt; `b` hangs up (`HangUp`).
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
| `TurnsAgree` | never both directions carry a turn, and never both sides wait on nothing unless an `FQ` is being answered | `fbb_forward_proposer_takes_turn.cfg`: the proposer also takes the turn after an all-rejecting `FS`, as LinBPQ does only for RMS Express and PAT (466-472) |
| `NothingAfterFq` | nobody sends a turn after an `FQ` | `fbb_forward_fq_echo.cfg`: `FQ` answered with `FQ` |
| `EverySessionEnds` | a link that is up goes down | `fbb_forward_nobody_hangs_up.cfg`: the reader stays and the sayer has no timer |
| `EveryQueuedMessageSettles` | a queued message leaves the queue | `fbb_forward_reject_keeps_queued.cfg`: a refusal leaves the message queued |
| `AcceptedIsDeliveredOrRetried` | a body in flight ends held by the partner, or queued for another session | `fbb_forward_mark_on_send_live.cfg` |

The liveness properties hold under weak fairness of every action except
the faults.  TLC names a violated liveness property only as "Temporal
properties were violated", so each liveness variant checks the one
property it breaks (see
[quality-gates.md](../../stationd/design/quality-gates.md)).

`fbb_forward.cfg` checks all of them with three messages one way and two
the other, batches of two, a refusing filter, and up to two lost links,
two deferrals and two failed stores.  `fbb_forward_batches.cfg` does the
same with batches of one.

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
made without a BID is given `<number>_<BBS call>` as it is stored, and
the BID is recorded, as LinBPQ gives its own messages one when they are
made (`BBSUtilities.c` 6233).  When a store that holds messages without
a BID is opened, each is given one.  A stored message
(`message::Header`) therefore also holds a `Bid`, not an `Option`, and a
row read back without one is refused as corrupt.  A message this BBS
forwarded and is offered back is refused by its BID.

## Out of scope

The model leaves out:

- restart offsets (`!offset`, `A`), which ubbnode answers but never asks
  for;
- the body codecs;
- a wrong `F>` checksum and a proposal line that does not parse, either
  of which ends the session as a lost link does, once the partner's turn
  has served as the receipt;
- DIDADIT, MBL and ABTP;
- more than two BBSes, simultaneous sessions, call collisions and
  LinBPQ's TempBID `=`;
- routing;
- connect scripts, forward times, reverse calls and idle timers.

## The code

| Model | Code |
|---|---|
| `Call` | `stationd::forward::task` spawning `stationd::forward::session::run_forward_session`; the callee in `stationd::relay` (the SID and `>` greeting) or ubbnode's `Next::FbbRelay` into `urf::mail::forward::session::answer` |
| `ReadSid` | `urf::mail::session`'s `AwaitingSid::process_line` and `AwaitingPrompt::process_line`; `LinePhase::answering` |
| `TakeTurn` | `urf::mail::session`'s `our_turn`, `propose`, `Queue::next_batch` |
| `ReadProps` | `ReceivingProposals::process_line` and `confirmed`, `Transition::Decide` in `urf::mail::forward::session::run_phases`, stationd's `Forwarding::dispositions`, `Deciding::decide` |
| `ReadFs` | `AwaitingFs::process_line`, `partners_turn` |
| `ReadBody` | `ReceivingBlocks::process_data`, `FwdAction::StoreMessage` in `dispatch_fwd_actions` and `ForwardHandle::store`, which ends the session on a failed store, stationd's `Forwarding::receive_message` |
| `ReadFf`, `ReadFq` | `ReceivingProposals::process_line` |
| `Drain`, `HangUp`, `HangupTimeout` | `urf::mail::forward::session::hang_up` and `HANGUP_WAIT` |
| `LinkLost`, `ReadDisc` | `run_phases` on `Received::Reset`, `Lost` and `Closed` |
| settling as forwarded | `FwdAction::MarkForwarded`, `ForwardHandle::confirm_sent`, the store's `confirm_sent` |
| settling as refused | `FwdAction::MarkRefused` from `AwaitingFs::process_line`, `ForwardHandle::confirm_sent`, the store's `confirm_sent` |
