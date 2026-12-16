---
title: The urf Packet Radio Application Programming Interface
author: Dan Cross
callsign: KZ2X
email: crossd@gmail.com
status: Draft
date: 2026-12-15
version: 0.2
---

# The Packet Radio Application Programming Interface

This document introduces an Application Programming Interface
(API) for programs communicating in amateur radio packet networks.

## Definitions

The following terms are used throughout this document:

- **station**: a node in a packet radio network, identified by
  protocol-specific addresses.
- **provider**: An implementation that exposes this interface,
  usually in the form of a long-running server process.
- **endpoints**: A software object created by the provider that
  represents an association between a program and a protocol-specific
  address.  An endpoint is associated with an event stream.
- **calls**: A connection to, or connection request from, a
  remote station is made by placing or receiving a "call".  A
  program creates an outgoing connection by issuing an RPC to
  "dial" some remote address; it receives incoming call
  notifications by "binding" an address (thus creating an endpoint),
  and looking for "Ring" events that arrive on the endpoint's
  event stream.  The program may selectively `Answer` the call,
  or `Reject` it (with an optional rejection reason).
- **circuits**: Fully established connections between stations.
  Connected AX.25 links, NET/ROM transport circuits, and ROSE virtual
  calls are all circuits.  Programs `Attach` a stream to a circuit
  to send and receive Data packets, issue inband control requests, and
  receive status notifications about those requests.
- **packet**: a logical unit of data sent or received on a circuit.
  Internally, packets may be fragmented across multiple frames,
  depending on size, dynamic channel conditions, and so on.
- **unconnected packets**: packets sent or received that are not
  part of a circuit.  AX.25 UI frames and ARNGLL data frames are
  unconnected packets.
- **monitor**: a program may issue a `Monitor` RPC to create a
  stream of the _frames_ sent and received by the station, and
  of other nearby stations.
- **frame**: a discrete, indivisible, link layer data packet.
  Unconnected packets are always sent and received as frames.

## Purpose and Goals

After removal of the AX.25, NET/ROM, and ROSE protocols from the
Linux kernel in spring, 2026, many amateur radio operators
running packet radio stations using that implementation began
looking for alternatives.

Full-featured projects like LinBPQ and JNOS2 that implemented
AX.25 and NET/ROM exist, but they are monoliths that also tightly
integrate infrastructure like a node and BBS.  Similarly,
programs like Dire Wolf implement AX.25, but are tightly coupled
with a software modem.  Furthermore, to our knowledge, nothing
outside of Linux has implemented ROSE recently.

At the same time, it was observed that AX.25 and ROSE descended
from telecommunications-centric protocols, in particular X.25:
AX.25 is descended from the X.25 link layer, and ROSE is an
implementation of the X.25 packet layer on top of AX.25.  NET/ROM
is not a direct descendant of X.25, but was clearly influenced by
it via AX.25.  All are a closer match to the OSI networking model
than the Internet model, but the Linux implementations were
exposed through the BSD sockets interface, which itself is
largely an implementation of the ARPAnet sockets model.  While
nominally protocol-independent, it is highly aligned with the
Internet protocols.  Decoupling from the Linux kernel freed us to
explore a much wider design space and prior art.  Sockets were,
of course, a strong influence, but other antecedents include
X/Open's XTI, and event driven models from non-Unix systems.

The result is this document, which describes the KZ2X `urf`
packet radio API, a programming interface providing access to
packet radio protocols.

The goal is to provide a portable, implementation- and
language-independent programming interface built on modern
technology that decouples the protocol implementations in
standalone servers from the programs using them to communicate
in packet radio networks.

## Basic Theory of Operations

We define a gRPC-based interface exposed by a **server** program
acting as a **provider**,  and used by **client** programs for
communication using packet radio protocols.  We define a set of
RPCs for creating and destroying connections, exchanging data
over connections, sending and receiving unconnected packets,
monitoring traffic, performing various control operations on both
connections and the provider as a whole, and querying the state
of the system.  The information exchanged in those RPCs is
defined by a set of protocol buffer messages.

In broad conceptual terms, we may draw an analogy with the Linux
implementation by describing the RPC interface as analogous to
sockets, and a provider implementing this interface in a server
as analogous to the kernel-resident protocol stack.  RPC clients
are analogous to programs that use the protocols via the sockets
interface.  Fundamentally, we decouple programs communicating
over these protocols from the implementation of the protocols
themselves.

For instance, a node or BBS program in this context is a client
of the server acting as the provider, but a program to call out to
other systems (analogous to the ax25-apps `axcall` program) would
be another client.  Multiple clients might coexist and run
simultaneously on the same system, making use of the provider to
multiplex these across multiple logical connections, and so on:
an operator may choose to run a BBS program, for example, while
simultaneously using an `axcall`-like program to interactively
connect to another system.  In all cases, the various client
programs---the BBS, the call program, and so on---are mostly
unaware of the details of the underlying protocols, which are
isolated in the provider/server.  Other than that, details of
what client programs do and how they are implemented is mostly
beyond the scope of this document.

While similarly beyond the scope of this document, it is
assumed that the server connects to one or more **modems** via
a separate interface, sending frames to and receiving them from
those modems, to effect the actual communication.  The server
then implements each of the protocols itself, hosting their
various state machines, timing loops, handling their routing
requirements, and so forth.  Note that an implementation may
choose to incorporate the modem directly, but is not required to
do so: the interface is deliberately decoupled from the detailed
characteristics of the physical layer, just as how with Linux,
one may use TCP/IP over an Ethernet interface, over a WiFi
adapter, encapsulated in PPP over some kind of serial line,
and so on.

Presently, the API exposes support for:

* AX.25 (both connected and unconnected modes)
* NET/ROM
* The ROSE X.25 packet switch
* ARNGLL

Note that ARNGLL is an unconnected link-layer protocol.

The interface is described in telephony terms: for
connection-oriented protocols, clients place "calls" to remote
stations by using an RPC to "dial" them.

Programs that wish to receive incoming calls use a "bind" RPC
to create an "endpoint" associated with a protocol-specific address;
they then issue a "listen" RPC to retrieve a stream of events
on that endpoint; among defined events are calls from remote
stations.  The program may then choose to "answer" or "reject"
those calls, in a protocol-specific manner: for instance, ROSE
supports optionally providing a reason with a rejection.

Once circuits are established, programs "attach" a stream to
them, and use the stream to send and receive data packets and
inband control requests.

Finally, they may "hang up" or "disconnect" to end the "call"
and tear down the circuit.

For unconnected protocols (e.g., AX.25 UI frames and ARNGLL),
RPCs are provided to send discrete packets; for endpoints bound
to a specific ID, unconnected frames sent to that ID arrive as
events on the endpoint's event stream.

Additional RPCs are defined to add, remove, and query routes
for protocols that support it, to configure specific parameters
for nearby stations, query active circuits, usage statistics,
and so on, and a "monitor" RPC lets station operators listen
to incoming and outbound traffic.

## Technology Overview

The interface is defined in terms of gRPC, a standard, portable,
widely-used RPC implementation with broad language support.
Messages exchanged in RPCs are defined with Google's Protocol
Buffers ("protobuf").

Some of the RPCs we define are "unary" RPCs; that is, RPCs that
take one request message, and return one response message; others
are "streaming" RPCs, that exchange a stream of requests and
responses.

