# Forward Session Architecture

## Overview

A forward session exchanges messages with a remote BBS, a *partner*, in
the FBB forwarding protocol.  `messagesd` decides what each partner is
sent and keeps the queue
([messages](messages.md)), and other programs
carry the sessions.  `messagesd` starts `rfmsgsfwd` to call each partner on a
configurable schedule
([rfmsgsfwd](../../rfmsgsfwd/design/rfmsgsfwd.md)).  When a partner calls
us, the BBS session it reaches is a ubbnode process.  All of them ask
`messagesd` through `messagesd_client::forward::Handle`.  The code is in four layers:

1. **Forwarding** (`messagesd/src/forwarding.rs`) keeps the partners'
   configuration, and builds each transmit (TX) queue.  The **forward
   task** (`messagesd/src/forward.rs`) owns it, answers the requests one
   at a time, and starts `rfmsgsfwd` for each call.
2. **stationd** (`stationd/src/forward/`) keeps the partners' timers.
3. The **state machine** (`urf_forward::session`) is the protocol logic,
   with no I/O.
4. The **session runner** (`messagesd_client::forward::session`, and
   `rfmsgsfwd/src/session.rs` for the outgoing call and its connect
   script) does the async I/O and drives the state machine.

## File Locations

| Component        | Path                                      |
|------------------|-------------------------------------------|
| Forwarding and the queue | `messagesd/src/forwarding.rs`     |
| Forward task     | `messagesd/src/forward.rs`                |
| The forward task's own handle | `messagesd/src/forward/handle.rs` |
| The requests as served | `messagesd/src/service/forward.rs`  |
| The programs' handle | `messagesd/client/src/forward.rs` |
| Session runner   | `messagesd/client/src/forward/session.rs` |
| Partners' timers | `stationd/src/forward/timers.rs`          |
| The periodic requests | `stationd/src/forward/schedule.rs`   |
| Starting the program for a call | `messagesd/src/calls.rs`, `messagesd/src/calls/program.rs` |
| Outgoing call and connect script | `rfmsgsfwd/src/session.rs`, `rfmsgsfwd/src/script/` |
| State machine    | `forward/src/session.rs`                  |
| Receive over a session | `ubbnode/src/session/mode/fbb_relay.rs` |
| Receive over TCP | `relay/src/lib.rs`                        |

## Triggering Mechanism

### Timer-Based Scheduling

stationd runs a 60-second interval timer.  On each tick it asks
`messagesd` to route whatever has not been routed yet, and calls
`Timers::timer_tick(elapsed, now)`, which counts down the timer of each
enabled partner.  When a timer runs out it starts over from
`fwd_interval`, and the partner is returned as ready if `now` falls in
one of its `fwd_times`.  stationd then tells `messagesd` to run that
partner's queue.

On the same tick stationd reads packetd's route table and records how
many hops away each partner in the forwarding history is, where INP3 has
measured it and the number has changed.

### Housekeeping

stationd asks `messagesd` to run housekeeping at a configurable interval
(`maint.interval`).  `Forwarding::run_housekeeping` expires old
messages, purges killed ones and forgets old BIDs.

A personal message has one lifetime, which counts from when it was read, or
else from when it was forwarded, or else from when it was created.  Whether
it is queued for a partner makes no difference.  A message that expires is
killed, and if it is a personal message that was neither read, forwarded nor
delivered, its sender gets one non-delivery report from SYSTEM.  SYSTEM's own
messages (reports and sysop notices) expire without a report.  The expired
messages are killed and the reports stored in one transaction.  If it
fails, no message is killed and no report is sent, and the next run
starts over with the same messages.

A run has two steps, killing what has expired and removing what was killed
together with the old BIDs, and the second is done even if the first fails.
The sysop's report and the answer to `MAINT` say of each step what it did, or
that it was not done and why.  A step that failed is never given as a count
of zero.

A message's age counts from times that the station itself recorded, never
from a date its sender gave.  A message that is newer than the present
time therefore means that the station's clock has gone back, as it does
on a machine without a battery clock until the network sets the time.
Housekeeping keeps such a message.  It expires like any other once the
clock has passed the end of its lifetime.

### Requests to the Forward Task

