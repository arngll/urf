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
own.  Two variables describe the forward:

| Variable | What it is |
|---|---|
| `URF_STATION` | the station's address, from which the call is placed |
| `URF_STANZA` | an `rfmsgsfwd` block that has the partner's `forward_remote` block, and the setting that says how hierarchical addresses in it are written |

stationd, `messagesd` and `rfmsgsfwd` all take these names from
`urf::stationd::variables`.

The program needs nothing else of the station's configuration, so it is
not told where the file is.  The stanza holds the partner's password if it
has one.  Only the station's own user and root can read a process's
environment, and that user can read the configuration file as well.

## How it calls

The program is a client of packetd in its own right.  It finds packetd
with `Lookup` on its station socket, registers, and places the call from
the station's own address.  stationd's client answers calls to that
address at the same time.  The two do not conflict, because the program's
AX.25 endpoint is one that only places calls: it holds no address and
hears no calls, so any number of clients may have one for the same
address ([packet-api](../../packetd/design/packet-api.md), "Endpoints").
A NET/ROM call is placed from an endpoint of the same kind.  What this
gives is the following:

- The partner hears the same address, whichever process calls.
- `INTERLOCK` in a connect script finds a port busy when any client of
  packetd has a circuit up on it.  It therefore sees the circuits of
  stationd, of the other forwards and of every session.
- Everything the program has at packetd belongs to its own client.  When
  the program dies, its registration ends, and packetd ends the call and
  closes the endpoint, also if the program was killed after it had bound
  the endpoint and before it closed it.

packetd still allows only one link between two stations on a port.  If
such a link to the partner is up already, the call fails, and the failure
is our own.

Giving the program an address of its own was considered.  A partner's BBS
knows the station by the address that calls it, so that would have
changed what every partner has configured.  Having the program act for
stationd's client was considered too.  packetd could not then have told
an endpoint left by a program that was killed from one still in use, and
stationd and `messagesd` would both have had to pass that client's
descriptor on.

When packetd is down, no call can be placed.  The program waits for
packetd for five seconds (`CONNECT_TIMEOUT` in `urf/src/packetd.rs`), and
then the call fails for a reason of our own, which is not counted against
the partner ([forward-session](../../messagesd/design/forward-session.md),
"Whose Failure It Is").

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
confirmed.  It does not report how the forward ended, because its being
stopped says nothing about the partner.  It waits two seconds at most
(`TELL_WITHIN` in `rfmsgsfwd/src/lib.rs`), because `messagesd` may have
been killed, and because a `messagesd` that is ending the program kills it
after five.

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

A partner that did not answer is an outcome like any other.  A forward
that fails for a reason of our own station's is logged and not reported
([forward-session](../../messagesd/design/forward-session.md), "Whose
Failure It Is").  Nor does `messagesd` record anything for a program that
could not read what it was given, was killed, or never started.  The exit
status is only for the log: 0 when the program has placed its call or been
told to stop, and 1 when it could not begin.

The messages need no repair in any of these cases.  They leave the queue
only when the partner has taken them, so a program that dies leaves them
where they were, and the next call offers them again.

If `messagesd` itself does not answer when a session ends, the program logs
that, and the history lacks that one session.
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
  with `ALREADY_LINKED`.  That is not the partner's doing and is not
  recorded.  The messages stay queued, and the partner is called again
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
left in the same way as at the bound, and answers them until they have
ended.

## Tests

`rfmsgsfwd/tests/program.rs` runs the program as a child, with a stand-in
for packetd and a served `messagesd`.
`messagesd/src/calls/tests.rs` runs `messagesd`'s side with shell
scripts in the program's place.  The mail simulation
([quality-gates](../../design/quality-gates.md)) runs the program's library in one process, and the live tests of
stationd in `interop/tests` run everything together.
