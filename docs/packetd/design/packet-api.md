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
| `packet.v1.Packet` | `Register` | server stream | Start a client, which lasts as long as the stream | Clients |
| | `Bind`, `Close` | unary | Create an endpoint and associate it with a protocol-specific address; release it | Endpoints |
| | `SetGroups` | unary | Replace the multicast groups of an ARNGLL endpoint | Endpoints |
| | `Answer`, `Reject` | unary | Answer a ringing call; reject a ringing call or abandon a dialed one | Answering Calls, Placing Calls |
| | `Abort` | unary | End a circuit at once, discarding what is queued | Ending a Circuit |
| | `SendPkt` | unary | Send one unconnected packet | Unconnected Packets |
| | `CircuitStat` | unary | A circuit's figures | Information and Statistics |
| | `Monitor` | server stream | Watch frames and stations heard | Monitoring |
| `packet.v1.<protocol>.<Protocol>` | `Listen` | server stream | What arrives at an endpoint | Endpoints |
| | `Connect` | server stream | Place a call from an endpoint, and follow its progress and outcome | Placing Calls |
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
**endpoint** associates the client with an address, at which it may
listen for calls and unconnected packets, or from which it may place a
call.  A call that the
client has placed but that has not yet connected is a **dialed** call;
a call that has arrived at one of its endpoints and that it has not
yet answered is a **ringing** call.  Either kind of call, once
connected, becomes a **circuit**.

An object lives no longer than the stream the client uses it through.
A client lasts as long as its `Register` stream, an endpoint on which the
client listens as long as its `Listen`, a dialed call as long as the
`Connect` that placed it, and a circuit as long as its `Attach`.  An
object whose stream has not yet been opened waits for it, for as long as
the client is registered.  When a stream ends, whether because the client
ended it or because the connection beneath it failed, the provider ends
the object in an orderly way, as described under "Object Lifetimes".  An
endpoint on which the client never listens lasts until it is closed or
the client ends, however many calls are placed from it.  A
client therefore cannot come back to an object after losing its stream,
and the provider keeps nothing for it to come back to.  Each object has
at most one such stream, and a request to open a second is refused with
`ALREADY_OPEN`.  (OS1)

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
an object that has ended from one it never issued, and a request on an
object that has ended is refused with `NOT_FOUND` and the reason
`ENDED`.  Each descriptor also names the run of the provider that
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
their numbers.  A client that gave up waiting for the reply to a `Bind`
or an `Answer` finds there what the request made.  (DS5)

## Addresses and Values

Each protocol has its own package, with its own address types,
requests, events and descriptors.  Where a request or event might
concern any of several protocols, it is a `oneof` whose arms are those
protocols' messages; no message carries a protocol tag next to fields
whose meaning depends on it.  (TY1)

The protocols address stations differently.  An AX.25 address is a
callsign and an SSID, and a frame may carry a path of up to eight
digipeaters.  A NET/ROM address names both a node and a user, each a
callsign and SSID, and either may also be known by aliases, any number
of which may stand for one address.  A ROSE address is an X.121 address
together with an AX.25 address, and a ROSE call may carry two paths, the
digipeaters between the station calling and its switch and those between
the station called and its own, of up to six digipeaters together.  An
ARNGLL address is a HAM-64 address, and an ARNGLL
frame is addressed to one station, to all stations, or to a multicast
group.  A group belongs to IPv4 or to IPv6, and is named by the last
three octets of the IPv4 multicast address or the last seven of the IPv6
one, in the order the address is written, since that is all of the
address that a HAM-64 address can hold.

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
protocols, and an endpoint may not list one: 0x01 for ROSE, 0x08 for
segmentation, and 0xCF for NET/ROM.  A raw frame, described under
"Unconnected Packets", may use any PID.  A circuit's PID is given when
the call is placed or answered, may be only one that the client holds
the address for, and does not change while the circuit lasts.  (TY7)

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

A program calls `Register` before anything else.  `Register` returns a
stream, whose one message gives the program its client descriptor and the
provider's instance.  The program is a client for as long as it holds the
stream open.  (CL1)

Every other RPC carries the client descriptor in its request metadata,
under the key `packet-client-bin`, and acts for the client it names.
An RPC without one, or naming a client whose stream has ended, is refused
with `NOT_REGISTERED`.  The descriptor
travels with each request because a connection does not identify a
client: a gRPC library may carry one program's requests on several
connections, and a proxy may carry the requests of several programs on
one.  It follows that a program may be several independent
clients on a single connection, by registering more than once.  (CL2)

When the `Register` stream ends, the client ends, and with it everything
it holds.  Its circuits are disconnected in an orderly way, so that what
the client wrote is still delivered; its dialed calls are abandoned, its
ringing calls rejected, and its endpoints closed.  The provider makes no
distinction between a client that ends the stream because it has finished
and one that exits, crashes or loses its connection.  There is no way to
resume a client.  A program that has lost its connection registers again,
as a new client that holds nothing.  (CL3)

Both ends of a connection send HTTP/2 keepalive pings, at an interval
the provider publishes in `Info`, and each permits the other's pings
at that interval.  A connection that misses a ping is lost, and the
streams on it end.  It is in this way that the provider learns of a
client whose host has failed or become unreachable.  (ST9)

When the provider restarts, every RPC in progress fails with
`UNAVAILABLE`, and everything that its clients held is gone.  Each
program registers again when it can reach the new instance.  (IN1)

## Endpoints

