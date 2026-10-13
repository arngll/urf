# The Session Interface

DRAFT for owner review.  The interface between usrv and ukza:
`session.proto` and the rules that govern it.  Governed by
[scope.md](scope.md) and [session-daemon.md](session-daemon.md);
the semantics it must preserve are in
[session-wiring.md](session-wiring.md).

A replacement is proposed in
[packet-api.md](../../packetd/design/packet-api.md) (DRAFT,
urf-e5u).  Until it is approved, this document governs.

## Problem

usrv and ukza are each half-built against an interface that does not
exist.  usrv has a `Connector` whose only implementation refuses
everything, and a `Router` nothing calls.  ukza implements protocols
including AX.25 and others; it can accept an incoming connection but
has no way to be told to establish one, it never drains the data it
receives, and nothing listens for usrv to reach it on — ukza's only
interface today is the modem service, where ukza is the client and
timberwolf the server.

Here ukza is the server and usrv the client.  (Since 2026-09-17 usrv
is a server of it too, for the terminal protocols; see Listening.)

Both halves are waiting on the same thing, and it has to be designed
once, for both.

## Terms

* **circuit** — one connection ukza handles: an AX.25 link, a
  NET/ROM circuit, an INP3-routed circuit, or a ROSE virtual call.
* **session** — what usrv runs over a circuit: a node command
  interpreter, the BBS, chat, a spawned program.  ukza drives the
  circuits; usrv decides what each one means.
* **listener** — what ukza holds on usrv's behalf to answer inbound
  circuits.  It names a protocol and whatever that protocol needs to
  recognize a caller.  Creating one registers; it does not wait.
* **accept** — usrv taking a waiting circuit.  It establishes a
  circuit that is already pending, and blocks if none is.
* **connect** — usrv opening an outbound circuit to an address.
* **route** — how ukza reaches an address.  Routes are ukza's: it
  learns them, ages them, and chooses among them, and they change
  under it.  usrv names an address, never a route.
* **datagram** — a frame sent outside any circuit: an AX.25 UI
  frame, an ARNGLL message.  APRS and beacons are datagrams.
* **port** — one of ukza's radio channels, named by the engine's own
  configuration.  The name is the identity, and the interface speaks
  it everywhere a port is named.  A number is a client's own affair:
  usrv numbers the ports by the order `Ports` reports them in, which
  is the order the engine's configuration names them, and shows those
  numbers to operators as a node's PORTS command always has.

## Shape

usrv registers listeners with ukza, accepts connections for those
listeners, and creates outbound circuits by calling ukza.  It holds
the service configuration, so it is the half that says what to
listen for.

Each circuit is a stream of its own, for that circuit's data and
nothing else.

Each circuit needs its own flow-control window: a reader that stops
reading must stop the writer, which is what
[session-wiring.md](session-wiring.md) requires of `Adapter::send`,
and what ukza turns into RNR on a link or a choke on a circuit.
gRPC does this natively.

The window is the slack between a session and its link, and each
half sizes the window it receives into.  usrv gives a circuit 16 KiB:
past that, a session that stops reading stops the engine, and the
far station sees RNR.  The engine's window bounds the other direction
the same way, and a tonic server's default is 1 MiB, which is over
two hours at 1200 baud queued where no session can see it; the engine
sizes it, because only the receiver can.  Neither half queues beyond
the window on the other's behalf: usrv holds four messages ahead of
it and nothing more, which its tests assert to the kilobyte.

## Service

```
service Sessions {
  rpc Listen  (ListenRequest)   returns (ListenReply);
  rpc CloseListener (CloseListenerRequest) returns (CloseListenerReply);
  rpc Accept  (stream Inbound)  returns (stream FromEngine);
  rpc Connect (stream Outbound) returns (stream FromEngine);
  rpc SendMsg (SendMsgRequest)  returns (SendMsgReply);
  rpc RecvMsg (RecvMsgRequest)  returns (stream Message);
  rpc Ports   (PortsRequest)    returns (PortsReply);
  rpc Monitor (MonitorRequest)  returns (stream Event);
  rpc Routes  (RoutesRequest)   returns (RoutesReply);
  rpc Status  (StatusRequest)   returns (StatusReply);
}
```

**`Listen`** creates a listener in ukza and returns a reference to
it.  **`CloseListener`** destroys one; losing the connection to usrv
destroys all of them.

