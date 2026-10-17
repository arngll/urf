# FBB forwarding model

Bead `usrv-6so.189.10`. [`docs/ubbnode/formal/fbb_forward.tla`](/docs/ubbnode/formal/fbb_forward.tla)
specifies the FBB forwarding exchange between two BBSes: the SID
exchange, proposal batches, the `FS` answers, the bodies, the turns,
`FF` and `FQ`, who hangs up, and lost links. It is written from the
protocol and from ubbnode's rulings, not from `mail::session`, so the code
can be checked against it. The specification and its configurations
carry an SPDX line only; this document is their prose.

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
- JNOS2 2.0q `fbbfwd.c`: a refused message is marked at once, since
  the partner "already told us no" (1076-1098); a deferred one is kept
  (1100-1140); the line after the bodies is the receipt (1149-1190);
  answering `FQ` with `FQ` was removed as incorrect (2517-2537).
- ubbnode: the partner's turn is the receipt, whoever reads `FQ` hangs up
  and whoever said it waits (`HANGUP_WAIT`; usrv-43f, usrv-3nw,
  usrv-qvp); what a session writes reaches the partner before its
  disconnect; [forward-session.md](forward-session.md).

F6FBB's text has the `FQ` sayer disconnect. ubbnode, LinBPQ ("BPQ will
close when it sees FQ", 297-300) and JNOS have the reader do it, and
the model follows ubbnode.

## State

Each BBS has a persistent queue of the messages it originated for its
partner (`queue`), the messages it settled as forwarded (`forwarded`)
or refused (`refused`), and the number of copies of each BID its store
holds (`held`). A session adds, for each side, its phase, the session's
copy of the queue not yet proposed (`pending`), the batch it proposed
(`batch`), the bodies it sent and holds no receipt for (`sent`), and
the bodies it expects (`expect`). Each direction of the link is an
in-order sequence of records (`chan`): `SID`, a proposal block, an `FS`
answer, a body, `FF`, `FQ`, or the disconnect. Counters bound the
faults: lost links, deferrals and failed stores. `fqSeen` and
`talkedAfterFq` record what `NothingAfterFq` needs.

A proposal block is one record: `FA`, `FB` and `FC` lines behave alike
for turns, receipts and settling, and the `F>` checksum is in
`mail::fbb::proposal`'s tests. The SIDs' agreement on B0, B1, B2 or
`FC` is the body codec's business and is taken as agreed. A body is
one record, since a partial body is never stored.

## Actions

- `Call(b)`: `b` calls with something queued. The callee sends its
  SID in its greeting; the caller says nothing yet.
- `ReadSid(b)`: the caller sends its SID and takes the first turn;
  the callee waits for proposals.
- A turn (`TakeTurn`): propose the next batch of up to `Batch` from
  `pending`, or say `FF` with nothing left.
