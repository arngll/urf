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
* FlexNet
* ARNGLL

Note that ARNGLL is an unconnected link-layer protocol, and that FlexNet
is a way of routing AX.25 calls from node to node.  A client that calls
through FlexNet places an AX.25 call, so FlexNet has no endpoints, calls
or circuits of its own.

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
* `packet.v1.flexnet`,
* `packet.v1.arngll`

The corresponding `.proto` files define all messages and their
fields, and all RPCs.

The RPCs that change the station are in a service of their own,
`packet.v1.Control`.  The provider offers it to whoever administers the
station, apart from the services it offers its clients, so that being
able to use the station does not mean being able to change it.  How the
two are kept apart is the provider's to decide; one way is to serve them
at different addresses.  `packet.v1.Station`, which only reads, is
offered in both places.  A service that is not offered where a request
arrives fails as any unknown service does, with the status
`UNIMPLEMENTED`.  A provider may also hold back its client services
until it is told to offer them, as described under "Bringing the
Provider Up".

### RPCs

The following RPCs are defined:

| Service | RPC | Kind | Purpose | Section |
|---|---|---|---|---|
| `packet.v1.Packet` | `Register` | server stream | Start a client, which lasts as long as the stream | Clients |
| | `Bind`, `Close` | unary | Create an endpoint and associate it with a protocol-specific address; release it | Endpoints |
| | `SetGroups` | unary | Replace the multicast groups of an ARNGLL endpoint | Endpoints |
| | `Answer`, `Reject` | unary | Answer a ringing call; reject a ringing call or abandon a dialed one | Answering Calls, Placing Calls |
| | `Hand` | unary | Give a ringing call to another program, on a connection of its own | Handing a Call to Another Program |
| | `Abort` | unary | End a circuit at once, discarding what is queued | Ending a Circuit |
| | `SendPkt` | unary | Send one unconnected packet | Unconnected Packets |
| | `CircuitStat` | unary | A circuit's figures | Information and Statistics |
| | `Monitor` | server stream | Watch frames and stations heard | Monitoring |
| `packet.v1.<protocol>.<Protocol>` | `Listen` | server stream | What arrives at an endpoint | Endpoints |
| | `Connect` | server stream | Place a call from an endpoint, and follow its progress and outcome | Placing Calls |
| | `Attach` | bidirectional stream | A circuit's packets and control | Circuits |
| `packet.v1.ax25.Ax25` | `Test` | unary | Ask a station to answer, at the link layer | Testing a Station |
| | `Query` | unary | Ask a station what it can do, without a link | Asking What a Station Can Do |
| `packet.v1.Station` | `Configuration` | unary | Read the station identity | Identity |
| | `NeighborStat` | unary | Read the neighbor table | Neighbors |
| | `RouteStat` | unary | Read the routing tables | Routes |
| | `Info`, `Ports`, `Objects` | unary | What the provider offers, and what is open | Information and Statistics |
| `packet.v1.Control` | `ServeClients`, `StartPorts` | unary | Begin to serve clients; begin to send and receive frames | Bringing the Provider Up |
| | `Quiesce` | unary | Disconnect every circuit and link, and take no more | Taking the Provider Down |
| | `Configure` | unary | Set the station identity | Identity |
| | `NeighborAdd`, `NeighborRemove` | unary | Set static neighbors | Neighbors |
| | `RouteAdd`, `RouteRemove` | unary | Set static routes, and name ROSE nodes | Routes |

Each protocol package has a service of its own holding the streams,
because a stream's messages are that protocol's: `rose.Rose.Attach`
carries ROSE packets and nothing else.  What only one protocol can do is
in its service too, as `Test` and `Query` are in `ax25.Ax25`.
`arngll.Arngll` has `Listen` only; ARNGLL has no calls.
`packet.v1.flexnet` has no service, only the messages that the station's
identity and `RouteStat` use.

---

## Notation

We write a message by its name, with the fields that matter in braces:
`Closed{ax25{DISCONNECTED}}` is a `Closed` event in which the arm for
AX.25 is set and carries the reason `DISCONNECTED`.  A protocol's own
message is written with its package name, as in `ax25.Circuit`.  The
**far end** of a call is the station at the other end of it.

## Objects and Descriptors

A client works with a small number of kinds of object, all of which the
provider creates and owns on the client's behalf.  The client itself is
the first: a program becomes a client by registering, and everything
else it holds belongs to that registration.  An **endpoint** associates
the client with an address, at which it may listen for calls and
unconnected packets, or from which it may place a call.  A call that the
client has placed but that has not yet connected is a **dialed** call; a
call that has arrived at one of its endpoints and that it has not yet
answered is a **ringing** call.  Either kind of call, once connected,
becomes a **circuit**.

Apart from an endpoint that is only used to place calls, each object
lives no longer than the stream through which the client uses it.  A
client lasts as long as its `Register` stream, an endpoint on which the
client listens as long as its `Listen`, a dialed call as long as the
`Connect` that placed it, and a circuit as long as its `Attach`.  When a
stream ends, whether because the client ended it or because the
connection beneath it failed, the provider ends the object in an orderly
way, as described under "Object Lifetimes".  If the stream has not been
opened yet, the object waits for it as long as the client is registered.
An endpoint on which the client never listens lasts until it is closed
or the client ends, however many calls are placed from it.

A client therefore cannot come back to an object after losing its
stream, and the provider keeps nothing for it to come back to.  Each
object has at most one such stream, and a request to open a second is
refused with `ALREADY_OPEN`.  (OS1)

The state of a call determines what kind of object it is, and each kind
accepts only the operations that its state allows.  A dialed call can be
followed or abandoned, but it cannot carry data, because it has not
connected.  A ringing call can be answered, rejected, or handed to
another program.  Only a circuit carries data.  Because each kind has a
type of its own, a request that the state of a call forbids cannot even
be written, so the provider does not have to refuse it.

The provider names each object with a **descriptor**, an opaque value
that only it can make.  Descriptors are typed both by kind and by
protocol: an `ax25.Circuit` and a `rose.Circuit` are different message
types, as are a `rose.Circuit` and a `rose.Ringing`, so a client
cannot pass one where the other is expected.  Where a request carries
parameters particular to a protocol, such as the cause a ROSE clear
should carry, the descriptor and those parameters travel together in
that protocol's arm of the request.  (DS1)

A client cannot construct a descriptor.  The provider binds each one to
the object it names, including the object's kind and protocol; one way
to do this is with a keyed MAC over the object's number, kind and
protocol.  A made-up descriptor, one that belongs to another client, and
one presented as the wrong kind are therefore all simply unknown.  A
request that gives any of them is refused with `NOT_FOUND` and the
reason `UNKNOWN_DESCRIPTOR`, which does not say which of the three it
was.  (DS2)

The provider never reuses a descriptor while it runs, so it can tell an
object that has ended from one it never issued.  A request on an object
that has ended is refused with `NOT_FOUND` and the reason `ENDED`.  Each
descriptor also identifies the run of the provider that issued it, which
is called its **instance**.  A descriptor from an earlier instance is
refused with `FAILED_PRECONDITION` and the reason `STALE_INSTANCE`.  The
instance is checked before anything else, because a provider has no
means of checking the rest of a descriptor that an earlier instance
made.  `Reject`, `Abort` and `Close` are exceptions to both refusals,
for the reason given under "Ending a Circuit".  (DS3, DS4)

Besides its descriptor, each object has a **number**, unique within the
instance.  Numbers appear in logs and in the station's listing of what
is open, where anyone may see them, but a request cannot use a number to
name an object.  Only the object's owner holds its descriptor.  The
listing gives a client the descriptors of its own objects as well as
their numbers, so a client that gave up waiting for the reply to a
`Bind` or an `Answer` can find there what the request made.  (DS5)

## Addresses and Values

Each protocol has its own package, with its own address types, requests,
events and descriptors.  Where a request or event might concern any of
several protocols, it is a `oneof` with an arm for each protocol, which
holds that protocol's message.  No message carries a protocol tag next
to fields whose meaning depends on it.  (TY1)

The protocols address stations differently.  An AX.25 address is a
callsign and an SSID, and a frame may carry a path of up to eight
digipeaters.  A NET/ROM address names both a node and a user, each by a
callsign and SSID.  Either may also be known by aliases, and any number
of aliases may stand for one address.

A ROSE address is an X.121 address together with an AX.25 address.  A
ROSE call may carry two digipeater paths, one between the calling
station and its switch and one between the called station and its own
switch, with up to six digipeaters in the two together.

A FlexNet node, or a destination that FlexNet has a route to, is a
callsign and a range of its SSIDs, given by the lowest address and the
highest SSID.

An ARNGLL address is a HAM-64 address, and an ARNGLL frame is addressed
to one station, to all stations, or to a multicast group.  A group
belongs to IPv4 or to IPv6.  It is named by the last three octets of the
IPv4 multicast address or the last seven of the IPv6 one, in the order
the address is written, because that is all of the address that a HAM-64
address can hold.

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

An AX.25 PID is a number from 0 to 255.  The provider uses some of them
for its own protocols: 0x01 for ROSE, 0x08 for segmentation, 0xCF for
NET/ROM and, if it offers FlexNet, 0xCE for that.  A circuit or an
unconnected packet may not use one of these, and an endpoint may not
list one, although a raw frame, described under "Unconnected Packets",
may use any PID.  A circuit's PID is given when the call is placed or
answered, and does not change while the circuit lasts.  It must be one
for which the client holds the address, except that a call from an
endpoint that only places calls is always under 0xF0 and the client
holds nothing for it.  A call may instead ask for a circuit that carries
every PID, described under "Every PID", and that too is settled when the
call is placed or answered and does not change.  (TY7)

A **port** is a channel on which the provider sends and receives
frames: a radio channel served by a modem, or a wire such as an IP
path.  Ports are named by one to thirty-two characters from the
letters, digits, `-` and `_`, and the names are case-sensitive.  A
request naming a port the provider does not have is refused with
`INVALID_ARGUMENT` and the reason `NO_SUCH_PORT`.  (TY8)

Every enum's zero value is `*_UNSPECIFIED`, and the provider never sends
it.  A request that leaves a required enum unspecified is refused.  A
client that reads zero in an event, or a value it does not know, should
treat the field as unknown to it and not as an error, so that providers
can add values without breaking older clients.  (TY9)

A request that breaks any of these rules, or a range stated in the
proto files, is refused with `INVALID_ARGUMENT` and the reason
`MALFORMED`, and the status names the offending field.  Inside the
provider and inside a client, values are kept as already-checked
types, so that nothing downstream has to check them again.  (TY10)

## Clients

A program that is to hold anything calls `Register` first.  It returns a
stream with a single message, which gives the program its client
descriptor and the provider's instance.  The program is a client for as
long as it holds the stream open.  (CL1)

Every other RPC of `Packet`, and every RPC of the protocols' services,
carries the client descriptor in its request metadata, under the key
`packet-client-bin`, and acts for the client it names.  An RPC without
one, or with the descriptor of a client whose stream has
ended, is refused with `NOT_REGISTERED`.  The descriptor travels with
each request because a connection does not identify a client: a gRPC
library may carry one program's requests on several connections, and a
proxy may carry the requests of several programs on one.  It follows
that a program can be several independent clients on a single
connection, by registering more than once.  (CL2)

The one exception is a connection on which the provider hands a call to
a program, described under "Handing a Call to Another Program".  The
provider has already made a client for that connection, and `Register`
returns that client, with the call it holds, once.  A second `Register`
on the connection is refused with `ALREADY_OPEN`.  In every other way
the client is like any other.

The requests of `Control` and `Station` act for no client and hold
nothing, so they need no client descriptor, and a program that makes
only those does not register.  `Objects` alone makes use of a descriptor
if it is given one, as described under "Information and Statistics".

When the `Register` stream ends, the client ends, and with it everything
it holds.  Its circuits are disconnected in an orderly way, so that what
the client wrote is still delivered; its dialed calls are abandoned, its
ringing calls rejected, and its endpoints closed.  The provider makes no
distinction between a client that ends the stream because it has
finished and one that exits, crashes or loses its connection.  There is
no way to resume a client.  A program that has lost its connection has
to register again, as a new client that holds nothing.  (CL3)

Both ends of a connection send HTTP/2 keepalive pings, at an interval
the provider publishes in `Info`, and each permits the other's pings at
that interval.  If a ping goes unanswered, the connection is lost and
the streams on it end.  This is how the provider learns of a client
whose host has failed or become unreachable.  (ST9)

When the provider restarts, every RPC in progress fails with
`UNAVAILABLE`, and everything that its clients held is gone.  Each
program registers again when it can reach the new instance.  (IN1)

## Endpoints

`Bind` creates an **endpoint**, and does no more than associate the
client with an address.  To use the endpoint, the client then makes
another request.  `Listen` receives the calls and unconnected packets
that arrive there, and `Connect`, described under "Placing Calls",
places a call from it.

Until the client listens, any call or unconnected packet that arrives
for the endpoint is dropped, and the provider sends nothing in reply.  A
calling station then hears what it would hear if its frame had been
lost, and may well try again after the client has begun to listen.  An
endpoint on which the client never listens is discarded when the client
ends.