`Bind` creates an **endpoint**, and does no more than associate the
client with an address.  What the client does with the endpoint it asks
for next: `Listen` receives the calls and unconnected packets that
arrive there, and `Connect`, described under "Placing Calls", places a
call from it.  Until the client listens, any call or unconnected packet
that arrives for the endpoint is dropped.  The provider sends nothing in
reply, so that a station calling hears what it would hear if its frame
had been lost, and may well try again after the client has begun to
listen.  An endpoint on which the client never listens is discarded when
the client ends.  The reply to `Bind`, `Bound`, gives the endpoint's
descriptor and the answer time and backlog it was granted, both
described under "Answering Calls".  What the name consists of depends on
the protocol.  An AX.25 endpoint names a callsign and an SSID, or any
SSID of the callsign, and the ports it is bound on, or all of them.  It
may also list PIDs, none twice, and one that lists PIDs may name its
peers, the stations it expects links from.  A NET/ROM endpoint names
a callsign and an SSID, or any SSID of the callsign.  One that names
its SSID, and so a whole address, may also name aliases, each with its
quality, to advertise in NODES broadcasts while the client listens on
it.  Any number of aliases may stand for one
address, as KZCHAT, KZBBS and KZNODE may all stand for KZ2X-3, and every
one of them is advertised.  An endpoint that leaves the SSID open may
name none, since a broadcast must say which address an alias stands for.
A NET/ROM endpoint that names a whole address may instead list
families, each the pair of octets a datagram carries where a circuit's
frame carries its index and id; such an endpoint advertises no alias,
takes datagrams of the families it lists, and takes no calls.  The
families 0x00 0x00 and 0x00 0x01 are the provider's.
A ROSE endpoint names an X.121 address and an AX.25 address, the
callsign called there, and may list identifiers, each once: the first
octet of the call user data of the calls it takes.  A ROSE endpoint may
instead name the X.121 address alone.  It then stands for every
callsign at that address that no other endpoint names, and a call it
rings says which callsign was called, so that the client learns which
service was asked for.  Such an endpoint answers calls and places none:
`Connect` on it is refused with `MALFORMED`.  An ARNGLL
endpoint names an address on a port, and any multicast groups whose
packets it wants, and may list protocol numbers, each once and none of
them zero.  Every other endpoint names a callsign.  There is no AX.25,
NET/ROM or ARNGLL endpoint for every callsign at once, since on a
shared channel that would mean answering other stations' calls.  A ROSE
call is addressed differently: it names an X.121 address before any
callsign, and one that arrives for an address bound here is already
this station's to answer or refuse, whatever callsign it names.  (BN1)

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
precedence over one that leaves the SSID open, one bound on a
particular port takes precedence over one bound on every port, and a
ROSE endpoint naming a callsign takes precedence over one naming the
address alone.  Among ROSE endpoints naming the callsign called, one
that lists the call's identifier is preferred to one that lists none;
only when no endpoint naming the callsign takes the call do the
endpoints naming the address alone have it, by the same rule.  A client
may bind one name more than once; what arrives for the name then goes to
the endpoint it is listening on, and to the oldest if there are several.
So a station can bind `KZ2X` with any SSID as a catch-all, and still let
another client bind `KZ2X-7` for a service of its own.  An AX.25 name
is held for each PID it lists, and one that lists none is held for the
rest, so two clients may bind one address on one port as long as no
PID is listed by both and no more than one of them lists none: a
station can hold `KZ2X-7` for text while another client holds it for
PIDs 0xCC and 0xCD.  (AN8)

An AX.25 endpoint may instead be bound as a digipeater.  It names one
whole address, on one or more ports, and stands in the path of calls
instead of at either end: it answers and places calls for other
stations, as a ROSE switch's user access does.  It lists no PIDs and no
peers.  The same address bound as a digipeater and bound as a station
are two names, so either may be held without the other, by the same
client or by two, and holding an address as a digipeater does not make
the provider answer calls addressed to it.  A second client's bind of an
address already held as a digipeater is refused with `IN_USE`, as it is
for any other name.  (DG1)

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

A client that falls behind may miss some events, but it is always
told so.  `Listen` may drop `Refused` notices and received packets,
never a ringing call, and it reports every drop, in order, with a
`Dropped` event giving the count.  What was dropped before `Listen` was
issued is not counted.  The monitor behaves the same way when its client
falls behind.  (ST8)

An endpoint on which a client listens lasts as long as its `Listen`
stream.  When the client ends the stream, or loses the connection that
carries it, the endpoint is released.  Calls still ringing on it are
rejected, the aliases it advertised are withdrawn, and calls to its name
stop reaching the client.
Circuits that were answered or placed from it, and calls being placed
from it, are not affected, since each has a stream of its own.  (AN6)

`Close` releases an endpoint on request.  It is the way to discard one on
which the client is not listening, and the orderly way to stop listening:
the `Listen` stream delivers what is left, including an `Abandoned` for
each call that was ringing, and ends normally.  (AN7)

`SetGroups` replaces the multicast groups an ARNGLL endpoint named,
with the whole new list, while the client goes on listening on it.  The
endpoint keeps its descriptor, its `Listen` stream and its address, and
a frame sees the old list or the new, never a mixture.  It is refused
with `UNKNOWN_DESCRIPTOR` for an endpoint of another client's.

## Answering Calls

The provider never completes an incoming call on a client's behalf.
When a call arrives for a bound name, the provider leaves it
unanswered and delivers a `Ring` on the endpoint's `Listen` stream:
an AX.25 SABM goes without a UA, a NET/ROM CONNECT REQUEST without a
CONNECT ACK, and a ROSE CALL REQUEST without a CALL ACCEPTED.  The
caller's own retransmissions of the call while it rings are the same
call, not new ones.  (AN2)

A ringing ROSE call shows the caller's call user data.

The client then decides.  `Answer` completes the call, sending the
protocol's acknowledgment, and returns `Connected` with the new
circuit's descriptor and what was established; options given with
`Answer` apply to the circuit from the start.  `Reject` refuses the
call: AX.25 answers with DM, NET/ROM with a CONNECT ACK carrying the
choke flag, and ROSE with a CLEAR REQUEST carrying the cause and
diagnostic the client gives, or the provider's own if it gives none.
Only ROSE can carry a reason to the far end.  (AN3)

Answering can race other events.  If the answer time has already run out,
or the caller has given up, or the endpoint has been closed, the ringing
call has ended, and `Answer` is refused with `ENDED`; the `Listen`
stream says why.  If the call ends while it is being answered, `Answer`
returns `Failed` with the reason.  Either way a call is answered or
rejected exactly once.  A client that gives up waiting for the reply to
`Answer` never learns the circuit's descriptor, so a circuit that
connects all the same is disconnected at once.  (AN3)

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
AX.25 call to an address that is bound only as a NET/ROM endpoint is
not for this station.  An endpoint also has a **backlog**, the number
of calls that may ring on it at once; calls beyond it are refused in
the same way, and `Listen` reports each with a `Refused` event.  A
client may ask for a backlog of 1 to 1024 when it binds, and gets 16
if it does not ask.  (AN5)

