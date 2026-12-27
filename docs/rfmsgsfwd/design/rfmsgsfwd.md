# `rfmsgsfwd`: one call to a forwarding partner

`rfmsgsfwd` calls one forwarding partner over the air, exchanges messages
with it in FBB, DIDADIT or ABTP, and exits when the session is over.
`messagesd` starts it for each call.  It is to an outgoing forward what
`ubbnode` is to a caller of the BBS: one process, one session, and a failure that ends that session and nothing else.

## Who does what

`messagesd` keeps the messages and the queue of what waits for each
partner, and it decides when a partner is to be called
([messages](../../messagesd/design/messages.md)).  It starts one
`rfmsgsfwd` for each call and follows it to its end.  It has no attachment
to packetd and carries none of the session's data.

stationd keeps the partners' timers, and tells `messagesd` when one has
run out.

`rfmsgsfwd` does the rest.  It asks `messagesd` what is queued, places the
call through packetd, runs the partner's connect script, and carries the
session.  The protocols are in `urf-forward`, which does no I/O, and the
code that drives them over a circuit is in `messagesd-client`, because the
programs that answer a partner use it too.  The session itself is
described in [forward-session](../../messagesd/design/forward-session.md),
and ABTP's in [abtp-wiring](../../ubbnode/design/abtp-wiring.md).

## What the program is given

```
rfmsgsfwd PARTNER
```

The argument is the partner's address.  Descriptor 3 is a station socket,
on which `Lookup` says where `messagesd` and packetd are.  Standard input
is `/dev/null`, and the log goes to standard error, which `messagesd` has
from stationd, with the settings that stationd gave `messagesd` for its
own.  Three variables describe the forward:

| Variable | What it is |
|---|---|
| `URF_STATION` | the station's address, from which the call is placed |
| `URF_STANZA` | an `rfmsgsfwd` block that has the partner's `forward_remote` block, and the setting that says how hierarchical addresses in it are written |
| `URF_PACKETD_CLIENT` | the descriptor, in hexadecimal, of the packetd client for which the program acts |

stationd, `messagesd` and `rfmsgsfwd` all take these names from
`urf::stationd::variables`.

The program needs nothing else of the station's configuration, so it is
not told where the file is.  The stanza holds the partner's password if it
has one.  Only the station's own user and root can read a process's
environment, and that user can read the configuration file as well.

## How it calls

The call goes out from the station's own address, and packetd lets only
one client use an address at a time.  stationd's client has that address,
because calls for the station are listened for there.  A second client
that called from it would be refused.

A client of packetd is known by its descriptor and not by its connection
([packet-api](../../packetd/design/packet-api.md), "Clients").
`messagesd` therefore asks stationd for the descriptor of stationd's own
client each time it starts an `rfmsgsfwd`, and gives it to the program.
`rfmsgsfwd` makes its own connection to packetd and places the call on it
as that client (`Protocol::acting_for`).  It does not register, and it
does not end the client's registration when it exits.  What the program
gets by acting for stationd's client is this:

- The partner hears the same address, whichever process calls.
- `INTERLOCK` in a connect script asks for the client's circuits, and so
  sees those that stationd and the other forwards have up.
- The circuit belongs to the stream that carries it, which is on
  `rfmsgsfwd`'s connection.  When `rfmsgsfwd` dies, packetd ends the call.

The call also ends when stationd's registration ends, since the
client is then gone.  A forward does not outlive stationd in any case,
because `messagesd` stops when stationd has gone and ends its programs
first.  When packetd restarts, stationd registers anew and its client has
another descriptor.  The forwards that were running then have lost their
calls, and the next program is given the new descriptor.

An endpoint is a different matter from a circuit.  It belongs to the
client that bound it, and the program binds one for each call and closes
it afterwards.  If the program is killed in between, the endpoint stays
until stationd's client ends.

Giving the program an address of its own was considered.  A partner's BBS
knows the station by the address that calls it, so that would have
changed what every partner has configured.

While stationd is not registered with packetd, which is so when packetd is
down, no call can be placed.  `messagesd` then starts no program, and the
call fails for that reason
([forward-session](../../messagesd/design/forward-session.md),
"Connection Flow").