The reply to `Bind`, `Bound`, gives the endpoint's descriptor and the
answer time and backlog it was granted, both of which are described
under "Answering Calls".

What the name of an endpoint consists of depends on the protocol.

An AX.25 endpoint names a callsign and an SSID, or any SSID of the
callsign, and the ports it is bound on, or all of them.  It may also
list PIDs, each only once.  An endpoint that lists PIDs may name its
peers, which are the stations it expects links from.

A NET/ROM endpoint names a callsign and an SSID, or any SSID of the
callsign.  If it names the SSID, and so a whole address, it may also
name aliases, each with its quality, to be advertised in NODES
broadcasts while the client listens on it.  Any number of aliases may
stand for one address, as KZCHAT, KZBBS and KZNODE may all stand for
KZ2X-3, and every one of them is advertised.  An endpoint that leaves
the SSID open may not name any, because a broadcast must say which
address an alias stands for.  The address is always that of a node.  It
is never the callsign of the user a call is placed for, which belongs to
the call and is given with it.

Instead of aliases, a NET/ROM endpoint that names a whole address may
list families, for sending and receiving datagrams.  A family is a pair
of octets, which a datagram carries where a circuit's frame carries its
index and id.  An endpoint that lists families advertises no alias,
receives datagrams of those families, and receives no calls.  The
families 0x00 0x00 and 0x00 0x01 are reserved for the provider.

The station's NET/ROM addresses come from its identity ("Identity"), and
`Bind` chooses among them without adding to them.  An endpoint that
names a whole address must name one of the station's, and one that leaves
the SSID open needs at least one of the station's addresses to have its
callsign.  A name that meets neither condition is refused with
`ADDRESS_NOT_AVAILABLE`.  An endpoint that lists families must name the
address of the node itself, because the provider sends datagrams from
that address; one that names a further address of the station's is
`MALFORMED`.

A client that only places NET/ROM calls needs no address, and may bind
an endpoint whose name leaves the station out.  Such an endpoint holds
no name, so any number of clients may each have one or more of them.  It
has nothing at which a call or a datagram could arrive, so `Listen` on it
is refused with `MALFORMED`, and it may not name aliases or list
families.

An AX.25 endpoint may likewise be bound only to place calls.  It names a
whole address, from which its calls come, and the ports it is bound on,
and it lists no PIDs and no peers.  It does not hold the address, so any
number of clients may each have one or more such endpoints for it,
whether or not another client answers calls there.  `Listen` on it is
refused with `MALFORMED`, and so is a call from it that names a PID.

A ROSE endpoint names an X.121 address and an AX.25 address, which is
the callsign called there.  It may list identifiers, each only once.  An
identifier is the first octet of a call's call user data, and the
endpoint receives the calls that carry one of those it lists.  The X.121
address must be one that the station's identity gives its ROSE node, and
a name with any other is refused with `ADDRESS_NOT_AVAILABLE`.

A ROSE endpoint may instead name the X.121 address alone.  It then
stands for every callsign at that address that no other endpoint names,
and each call that rings on it says which callsign was called, so that
the client learns which service was asked for.  Such an endpoint can
answer calls but not place them: `Connect` on it is refused with
`MALFORMED`.

A ROSE endpoint may also be bound only to place calls.  It names an X.121
address of the station's and the AX.25 address its calls come from, and
lists no identifiers.  Such an endpoint holds no name, so any number of
clients may have one for the same addresses, whether or not another
endpoint answers there, and binding one is never refused with `IN_USE`.
`Listen` on it is refused with `MALFORMED`.  It is closed if the station no
longer has the X.121 address.

An ARNGLL endpoint names an address on a port, and any multicast groups
whose packets it wants.  It may list protocol numbers, each only once
and none of them zero.

Only a ROSE endpoint can leave out the callsign.  There is no AX.25,
NET/ROM or ARNGLL endpoint for every callsign at once, because on a
shared channel that would mean answering other stations' calls.  ROSE is
different because a call names an X.121 address before any callsign.  A
call that arrives for one of the station's X.121 addresses is already
this station's to answer or refuse, whatever callsign it names.  (BN1)

A name belongs to one client at a time, and a second client that tries
to bind a name already held is refused with `IN_USE`.  A client may bind
one name more than once.  What arrives for the name then goes to the
endpoint on which the client is listening, or to the oldest of them if
there are several.  An endpoint that only places calls holds no name,
and binding one is never refused with `IN_USE`.

An alias can be advertised for only one address at a time
(`ALIAS_IN_USE`), so a client cannot advertise the alias that the
station's identity gives its NET/ROM node.  If `Configure` gives the
node an alias that an endpoint already advertises, the node takes it
over: the provider stops advertising it for the endpoint, which remains
bound to its address.  If a later identity gives the alias up, the
provider advertises it for the endpoint again.

Where endpoints overlap, the more specific one wins.  An endpoint that
names a particular SSID takes precedence over one that leaves the SSID
open, and one bound on a particular port over one bound on every port.
So a station can bind `KZ2X` with any SSID as a catch-all, and still let
another client bind `KZ2X-7` for a service of its own.

A ROSE endpoint that names a callsign takes precedence over one that
names the address alone.  Among the ROSE endpoints that name the
callsign called, one that lists the call's identifier is preferred to
one that lists none.  Only if none of these can receive the call does it
go to the endpoints that name the address alone, where the same
preference applies.

An AX.25 name is held separately for each PID that the endpoint lists,
and an endpoint that lists none holds the name for all the rest.  Two
clients may therefore bind one address on one port, as long as no PID is
listed by both and at most one of them lists none.  For example, a
station can hold `KZ2X-7` for text while another client holds it for
PIDs 0xCC and 0xCD.  (AN8)

An AX.25 endpoint may instead be bound as a digipeater.  It then stands
in the path of calls and not at either end of them, and it answers and
places calls for other stations, as a ROSE switch's user access does.  A
digipeater endpoint names one whole address, on one or more ports, and
lists no PIDs and no peers.

An address bound as a digipeater and the same address bound as a station
are two different names.  Either may be held without the other, and they
may be held by the same client or by two.  Holding an address as a
digipeater does not make the provider answer calls addressed to it.  As
with any other name, a second client that tries to bind an address
already held as a digipeater is refused with `IN_USE`.  (DG1)

An AX.25 or ARNGLL name may be bound before the station's identity is
configured.  A NET/ROM or ROSE endpoint cannot be, even one that names
no address: until the identity names a node of its protocol, `Bind` is
refused with `NOT_CONFIGURED`.

If a later identity takes away the address that a NET/ROM or ROSE
endpoint names, the provider closes the endpoint.  Its `Listen` stream
delivers what is left, including an `Abandoned` for each call that was
ringing, and then ends with the status `ADDRESS_NOT_AVAILABLE`.  An
endpoint that leaves its SSID open is closed when the last of the
station's addresses with its callsign is taken away, and one that lists
families when its address is no longer the node's.  An endpoint that
names no address is never closed for this reason.

Once a name is bound, a call placed at this station to that name reaches
the endpoint directly, without going over the air.

`Listen` opens a stream of everything that arrives at an endpoint, in
the order it arrives.

A `Ring` event delivers a ringing call, with its descriptor, the caller,
the address the call was made to, and the path it took.  If the answer
time of a ringing call runs out before the client answers it, an
`Unanswered` event says so.  If the call ends before that for another
reason, because the caller gave up or the endpoint was closed, an
`Abandoned` event says so and carries the cause.  A `Handed` event says
that the client has handed the call to another program, and that the
call has left the endpoint.  A `Refused` event says that a call was
turned away because too many were already ringing.

A `Received` event delivers an unconnected packet addressed to the
endpoint, with its source, path, port, time of arrival and details of
how it was received.  A `PortChanged` event says that a published
attribute of a port the endpoint is bound on has changed, such as its
largest frame or its largest ARNGLL packet.  The figures that the
provider measures on a port ("Information and Statistics") change all
the time, so no event is sent when only they do, and a `PortChanged`
leaves them out.

A client that falls behind may miss some events, but it is always told
so.  `Listen` may drop `Refused` notices and received packets, but never
a ringing call.  It reports every drop, in order, with a `Dropped` event
that gives the count.  The count does not include anything dropped
before `Listen` was issued.  The monitor behaves the same way when its
client falls behind.  (ST8)

An endpoint on which a client listens lasts as long as its `Listen`
stream.  When the client ends the stream, or loses the connection that
carries it, the endpoint is released.  Calls still ringing on it are
rejected, the aliases it advertised are withdrawn, and calls to its name
stop reaching the client.  Circuits that were answered or placed from
it, and calls being placed from it, are not affected, since each has a
stream of its own.  (AN6)

`Close` releases an endpoint on request.  It is the way to discard an
endpoint on which the client is not listening, and the orderly way to
stop listening on one: the `Listen` stream delivers what is left,
including an `Abandoned` for each call that was ringing, and ends
normally.  (AN7)

`SetGroups` replaces the whole list of multicast groups that an ARNGLL
endpoint named, while the client goes on listening on it.  The endpoint
keeps its descriptor, its `Listen` stream and its address.  Each frame
is matched against either the old list or the new one, never a mixture.
A request that names another client's endpoint is refused with
`UNKNOWN_DESCRIPTOR`.

## Answering Calls

The provider never completes an incoming call on a client's behalf.
When a call arrives for a bound name, the provider leaves it
unanswered and delivers a `Ring` on the endpoint's `Listen` stream:
an AX.25 SABM goes without a UA, a NET/ROM CONNECT REQUEST without a
CONNECT ACK, and a ROSE CALL REQUEST without a CALL ACCEPTED.  The
caller's own retransmissions of the call while it rings are the same
call, not new ones.  (AN2)

A ringing NET/ROM or ROSE call shows the link it came through: its
port, the neighbor's address, and the station's own address on that
link, which need not be the address that was called.  A ringing ROSE
call also shows the caller's call user data and the logical channel it
holds on the link.

The client then decides.  `Answer` completes the call by sending the
protocol's acknowledgment, and returns `Connected` with the new
circuit's descriptor and what was established.  Options given with
`Answer` apply to the circuit from the start.  `Reject` refuses the
call.  AX.25 does this with a DM, and NET/ROM with a CONNECT ACK
carrying the choke flag.  ROSE sends a CLEAR REQUEST carrying the cause
and diagnostic the client gives, or the provider's own if it gives none.
Only ROSE can carry a reason to the far end.  (AN3)

Answering can race other events.  If the answer time has already run
out, or the caller has given up, or the endpoint has been closed, the
ringing call has ended, and `Answer` is refused with `ENDED`; the
`Listen` stream says why.  If the call ends while it is being answered,
`Answer` returns `Failed` with the reason.  In every case a call is
answered or rejected exactly once.  A client that gives up waiting for
the reply to `Answer` never learns the circuit's descriptor from it, so
if the call connects all the same, the circuit is disconnected at once.
(AN3)

A call that nobody answers must not ring forever, so each endpoint has
an **answer time**.  When a call has been ringing for that long, the
provider rejects it and delivers `Unanswered`.  The far end sees exactly
what it would see if the station answered for the name but no client had
bound it: an AX.25 DM, a NET/ROM CONNECT ACK with the choke flag, or a
ROSE CLEAR REQUEST with cause 0x05 (network congestion) and diagnostic
120.

An answer time should be shorter than the time for which callers usually
go on retrying, so that a caller hears a refusal before it gives up.
The provider sets default answer times for each protocol, and a client
may ask for a longer one when it binds.  The time granted is given in
the reply to `Bind`.  It is never shorter than the default and never
longer than a maximum the provider allows.  (AN4)

A call for a name that the provider answers for, but which no client has
bound, is refused at once in the same way.  A call for a name that the
provider does not answer for at all is ignored without reply, because on
a shared channel most calls are between other stations.  A name is
answered for only in its own protocol: an AX.25 call to an address that
is bound only as a NET/ROM endpoint is not for this station.

An endpoint also has a **backlog**, the number of calls that may ring on
it at once.  Calls beyond it are refused in the same way, and `Listen`
reports each with a `Refused` event.  A client may ask for a backlog of
1 to 1024 when it binds, and gets 16 if it does not ask.  (AN5)

When a client listens on a digipeater endpoint, the endpoint receives
each connection request heard on its ports in which the next digipeater,
the first that has not yet repeated the request, is the endpoint's
address.  The call rings like any other, with the same backlog and
answer time.

The `Caller` of such a call gives the calling station as `remote` and
the called station, which is not the endpoint's address, as `local`.
`via` is the path back to the caller, as it is for any call.  `behind`
holds the digipeaters that followed the endpoint's address in the
request, nearest `local` first, which is the order in which a reply
carries them.  The request may also have named digipeat addresses of the
provider's own directly before the endpoint's address.  The provider has
already repeated the request at those itself, so they are not part of
the way back that is still to be repeated, and `via` leaves them out.
It holds only the digipeaters between those addresses and the caller.

When the client accepts the call, the provider answers as the called
station.  The circuit's frames then go from `local` to `remote` by
`behind`, then the endpoint's address, then any such addresses of the
provider's own, then `via`.  All of these except `via` are marked as
having repeated the frame.  In the other direction, a frame belongs to
the circuit if it arrives from `remote` for `local` by the reverse of
that path, and none of the marked digipeaters has repeated it yet.  A
`pid` option in the `Answer` is refused with `IN_USE` if another client
holds the endpoint's own address under that PID.