A digipeater endpoint that listens takes each connection request heard
on its ports whose next digipeater not yet repeated is the endpoint's
address, and the call rings like any other, with the same backlog and
answer time.  Its `Caller` gives the calling station as `remote` and the
station called as `local`, which is not the endpoint's address.  `via`
is the path back to the caller, as it is for any call, and `behind` holds
the digipeaters that followed the endpoint's address in the request,
nearest `local` first, which is the order in which a reply carries them.
The request may also have named digipeat addresses of the provider's own
directly before the endpoint's address.  The provider has repeated the
request at those itself, so they are not part of the way back that is
still to be repeated, and `via` leaves them out: it holds only the
digipeaters between those addresses and the caller.  When the client
accepts the call, the provider answers as the station called.  The
circuit's frames then go from `local` to `remote` by `behind`, then the
endpoint's address, then any such addresses of the provider's own, then
`via`, with all but `via` marked as having repeated them, and a frame
that arrives from `remote` for `local` by the reverse of that path, with
none of the marked digipeaters having repeated it yet, belongs to the
circuit.  A `pid` option in the `Answer` is refused with `IN_USE` if
another client holds the endpoint's own address under that PID.  While the
call rings, such a frame belongs to the call: a DISC abandons it, as a
caller's DISC abandons a call ringing on any endpoint, and the provider
answers it with a DM by the marked path.  A call that the client
refuses, or that goes unanswered, is refused by the same path.  (DG2)

## Placing Calls

`Connect` places a call from an endpoint the client has bound, and
returns a stream on which the client follows it.  The endpoint's address
is the source of the call: for AX.25 the station calling, unless the
endpoint is a digipeater, and for NET/ROM and ROSE the user the call is
placed for.  An endpoint that
leaves its SSID open does not say which SSID the call comes from, and
the request then must; for an endpoint that names its SSID, the request
must not.  A ROSE call comes only from an X.121 address that the
station's identity gives it, and only from an endpoint that names a
callsign there, since that callsign is the user the call is placed
for.  What else the request names depends on the
protocol.  An AX.25 call names its destination, and may give a route,
which is a port and a digipeater path, and a link mode, which is a
modulation and a framing.  A NET/ROM call names its destination, either a
node's address or an alias, and optionally the neighbor through which to
send it.  A ROSE call names a destination address, optionally the AX.25
address to call there, optionally the digipeaters through which the
switch at that address is to reach the station called, optionally those
through which the user the call is placed for reached this station, and
up to sixteen octets of call user data, whose first octet says what the call
carries.  Any of them may
carry options for the circuit, each at most once.  An AX.25 call goes out
on a port the endpoint is bound on.  (LC1, BN2)

An AX.25 call from an endpoint that lists PIDs names one of them with
the circuit's `pid` option, and is a circuit under that PID: it joins
the link there is to the station, and nothing is sent, or makes one.  A
call from such an endpoint that names no PID, or one the endpoint does
not list, is malformed.

A call from a digipeater endpoint is placed for another station.  The
request names that station as `source`, and may give, in `behind`,
digipeaters that the call is to appear to have passed already.  The call
goes from `source` to the destination by `behind`, then the endpoint's
address, then `via`, with `behind` and the endpoint's address marked as
having repeated it, and replies that arrive by the reverse path, with the
endpoint's address next to repeat, belong to it.  `behind`, the
endpoint's address and `via` together are at most eight digipeaters.
The request names no SSID and no PID.  A request on a digipeater endpoint
that names no source is malformed, and so is a request on any other
endpoint that names one or gives `behind`.  The call makes a link of its
own and never joins one: if the station already has a link between that
source and the destination on the port, the call fails with
`ALREADY_LINKED`.  Its `repeated_by` progress reports only the
digipeaters in `via`.  (DG3)

A client may place any number of calls from an endpoint, one after another
or at once, and may listen on the same endpoint meanwhile.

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

The stream `Connect` returns begins with the dialed call's descriptor.
It then carries the call's progress, whatever the protocol has to
report: for AX.25, each SABM attempt, the outcome of XID negotiation,
and a digipeater heard repeating the call; for NET/ROM and ROSE, the
link to the first neighbor coming up, and NET/ROM's attempts.
Finally it carries exactly one outcome, `Connected` with the new
circuit or `Failed` with the reason, and ends.  Because the stream's
messages are the protocol's own, each protocol's `Connect` belongs to
that protocol's service.  The endpoint remains when the stream ends.
(DL1)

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
(LC4)

Ending the stream, or losing the connection that carries it, abandons the
call in the same way.  A client that has not yet read the outcome then
cannot know whether the call had connected; if it had, and the provider
could not deliver `Connected`, the provider disconnects the circuit.  A
client that has given up on a call but not on the provider should
therefore use `Reject`, and read the stream to its end.  (LC5)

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

The first message on the stream names the circuit.  The provider then
sends whatever has arrived on the circuit since it connected, followed by
what arrives from then on.  A stream whose first message is anything else
is refused with `NOT_ATTACHED_FIRST`.  (ST1)

From then on, the client writes data and `Control` messages, and
reads data, events and `ControlResponse` messages.  The data kinds
are the protocol's own: a `Data` message for AX.25 and NET/ROM, and
for ROSE either `Data` or `Qualified`, the latter being data sent with
the X.25 Q bit set.  The events are `Reset`, when the link or call has
been reset and carries on; `Loss`, when data has been lost; `Dropped`,
on an AX.25 circuit that names a PID an endpoint lists, saying how
many packets were dropped for want of room since the last it read;
`Interrupt`, on a ROSE circuit, the data of an X.25 interrupt from the
far end; and `Closed`, which is always the last thing the stream
carries.

A circuit is attached once, and lasts as long as the stream.  When the
client ends the stream before the circuit has closed, or loses the
connection that carries it, the provider disconnects the circuit as if
the client had asked for an orderly disconnect: every packet it had
accepted is sent and acknowledged first.  What the far end sends in the
meantime is discarded, since there is nobody to read it.  (ST2)

A circuit that has connected but has not been attached waits for its
client, and the far end is held off by flow control once the protocol's
window is full.  If it closes in the meantime, the provider keeps what
arrived, and the cause, until the client attaches and reads them.
(LC7)

### Packets

A circuit carries **packets**.  Each data message a client writes is one
packet, and the provider sends it as a unit.  A packet larger than a
frame is fragmented by the protocol's own means, AX.25 v2.2
segmentation, the NET/ROM more-follows flag or the X.25 M bit, and the
far end reassembles it.  How a provider cuts a packet into frames is its
own choice, within the circuit's paclen unless the protocol cannot count
that many fragments, but it never joins two packets into one.  In the
other direction, each data message the client reads is one packet, as
the far end sent it.  Where the protocol marks no boundaries, as on an
AX.25 link without segmentation, each frame arrives as a packet of its
own.  (PK1, PK2)

Each circuit reports the largest packet it will take as one write.  On an
AX.25 link without segmentation, that is the largest information field
the link allows, N1, whatever the circuit's PID.  A link segments once
the two stations have agreed to it with XID, or where the neighbor has
the `segment-unnegotiated` option (see "Neighbors").  A larger write ends the stream with
`INVALID_ARGUMENT`, and the circuit is then disconnected as it is
whenever its stream ends.  A packet arrives whole only at a far end that
reassembles fragments; one that ignores the continuation marking
receives the pieces as separate packets.  There are no stream and
datagram modes, as there are with sockets.  A client that wants a byte
stream, or lines of text, builds them from the packets itself.  (PK3)