Before it exits, the program waits until packetd has taken everything that
was written and says that the circuit is closed.  Exiting sooner
would cut off the last line of a session.  A partner that has stopped
acknowledging does not keep the program waiting: once nothing has moved for
the session's idle time, the program aborts the circuit and exits
([forward-session](../../messagesd/design/forward-session.md), "When a
Partner Is Quiet").

Two things stop the program before the forward is over: SIGTERM, and the
closing of its station socket, which happens when `messagesd` is killed or
crashes.  They are the two reasons for which a service of stationd stops,
and `urf::service::Until` waits for either of them in both cases
([supervision](../../stationd/design/supervision.md)).  The program leaves
the session where it is, disconnects from the partner, and exits once
packetd says that the circuit is closed.  The partner then sees a
disconnect and not a link that has died.  A call that is still being placed
is given up.

After it has asked packetd to disconnect, and before it waits for the
circuit to close, the program tells `messagesd` of every message whose
receipt it has from the partner and which `messagesd` has not yet
confirmed, and then that the forward failed.  If `messagesd` has confirmed
every message and recorded the forward, the program exits with status 0.
It waits two seconds at most (`TELL_WITHIN` in `rfmsgsfwd/src/lib.rs`),
because `messagesd` may have been killed, and because a `messagesd` that
is ending the program kills it after five.  If `messagesd` refuses any of
the requests, as it does once it has been quiesced, or does not answer in
that time, the program exits with status 1.

The program may be told to stop when the session is already completed and
only its end is left.  If it has said `FQ` and is waiting for the partner
to hang up, it stops waiting and disconnects, and reports the forward as
delivered, because the protocol had come to its end.  If it is already
telling `messagesd` how the forward ended, it does not begin again, since
the history could then count the session twice.  It goes on waiting for the
answer, for two seconds from when it was told to stop.

## How the outcome reaches `messagesd`

The program tells `messagesd` itself, through `messagesd-client`: that the
partner was reached, each message the partner has taken, each message
received, and at the end whether the session succeeded.  A message is
marked sent when the partner acknowledges it, not when the session ends,
so what was delivered before a failure is not sent again.

The program exits with status 0 when it has carried the forward to its end
and reported it.  That includes a partner that did not answer, which is an
outcome like any other.  Any other end means that `messagesd` may not have
heard how the forward went: the program could not read what it was given,
could not reach `messagesd`, was told to stop and could not tell
`messagesd` everything, was killed, or never started.  `messagesd` then
looks at what is still queued for the partner and records a failed session
for it.  If nothing is queued there is nothing to record.  A program that
is ended at the six-hour bound below, and that reported the end of its
forward but could not have every message confirmed, is counted as two
failed sessions.

The messages need no repair in any of these cases.  They leave the queue
only when the partner has taken them, so a program that dies leaves them
where they were, and the next call offers them again.

If `messagesd` itself does not answer when a session ends, the program logs
that and exits with status 0, and the history lacks that one session.
The history also lacks a session that was cut off because `messagesd`
died, since the next `messagesd` does not know of the program, unless the
next one is up in time to answer it in the two seconds that it waits.

A message that the partner had acknowledged may still be in the queue
then, if `messagesd` died before it had marked the message and the next
one did not answer in time.  So may one
whose body the partner has and has not yet acknowledged.  The next session
offers such a message again, the partner refuses it because it has the
BID, and the refusal takes it out of the queue.  A partner that is sent
plain text (MBL) is told the BID on the send line and can refuse the
message there.  One that does not compare BIDs receives the message twice.

## One at a time, and for how long

`messagesd` runs one `rfmsgsfwd` for a partner at a time.  A request to call
a partner whose program is still running is answered with "already
forwarding".  Different partners are called side by side.

The record of the programs that run is in `messagesd`'s memory, so a
`messagesd` that is started after another has died does not know of the
programs that the other started.  Those have left their sessions by then,
because their sockets closed when the first `messagesd` died, and stationd
waits at least a second before it starts the next.  One may still be
disconnecting, which takes as long as packetd needs to deliver what was
already written, and at most the session's idle time after the partner has
stopped acknowledging.  If the new `messagesd` calls the partner in that
time, what happens depends on how the partner is reached:

- Over AX.25 there can be only one link between two addresses on a port,
  and the first program's circuit still holds it.  The call fails at once
  with `ALREADY_LINKED`.  It is recorded as a failed session, as any call
  that fails is, the messages stay queued, and the partner is called again
  when its timer next runs out.
- A NET/ROM circuit excludes no other, so the call goes through and the
  partner has two circuits from this station for a while.  Only the second
  has a session on it.  The first carries what was written before the
  program stopped and is then disconnected.  A message whose body was in
  that is offered again in the second session, and the partner recognizes
  it by its BID.

The protocols end a session whose partner falls silent, so a program
normally ends by itself.  In case one does not, `messagesd` ends it
after six hours: it sends SIGTERM, waits up to five seconds, and then
sends SIGKILL.  At 300 bit/s six hours carry at most about 800 kB, which
is more than a station on such a channel queues for one partner, and a
program that hangs does not keep the partner from being called for a
whole day.  When the station shuts down, `messagesd` starts no more of
these programs, and one that is running goes on while the station waits
for its sessions to end
([supervision](../../stationd/design/supervision.md)).  When stationd
then quiesces `messagesd`, or stops it, `messagesd` ends those that are
left in the same way as at the bound, and records no failure for them
itself, since the station's stopping says nothing about the partner.  A
program that `messagesd` still answers, which is so when it is stopped
without having been quiesced, has by then reported how its forward
ended.

## Tests

`rfmsgsfwd/tests/program.rs` runs the program as a child, with a stand-in
for packetd and a served `messagesd`.
`messagesd/src/calls/tests.rs` runs `messagesd`'s side with shell
scripts in the program's place.  The mail simulation
([quality-gates](../../design/quality-gates.md)) runs the program's library in one process, and the live tests of
stationd in `interop/tests` run everything together.