While the call rings, a frame that arrives in that way belongs to the
call.  A DISC abandons the call, as a caller's DISC abandons a call
ringing on any endpoint, and the provider answers it with a DM by the
marked path.  A call that the client refuses, or that goes unanswered,
is refused by the same path.  (DG2)

### Handing a Call to Another Program

The program that listens for calls is not always the one that should
answer them.  A program may listen on behalf of several services, for
example, and start a new process for each caller.  The first program
could answer the call and copy everything between the caller and the
second, but it would then be in the path of the call for as long as the
call lasts.  `Hand` instead moves a ringing call to another program, on
a connection of that program's own.

The provider makes a new connection to itself, on which nothing has been
sent, and a new client that holds the call and nothing else.  It gives
the first client the other end of the connection as a file descriptor.
The first client can leave that descriptor to a process it starts, or
pass it to a program that is already running.  Whichever program ends up
with it speaks this interface on it from the first byte.  Handing a call
over in this way needs both programs to be on the provider's host.

A gRPC message cannot carry a file descriptor, so the provider has a
second socket for them, a Unix-domain stream socket beside the address
where it serves its clients.  A client that means to hand calls over
connects to this **descriptor socket** and writes its client descriptor
there before anything else.  The provider answers with a single zero
octet once it has matched the socket to the client, and the client waits
for that octet before it asks for a call to be handed over.  The
provider closes a connection that begins with anything other than the
descriptor of a client it has, that says nothing for some seconds, or
that belongs to a client which already has a descriptor socket.  The
client writes nothing more on the socket.  It lasts until the client
closes it or ends.

`Hand` names a ringing call by its descriptor.  On success the provider
writes a record to the client's descriptor socket and then replies, so
that the record is there to be read when the reply arrives.  Each record
is eight octets long and holds the call's number, as the `Ring` event
gave it, with the most significant octet first.  The file descriptor
travels with the record as `SCM_RIGHTS` ancillary data.  Several calls
may be handed over at the same time, and the number says which of them a
file descriptor belongs to.

From then on the call belongs to the new client.  `Listen` reports it to
the first client with a `Handed` event, it no longer counts toward the
endpoint's backlog, and it goes on ringing when the endpoint is closed
or the first client ends.  `Answer` and `Hand` from the first client are
refused with `ENDED`, and `Reject` finds that the call has ended.  The
caller sees none of this.

A client that has no descriptor socket is refused with
`NO_DESCRIPTOR_SOCKET`, as is every client of a provider that was given
no place to put one.  When too many descriptors are already waiting to
be read, or the provider can open no more, the request is refused with
`NO_ROOM`.  A call whose hand-over is refused still belongs to the
client that asked, and rings as before.

The program that receives the file descriptor registers on it.  The
reply gives its client descriptor and the provider's instance, as it
always does, and also the call, with everything that a `Ring` event says
about one.  The call has a new descriptor and a new number, because it
is now another client's object.  The program answers or rejects it as any
client does.  An option that needs an address, such as an AX.25 `pid`, is
allowed if the address is free for either the new client or the client
the call first rang for.  The new client may also bind, listen and place
calls, and may hand the call on through a descriptor socket of its own.

The answer time goes on running while the call changes hands and is not
started again.  The new client has no `Listen` stream on which the call
could be reported, so if the call ends before it is answered, the client
learns of it when `Answer` is refused with `ENDED`.

The new client exists from the moment of the hand-over, before any
program has registered.  If the connection closes first, because the
program never started or failed early, the client ends and the call is
rejected.  The provider can see that the connection has closed only when
every copy of the file descriptor has been closed, so a program that
leaves one to a process it starts should then close its own.

Only a ringing call can be handed over.  A circuit cannot, because part
of its state is in the client that holds it: the `Attach` stream belongs
to that client's connection, and some of what the far end sent may
already have been read from it.  A program that means to hand a call to
another therefore does so before the call is answered.  (AN9)

## Placing Calls

`Connect` places a call from an endpoint the client has bound, and
returns a stream on which the client follows it.  For AX.25 and ROSE the
endpoint's address is the source of the call.  For AX.25 that is the
calling station, unless the endpoint is a digipeater; for ROSE it is the
user the call is placed for.  An AX.25 endpoint that leaves its SSID open
does not say which SSID the call comes from, so the request must; for an
endpoint that names its SSID, the request must not.

A NET/ROM call has a user and a node at each end.  The request names the
user the call is placed for, and a request that names none is malformed.
The user need not be one of the station's addresses, and nothing is bound
at it.  If the endpoint names a whole address, the call comes from that
address.  If it leaves the SSID open or names no address, the call comes
from the address of the station's NET/ROM node.  An endpoint that lists
families places no calls.

A ROSE call can come only from an X.121 address that the station's
identity gives it.  It can come only from an endpoint that names a
callsign there, because that callsign is the user the call is placed for.

What else the request names depends on the protocol.  An AX.25 call
names its destination.  It may give a route, which is a port and a
digipeater path, and a link mode, which is a modulation and a framing.
It goes out on a port the endpoint is bound on.  Besides its user, a
NET/ROM call names its destination, which is either a node's address or
an alias, and optionally the neighbor through which to send it.

A ROSE call names a destination address, and optionally the AX.25
address to call there.  It may list the digipeaters through which the
switch at that address is to reach the called station, and those through
which the user the call is placed for reached this station.  It may also
carry up to sixteen octets of call user data, the first of which says
what the call carries.

A call in any of the protocols may carry options for the circuit, each
at most once.  (LC1, BN2)

An AX.25 call from an endpoint that lists PIDs must name one of them
with the circuit's `pid` option, and the circuit is then under that PID.
If there is already a link to the station, the call joins it and nothing
is sent; otherwise the call sets up a link.  The options of a joining
call that can change on a live circuit are set on the link once the call
has connected, and hold for every circuit on it.  A call that would join
a link may not give an option that can be settled only when a link is
set up.  Such a call is refused with `INVALID_ARGUMENT` and the reason
`NOT_LIVE`, as an `Answer` on such a link is.  A call from such an
endpoint that names no PID, or one the endpoint does not list, is
malformed.

A call from an endpoint that lists no PIDs is a text call unless its
options say otherwise.  The `pid` option puts the circuit under another
PID that the endpoint holds, and the `every_pid` option asks for a
circuit that carries every PID.  A call may give one of the two but not
both.  The `stream` option, described under "Packets", may go with `pid`
but not with `every_pid`.

A call from a digipeater endpoint is placed for another station.  The
request names that station as `source`, and may give, in `behind`,
digipeaters that the call is to appear to have passed already.  It names
no SSID and no PID, though it may ask for every PID.  A request on a
digipeater endpoint that names no
source is malformed, and so is a request on any other endpoint that
names one or gives `behind`.

The call goes from `source` to the destination by `behind`, then the
endpoint's address, then `via`, with `behind` and the endpoint's address
marked as having repeated it.  `behind`, the endpoint's address and
`via` together are at most eight digipeaters.  Replies that arrive by
the reverse path, with the endpoint's address next to repeat, belong to
the call.  Its `repeated_by` progress reports only the digipeaters in
`via`.

Such a call makes a link of its own and never joins one.  If the station
already has a link between that source and the destination on the port,
the call fails with `ALREADY_LINKED`.  (DG3)

A client may place any number of calls from an endpoint, one after
another or at once, and may listen on the same endpoint meanwhile.

The provider routes every call.  If the request gives a route, the
provider uses it.  Otherwise it uses what the station has configured for
the destination or, failing that, a route of its own choosing.  When
there is no route at all, the call fails with the reason `NO_ROUTE`.

FlexNet is one source of such a route.  If an AX.25 call gives no route,
the station has configured nothing for its destination, and FlexNet has a
route there, the call goes to the neighbor that FlexNet names, on that
neighbor's port, with the neighbor as a digipeater.  If the destination is
the neighbor itself, or in the neighbor's range, the call goes to it
directly.  If the source is not in the range of the station's own FlexNet
node, the node's address goes into the path as a digipeater that has
already repeated the call, because the network needs it to find the way
back.  `Connected` does not list that digipeater.  FlexNet does not route
a call whose endpoint is not bound on the neighbor's port, or one whose
path would then have more than eight digipeaters.

A call to a name bound at this station reaches it directly, unless the
request gives a route that leads elsewhere, such as through a
digipeater.  An AX.25 route may name digipeaters and leave out the port,
and the port is then the one on which the first hop is a configured
neighbor.  If the first hop is a neighbor on more than one port, the
request is ambiguous, and is refused with `INVALID_ARGUMENT`.  A NET/ROM
call to an alias reaches a node that advertises the alias, and
`Connected` says which node.  (RG1 to RG3)

The stream `Connect` returns begins with the dialed call's descriptor.
It then carries whatever progress the protocol has to report.  For AX.25
that is each SABM attempt, the outcome of XID negotiation, and a
digipeater heard repeating the call.  For NET/ROM and ROSE it is the
link to the first neighbor coming up, and for NET/ROM also each attempt.
For ROSE it is also each CALL REQUEST, with the neighbor it is sent to
and the logical channel it is sent on.  T1 starts when the request is
reported, even if the link to the neighbor is still coming up.  When a
neighbor refuses the call and the provider asks another one, the new
request is reported in the same way, and T1 starts again.  Finally the stream carries exactly one outcome, `Connected` with the new
circuit or `Failed` with the reason, and ends.  The endpoint remains
when the stream ends.  Because the stream's messages are the protocol's
own, each protocol's `Connect` belongs to that protocol's service.
(DL1)

`Reject` on a dialed call abandons it.  The client's side ends at once:
its stream ends with `Failed` and the reason `ABANDONED`, and it will
never see `Connected`.  If the call has already connected when the
`Reject` arrives, there is nothing left to abandon.  `Reject` then
reports that the call had connected and changes nothing, and the client
ends the circuit as it would any other.

What the far end sees depends on the protocol.  AX.25 follows the
specification's rule for a disconnect requested while a link is being
set up: the attempts go on, and if the far end answers with a UA after
all, the link is disconnected at once.  NET/ROM stops sending CONNECT
REQUESTs, and answers a CONNECT ACK that arrives afterwards with a
DISCONNECT REQUEST for the circuit it made.  ROSE sends a CLEAR REQUEST,
with the client's cause if it gives one.  (LC4)

Ending the stream, or losing the connection that carries it, abandons
the call in the same way.  A client that has not yet read the outcome
then cannot know whether the call had connected.  If it had, and the
provider could not deliver `Connected`, the provider disconnects the
circuit.  A client that has given up on a call but not on the provider
should therefore use `Reject`, and read the stream to its end.  (LC5)

## Circuits

### What a Circuit Reports

When a call connects, `Connected` gives the new circuit's descriptor and
what was established: the addresses and path; whatever the protocol
negotiated, such as AX.25's version, modulus, window and maximum frame
size; the largest packet the circuit accepts as one write, a limit that
a stream does not have; and the link it runs over.  The link is
described by its port, whether that port is a radio or a wire, the
modulation and framing in use, the bit rate, and the largest frame.  For
NET/ROM and ROSE, it is the link to the first neighbor, and the
neighbor's address and the station's own address on that link are given
with it.

The port and the modulation and framing do not change while the circuit
lasts.  An answered call keeps the mode its caller used, and a dialed
call keeps the mode it was placed in.  The negotiated values can change,
through options set on the circuit, and the first neighbor of a NET/ROM
or ROSE circuit can change when its route does.  The link and the
station's address on it then change too, and a NET/ROM circuit's stream
gives each new link in a `Through` event.  What a `Ring` said of the link
is how the call arrived, and a NET/ROM circuit's own packets may leave
by another link from the start.  `CircuitStat` always gives the current
values.  (LM4)

### Attaching

A client reads and writes a circuit through a single `Attach` stream.
The stream belongs to the circuit's protocol: an AX.25 circuit's
stream carries AX.25 data and control, and a ROSE circuit's carries
ROSE data and control, so nothing written on one can belong to
another protocol.  (CO3)

The first message on the stream names the circuit.  The provider then
sends whatever has arrived on the circuit since it connected, followed
by what arrives from then on.  A stream whose first message is anything
else is refused with `NOT_ATTACHED_FIRST`.  (ST1)

From then on, the client writes data and `Control` messages, and on a
stream `Flush` messages, and reads data, events and `ControlResponse`
messages.  The kinds of data are the protocol's own.  AX.25 and NET/ROM
have a `Data` message, and an AX.25 one may say which PID its packet is
under.  ROSE has `Data` and `Qualified`, the latter being data sent with
the X.25 Q bit set.

The events are these.  `Reset` says that the link or call has been reset
and carries on, and `Loss` that data has been lost.  `Dropped` appears
only on an AX.25 circuit under a PID that an endpoint lists, and says
how many packets have been dropped for want of room since the last one
the client read.  `Interrupt`, on a ROSE circuit, carries the data of an
X.25 interrupt from the far end.  `Through`, on a NET/ROM circuit, gives
the link that the circuit now runs over, each time it changes, and
describes it as `Connected` does.  A client that has not been reading is
given only the latest, ahead of the data that is waiting for it.
`Closed` is always the last thing the stream carries.