### Data and Flow Control

Flow control on a circuit belongs to the reader, in both directions.
When a client stops reading, the circuit carries on: the provider keeps
receiving into the protocol's window, and then holds the far end off,
with AX.25 RNR, the NET/ROM choke flag or X.25 RNR, until the client reads
again.  It never drops data to make room, except on an AX.25 circuit
under a PID an endpoint lists, which shares its link's window with the
link's other circuits: there a packet the client has no room for is
acknowledged and dropped, and the stream says how many were before the
next packet it delivers.  (ST3, ST4)

When the client writes, a packet counts as accepted when the provider
reads it from the stream.  Once the protocol's send window and the
provider's own queue are full, the provider stops reading, and the
client's writes wait on HTTP/2's flow control.  (ST5)

Each end of the stream sets the HTTP/2 window it receives into, and
neither queues data beyond that window on the other's behalf, except
for a small number of messages that the provider publishes in `Info`.
A client should keep its window small, on the order of kilobytes: at
1200 bit/s, one mebibyte is nearly two hours of data, queued where no
reader can see it.  (ST7)

### Control

A client controls its circuit in band, by writing `Control` messages on
the `Attach` stream among its data, so that each request takes effect at
its place in the stream.  A `Control` may set one option, read one
option, or begin an orderly disconnect.  The provider answers every
`Control` with exactly one `ControlResponse`, in the order the requests
were written.  Setting an option answers with the option's value as now
in effect, which may differ from what was asked for, or with a refusal,
because the value is out of range (`OUT_OF_RANGE`), or because the
option cannot be changed on a live circuit (`NOT_LIVE`).  Reading one
answers with its value, or with `NOT_LIVE` on a circuit that has no such
option, as a loopback circuit has no window.  A refusal is just a
response; the stream and the circuit carry on.  (CO1, CO2)

For example, a client that writes a burst of data, then a `Control`
shortening paclen, then more data, gets the old paclen for the first
burst and the new one for the rest.

Options are each protocol's link parameters: window, timers, retries,
paclen, an idle timeout, and so on.  Each protocol's `Option` message
has one typed arm per option.  `Connect` and `Answer` take a list of
options to apply as the circuit is set up, and `Control` changes one
at a time once it is running.  `Info` says which options can change on
a live circuit.

### Ending a Circuit

There are two ways to end a circuit.  An orderly **disconnect** is a
`Control` message, and takes its place in the stream among the client's
data.  The provider first sends everything the client wrote before it,
waits for the far end to acknowledge it, and only then disconnects; while
that happens, the client goes on receiving whatever the far end still
sends, until the protocol's disconnect completes and `Closed` arrives.
None of the protocols has a half-close, so a disconnect is not a one-way
shutdown; it ends the circuit once the data has drained.  It is the last
thing a client says on the stream, except that it may be asked for again.
Data, or a request to set or read an option, written after it ends the
stream with `INVALID_ARGUMENT`, while the disconnect carries on.  A client
that finishes its side of the stream without asking for a disconnect has
asked for one all the same, and may go on reading until `Closed`.  (LC2)

An **abort** discards whatever is queued and disconnects at once.  It is
a request of its own, `Abort`, which names the circuit, and not a
message on the stream.  The provider takes what a client writes on the
stream in order, so a message there would wait behind packets that the
provider has no room to accept, and it is when the far end has stopped
reading that a client most needs to abort.  An abort may be asked for at
any time after the circuit connects, whether or not it has been
attached, and cuts short a disconnect already in progress.  The circuit's
stream then ends with `Closed` and the reason `ABORTED`; a circuit that
was never attached is simply gone.  On a ROSE circuit, a disconnect or an
abort may give the cause and diagnostic that its CLEAR REQUEST carries.
(LC3)

`Closed` is always the last event on the stream:
data the far end sent before disconnecting, and that the provider
acknowledged, comes first.  Likewise, every reset and every loss is
reported before the `Closed` that follows it.  (LC8, LC9)

`Reject`, `Abort` and `Close` succeed on any descriptor the client was
given, whatever has become of the object, and report what the provider found.
That includes an object that has ended, and one that
belonged to an earlier instance, of which nothing is left to end.
Ending something twice is not an error.  (LC6)

## Unconnected Packets

Some traffic belongs to no circuit: beacons, APRS, ID frames, ARNGLL
datagrams.  A client sends such a packet with `SendPkt`, one packet
per call, from an endpoint it holds or from an address no other
client holds.  An AX.25 packet is sent from an address under a PID
only by the client that holds the address for that PID, and a raw
frame with no PID by any client that holds the address at all.  It names the port, the destination, the digipeater
path, and for AX.25 the PID, and may name a link mode.  The reply
comes once the frame has been handed to the port; for an ARNGLL frame
sent with a request for acknowledgment, it comes once the
acknowledgment arrives or the provider gives up, and an
acknowledgment that never came is reported as such, not as an error.
(BN4)

An ARNGLL packet may name its protocol, and is then sent from the
client that holds the address for that protocol.  On a network of many
protocols the provider writes the protocol number before the payload;
on a network of one it writes none, and a packet under any other
protocol is refused with `PROTOCOL_NOT_OFFERED`.  The number counts
toward the frame's size.  A packet that names no protocol goes out as
the client gave it.

A NET/ROM datagram is sent the same way, from an endpoint that lists
its family, and names the node it goes to, its family and at most 236
octets; it names no port and no path, since the provider routes it as
it routes a frame of its own.  The reply comes once the frame has been
handed to the link toward the first hop, or refuses it where there is
no route to the node.  A datagram received for this node is delivered
to the endpoint that lists its family, with the node it came from.
(BN4)

An unconnected packet is always sent as exactly one frame, never
fragmented, whatever the provider might do with circuit traffic; a
packet too large for the port's largest frame is refused as malformed.  This
matters to receivers that read such frames directly: a TNC that
learns its neighbors from ID frames cannot reassemble one sent in
pieces.  AX.25 and ARNGLL unconnected packets are link-local: each goes
out the port it is sent on, along the path the client gives, and is
never routed, and none is delivered back to an endpoint at this
station.  (BN5)

