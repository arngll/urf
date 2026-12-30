# Calls over the air

`ubbnode` runs one session for one caller.  Some callers arrive over
AX.25, NET/ROM or ROSE, through packetd, and others by telnet, SSH or
the web terminal, through the programs `telnet`, `ssh` and `webd`.  This
document says how `ubbnode` has a terminal for each, how it uses
packetd, and how it places the calls that its user asks for.  What
stationd does before `ubbnode` starts is in
[session-manager](../../stationd/design/session-manager.md), section
4.1.2.

## The problem

If stationd answers a call over the air and relays it, every byte that
the caller types or reads crosses two processes, and the session lasts
only as long as both of them do.  Restarting stationd to change its
configuration then disconnects everyone who called by radio, though
neither packetd nor the process that serves the caller had to stop.
The relay also separates the program from its terminal.  A change
between lines and bytes has to be requested from another process, and
timed against data that travels on a different socket.

packetd can give a ringing call to another process.  The process that
is to serve the caller can therefore hold the call itself, and stationd
only has to choose that process and start it.

## Answering

stationd starts `ubbnode` with the call as standard input and
`URF_HANDED=true` in its environment.  Descriptor 0 is then not a stream
of what the caller types.  It is a connection to packetd on which
`ubbnode` is already a client, and the call is ringing there
([packet-api](../../packetd/design/packet-api.md)).  `ubbnode` takes the
descriptor and leaves `/dev/null` in its place, so that nothing in the
program reads the connection as if it were text and so that the
connection closes when its client does.

`ubbnode` opens its stores before it answers.  If it cannot open them,
it exits with the call still ringing, and packetd rejects the call.  The
caller sees a refused connection, and not one that is accepted and then
says nothing.  A descriptor that carries no call is an error of the same
kind: `ubbnode` prints it on standard error, which is stationd's, and
exits with status 1.

The session interface says what protocol the call came over.  The
caller's address, and whether they have proved who they are, come from
stationd in the environment, because the station decides those from its
own records.

## The terminal

A session reads lines, reads bytes during a transfer, and writes text
whose line endings suit its caller.  All of that goes through one type,
`urf_term::Tty`, and `ubbnode/src/terminal.rs` is the only place that
knows there are two ways to make one.

For a call it was handed, `ubbnode` runs the line discipline in its own
process.  `stationd_session::tty` attaches the discipline to the circuit
with the settings that suit a radio caller: no echo, because the caller's
own terminal shows what they type, and a CR at the end of each line.  The
circuit is a stream circuit, so packetd joins short writes into packets, and
a flush after the prompt tells it that nothing more is coming.  stationd uses
the same function for the radio calls it still answers, so the two cannot
come to treat a caller differently.

For any other session, `ubbnode` reads standard input and writes standard
output.  The program that started it, `telnet`, `ssh` or `webd`, has the
session's circuit, runs the discipline, and changes it when `ubbnode`
asks on descriptor 3 ([tty](../../stationd/design/tty.md)).

The discipline starts in cooked mode for every service.  An ABTP session
switches to raw mode when it first reads.  Input is processed only when
it is read, so whatever has arrived by then is still there unaltered.

What another user tells a session has to be written by the program that
has the terminal.  When that is `ubbnode`, it asks `userd` to hear its
own session and writes each line through the discipline
([sessions](../../userd/design/sessions.md)).

## Its packetd client

The connection it was handed is the only packetd client that `ubbnode`
has in such a session.  The monitor, the routing tables, the ports and
outgoing calls all use it.  `Protocol::networks` gives the routes of
every network, the neighbors and the links to them in one answer.  A
registration made by handing a call over cannot be made again, so if
packetd stops, the client, the call and the session end together.  A
second client, attached by address, would survive packetd's restart but
would have no session to serve.

In a session that was not handed to it, `ubbnode` asks stationd where
packetd is, with `Lookup` on the station socket, as it does for `userd`,
and attaches there.  It does not read the address from the station's
configuration.  stationd may be using a different packetd from the one
that the file names now, and one way of finding a service is enough.  A
station without packetd has no such address, and `CONNECT` then says
that there is no packetd.

## Placing calls