A circuit is attached once, and lasts as long as the stream.  If the
client ends the stream before the circuit has closed, or loses the
connection that carries it, the provider disconnects the circuit as if
the client had asked for an orderly disconnect: everything it had
accepted is sent first, and the provider waits for the far end to
acknowledge it for as long as "Ending a Circuit" allows.  What the far
end sends in the meantime is discarded, because there is nobody to read
it.  (ST2)

A circuit that has connected but has not been attached waits for its
client.  Once the protocol's window is full, flow control holds the far
end off.  If the circuit closes in the meantime, the provider keeps what
arrived, and the cause, until the client attaches and reads them.  (LC7)

### Packets

A circuit is a **packet** circuit or a **stream** circuit.  It is a
packet circuit unless the client gives the `stream` option in `Connect` or
`Answer`.  The choice lasts as long as the circuit: on a live circuit the
option can be read, and an attempt to set it is refused with `NOT_LIVE`.
The far end is told nothing of it.

A packet circuit carries **packets**.  Each data message a client writes
is one packet, and the provider sends it as a unit.  A packet larger
than a frame is fragmented by the protocol's own means, which are AX.25
v2.2 segmentation, the NET/ROM more-follows flag or the X.25 M bit, and
the far end reassembles it.  A provider chooses for itself how to split
a packet into frames.  It stays within the circuit's paclen, unless the
protocol cannot count that many fragments, and it never joins two
packets into one.

In the other direction, each data message the client reads is one
packet, as the far end sent it.  Where the protocol marks no boundaries,
as on an AX.25 link without segmentation, each frame arrives as a packet
of its own.  (PK1, PK2)

Each packet circuit reports the largest packet it will accept as one
write.  On an AX.25 link without segmentation, that is the largest
information field the link allows, N1, whatever the circuit's PID.  It
is N1 for a text circuit on any modulo-8 link too, because text goes
there in plain I frames.  A link segments once the two stations have
agreed to it with XID, or if the neighbor has the `segment_unnegotiated`
option (see "Neighbors").  A larger write ends the stream with
`INVALID_ARGUMENT`, and the circuit is then disconnected as it is
whenever its stream ends.  The far end of an AX.25 link can send an XID
or set the link up again while a circuit lasts, and the largest packet
can then rise or fall.  `CircuitStat` gives it as it is at the time.

A packet arrives whole only if the far end reassembles fragments.  A far
end that ignores the continuation marking receives the pieces as
separate packets.

A stream circuit carries octets, in the order they were written, and its
data messages mark no boundaries in either direction.  The provider may
send two writes in one frame or divide one among several, and what the
client reads in one message need not be what the far end sent as one
packet.  A write may be of any length, and an empty one is ignored.  No
frame of a stream has the more-follows flag or the M bit, and none is a
segment unless the link compresses its text, so a far end that does not
reassemble loses nothing.

The provider cuts a frame from a stream only when the link can send one.
While it holds enough for a full frame, it sends full frames.  It sends a
shorter remainder once the client has written nothing for a short time,
which depends on how closely its recent writes followed one another, or
once the remainder has waited as long as the provider allows.  A client
that knows it has nothing more to write for now can say so with a `Flush`,
described under "Control".

The length of a full frame is the circuit's **effective packet size**.
The provider lowers it when the link loses many frames, since a shorter
frame is more likely to arrive, and raises it again as the losses stop.
It is never more than the circuit's paclen, and `CircuitStat` gives it as
it is at the time.

A stream is under one PID, so `stream` and `every_pid` cannot be given
together.  `Qualified` data on a ROSE stream is still in packets, which
keep their place among the octets and have the limits of a packet circuit.
A client that wants lines of text builds them from the packets or the
octets itself.  (PK3)

### Every PID

An AX.25 circuit ordinarily carries the packets of one PID.  A frame
that arrives on its link under another PID goes to the provider's own
protocol if the PID is one of its own, and otherwise to the circuit
under that PID, or as a ring to the endpoint that lists it.  A frame
that none of these takes is acknowledged and dropped.  A client that
passes a link's traffic on without regard to what it is needs those
frames too, and asks for a circuit that **carries every PID** by giving
the `every_pid` option in `Connect` or `Answer`.  The option cannot be
given together with `pid`.  From an endpoint that lists PIDs it is
malformed, because each of that endpoint's circuits is under one of the
PIDs it lists.  Like a circuit's PID, the choice lasts as long as the
circuit: on a live circuit the option can be read, and an attempt to set
it is refused with `NOT_LIVE`.

On such a circuit each packet the client reads says which PID it arrived
under, and each packet the client writes may name the PID to send it
under.  A packet that names none is text.  Packets of every PID arrive
in one sequence, in the order in which the link delivered them.

The PIDs a circuit carries are those for which its endpoint holds the
address ("Addresses in Use").  The circuit of a station's endpoint
carries every PID that no other endpoint lists at that address, except
those that the provider uses for its own protocols.  A frame under a
PID that another endpoint lists goes to that endpoint's circuit, or
rings it, as it does on any link.  The circuit of a digipeater endpoint
is different, because its link runs between two other stations.  Neither
the provider's network protocols nor any other client's endpoint has a
claim on what those two stations send each other, so the circuit carries
every PID but 0x08, under which the provider still segments on that
link.

A packet written under a PID the circuit does not carry ends the stream.
The status is `INVALID_ARGUMENT` if the PID is one the provider uses,
and `IN_USE` if another client holds the address for it.  The circuit is
then disconnected, as it is whenever its stream ends.

In every other respect the circuit takes the place of its link's text
circuit.  It holds the link as a text circuit does, a link has one or
the other and never both, and when the client stops reading, flow
control holds the far end off, so that nothing is dropped for want of
room.  Its largest packet is that of a text circuit on the same link,
and applies to a packet under any PID.  A packet under a PID other than
text is a unit of that PID's protocol.  The provider sends it in one
frame or segments it, and never cuts it into plain frames as it may cut
text.  (PK4)

### Data and Flow Control

Flow control on a circuit belongs to the reader, in both directions.
When a client stops reading, the circuit carries on.  The provider keeps
receiving until the protocol's window is full, and then holds the far
end off, with AX.25 RNR, the NET/ROM choke flag or X.25 RNR, until the
client reads again.

The provider never drops data to make room, with one exception.  An
AX.25 circuit under a PID that an endpoint lists shares its link's
window with the link's other circuits, so holding the far end off would
stop those too.  When the client of such a circuit has no room for a
packet, the packet is acknowledged and dropped, and the stream says how
many were dropped before the next packet it delivers.  (ST3, ST4)

When the client writes, a data message counts as accepted when the
provider reads it from the stream.  Once the protocol's send window and
the provider's own queue are full, the provider stops reading, and the
client's writes wait on HTTP/2's flow control.  (ST5)

Each end of the stream sets the HTTP/2 window into which it receives.
Neither end queues data beyond that window on the other's behalf, except
for a small number of messages that the provider publishes in `Info`.  A
client should keep its window small, on the order of kilobytes: at 1200
bit/s, one mebibyte is nearly two hours of data, queued where no reader
can see it.  (ST7)

### Control

A client controls its circuit in band, by writing `Control` messages on
the `Attach` stream among its data, so that each request takes effect at
its place in the stream.  A `Control` may set one option, read one
option, ask for a reset, or begin an orderly disconnect.  The provider
answers every `Control` with exactly one `ControlResponse`, in the order
the requests were written.

The response to setting an option is either the option's value as now in
effect, which may differ from what was asked for, or a refusal.  An
option is refused if the value is out of range (`OUT_OF_RANGE`), or if
the option cannot be changed on a live circuit (`NOT_LIVE`).  The
response to reading an option is its value, or `NOT_LIVE` if the circuit
has no such option; a loopback circuit, for example, has no window.  A
refusal is just a response, and the stream and the circuit carry on.
(CO1, CO2)

For example, a client that writes a burst of data, then a `Control`
shortening paclen, then more data, gets the old paclen for the first
burst and the new one for the rest.

Options are each protocol's link parameters: window, timers, retries,
paclen, an idle timeout, and so on.  Each protocol's `Option` message
has one typed arm per option.  `Connect` and `Answer` take a list of
options to apply as the circuit is set up, and `Control` changes one
at a time once it is running.  `Info` says which options can change on
a live circuit.

Paclen limits the length of the frames in which the client's own data is
sent.  The provider has a paclen of its own, and a client can shorten it
for a circuit but not lengthen it: a longer one is accepted, and the
provider's is what takes effect.

A client may ask for a **reset** of its circuit, for example because it
joins two circuits and the other one was reset.  A reset leaves the
circuit up and starts its data afresh in both directions: what either
side sent and the other had not acknowledged may be lost.  The provider
answers `Resetting` when it takes the request, without waiting for the
far end.  What the client writes after the request is sent after the
reset.  The far end learns of the reset as its protocol tells it.  The
client that asked is not sent a `Reset` event for it.

The provider answers `ResetRefused` if it cannot reset the circuit.  The
reason is `NO_RESET` if the circuit has no reset that leaves it up, and
`NOT_READY` if the circuit is not up or is being ended.  A request while
the circuit is already being reset is part of that reset and is answered
`Resetting`.  The circuit carries on after a refusal.

A `Flush` is a message of its own and not a `Control`, and has no
response.  It asks the provider to send everything the client has written
so far on a stream as soon as the link can send it, without waiting for
more.  It has its place among the data, so what is written after it waits
as usual.  It marks no boundary that the far end could see.  A `Flush` on
a packet circuit is malformed, and ends the stream with
`INVALID_ARGUMENT`.

### Ending a Circuit

There are two ways to end a circuit.  An orderly **disconnect** is a
`Control` message, and has its place in the stream among the client's
data.  The provider first sends everything the client wrote before it,
including what it still holds of a stream, waits for the far end to
acknowledge it, and only then disconnects.  The wait has a limit.  If
the far end acknowledges nothing new for as long as the protocol's
retries last, the provider gives the circuit up, even if the far end
still answers that it is busy.  `Closed` then gives the cause the
protocol has for a far end that stopped answering, and some of what the
client wrote may not have arrived.  Where other circuits use the same
link, only the circuit that is ending is given up, and the link stays up
for the others.  Meanwhile the client goes on receiving whatever the far
end still sends, until the protocol's disconnect completes and `Closed`
arrives.  None of the protocols has a half-close, so a disconnect is not
a one-way shutdown; it ends the circuit once the data has drained.

A disconnect is the last thing a client may write on the stream, except
that it may ask for the disconnect again.  If it writes data or a
`Flush` after it, or a request to set or read an option, to send an
interrupt or to reset the circuit, the stream ends with
`INVALID_ARGUMENT`, while the disconnect carries on.  A client that
finishes its side of the stream without asking for a disconnect is
treated as having asked for one, and may go on reading until `Closed`.
(LC2)

An **abort** discards whatever is queued and disconnects at once.  It is
a separate RPC, `Abort`, which names the circuit, and not a message on
the stream.  The provider reads what a client writes on the stream in
order, so a message there would wait behind packets that the provider
has no room to accept, and a client most needs to abort when the far end
has stopped reading.

An abort may be asked for at any time after the circuit connects,
whether or not it has been attached, and it cuts short a disconnect
already in progress.  The circuit's stream then ends with `Closed` and
the reason `ABORTED`; a circuit that was never attached is simply gone.
On a ROSE circuit, a disconnect or an abort may give the cause and
diagnostic that its CLEAR REQUEST carries.  (LC3)

`Closed` is always the last event on the stream.  Any data that the far
end sent before disconnecting, and that the provider acknowledged, comes
before it, and so does every reset and every loss.  (LC8, LC9)

A client that has stopped reading therefore does not reach `Closed`,
however long ago the circuit ended, because the data before it is never
dropped to make way.  Such a client learns of the end from
`CircuitStat`, which says that the circuit has ended and why from the
moment it does, and is refused with `ENDED` once the provider has
written the last of the stream.  The stream is unchanged by this: the
data is still there for a client that reads again, and `Closed` still
follows it.

`Reject`, `Abort` and `Close` succeed on any descriptor the client was
given, whatever has become of the object, and report what the provider
found.  They succeed even if the object has already ended, or belonged
to an earlier instance and so has nothing left to end.  Ending something
twice is not an error.  (LC6)

## Unconnected Packets

Some traffic belongs to no circuit: beacons, APRS, ID frames, ARNGLL
datagrams.  A client sends such a packet with `SendPkt`, one packet per
call, from an endpoint it holds or from an address no other client
holds.  An AX.25 packet can be sent from an address under a given PID
only by the client that holds the address for that PID.  A raw frame
with no PID can be sent by any client that holds the address at all.

The packet names the port, the destination, the digipeater path, and for
AX.25 the PID, and may name a link mode.  The reply comes once the frame
has been handed to the port.  For an ARNGLL frame sent with a request
for acknowledgment, it comes once the acknowledgment arrives or the
provider gives up.  An acknowledgment that never came is reported as
such, not as an error.  (BN4)