- `ReadProps(b)`: the proposals are the receipt for `b`'s `sent`. `b`
  answers `-` for a BID it holds or its filters refuse, `+` or `=`
  otherwise (a deferral is the environment's choice, bounded); with
  anything accepted it expects the bodies, else it takes the turn.
- `ReadFs(b)`: send the accepted bodies; a `-` settles the message as
  refused, a `=` leaves it queued; the partner has the turn.
- `ReadBody(b)`: store the body, or fail to (bounded). A failed store
  ends the session without a receipt. After the last body `b` takes
  the turn.
- `ReadFf(b)`: the receipt; propose what is left, or say `FQ` and wait.
- `ReadFq(b)`: the receipt; hang up (`HangUp`).
- `Drain`, `HangupTimeout`, `ReadDisc`, `Ended`: the `FQ` sayer reads
  and drops what arrives until the partner closes, or closes itself when
  `HANGUP_WAIT` runs out; a side that reads the disconnect closes; with
  both closed the link is down.
- `LinkLost`: the link fails in any state (bounded). Everything in
  flight and every session variable is gone; the queues and stores are
  not.

## What must hold

The bead asks that "a message is marked forwarded only after the
partner accepted and received it" and that no BID is delivered twice.
The model separates two ways a message leaves the queue: *forwarded*,
which needs the partner's receipt, and *refused*, which needs the
partner's `-`. A refusal settles the message, as LinBPQ and JNOS do.

| Property | Statement | Seeded bug that breaks it |
|---|---|---|
| `ForwardedOnlyWhenReceived` | a forwarded message is held by the partner | `fbb_forward_mark_on_send.cfg`: marked when the body is sent, as before usrv-43f; `fbb_forward_store_error_receipt.cfg`: the receipt given after a failed store (usrv-6so.189.32) |
| `NoBidDeliveredTwice` | no store holds a BID twice | `fbb_forward_no_bid_check.cfg`: a held BID accepted again after a receipt was lost (usrv-6so.189.35) |
| `NoMessageLost` | a message is queued, held by the partner, or one its filters refuse | `fbb_forward_defer_settles.cfg`: `=` settled like `-` |
| `TurnsAgree` | never both directions carry a turn, and never both sides wait on nothing unless an `FQ` is being answered | `fbb_forward_proposer_takes_turn.cfg`: the proposer also takes the turn after an all-rejecting `FS`, as LinBPQ does only for RMS Express and PAT (466-472) |
| `NothingAfterFq` | nobody sends a turn after an `FQ` | `fbb_forward_fq_echo.cfg`: `FQ` answered with `FQ` |
| `EverySessionEnds` | a link that is up goes down | `fbb_forward_nobody_hangs_up.cfg`: the reader stays and the sayer has no timer |
| `EveryQueuedMessageSettles` | a queued message leaves the queue | `fbb_forward_reject_keeps_queued.cfg`: a refusal leaves the message queued, as ubbnode did before usrv-6so.189.31 |
| `AcceptedIsDeliveredOrRetried` | a body in flight ends held by the partner, or queued for another session | `fbb_forward_mark_on_send_live.cfg` |

The liveness properties hold under weak fairness of every action except
the faults. TLC names a violated liveness property only as "Temporal
properties were violated", so each liveness variant checks the one
property it breaks (see [quality-gates.md](../../stationd/design/quality-gates.md)).

`fbb_forward.cfg` checks all of them with three messages one way and
two the other, batches of two, a refusing filter, and up to two lost
links, two deferrals and two failed stores. `fbb_forward_batches.cfg`
does the same with batches of one.

## A proposal with no BID

`NoBidDeliveredTwice` needs every proposal checked by its BID, so every
proposal has one (usrv-6so.189.35, usrv-6so.189.37).  The BID is a
mandatory field of an FBB proposal:
LinBPQ ends the session with "Proposal format error" when the field is
missing (`FBBRoutines.c` 584-597) and checks every BID with
`DoWeWantIt` (617, 2101-2179); JNOS2 reads the BID by position
(`fbbfwd.c` 628) and checks every proposal with `msgidcheck` (1445).
Neither derives a key from the other fields, and none would do: the
sender, recipient, address and size of two different messages can
agree.  `proposal::Message` and `Proposal::Encapsulated` hold a `Bid`,
not an `Option`; ubbnode's parser refuses a proposal line short of its BID
field, and the session ends on it.  A new message (`message::New`)
made without a BID is given `<number>_<BBS call>` as it is stored, and
the BID is recorded, as LinBPQ gives its own messages one when they
are made (`BBSUtilities.c` 6233); a store that holds messages without
one gives each its BID when it opens (usrv-6so.201).  So a stored
message (`message::Header`) holds a `Bid`, not an `Option`, and a row
read back without one is refused as corrupt (usrv-6so.211).  A message
this BBS forwarded and is offered back is refused by its BID.

## Out of scope

Restart offsets (`!offset`, `A`), which ubbnode answers but never asks
for; the body codecs; the `F>` checksum and a proposal line that does
not parse (usrv-6so.189.38), either of which ends the session as a lost
link does once the partner's turn has served as the receipt; DIDADIT
(usrv-6so.189.33) and MBL (usrv-6so.189.34); more than two BBSes,
simultaneous sessions, call collisions and LinBPQ's TempBID `=`;
routing; connect scripts, forward times, reverse calls, idle timers and
ABTP.

## The code

| Model | Code |
|---|---|
| `Call` | `stationd::forward::task` spawning `stationd::forward::session::run_forward_session`; the callee in `stationd::relay` (the SID and `>` greeting) or ubbnode's `Next::FbbRelay` into `urf::mail::forward::session::answer` |
| `ReadSid` | `urf::mail::session`'s `AwaitingSid::process_line` and `AwaitingPrompt::process_line`; `LinePhase::answering` |
| `TakeTurn` | `mail::session::our_turn`, `propose`, `Queue::next_batch` |
| `ReadProps` | `ReceivingProposals::process_line` and `confirmed`, `Transition::Decide` in `urf::mail::forward::session::run_phases`, stationd's `Forwarding::dispositions`, `Deciding::decide` |
| `ReadFs` | `AwaitingFs::process_line`, `partners_turn` |
| `ReadBody` | `ReceivingBlocks::process_data`, `FwdAction::StoreMessage` in `dispatch_fwd_actions` and `ForwardHandle::store`, which ends the session on a failed store, stationd's `Forwarding::receive_message` |
| `ReadFf`, `ReadFq` | `ReceivingProposals::process_line` |
| `Drain`, `HangUp`, `HangupTimeout` | `urf::mail::forward::session::hang_up` and `HANGUP_WAIT` |
| `LinkLost`, `ReadDisc` | `run_phases` on `Received::Reset`, `Lost` and `Closed` |
| settling as forwarded | `FwdAction::MarkForwarded`, `ForwardHandle::confirm_sent`, the store's `confirm_sent` |
| settling as refused | `FwdAction::MarkRefused` from `AwaitingFs::process_line`, `ForwardHandle::confirm_sent`, the store's `confirm_sent` |