A packet received is delivered to one endpoint on the port it arrived
on, once every digipeater in its path has repeated it.  An AX.25 packet
goes to the endpoint that names its destination most specifically among
those that list its PID, and only if none of them names its destination
does it go to the endpoint that names it most specifically among those
that list no PID.  An endpoint that lists the PID but is not listened
on still takes the packet, which is dropped.  An ARNGLL packet's
protocol is the number before its payload on a network of many
protocols, and the network's own on a network of one.  One addressed to
a station goes to the endpoint at that address that lists its protocol,
and failing that to the one that lists none.  One addressed to all
stations is delivered to every ARNGLL endpoint on its port that lists
its protocol or lists none, and one addressed to a group to every such
endpoint that named the group when it was bound.  An endpoint that
lists the protocol receives the payload without the number, and is
told the protocol; one that lists none receives the payload as it was
on the air.  No acknowledgment is asked of all stations, or of a group,
unless the client says so.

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
by direction, source, destination, AX.25 PID, AX.25 frame kind, or link
layer.  Each field of a filter is a list of alternatives, and a frame
must match every field given.  An address in a filter matches only the
SSID it names, or any SSID if it leaves the SSID open.  AX.25 and ARNGLL
frames have a filter each, and giving one of them and not the other
leaves out the other's frames.  Each frame arrives decoded as a
link-layer frame, with its port, time and direction, and either the
details of how it was received or the mode it was sent in.  A frame that
cannot be decoded, or that these messages cannot describe, arrives as
its bytes, and only when neither filter is given.  A station is heard
when a frame it sent is received, and so is each digipeater or relay
that has repeated the frame; filters on frames do not apply to stations
heard.  Decoding stops at the frame; reading the information field is
the client's business.  APRS is a good example: an APRS client watches
UI frames with PID 0xF0 on its ports, which catches every APRS frame
whatever its destination, including those addressed to names other
clients have bound.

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
objects end.  An AX.25 endpoint holds its address on each port it is
bound on, or, when its SSID is open, every SSID of the callsign that no
other endpoint names, for each PID it lists or, if it lists none, for
every PID that no other endpoint there lists, and one bound as a
digipeater holds its address as a digipeater on each port it is bound
on, which is no station's name.  A NET/ROM endpoint holds its address, or likewise
every such SSID, and its aliases across all ports; a ROSE endpoint holds
its X.121 address and AX.25 address, or the X.121 address alone, for
each identifier it lists; an
ARNGLL endpoint holds its address on its port, for each protocol number
it lists, but not the groups it names, which any number of
endpoints may share.  Each protocol's names are its own, so a NET/ROM
endpoint and an AX.25 endpoint of the same address may belong to
different clients.  A NET/ROM endpoint that lists families holds its
address for each family it lists, and so conflicts with no endpoint
that takes calls there.  An AX.25 circuit holds its link, meaning its port and
the addresses at each end, and so does an AX.25 call that is still being
dialed or still ringing, since AX.25 allows only one link between two
addresses on a port; a second attempt to set up the same link fails with
the reason `ALREADY_LINKED`.  A circuit under a PID an endpoint lists
holds its link only for that PID: it joins a link that is there, and
only a second circuit under the same PID on the link, or a call to a
station whose own call to this one is still ringing, is
`ALREADY_LINKED`.  A text call likewise joins a link that only such
circuits use, and sends nothing; the far end learns of it from its
first packet.  NET/ROM and ROSE circuits hold nothing.  The
station's own identity, described below, belongs to no client and
conflicts with nothing.  (HO1 to HO3)

## Object Lifetimes

The provider ends an object without being asked only for the reasons
given here, and reports each.

A circuit ends when the protocol ends it: the far end disconnects or
clears, retries run out, or the link fails in a way it cannot recover
from.  The provider ends a circuit itself when the port beneath it
fails, which is necessarily abrupt; when the circuit has been idle
for longer than its idle option allows, which is an orderly
disconnect; when its `Attach` stream or its client has ended, which is
also an orderly disconnect, so that what the client wrote is still
delivered; and
when the provider is stopping, or stops that protocol because the
station's identity has changed.

NET/ROM and ROSE circuits run over a link to a neighbor, which they
may share with one another and with AX.25 circuits, a text circuit and
one for each PID an endpoint lists.  Ending one of them does not
disconnect a link that others still use, and the far end's disconnect
ends every circuit on the link.  When the link
itself ends, a NET/ROM circuit carries on over another route if there
is one.  A circuit that has no other route ends with the reason
`PORT_DOWN`.

A dialed call fails when the protocol gives up, and is abandoned when
its `Connect` stream or its client ends.  A ringing call is rejected
when its answer time runs out or its endpoint is released, and it ends
when the caller gives up.  An endpoint is released when its `Listen`
stream ends, when it is closed, or when its client ends.  A client ends
when its `Register` stream does, or when the provider stops.  None of
these waits for a time to pass.

Nothing is ever simply left behind.  Every link and every call belongs,
at any moment, either to a client's object or to the provider while it
shuts it down.  If a link comes up for an object that has already
ended, such as when a far end answers an AX.25 call that the client
abandoned, the provider disconnects it at once.  A link the provider
accepted from an endpoint's peer is the provider's until a circuit
takes it, and is disconnected after five minutes in which nothing
under a PID a client may list has crossed it.  (OW1)

## The Station

### Identity

The provider has no address of its own.  Every name it answers to, sends
from or relays for comes from somewhere: from a client's `Bind`, from
the station's identity, or from the neighbors and routes the station
configures.  The station's identity, set with `Configure`, names the
NET/ROM node, by address and alias; the ROSE node, by its link-layer
address and the X.121 addresses it answers for, with the call options of
the far ends it exchanges calls with; the station's ARNGLL
address; and, for each port, its address and the addresses it repeats
frames for as a digipeater.  Each part is optional, and a protocol whose
part is missing does not run: until the identity names a NET/ROM node,
for example, the provider sends no NODES broadcasts and refuses NET/ROM
calls with `NOT_CONFIGURED`.  An identity is malformed if it gives a port
twice, if its ROSE node has no X.121 address, or if it names a NET/ROM
node whose address none of the station's ports has, whether as the
port's own address or as one it repeats frames for, since no neighbor
could then reach the node.

`Configure` replaces the whole identity at once, and sending the same
identity twice changes nothing.  Its reply carries a generation
number, and a request may say which generation it expects to replace,
so that two programs configuring the same station cannot overwrite
each other without noticing (`CONFIGURATION_CHANGED`).
`Configuration` reads the identity in force.  Changing the NET/ROM or
ROSE part restarts that protocol, which ends its circuits, and its
dialed and ringing calls, with the reason `STOPPING`.  The one exception
is the ROSE node's table of far-end options.  A circuit takes its
options from the table when it is set up and does not consult it again,
so a `Configure` that changes nothing else in the ROSE node replaces the
table and ends no circuit; the new options apply to later calls.  The
identity, like the station's neighbors and routes, belongs to no client
and outlives them all, lasting until it is replaced or the provider
restarts.  (SI1, SI2)