`CONNECT` places the call on `ubbnode`'s own client, and `ubbnode`
carries the bytes between the circuit and the terminal.  A caller who
has not proved they may transmit places no call.  Anyone else calls from
their own callsign with a free SSID.  An address is free unless it is
the one the caller is calling in from, or one of the station's own, or
in use.  The station's own addresses are the station's, the node's on
AX.25 and NET/ROM, and every address that a service answers at.

The caller's SSID flipped is tried first
([session-wiring](../../stationd/design/session-wiring.md), "Calls in
and out").  If that address is not free, the other SSIDs are tried from
15 down to 0.  At a station whose callsign is KZ2X and whose BBS answers
at KZ2X-3, a caller KZ2X-12 therefore calls from KZ2X-15.  If no SSID is
free, no call is placed, and the caller is told "every SSID of KZ2X is
in use".

An address is in use if packetd has a circuit with that address at
either end, a call with it at either end that is still being set up, or
an endpoint that names it, whichever client they belong to.  The user
that a NET/ROM circuit or call was placed for is in use too, and so is
the address being called.  An endpoint that leaves its SSID open names
no address, so the callsign's SSIDs stay free unless something else uses
them.  packetd itself would allow more, since AX.25 forbids only a
second link between the same two addresses on a port.  But two sessions
of one operator, such as two SSH logins, have the same SSID flipped, and
giving the second an address of its own keeps the far ends from taking
the two for one station.  `transport::Status` gives the addresses in
use, and `ubbnode` asks packetd for it as it places each call, because
they change while the session lasts.

Two sessions that ask at the same moment can still choose one address,
because neither call has reached packetd when the other session asks.
Over AX.25 and NET/ROM both calls are placed, because an endpoint that
only places calls holds no address, and packetd does not count the user
that a NET/ROM call is placed for as an address in use
([packet-api](../../packetd/design/packet-api.md)).  Two AX.25 calls from
one address to the same station on the same port would be one link, so
packetd fails the second.  Over ROSE packetd refuses the second call,
because the first session's client holds the address until its call is
answered or fails.

The choice is made by two functions without I/O.  `calls::sources`
applies the rules that hold for the whole session.  It is a function of
the caller, what stationd said of them, and the station's addresses, and
returns the addresses the caller may call from, in order.
`Sources::free` returns the first that is not in use.  `Calls` can only
be made with the result of `sources`, so no call is placed without the
rules having been applied.

stationd says whether the caller may transmit, in `URF_MAY_TRANSMIT`.
Only stationd knows, because it depends on how the caller logged in.
The rules keep the station from sending under the wrong callsign by
mistake.  They are not a barrier against the program itself, which runs
as the station's user and can reach packetd's socket in any case.

The alternative was to keep placing calls in stationd, over a service on
the station socket.  Each byte of such a call would cross two processes
in each direction, and the call would end if stationd did.  One process
applying the rules for all sessions was the argument for it, and the
function serves that purpose as well.

A call is recorded in `userd` on the session that placed it as soon as
it connects, and removed when it ends or the user leaves it.

## Ending

A session ends when its user leaves, when it has been idle too long
([session-modes](session-modes.md)), or when its circuit ends.  When the circuit ends, reading from the terminal
fails and the session returns.  A session that has not returned within
five seconds, because it is busy with something that does not read, is
abandoned.

When the user leaves, the last lines may still be on their way.  packetd
delivers them.  Asked to disconnect a circuit, it sends what was written
first and waits for the far station to acknowledge it, and it bounds that
wait itself: a station that takes nothing more is given up after N2 polls
([ax25-netrom-architecture](../../packetd/design/ax25-netrom-architecture.md)).
So `ubbnode` asks for the disconnect and exits
(`urf::circuit::Sender::leave`).  It waits only until packetd has the last
of the output and the request, because what is still in the process when it
exits is lost.  packetd accepts no more than it has room for, so for a
caller with a great deal still to come this can take some time.  The wait
ends when no output has moved for the session's idle limit
([session-modes](session-modes.md), "When a session is idle").

A call that the user placed ends in the same way (`Placed::leave`).  The
user is back at the prompt as soon as packetd has what they typed and the
request, which is at once unless the called station has stopped reading and
packetd has no room for more.  After five seconds the session goes on
without waiting for such a station, and what packetd had no room for is sent
if the station makes room before the session ends.

A user on `telnet`, `ssh` or `webd` is disconnected when `ubbnode` exits.
Nothing in `ubbnode` waits for a placed call to close, so their connection
ends with their session, whatever becomes of the calls they placed.