**`Accept`** takes a listener and returns connections: it blocks
while none is pending, then yields the circuit's identifier and its
addresses, and from then the stream is the circuit.  Several accepts
may be outstanding on one listener.

**`Connect`** opens an outbound circuit to an address.  ukza answers
`Established` or `Failed`, and from then the stream is the circuit.

Accept and Connect are separate calls because one is inbound and the
other outbound.  What they yield is the same.

**`SendMsg`** and **`RecvMsg`** move datagrams.  Both name a
protocol, because more than one has them: AX.25 UI frames and ARNGLL
messages at least.  An AX.25 datagram names its PID, since a NODES
broadcast (0xCF) and an APRS frame (0xF0) are otherwise alike on the
wire: one heard always says, and one sent that says nothing goes as
0xF0.  usrv's APRS reads only 0xF0.  An ARNGLL datagram may name the
relay station it goes through: a send goes toward it, and one heard
says which way it was going, outbound once the relay has sent it on.
A send may ask for a MAC-layer acknowledgment or decline one (unset:
yes, to one station), and its reply says whether one came and on
which try; one that asked and got none fails.

**`Ports`** reports the radio channels ukza offers, in the order its
configuration names them.  Each says its name, the callsign it
answers on, and the modem and channel it is on; none says a number.

Within usrv, `port::Name` identifies an engine port and `port::Num`
is its position in the offered list, starting at one. Names are opaque
and case-sensitive, as in ukza; conversion does not trim or normalize
them. Configuration, gRPC replies and stored records convert names at
their boundaries. Sessions, routing, monitoring and beacons retain the
type until a wire, storage or display boundary needs text.

**`Monitor`** reports what the station hears rather than what it
converses with — stations heard and frames passing — filtered by
port, by protocol, and by station, so a monitor of one frequency
does not report every frame the station sees.  A frame on one of the
engine's own AX.25 links says the modulus that link numbers its
frames by, `MODULUS_MOD8` or `MODULUS_MOD128`: an I or S frame's
control field is one octet or two by it, and nothing in the frame
says which.  A frame between other stations, or one that comes before
its link does, says neither, and a reader takes it as modulo 8.

**`Routes`** reads ukza's routing tables for the node's NODES and
ROUTES commands.  A route says whose word it is: a NET/ROM route
has its obsolescence count, an INP3 route its hops and round-trip
time, which `NODES <node>` prints after the neighbor.

**`Status`** reports what ukza is doing: its listeners and its live
circuits, with their addresses, ports, and age.  This is netstat for
the station.

`Ports`, `Monitor`, `Routes`, and `Status` only read: nothing usrv
asks of them changes what the station does.

## Addresses

Each protocol names a station in its own form, and both halves parse
that form by the same rule, so a string one accepts the other
accepts:

* A **station** is a callsign of one to six uppercase alphanumerics
  and an SSID of 0 to 15.
* An **X.121 address** is exactly ten decimal digits: four of DNIC,
  then six naming the station within that network.  This is the form
  ROSE over AX.25 uses (Linux net/rose, FPAC).  There is no hyphen or
  other separator: `2043651001`, never `2043-651001`.
* A **HAM-64 address** is one to twelve characters from the ARNCE
  address alphabet — A-Z, 0-9, `/` and `-` — with lower case folded
  to upper.  The base-40 set's NUL and `^` are padding and the
  reserved escape, not characters of an address, and the empty
  string names nothing.

ukza does not yet parse by these rules in full.  Its ROSE parser
tolerates a hyphen after the DNIC and its Display writes one, so an
X.121 address ukza formats today is one usrv refuses; ukza-5nd.2
removes the hyphen.  Its HamAddr accepts `^` and the empty string;
ukza-7j1.2 refuses them.  usrv's parsers hold to the rules above
rather than to what ukza sends today.

## Listening

A listener names a protocol and what that protocol needs to
recognize a caller:

* **AX.25** — the callsign to listen on, and optionally the ports.
  Naming no port listens on all of them.
* **NET/ROM** and **INP3** — the callsign to listen on, and the
  aliases to advertise as reaching it, each with its quality.
* **ROSE** — the X.121 address to listen on.
* **Telnet** — the TCP address to listen on, TLS where the binding
  has a certificate, and whether to offer SRP-6a at login.
* **SSH** — the TCP address to listen on, and the host key's file.

Any of the radio ones may name a wildcard address instead of a
particular one, which listens for whatever is dialled on that
protocol.  A station that answers everything says so once rather
than enumerating what it answers.