What does not name an address, such as the ports themselves, their
modems, timers, broadcast intervals and limits, is the provider's own
configuration, outside this interface, much as a kernel takes its
interfaces' addresses and routes from `ifconfig` and `route` but its
device drivers from elsewhere.

The ROSE node's far-end options are for an implementation several nodes
past any neighbor.  Each entry of the table is an address prefix, the
number of its digits that must match, from none to all ten, and a set
of call options, the `Workaround` values of `rose.proto` that a neighbor
may also carry.  An address has the options of the longest prefix that
matches it and of no other, and an entry of which no digit must match
gives its options to every address that no longer prefix matches.

A circuit's call options are those of the neighbor it goes through
together with those the table gives the far end's address, which is the
called address of a circuit the client places and the calling address of
one it answers.  Routes neither carry these options nor affect them.  A
circuit keeps the options it was set up with, so a change to a
neighbor's call options or to the table applies only to later calls.

### Calls the Provider Handles Itself

Some traffic is the provider's own business rather than any client's.
When a neighboring node sets up an AX.25 link to the station's NET/ROM
or ROSE node address to carry layer 3 traffic, the provider accepts it
itself; no client is asked.  If plain text later arrives on such a link,
it rings the AX.25 endpoint for that address like any other call, with a
flag saying that it rides a layer 3 link; answering it sends nothing on
the air, since the link is already up.  For the same reason, an option
that only a link's setup can settle cannot be given with that `Answer`:
it is refused with `INVALID_ARGUMENT` and the reason `NOT_LIVE`, and the
call goes on ringing.  A provider also repeats, as a digipeater, frames
whose next hop is one of the station's digipeat addresses.

A listening digipeater endpoint comes before the provider.  A connection
request whose next digipeater is the endpoint's address rings on the
endpoint, where the provider would otherwise have repeated the frame or,
as a ROSE switch, answered it itself.  Frames through that address that
belong to none of the endpoint's calls or circuits and are not
connection requests are handled as though the endpoint were not there.
(DG4)

An endpoint that lists PIDs may name the stations it expects links
from, its peers.  A peer's request for a link to the endpoint's address
is accepted by the provider itself, and no client is asked; plain text
that later arrives on the link rings the AX.25 endpoint for the address
as text on a layer 3 link does.  An address that only endpoints listing
PIDs hold takes no calls but its peers'.

An AX.25 link also carries the circuits of endpoints that list PIDs.
The first I frame under a listed PID on a link that has no circuit for
it rings the endpoint that lists it, as a call that rides the link,
and the ring says which PID; answering it sends nothing, and the frame
that rang is the first the circuit delivers.  The `Answer` may give that
PID as its option; any other is refused with `NOT_LIVE`.  A circuit under a listed
PID writes under that PID.

### Neighbors

A **neighbor** is a station reached on a particular port, directly or
through digipeaters.  The station configures the neighbors it knows with
`NeighborAdd`, giving the port and address, the digipeater path if any,
the modulation and framing to use with it, and, if NET/ROM runs to it, a
fixed route quality and whether to measure the route with INP3.

A neighbor may also carry options, each a departure from a standard that
another implementation's errata make necessary.  The options are of two
kinds, and a neighbor carries a set of each.  Its link options, the
`Workaround` values of `ax25.proto`, describe the neighbor's own AX.25,
and the provider applies them to its links with that neighbor alone.
Its call options, the `Workaround` values of `rose.proto`, describe the
ROSE implementation at the far end of a call, and the provider applies
them to the calls that go through that neighbor.  A neighbor carries no
option the station has not named.  With the link option
`long-info-fields` the provider takes I fields of up to 260 octets on
the neighbor's links, whatever their N1.  The other link option,
`segment-unnegotiated`, and the call options `long-data-packets`,
`message-per-packet`, `nointerrupts` and `resend-after-reset` work
around the errata of the same names in
[linux-ax25-errata.md](/docs/design/linux-ax25-errata.md), whose
"Options" section says what each does.

The provider keeps up the link to every neighbor that a ROSE route
names, as X.25 expects of the link under its packet layer.  It brings
the link up and restarts it without waiting for a call, never ends it
for being quiet, and brings it up again after it is lost.  Once no route
names the neighbor, its link is ended when nothing uses it, as any
other is.

The same station can be a neighbor on two ports with different settings
on each.
Adding a neighbor that is already configured replaces its settings.
`NeighborRemove` removes one, unless a ROSE route still names it, which
is refused with `NEIGHBOR_IN_USE`.  `NeighborStat` reads the neighbor
table, which includes both the configured neighbors and those the
provider has learned of, with what it has observed of each: the mode it
was heard in, the traffic it has carried, and recent link conditions.
(NB1 to NB3)

When a call or an unconnected packet names no link mode, a configured
neighbor's mode is used for frames whose next hop is that neighbor;
otherwise the port's default applies.  A request may always name a
mode explicitly, provided the port offers it; `Ports` lists the modes
each port offers, and a request for one it does not offer is refused
with `MODE_NOT_OFFERED`.  (LM1, LM3)

### Routes

ROSE routes are set with `RouteAdd`: a destination address prefix, the
number of its digits that must match, and the neighbor to send matching
calls to.  The neighbor must already be configured on the route's port
(`NEIGHBOR_NOT_FOUND`).  Routes for the same prefix are tried in the
order they were added, and routes added before the identity names a ROSE
node take effect when ROSE starts.  A route is known by the digits of
its prefix that must match, their number, its neighbor and its port, so
two routes whose prefixes differ only in later digits are one route.
Adding a route that is already there changes nothing and leaves it where
it was in the order.

`RouteAdd` sets no NET/ROM routes: NET/ROM's static routing is
given by its neighbors' NET/ROM settings.  `RouteRemove` removes a
route, or makes the provider forget a NET/ROM destination it has
learned, which it will learn again from the next broadcast that names
it; one that is not there is `ROUTE_NOT_FOUND`.  `RouteStat` reads the
routing tables, including the routes created by binding names, and gives
every alias by which each NET/ROM destination is known.  A NET/ROM route learned from
broadcasts has an obsolescence count, the number of broadcast intervals
left before it is dropped if no broadcast names it again.  A route given
by a neighbor's settings is locked: it does not age, and it is reported
as locked and has no count.  (RT1 to RT5)

### Information and Statistics