The rest of what the forward task does, it does when it is asked.  Each
of these requests is a method of the handle by which a program asks
([ForwardHandle Interface](#forwardhandle-interface)):

- `receive_message`: store an inbound forwarded message.
- `decide`: decide which of a partner's proposals to accept.
- `route_pending`: route the messages not yet considered.
- `confirm_sent`: mark a message as delivered to a partner.
- `run_housekeeping`: run housekeeping now.
- `forward_now`: call a partner at once, for the sysop's `FWD <partner>
  NOW`.  This ignores the partner's interval, queue and enabled flag, as
  LinBPQ's menu command does (`StartForwarding`, `BBSUtilities.c`
  7770-7800), but does nothing if a session to the partner is still
  running.  A timer tick or a new message does not start a second one
  either.
- `queue_for`: queue messages for a partner by hand, for the sysop's `FWD
  <partner> SEND <msglist>`.  A message that no session would send is not
  queued, and the answer has the reason.  The store decides this
  (`unsendable_to_partner` in `messagesd/src/store/message/handle.rs`), and
  uses the same function to choose what a session is given to send, so a
  message that is accepted here is one that a session will offer.
- `reroute`: route again every message routed and not yet sent, for the
  sysop's `REROUTEMSGS`.
- `run_queue`: a partner's timer has run out.  The partner is called if
  something can be sent to it or a reverse call is due.
- `tx_queue`: give a session the messages waiting for its partner.
- `stop_forwarding`: call no partner from now on.  stationd sends it as
  the station shuts down.  Messages are still routed and queued, and a
  session that has begun goes on.
- `reached`, `session_ended`: what a session reports back.
- `offer`, `partners`, `partner`: what the BBS and the
  admin pages ask about partners.

## Connection Flow

`messagesd` decides that a partner is to be called, for one of three
reasons: the partner's timer ran out and something can be sent or a
reverse call is due; a message arrived for a partner that has `send_new`;
or the sysop typed `FWD <partner> NOW`.  It places the call by starting
`rfmsgsfwd <partner>` itself, so it is the one program that knows whether
a partner is being called.  stationd keeps the timers and nothing else of
forwarding.

```
stationd: timer tick fires
  ↓
timers.timer_tick(elapsed, now) → ready partners
  ↓
For each ready partner: run_queue(partner)
  ↓
messagesd: nothing queued and no reverse call due → skip
           otherwise → call the partner
  ├─ the station is stopping → failed, for that reason
  ├─ a program for the partner is still running → already forwarding
  └─ else start `rfmsgsfwd <partner>`
       ├─ it runs → started
       └─ it cannot be started → failed, with the reason
  ↓
rfmsgsfwd:
  ├─ a block with `abtp` → abtp::session(...)
  └─ else session::session(...)
```

What happens is the same for each of the three reasons.  The forward task
owns a `Calls` (`messagesd/src/calls.rs`), which has the program that is
running for each partner, and asks it to call the partner.  The sysop's
`FWD <partner> NOW` is told the answer directly, since it is `messagesd`
that the BBS asked.

The history of a partner has only what a session reports about it (see
"Whose Failure It Is").  When a program could not be started, failed or was
killed, `messagesd` logs that and records nothing.  The messages are still
queued, and the partner can be called again.

`rfmsgsfwd` needs two things that a program which stationd starts is
given, and `messagesd` passes both of them on
([rfmsgsfwd](../../rfmsgsfwd/design/rfmsgsfwd.md)):

- The station's address and the partner's block of the configuration.
  Both are in the stanza that `messagesd` reads.
- A station socket, on which the program finds `messagesd` and packetd.
  `messagesd` makes one for each program and answers `Lookup` on it for
  those two services, with the code by which stationd does the same
  (`stationd_session::command`).

The program finds packetd itself and has a client of its own there.
`messagesd` does not ask whether packetd is up before it starts one.  A
program that does not reach packetd ends without having called, and that
is a failure of our own (see "Whose Failure It Is").

After `stop_forwarding`, which is not undone while `messagesd` runs, no
program is started.  A partner's queue is run without a call, and `FWD
<partner> NOW` is told that the call failed because the station is
shutting down.  A program that is running goes on ([messages](messages.md)).

When `messagesd` is quiesced or told to stop, it ends the programs that
still run, and it answers their requests until they are gone.  Each gets
SIGTERM, on which it disconnects from its partner in order, and is killed
if it is still there five seconds later.  In that time a program confirms
the messages whose receipts it has, and reports its forward if the session
was already completed.  A `messagesd` that is being quiesced refuses
requests only after that ([messages](messages.md)).  When `messagesd` is
killed or crashes, the station sockets of its programs close, and each
program stops by itself in the same way
([rfmsgsfwd](../../rfmsgsfwd/design/rfmsgsfwd.md)).

### Session Startup

1. The station to call is the partner's id, or the first `C call` of
   its connect script
2. `fwd.tx_queue(partner)`, the messages to send
3. `packet.connect(endpoint)` → `Established { circuit, .. }`
4. Run the connect script, if any, on the circuit
5. `AwaitingSid::new_outgoing(&partner, tx_queue)`
6. Enter the event loop, beginning with whatever arrived behind the
   script's last line.  A node may send its connected line and the
   partner's SID in one packet, so the SID may already be there.  We send
   our SID only after the partner has sent its SID and prompt.

## TX Queue

`forwarding.build_tx_queue(remote, store)` reads the messages pending
for the partner from the message store and makes a `TxEntry` of each:

- **proposal**: the FBB metadata (type, addresses, size, BID)
- **msg_id**: the local database ID, for confirmation
- **body**: the stored body, headed by this BBS's R: line
  ([r-lines](r-lines.md))
- **created**: the timestamp
- **subject**: the title of the message, and the subject in the B2 EM
  container and the ABTP envelope.  It cannot have a line break or a NUL
  in it, and nor can an attachment's name ([messages](messages.md))
- **attachments**: the message's files, which go in the B2 EM container
  and in the ABTP envelope.  No other way of sending a body carries them
  (see "Messages with Files")

A connect script that completes returns `ScriptFlags`, which may change
the session.  `msg_filter` limits which message types are sent,
`text_forwarding` makes the session MBL text mode, and `idle_time`
limits how long the partner may be quiet (see "When a Partner Is Quiet").
The default is 900 seconds, LinBPQ's BBSIDLETIME (`BBSUtilities.c` 64,
9166), so that a partner that stops talking does not hold the link for
ever.  The relay port allows a partner that it answers the same time, and
both take the time from `urf_forward::fbb::BBS_IDLE_TIME`.

### Messages with Files

B0, B1, DIDADIT and MBL text carry a body and nothing beside it.  A
message sent that way without its files would be marked as forwarded, and
neither the addressee nor the sender would learn that something was
missing.  A message that has files is therefore not offered in such a
session.  It stays in the partner's queue, and goes in the first session
with that partner that speaks B2 or ABTP.

A partner that must get files has `allow_b2 #true` in its block, and the
session agrees on B2 if the partner offers B2 too.  Two stations that both
offer DIDADIT always agree on it, even when both offer B2 as well, and
DIDADIT carries neither the files of a message nor its subject.  Our station
therefore offers DIDADIT only to a partner whose block has
`allow_didadit #true`.  Two stations that run our software use B0, B1 or B2,
which carry the subject, unless both have turned DIDADIT on for each other.

The rule is applied once, when the two SIDs have settled how bodies are
sent and before anything is proposed.  The session asks what was agreed
whether it carries files, and if it does not, takes the messages that
have files out of its own copy of the queue
(`Queue::leave_what_cannot_go_by` in `forward/src/session.rs`).  What
follows, from the size of a batch to whether there is anything left to
propose, then needs no special case.  The runner is given a `LeaveQueued`
for each such message.  It logs a warning that names the partner and the
message, and leaves the message out of the `Ledger`, so that the session
does not count for or against the partner in the history of the message's
destination.

A partner for which nothing else is queued is still called on its
interval, because only the session can find out what the partner takes.

## ForwardHandle Interface

`messagesd_client::forward::Handle`, which the session code imports as
`ForwardHandle`, is how a program asks the forward task for something.
`messagesd_client::Client::forward` makes one, and a clone of it asks
over the same connection.  A program needs no list of the partners to
ask about them, because `messagesd` has their configuration.  What a
session that answers a partner needs from it, which is our SID, how long
to wait for the partner's and the partner's `max_fbb_block_size`, comes
in the `Offer`.  Each method makes one request of `messagesd`'s
`Forward` service, except `stop_forwarding`, which is a request of
`Control`, and returns what the service replied.  A request that is not
answered within thirty seconds fails, except that housekeeping may take
as long as it needs.  A failure is a `messagesd_client::Error`, the same
as from the handles to the message store and to the forwarding history.
`receive_message` and `store` fail with a `Rejection` instead, which
says whether the message was refused, and why, or whether `messagesd`
could not be asked or could not store it.

Inside `messagesd` the service passes each request to the forward task
through a handle of the task's own (`messagesd/src/forward/handle.rs`),
which has a method for each request and sends it down the channel that the
task reads.  The task answers in the terms of the stores and of routing,
and `messagesd/src/status.rs` turns its errors into gRPC statuses.  The
tests of other programs ask a `messagesd` that is served inside the test
(`messagesd::test_util::served`), with its stores in memory.

`receive_message(delivery)`, `route_pending()`, `confirm_sent(msg_id,
remote)`, `run_housekeeping()`, `run_queue(remote)`, `stop_forwarding()`,
 `reached(remote)`, `session_ended(remote,
messages, outcome)` and `offer(remote)` do what is said of them above.
A station is a partner (`is_partner(remote)`) if it has an offer.  Of the
rest:

- `decide(proposals)`: a BID the store knows is declined, and one
  it cannot check is deferred (`Forwarding::decide`).  An `FA` or
  `FB` proposal that the mail filters would reject is declined too
  ([mail-filters](mail-filters.md)), and so is one whose sender or
  addressee has a name that a message may not have
  ([messages](messages.md)).  The answer to each proposal is a
  `Decision`, which says whether the BID or the filters declined it.  An
  `FS` line has a `-` for both, but a BBS that answers a send line says
  which it was.
- `forward_now(remote)`: started, already forwarding, not a partner, or
  failed and why.
- `queue_for(remote, msg_ids)`: a result per message, or that there is
  no such partner.
- `tx_queue(remote)`: the `TxEntry` of each message waiting for the
  partner.
- `reroute()`: how many messages were routed again.
- `partners()`, `partner(remote)`: each partner's address and how many
  messages wait for it.  `webd` shows a partner's configuration from its
  own copy of the station's.

## State Machine

`urf_forward::session` models the FBB forwarding protocol as typestate
phases.  [fbb-forward-model.md](../../forward/design/fbb-forward-model.md) specifies the
exchange between two BBSes in TLA+.

### Phases

- `AwaitingSid`: as the caller, we send nothing until the partner's SID
  line, which ends the phase.  Lines before it are the partner's
  greeting.  The messages that cannot go in the session leave its queue
  here.
- `AwaitingPrompt`: the partner's SID has settled how bodies are sent,
  and we wait for its prompt, a line that ends with `>`.  We answer the
  prompt with our SID and our first turn, as LinBPQ's caller
  (`ProcessBBSConnectScript`, BBSUtilities.c) and JNOS2's (`ISPROMPT`,
  forward.c) do.  To an MBL partner we send the SID alone, and our turn
  begins at the prompt that answers it (`SendingMbl`).  A SID sent on connecting would reach a BBS before its
  greeting, and LinBPQ 6.0.25.39 faults on it in `ProcessLine`
  (BBSUtilities.c).
- `AwaitingFs`: we wait for the partner's `FS` line for a batch.  A
  batch ends at five proposals (LinBPQ `FBBHeaders[5]`), or with the
  message whose body takes it past the partner's `max_fbb_block_size`,
  as LinBPQ's ends past `MaxFBBBlockSize`.  A message larger than that
  therefore goes alone.  Accepted bodies are encoded inline (FBB binary)
  or handed to `SendingDidadit` (DIDADIT).  The rest of the queue waits
  here for our next turn.  An `FS` line that we cannot read, or a command
  other than `FS`, ends the session (see "A Session That Fails").
- `ReceivingProposals`: the partner's turn, in which it sends
  `FA`/`FB`/`FC` lines and then `F>`, or else `FF` or `FQ`.  The first of
  these is the receipt for the bodies we sent (`MarkForwarded`).  The
  checksum in the `F>` trailer must cancel the byte sum of the proposal
  lines with their CRs (`proposal::Checksum`, LinBPQ's rule).  The sum
  is over the octets that the partner sent, so an `fbb::Line` keeps those
  as they came, and gives the fields' reader the same octets without the
  space at either end.  A sum that does not cancel ends the session, and
  so do a proposal without the fields of one, a size that is not a number
  and an `FS` line, which is no answer to anything here.  A line that has
  the fields but names a message type, a sender, an addressee, an `@BBS`
  or a BID that is not one is a proposal that we refuse.  We also refuse
  one that states a size over 10 MiB, which is the most that the store
  takes; of the two sizes in an `FC` line, either may be the one that is
  too large.  The fields are
  octets, and one that is not ASCII is part of a name like any other
  ([octets](../../design/octets.md)).  The line of a refused proposal
  counts in the checksum like any other.  Ending the session for it would leave the
  partner without an answer, and it would offer the same message first in
  every later session, so that nothing behind it ever arrived.
- `Deciding`: the proposals are in, and the session runner calls
  `decide(dispositions)` with an answer to each of `proposals()`.  Those
  are the proposals that we have not refused already, so `messagesd` is
  never asked about the others.  `decide` sends `FS`, with a `-` in the
  place of each proposal already refused, and expects bodies for what
  was accepted, or takes our turn when nothing was.
- `ReceivingBlocks`: we receive the bodies for the proposals we
  accepted, in FBB binary.
- `ReceivingDidadit`: the same by DIDADIT block transfer.
- `SendingDidadit`: we send our accepted bodies by DIDADIT block
  transfer.  After the last body the partner has the turn, as after FBB
  bodies, and its next line is the receipt.  Bytes left unread after the
  last block go back to the line phase.
- `SendingMbl`: we send our messages to an MBL partner as text, one at
  each prompt.  The first of these prompts is the one that the partner
  sends after our SID.  LinBPQ answers a SID without `F` with a line that
  is `>` alone, and only then reads commands.  If we sent a send line
  with the SID, we would take that `>` for the answer to the send line,
  and the title and the body would be on their way before the partner
  could refuse the message.  At a prompt we begin with the send line, for
  example
  `SB WANT @ USA < W8AAA $1029_N0XYZ`, which names the sender after `<`,
  as an `FB` proposal names it, and the BID after `$`.  Without the
  sender the partner would take the message as written by our station,
  and without the BID it could not refuse a message that it already has.
  We then wait for the partner's answer, because after a refusal it is
  back at its prompt and would run a title and a body as commands.  The
  first word of the answer, in capitals or not, says what it is.  `OK` is leave
  to go on, and it is what LinBPQ and JNOS2 both say to a BBS whose message
  they take.  We then send the title, the body and the end mark together.
  The body does not wait for another line, because the partner has nothing
  left to refuse.  `NO` is a refusal.  LinBPQ says `NO - BID` when it has
  the BID, `NO - REJECTED` when a filter refuses the message and
  `NO - BULLS NOT ACCEPTED` when it takes no bulletins, and JNOS2 says `NO -`
  and its reason.  A refusal settles the message as a `-` in an `FS` line
  does (`MarkRefused`), and the next message waits for the prompt that
  follows it.  Any other line is an answer that we cannot read, such as an
  error or the request for a title that a partner sends to a caller it does
  not take for a BBS.  The session then ends (see "A Session That Fails"),
  no text is sent, and the message stays queued.  After the text, the first
  line that ends with `>` is the partner's prompt and the receipt, and a
  line before it is passed over.

  The end mark is `/EX` or a Ctrl-Z, as the partner's configuration
  says.  The title is the one that the FBB transfer header has, which is
  the subject, or the BID when the message has no subject.  A partner
  takes the end mark only on a line of its own, so a body that does not
  end with a line end is given one.  An end mark in the body itself would
  end the message early, and the partner would run the rest as commands
  from this station.  A line of the body that is `/EX` alone, in any case
  and with or without spaces around it, is therefore sent with a `>` in
  front, and a Ctrl-Z in the body is left out.  A space in front would
  not do: a station that trims a line before it compares it, as our own
  BBS does, would still take it for the end mark.  Both are done
  whichever end mark the partner uses.  At the prompt after the last
  message we say `B` and disconnect.

The two DIDADIT phases share one driver, which turns what the DIDADIT
session sends and how it fails into the session's actions, and hands
each side only its own events.

Our turn comes after the partner's bodies, after we reject all of its
proposals, and after its `FF`, as in LinBPQ (FBBRoutines.c,
`FBBDoForward` call sites).  If we have more to send we propose the next
batch.  If not, we send `FF` after bodies and `FQ` after the partner's
`FF`.  When the partner sends `FQ`, what is still queued waits for
another session.

### A Session That Fails

A session that fails ends at once, and the partner is told why.  It fails
when the partner sends something that the phase cannot read, because we
then no longer know what the partner takes the state of the session to be.
We do not wait for the partner to say it again, because it does not know
that we could not read it, and both sides would then wait until the idle
time.  It also fails when we cannot go on ourselves: the two SIDs agree on
no way to send a body, a body does not compress, or the partner asks for a
body from an offset that the body does not have.

`session::failed` is the one place that ends a session in this way, from
the partner's SID on and whether we called or answered.  It sends the
partner a line that begins with `***` and gives the reason, reports the
same error to the runner, and disconnects.  DIDADIT has a notice of its
own, the ERR block, which its session sends in place of that line.

What does not end cannot be read either, and holding it would let a
partner fill our memory.  `take_line` takes a line of at most 1024 octets,
and `transfer::decode` a body of at most 10 MiB, which is the limit in
the store.  A connect script reads the partner's lines with the same
`take_line`, and a line that is too long fails the script.

`proposal::Command` tells the protocol's lines from the others by their
first two characters, in either case.  A line that is none of the
protocol's commands is text for a person, such as a prompt, a greeting or
a comment that begins with `;`, and is passed over.

A proposal that can be read and that we do not want is different.  The
partner gets a `-` for that proposal alone, and the session goes on.

### Bodies

The two SIDs decide how a body is written, as in LinBPQ's `Parse_SID`
(BBSUtilities.c), and `AwaitingSid` records the outcome as a `Transfer`.
The first of these that applies is used:

- Both offer `D`: `Transfer::Didadit`, bodies sent as they are.
- Both offer `2`: B2.  The message goes in a B2 `EM` container,
  proposed with `FC EM`, and the container is LZHUF-compressed with a
  CRC-16 in front.
- Both offer `B` and `1`: B1, the body LZHUF-compressed with a CRC-16
  in front.
- Both offer `B`: B0, the body LZHUF-compressed behind its four-byte
  length.
- None of these, but we called the partner and it is configured for MBL,
  or its connect script says `TEXTFORWARDING`: the messages are sent as
  text (`SendingMbl`), and nothing is received.
- None of these, but the partner called our BBS: the partner may forward
  as text ([below](#receiving-text)).
- Otherwise the session ends with `the partner's SID offers no
  compressed forwarding`.  LinBPQ no longer accepts uncompressed
  blocked forwarding either.

`urf_forward::fbb::bodies::Bodies` packs a body to send and unpacks one
received.  `urf_forward::fbb::lzhuf` is the codec, byte-compatible with
LinBPQ's `LZHUF.c`.  `propose` packs each message of a batch once, so
the `FC` sizes are known when the proposal is written, and `AwaitingFs`
holds the batch as the bytes that go on the wire.

Our SID is an offer made to one partner (`SidFlags::offered_to`), as
LinBPQ's is (BBSUtilities.c, the `BBSSID` sends).  It always has `H`.
It has `F` and `B` for every partner except one configured for MBL,
since the only blocked forwarding we support is compressed.  It has `1`
when the partner's `forward_remote` block says `allow_b1`, `2` when it
says `allow_b2`, and `D` when it says `allow_didadit`, whether we call or
answer.  A caller that no block names is offered `FHB`.
`ForwardHandle::offer` gives the offer for a callsign.

We answer blocked forwarding in two places: on the relay port, and when a
partner responds to the BBS welcome with its SID.  Both greet with the offer and agree on
bodies in `LinePhase::answering`.  They then run the same state machine
from the partner's turn (`messagesd_client::forward::session::answer`), so they
take the partner's mail and then propose what is queued for it.  The
session is given the offer that `ForwardHandle::offer` returned, and not
only our SID, because the offer also says that the caller is a partner.
Without one, the session takes the caller's mail and proposes nothing,
even if something is queued for the callsign.  The BBS passes the offer
and the caller's SID on in `Next::FbbRelay`.  It asks for an offer only if
the caller is believed ([users](../../userd/design/users.md), "Who may
send mail to the Internet").

The offer is open for the partner's `con_timeout` seconds, or 120 for a
caller that no block names (`sid::Offer`).  A caller that has sent
nothing by then is disconnected.  The BBS applies the limit to the
caller's first line, and the relay to its SID.  LinBPQ's
`SIDResponseTimer` does the same from `ConTimeout`.  The relay passes over
the lines that come before the SID, whatever octets are in them.

### Receiving Text

A partner that calls our BBS may forward its messages as MBL text.  The
BBS takes a caller for a partner as it does for blocked forwarding, by the
offer that it asked for when the session began, so the caller has been
believed.  A partner's SID that agrees with ours on no way to transfer a
body (`session::can_transfer`) leaves the partner at the BBS prompt, where
it gives a send line for each message.

`urf_forward::mbl::parse_send_line` reads the line, which must name the
sender after `<` and the BID after `$`.  A person may be logged in under a
partner's callsign, so what the line carries tells the two apart, and not
who the caller is.  From a partner, a line whose first word is `S`, `SP`,
`SB` or `ST` is a send line if it has a `<` or a `$` in it.  LinBPQ and our
own `mbl::send_line` always write both.  A line with neither is the `SEND`
command, which begins a message from the callsign that is logged in.  A
line with only one of them can only be a send line that went wrong,
because `SEND` takes neither, and it is refused.  The recipient ends at
the first space or mark, so a partner may join the BBS to it, as in
`SP VK2DOT@N7LEM`.  If the BBS cannot take the line, it answers with one
line that says why, prompts again and stores nothing:

| Answer | What is wrong with the line |
|---|---|
| `NO - MISSING SENDER` | It has no `<`, or nothing after it |
| `NO - MISSING BID` | It has no `$`, or nothing after it |
| `NO - MISSING BBS` | Nothing follows `@` |
| `NO - MISSING RECIPIENT` | A mark follows the first word, with no name before it |
| `NO - INVALID SENDER`, `BID`, `RECIPIENT` or `BBS` | What the line gives there cannot be such a name.  A BID, for example, has at most 12 octets |
| `NO - EXTRA WORD` | It has a word that none of `<`, `@` and `$` marks |

The answer begins with `NO` because a sender takes most other answers as
leave to send the title and the body, which the BBS would then run as
commands.  The words after `NO -` do not begin with `BID`, which would say
that we have the message.  LinBPQ reads only the first letter of the
answer.  It counts the message as forwarded, so a message refused in this
way is not offered again.

The send line of a caller who is not a partner is an ordinary `SEND`
command.  `SEND` refuses `< from`, because otherwise any user could write a
message in another station's name.

The BBS asks `ForwardHandle::decide` about the message before the partner
sends it, and answers `OK`, `NO - BID` when we have the BID, or
`NO - REJECTED` when the filters refuse the message.  The answer is `OK`
and not a request for the title, because LinBPQ sends the title and the
body only after an answer that begins with `O`.  A send line does not say
how long the message is, so a filter on the length can refuse it only
after the body has come.  After `OK` the first line is the title, and the
body follows until `/EX` or a Ctrl-Z.  `/ABORT` is a line of the body like
any other.  `ForwardHandle::store` stores the message as it stores one
that came in blocks, with the partner's sender and BID.

The partner takes the next prompt as our receipt.  If the message was not
stored, or if `messagesd` could not say whether we have the BID, the BBS
therefore disconnects without a prompt, and the partner keeps the message.
It does the same when the title is longer than 4096 bytes or the body is
larger than 1 MiB.  A line of the body may be as long as the body.

LinBPQ says `F>` at the prompt when it has nothing more to send, which
asks for our messages in turn.  We send our mail as text only when we
call, so the BBS disconnects.

### Interface

```rust
AwaitingSid::new_outgoing(partner: &ForwardRemoteConfig, tx_queue: Vec<TxEntry>) -> AwaitingSid
LinePhase::answering(ours: SidFlags, theirs: SidFlags, tx_queue: Vec<TxEntry>, partner: Option<&ForwardRemoteConfig>) -> Result<(Vec<FwdAction>, LinePhase), Error>
LinePhase::process_line(self, line: &fbb::Line) -> (Vec<FwdAction>, Transition)
BinaryPhase::process_data(self, buf: &mut Vec<u8>) -> (Vec<FwdAction>, Transition)
Deciding::proposals(&self) -> impl Iterator<Item = &Proposal>
Deciding::decide(self, dispositions: Vec<Disposition>) -> (Vec<FwdAction>, Transition)

enum Transition { Line(LinePhase), Binary(BinaryPhase), Decide(Deciding), Done(End) }
enum End { Disconnect, PartnerDisconnects }
```

The runner owns one receive buffer, which starts with what the caller
already received from the partner.  A line phase removes lines from the
front of it.  A binary phase removes the frames it understands and
leaves the rest, so a line from the partner that arrives in the same
chunk as the last body is still there for the line phase.  A frame split
across chunks waits there until the rest arrives.

### Actions

```rust
pub enum FwdAction {
    Send(Vec<u8>),
    StoreMessage(Delivery),
    MarkForwarded { msg_id },
    MarkRefused { msg_id },
    Deferred { msg_id },
    LeaveQueued { msg_id },
    Error(session::Error),
}
```

## Session Event Loop

The session runner (`messagesd_client::forward::session::run_phases`) reads the
circuit and dispatches to the current phase:

- `Received::Data` is appended to the buffer, and the phase runs until
  it needs more input.
- `Received::Reset`, `Received::Lost`, `Received::Closed`, or hearing
  nothing for the idle time, ends the session with an error that carries
  the reason, a `messagesd_client::forward::Gone`.  The connect script
  and the ABTP runners read the circuit in the same way (`Gone::heard`).
- The runner reads and writes through a `Link`, and either may fail with
  a `Gone` of the link's own.  The runner itself has no time limit.  The
  link says when the partner has gone quiet, because it knows what carries
  the session and so whether our output is still going out (see "When a
  Partner Is Quiet").
- On `Transition::Decide(deciding)` the runner calls
  `fwd.decide(...)`, then `deciding.decide(...)`, before it reads
  more.
- On `Transition::Done(end)` it returns `end`, which says how the session
  is to be hung up.

`messagesd_client::forward::session::finish` ends the session, whether
we called or answered.  It takes the result of the session's steps, and
that result is an error if a connect script failed or the two SIDs allow
no compressed forwarding.  If it is not an error, `finish` enters in the
session's `Ledger` that the session was completed.  It then calls
`hang_up`, which disconnects, after waiting up to `HANGUP_WAIT` for the
partner to close if `end` is `PartnerDisconnects`.  The caller of `finish`
closes the `Ledger` afterwards.

The `Ledger` knows whether the session was completed before `finish` waits,
so the wait can be cut short at any moment and nothing is lost.
`rfmsgsfwd` runs the session and `finish` together and drops both when it
is told to stop.  A program that is stopped while it waits for the partner
to hang up therefore reports the forward as delivered.

The `Ledger` has the messages that the partner has answered for and
`messagesd` has not yet confirmed.  The runner enters every receipt in it
as soon as it has read the partner's line, before it sends or asks
anything.  It then asks `messagesd` once to confirm each message that is in
the `Ledger`.  Those that `messagesd` confirms leave it.  One that it does
not, because its store failed or it did not answer, is logged and stays
until the next receipt or the end of the session, and does not keep the
others from being confirmed.  Closing the `Ledger` asks a last time for the
confirmations that are missing, and then reports how the session ended,
even if some are missing still.  How the session went is a fact about the
partner, and the history from which `autofwd` chooses partners needs it
whether or not a message has left our queue.  `rfmsgsfwd` closes it in the
same way when the call fails and when it is told to stop during a session
([rfmsgsfwd](../../rfmsgsfwd/design/rfmsgsfwd.md)), so a receipt is not
lost because the session ended while `messagesd` was being asked.
Confirming a message a second time changes nothing.

Only `Transition::Done` without an error is the end of the protocol: one
side said `FQ`, or an MBL session said `B`.  The `Ledger` then
reports to `messagesd` that the forward was delivered, for the messages
that the partner accepted, refused or deferred, and reports nothing if
there were none.  A session that the partner or the way to it cut off is
reported as failed for all that were queued, even if the partner had
taken some of the messages, because the history from which `autofwd`
chooses partners must not favor a partner that hangs up
([mail-routing](mail-routing.md)).  The messages it did take were
confirmed one by one and are not sent again.  The program's log says
what cut the session off.

The runner carries out each action through a handle:

- `Send(data)` goes to the circuit.
- `StoreMessage` calls `fwd.store(...)`, which the ABTP answerer uses
  too.  The session goes on if the message was stored, if the store
  already holds its BID, or if the filters refuse it, because each
  settles the message.  It ends if the store fails.
- `MarkForwarded` has the `Ledger` confirm the message
  (`fwd.confirm_sent(msg_id, remote)`).
- `MarkRefused` does so too, but is not counted in the session's delivered
  bytes.
- `Deferred` changes nothing in the queue.  The `Ledger` notes that the
  partner has answered for the message.
- `LeaveQueued` logs a warning, and the message is left out of what the
  session reports (see "Messages with Files").
- `Error` becomes the runner's own `Error`, and the session ends.

### Whose Failure It Is

The history is there to choose the partner that carries mail best, so a
fault of our own station must not count against a partner.  The `Ledger`
decides this for every session, whether we called the partner or it called
us.  It is told either that the session was completed or why it failed, and
each error says whether the fault is ours (`Failure::is_ours` in
`messagesd/client/src/forward/session.rs`).  A session that failed for a
reason of ours, or that was stopped before it had ended, reports nothing.

These are ours:

- `messagesd` does not answer, or its store refuses or fails.
- packetd is not configured or is out of reach, or it does not place the
  call for a reason of its own, such as a link to the partner that is
  up already.
- packetd ends the circuit because it is stopping or has failed.
- The connect script does not run because of a `TIMES` band or because
  `INTERLOCK` finds the port busy.

These are the partner's, or belong to the way to it:

- The call is refused or times out, there is no route, or the port or the
  link beneath the circuit is down.
- The partner falls silent, hangs up, resets the link, or breaks the
  protocol.
- Its part of the ABTP handshake fails.
- The connect script hears that a call failed, or hears nothing in time.

A `Link` says that the partner hung up unless it knows better.  Only
`CircuitLink` has the reason that packetd gives.  The links of `ubbnode`
and `relay` see that the connection has closed and not why.

## When a Partner Is Quiet

A partner may stop talking, and it may also stop reading, as a station does
that answers RNR for ever.  Neither may hold the session for good, but a
partner that is still receiving a long message over a slow link must be
waited for.  Each `Link` applies this rule to its reads and its writes, as
far as it can know what has become of our output.

- `CircuitLink` is the link of `rfmsgsfwd`, over a circuit from packetd.
  The circuit's figures show whether output is moving
  (`urf::circuit::Output`), so a read's silence is counted from when our
  output has gone out, and a write fails when nothing has moved for the idle
  time.  `CircuitLink::hang_up` waits for the circuit to close by the same
  rule, and then aborts it, so that packetd discards what the partner has
  not taken and closes the circuit at once.
- The link of a `ubbnode` session follows the session's idle limit, which
  uses the same `Output`
  ([session-modes](../../ubbnode/design/session-modes.md)).
- The link of `relay` is a TCP connection, which tells nothing about what
  the partner has received.  A read may wait for the idle time, and it
  begins after our last write has ended.  A write fails when the connection
  has taken nothing more for that time.

A session that a link ends in this way is reported as failed, and the
messages the partner had not acknowledged stay queued.

## Message Confirmation Flow

1. The state machine receives the partner's "FS" (accept/reject) for a
   proposal and sends the accepted bodies.  A refused proposal (`-`)
   settles its message at once with `FwdAction::MarkRefused { msg_id }`,
   as LinBPQ (FBBRoutines.c:335-376) and JNOS2 (fbbfwd.c:1076-1098) do,
   so the message leaves the partner's queue and is not reported
   undelivered.  A deferred one (`=`) stays queued.
2. The partner's next line (its proposals, `FF` or `FQ`) is the receipt,
   and the state machine emits `FwdAction::MarkForwarded { msg_id }` for
   each body sent.
3. The session runner enters the message in the `Ledger`, which calls
   `fwd.confirm_sent(msg_id, remote)`.
4. The forward task is asked to confirm the message, and calls
   `messages.confirm_sent(msg_id, &remote, now)`, which updates the
   store.

In MBL text mode the receipt for a message is the partner's next prompt
after it, and the message is marked forwarded then, not when it is sent.
A message whose send line the partner answers with `NO` is settled by that
answer, with `MarkRefused`.

## Connect Script Support

A partner may have a connect script, a list of BBS commands that runs
before the FBB session.  A parsed `Script` starts into a `Running`
typestate: awaiting a line, paused, interlocked, done, retry, or failed.
Each state has only the transition it can take, so the runner sends what
it is given and answers only what the script waits for.  A failure or a
timeout aborts the session.

After a `C` line the script waits for a line that says the call connected.
The station that places the call sends that line, and it may first send a
greeting of its own.  JNOS's mailbox, for example, greets a caller with a
SID.  A SID that arrives during this wait is therefore not taken for the
partner's, and the script goes on waiting.  A line sent as typed, such as
the `BBS` that starts a node's BBS, may instead be answered by the
partner's SID with no connected line before it, so there a SID answers the
line as a connected line does.  If nothing is left in the script to wait
for, the session begins with that SID.

The keywords are LinBPQ's:

- `TIMES hhmm hhmm` skips the session outside the band.
- The first `C call` is the station the session calls.  It names only the
  station, because the port and the digipeaters are the partner's own
  configuration, and a script whose first `C` has more than a callsign
  after it fails before any call is placed.  Each later one is sent as a
  line and answered by the far end.  All that follows the `C` is sent as
  it is written, so that `C 2 W1AW` asks a node to call from its port 2,
  and `C vhf0 W1AW` from a port whose name has lower-case letters.
- `ELSE DELAY n` waits `n` seconds after an error line (BUSY, FAILURE,
  and the like) and starts the script over.
- `PAUSE n` waits `n` seconds.  It still reads the link, so a hang-up
  during the pause ends the script at once.
- `MSGTYPE B P T` limits what is sent.  An `R` is accepted, but the
  session gives the partner the turn regardless.
- `SKIPCON` sends the next `C` without waiting for its answer.
- `SKIPPROMPT` sends any other line without waiting.
- `TEXTFORWARDING` makes the session MBL text mode.
- `INTERLOCK n` aborts when packetd has a circuit up on port `n`, or
  does not answer when it is asked.
- `IDLETIME n` limits how long each read of the session may wait.
- `NEEDLF` ends the lines the script sends with CR LF.

Anything else is sent as typed, and so is a line that begins with a
keyword but has more after it than the keyword takes.  The whole script,
retries included, must finish within the partner's `con_timeout`.  The
runner is given the time it started at and keeps its own clock from
there.  `TIMES` is in UTC and uses the same `TimeBand` as `fwd_times`.

## Design Principles

### Separation of Concerns

Forwarding knows nothing of the protocol, and the state machine does no
I/O and knows nothing of the store.

### Decomposed Handles

The session runner is given only the handles it needs:

- `ForwardHandle`, for changes to the store
- `urf::packetd::Protocol`, whose `status` answers the port interlock
  (connect script only)
- the `urf::circuit::Circuit` that the call established

### Pure Async I/O

All session I/O is async on the circuit, and nothing blocks.
stationd's timers stop on the station's cancellation token.  `messagesd`
ends the programs that forward when it is quiesced or told to stop.  A
session ends when its circuit does, when its program is told to stop, or
when the `messagesd` that started the program is gone.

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
station { id "N7LEM"; storage "/var/lib/urf"; sockets "/run/urf" }
```

`Forwarding` keeps a `Vec<Scheduled>` with one entry per partner: its
`Arc<ForwardRemoteConfig>` and when a call last reached it.  stationd's
`Timers` has each partner's countdown timer.  A partner with `enabled #false` is never called and nothing
is routed to it, though it is answered when it calls.  A partner with
`fwd_times` is called only when the tick falls inside one of its bands
(UTC, whole minutes, a band may pass midnight), as LinBPQ's
`FWDTimerProc` checks `FWDBands`.

A partner with nothing queued is called only when it has `reverse_flag`
and `rev_fwd_interval` has passed since a call last reached it, so that
it can send us its mail (LinBPQ's `ReverseFlag` and
`LastReverseForward`).  The session reports this with
`ForwardHandle::reached` once the connection and its script are up.  An
ABTP partner is not called this way, because an ABTP caller only sends.

## ABTP

A partner whose block has `abtp` is called for the same reasons and with
the same TX queue.  `Forward::run` (`rfmsgsfwd/src/lib.rs`) opens the
session's `Ledger`, places the call, runs the FBB session or the ABTP
one (`rfmsgsfwd/src/abtp.rs`), passes the result to `finish`, and closes
the `Ledger`.  The protocol is `urf_forward::abtp::Outbound` over
`urf_forward::abtp::AbtpSession`.  See
[abtp-wiring.md](../../forward/design/abtp-wiring.md).

## DIDADIT

`urf_forward::didadit::session::DidaditSession` is one transfer of one
file, in either direction.  Two programs drive it: the forward session,
for the bodies of messages, and the BBS of `ubbnode`, for `DD` and `DDU`.

The FINACK is the receiver's word that it has the file, and a sender may
delete its copy when it reads one, so the receiver says it only when the
file has been stored.  When every octet has arrived and the MD5 agrees,
the session hands the file to its driver (`Action::Store`) and sends
nothing.  The driver stores the file and says so (`stored`), and the
session then sends the FINACK.  If the file cannot be stored, the driver
gives the reason (`not_stored`), and the session sends an ERR with that
reason.  What the sender says behind its FIN changes nothing, because the
file has already arrived.

What a receiver holds is limited, because neither `DDU` nor a partner's
callsign proves who the sender is.  The driver says how large a file it
takes: `DDU` takes the largest message that `messagesd` stores
(`messagesd_client::LARGEST`), and a forward session takes the 10 MiB
that it also allows a compressed body to become.  An INFO that announces
more is refused with an ERR before any of the file is sent.  A DATA block
ahead of the octets received so far is kept only for the octets that no
other block has brought, so all that is held never exceeds the size
announced.  Before the handshake, only as much is kept as could be the
beginning of the token.  After it, octets that run past the length of the
longest block, with every octet escaped, and hold no FEND are answered
with an ERR and end the transfer.

So does a block that cannot be read, in whatever phase it comes: one that
fails its CRC, has a type that is not one, or has fields that do not
parse or that name octets past the end of the file.  A link that carries
a file delivers every octet or ends, so a damaged block is not something
to recover from.  A block that never arrived is another matter.  The FIN
shows the receiver that the block is missing, and the receiver asks for
it with a REQ.

The last limit belongs to `urf::kiss::Delimited`, which reads the frames
of a stream for DIDADIT, for ABTP and for ipmodemd's TCP channels.
Whoever makes one gives it the longest frame of its protocol, and a
longer one is an error, whether or not its delimiter has come.  An ABTP
session ends there too.

The sender keeps the spans of the file that it has yet to send, and makes
a block when its driver asks what to do next, so it never holds more
than one block besides the file itself.  The first sending is the span of
the whole file, and a REQ gives the spans to send again.  A receiver
cannot be missing more than the file, so a REQ whose lengths add up to
more than the size announced is refused with an ERR, as is one that asks
for octets past the end.  A REQ that arrives while blocks are still being
sent is ignored: the FIN that follows them asks the receiver again.

An upload with `DDU` therefore fails, for its sender, exactly when
`messagesd` did not take the message.  Once the message is stored the
upload has succeeded.  The BBS then asks where the message was filed, to
name it to the user, and if that request fails it says only that the file
was stored.

In a forward session the actions come in order and the first that fails
ends the session, as with FBB bodies: the FINACK follows `StoreMessage`,
and when the message cannot be stored the session ends without a FINACK.
A message that a filter refuses, or whose BID the store already holds, is
acknowledged, since the partner has no reason to send it again.  An
encapsulated proposal (`FC`) cannot be received by DIDADIT and is
answered with an ERR.

## FBB transfer headers

A NUL terminates the title in the header, and a title is a subject, which
cannot have one in it ([messages](messages.md)).  The binary transfer
codec rejects a restart offset above 999999, because the header reserves
six ASCII digits and a NUL for the offset, matching LinBPQ's seven-byte
field.  Titles are limited to
247 bytes, and a restart cannot exceed the body length.  These checks
happen before any header bytes are returned, so the caller gets a
transfer error instead of a malformed frame.

A partner that already has part of a body may ask for the rest with
`!offset` in its `FS` line.  The header then carries the offset, and the
first data block after it is exactly six octets long.  It repeats the
first six octets of the body as it goes on the wire, which hold the
compressed stream's own checksum and length.  The blocks from the offset
on follow, and the checksum at the end of the transfer covers the six
octets as well as what follows them.  The partner adds the six octets to
its checksum and discards them.  LinBPQ closes the link with
`*** Restart Header Missing.` if the first block has another length.  An
offset of one to five would fall inside those six octets, so it is
refused as an encoding error, as one past the end of the body is.  We
never ask for a restart, and `transfer::decode` does not treat the first
block of a restarted transfer differently from the others.  It takes the
header by the length that the header gives, so a partner may write the
offset with fewer than six digits or leave it out.

LZHUF decompression checks the expanded byte count against the declared
size, because the compression library can return a short body after
reaching EOF, or finish a back-reference beyond the declared size.
Short output is rejected as truncated, and excess output as a size
mismatch.  The declared size must also fit the caller's limit before
decompression starts.

The B2 container's `To:` names the recipient and the BBS it is addressed
to as `CALL@BBS`, as LinBPQ writes it, and is read back the same way, so
a message forwarded over B2 keeps its `@BBS`.

A container may have several `To:` lines, and `Cc:` lines too, each of
which names one more recipient.  The store keeps one addressee for a
message, so `Bodies::unpack` makes a message for each recipient, as the
SMTP server does for the recipients of one mail.  No two messages in the
store have the same BID.  The last recipient's message therefore has the
container's own `MID:`, or the BID of the proposal if the container gives
none, and each of the others has a BID made by hashing the `MID:` and
the recipient.  The order matters when the store fails part way.  The
partner then offers the BID again, and it is accepted because the
message that has it was to be stored last.  The messages already stored
are known by their BIDs and are not stored twice.

The B2 container's header lines are read as leniently as the title of
the FBB transfer header.  They are octets, and a subject in Latin-1 or a
file's name in a DOS code page is stored as the partner wrote it.  The
body and file attachments are taken by their lengths, so binary data in
them does not affect header decoding.  Each payload takes up to
its declared number of bytes from what remains of the container.  A
short body or attachment keeps what arrived, and an attachment after the
buffer is exhausted is empty.  This is needed because, as JNOS2's
`fbbfwd.c` records, RMS Express and WL2K can declare a body two bytes
longer than the data.  JNOS2 accepts early EOF for both bodies and
attachments, and LinBPQ also accepts these containers.  Transfer
checksums and LZHUF length checks still detect transport truncation.

A container may arrive whole and still not be readable, because it has
no `Date:`, `Type:`, `From:` or `To:`, or a header line that cannot be
parsed.  Ending the session then would leave the partner without a
receipt, and it would offer the same message first in every later
session, so that nothing behind it ever arrived.  `Bodies::unpack`
therefore makes a personal message from SYSTEM to SYSOP of such a
container, which says what is wrong with it and holds the container as
it came.  The message is stored under the BID of the proposal, so the
partner has its receipt and the BID is refused if it is offered again.
A body that does not decompress still ends the session.