### Two servers

The interface has two servers (Dan, 2026-09-17: "treat telnet et al
like any other session-level protocol; keep it in usrv").  ukza
serves it for the radio protocols and usrv for the terminal protocols
that arrive over TCP; the application is the client of each, and
each server answers `Unimplemented` for a protocol it does not speak,
naming the other.  usrv's server answers only what a terminal needs:
`Listen`, `CloseListener`, `Accept` and `Status`; `Ports` reports no
ports, and the rest are `Unimplemented`, which the client already
takes as a declined feature rather than a lost attachment.

A terminal listener binds its address when it is created and lets it
go when it is closed or its client's connection is lost.  The caller
logs in before anything is offered: telnet asks for a callsign and,
where the callsign has credentials, a password or an SRP-6a proof;
SSH authenticates in its handshake, by password or by a public key
the callsign has registered.  Both check `identity.db`.  The circuit
then names the callsign as its user, its caller's socket as the
remote, and the address the listener asked for as the local end, so
an application with several terminal listeners knows which one a
circuit came in on.  A shell on an SSH connection is an SSH circuit;
its SFTP subsystem is an SFTP circuit whose data is the subsystem's bytes.

## Accepting

An accepted circuit arrives with its identifier and its addresses:
who called, and **what they called** — which may be an alias the
listener advertises rather than the address it named.  The dialled
address is what usrv uses to resolve to a service.

A circuit also names the operator behind it where the protocol does:
a NET/ROM or INP3 connect request names the user it is for, and a
ROSE call's facilities name the calling callsign.  `Established.user`
reports it, beside the node or the X.121 number as the remote, and
usrv runs the session as that station.  An AX.25 link's remote is the
operator, so it reports none.  `Status` reports the same on each live
circuit.

A circuit also says whether that operator was checked.
`Established.authenticated` is set when the engine verified the
caller's credentials and they held: an SSH caller authenticates in
the handshake, by password or by a registered key, and a telnet
caller with credentials gives a password or an SRP-6a proof.  It is
unset for every radio protocol, whose operator is whatever the frame
said, and for a telnet caller whose callsign `identity.db` does not
know, who is admitted under the name they typed having proved
nothing.  A client that grants anything on the strength of a callsign
reads this rather than the protocol: a terminal protocol is not
proof, and neither is a callsign heard on the air.

A caller waits in the listener's backlog until an accept establishes
it, or until ukza gives up.  A full backlog refuses further callers
rather than queueing without bound.

A circuit reports the port it settled on only when it is bound to
one.  An AX.25 link is on a port.  A NET/ROM or
ROSE circuit rides whatever link its next hop is on, which is ukza's
business and can change without the circuit changing, so it reports
no port at all rather than one that means nothing.

## Connecting

Connect names a protocol and whatever that protocol needs to
establish the connection.  It does not name a route: ukza chooses
how to reach the address, and its choice changes as the network
does.

* **AX.25** — the station called, the source address its frames
  name, optionally a digipeater path, optionally a port, and
  optionally a paclen.
* **NET/ROM** — the node called, and the operator the circuit is
  opened for, which the protocol delivers to the far end so the
  answering node knows who is calling.
* **INP3** — the same, where routing is INP3's.
* **ROSE** — an X.121 address, the operator the call is for, and
  optionally the callsign called at that address, which a node whose
  listener is bound to one answers to; unset calls the operator's
  own.

A client may also ask, with `report_outstanding`, to be told what
the link has outstanding: see Data.

A paclen is the longest piece the engine sends of what the client
writes on an AX.25 link: it cuts each write into pieces no longer
than the paclen, and each piece goes as the link sends any write,
in I frames no longer than the link's N1 and segmented at v2.2 where
a piece is longer than that.  A `Take` may name one, and ask for
the counts, for the call it takes.  Both hold for the life of the
circuit; unnamed, the link's N1 alone bounds its I frames.  A paclen
that is not 1 to 65535 is refused as an invalid argument, and a
`Take` that names one, or asks for the counts, on a listener of
another protocol is answered `Failed` with `NOT_SUPPORTED`.  A circuit over the loopback has no frames to cut.

Where a port may be named and is not, ukza chooses the best way to
reach the distant end.  A digipeater path is not a route: it is part
of the address, chosen by the operator who typed it.

At the node prompt an X.121 address is dialled as the bare number,
`C 2043651001`, or with the callsign called there, `C 2043651001
VK2DOT-9`, beside `C <callsign>` and
`C <port> <callsign> [VIA ...]`.  A port is 1-65535 and an address is
ten digits, so the two never collide: a run of ten digits is the
address, a shorter run is a port, and a longer run is neither, so an
address typed with a digit too many is reported as such rather than
read as a port with leading zeros.  The lexer keeps the digits as
typed, so no marker before the address is needed.

`Failed` names why: no route, refused, timed out, busy, no such
port, already linked to that station, or the engine full.  A caller
that cannot tell "no route" from "refused" cannot report it, and the
operator acts on the difference.  Busy is the far end's; the last
two are the engine's own, and are named as such rather than blamed
on a station that was never asked.

## Data

Circuit data is opaque bytes.  ukza demultiplexes by PID before it
reaches usrv: a NET/ROM frame on a link belongs to a circuit, and
that circuit is its own stream.  One AX.25 link therefore has on it a
text circuit and any number of NET/ROM circuits, each separately —
which is how a text frame arriving on a link that also has
circuits on it reaches the right place, the behavior
[session-wiring.md](session-wiring.md) requires be preserved.

usrv ends a circuit with `Disconnect`, which says only that it is
done.  ukza ends one with `Close{ reason }`, and then the stream
ends, so a clean disconnect is distinguishable from a failure.  The
asymmetry is deliberate: why a circuit ended is the engine's to
report, and usrv has no link to fail and no engine to shut down.
A session may let go of its circuit as soon as it has hung up; usrv
then reads the engine's half of the stream until it ends, so the
`Disconnect` reaches the engine before the stream is cancelled.

A link that starts over beneath a circuit — the far end's SABM(E)
on a link that was up, AX.25 6.3.1 — is `Reset{ reason }` on the
stream.  The circuit stays up; whatever was in flight in either
direction is gone, and nothing says which bytes those were.  It is
the session's to decide whether it can go on: a gateway relay tells
the operator and continues, a forwarding session cannot recover the
transfer and ends it.

Data the far end sent that the engine cannot read — a compressed
batch that does not inflate, inflates past the engine's bound or is
cut off, or segments that do not make a whole (AX.25 2.2 C6.3.2,
error Z) — is discarded, and the stream says so with
`Loss{ reason }`.  The link and the circuit stay up, and nothing
says how many bytes were lost.  Each reader decides what it means,
as for a reset: a gateway relay prints `Data lost` and continues, a radio
user is asked to send it again, and a forwarding session ends.

A circuit whose client asked for them carries `Outstanding` as the
counts change: the pieces of what the client wrote that the link
holds and has not sent (`unsent`; a write not yet cut into pieces
for the link counts as one), the I frames it has sent that the
far end has not acknowledged (`unacked`), and how many times it has
asked the far end since it last heard an acknowledgment (`tries`,
the AX.25 retry count).  These are what a WA8DED TNC's `L` command
reports.  Each is the latest; a client that reads slowly is told
the counts as they are when it reads, not every one between, so
they do not hold up the circuit's data or take room on its stream.
A circuit over the loopback has no link and reports none.

A terminal's discipline changes during a circuit, and the
interface carries the change in the stream, in order with the data
around it.  A client whose TTY goes raw sends `binary: true` before
the bytes that must pass untouched, and `binary: false` when it goes
back to lines; the engine that ends the circuit on a terminal
protocol asks its caller for that (telnet's BINARY, RFC 856, both
ways), and a radio engine has no terminal to ask and ignores it.  An
engine whose caller takes up or gives up echoing its own typing
after `Established` (a telnet client's DONT or DO ECHO) sends
`local_echo` with the new state, and the client's TTY echoes or
stops.  In usrv both directions are `urf::circuit::Terminal` —
`Binary` and `LocalEcho` — on the circuit's send and on `Received`,
so an in-memory pair carries them the same way the stream does.

Reading a circuit yields what happened, not only bytes:
`urf::circuit::Received` is `Data`, `Reset`, `Lost`, `Closed` or `Terminal`,
each with what the engine said.  `Closed` names the reason — a
`Normal` close is the far end hanging up, and an engine stream that
fails, ends without a `Close`, or closes with no reason or one usrv
does not know is `EngineFailure` with the detail
— and an operator who dialled out reads it at the node prompt when
the far end drops.  `recv` errs only when usrv itself has
disconnected.

## A circuit's life, checked

[circuit_lifecycle.tla](/docs/sessiond/formal/circuit_lifecycle.tla) is a
TLA+ specification of one circuit from open to close across the
three parties to it: the session (noded's modes, which read until
an end, may write, and may hang up), usrv's client of the interface
(`core::engine::circuit`), and the engine (ukza's `sessions.rs`, its
`session.rs` attachment and the parts of `link_thread.rs` a session
sees), with the far station behind the engine.  `tools/tla.sh` checks
it.  The specification holds no prose; this section is its
explanation, and the two change together.

Circuit data is counted, not named: every hop is first in, first
out, so how many pieces went each way is enough.  The engine's
stream to usrv is one bounded queue, of `UpCap` messages beside the
slot reserved for `Close`, standing for the session channel
(`session.rs`, `UP_CAPACITY`) and the stream's window together; usrv's
request queue is `Cap` (`circuit::QUEUE`).  What the far end sends
goes straight up the stream when it has room, as the link thread
passes it on, and waits in the receive window, already acknowledged,
only when it has none.  Opening is one step: the engine answers
`Established` and usrv has read it.  The safety configurations check
two circuits, one piece written and two read on each, one message on
the stream beside `Close`, and one failure; the liveness ones check
one circuit, one piece each way, and one failure.

### What it holds to

* **EndsOnce.**  A circuit ends at its session at most once: as
  `Closed` with a reason, or as the session's own hang-up, after
  which `recv` says only that usrv disconnected.
* **NoDataAfterClosed.**  Nothing follows a `Close` on a stream.
* **GoodbyeLosesNothing.**  When a session hangs up and the engine
  takes the link down for it, the far end has everything the session
  wrote, unless the link was reset beneath it.  usrv sends what is
  queued ahead of the `Disconnect`, and the engine sends DISC only
  once nothing is owed; T1 and N2 bound that wait, and a far end
  that never acknowledges ends it as `Timeout`.  A session that lets
  go of its stream once its `Disconnect` is sent does not cut the
  wait short.
* **NothingLostUnsaid.**  A session that reads `Closed(Normal)` and
  neither `Reset` nor `Loss` has read everything the far end sent.
  A far end's DISC therefore closes the circuit only after what the
  engine already acknowledged has gone up the stream, unless the
  session has hung up and reads no more.
* **BothSidesAgree.**  The reason the session reads is the reason
  the engine closed with, and `EngineFailure` only when the engine
  died or the connection to it broke.
* **ResetHeard.**  A session that reads a `Close` has been told of
  every reset before it.  Two resets while the session has no room
  for the first reach it as one `Reset`: a reset says the stream
  broke, and one notice says that of both.
* **IdsNeverConfused.**  Circuit ids are unique within one run of
  one engine, and a call a session placed is recorded against the
  circuit it is in.  Ids start again at 1 when the engine restarts,
  and usrv's own server numbers its terminal circuits from 1 too, so
  an id alone does not name a circuit across engines or restarts.
  Nothing in usrv looks one up that way: sessions hold their circuit,
  and `Sessions::call_ended` compares ids only for the call the same
  session placed, whose `PlacedCall` is dropped before that session
  can place another.
* **EveryCircuitEnds**, under fairness for everything but the far
  end and the failures: every circuit's link comes down and its
  session ends or dies with its process.  A session that never hangs
  up is ended by its idle timeout.

Failures are bounded by `MaxFaults` over a run: a reset, a loss, a
link failure, the engine stopping or crashing, the connection between
usrv and the engine breaking, or noded (or usrv, for the calls it
places itself) restarting.  A restart loses everything its process
held; a crash of the engine ends every stream without a `Close`.

### What each configuration shows

`circuit_lifecycle.cfg` is the design and holds every invariant;
`circuit_lifecycle_liveness.cfg` is the design and holds
EveryCircuitEnds, the one property TLC checks in it.  Each other
configuration changes one thing and must violate the invariant, or
for `unbounded` the property, that the manifest names for it: the
first group puts back a mistake the code has made or could make, to
show the invariant would notice; the second is the code as it stands
where it differs from the design, and names the bead that fixes it.

| Configuration | Changes | Violates |
|---|---|---|
| `unbiased` | the `Disconnect` may overtake queued data (before usrv-b8p) | GoodbyeLosesNothing |
| `impatient` | DISC at once on a `Disconnect` | GoodbyeLosesNothing |
| `late_write` | a write after the hang-up is taken | GoodbyeLosesNothing |
| `silent_loss` | an unreadable batch is dropped unsaid (ukza-831.95) | NothingLostUnsaid |
| `silent_reset` | a reset is not told | NothingLostUnsaid |
| `unreserved` | `Close` has no reserved slot and is dropped when the stream is full | BothSidesAgree |
| `flattened` | every close is sent as `Normal` | BothSidesAgree |
| `terminals_flattened` | sessiond's terminal server sends every end of the circuit it relays as `Close` with reason `Normal`, tells no reset or loss, and ends a caller's circuit as `Normal` when the TCP or SSH connection beneath it fails (before usrv-6so.189.30) | BothSidesAgree |
| `read_past_close` | the session reads on after `Closed` | EndsOnce |
| `drain_after_close` | the window is delivered after the `Close` | NoDataAfterClosed |
| `stale_call` | a placed call is forgotten after the next is placed | IdsNeverConfused |
| `reset_dropped` | a reset the session has no room for is dropped | ResetHeard |
| `unbounded` | the goodbye's wait has no bound | EveryCircuitEnds |
| `cut_goodbye` | as built: the engine ends the link at once when the session lets go of its stream after its `Disconnect` (ukza-831.99); usrv's half, letting go before the `Disconnect` reached the engine, is fixed (usrv-6so.189.53) | GoodbyeLosesNothing |
| `disc_undrained` | as built: a far end's DISC closes with acknowledged data undelivered (ukza-831.100) | NothingLostUnsaid |
| `close_drops_reset` | as built: a close drops a reset still waiting for room (ukza-831.101) | ResetHeard |

`circuit_lifecycle_terminals.cfg` is sessiond's terminal server
(`sessiond/src/terminals`) in the engine's place: the far station is
the telnet or SSH caller, and the link is the in-memory pair between
the caller's bridge and the circuit sessiond relays.  The pair drains
what was sent before its close, as `DiscDrains` and `GoodbyeWaits`
say, and the relay waits for room for its `Close`, as `ReservedClose`
says.  The server never times out or shuts a circuit down, so those
steps are behaviour the model allows and the server does not take.
It checks one circuit, one piece written and two read, one message on
the stream beside `Close`, and one failure, and holds every
invariant.

Left out, as not bearing on what is checked: AX.25, NET/ROM and
ROSE themselves (sequence numbers, timers and windows are an
acknowledgment that may come, a timeout that may fire, and a bounded
window); more than one circuit on a link; ROSE, whose clear does not
wait for what is owed; listener backlogs; datagrams, the monitor,
the counts a client may ask a circuit for, and the read-only calls.

## Alternatives considered

**One multiplexed stream for every circuit.**  Rejected: it
reintroduces head-of-line blocking between unrelated circuits.
AX.25 already imposes that, since RNR stops a link and everything on
it; NET/ROM's choke flag — bit 7 of the opcode byte — exists so one
busy circuit need not stop the rest.  Multiplexing would reimpose
what the protocol works to avoid.

**usrv as the server, ukza connecting to it.**  Rejected: ukza would
have to know where usrv is, and every station would configure the
relationship twice.

**Reporting every inbound circuit and letting usrv filter.**
Rejected: usrv holds the service configuration, so it can say what
to listen for, and a filter on the wrong side means ukza answers
callers nobody serves.

## What this does not do

* **No circuit resumption.**  If the connection between usrv and
  ukza drops, every circuit on it is gone, and so is every listener.
  Resuming a link whose application state vanished would present the
  far end with a circuit that has forgotten the conversation.
* **No PID selection within a circuit.**  Datagrams name their
  protocol; circuit data does not.
* **No circuits over ARNGLL.**  ARNGLL is datagram-oriented:
  `SendMsg` and `RecvMsg` are the whole of it at this interface, and
  no listener, endpoint, circuit or circuit address names it.
* **No writing to the routing tables.**  usrv reads them for the
  node's display commands.  What routes exist is what ukza is
  configured with and what it learns on the air.

## Where the interface lives

The proto is the `usession` crate, a sibling of usrv and ukza, and
both depend on it by path.  Neither owns it and neither vendors a
copy, so there is no snapshot to drift and no question of which side
is authoritative.  `modem.proto` shows what the alternative costs:
it exists twice, once in ukza and once in timberwolf, and stays
identical only by hand.

This document governs the proto.  Change them together.

## Order

1. This document approved, and the proto with it.  **Done:** the
   contract is agreed and `usession` holds it.
2. ukza's prerequisites (ukza-7fy.1): the session-facing half of its
   link machinery — session requests reaching the link thread,
   constructing connect and data requests, draining received data,
   routing indications instead of logging them.  None of it depends
   on gRPC.
3. ukza serves `Sessions`, AX.25 first.
4. usrv's `Connector` becomes the client.  **Done:**
   `core::engine::Attached` speaks this interface, and noded builds
   it when the configuration's `tnc` section names where ukza is.
   `Unattached` does not retire: it is what a station with no engine
   configured runs on, and the local services work there.  Every
   call the interface offers has a consumer: `Listen`, `Accept` and
   `Connect` are the sessions; `SendMsg` and `RecvMsg` move APRS;
   `Ports`, `Routes` and `Status` answer PORTS, NODES, ROUTES and
   LINKS; `Monitor` is the source of the monitor and of MHEARD.
   `noded/tests/ukza.rs` proves a call through a live ukza.
5. NET/ROM, then INP3, then ROSE as ukza supports them; ARNGLL is
   datagrams, and is below.  The client listens for all of them and
   dials ROSE, from the node
   prompt too, and a ROSE caller gets a session as the operator
   `Established.user` names.

usrv's outbound call was `core::transport::Route`, misnamed under
this design — it names an address, not a route.  It is
`core::transport::Endpoint` now, the interface's own name for what a
circuit is opened to, and converts to the wire `Endpoint` the way
`station::Id` converts to `Station`.

## What the client does not do

Written down from building it, so the next reader does not rediscover
them:

* **A caller is the operator the engine names, else the address.**
  `core::session::Info` names each end as the interface does — a
  station or an X.121 number — and the operator behind the circuit
  where `Established.user` reports one; the station listens for
  whatever is dialled over ROSE, since no service addresses an X.121
  number.  A NET/ROM or ROSE caller gets a session as that operator,
  with the node or the X.121 number as the session's remote.  A ROSE
  caller the engine
  names no operator for is an X.121 number and nothing else, so the
  router declines the circuit rather than run a session under a name
  that is not theirs.
* **A link the node places names who placed it.**  `CONNECT` places
  an AX.25 link from the callsign of the user who typed it, as LinBPQ
  does (`Cmd.c`, `CMDC00`), so the far end hears and lists the
  operator rather than the node.  A user who arrived over the air
  calls with the SSID flipped, 15 less the SSID, so the same
  callsign and SSID are not on the air twice; a telnet, SSH or web
  terminal user calls as the callsign they logged in as.  A user
  whose callsign is the station's calls as `station.ax25_callsign`,
  the station's own when unset, the sibling of
  `station.netrom_callsign`, which is the callsign NET/ROM circuits
  are addressed to.  The far end decides what an arriving link is for
  by the callsign that sent it: LinBPQ takes a link from a station it
  knows as a node, from a NODES broadcast, to be an inter-node link
  and expects NET/ROM on it, so a node whose only callsign is its
  NET/ROM one cannot reach LinBPQ's node prompt over AX.25 at all.
  The engine places a call from any callsign on the port the call
  names and delivers the answers to the link it holds; with no port
  named, the source must be one a port of the engine answers on.
* **The node's own alias is an endpoint the node service names.**  A
  NET/ROM listener advertises the aliases the services configure,
  each with its configured quality; the node's command interface is
  a service like the others, `services { node { address { netrom
  "LEMHUB" quality=200 } } }`, and its alias reaches the callsign
  NET/ROM circuits are addressed to.  ukza has no node alias of its
  own: an alias advertised for its own callsign is the one in the
  header of every NODES broadcast it sends (Dan, 2026-09-15: KZPAD is
  the name of a NET/ROM endpoint, not the node alias).  The prompt and
  INFO show the same alias.  A service's alias is a different matter: a
  NET/ROM connect request names a callsign, not an alias, so an
  alias advertised as reaching the node's own callsign arrives as a
  circuit to that callsign and the engine cannot report the alias as
  what was called.  LinBPQ pairs each application alias with the
  application's own callsign, and so does usrv: a service's aliases
  are advertised as reaching the service's own callsign, by a NET/ROM
  listener on that callsign, and a service that advertises an alias
  without answering on a callsign is a configuration error
  ([services-config.md](services-config.md)).