`Info` describes the provider: its instance, its software and version
for logs, and, for each protocol, whether it is offered, the largest
packet it ever takes, and which options can be changed on a live
circuit; it also gives the stream window figures and the keepalive
interval.  `Ports` describes each port: its name, whether it is a
radio or a wire, its bit rate, its largest frame, its default
modulation and framing, the modes it offers, and the ARNGLL protocol
number its network carries, 1 for a network of many.

`CircuitStat` gives one circuit's figures, by its descriptor: packets,
bytes and frames sent and received, retransmissions, the rejects sent to
ask for what went missing on the way here, the smoothed round-trip time,
the window in use, what is outstanding, how long it has been since the
far end was last heard, and the link the circuit runs over.  A client
that wants to watch its send queue drain polls `CircuitStat`.  `Objects`
is the station's netstat: every endpoint, call and circuit, of every
client, by number, with each circuit's figures, and with the descriptors
of those that are the caller's own.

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
| | `SOURCE_NOT_BOUND` | Sends a raw frame that is not from the endpoint, nor repeated by it, or a NET/ROM datagram from no endpoint of the client's that lists its family |
| | `MODE_NOT_OFFERED` | Names a link mode its port does not offer |
| | `NOT_LIVE` | Answers a call on a link already up with an option that only the link's setup can settle |
| | `NOT_ATTACHED_FIRST` | Opens `Attach` with some other message |
| `FAILED_PRECONDITION` | `NOT_REGISTERED` | Names no client, or one that has ended |
| | `ALREADY_OPEN` | Opens a stream on an object that has had one |
| | `STALE_INSTANCE` | Gives a descriptor from an earlier instance |
| | `NOT_CONFIGURED` | Needs a protocol that the station's identity does not yet run, or a ROSE address it does not name |
| | `NEIGHBOR_IN_USE` | Removes a neighbor that a route names |
| `NOT_FOUND` | `UNKNOWN_DESCRIPTOR` | Gives a descriptor the provider did not issue to this client as this kind |
| | `ENDED` | Gives the descriptor of an object that has ended |
| | `NEIGHBOR_NOT_FOUND`, `ROUTE_NOT_FOUND` | Names a neighbor or route that is not there, or sends a NET/ROM datagram to a node there is no route to |
| `ALREADY_EXISTS` | `IN_USE` | Takes or uses an address that another client holds |
| | `ALIAS_IN_USE` | Advertises an alias already advertised |
| `UNIMPLEMENTED` | `PROTOCOL_NOT_OFFERED` | Needs a protocol the provider does not have |
| `RESOURCE_EXHAUSTED` | `NO_ROOM` | Asks for an object the provider has no room for |
| `UNAVAILABLE` | `STOPPING` | Arrives while the provider is stopping |
| `ABORTED` | `CONFIGURATION_CHANGED` | Expected to replace another generation of the identity |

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
| `ABANDONED` | Was given up before it connected, by the client that dialed it, or by a caller whose protocol gives no reason |
| `UNANSWERED` | Rang until its answer time ran out |
| `ENDPOINT_CLOSED` | Was ringing when its endpoint closed |
| `ABORTED` | Was aborted by its client |
| `IDLE` | Carried nothing for as long as its idle option allows |
| `OWNER_GONE` | Belonged to a client that has ended |
| `PORT_DOWN` | Lost the port or the link beneath it |
| `STOPPING` | Ended because the provider, or its protocol, was stopping |

Events carry no free text that a client must interpret.  Text belongs
in gRPC status messages and in logs.  (ER3)

## Protocol Notes

The proto files' comments give each field's meaning and range.  A few
rules they cannot express are noted here.

**AX.25.**  A path given in `Connect` is the caller's choice of
digipeaters, and the provider follows it as given; the path on a
`Ring` is the reply path, already reversed.  On a call through a
digipeater endpoint, whether it rang or was placed there, `behind`, the
endpoint's address and `via`, in that order, are the path of the
circuit's frames as this station sends them: on a `Ring`, `behind` is
the reverse of what followed the endpoint's address in the request, and
in `Connect` it is in the order the call is to appear to have come
through.  What a link settles on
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

A far end that has no link with this station says so with a DM, which
ends a circuit that is up.  The reason in `Closed` says whether the far
end had by then acknowledged everything this station sent.  It is
`DM_ALL_ACKNOWLEDGED` when it had, which is what a client hears when the
far end hung up and its DISC was lost, and `RESET` when it had not, so
that some of what the client wrote may not have arrived.  `DISCONNECTED`
says that the far end sent DISC.

**NET/ROM.**  INP3 is a way of learning NET/ROM routes, not a
separate protocol.  A NET/ROM address names a node and a user, and a
call is addressed to the node.  Rejecting a call sends a CONNECT ACK
with the choke flag.  NET/ROM has no reset of its own; a reset ends
the circuit.  The transport timeout and the wait after a choke are
from one second to one hour, and the idle timeout at most a day.