Every unary RPC takes a specific type of request message, and
returns a specific type of response message.  We parameterize
each protocol in terms of its own set of protocol-specific
messages, so that, for example, an attempt to send an unconnected
AX.25 frame on a connected NET/ROM circuit results in a gRPC
error.

Every event a protocol reports, such as a connection refusal,
a timeout, or a ROSE clear, is returned to the client as a
typed event.

The actual interface is defined in `.proto` files.  There is a
single shared package, `packet.v1`, and one package per protocol:

* `packet.v1.ax25`,
* `packet.v1.netrom`,
* `packet.v1.rose`,
* `packet.v1.arngll`

The corresponding `.proto` files define all messages and their
fields, and all RPCs.

### RPCs

The following RPCs are defined:

| Service | RPC | Kind | Purpose | Section |
|---|---|---|---|---|
| `packet.v1.Packet` | `Register`, `Unregister` | unary | Start, resume or end a client | Clients |
| | `Bind`, `Close` | unary | Create an endpoint and associate it with a protocol-specific address; release it | Endpoints |
| | `Answer`, `Reject` | unary | Answer a ringing call; reject a ringing call or abandon a dialed one | Answering Calls, Placing Calls |
| | `SendPkt` | unary | Send one unconnected packet | Unconnected Packets |
| | `CircuitStat` | unary | A circuit's figures | Information and Statistics |
| | `Monitor` | server stream | Watch frames and stations heard | Monitoring |
| `packet.v1.<protocol>.<Protocol>` | `Listen` | server stream | What arrives at an endpoint | Endpoints |
| | `Dial` | server stream | Place an outgoing call, and follow its progress and outcome | Placing Calls |
| | `Attach` | bidirectional stream | A circuit's packets and control | Circuits |
| `packet.v1.Station` | `Configure`, `Configuration` | unary | Set and read the station identity | Identity |
| | `NeighborAdd`, `NeighborRemove`, `NeighborStat` | unary | Static neighbors, and the neighbor table | Neighbors |
| | `RouteAdd`, `RouteRemove`, `RouteStat` | unary | Static routes, and the routing tables | Routes |
| | `Info`, `Ports`, `Objects` | unary | What the provider offers, and what is open | Information and Statistics |

Each protocol package has a service of its own holding the streams,
because a stream's messages are that protocol's: `rose.Rose.Attach`
carries ROSE packets and nothing else.  `arngll.Arngll` has `Listen`
only; ARNGLL has no calls.

---

## Notation

We write a message by its name, with the fields that matter in braces:
`Closed{ax25{DISCONNECTED}}` is a `Closed` event whose AX.25 arm
carries the reason `DISCONNECTED`.  A protocol's own message is
written with its package name, as in `ax25.Circuit`.  The **far end**
of a call is the station at the other end of it.

## Objects and Descriptors

A client works with a small number of kinds of object, all of which
the provider creates and owns on the client's behalf.  The client
itself is the first: a program becomes a client by registering, and
everything else it holds belongs to that registration.  An
**endpoint** is a name the client has claimed, such as a callsign, at
which incoming calls and unconnected packets arrive.  A call that the
client has placed but that has not yet connected is a **dialed** call;
a call that has arrived at one of its endpoints and that it has not
yet answered is a **ringing** call.  Either kind of call, once
connected, becomes a **circuit**.

Each of these objects lives until the client ends it, or until the
provider ends it for one of the reasons given under "Object
Lifetimes".  In particular, an object does not end when the stream
the client uses to watch it ends.  Most objects are created and ended
by unary RPCs, and their events flow on streams opened on them:
`Listen` on an endpoint, and `Attach` on a circuit.  `Dial` is the
exception: it places a call and returns the stream of that call's
progress in one RPC.  Because objects outlive their streams, a client
that loses its connection to the provider can reconnect and pick up
where it left off.

A call's state determines its kind of object, and each kind accepts
only the operations its state allows.  A dialed call can be followed
or abandoned, but it cannot carry data, because it has not connected;
a ringing call can be answered or rejected; only a circuit carries
data.  So a request that a call's state forbids cannot be written at
all, rather than being refused when it arrives.

The provider names each object with a **descriptor**, an opaque value
that only it can make.  Descriptors are typed both by kind and by
protocol: an `ax25.Circuit` and a `rose.Circuit` are different message
types, as are a `rose.Circuit` and a `rose.Ringing`, so a client
cannot pass one where the other is expected.  Where a request carries
parameters particular to a protocol, such as the cause a ROSE clear
should carry, the descriptor and those parameters travel together in
that protocol's arm of the request.  (DS1)

A client cannot construct a descriptor.  The provider binds each one
to the object it names, including its kind and protocol, so that a
made-up descriptor, one belonging to another client, and one presented
as the wrong kind are all simply unknown: `NOT_FOUND`, with the reason
`UNKNOWN_DESCRIPTOR`, and the three cases are not told apart.  A
keyed MAC over the object's number, kind and protocol is one way to
do this.  (DS2)

The provider never reuses a descriptor while it runs, so it can tell
an object it has forgotten from one it never issued, and a request on
a forgotten object is refused with `NOT_FOUND` and the reason
`FORGOTTEN`.  Each descriptor also names the run of the provider that
issued it, its **instance**; a descriptor from an earlier instance is
refused with `FAILED_PRECONDITION` and the reason `STALE_INSTANCE`.
The instance is checked before anything else, since a provider has no
means of checking the rest of a descriptor that an earlier instance
made.  `Reject` and `Close` are exceptions to both refusals, for the
reason given under "Ending a Circuit".  (DS3, DS4)

Besides its descriptor, each object has a **number**, unique within
the instance.  Numbers appear in logs and in the station's listing of
what is open, and anyone may see them; but a number names nothing in
a request.  Only the object's owner holds its descriptor, and the
listing gives a client the descriptors of its own objects as well as
their numbers.  A client that lost its connection before it read the
reply to a `Bind` or an `Answer` finds there what the request made.
(DS5)

## Addresses and Values

Each protocol has its own package, with its own address types,
requests, events and descriptors.  Where a request or event might
concern any of several protocols, it is a `oneof` whose arms are those
protocols' messages; no message carries a protocol tag next to fields
whose meaning depends on it.  (TY1)

The protocols address stations differently.  An AX.25 address is a
callsign and an SSID, and a frame may carry a path of up to eight
digipeaters.  A NET/ROM address names both a node and a user, each a
callsign and SSID, and a node may also be known by an alias.  A ROSE
address is an X.121 address together with a callsign, and a ROSE call
may carry a path of up to six digipeaters.  An ARNGLL address is a
HAM-64 address, and an ARNGLL frame is addressed to one station, to all
stations, or to a multicast group.  A group belongs to IPv4 or to IPv6,
and is named by the last three octets of the IPv4 multicast address or
the last seven of the IPv6 one, in the order the address is written,
since that is all of the address that a HAM-64 address can hold.