An ARNGLL frame is always framed as HDLC.  A link mode that an ARNGLL
packet names therefore chooses the modulation, and one with any other
framing is malformed.  A packet that names no mode goes out in the
modulation of the port's default mode.

An ARNGLL packet may name its protocol, and is then sent from the client
that holds the address for that protocol.  On a network of many
protocols the provider writes the protocol number before the payload,
and the number counts toward the frame's size.  On a network of one
protocol it writes no number, and refuses a packet under any other
protocol with `PROTOCOL_NOT_OFFERED`.  A packet that names no protocol
goes out as the client gave it.

A NET/ROM datagram is sent the same way, from an endpoint that lists its
family.  It names the node it goes to and its family, and carries at
most 236 octets.  It names no port and no path, because the provider
routes it as it routes a frame of its own.  The reply comes once the
frame has been handed to the link toward the first hop; if there is no
route to the node, the request is refused.  A datagram received for this
node is delivered to the endpoint that lists its family, with the node
it came from.  (BN4)

An unconnected packet is always sent as exactly one frame, and never
fragmented, whatever the provider might do with circuit traffic.  A
packet too long to go as one frame is refused as too long, and the
refusal says how long a packet may be.  An AX.25 packet is held to the
largest frame of the mode it goes in, and an ARNGLL packet to the port's
largest ARNGLL packet.  This matters to receivers that read such frames
directly: a TNC that learns its neighbors from ID frames cannot
reassemble one sent in pieces.  AX.25 and ARNGLL unconnected packets are
link-local.  Each goes out the port it is sent on, along the path the
client gives, and is never routed, and none is delivered back to an
endpoint at this station.  (BN5)

A received packet is delivered to one endpoint on the port it arrived
on, once every digipeater in its path has repeated it.

For an AX.25 packet, the endpoints that list its PID come first, and it
goes to the one among them that names its destination most specifically.
Only if none of them names its destination does it go to the endpoint
that names it most specifically among those that list no PID.  An
endpoint that lists the PID but is not listened on still receives the
packet, which is dropped.

An ARNGLL packet's protocol is the number before its payload on a
network of many protocols, and the network's own on a network of one.  A
packet addressed to a station goes to the endpoint at that address that
lists its protocol or, failing that, to the one that lists none.  A
packet addressed to all stations is delivered to every ARNGLL endpoint
on its port that lists its protocol or lists none.  A packet addressed
to a group is delivered to every such endpoint whose list of groups,
from `Bind` or the last `SetGroups`, has the group in it.  An endpoint that lists the protocol receives the payload
without the number, and is told the protocol.  An endpoint that lists
none receives the payload as it was on the air.  When a client sends to
all stations or to a group, no acknowledgment is requested unless the
client says so.

A client may also send a **raw** AX.25 frame from an endpoint, with any
control field, any PID and any digipeater flags.  The endpoint's name
must be the frame's source, or a digipeater in its path that is marked
as having repeated it; the latter lets a client act as a digipeater
itself.  An I or UI frame must give its PID, and no other frame has one.
The provider sends a raw frame as given, without any link state, so a
raw frame can confuse a far end's link.  Avoiding that is the client's
responsibility, as with a raw socket.  (BN3)

## Testing a Station

AX.25 has a command that asks a station only to answer.  A station that
receives TEST returns its information field in a TEST response, whether
or not it has a link with the sender, and no link is changed by the
exchange.  `ax25.Ax25.Test` sends one such command and waits for the
answer.

The request names the port, the source, the destination, the digipeater
path, the information field and perhaps a link mode, as the request to
send a packet does.  The source must be an address that the client could
send a raw frame from, and an information field too long for one frame is
refused as too long.  The command goes out with its poll bit set.  The
answer is a TEST response with its final bit set, from the destination to
the source on the same port, once every digipeater in its path has
repeated it.

The reply carries the information field of the answer, how the answer was
received if the port can tell, and the time from the handing of the
command to the port until the answer's arrival.  The provider does not
compare the field with the one sent.  A station that has no room for the
field returns none, and the answer shows all the same that the station is
there.

Nothing in an answer says which command it answers, so only one test may
wait for a station from a given source on a given port.  A second is
refused with `IN_USE` until the first is over.  The provider sets no
limit to the wait and does not send the command again: a station that
does not answer leaves the request open until its deadline, or until the
client cancels it.  Either one ends the wait, and an answer that comes
later is dropped.  The end of the client's registration ends it too, and
the request then fails with `NOT_REGISTERED`.

## Asking What a Station Can Do

A station that speaks AX.25 2.2 says in an XID frame which of the
protocol's functions it has and how large a window and information field
it takes.  Two stations exchange XID frames when one calls the other.
`ax25.Ax25.Query` exchanges them without a call: it sends one XID command
and returns what the station answered.

The request names the port, the source, the destination, the digipeater
path and perhaps a link mode, and is checked as a test is.  The client
does not choose the parameters of the command.  They are the ones that
the provider would offer that station if it placed a call there.

The reply carries one of three answers, with how the answer was received
and the time it took, as for a test.

- `named` is an XID response with the final bit set.  It has each
  parameter that the station named, and a parameter that the station left
  out is absent.  The defaults that AX.25 gives an absent parameter are
  not filled in, so a client can tell them from what the station said.
- `refused` is a DM with the final bit set, or an FRMR, and says which.  A
  station that speaks AX.25 2.0 answers an XID in one of these ways.  A DM
  shows less than an FRMR does, because a station with no link may answer
  any command so.
- `unreadable` is an XID response whose information field cannot be
  parsed, and carries the field.

Some stations read the octets of an XID's bit fields in the other order
and answer the order of the standard with FRMR.  After an FRMR the
provider therefore asks once more in that order, as it does in a call,
and returns the answer to the second command.

A query makes no link and changes none.  It is refused with `NOT_LIVE` if
the provider has a link with the station from that source on that port, if
a call between them is being placed, or if one is ringing.  A call that
begins while a query waits takes precedence: the query fails with
`NOT_LIVE`, and the station's next XID belongs to the call.  A query and a
test of the same station from the same source and port exclude each other
with `IN_USE`, as two tests do, and a query is waited for and given up as
a test is.

## Monitoring

The monitor lets a client watch traffic it does not own.  `Monitor`
streams the frames the provider sends and receives on its ports, and the
stations it hears.  It is shared and read-only: any number of clients
may watch, nobody owns what they see, and nothing can be sent through
it.  A frame delivered to an endpoint is also seen on the monitor.  A
watcher that falls behind loses events, and is told how many, so a
client that must see every frame for a name should bind the name
instead.

A client asks for frames, stations heard, or both, on some ports or on
all of them; a request for neither is malformed.  It may filter frames
by direction, source, destination, AX.25 PID, AX.25 frame kind, or link
layer.  Each field of a filter is a list of alternatives, and a frame
must match every field given.  An address in a filter matches only the
SSID it names, or any SSID if it leaves the SSID open.  AX.25 and ARNGLL
frames have a filter each, and a request that gives only one of the two
leaves out the other protocol's frames.

Each frame arrives decoded as a link-layer frame, with its port, time
and direction, and either the details of how it was received or the mode
it was sent in.  Beside the decoded form are the frame's octets as they
were on the air, from its first address to the end of its information,
without the frame check sequence.  The decoded form does not keep
everything that the octets say, such as the reserved bits of an address,
so a client that saves frames, or that decodes them itself, uses the
octets.  A frame that cannot be decoded, or that these messages cannot
describe, arrives marked as undecodable, with its octets alone, and only
if the request gives neither filter.  Decoding stops at the frame;
reading the information field is the client's business.  APRS is a good
example: an APRS client watches UI frames with PID 0xF0 on its ports,
which catches every APRS frame whatever its destination, including those
addressed to names other clients have bound.

A station is heard when a frame it sent is received, and so is each
digipeater or relay that has repeated the frame.  Filters on frames do
not apply to stations heard.

Every received frame a client sees, on the monitor or as a packet
arriving at an endpoint, says how it was received.  Over the air, that
is the modulation, framing, signal level, noise floor and
signal-to-noise ratio, and, for a framing with forward error correction,
how many symbols were corrected.  Data on a circuit carries no such
details, because a packet may be put together from several frames
received in different conditions, and because on NET/ROM and ROSE the
frames come from the first neighbor and not from the far end.  Aggregate
figures are available from `NeighborStat` instead.

## Addresses in Use

Names are held by the objects that use them, and released when those
objects end.  Each protocol's names are its own, so a NET/ROM endpoint
and an AX.25 endpoint of the same address may belong to different
clients.

An AX.25 endpoint holds its address on each port it is bound on.  If its
SSID is open, it holds every SSID of the callsign that no other endpoint
names.  It holds them for each PID it lists or, if it lists none, for
every PID that no other endpoint there lists.  An endpoint bound as a
digipeater holds its address as a digipeater on each port it is bound
on, and that is not the name of a station.  One bound only to place
calls holds nothing and conflicts with nothing.

A NET/ROM endpoint holds its address, or likewise every such SSID, and
its aliases, across all ports.  One that lists families holds its
address for each family it lists, and so does not conflict with an
endpoint that receives calls there.  One that names no address holds
nothing and conflicts with nothing.  A ROSE endpoint holds its X.121
address and AX.25 address, or the X.121 address alone, for each
identifier it lists, and one bound only to place calls holds nothing.
An ARNGLL endpoint holds its address on its port,
for each protocol number it lists.  It does not hold the groups it
names, which any number of endpoints may share.

The user a NET/ROM call is placed for is not an address in use.  Several
clients may place calls for one user at once, and if a node elsewhere has
the user's callsign, the provider goes on learning and using routes to
that node.

An AX.25 circuit holds its link, meaning its port and the addresses at
each end, and so does an AX.25 call that is still being dialed or still
ringing.  This is because AX.25 allows only one link between two
addresses on a port.  A second attempt to set up the same link fails
with the reason `ALREADY_LINKED`.

A circuit under a PID that an endpoint lists holds its link only for
that PID, and joins a link that is already there.  It fails with
`ALREADY_LINKED` only if the link already has a circuit under the same
PID, or if the station called has a call of its own to this one still
ringing.  A text call, or a call for a circuit that carries every PID,
likewise joins a link that only such circuits use, and sends nothing;
the far end learns of it from its first packet.

NET/ROM and ROSE circuits hold nothing.  The station's own identity,
described below, belongs to no client and conflicts with nothing.  (HO1
to HO3)

## Object Lifetimes

The provider ends an object without being asked only for the reasons
given here, and reports each.

A circuit ends when the protocol ends it: the far end disconnects or
clears, retries run out, or the link fails in a way it cannot recover
from.

The provider ends a circuit itself in four cases.  When the port beneath
the circuit fails, the end is necessarily abrupt.  When the circuit has
been idle for longer than its idle option allows, the provider
disconnects it in an orderly way.  It does the same when the circuit's
`Attach` stream or its client has ended, so that what the client wrote
is still delivered.  Finally, circuits end when the provider is
stopping, or when it stops their protocol because the station's identity
has changed.

NET/ROM and ROSE circuits run over a link to a neighbor.  They may share
the link with one another and with AX.25 circuits, of which there can be
one for text or for every PID, and one for each PID that an endpoint
lists.  Ending one of
these circuits does not disconnect a link that others still use, but a
disconnect from the far end ends every circuit on the link.  When the
link itself ends, a NET/ROM circuit carries on over another route if
there is one.  A circuit that has no other route ends with the reason
`PORT_DOWN`.

A dialed call fails when the protocol gives up, and is abandoned when
its `Connect` stream or its client ends.  A ringing call is rejected
when its answer time runs out or its endpoint is released, and it ends
when the caller gives up.  A call that has been handed to another
program no longer depends on the endpoint it arrived at.  It is rejected
when its answer time runs out or when its new client ends.  An endpoint
is released when its `Listen` stream ends, when it is closed, when a
later identity takes its address away, or when its client ends.  A
client ends when its `Register` stream does, or when the provider stops.
A client that the provider made to hold a call handed over also ends if
its connection closes before `Register` is called on it.  A descriptor
socket ends with its client.  The provider acts on the end of a stream
or of a client at once, and allows no time for the client to come back.

Nothing is ever simply left behind.  Every link and every call belongs,
at any moment, either to a client's object or to the provider while it
shuts it down.  If a link comes up for an object that has already ended,
as when a far end answers an AX.25 call that the client abandoned, the
provider disconnects it at once.  A link that the provider accepted from
an endpoint's peer belongs to the provider until a circuit uses it.  The
provider disconnects such a link after five minutes in which nothing has
crossed it under a PID that a client may list.  (OW1)

## The Station

### Bringing the Provider Up

A station that begins to hear frames before it has been configured, or
before its services are listening, turns away calls that it would have
answered a moment later.  A provider therefore comes up in steps, and
the program that administers the station decides when it takes each one.

When the provider starts, it offers `Control` and `Station` to that
program and nothing to clients.  It has no identity, sends no frame, and
discards every frame that arrives, without keeping it for later.
`Ports` already describes the ports.

`ServeClients` tells the provider to offer its services to clients, who
can then register, bind and listen.  If the provider has been given no
place to serve them, the request is refused with `NOT_CONFIGURED`.  If
it has one and cannot use it, the request fails with the status
`FAILED_PRECONDITION` and a message that gives the system's reason, and
may be made again.