**ROSE.**  A ROSE station is an X.121 address together with an AX.25
address, as a CALL REQUEST's facilities carry them.  A CALL REQUEST may
give an X.121 address and say that there is no callsign with it, for the
station calling, the station called or both.  The AX.25 address of that
station is then unset in the `Ring` and in what the circuit was
established with.  A call that names no callsign to call rings only an
endpoint bound to the X.121 address alone, and is refused where there is
none.  In `Connect`, `via` lists the digipeaters on the side of the
station called and `calling_via` those on the side of the station
calling.  The provider writes each list in the CALL REQUEST in the order
given, and a call that lists more than six on the two sides together is
malformed.  The `via` of a `Ring` is the reply path, already reversed,
as it is for AX.25: the calling side's digipeaters in the reverse of the
order in which the CALL REQUEST lists them.  `called_via` lists the
digipeaters on the side of the station called, which here is the
client's own, in the order of the CALL REQUEST.  A clear reports its
cause and diagnostic, whether the provider cleared the call itself, and,
when the clear names them, the AX.25 and X.121 addresses of the node
where the call failed.  Causes and diagnostics are numbers from ISO 8208,
not enums, and a client shows or acts on them as that standard defines
them.  A reset reports its cause and diagnostic too.  A clear or a
reset that the provider begins because the far end broke the
procedure, which it sends with the cause local procedure error, is
reported to the client with the cause remote procedure error and the
same diagnostic.  T1, T2, T3 and the hold-back, which is how long an
acknowledgment waits for data to ride on, are from one second to
4,294,967 seconds, and the idle timeout is at most 71,582 minutes, with
zero for none: the most whole seconds, and the most whole minutes, that
a 32-bit count of milliseconds holds.
Paclen is from 1 to 32,639 octets, the largest packet a ROSE circuit
carries, and is the most of a packet that one DATA packet carries: a
packet no longer than paclen goes in one DATA packet without the M bit,
and a longer one in several of paclen, all but the last marked M, which
the far end puts back together if it reassembles and otherwise receives
as separate packets.  On a circuit whose neighbor or far end has the
`message-per-packet` option, each packet goes in one DATA packet without
the M bit, whatever paclen is, and the circuit's largest packet is the
most one DATA packet carries on the link to the neighbor.  A circuit whose client gives no paclen has the
provider's.  Paclen is also the packet size in force for what is
received: a DATA packet longer than paclen resets the call with cause
local procedure error and diagnostic 39, as X.25 resets one longer than
its packet size, and is not delivered, unless the circuit's neighbor or
far end has the `long-data-packets` option, with which a DATA packet
of any length is delivered.  A run of DATA packets marked M is delivered
as the one packet they make.  A client sends an X.25 interrupt, one to
thirty-two octets, with the `interrupt` control.  The provider sends it
outside the flow control of the circuit's data and answers
`Interrupting`, holding the client's next interrupt until the far end
has confirmed the last; or it refuses it with `InterruptRefused`, whose
reason is `NOT_READY` while the call is not yet accepted or is being
reset or cleared, and `NO_INTERRUPTS` on a circuit whose neighbor or
far end has the `nointerrupts` option.  An interrupt from the far end
is confirmed by the provider and read as an `Interrupt` event, at or
before the place among the data where the far end sent it.  A reset
discards every interrupt not yet sent or not yet confirmed.  Where the link to the neighbor cannot carry
a DATA packet as long as paclen, the paclen in force is the longest it
can carry, and a circuit set up with a longer one reports that as its
largest packet.

**ARNGLL.**  ARNGLL has endpoints, unconnected packets and the
monitor, and no calls.  The monitor decodes data frames, whether sent
to a station, to all stations or to a group, and gives every other
ARNGLL frame as its bytes.  A port's largest frame can change while it
runs, when a network beacon announces a smaller MTU, and endpoints on
the port are told with `PortChanged`.

## Examples

### Calling a Station Through a Digipeater

A client wants to call W1AW from N0CALL, through the digipeater K1ABC.
After registering, it binds an AX.25 endpoint for N0CALL, and calls
`Connect` on it, naming W1AW as the destination and a route of port `vhf`
through K1ABC.  The stream that
comes back begins with the dialed call's descriptor, then shows its
progress: the first SABM attempt, then a report that K1ABC was heard
repeating it.  When W1AW answers, `Connected` arrives with the new
circuit's descriptor and what was established, such as a largest
packet of 256 bytes on an AFSK1200, HDLC link, and the stream ends.
The client then opens `Attach` on the circuit, and exchanges data.  When W1AW
disconnects, the client reads whatever the provider had acknowledged,
then `Closed` with the reason `DISCONNECTED`.

Had the client given up while the call was still being placed, it
would have rejected the dialed call, and read `Failed` with the reason
`ABANDONED`.  If W1AW answered afterwards, the
provider would disconnect the link at once.

### A Digipeater's Calls

A client gives users ROSE access through N2DSY-3.  It binds an AX.25
endpoint for N2DSY-3 as a digipeater, and listens on it.  The user W1AW
calls VE7APU through N2DSY-3 and the X.121 address 3020617385, as
`C VE7APU V N2DSY-3,3020,617385`.  A `Ring` arrives naming W1AW as
`remote` and VE7APU as `local`, with no `via`, and with `behind` holding
617385 and then 3020, from which the client reads the address.  It
answers, and W1AW hears a UA from VE7APU through `617385*, 3020*,
N2DSY-3*`; what W1AW sends afterward by its own path reaches the
circuit.

Later the client is to put a call for W1AW through from VE7APU at
3020617385.  It calls `Connect` on the same endpoint, naming W1AW as the
destination, VE7APU as `source`, and 617385 and 3020 as `behind`.  The
SABM goes from VE7APU to W1AW through `617385*, 3020*, N2DSY-3*`, and
W1AW's answers, which come back through N2DSY-3, 3020 and 617385, reach
the call.

### Answering NET/ROM Calls

A node is to answer NET/ROM calls to GB7XYZ, alias XYZBBS.  The
station's identity names GB7XYZ as the NET/ROM node.  The node program
binds a NET/ROM endpoint for GB7XYZ, advertising XYZBBS, and opens
`Listen` on it, and from then on the provider broadcasts NODES; it
announces the node only while a client listens at the node's address.
When GB7ABC sends a CONNECT REQUEST on behalf of its user G4ABC, a
`Ring` arrives naming them.  The node answers, and gets a circuit; or
rejects, and GB7ABC receives a CONNECT ACK with the choke flag; or does
neither, and when the answer time runs out the provider rejects the call
itself and `Unanswered` arrives.

### Losing the Connection

A client is listening at N0CALL-1, has a connected circuit, and is
placing another call when its connection to the provider fails.  All of
its streams end, and so does everything it held.  The provider stops
answering for N0CALL-1 and abandons the call being placed.  It sends what
it had already accepted for the circuit, waits for the far end to
acknowledge it, and disconnects.  The far end sees an ordinary
disconnection.  When the program reaches the provider again it registers
as a new client, binds N0CALL-1, and listens.

### APRS

An APRS client watches the monitor on port `vhf` for received UI
frames with PID 0xF0, which shows it every APRS frame there whatever
its destination.  To transmit, it binds its own address, N0CALL-10,
and sends beacons with `SendPkt` to an APRS destination such as
`APZ001` via `WIDE2-1`.  To send the same beacon in another framing as
well, such as IL2P, it sends it again, naming that framing.

### Dialing a NET/ROM Service by Alias

A client dials the alias XYZBBS, which two nodes advertise.  The
provider chooses one of them and connects to it, and `Connected` says
which.  A client that wants a particular node dials it by address, or
names the neighbor through which to reach it.

## Guarantees

Taken together, these rules give a client a small number of
guarantees about every call.  No incoming call is completed before a
client answers it, and each is answered or rejected exactly once.  A
circuit closed in an orderly way, by the client or by the provider on
the client's behalf, has had everything the client wrote acknowledged
by the far end.  A client that reads `Closed` has read everything the
far end sent, or has been told of any loss.  Nothing
follows `Closed` on a stream, and a circuit's cause does not change
once it has closed.  A client that abandons a call never sees it
connect.  And no link is ever left without an owner: once a client has
ended, everything it held is ended and its links come down.