The values themselves are constrained as follows.  A callsign is one
to six characters drawn from `A` to `Z` and `0` to `9`; clients send
upper case, and the provider folds any lower case it receives to upper
rather than refusing it.  An SSID is a number from 0 to 15, and an
endpoint may leave its SSID open to mean any SSID of its callsign.  A
NET/ROM alias is one to six characters from the range NET/ROM allows
on the wire, 0x20 to 0x7A, folded to upper case, with trailing spaces
treated as padding.  An X.121 address is a DNIC of exactly four
digits and a national number of exactly six, held in separate fields.
A HAM-64 address is one to twelve characters from `A` to `Z`, `0` to
`9`, `/` and `-`, folded to upper case.  (TY2 to TY6)

An AX.25 PID is a number from 0 to 255, but a circuit or an
unconnected packet may not use a PID the provider uses for its own
protocols: 0x01 for ROSE, 0x08 for segmentation, and 0xCF for
NET/ROM.  A raw frame, described under "Unconnected Packets", may use
any PID.  (TY7)

A **port** is a channel on which the provider sends and receives
frames: a radio channel served by a modem, or a wire such as an IP
path.  Ports are named by one to thirty-two characters from the
letters, digits, `-` and `_`, and the names are case-sensitive.  A
request naming a port the provider does not have is refused with
`INVALID_ARGUMENT` and the reason `NO_SUCH_PORT`.  (TY8)

Every enum's zero value is `*_UNSPECIFIED`, and the provider never
sends it.  A request that leaves a required enum unspecified is
refused.  A client that reads zero, or a value it does not know, in an
event should treat the field as unknown to it rather than as an
error, so that providers can add values without breaking older
clients.  (TY9)

A request that breaks any of these rules, or a range stated in the
proto files, is refused with `INVALID_ARGUMENT` and the reason
`MALFORMED`, and the status names the offending field.  Inside the
provider and inside a client, values are kept as already-checked
types, so that nothing downstream has to check them again.  (TY10)

## Clients

A program calls `Register` before anything else.  The reply gives it
its client descriptor, the provider's instance, and two durations
described below: the grace period and the retention period.  (CL1)

Every other RPC carries the client descriptor in its request metadata,
under the key `packet-client-bin`, and acts for the client it names.
An RPC without one is refused with `NOT_REGISTERED`.  The descriptor
travels with each request because a connection does not identify a
client: a gRPC library replaces a failed connection without telling
the program, and a proxy may carry the requests of several programs on
one connection.  It follows that a program may be several independent
clients on a single connection, by registering more than once.  (CL2)

Connections fail, and a client should not lose its callers because
one did.  So when a client falls out of contact, meaning that it has
no RPC or stream in progress, the provider keeps the client and
everything it holds for a **grace period**.  Any request the client
makes within that time puts it back in contact, and it finds its
endpoints, calls and circuits as it left them.  Meanwhile, calls it
was dialing have gone on, and the far ends of its circuits have been
held off with the protocol's flow control rather than allowed to send
into the void.  Whatever was lost in the gap is reported exactly, as
described under "Data and Flow Control"; no data is replayed.  If the
grace period ends first, the provider reaps the client and everything
it held.  A provider sets its own grace period and reports it in
`Register`'s reply.  It is never zero, since a client with no stream
open is out of contact between any two of its requests.