`StartPorts` tells the provider to begin sending and receiving on its
ports.  It does not wait for the hardware: a port whose modem cannot be
reached starts when the modem appears.  The links the provider keeps up
to its neighbors, and its broadcasts, begin at this point and not
before.

The usual order is to set the identity, neighbors and routes, to send
`ServeClients`, to wait until the station's services are listening, and
then to send `StartPorts`, so that the first frame arrives at a station
that is ready for it.  The provider does not insist on this order.  A
station that only relays may start its ports and never serve a client,
and one whose ports are started before it has an identity answers
nothing and relays nothing until it is given one.

Each reply says whether the step had already been taken, and taking it
again has no effect.  Neither step belongs to the connection that asked
for it, and neither can be undone except by stopping the provider.  A
provider that restarts is back at the beginning, with no identity,
neighbors or routes.

### Taking the Provider Down

A provider that is about to be stopped is first told to end what it has,
so that each far end learns that its connection is over instead of
finding out when its retries run out.

`Quiesce` tells the provider to take no more circuits and links and to
disconnect those it has.  A call that arrives afterward is refused, and
so is one that is ringing, whose endpoint hears that it was abandoned.
A call placed afterward fails with the reason `STOPPING`.  Each circuit
is disconnected in the ordinary way: what its client has written is sent
and acknowledged, the far end is told, and the client hears that the
circuit closed with the reason `STOPPING`.  The links go down after the
circuits they carry.

The reply comes when no link is left, or when the provider has spent the
time it allows for this, which `Info` gives.  It says how many links
were still up.  The request may be made again, and waits for whatever is
left of the same time.  Only stopping the provider undoes it: a provider
that restarts takes calls again once it has been brought up.

### Identity

The provider has no address of its own.  Every name it answers to, sends
from or relays for is given to it.  An AX.25 name may come from a
client's `Bind`, because a station may use on a channel any callsign it
is entitled to, and an ARNGLL address comes from there too.  The
station's NET/ROM and ROSE addresses come from its identity and from
nowhere else.  The rest comes from the identity and from the neighbors
and routes the station configures.

The station's identity is set with `Configure`.  It names the NET/ROM
node, by address and alias, with any further NET/ROM addresses that are
the station's own; the ROSE node, by its link-layer address and the
X.121 addresses it answers for, together with the call options for the
far ends it exchanges calls with; the FlexNet node, by its range of
addresses and its neighbors; the station's ARNGLL address; and, for each
port, its address and the addresses it repeats frames for as a
digipeater.  Each part is optional, with one exception given below, and
a protocol whose part is missing does not run.  Until the identity names
a NET/ROM node, for example, the provider sends no NODES broadcasts and
refuses NET/ROM endpoints and calls with `NOT_CONFIGURED`.  An identity
that names a node of a protocol the provider does not offer is refused
with `PROTOCOL_NOT_OFFERED`.

The FlexNet node's range begins at the node's own address, which is the
one its links to its neighbors are from, and may be that address alone.
Each of its neighbors is given by address and port, once, and need not be
configured with `NeighborAdd`.  The provider places the link to a neighbor
itself, unless the neighbor is marked `passive`; then it only answers the
neighbor's call.  A neighbor may also be marked `relaxed`.  The provider
then does not fail the link when the neighbor breaks the rules about turns,
and reads messages from it that it would otherwise refuse.  Without the mark
it holds the neighbor to the rules of FlexNet.  The provider may also find
FlexNet neighbors that the identity does not name, and it holds those to the
rules.

An identity is malformed if it gives a port twice, or if its ROSE node
has no X.121 address.  It is malformed if its FlexNet node's highest SSID
is below its lowest, or if the node lists a neighbor twice or lists one
that is in its own range.  The FlexNet node may have the address of the
NET/ROM node or of the ROSE node, and a link to that address then carries
each of those networks.  A provider that keeps a spanning tree among its
ports needs the station's ARNGLL address for it, and to such a provider an
identity without that address is malformed.

`Configure` replaces the whole identity at once, and sending the same
identity twice changes nothing.  Its reply carries a generation number.
A request may say which generation it expects to replace, so that two
programs configuring the same station cannot overwrite each other
without noticing (`CONFIGURATION_CHANGED`).  `Configuration` reads the
identity in force.

Changing the NET/ROM or ROSE part restarts that protocol, which ends its
circuits, and its dialed and ringing calls, with the reason `STOPPING`.
There are two exceptions, one in each part.

The first is an addition to the NET/ROM node's list of further
addresses.  No circuit depends on an address the station did not have, so
a `Configure` that adds addresses to the list, and changes nothing else
in the NET/ROM node, ends no circuit.  Taking an address off the list
does end them, like any other change to the node, since a circuit may be
using that address.

The second is the ROSE node's table of far-end options.  A circuit reads
its options from the table when it is set up and does not consult it
again, so a `Configure` that changes nothing else in the ROSE node
replaces the table and ends no circuit.  The new options apply to later
calls.

Changing the FlexNet part restarts FlexNet.  No client has a circuit of
FlexNet's to lose, but the provider forgets the destinations it had
learned and ends the calls that other stations have placed through the
node.

The identity, like the station's neighbors and routes, belongs to no
client and outlives them all, lasting until it is replaced or the
provider restarts.  (SI1, SI2)

What does not name an address, such as the ports themselves, their
modems, timers, broadcast intervals and limits, is the provider's own
configuration and outside this interface.  A kernel is similar: its
interfaces' addresses and routes come from `ifconfig` and `route`, but
its device drivers are configured elsewhere.

The NET/ROM addresses that are the station's own are the node's address
and the further addresses listed in `netrom.Node`.  A frame sent to one
has reached its destination, so the provider never forwards it.  For the
same reason a neighbor cannot offer a way there: the provider ignores
what a NODES broadcast or a RIF says of the address, and when an address
is added to the list it forgets any route to it that it had learned.
Once the address is taken off the list, the provider learns routes to it
again.  A frame sent to any other address is not for this station.  None
of this depends on whether a client has bound an endpoint there.

A further address in the list belongs to no client and conflicts with
nothing, so any client may bind an endpoint at it.  A call to one of the
station's NET/ROM or ROSE addresses that no endpoint holds is refused.
Listing an address does not announce it.  Neighbors are told of it only
through the aliases an endpoint advertises, while its client listens.
The list may include the node's own address, or give an address twice,
and neither has any effect.

The ROSE node's far-end options are for a ROSE implementation that is
several nodes beyond any neighbor.  Each entry of the table is an
address prefix, the number of its digits that must match, from none to
all ten, and a set of call options, which are the ROSE `Workaround` values that
a neighbor may also carry.  The table gives an address
only the options of the longest prefix that matches it.  An entry of
which no digit must match gives its options to every address that no
other entry matches.

A circuit has the call options of the neighbor it goes through, together
with those that the table gives for the far end's address.  That is the
called address if the client placed the call, and the calling address if
the client answered it.  Routes neither carry these options nor affect
them.  A circuit keeps the options it was set up with, so a change to a
neighbor's call options or to the table applies only to later calls.

### Calls the Provider Handles Itself

Some traffic is the provider's own business and not any client's.  When
a neighboring node sets up an AX.25 link to the address of the station's
NET/ROM, ROSE or FlexNet node to carry layer 3 traffic, the provider
accepts it itself, and no client is asked.  A provider also repeats, as a
digipeater, frames whose next hop is one of the station's digipeat
addresses.

If plain text later arrives on a layer 3 link, it rings the AX.25
endpoint for that address like any other call, with a flag saying that
it rides a layer 3 link.  Answering it sends nothing on the air, because
the link is already up.  For the same reason, an option that can be
settled only when a link is set up cannot be given with that `Answer`.
The `Answer` is refused with `INVALID_ARGUMENT` and the reason
`NOT_LIVE`, and the call goes on ringing.

A connection request or a UI frame whose next digipeater is in the range
of the station's FlexNet node is FlexNet's, unless a ROSE address follows
that digipeater.  The provider sends it on toward its destination itself.
For a connection it makes a link of its own to the next station, and joins
the caller's link to that one.  No client takes part.

A digipeater endpoint on which a client listens takes precedence over
the provider.  A connection request whose next digipeater is the
endpoint's address rings on the endpoint, where the provider would
otherwise have repeated the frame or, as a ROSE switch or a FlexNet
node, answered it itself.  Other frames through that address, if they
belong to none of the endpoint's calls or circuits, are handled as
though the endpoint were not there.  (DG4)

An endpoint that lists PIDs may name the stations it expects links from,
its peers.  When a peer requests a link to the endpoint's address, the
provider accepts it itself, and no client is asked.  Plain text that
later arrives on the link rings the AX.25 endpoint for the address, as
text on a layer 3 link does.  If an address is held only by endpoints
that list PIDs, the only calls accepted for it are those of its peers.

An AX.25 link also carries the circuits of endpoints that list PIDs.
When the first I frame under a listed PID arrives on a link that has no
circuit for that PID, it rings the endpoint that lists it, as a call
that rides the link, and the ring says which PID.  Answering the call
sends nothing, and the frame that rang is the first the circuit
delivers.  The `Answer` may give that PID as its option; any other is
refused with `NOT_LIVE`.  What the client writes on such a circuit is
sent under the circuit's PID.

### Neighbors

A **neighbor** is a station reached on a particular port, directly or
through digipeaters.  The station configures the neighbors it knows with
`NeighborAdd`, which gives the port and address, the digipeater path if
any, and the modulation and framing to use with the neighbor.  If
NET/ROM runs to the neighbor, it also gives a fixed route quality, and
says whether to measure the route with INP3.  If the route is measured,
the station may set how long the link has to accept negative routing
news before the provider makes the link again, or say that there is no
limit.  Unless it does, the limit is 10 seconds.  If ROSE runs to the
neighbor, it may give `max_calls`, from 1 to 4095, which is the highest
channel a call with the neighbor may be on, whichever end places it.
Without it a call may be on any channel up to 4095.  A change to the
limit applies only to later calls.  It may also set two options for
errata in the neighbor's own X.25 packet layer.  With `no_diagnostics` the
provider sends that neighbor no DIAGNOSTIC packet.  With
`dce_when_restarts_cross` the provider takes the part of the DTE when its
RESTART REQUEST and the neighbor's cross, whatever the two addresses.  A
third, `calls_survive_link_reset`, is for no erratum.  With it the ROSE
calls through the neighbor stay up when the AX.25 link to it starts over,
and the packets that the neighbor had not acknowledged are sent again.

A neighbor may also carry options, each of which is a departure from a
standard that errata in another implementation make necessary.  A
neighbor carries no option that the station has not named.  Besides the
three just described there are two kinds, and a neighbor carries a set of
each.  Its link options, the AX.25 `Workaround` values,
describe the neighbor's own AX.25, and the provider applies them only to
its links with that neighbor.  A change to them takes effect at once, on
a link that is already up too.  Its call options, the ROSE `Workaround`
values, describe the ROSE implementation at the far end
of a call, and the provider applies them to the calls that go through
that neighbor.

With the link option `long_info_fields`, the provider accepts I fields
of up to 260 octets on the neighbor's links, whatever their N1.  A
provider's own configuration may set this option for a whole port, and it
then applies to every station there.  With the other link option, `segment_unnegotiated`, the provider segments
a layer 3 packet that is longer than the link's N1, and reassembles the
segments it receives, although no XID exchange agreed to either.

There are five call options.  With `long_data_packets` the provider
accepts a DATA packet of any length, on calls of its own clients and on
calls it switches.  With `message_per_packet` it sends each message of a
call as one DATA packet with the M bit clear, if the link carries a
packet that long.  With `nointerrupts` it originates no INTERRUPT packet
on a call, and refuses a client's request to send one.  With
`resend_after_reset` it retransmits, after a call is reset, the DATA
packets that were unacknowledged, unless the far end reset the call
because it refused the packet itself.  With `confirms_collisions` it
discards one CLEAR CONFIRMATION after a clear collision, and one RESET
CONFIRMATION after a reset collision if that is the next packet to
arrive.

The provider keeps up the link to every neighbor that a ROSE route
names, because X.25 expects this of the link under its packet layer, and
to every neighbor added with NET/ROM settings, because the neighbor may
keep up its end and would call again each time the link ended.  It
brings the link up without waiting for a call, never ends it for being
quiet, and brings it up again after it is lost.  Under ROSE it also
restarts the link each time it comes up or starts over, and the calls
through the neighbor end when the link starts over, unless
`calls_survive_link_reset` keeps them.  Once no route names the
neighbor and it has no NET/ROM settings, the link is ended when nothing
uses it, like any other.  FlexNet's neighbors come from the identity, and
the provider places the links to them again in the same way, except to a
neighbor that is `passive`.

The same station can be a neighbor on two ports, with different settings
on each.  Adding a neighbor that is already configured replaces its
settings.  `NeighborRemove` removes a neighbor, but is refused with
`NEIGHBOR_IN_USE` while a ROSE route or the station's FlexNet node still
names it.  `NeighborStat` reads the neighbor table, which includes both
the configured neighbors and those the provider has learned of.  It gives
what the provider has observed of each: the mode it was heard in, the
traffic it has carried, and recent link conditions.  (NB1 to NB3)

