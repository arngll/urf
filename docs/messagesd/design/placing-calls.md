# Placing a Forwarding Call

Status: proposed, not built.  This document is for the owner to edit.
When it is approved and built, its text replaces "Connection Flow" in
[forward-session.md](forward-session.md) and this file goes.

It covers two issues: urf-knn.68.217, the `PlaceCalls` stream between
`messagesd` and `stationd`, and urf-knn.68.43, the endpoint that a
killed `rfmsgsfwd` leaves behind in packetd.

## What there is now

`messagesd` decides that a partner is to be called, for one of three
reasons: the partner's timer ran out and something can be sent or a
reverse call is due; a message arrived for a partner that has
`send_new`; or the sysop typed `FWD <partner> NOW`.  `stationd` places
the call, by starting `rfmsgsfwd <partner>`.

Because `messagesd` could not ask `stationd` for anything, `stationd`
asks first.  It opens `PlaceCalls` once and keeps it open.  Each partner
to call comes down that stream, and what became of the call (started,
already forwarding, failed) goes back up, matched to its call by order.
That arrangement needs a record in `messagesd` of who places calls, a
rule for two programs that both ask, a ten-second limit on each reply, a
retry every five seconds when the stream ends, and a relay loop in each
program.  One of those loops lost a reply on 2026-12-25.

`rfmsgsfwd` makes its requests to packetd as `stationd`'s client, whose
descriptor `stationd` gives it, because the address that it calls from
belongs to that client and a name belongs to one client at a time.  For
each call it binds an endpoint of its own on that address and closes it
afterwards.  If `rfmsgsfwd` is killed in between, nothing closes the
endpoint: the client that owns it, `stationd`'s, is still there.

## The owner's direction

"What I had said is that stationd is responsible for periodic tasks and
polls messagesd periodically.  Messagesd should certainly be able to
invoke the message sending program that talks to packetd directly."

## Proposal

`messagesd` starts `rfmsgsfwd` itself, for all three reasons, and is the
one program that knows whether a partner is being called.  `stationd`
keeps the timers and nothing else of forwarding: on each tick it asks
`messagesd` to route what is pending and to run the queue of each
partner whose timer ran out, as it does now.  `PlaceCalls` goes, with
the record of who places calls, the rule for two askers, the limit, the
retry and both relay loops.

What happens for each reason is then the same few lines in one program.
`messagesd` looks at whether a program for the partner is still running.
If one is, the answer is "already forwarding".  If not, it starts
`rfmsgsfwd <partner>` and the answer is "started", or "failed" with the
reason if the program could not be started.  `FWD <partner> NOW` is told
that answer directly, since it is `messagesd` that the BBS asked.  When
the program ends without having reported its outcome, `messagesd` closes
the session's ledger as incomplete, which `stationd` asks it to do
today.

The code that does this exists and moves: `stationd/src/forward/calls.rs`
and `calls/program.rs` become a module of `messagesd`.  `stationd`'s
`forward` module keeps `timers.rs` and `schedule.rs`.

### What `messagesd` must be given

`stationd` gives a program that it starts three things that `rfmsgsfwd`
needs, and `messagesd` has to be able to pass each of them on.

The first is the station's address and the partner's stanza of the
configuration.  `messagesd` has both already.

The second is a socket to the station, on which the program finds
`messagesd` and packetd.  `stationd` makes one for each program it
starts and serves the lookup on it.  `messagesd` would do the same for
`rfmsgsfwd`, with the two services that program needs, using the same
library code (`stationd-session`'s `station_socket`).

The third is the descriptor of `stationd`'s packetd client, for the
reason given above.  `stationd` would give it to `messagesd` when it
starts it, in the variable in which it gives it to `rfmsgsfwd` now, and
`messagesd` would pass it through.

### The endpoint that is left behind (urf-knn.68.43)

No change to the packet interface is needed.  The endpoint outlives a
killed `rfmsgsfwd` because the program that binds it is not the program
whose client owns it.  The plain cure is for one program to do both.
With this proposal that cannot be `messagesd`, which has no connection
to packetd, so `rfmsgsfwd` should stop acting for `stationd`'s client
and register a client of its own; then the endpoint ends with the
program, as everything of a client does.

That is possible only if the address that `rfmsgsfwd` calls from is not
one that `stationd`'s client holds.  There are three ways to go:

1. Forwarding calls go out from an address of their own, which nothing
   listens on (an SSID that the configuration gives to outgoing
   forwarding).  `rfmsgsfwd` registers its own client.  Partners that
   check who is calling would have to know that address.
2. The BBS's address stays on outgoing calls.  `stationd` binds the
   calls-only endpoint for each call and closes it when it is told that
   the program has ended, and `rfmsgsfwd` only dials on it.  This keeps
   a second program in the path of every call.
3. The BBS's address stays, and `rfmsgsfwd` goes on acting for
   `stationd`'s client.  `messagesd` tells `stationd` when a forwarding
   program has ended, and `stationd` closes the calls-only endpoints of
   its client that it did not bind itself.  This changes the least, and
   it cleans a leak up afterwards instead of making one impossible.

The owner chooses.  The first makes the leak impossible and removes the
borrowed descriptor, and with it the third thing that `messagesd` must
be given.

## The alternative that moves nothing

If starting programs should stay in `stationd` alone, the stream can
still go.  The timer's `RunQueue` answers whether a call is to be
placed, and `stationd` places it.  For a new message and for `FWD
<partner> NOW`, `messagesd` asks `stationd` on the station socket that
it already has, with one request that names the partner and is answered
"started", "already forwarding" or "failed".  That adds a request to the
station interface, keeps two programs that each know part of whether a
partner is being called, and leaves urf-knn.68.43 as it is described
above.

## What changes for an operator

Nothing in the configuration.  `rfmsgsfwd` appears in the process list
as a child of `messagesd`.  When `messagesd` is stopped, it ends the
forwarding programs it started, each of which closes its session in
order, before it exits.