A program that has lost its connection calls `Register` again, giving
its client descriptor, to **resume** the client.  The reply says
whether the client was resumed, and any stream the client still had
open ends with `ABORTED` and the reason `REPLACED`, so that a stream
left behind on a dead connection cannot compete with the one that
takes its place.  The program then opens its streams again.  If the
client has been reaped in the meantime, `Register` makes a new one and
the reply says that nothing was resumed.  (CL3, and see "Object
Lifetimes")

`Unregister` ends the client at once, as if its grace period had run
out.  Like the other ways of ending something, it may be repeated:
unregistering a client that has already been reaped succeeds.  (CL4)

Both ends of a connection send HTTP/2 keepalive pings, at an interval
the provider publishes in `Info`, and each permits the other's pings
at that interval.  A connection that misses a ping is lost, and the
streams on it end.  (ST9)

When the provider restarts, every RPC in progress fails with
`UNAVAILABLE`.  When the program reconnects, its old client descriptor
belongs to the previous instance, so `Register` refuses to resume it
with `STALE_INSTANCE`, and the program registers anew.  Everything it
held is gone.  A program that restarts, on the other hand, leaves its
old client to be reaped when the grace period ends, unless it saved
its client descriptor and resumes.  (IN1 to IN3)

## Endpoints

To receive calls or unconnected packets, a program binds a name with
`Bind`, which creates an **endpoint**.  The reply, `Bound`, gives the
endpoint's descriptor and the answer time and backlog it was granted,
both described under "Answering Calls".  What the name consists of
depends on the protocol.  An AX.25 endpoint names a callsign and an
SSID, or any SSID of the callsign, and the ports it is bound on, or
all of them.  A NET/ROM endpoint names a callsign and an SSID, or any
SSID of the callsign.  One that names its SSID, and so a whole address,
may also name aliases to advertise in NODES broadcasts, each with its
quality.  Any number of aliases may stand for one address, as KZCHAT,
KZBBS and KZNODE may all stand for KZ2X-3, and every one of them is
advertised.  An endpoint that leaves the SSID open may name none, since a
broadcast must say which address an alias stands for.  A ROSE endpoint names an X.121 address and a
callsign.  An ARNGLL endpoint names an address on a port, and any
multicast groups whose packets it wants.  An endpoint
always names a callsign; there is no endpoint for every callsign at
once, since on a shared channel that would mean answering other
stations' calls.  (BN1)

A name belongs to one client at a time.  A second client's attempt to
bind a name that is already held is refused with `IN_USE`, and an
alias can be advertised for only one address at a time
(`ALIAS_IN_USE`), so a client cannot advertise the alias that the
station's identity gives its NET/ROM node.  If `Configure` gives the
node an alias that an endpoint already advertises, the alias is the
node's: the provider stops advertising it for the endpoint, which
remains bound to its address, and advertises it for the endpoint again
if a later identity gives it up.  Where endpoints overlap, the more
specific one wins: an endpoint naming a particular SSID takes
precedence over one that leaves the SSID open, and one bound on a
particular port takes precedence over one bound on every port.  So a
station can bind `KZ2X` with any SSID as a catch-all, and still let
another client bind `KZ2X-7` for a service of its own.  (AN8)

A name may be bound before the station's identity is configured.  A
NET/ROM or ROSE endpoint bound then takes effect when its protocol
starts.

Binding a name also means that a call placed at this station to that
name reaches the endpoint directly, without going over the air.

`Listen` opens a stream of everything that arrives at an endpoint, in
the order it arrives.  A `Ring` event delivers a ringing call, with
its descriptor, the caller, the address the call was made to, and the
path it took.  An `Unanswered` event says that a ringing call's answer
time ran out before the client answered it, and an `Abandoned` event
that the call ended before that for another reason: the caller gave
up, or the endpoint was closed.  It carries the cause.  A `Refused`
event says that a call was turned away because too many were already
ringing.  A `Received` event delivers an unconnected packet addressed
to the endpoint, with its source, path, port, time of arrival and
details of how it was received.  A `PortChanged` event says that a
port the endpoint is bound on changed a published attribute, such as
the largest frame it will carry.

A `Listen` stream delivers each ringing call once.  If the client
opens a new `Listen` on the same endpoint, the new stream replaces
the old one, and calls that are still ringing are delivered again on
it.  (AN7)

A client that falls behind may miss some events, but it is always
told so.  `Listen` may drop `Refused` notices and received packets,
never a ringing call, and it reports every drop, in order, with a
`Dropped` event giving the count.  Unconnected packets that arrive
while no `Listen` is open are counted too, and the next `Listen` begins
by reporting them.  The monitor behaves the same way when its client
falls behind.  (ST8)

`Close` releases an endpoint.  Calls still ringing on it are rejected,
the aliases it advertised are withdrawn, and calls to its name stop
reaching this station's clients.  Circuits that were answered from
it are not affected: closing an endpoint never drops a connected
call.  The endpoint's `Listen` stream delivers what is left, including
an `Abandoned` for each call that was ringing, and ends normally.
(AN6)

## Answering Calls

The provider never completes an incoming call on a client's behalf.
When a call arrives for a bound name, the provider leaves it
unanswered and delivers a `Ring` on the endpoint's `Listen` stream:
an AX.25 SABM goes without a UA, a NET/ROM CONNECT REQUEST without a
CONNECT ACK, and a ROSE CALL REQUEST without a CALL ACCEPTED.  The
caller's own retransmissions of the call while it rings are the same
call, not new ones.  (AN2)

The client then decides.  `Answer` completes the call, sending the
protocol's acknowledgment, and returns `Connected` with the new
circuit's descriptor and what was established; options given with
`Answer` apply to the circuit from the start.  `Reject` refuses the
call: AX.25 answers with DM, NET/ROM with a CONNECT ACK carrying the
choke flag, and ROSE with a CLEAR REQUEST carrying the cause and
diagnostic the client gives, or the provider's own if it gives none.
Only ROSE can carry a reason to the far end.  (AN3)

Answering can race other events.  If the answer time has already run
out, or the caller has given up, or the endpoint has been closed,
`Answer` returns `Failed` with the reason.  Either way a call is
answered or rejected exactly once.  The provider remembers how a call
ended for the retention period, so that a client that lost the reply to
an `Answer` can send it again, and is given the same circuit.  (AN3)

A call that nobody answers must not ring forever.  Each endpoint has
an **answer time**; when a ringing call outlasts it, the provider
rejects the call and delivers `Unanswered`.  The far end sees exactly
what it would see if the name were answered for but nobody had bound
it: an AX.25 DM, a NET/ROM CONNECT ACK with the choke flag, or a ROSE
CLEAR REQUEST with cause 0x05 (network congestion) and diagnostic
120.  An answer time should be shorter than callers' usual retry
span, so that a caller hears a refusal rather than giving up in
silence.  The provider sets default answer times for each protocol,
and a client may ask for a longer one when it binds.  What is granted,
which `Bind`'s reply gives, is never shorter than the default and
never longer than a maximum the provider allows.  (AN4)

A call for a name the provider answers for, but which no client has
bound, is refused at once in the same way.  A call for a name the
provider does not answer for at all is not its business, and is
ignored without reply; on a shared channel, most calls are between
other stations.  A name is answered for only in its own protocol: an
AX.25 call to a callsign that is bound only as a NET/ROM endpoint is
not for this station.  An endpoint also has a **backlog**, the number
of calls that may ring on it at once; calls beyond it are refused in
the same way, and `Listen` reports each with a `Refused` event.  A
client may ask for a backlog of 1 to 1024 when it binds, and gets 16
if it does not ask.  (AN5)

## Placing Calls

`Dial` places a call, and returns a stream on which the client
follows it.  What the call names depends on the protocol.  An AX.25
call names its destination and source, and may give a route, which is
a port and a digipeater path, and a link mode, which is a modulation
and a framing.  A NET/ROM call names its
destination, either a node's callsign or an alias, its source user,
and optionally the neighbor through which to send it.  A ROSE call
names a destination address, optionally the callsign to call there,
the source user, and optionally the digipeaters through which the
switch at that address is to reach the station called.
Any of them may carry options for the circuit, each at most once.
Every `Dial` also
carries a request ID of one to sixty-four bytes that the client
chooses, unique among its own calls, whose use is described below.
(LC1)

A call is placed either from an endpoint the client holds, in which
case the endpoint's name is the source, or from an address that no
other client holds.  An endpoint that leaves its SSID open must say
which SSID a call comes from.  Naming as the source an address another
client holds is refused with `IN_USE`.  The same is true of the user
a NET/ROM or ROSE call is placed for.  (BN2)

The provider routes every call.  If the request gives a route, the
provider uses it; otherwise it uses what the station has configured
for the destination, and failing that, a route of its own choosing.
A call to a name bound at this station reaches it directly, unless
the request gives a route that leads elsewhere, such as through a
digipeater.  An AX.25 route may name digipeaters and leave out the
port, and the port is then the one on which the first hop is a
configured neighbor; if it is a neighbor on more than one, the request
does not say enough, and is refused with `INVALID_ARGUMENT`.  A
NET/ROM call to an alias reaches a node advertising that alias, and
`Connected` says which node.  When there is no route at all, the call
fails with the reason `NO_ROUTE`.  (RG1 to RG3)

The stream `Dial` returns begins with the dialed call's descriptor.
It then carries the call's progress, whatever the protocol has to
report: for AX.25, each SABM attempt, the outcome of XID negotiation,
and a digipeater heard repeating the call; for NET/ROM and ROSE, the
link to the first neighbor coming up, and NET/ROM's attempts.
Finally it carries exactly one outcome, `Connected` with the new
circuit or `Failed` with the reason, and ends.  Because the stream's
messages are the protocol's own, each protocol's `Dial` belongs to
that protocol's service.  (DL1)

A connection can be lost while a call is still being placed, and the
client then needs to find the call again.  The request ID is how it
does so.  After resuming its registration, the client sends the same
`Dial` again, with the same ID.  The provider recognizes the ID,
places no new call, and streams the existing call's current state:
its descriptor, then its latest progress, or its outcome if it has
one.  This also covers a client that lost its connection before it
saw the descriptor at all.  The provider remembers an ID, and the
call's outcome, for the retention period after the outcome is known.
Sending an ID again with different parameters is refused with
`INVALID_ARGUMENT`.  (DL2)

`Reject` on a dialed call abandons it.  The client's side ends at once:
its stream ends with `Failed` and the reason `ABANDONED`, and it will
never see `Connected`.  If the call has already connected when the
`Reject` arrives, there is nothing left to abandon; `Reject` reports
that the call had connected and changes nothing, and the client ends
the circuit as it would any other.  What the far end sees depends on
the protocol.  AX.25 follows the specification's rule for a
disconnect requested while a link is being set up: the attempts go
on, and if the far end answers with a UA after all, the link is
disconnected at once.  NET/ROM stops sending CONNECT REQUESTs, and a
CONNECT ACK that arrives afterwards is answered with a DISCONNECT
REQUEST for the circuit it made.  ROSE
sends a CLEAR REQUEST, with the client's cause if it gives one.
Ending the stream `Dial` returned, by contrast, abandons nothing, so
that a lost connection never costs a client a call the grace period
would otherwise have kept.  (LC4)

## Circuits

### What a Circuit Reports

When a call connects, `Connected` gives the new circuit's descriptor
and what was established: the addresses and path; whatever the
protocol negotiated, such as AX.25's version, modulus, window and
maximum frame size; the largest packet the circuit takes as one
write; and the link it runs over, meaning the port, whether that port
is a radio or a wire, the modulation and framing in use, the bit rate,
and the largest frame.  For NET/ROM and ROSE, the link described is
the one to the first neighbor.

The port and the modulation and framing do not change while the
circuit lasts.  A call answered keeps the mode its caller used; a call
dialed keeps the mode it was placed in.  The negotiated values can
change, through options set on the circuit, and a NET/ROM or ROSE
circuit's first neighbor can change when its route does;
`CircuitStat` always gives the current values.  (LM4)

### Attaching

A client reads and writes a circuit through a single `Attach` stream.
The stream belongs to the circuit's protocol: an AX.25 circuit's
stream carries AX.25 data and control, and a ROSE circuit's carries
ROSE data and control, so nothing written on one can belong to
another protocol.  (CO3)

The first message on the stream names the circuit and tells the
provider how far the client has read: the number of bytes of data, and
the last of the circuit's events.  The provider answers with
`Attached`, which reports how many bytes of the client's data it has
accepted, and then sends whatever the client has not yet seen.  A
stream whose first message is anything else is refused with
`NOT_ATTACHED_FIRST`.  (ST1)

From then on, the client writes data and `Control` messages, and
reads data, events and `ControlResponse` messages.  The data kinds
are the protocol's own: a `Data` message for AX.25 and NET/ROM, and
for ROSE either `Data` or `Qualified`, the latter being data sent with
the X.25 Q bit set.  The events are `Reset`, when the link or call has
been reset and carries on; `Loss`, when data has been lost; and
`Closed`, which is always the last thing the stream carries.  Each
event carries a sequence number, counted from one over the life of the
circuit rather than of the stream, and it is by that number that a
client attaching again names the last event it read.  The events after
it are sent again.  Data is not: the provider keeps no copy of what it
has delivered, and reports what went astray as described under "Data
and Flow Control".  Nor are the answers to `Control` messages; a client
that lost one reads the option again, or asks again to disconnect.

A circuit has at most one `Attach` stream at a time.  A new one from
the same client replaces the old, which ends with `REPLACED`; any
writes on the old stream that the provider had not yet accepted are
discarded, and `Attached` tells the client how much was accepted.  The
same is true of an endpoint's `Listen`, and of a `Dial` sent again
for a call that already has a stream.
(ST2)

### Packets

A circuit carries **packets**.  Each data message a client writes is
one packet, and the provider sends it as a unit.  A packet larger
than a frame is fragmented by the protocol's own means, AX.25 v2.2
segmentation, the NET/ROM more-follows flag or the X.25 M bit, and the
far end reassembles it.  How a provider cuts a packet into frames is
its own choice, within the circuit's paclen unless the protocol cannot
count that many fragments, but it never joins two packets into one.  In the other
direction, each data message the client reads is one packet, as the
far end sent it.  Where the protocol marks no boundaries, as on an
AX.25 link without segmentation, each frame arrives as a packet of its
own.  (PK1, PK2)

Each circuit reports the largest packet it will take as one write.  On
an AX.25 link without segmentation, that is the largest information
field the link allows, N1.  A larger write ends the stream with
`INVALID_ARGUMENT`, and leaves the circuit as it was.  A packet
arrives whole only at a far end that reassembles fragments; one that
ignores the continuation marking receives the pieces as separate
packets.  There are no stream and datagram modes, as there are with
sockets.  A client that wants a byte stream, or lines of text, builds
them from the packets itself.  (PK3)

### Data and Flow Control

Flow control on a circuit belongs to the reader, in both directions.
When a client stops reading, or its `Attach` stream ends for any
reason, the circuit carries on: the provider keeps receiving into the
protocol's window, and then holds the far end off, with AX.25 RNR,
the NET/ROM choke flag or X.25 RNR, until the client reads again.  It
never drops data to make room.  (ST3, ST4)

When the client writes, a packet counts as accepted when the provider
reads it from the stream.  Once the protocol's send window and the
provider's own queue are full, the provider stops reading, and the
client's writes wait on HTTP/2's flow control.  (ST5)

Because a stream can be lost with data in flight, both directions are
counted.  The provider counts the bytes it has delivered on each
circuit's streams; when a client attaches again and says it has read
fewer, the provider reports the difference as a `Loss` with the
reason `DETACHED` before sending anything new.  The count a client
gives is of bytes it has actually read, and the provider allows for
those an earlier `Loss` has already told it of.  In the other
direction, `Attached` says how much the provider accepted, so a
client that kept a copy can resend the rest.  (ST6)

Each end of the stream sets the HTTP/2 window it receives into, and
neither queues data beyond that window on the other's behalf, except
for a small number of messages that the provider publishes in `Info`.
A client should keep its window small, on the order of kilobytes: at
1200 bit/s, one mebibyte is nearly two hours of data, queued where no
reader can see it.  (ST7)

### Control

A client controls its circuit in band, by writing `Control` messages
on the `Attach` stream among its data, so that each request takes
effect at its place in the stream.  A `Control` may set one option,
read one option, or begin an orderly disconnect or an abort.  The
provider answers every `Control` with exactly one `ControlResponse`,
in the order the requests were written.  Setting an option answers
with the option's value as now in effect, which may differ from what
was asked for, or with a refusal, because the value is out of range
(`OUT_OF_RANGE`), or because the option cannot be changed on a live
circuit (`NOT_LIVE`).  Reading one answers with its value, or with
`NOT_LIVE` on a circuit that has no such option, as a loopback circuit
has no window.  A refusal is just a response; the stream and the
circuit carry on.  (CO1, CO2)

For example, a client that writes a burst of data, then a `Control`
shortening paclen, then more data, gets the old paclen for the first
burst and the new one for the rest.

Options are each protocol's link parameters: window, timers, retries,
paclen, an idle timeout, and so on.  Each protocol's `Option` message
has one typed arm per option.  `Dial` and `Answer` take a list of
options to apply as the circuit is set up, and `Control` changes one
at a time once it is running.  `Info` says which options can change on
a live circuit.

### Ending a Circuit

There are two ways to end a circuit, both written as `Control`
messages.  An orderly **disconnect** first sends everything the
client wrote before it, waits for the far end to acknowledge it, and
only then disconnects; while that happens, the client goes on
receiving whatever the far end still sends, until the protocol's
disconnect completes and `Closed` arrives.  None of the protocols has
a half-close, so a disconnect is not a one-way shutdown; it ends the
circuit once the data has drained.  An **abort** discards whatever is
queued and disconnects at once, and can also cut short a disconnect
already in progress.  On a ROSE circuit, either may give the cause and
diagnostic its CLEAR REQUEST carries.  Both are the last thing a client
says, except that either may be asked for again, and an abort may follow
a disconnect.  Data, or a request to set or read an option, written after
one ends the stream with `INVALID_ARGUMENT`, while the disconnect or
abort carries on.  The provider takes a client's writes in order, so an
abort behind packets it has no room to accept waits with them.  A client
that cannot wait attaches again, which discards those packets, and
writes the abort first.  (LC2, LC3, LC5)

A circuit that has closed keeps its cause until the client attaches
again and names the `Closed` event as read, or, failing that, for the
retention period.  `Closed` is always the last event on the stream:
data the far end sent before disconnecting, and that the provider
acknowledged, comes first.  Likewise, every reset and every loss is
reported before the `Closed` that follows it.  (LC7 to LC9)

`Reject` and `Close` succeed on any descriptor the client was given,
whatever has become of the object, and report what the provider found.
That includes an object the provider has forgotten, and one that
belonged to an earlier instance, of which nothing is left to end.
Ending something twice is not an error.  (LC6)

## Unconnected Packets

Some traffic belongs to no circuit: beacons, APRS, ID frames, ARNGLL
datagrams.  A client sends such a packet with `SendPkt`, one packet
per call, from an endpoint it holds or from an address no other
client holds.  It names the port, the destination, the digipeater
path, and for AX.25 the PID, and may name a link mode.  The reply
comes once the frame has been handed to the port; for an ARNGLL frame
sent with a request for acknowledgment, it comes once the
acknowledgment arrives or the provider gives up, and an
acknowledgment that never came is reported as such, not as an error.
(BN4)

An unconnected packet is always sent as exactly one frame, never
fragmented, whatever the provider might do with circuit traffic; a
packet too large for the port's largest frame is refused as malformed.  This
matters to receivers that read such frames directly: a TNC that
learns its neighbors from ID frames cannot reassemble one sent in
pieces.  Unconnected packets are link-local: each goes out the port it
is sent on, along the path the client gives, and is never routed, and
none is delivered back to an endpoint at this station.  (BN5)

A packet received is delivered to the one endpoint that names its
destination most specifically on the port it arrived on, once every
digipeater in its path has repeated it.  An ARNGLL packet addressed to
all stations is delivered to every ARNGLL endpoint on its port, and one
addressed to a group to every endpoint on its port that named the group
when it was bound.  No acknowledgment is asked of all stations, or of a
group, unless the client says so.

A client may also send a **raw** AX.25 frame from an endpoint: any
control field, any PID, any digipeater flags.  The endpoint's name
must be the frame's source, or a digipeater in its path that is
marked as having repeated it; the latter lets a client act as a
digipeater itself.  An I or UI frame must give its PID, and no other
frame has one.  The provider sends a raw frame as given, without any
link state, so a raw frame can confuse a far end's link; that is
the client's responsibility, as with a raw socket.  (BN3)

## Monitoring

The monitor lets a client watch traffic it does not own.  `Monitor`
streams the frames the provider sends and receives on its ports, and
the stations it hears.  It is shared and read-only: any number of
clients may watch, nobody owns what they see, and nothing can be sent
through it.  A frame delivered to an endpoint is also seen on the
monitor.  Because a watcher that falls behind loses events (and is
told how many), a client that must see every frame for a name should
bind the name instead.

A client asks for frames, stations heard, or both, on some ports or on
all of them; a request for neither is malformed.  It may filter frames
by direction, source, destination, AX.25 PID, AX.25 frame kind, or
link layer.  Each field of a filter is a list of alternatives, and a
frame must match every field given.  An address in a filter matches
only the SSID it names, or any SSID if it leaves the SSID open.  AX.25
and ARNGLL frames have a filter each, and giving one of them and not
the other leaves out the other's frames.  Each
frame arrives decoded as a link-layer frame, with its port, time and
direction, and either the details of how it was received or the mode
it was sent in.  A frame that cannot be decoded, or that these messages
cannot describe, arrives as its bytes, and only when neither filter is
given.  A station is heard when a frame it sent is received, and so is
each digipeater or relay that has repeated the frame; filters on frames
do not apply to stations heard.  Decoding stops at the frame; reading the information
field is the client's business.  APRS is a good example: an APRS
client watches UI frames with PID 0xF0 on its ports, which catches
every APRS frame whatever its destination, including those addressed
to names other clients have bound.

Every received frame a client sees, on the monitor or as a packet
arriving at an endpoint, says how it was received: over the air, the
modulation, framing, signal level, noise floor and signal-to-noise
ratio, and, for a framing with forward error correction, how many
symbols were corrected.  Data on a circuit carries no such details,
since a packet may be put together from several frames received in
different conditions, and on NET/ROM and ROSE the frames come from the
first neighbor rather than the far end.  Aggregate figures are
available from `NeighborStat` instead.

## Addresses in Use

Names are held by the objects that use them, and released when those
objects end.  An AX.25 endpoint holds its callsign and SSID on each
port it is bound on, or, when its SSID is open, every SSID of the
callsign that no other endpoint names.  A NET/ROM endpoint holds its
callsign and its aliases across all ports; a ROSE endpoint holds its
X.121 address and callsign; an ARNGLL endpoint holds its address on
its port, but not the groups it names, which any number of endpoints
may share.  Each protocol's names are its own, so a NET/ROM endpoint
and an AX.25 endpoint of the same callsign may belong to different
clients.  An AX.25 circuit holds its link, meaning its port and the
addresses at each end, and so does an AX.25 call that is still being
dialed or still ringing, since AX.25 allows only one link between two
addresses on a port; a second attempt to set up the same link fails
with the reason `ALREADY_LINKED`.  NET/ROM and ROSE circuits hold
nothing.  The station's own identity, described below, belongs to no
client and conflicts with nothing.  (HO1 to HO3)

## Object Lifetimes

The provider ends an object without being asked only for the reasons
given here, and reports each.

A circuit ends when the protocol ends it: the far end disconnects or
clears, retries run out, or the link fails in a way it cannot recover
from.  The provider ends a circuit itself when the port beneath it
fails, which is necessarily abrupt; when the circuit has been idle
for longer than its idle option allows, which is an orderly
disconnect; when its client has been reaped, which is also an orderly
disconnect, so that what the client wrote is still delivered; and
when the provider is stopping, or stops that protocol because the
station's identity has changed.

NET/ROM and ROSE circuits run over a link to a neighbor, which they
may share with one another and with an AX.25 circuit.  Ending one of
them does not disconnect a link that others still use.  When the link
itself ends, a NET/ROM circuit carries on over another route if there
is one.  A circuit that has no other route ends with the reason
`PORT_DOWN`.

A dialed call fails when the protocol gives up, and is abandoned when
its client is reaped.  A ringing call is rejected when its answer
time runs out, when its endpoint is closed, or when its client is
reaped, and it ends when the caller gives up.  A circuit that has
closed, or a call whose outcome is known, is forgotten after the
retention period.  An endpoint is closed when its client is reaped or
the provider stops.  A client is reaped when it unregisters, or when
it has been out of contact for longer than the grace period, and
reaping a client ends everything it holds.

Nothing is ever simply left behind.  Every link and every call belongs,
at any moment, either to a client's object or to the provider while it
shuts it down.  If a link comes up for an object that has already
ended, such as when a far end answers an AX.25 call that the client
abandoned, the provider disconnects it at once.  (OW1)

## The Station

### Identity

The provider has no callsign of its own.  Every name it answers to,
sends from or relays for comes from somewhere: from a client's `Bind`,
from the station's identity, or from the neighbors and routes the
station configures.  The station's identity, set with `Configure`,
names the NET/ROM node, by callsign and alias; the ROSE node, by its
link-layer callsign and the X.121 addresses it answers for; the
station's ARNGLL address; and, for each port, its callsign and the
addresses it repeats frames for as a digipeater.  Each part is
optional, and a protocol whose part is missing does not run: until
the identity names a NET/ROM node, for example, the provider sends no
NODES broadcasts and refuses NET/ROM calls with `NOT_CONFIGURED`.
An identity is malformed if it gives a port twice, if its ROSE node has
no X.121 address, or if it names a NET/ROM node whose callsign none of
the station's ports has, whether as the port's own callsign or as one it
repeats frames for, since no neighbor could then reach the node.

`Configure` replaces the whole identity at once, and sending the same
identity twice changes nothing.  Its reply carries a generation
number, and a request may say which generation it expects to replace,
so that two programs configuring the same station cannot overwrite
each other without noticing (`CONFIGURATION_CHANGED`).
`Configuration` reads the identity in force.  Changing the NET/ROM or
ROSE part restarts that protocol, which ends its circuits, and its
dialed and ringing calls, with the reason `STOPPING`.  The identity,
like the station's neighbors and routes, belongs to no client and
outlives them all, lasting until it is replaced or the provider
restarts.  (SI1, SI2)

What does not name an address, such as the ports themselves, their
modems, timers, broadcast intervals and limits, is the provider's own
configuration, outside this interface, much as a kernel takes its
interfaces' addresses and routes from `ifconfig` and `route` but its
device drivers from elsewhere.

### Calls the Provider Handles Itself

Some traffic is the provider's own business rather than any client's.
When a neighboring node sets up an AX.25 link to the station's NET/ROM
or ROSE node callsign to carry layer 3 traffic, the provider accepts
it itself; no client is asked.  If plain text later arrives on such a
link, it rings the AX.25 endpoint for that callsign like any other
call, with a flag saying that it rides a layer 3 link; answering it
sends nothing on the air, since the link is already up.  For the same
reason, an option that only a link's setup can settle cannot be given
with that `Answer`: it is refused with `INVALID_ARGUMENT` and the
reason `NOT_LIVE`, and the call goes on ringing.  A provider
also repeats, as a digipeater, frames whose next hop is one of the
station's digipeat addresses.

### Neighbors

A **neighbor** is a station reached on a particular port, directly or
through digipeaters.  The station configures the neighbors it knows
with `NeighborAdd`, giving the port and callsign, the digipeater path
if any, the modulation and framing to use with it, and, if NET/ROM
runs to it, a fixed route quality and whether to measure the route
with INP3.  The same station can be a neighbor on two ports with
different settings on each.  Adding a neighbor that is already
configured replaces its settings.  `NeighborRemove` removes one, unless
a ROSE route still names it, which is refused with `NEIGHBOR_IN_USE`.
`NeighborStat` reads the neighbor table, which includes both the
configured neighbors and those the provider has learned of, with what
it has observed of each: the mode it was heard in, the traffic it has
carried, and recent link conditions.  (NB1 to NB3)

When a call or an unconnected packet names no link mode, a configured
neighbor's mode is used for frames whose next hop is that neighbor;
otherwise the port's default applies.  A request may always name a
mode explicitly, provided the port offers it; `Ports` lists the modes
each port offers, and a request for one it does not offer is refused
with `MODE_NOT_OFFERED`.  (LM1, LM3)

### Routes

ROSE routes are set with `RouteAdd`: a destination address prefix, the
number of its digits that must match, and the neighbor to send
matching calls to.  The neighbor must already be configured on the
route's port (`NEIGHBOR_NOT_FOUND`).  Routes for the same prefix are
tried in the order they were added, adding a route twice changes
nothing, and routes added before the identity names a ROSE node take
effect when ROSE starts.  `RouteAdd` sets no NET/ROM routes: NET/ROM's
static routing is given by its neighbors' NET/ROM settings.
`RouteRemove` removes a route, or makes the provider forget a NET/ROM
destination it has learned, which it will learn again from the next
broadcast that names it; one that is not there is `ROUTE_NOT_FOUND`.
`RouteStat` reads the routing tables, including the routes created by
binding names.  (RT1 to RT5)

### Information and Statistics

`Info` describes the provider: its instance, its software and version
for logs, and, for each protocol, whether it is offered, the largest
packet it ever takes, and which options can be changed on a live
circuit; it also gives the stream window figures and the keepalive
interval.  `Ports` describes each port: its name, whether it is a
radio or a wire, its bit rate, its largest frame, its default
modulation and framing, and the modes it offers.

`CircuitStat` gives one circuit's figures, by its descriptor: packets,
bytes and frames sent and received, retransmissions, the rejects sent
to ask for what went missing on the way here, the smoothed round-trip
time, the window in use, what is outstanding, how long it has been since
the far end was last heard, and the link the circuit runs over.  A client that wants to watch its send queue drain polls
`CircuitStat`.  `Objects` is the station's netstat: every endpoint,
call and circuit, of every client, by number, with each circuit's
figures, and with the descriptors of those that are the caller's own.

## Errors

There are two kinds of failure, and they are reported differently.
Misusing the interface, by sending a malformed request or naming
something that does not exist, is a gRPC status.  Its error details
carry a reason from `packet.v1.ErrorReason`, such as `IN_USE` or
`STALE_INSTANCE`, so that a client can act on it without parsing
text.  Anything a protocol or a far end reports, such as a refusal, a
timeout or a clear, is instead a typed event or reply, carried in that
protocol's own terms: AX.25's DM, retries exhausted or FRMR; NET/ROM's
choke or timeout; ROSE's cause and diagnostic.  (ER1, ER2)

The reasons a status carries, in a `google.rpc.ErrorInfo` whose domain
is `packet.v1`, are these:

| Status | Reason | The request |
|---|---|---|
| `INVALID_ARGUMENT` | `MALFORMED` | Breaks a rule of this document or a range in the proto files; a `google.rpc.BadRequest` names the field |
| | `NO_SUCH_PORT` | Names a port the provider does not have |
| | `SOURCE_NOT_BOUND` | Sends a raw frame that is not from the endpoint, nor repeated by it |
| | `MODE_NOT_OFFERED` | Names a link mode its port does not offer |
| | `NOT_LIVE` | Answers a call on a link already up with an option that only the link's setup can settle |
| | `NOT_ATTACHED_FIRST` | Opens `Attach` with some other message |
| `FAILED_PRECONDITION` | `NOT_REGISTERED` | Names no client |
| | `STALE_INSTANCE` | Gives a descriptor from an earlier instance |
| | `NOT_CONFIGURED` | Needs a protocol that the station's identity does not yet run |
| | `NEIGHBOR_IN_USE` | Removes a neighbor that a route names |
| `NOT_FOUND` | `UNKNOWN_DESCRIPTOR` | Gives a descriptor the provider did not issue to this client as this kind |
| | `FORGOTTEN` | Gives the descriptor of an object no longer remembered |
| | `NEIGHBOR_NOT_FOUND`, `ROUTE_NOT_FOUND` | Names a neighbor or route that is not there |
| `ALREADY_EXISTS` | `IN_USE` | Takes or uses an address that another client holds |
| | `ALIAS_IN_USE` | Advertises an alias already advertised |
| `UNIMPLEMENTED` | `PROTOCOL_NOT_OFFERED` | Needs a protocol the provider does not have |
| `RESOURCE_EXHAUSTED` | `NO_ROOM` | Asks for an object the provider has no room for |
| `UNAVAILABLE` | `STOPPING` | Arrives while the provider is stopping |
| `ABORTED` | `REPLACED` | Is a stream whose place a newer one has taken |
| | `CONFIGURATION_CHANGED` | Expected to replace another generation of the identity |

Some outcomes are the provider's rather than any station's, and these
are reported under a separate `Local` reason, so that they are never
blamed on a station that was never asked.  The distinction between
these and the statuses above is one of time.  A request the provider
cannot take is refused with a status, and makes nothing; a call or
circuit that exists, and then ends, ends with a reason:

| `Local` reason | The call or circuit |
|---|---|
| `NO_ROUTE` | Had no route to its destination |
| `NO_ROOM` | Needed something further of which the provider had none left, such as a link to its first neighbor |
| `ALREADY_LINKED` | Needed a link that exists already, or that exists in another mode |
| `ABANDONED` | Was given up before it connected, by the client that dialed it or rejected it, or by a caller whose protocol gives no reason |
| `UNANSWERED` | Rang until its answer time ran out |
| `ENDPOINT_CLOSED` | Was ringing when its endpoint closed |
| `ABORTED` | Was aborted by its client |
| `IDLE` | Carried nothing for as long as its idle option allows |
| `OWNER_GONE` | Belonged to a client that was reaped |
| `PORT_DOWN` | Lost the port or the link beneath it |
| `STOPPING` | Ended because the provider, or its protocol, was stopping |
| `DETACHED` | Lost data between streams; in a `Loss` only |

Events carry no free text that a client must interpret.  Text belongs
in gRPC status messages and in logs.  (ER3)

## Protocol Notes

The proto files' comments give each field's meaning and range.  A few
rules they cannot express are noted here.

**AX.25.**  A path given in `Dial` is the caller's choice of
digipeaters, and the provider follows it as given; the path on a
`Ring` is the reply path, already reversed.  What a link settles on
may differ from what was asked, since XID negotiation can lower values
and a version 2.0 far end refuses SABME.  A call that is answered has
the version its caller asked for, with a SABM or a SABME, and the
version option does not change it.  A window above 7 cannot be
asked for together with version 2.0.  A link's data can be compressed
where both ends offer it when the link is set up, so `compression` is an
option that cannot change on a live circuit.  Data that cannot be
decompressed is reported as a `Loss`, as is a segmented packet that
cannot be put back together.  On a monitored frame, the
modulus is absent when the provider has no link from which to know
it; on a raw frame it must be given for I and S frames, and an I frame
must be a command.  T3 and the idle timeout may be as long as a day.

**NET/ROM.**  INP3 is a way of learning NET/ROM routes, not a
separate protocol.  A NET/ROM address names a node and a user, and a
call is addressed to the node.  Rejecting a call sends a CONNECT ACK
with the choke flag.  NET/ROM has no reset of its own; a reset ends
the circuit.  The transport timeout and the wait after a choke are
from one second to one hour, and the idle timeout at most a day.

**ROSE.**  A ROSE station is an X.121 address together with a
callsign, as a CALL REQUEST's facilities carry them.  A clear reports
its cause and diagnostic, whether the provider cleared the call
itself, and, when the clear names them, the callsign and address of
the node where the call failed.  Causes and diagnostics are numbers
from ISO 8208, not enums, and a client shows or acts on them as that
standard defines them.  A reset reports its cause and diagnostic too.
T1, T2 and T3 are from one second to one hour, and the idle timeout at
most a day.

**ARNGLL.**  ARNGLL has endpoints, unconnected packets and the
monitor, and no calls.  The monitor decodes data frames, whether sent
to a station, to all stations or to a group, and gives every other
ARNGLL frame as its bytes.  A port's largest frame can change while it
runs, when a network beacon announces a smaller MTU, and endpoints on
the port are told with `PortChanged`.

## Examples

### Calling a Station Through a Digipeater

A client wants to call W1AW from N0CALL, through the digipeater K1ABC.
After registering, it calls `Dial` with an AX.25 request naming W1AW
as the destination, N0CALL as the source, and a route of port `vhf`
through K1ABC, with a request ID of its choosing.  The stream that
comes back begins with the dialed call's descriptor, then shows its
progress: the first SABM attempt, then a report that K1ABC was heard
repeating it.  When W1AW answers, `Connected` arrives with the new
circuit's descriptor and what was established, such as a largest
packet of 256 bytes on an AFSK1200, HDLC link, and the stream ends.
The client then opens `Attach` on the circuit, saying it has read
nothing yet, and exchanges data.  When W1AW
disconnects, the client reads whatever the provider had acknowledged,
then `Closed` with the reason `DISCONNECTED`.

Had the client given up while the call was still being placed, it
would have rejected the dialed call, and read `Failed` with the reason
`ABANDONED`.  If W1AW answered afterwards, the
provider would disconnect the link at once.

### Answering NET/ROM Calls

A node is to answer NET/ROM calls to GB7XYZ, alias XYZBBS.  The
station's identity names the NET/ROM node, so the provider is already
broadcasting NODES.  The node program binds a NET/ROM endpoint for
GB7XYZ, advertising XYZBBS, and opens `Listen` on it.  When GB7ABC
sends a CONNECT REQUEST on behalf of its user G4ABC, a `Ring` arrives
naming them.  The node answers, and gets a circuit; or rejects, and
GB7ABC receives a CONNECT ACK with the choke flag; or does neither,
and when the answer time runs out the provider rejects the call itself
and `Unanswered` arrives.

### Losing the Connection

A client with a connected circuit loses its connection to the provider
for five seconds.  The circuit stays up, and the provider holds the far
end off once its window fills.  The client reconnects, resumes its
client, and attaches to the circuit again, saying it had read 4096
bytes.  The provider had delivered 4396 on the lost stream, and had
accepted 812 bytes of the client's data, so it answers with `Attached`
reporting 812, then a `Loss` of 300 bytes.  The client resends what it
had written after its first 812 bytes, and carries on.  A call it had
been dialing in the meantime has gone on, and sending the same `Dial`
again, with the same request ID, shows where it stands.

### APRS

An APRS client watches the monitor on port `vhf` for received UI
frames with PID 0xF0, which shows it every APRS frame there whatever
its destination.  To transmit, it binds its own callsign, N0CALL-10,
and sends beacons with `SendPkt` to an APRS destination such as
`APZ001` via `WIDE2-1`.  To send the same beacon in another framing as
well, such as IL2P, it sends it again, naming that framing.

### Dialing a NET/ROM Service by Alias

A client dials the alias XYZBBS, which two nodes advertise.  The
provider chooses one of them and connects to it, and `Connected` says
which.  A client that wants a particular node dials it by callsign, or
names the neighbor through which to reach it.

## Guarantees

Taken together, these rules give a client a small number of
guarantees about every call.  No incoming call is completed before a
client answers it, and each is answered or rejected exactly once.  A
circuit closed in an orderly way, by the client or by the provider on
the client's behalf, has had everything the client wrote acknowledged
by the far end.  A client that reads `Closed` has read everything the
far end sent, or has been told exactly how much it missed.  Nothing
follows `Closed` on a stream, and a circuit's cause does not change
once it has closed.  A client that abandons a call never sees it
connect.  And no link is ever left without an owner: once a client is
reaped, everything it held is ended and its links come down.