It also gives, as `opening`, how links to the neighbor open, if the
provider has found that out and still remembers it.  `V22` says that the
neighbor answered an XID before the connection.  `V22_MINUS` says that
it took a SABME and answered an XID on the link, `V20_PLUS` that it took
a SABME and answered no XID, and `V20` that it had to be sent a SABM.
The provider opens the next link it places to the neighbor in the way
that worked, instead of trying each again, unless the call or the
provider's own configuration says which version to use.  It remembers
this for a limited time, and then finds it out afresh.

For a neighbor that a ROSE route names, or that has a link carrying
ROSE, `NeighborStat` also gives the state of the X.25 packet layer
between the two.  It says whether the restart that must precede any call
has completed since the link came up, and whether the provider is the
DTE or the DCE, which decides the end of the range from which each side
takes the channels of its calls.  While a restart the provider sent is
unanswered, it gives the time left until the restart is sent again.
While the neighbor is out of order, so that calls are routed past it, it
gives the time left until the neighbor is tried again.  It also counts
the calls that hold a channel to the neighbor: those to and from the
station, those switched through it, each counted once for each of its
two channels, and those still being cleared.

When a call or an unconnected packet names no link mode, frames whose
next hop is a configured neighbor, or an address in the range of one
that is a FlexNet neighbor, use that neighbor's mode, and other frames
use the port's default.  Of the port's default mode an ARNGLL frame uses
only the modulation, as described under "Unconnected Packets".  A
request may always name a mode explicitly, provided the port offers it.
`Ports` lists the modes each port offers, and a request for any other is
refused with `MODE_NOT_OFFERED`.  (LM1, LM3)

### Routes

ROSE routes are set with `RouteAdd`, which gives a destination address
prefix, the number of its digits that must match, and the neighbor to
send matching calls to.  The neighbor must already be configured on the
route's port (`NEIGHBOR_NOT_FOUND`).  Routes for the same prefix are
tried in the order they were added.  Routes added before the identity
names a ROSE node take effect when ROSE starts.

A route is identified by the digits of its prefix that must match, their
number, its neighbor and its port, so two routes whose prefixes differ
only in later digits are one route.  Adding a route that is already
there changes nothing and leaves it where it was in the order.

`RouteAdd` may instead name a ROSE node, by its X.121 address and its
AX.25 address.  ROSE has no broadcast by which a node announces its
address, so the station can list only the nodes it has been told of.  The
list is for clients to read, and changes no routing.  Naming a node whose
AX.25 address is already in the list replaces that entry, and several
AX.25 addresses may have the same X.121 address.

`RouteAdd` sets no NET/ROM routes, because NET/ROM's static routing is
given by the NET/ROM settings of its neighbors, and none for FlexNet,
which learns its routes from its neighbors.  `RouteRemove` removes a
route or a named ROSE node, or makes the provider forget a NET/ROM
destination it has learned, which it will learn again from the next
broadcast that names it.  A request to remove a route, node or destination
that is not there is refused with `ROUTE_NOT_FOUND`.

`RouteStat` reads the routing tables, including the routes created by
binding names, and gives every alias by which each NET/ROM destination
is known, and every ROSE node that the station has named.  For each
FlexNet destination it gives the range of addresses, the cost, the
neighbor and port by which FlexNet reaches it, and whether the
destination is held down, which means that the provider is for the
moment not announcing the route to its own neighbors.  A call may still
use a route that is held down.  A NET/ROM route learned from broadcasts
has an obsolescence count, the number of broadcast intervals left before
it is dropped if no broadcast names it again.  A route given by a
neighbor's settings is locked, which means that it does not age.  It is
reported as locked and has no count.  (RT1 to RT5)

### Information and Statistics

`Info` describes the provider: its instance, its software and version
for logs, the stream window figures and the keepalive interval.  It also
says whether the provider is serving clients, whether its ports have
been started, and the longest time that `Quiesce` takes.  For each
protocol it says whether the protocol is offered, and for AX.25, NET/ROM
and ROSE also the largest packet it ever accepts and which options can
be changed on a live circuit.  `Ports` describes each port: its name,
whether it is a radio or a wire, its bit rate, its largest frame, its
largest ARNGLL packet, its paclen, its default modulation and framing,
the modes it offers, and the ARNGLL protocol number its network carries,
which is 1 for a network of many.  The largest frame is the longest
information field of an AX.25 frame in the port's default mode.  The
largest ARNGLL packet is the longest payload of an ARNGLL frame there,
with the octets that name its protocol where the network carries many.
It is a figure of its own because an ARNGLL frame always goes in plain
HDLC, so the framing of the port's default mode does not limit it.  A
port's paclen is the length within which the provider keeps the
station's own traffic there, and a client that chooses the length of its
own unconnected packets should keep them within it as well.

`Ports` also gives three figures that the provider measures.  `loss` is
the number of frames reported lost for each octet sent in I frames on
the port, and `occupancy` is the fraction of the time that the port's
modem finds the channel occupied.  `effective_packet_size` is the size
at which the provider would cut a stream on a new link there, in the
port's default mode and with no digipeaters.  It is never longer than
the port's paclen, and the provider's own configuration sets how short
it may become.  A port on which no I frame has been sent has no `loss`,
which is not the same as a loss of zero, and one whose modem does not
report occupancy has no `occupancy`.  The loopback port has none of the
three.

`CircuitStat` gives one circuit's figures, by its descriptor: packets,
bytes and frames sent and received, retransmissions, the rejects this
station sent to ask for frames that were lost on the way here, the
smoothed round-trip time, the window in use, what is outstanding, how
long it has been since the far end was last heard, and the link the
circuit runs over.  For a stream it also gives the effective packet
size, and the packets it counts as sent are the client's writes.  A
client that wants to watch its send queue drain polls `CircuitStat`.

The figures also count the resets that the circuit has been through.  A
reset empties the window, so afterwards nothing is outstanding, although
the far end may never have had what was.  The count rises in the same
report that first shows the window empty.  A client that finds nothing
unsent and nothing unacknowledged therefore knows that the far end has
everything it wrote only if the count is what it was before it wrote.
The `Reset` event cannot tell it so in time, because the event waits its
turn on the stream behind data that the client has not read, and the
figures do not.  An AX.25 circuit under a PID that an endpoint lists
counts no resets and is told of none, because the new link sends again
what the old one had not delivered for it.

Once a circuit has ended, the figures say so, with the reason that
`Closed` carries, until the provider has written `Closed` to the
circuit's stream.  After that the provider keeps nothing of the circuit,
and `CircuitStat` is refused with `ENDED`.  Either answer tells a client
that has stopped reading that the circuit has ended, as described under
"Ending a Circuit".

It also gives the circuit's three sequence numbers, which the protocols
call V(S), V(R) and V(A): the number of the next packet to be sent, the
number of the next one expected, and the number of the oldest one sent
and not yet acknowledged.  Each counts modulo 8 or 128 on an AX.25 link,
as the link's modulus says, modulo 256 on a NET/ROM circuit, and modulo
8 on a ROSE one.  A circuit between two stations at the provider itself
numbers nothing, and its three numbers are 0.

For a ROSE circuit it also gives the state of the X.25 call underneath:
whether the call is transferring data, or its reset or its clear has yet
to be confirmed.  A circuit is given only once its call is accepted, so
a client does not see it waiting for that.  With the state it gives the
time left on the timer the state is running, if any, and the time left
before the call is cleared for being idle, if it has an idle timeout.  A
circuit between two stations at the provider itself has no call
underneath and gives none of these.

For an AX.25 circuit it gives the time left on each of the link's timers
that is running: T1, which waits for an acknowledgment; T2, which delays
one; T3, which probes a quiet link; and the idle timer.  With them it
gives the number of times that the frame now awaiting an answer has been
tried.  For a NET/ROM circuit it gives the same for the transport
timeout, the acknowledgment delay, the wait after a choke and the idle
timer, with the tries made.  A timer that is not running is left out.  A
circuit between two stations at the provider itself runs no timers and
gives none.

`Objects` is the station's netstat.  It lists every endpoint, call and
circuit of every client by number, with each circuit's figures, and
gives the descriptors of those that belong to the client that asks.  A
request that names no client is given no descriptors.

It also lists the ROSE calls that the provider switches from one
neighbor to another, which belong to no client, in the order they were
switched.  A switched call has two sides.  For each side it gives the
neighbor and its port, the logical channel the call has on the link with
that neighbor, and the station at that end: the calling station on the
calling side, and the called station on the called side.  It also says
when the call was switched.  A call is listed from the time its request
is sent on, before the called side has accepted it.  If one side is gone
while a clear sent on the other is not yet confirmed, only the side that
remains is given.

It also lists the AX.25 links the provider itself keeps to its NET/ROM,
ROSE and FlexNet neighbors, which belong to no client either: the
NET/ROM links first, then the ROSE ones, then the FlexNet ones, each in
order of the neighbor's address and port.  A link is given with the
neighbor, the port, the address of the station it is from, and the
digipeaters it goes through.  Once it is up it also has the parameters
in force, whose PID says whether it carries NET/ROM, ROSE or FlexNet,
the measured round trip if there is one, the three sequence numbers a
client's own circuit has, and the time left on each of its timers with
the number of tries, as for an AX.25 circuit.  A link listed without
parameters is still being placed.

Finally it counts the text, in packets and in octets, that arrived on
links carrying layer 3 traffic and was discarded because nobody here read
it.

## Errors

There are two kinds of failure, and they are reported differently.
Misusing the interface, by sending a malformed request or naming
something that does not exist, is reported as a gRPC status.  Its error
details carry a reason from `packet.v1.ErrorReason`, such as `IN_USE` or
`STALE_INSTANCE`, so that a client can act on it without parsing text.
Anything a protocol or a far end reports, such as a refusal, a timeout
or a clear, is instead a typed event or reply, carried in that
protocol's own terms: AX.25's DM, retries exhausted or FRMR; NET/ROM's
choke or timeout; ROSE's cause and diagnostic.  (ER1, ER2)

The reasons a status carries, in a `google.rpc.ErrorInfo` whose domain
is `packet.v1`, are these:

| Status | Reason | The request |
|---|---|---|
| `INVALID_ARGUMENT` | `MALFORMED` | Breaks a rule of this document or a range in the proto files; a `google.rpc.BadRequest` names the field |
| | `TOO_LONG` | Sends an unconnected packet, a raw frame or a test longer than goes as one frame; the `ErrorInfo`'s metadata gives the longest that goes, as `largest_packet` |
| | `NO_SUCH_PORT` | Names a port the provider does not have |
| | `SOURCE_NOT_BOUND` | Sends a raw frame that the endpoint is neither the source of nor marked as having repeated, tests or queries a station from an address where the client has no endpoint, or sends a NET/ROM datagram from an address where the client has no endpoint that lists its family |
| | `MODE_NOT_OFFERED` | Names a link mode its port does not offer |
| | `NOT_LIVE` | Answers a call on a link that is already up, or places a call that would join one, with an option that can be settled only when a link is set up; or queries a station while there is a link with it or a call that is making one |
| | `NOT_ATTACHED_FIRST` | Opens `Attach` with some other message |
| `FAILED_PRECONDITION` | `NOT_REGISTERED` | Names no client, or one that has ended |
| | `ALREADY_OPEN` | Opens a stream on an object that has had one, or registers again on a connection that a call was handed over on |
| | `NO_DESCRIPTOR_SOCKET` | Hands a call over for a client that has no descriptor socket |
| | `STALE_INSTANCE` | Gives a descriptor from an earlier instance |
| | `NOT_CONFIGURED` | Needs a protocol that the station's identity does not configure, or asks a provider to serve clients that has no place to serve them |
| | `ADDRESS_NOT_AVAILABLE` | Binds or uses a NET/ROM or ROSE address that is not one of the station's; also ends the `Listen` stream of an endpoint whose address a later identity takes away |
| | `NEIGHBOR_IN_USE` | Removes a neighbor that a route or the FlexNet node names |
| `NOT_FOUND` | `UNKNOWN_DESCRIPTOR` | Gives a descriptor the provider did not issue to this client as this kind |
| | `ENDED` | Gives the descriptor of an object that has ended |
| | `NEIGHBOR_NOT_FOUND`, `ROUTE_NOT_FOUND` | Names a neighbor, a route or a named ROSE node that is not there, or sends a NET/ROM datagram to a node there is no route to |
| `ALREADY_EXISTS` | `IN_USE` | Takes or uses an address that another client holds, or tests or queries a station while another test or query of it from the same address and port waits |
| | `ALIAS_IN_USE` | Advertises an alias already advertised |
| `UNIMPLEMENTED` | `PROTOCOL_NOT_OFFERED` | Needs a protocol the provider does not have, or does not have on the port it names |
| `RESOURCE_EXHAUSTED` | `NO_ROOM` | Asks for an object the provider has no room for, or hands a call over when no more file descriptors can be passed |
| `UNAVAILABLE` | `STOPPING` | Arrives while the provider is stopping |
| `ABORTED` | `CONFIGURATION_CHANGED` | Expected to replace another generation of the identity |

Some outcomes come from the provider and not from any station.  These
are reported under a separate `Local` reason, so that they are never
blamed on a station that was never asked.  Whether a failure is reported
as a `Local` reason or as one of the statuses above depends on when it
happens.  A request the provider cannot accept is refused with a status,
and makes nothing.  A call or circuit that exists, and then ends, ends
with a reason:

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
digipeaters, and the provider follows it as given; the path on a `Ring`
is the reply path, already reversed.  It leaves out any digipeat
addresses of the provider's own that the request came through last,
because the provider marks those as having repeated the reply.  On a
call through a digipeater
endpoint, whether it rang or was placed there, the circuit's frames, as
this station sends them, follow `behind`, the endpoint's address and
`via`, in that order.  On a `Ring`, `behind` is therefore the reverse of
what followed the endpoint's address in the request.  In `Connect`, it
is in the order in which the call is to appear to have passed through
those digipeaters.

What a link settles on may differ from what was asked, because XID
negotiation can lower values and a version 2.0 far end refuses SABME.
An answered call has the version its caller asked for, with a SABM or a
SABME, and the version option does not change it.  A window above 7
cannot be asked for together with version 2.0.  T3 and the idle timeout
may be as long as a day.  On a port where a DAMA master polls this
station, T3 is the time after which the master is taken to be gone.  It is
then never longer than the provider's own limit, whatever the client asks
for.

A link's data can be compressed if both ends offer compression when the
link is set up, so `compression` is an option that cannot change on a
live circuit.  Only text is compressed: a packet under any other PID
goes as it was written, on a circuit under that PID and on one that
carries every PID alike.  Data that cannot be decompressed is reported
as a `Loss`, as is a segmented packet that cannot be put back together.

On a monitored I or S frame, the modulus is that of the provider's own
link between the two stations.  If the provider has no such link, it
looks at bit 0x40 of the SSID octet in the frame's source address, one
of the two that AX.25 reserves and has every station set.  Linux clears
that bit in every frame of a modulo-128 link, so a frame in which it is
clear is given with modulus 128, unless it is too short to be one.  In
every other case the modulus is absent, and the frame has been read at
modulo 8.  On a raw frame the modulus must be given for I and S frames,
and an I frame must be a command.

A far end that has no link with this station says so with a DM, which
ends a circuit that is up.  The reason in `Closed` then says whether the
far end had acknowledged everything the client wrote.  If it had, the
reason is `DM_ALL_ACKNOWLEDGED`, as it is when the far end hung up and
its DISC was lost.  If it had not, the reason is
`RESET`, and some of what the client wrote may not have arrived.  The
reason `DISCONNECTED` says that the far end sent DISC.

A reset starts the link over with SABM or SABME if the far end has
acknowledged data on it.  If it has not, the far end might take the SABM
for a copy of the first, so the provider sends DISC and calls again once
the far end has let the link go.  The client's circuit stays up in both
cases.  In the second, the far end sees its circuit end and a new call
arrive, and what the link's other circuits had not had acknowledged is
lost, of which they are told by `Reset`.  If the far end does not take
the new call, the client's circuit closes.  A circuit under a PID that
an endpoint lists cannot be reset on its own, and the request is refused
with `NO_RESET`.

**NET/ROM.**  INP3 is a way of learning NET/ROM routes, not a
separate protocol.  A NET/ROM address names a node and a user, and a
call is addressed to the node.  Rejecting a call sends a CONNECT ACK
with the choke flag.  A NET/ROM reset ends the circuit, where a ROSE
reset leaves the call up.  A client's request for a reset is therefore
refused with `NO_RESET`.  The transport timeout and the wait after a
choke are from one second to one hour, and the idle timeout at most a
day.

**ROSE.**  A ROSE station is an X.121 address together with an AX.25
address, as a CALL REQUEST's facilities carry them.  For the calling
station, the called station or both, a CALL REQUEST may give an X.121
address and say that there is no callsign with it.  The AX.25 address of
that station is then unset in the `Ring` and in what the circuit was
established with.  A call that does not name a callsign to call rings
only an endpoint bound to the X.121 address alone, and is refused if
there is none.

In `Connect`, `via` lists the digipeaters on the called station's side
and `calling_via` those on the calling station's side.  The provider
writes each list in the CALL REQUEST in the order given.  A call that
lists more than six on the two sides together is malformed.  In a
`Ring`, `via` is the reply path, already reversed, as it is for AX.25:
it lists the calling side's digipeaters in the reverse of the order in
which the CALL REQUEST lists them.  `called_via` lists the digipeaters
on the called station's side, which here is the client's own, in the
order of the CALL REQUEST.

A CALL REQUEST's facilities may also carry a random number of 16 bits,
by which a ROSE switch recognizes a call that has looped back to it.  A
`Ring` gives the number as the CALL REQUEST carried it, and the report
of each CALL REQUEST sent for a call that `Connect` places gives the
number that went in it.  The number is unset when the request carries
none, and on a call between two programs of the same station, which
sends no CALL REQUEST.

A clear reports its cause and diagnostic, whether the provider cleared
the call itself, and, when the clear names them, the AX.25 and X.121
addresses of the node where the call failed.  A reset reports its cause
and diagnostic too.  A client that asks for a reset may give the cause
and diagnostic that its RESET REQUEST carries; both are 0 if it does
not.  Causes and diagnostics are numbers from ISO 8208,
not enums, and a client shows or acts on them as that standard defines
them.  If the far end breaks the procedure, the provider clears or
resets the call with the cause local procedure error, and reports this
to the client with the cause remote procedure error and the same
diagnostic.

T1, T2, T3 and the hold-back are from one second to one hour.  The
hold-back is how long an acknowledgment waits for data that can carry
it.  The idle timeout is at most a day, with zero for none.

Paclen is from 1 to 32,639 octets, which is the largest packet a ROSE
packet circuit carries.  It limits how much of a packet goes in one DATA
packet.  A packet no longer than paclen goes in one DATA packet without
the M bit.  A longer one goes in several of paclen, all but the last
marked M; the far end puts them back together if it reassembles, and
otherwise receives them as separate packets.  A stream goes in DATA
packets no longer than paclen, none of them marked M.  A circuit whose
client gives no paclen has the provider's, and so has one whose client
gives a longer one.  If the link to the neighbor cannot carry a DATA
packet that long, the paclen in force is the longest it can carry, and a
packet circuit set up on such a link reports that as its largest packet.

On a packet circuit whose neighbor or far end has the `message_per_packet`
option, each packet goes in one DATA packet without the M bit, whatever
paclen is.  The circuit's largest packet is then the most that one DATA
packet carries on the link to the neighbor.  If the link comes to carry
less while the circuit is up, a packet too long for it goes in several
DATA packets, all but the last marked M, like any other.

A client's paclen shortens only what the client sends, since the far end
is not told of it.  What is received is held to the provider's own
paclen, whatever the client asked for.  A DATA packet longer than that
is not delivered, and resets the call with cause local procedure error
and diagnostic 39, as X.25 resets a call on a packet longer than its
packet size.  If the circuit's neighbor or far end has the
`long_data_packets` option, a DATA packet of any length is delivered
instead.  A run of DATA packets marked M is delivered as the one packet
they make.

A client sends an X.25 interrupt, which is one to thirty-two octets,
with the `interrupt` control.  The provider sends it outside the flow
control of the circuit's data and answers `Interrupting`, holding the
client's next interrupt until the far end has confirmed the last.  If it
cannot send the interrupt, it refuses it with `InterruptRefused`.  The
reason is `NOT_READY` while the call is not yet accepted or is being
reset or cleared, and `NO_INTERRUPTS` on a circuit whose neighbor or far
end has the `nointerrupts` option.  When an interrupt arrives from the
far end, the provider confirms it, and the client reads it as an
`Interrupt` event, at or before the place among the data where the far
end sent it.  A reset discards every interrupt not yet sent or not yet
confirmed.

**ARNGLL.**  ARNGLL has endpoints, unconnected packets and the monitor,
and no calls.  The monitor decodes data frames, whether sent to a
station, to all stations or to a group, and gives every other ARNGLL
frame as its bytes.  A port's largest ARNGLL packet can change while it
runs, and its largest frame and its paclen with it, when a network
beacon announces a smaller MTU.  Endpoints on the port are told with
`PortChanged`.

## Examples

### Calling a Station Through a Digipeater

A client wants to call W1AW from N0CALL, through the digipeater K1ABC.
After registering, it binds an AX.25 endpoint for N0CALL, and calls
`Connect` on it, naming W1AW as the destination and a route of port
`vhf` through K1ABC.  The stream that comes back begins with the dialed
call's descriptor, then shows its progress: the first SABM attempt, then
a report that K1ABC was heard repeating it.  When W1AW answers,
`Connected` arrives with the new circuit's descriptor and what was
established, such as a largest packet of 256 bytes on an AFSK1200, HDLC
link, and the stream ends.  The client then opens `Attach` on the
circuit, and exchanges data.  When W1AW disconnects, the client reads
whatever the provider had acknowledged, then `Closed` with the reason
`DISCONNECTED`.

Had the client given up while the call was still being placed, it would
have rejected the dialed call, and read `Failed` with the reason
`ABANDONED`.  If W1AW answered afterwards, the provider would disconnect
the link at once.

### A Digipeater's Calls

A client gives users ROSE access through N2DSY-3.  It binds an AX.25
endpoint for N2DSY-3 as a digipeater, and listens on it.  The user W1AW
calls VE7APU through N2DSY-3 and the X.121 address 3020617385, as
`C VE7APU V N2DSY-3,3020,617385`.  A `Ring` arrives naming W1AW as
`remote` and VE7APU as `local`, with no `via`, and with `behind` holding
617385 and then 3020, from which the client reads the address.  The
client answers, and W1AW hears a UA from VE7APU through `617385*, 3020*,
N2DSY-3*`.  What W1AW sends afterward by its own path reaches the
circuit.

Later the client has to place a call to W1AW from VE7APU at 3020617385.
It calls `Connect` on the same endpoint, naming W1AW as the destination,
VE7APU as `source`, and 617385 and 3020 as `behind`.  The SABM goes from
VE7APU to W1AW through `617385*, 3020*, N2DSY-3*`.  W1AW's answers come
back through N2DSY-3, 3020 and 617385, and reach the call.

Both stations may be NET/ROM nodes that keep a link to each other across
the ROSE network, so the client asks for every PID in the `Answer` and
in the `Connect`.  When W1AW sends an I frame under PID 0xCF, the client
reads one packet that says 0xCF, and passes it on with its PID.  What it
writes for W1AW with 0xCF goes out under that PID, and what it writes
with no PID goes out as text.

### Answering NET/ROM Calls

A node is to answer NET/ROM calls to GB7XYZ, alias XYZBBS.  The
station's identity names GB7XYZ as the NET/ROM node.  The node program
binds a NET/ROM endpoint for GB7XYZ, advertising XYZBBS, and opens
`Listen` on it.  From then on the provider broadcasts NODES; it
announces the node only while a client listens at the node's address.

When GB7ABC sends a CONNECT REQUEST on behalf of its user G4ABC, a
`Ring` arrives naming them.  If the node program answers, it gets a
circuit.  If it rejects the call, GB7ABC receives a CONNECT ACK with the
choke flag.  If it does neither, the provider rejects the call itself
when the answer time runs out, and `Unanswered` arrives.

### Losing the Connection

A client is listening at N0CALL-1, has a connected circuit, and is
placing another call when its connection to the provider fails.  All of
its streams end, and so does everything it held.  The provider stops
answering for N0CALL-1 and abandons the call being placed.  It sends
what it had already accepted for the circuit, waits for the far end to
acknowledge it, and disconnects, so the far end sees an ordinary
disconnection.  When the program reaches the provider again, it
registers as a new client, binds N0CALL-1, and listens.

### APRS

An APRS client watches the monitor on port `vhf` for received UI
frames with PID 0xF0, which shows it every APRS frame there whatever
its destination.  To transmit, it binds its own address, N0CALL-10,
and sends beacons with `SendPkt` to an APRS destination such as
`APZ001` via `WIDE2-1`.  To send the same beacon in another framing as
well, such as IL2P, it sends it again, naming that framing.

### Dialing a NET/ROM Service by Alias

A client binds a NET/ROM endpoint that names no address and, for the
user W1AW, dials the alias XYZBBS, which two nodes advertise.  The
provider chooses one of them and connects to it, and `Connected` says
which.  A client that wants a particular node dials it by address, or
names the neighbor through which to reach it.

## Guarantees

Taken together, these rules give a client a small number of guarantees
about every call.  No incoming call is completed before a client answers
it, and each is answered or rejected exactly once.  A ringing call that
is handed to another program has one owner at every moment: it belongs to
the first client until the provider has passed the connection on, and to
the new client from then on.  If an orderly disconnect, asked for by the
client or made by the provider on its behalf, ran to its end, the far
end has acknowledged everything the client wrote; if it was given up,
the cause says so.  A client that reads `Closed` has read everything the far end
sent, or has been told of any loss.  Nothing follows `Closed` on a
stream, and a circuit's cause does not change once it has closed.  A
client that abandons a call never sees it connect.  And no link is ever
left without an owner: once a client has ended, everything it held is
ended and its links come down.
