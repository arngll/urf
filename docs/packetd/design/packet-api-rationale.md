# The Packet API: rationale

This document gives the reasons for the interface that
[packet-api.md](packet-api.md) describes: what `packet.v1` replaced,
what other packet radio and networking interfaces do, the models that
were considered, and the decisions of the project's owner.

A label of two letters and a number, such as DS1, names a rule in
packet-api.md, and a section name in quotation marks is a section of
that document.  Rules labeled DP, RG and LM are explained further in
[ax25-netrom-architecture.md](ax25-netrom-architecture.md), which holds
packetd's own policy.  Section numbers refer to this document.

## 1. What v1 replaced

`packet.v1` replaced `service Packet` v0 and the session interface.  The
owner (2026-10-13) found v0 "just too sloppy" to show other groups, and
asked for something "a lot more robust and sockets-like".  These were
v0's faults, and the rules in v1 that correct them:

| v0 | v1 |
|---|---|
| A listener was a number, closed by `Hangup`, which answered `NotFound` the second time.  A circuit ended four ways that behaved differently, and a dial could not be abandoned. | Objects named by descriptors (DS1 to DS5); idempotent ends (LC6); orderly disconnect, abort and abandon (LC2 to LC4). |
| The same condition came back as a gRPC status on one path and in-band on another.  One reason enum served every protocol and lost what the protocol said, such as a ROSE clear's cause. | Two error layers (ER1); typed outcomes per protocol (ER2). |
| `Address` was a oneof of a bare station, an X.121 string and a TCP socket, with a `Protocol` tag beside it.  Digipeaters had no H bit.  The monitor carried raw bytes and a protocol tag. | Per-protocol packages (TY1); `Digipeater.repeated`; decoded frames ("Monitoring"). |
| It carried telnet, SSH and SFTP listeners, terminal flags, and the modem and channel behind each port. | Packet radio only. |
| No bind, abort, per-circuit options or link parameters. | Endpoints, `Abort`, options ("Control"). |
| A restart of the server was invisible. | Instances (DS4, IN1). |
| Monitor and datagram subscribers dropped silently. | `Dropped` (ST8). |

The owner also gave three directions for the proto.  Addresses are
protocol-specific, never a generic address with a kind tag.  `oneof` is
used wherever something may be one of several protocols.  The proto is
the parse boundary: invalid states are unrepresentable as far as
protobuf allows, and every other constraint is written down in
packet-api.md.

## 2. What other packet radio APIs do

The 2026-10-13 design drew on Linux's AF_AX25, AF_NETROM and AF_ROSE
(`/home/cross/reference/mod-orphan/net/{ax25,netrom,rose}`), LinBPQ's
BPQ host API, AGWPE emulation and RHP (`/home/cross/reference/linbpq`),
and JNOS2 (`/home/cross/reference/jnos2/2.0q`).  That survey led to
these decisions:

1. **Protocol-specific addresses, as Linux has them.**  A callsign and
   a digipeater path for AX.25, a node and a user for NET/ROM, an
   X.121 address and a callsign for ROSE.
2. **Reasons arrive as events and are typed per protocol.**  None of the
   three gets this right.  Linux keeps the reasons out of band
   (`SO_ERROR`, `SIOCRSGCAUSE`), and LinBPQ scrapes node text for them.
   packet.v1 distinguishes at least the classes that the kernel does
   (refused, reset, timed out, unreachable), and carries ROSE's cause
   and diagnostic whole.
3. **An orderly close drains before disconnecting.**  None of the three
   does this, and Linux and JNOS2 lose queued data on close.  Abort is a
   separate operation.
4. **Backpressure comes from the reader.**  A client that stops reading
   causes RNR or a choke, as in JNOS2 and Linux.  It never comes from a
   global buffer pool running short, as it does in LinBPQ.
5. **Ownership ends with the owner.**  JNOS2 frees the sockets of a dead
   process, and RHP frees the handles of a closed WebSocket.  packet.v1
   does the same, but by stated rules ("Object Lifetimes").
6. **The application decides before the call is confirmed.**  Linux
   offers this for ROSE alone, as the option `ROSE_DEFER`.  With it set,
   a call is held until the application issues `SIOCRSACCEPT`
   (`af_rose.c:1143-1149,1480-1491`).  Without it, and always for AX.25
   and NET/ROM, the kernel confirms the call before the application sees
   it.  LinBPQ attaches a call to the first free stream before any
   application can refuse it.  In packet.v1 every call rings until
   answered (AN2).
7. **Never succeed early.**  RHP's `open` succeeds before the call
   connects, and AGWPE announces DISCONNECTED before the link drops.

The next table shows where each system gets the callsigns it answers to,
and what it does with a call to one of them.  It is the basis for what
the station's identity holds (SI1, SI2) and for how packetd dispatches
what arrives (DP1 to DP9):

| | Linux | LinBPQ | JNOS2 |
|---|---|---|---|
| Where callsigns come from | Per device: an AX.25 port's address by SIOCSIFHWADDR (kissattach, `ifconfig hw ax25`; `drivers/net/hamradio/mkiss.c:343-349`); nr0's by nrattach (`net/netrom/nr_dev.c:98-117`); rose0's X.121 address by rsattach; one ROSE L2 callsign by SIOCRSSL2CALL (`net/rose/af_rose.c:1466-1475`).  No node callsign exists. | Configuration: NODECALL, NODEALIAS, NETROMCALL (default NODECALL), PORTCALL and PORTALIAS, APPLICATION lines with APPLCALL, APPLALIAS and APPLQUAL (`config.c:299-400,3160-3235`; `cMain.c:747-810`).  At run time only SetApplCall, SetApplAlias and SetApplQual (`Bpq32.c:3827-3880`). | Commands: `ax25 mycall`, `ax25 bbscall`, `ax25 ttycall`, `ax25 alias` (= `netrom alias`), `ifconfig linkaddress`, `netrom call` (`ax25cmd.c:236-262,1616-1710`; `nrcmd.c:919-950`; `iface.c:263-285`). |
| Which calls are "for us" | A device address, or a callsign on the listen list.  Bringing nr0 up adds its callsign on every port (`nr_dev.c:119-129`); SIOCRSSL2CALL adds the ROSE L2 callsign (`ax25_iface.c:101-187`).  A SABM whose path is not complete goes to a socket listening at its next digipeater with `AX25_IAMDIGI` set, and one whose path is complete only to a socket at its destination without it (`net/ax25/ax25_in.c:336-338`, `af_ax25.c:179` at dd8d4bc28ad7^). | NETROMCALL, port call and alias, NODECALL, NODEALIAS, then each APPLCALL and alias permitted on the port (`L2Code.c:400-489`). | The alias, the NET/ROM call on a NET/ROM port, the interface address, the BBS call, the TTY call (`ax25.c:836-891`). |
| SABM for none of them | Ignored; no DM (`ax25_in.c:409-410`). | Ignored, or digipeated if the next digipeater is one of ours (`L2Code.c:311-345,493-524`). | Ignored, or digipeated (`ax25.c:780-805,891-897`). |
| SABM for one of them, nothing listening | Accepted with no socket behind it (`ax25_in.c:408-416`). | UA and CTEXT; the first text frame starts the node prompt (`L2Code.c:1302ff`). | UA (`lapb.c:111-121`). |
| I frames on that link | By PID: 0xCF to NET/ROM, 0x01 to ROSE; text with no socket is acknowledged and dropped (`ax25_in.c:145-166`). | The first 0xCF frame makes the link an inter-node link for good, ends any user session on it, and text on it is then discarded (`L4Code.c:1394-1450`). | By PID: 0xCF to NET/ROM whatever the link; text starts a mailbox session on that same link (`lapb.c:670-690`; `socket.c:2404-2433`). |
| Inter-node links out | ROSE: from the L2 callsign, else the port's address (`net/rose/rose_link.c:95-127`).  NET/ROM: not surveyed. | From NETROMCALL (`L2Code.c:1868-1950`). | From the NET/ROM call (`nr3.c:219-225`). |
| NET/ROM alias | Userspace (netromd); the kernel holds none for itself. | NODEALIAS and APPLALIAS, in NODES. | `Nralias`, in NODES (`nr3.c:632,744`). |

All three take every callsign from explicit configuration, ignore a
frame for a callsign they do not own rather than answering DM, and
dispatch inter-node traffic by PID rather than by the callsign the
link was made to.  They differ on text arriving on an inter-node link:
Linux drops it, LinBPQ discards it once the link has carried NET/ROM,
and JNOS2 serves it.  DP6 follows JNOS2, as session-wiring.md requires;
DP7 departs from LinBPQ, which ends the user's session the first time
NET/ROM appears on its link.

## 3. Models considered

The first draft proposed that a socket be a stream: each circuit one
gRPC call, living exactly as long as the call.  The owner ruled
against it (2026-10-13):

> "Sockets" are an abstraction.  It seems axiomatic that we want
> something server side to identify the circuit, with an opaque
> descriptor of some kind handed to a client to represent the
> circuit server-side; whether that token survives a client
> reconnect is a separate decision, but I would imagine that a
> circuit would remain "live" until explicitly closed or reaped.
> That's what the "Disconnect" RPC is supposed to be.

This is why the objects of "Objects and Descriptors" are kept on the
server side.  Two other models were rejected:

- **A socket is a stream.**  It ties the circuit's lifetime to a gRPC
  call.
- **One multiplexed stream per client**, the AGWPE and RHP shape.  It
  reimplements HTTP/2's per-stream flow control as in-band credits,
  and blocks unrelated circuits behind one another.

## 4. Lifetimes

From 2026-10-13 until 2026-12-16 the design let a client that had lost
its connection come back within a grace period, 30 s by default, and
find its endpoints, calls and circuits as it had left them.  The
argument was that a connection between two live processes might fail
briefly, and that losing every caller because of it was the worse
outcome.  A grace period could not help when the implementation itself
restarted, because then there is nothing to come back to.

The owner removed the grace period (2026-12-16): "Sudden disconnection
from a client should be gracefully cleaned up; client reconnect is not a
supported use-case."  The clients are programs of the same station, most
often on the same host, and nobody knew of a case of the failure that
the grace period was meant for.  Its cost was known.  The implementation
had to time each client's absence, count the bytes delivered on every
circuit, number its events, recognize a call asked for twice, and keep
the result of every call and circuit for five minutes, and the client
library had to do its part of each.  Meanwhile the far end of a circuit
was held busy on behalf of a client that might never return.

So every object now lasts as long as the stream it is used through
(OS1), and a client as long as its `Register` stream (CL3).  This comes
near to the model that the owner had ruled out in section 3, in which a
socket is a stream.  It still differs in what that ruling asked for: the
object belongs to the implementation, is named by a descriptor, and may
exist before its stream is opened.  The owner also decided the order in
which a client takes its steps (2026-12-16): "Bind merely creates an
endpoint, thus associating some client with an address.  Until the
client issues a Listen or Connect on it, anything arriving for that
endpoint should be dropped."  A call is therefore placed with `Connect`
on an endpoint, and its source is the endpoint's address.  The endpoint
stays when the call it placed connects or fails, as an XTI endpoint
stays bound, so that a client may call out from the endpoint it listens
on.

## 5. The 2026-10-19 redesign

### 5.1 Why

The 2026-10-13 design followed Linux's socket interface closely.  The
owner (2026-10-19):

> the API shape inherited from the Linux implementations sat at a
> local maxima: it was built the way it was because the sockets API is
> what the Linux kernel exposed to user programs.  But does it need to
> be that way?  By moving out of the kernel, we're not constrained by
> the kernel's programming interfaces.

The kernel's constraints, and what each cost:

| Kernel constraint | What it cost | What packet.v1 does instead |
|---|---|---|
| Everything is an untyped integer descriptor | A dialing call, a connected one and a listener cannot be told apart | Descriptors typed by state and protocol (DS1) |
| `read` and `write` move bytes | Socket types exist only to say whether boundaries matter | Packets, or a stream of octets if the client asks for one (PK1 to PK3) |
| Errors are `errno` integers; reasons sit out of band | Why a call ended is lost or hard to reach | Typed outcomes in order with the data (ER2) |
| One process blocks in `accept` or `select` | Polling loops | A stream per object (ST2) |
| The kernel confirms a call before `accept` returns | The application cannot decide | Every call rings until answered (AN2) |
| Configuration goes through ioctls, attach tools and procfs | Identity and routes are scattered | The station surface ("The Station") |

### 5.2 What other networking interfaces do

The owner asked what systems other than BSD sockets offer that fits
packet radio better.  This is what a survey of them found, and what
packet.v1 took from each:

- **TLI and XTI** (System V, from the OSI transport service).  A call
  arrives as an indication, answered by `t_accept` or `t_snddis`:
  answering before confirming is the norm, and sockets the exception.
  `t_rcvconnect` waits for an asynchronous connect's confirmation.
  `t_getinfo` reports a provider's limits, including its largest unit
  (TSDU).  `T_MORE` keeps a record's boundary across several calls.
  XTI reports a result for each option.  `t_snddis`, the abortive
  release, is a call apart from `t_snd`, and may lose data already sent.
  Taken: answering before confirming; the largest packet a circuit
  reports (PK3); `T_MORE`'s idea, inside the implementation (PK1); an
  abort that is a request apart from the data (LC3).  Not taken: a status per
  option, since typed options and the option in effect say the same
  (CO1).
- **DECnet** under VMS (QIO, ASTs, the network mailbox) and RSX-11.
  Connect requests arrive as messages and are accepted or rejected
  with up to 16 bytes of data; a separate mailbox carries unsolicited
  events.  A synchronous disconnect drains; an abort does not.
  Taken: the names of the two ways a circuit ends, `Disconnect` and
  `Abort`, which TCP's user calls (CLOSE and ABORT) and the OSI
  session layer (release and abort) share.  Not taken: a separate
  event channel, which would lose each event's place among the data.
- **TOPS-20.**  DECnet links are file specifications: `GTJFN` on
  `DCN:` or `SRV:` gets a handle, `OPENF` opens it for I/O, and
  `CLOSF` with `CO%NRJ` closes the I/O and keeps the handle.  Taken:
  the separation of an object (`Bind`, a circuit) from the stream
  opened on it (`Listen`, `Connect`, `Attach`).
- **IBM CPI-C (APPC, LU 6.2).**  Conversations go to named transaction
  programs; a confirm verb gives application-level acknowledgment.
  Not taken: confirmation, since radio acknowledgment is link-level.
- **CDC NAM.**  Supervisory messages announce connection requests,
  and NVF validated a terminal and switched its connection to an
  application.  Not taken now: handing a circuit to another client.
- **PRIMENET.**  X.25-native calls with call user data, facilities and
  clear causes.
- **Linux ROSE** itself.  `SIOCRSSCAUSE` sets the cause a clear
  carries, and a clear may name where the call failed
  (`FAC_NATIONAL_FAIL_CALL`, `FAC_NATIONAL_FAIL_ADD`); there is no
  call user data, and `ROSE_INTERRUPT` is defined but never handled.
  Taken: a cause on `Disconnect`, `Abort` and `Reject`; the failing
  node on a ROSE clear ("Protocol Notes").  Not taken: expedited data.
- **Plan 9.**  `announce`, `listen`, `accept` and `reject` (with a
  reason).  Taken: the shape and most of the names, with `Bind` in
  place of `announce`.  Not taken: its "headers" mode, which puts
  addresses in the data as a byte header.

### 5.3 Typestate and names

The owner chose full typestate: each state with its own operations is an
object of its own, and a transition gives a new descriptor ("Objects and
Descriptors").  Of the alternatives, typing only the ringing call left
data writable before a call connected, and one descriptor for every
state left misuse to a run-time `WRONG_STATE`.

A dialed call and a ringing call are two kinds that end the same way,
in `Connected` or `Failed`.  One kind for both was considered; two
make answering one's own dialed call unwritable.  Their names come
from telephony, where a call being set up is dialed at one end and
rings at the other: `Dialed` and `Ringing`, with `Answer`.  "Held",
from the 2026-10-13 design, said what the implementation did, not
what the client had.  `Incoming` and `Outgoing` said nothing about
the call being set up.

Descriptors are typed by protocol as well as by state, because a
request carrying protocol parameters (a ROSE cause on a `Reject`)
must not be writable against another protocol's object.  Protobuf has
no generics, so this means one message per kind and protocol.  The
alternatives were generic descriptors checked at run time, which left
the mismatch writable, and a service per protocol for every
operation, which repeated each verb three times.

### 5.4 Packets

A circuit is a packet circuit or a stream circuit, and the client
chooses with an option of the call (PK3).  On a packet circuit a write
is a packet, and the implementation fragments a packet larger than a
frame by the protocol's own means (PK1).  Continuation marking, `T_MORE`
and the NET/ROM more-follows flag, belongs to the implementation: on the
air the same flag also serves the sender's own fragmentation and
LinBPQ's compressed batches (PID 0xF1 and 0xF2), so it cannot be handed
to clients as their records.  Real NET/ROM receivers differ: Linux
reassembles up to 64 KiB (`nr_in.c`), LinBPQ reassembles compressed
sequences into an 8 KiB buffer (`L4Code.c`), and JNOS2 ignores the flag.
A packet is therefore whole only where the far end reassembles, and the
interface says so (PK3).

On a stream circuit writes have no boundaries, and the implementation
decides where each frame is cut.  A program that writes text a line at a
time would otherwise send a short frame for each line, or have to gather
the lines itself, without knowing when the link can send or how long a
frame should be.  The implementation knows both.
[stream-circuits.md](stream-circuits.md) gives the design.  The far end
cannot tell the two kinds of circuit apart.

The implementation may split any circuit packet into frames as the
channel suggests.  An unconnected packet is always one frame (BN5),
because it is a request to send that frame.  A Kantronics TNC, for
example, learns nearby nodes from beacon and ID frames, which it cannot
read in pieces.

### 5.5 Endpoints, routing and link modes

An endpoint is a name and is owned by one client.  Fan-out, such as
several programs interested in beacons, belongs to a service that owns
the name.  Watching traffic that one does not own is the monitor's job.
APRS reception goes through the monitor for that reason: APRS frames are
addressed to any of hundreds of destinations, and to names that others
own.

Every call is routed, and a bound name is a loopback route (RG1, RG2).
Unconnected packets are link-local.  An endpoint may leave its SSID
open, since an address is a callsign and an SSID; there is no
endpoint for every callsign, which on a shared channel would answer
other stations' calls.

That reason applies to AX.25, and to NET/ROM above it, where the
callsign is the first thing a frame names and the only thing that says
the frame is for this station.  A ROSE call is addressed by X.121
address first.  The network routes it by address, so a call that arrives
for an address bound here is for this station to answer or refuse,
whatever callsign it names.  An endpoint for every callsign at its
address then answers no other station's call.  A ROSE endpoint may
therefore name its address alone, and it takes the callsigns that no
other endpoint names.  Linux does the same when it gives such a call to
a listener bound with no callsign (rose-spec 7.3), and FPAC relies on
that for the calls that no program of its own takes.  When a call is
matched to an endpoint, the callsign still comes before the call user
data identifier, because the callsign is the service asked for and the
identifier is only what the call carries.  Such an endpoint places no
calls, because the callsign of a ROSE call is the user it is placed for
(BN1; 2026-12-21).

A NET/ROM CONNECT REQUEST names a node and a user, and only the node has
to do with routing.  Linux keeps the two apart, since a socket is bound
to an interface's address and given a user besides, and so do JNOS, whose
transport address is a pair of the two, and LinBPQ.  An endpoint's
address is therefore always a node's, and the user is given with each
call.  Several clients can then place calls for one user, and none of
them has to hold that user's callsign as an address.  A client that only
places calls has no address to give, and so an endpoint may name none
(2026-12-23).

The station's NET/ROM addresses come from its configuration alone.  In
Linux they are what `nrattach` gave the interfaces, and in LinBPQ what
its configuration file lists.  A socket's `bind`, like `t_bind` in XTI,
selects an address that exists and never creates one.  `Bind` works the
same way, for NET/ROM and for ROSE: it refuses an address the identity
does not give with `ADDRESS_NOT_AVAILABLE`, as `bind` answers
`EADDRNOTAVAIL` (2026-12-23).  If binding could add an address, the
station's addresses would change as its programs came and went, and the
node would take or refuse a route according to which of them happened to
be running.

An address that a later identity takes away closes the endpoints that
name it.  An endpoint left open there would look sound to its client and
never hear another call.  Ending its `Listen` with a reason tells the
client what happened, and a client that binds again is refused for the
same reason until the address is back.

The modem can change modulation and framing for every frame, but a
circuit keeps the mode it was set up in (LM4).  There are several
reasons for that: no protocol negotiates a mode change, the digipeaters
in a path must hear it too, the channel is shared, symbol rates are
limited by band (FCC Part 97, §97.307(f)), and several circuits may ride
one link.  A call's mode comes from the request, the configured
neighbor, or the port's default (LM1).  What the implementation learns
is never used to choose a mode (LM2): if the stations around a node call
in AX.25 only because none tried IL2P, learning would entrench AX.25 and
the better mode configured as the port's default would never be used.
The rule is about modes only.  The implementation does remember for a
time how a station's last link opened, which is a matter of AX.25 version
and of XID, so that repeated calls to the station need not find it out
again ([packet-switch.md](packet-switch.md), "What a link settled").

### 5.6 Control in band

Option changes and the ends of a circuit are `Control` messages on the
circuit's stream (CO1), so that each takes effect at its place among the
data: a paclen change applies from the packet after it.  Each is
answered by a `ControlResponse`, and a refusal leaves the stream open.
A unary `SetOption` was considered and rejected for losing that
ordering.  `Control` is for circuits only.  The operations on an
endpoint and on a dialed call are unary, because the point of `Control`
is to control the circuit.  No event reports the state of the send
queue; a client that wants it polls `CircuitStat`.

### 5.7 Protobuf, Cap'n Proto and generated protos

Protobuf has no generics, so typing streams by protocol (a ROSE
circuit's stream carries only ROSE packets) needs a stream per
protocol.  Two spikes (2026-10-19) weighed the ways to get it:

- **Cap'n Proto** (capnp and capnp-rpc 0.27) has generic interfaces
  and capabilities, with promise pipelining and stream flow control in
  both directions.  But its type parameters exist only at compile
  time, so a mistyped peer is misread silently; nothing in capnp-rpc
  is `Send`, which would pin every RPC object to one thread.
- **Generating per-protocol protos** from generic definitions works.
  TypeSpec (`@typespec/compiler` 1.17, `@typespec/protobuf` 0.87)
  emits one `.proto` per protocol from generic templates, which tonic
  builds into distinct Rust types; a cross-protocol mismatch fails to
  compile.  Its costs are a Node toolchain and a named declaration for
  every instantiation.  A generator of about 50 lines of Rust does the
  same without a new toolchain, but its generic shapes are unchecked
  text until protoc reads the output.

The owner chose protobuf, with per-protocol types generated from
generic definitions, and generic again in the Rust client.  How the
protos are generated is the project's convenience; the published
interface is the generated protos.

## 6. Decisions

By the owner, 2026-10-13 unless dated otherwise.

| Question | Decision |
|---|---|
| Socket model | Server-side objects named by opaque descriptors; each lasts as long as the stream it is used through (DS1 to DS5, OS1; 2026-12-16). |
| Reconnect | Not supported: a client that goes is cleaned up in order, and a program that returns is a new client (CL3; 2026-12-16, replacing the grace period of 2026-10-13). |
| Package naming | Per-protocol packages: `packet.v1.ax25.Address` (TY1). |
| Telnet and SSH | Not part of the interface; stationd answers them itself (2026-10-16). |
| INP3 | A NET/ROM routing method ("Protocol Notes"). |
| Retention | None.  A circuit that closes before its client has attached keeps what arrived, and its cause, for that one attachment (LC7; 2026-12-16). |
| Station callsigns | The implementation knows none of its own; an AX.25 or ARNGLL address comes from `Bind` or `Configure`, a NET/ROM or ROSE address, or a FlexNet node's range, from `Configure` alone, and the rest from a neighbor or route (SI1). |
| Station identity | A declarative, station-owned `Configure`; dispatch DP1 to DP4; PID dispatch and shared links (SI1, DP1 to DP9). |
| Implementation configuration | Holds no address or route; those come from the station surface (SI1, SI2; 2026-10-16). |
| Monitor `heard` | Kept ("Monitoring"). |
| Closing an endpoint | Never drops a connected call (AN6). |
| Abandoning an AX.25 call | Follows SDL C4.2: the link goes on asking for a connection, and disconnects after a UA (LC4; 2026-10-15). |
| The circuit model | `circuit_lifecycle.tla` models this design.  `Owned` and `UnownedEnds` (2026-10-19), and `RingsAListener` (2026-12-16), are among the properties it checks (ax25-netrom-architecture.md, "The circuit specification"). |
| Terminology | "The implementation" is any server of `packet.v1`; packetd is urf's. |
| urf's client | One concrete `urf::packetd::Protocol`, no trait (2026-10-16). |
| Migration | A cutover, not a staged plan: "Get rid of the old API now.  Just delete it.  Then fix everything to build and work with the new API" (2026-10-16). |
| Objects | Full typestate: `Endpoint`, `Dialed`, `Ringing`, `Circuit`, each typed by protocol (DS1; 2026-10-19). |
| Names | Plan 9's, with `Bind` for announce: `Bind`, `Listen`, `Answer`, `Reject`, and `Connect` (2026-12-16); `Dialed` and `Ringing`; `Unanswered`; `Connected` and `Failed`; `Attach`, `SendPkt`, `CircuitStat`; `Control` and `ControlResponse`; `Port` (2026-10-19). |
| Answering | Every call rings until answered or rejected; answer times AX.25 5 s, NET/ROM 30 s, ROSE 60 s, longer on request up to a configured maximum (AN4; 2026-10-13, renamed 2026-10-19). |
| Endpoints | One object for a name, for calls and unconnected packets alike; owned by one client; no endpoint for every callsign, but an open SSID allowed, the most specific winning (BN1, AN8; 2026-10-19); a ROSE endpoint may name its X.121 address alone and takes the callsigns there no other endpoint names, since a call for an address of the station's is already this station's (BN1; 2026-12-21); an AX.25 or ROSE endpoint that only places calls holds no address, as a NET/ROM one holds none, so that a program can call from the station's address with a client of its own, and all it has ends with it (2026-12-27). |
| Packets | A circuit carries packets unless the client asks for a stream; on a packet circuit a write is a packet, continuation marking is the implementation's, and the circuit reports its largest packet; a stream has no boundaries and no largest write (PK1 to PK3; 2026-10-19; for the stream, stream-circuits.md). |
| Unconnected packets | Sent explicitly by `SendPkt`, from an endpoint or an address no other client holds; always one frame; never looped back; link-local (BN4, BN5; 2026-10-19). |
| Raw transmit | From an endpoint whose address is the source or a repeated digipeater (BN3). |
| Sources | A call or packet comes from an endpoint the client holds, an endpoint that only places calls, or an address no other client holds; AX.25 allows one link per pair of addresses on a port (BN2, HO2; 2026-10-19). |
| Routing | Every call is routed: the request's route, a configured neighbor or route, a learned route, which for an AX.25 call is FlexNet's, the port's default; a bound name is a loopback route (RG1, RG2; 2026-10-19). |
| NET/ROM aliases | A call may name an alias, resolved to the best route, ties by node callsign; a route the request gives outranks it (RG3; 2026-10-19). |
| Link modes | Per frame: the frame's own, then the configured neighbor's for the next hop, then the port's default; never what was learned; fixed for a circuit's life (LM1 to LM4; 2026-10-19). |
| Neighbors | A callsign on a port; configured by the station through their own RPCs, learned and tracked by the implementation (NB1 to NB3; 2026-10-19).  A neighbor carries a set of options, each a workaround for another implementation's erratum that the station names for that neighbor alone; none is on by default, because each departs from a standard (NB1; 2026-12-21).  The options that describe the neighbor's AX.25 are the neighbor's alone; those that describe the ROSE implementation at the far end of a call may be set on a neighbor or, in the ROSE node's configuration, on a prefix of the far end's address (NB1, SI1; 2026-12-22).  Two ROSE options, `no_diagnostics` and `dce_when_restarts_cross`, are about the packet layer between the station and the neighbor, and are the neighbor's alone.  So is `calls_survive_link_reset`, which is for no erratum: it keeps the ROSE calls through a neighbor whose AX.25 link starts over, where X.25 4.6 has the packet layer begin again (2027-01-02).  `long_info_fields` may also be set for a whole port, in the implementation's own configuration. |
| Port description | A port reports its medium, bit rate, largest frame, largest ARNGLL packet, paclen, default mode and the modes it offers, and, when `Ports` asks, the loss and occupancy measured on it and the size at which a new stream would be cut; a modem's and channel's names stay out ("Information and Statistics"; 2026-10-13, revised 2026-10-19). |
| Control | In band on a circuit's stream, one `ControlResponse` for each `Control`; options one at a time; circuits only (CO1, CO2; 2026-10-19). |
| Abort | A request of its own, as XTI's `t_snddis` is, so that it never waits behind data (LC3; 2026-12-16). |
| Statistics | Per circuit (`CircuitStat`) and per neighbor (`NeighborStat`), queried; no reception data on circuit packets ("Information and Statistics", NB3, "Monitoring"; 2026-10-19). |
| Encoding | Protobuf, with per-protocol types generated from generic definitions (5.7; 2026-10-19). |
| Dialing | `Connect` places a call from a bound endpoint, and returns the call's stream: its descriptor, progress, then `Connected` or `Failed`.  Ending the stream abandons the call, as `Reject` does (LC4, LC5; 2026-12-16). |
| The text | The draft of 2026-10-23, in prose, is the contract, and replaces the 2026-10-19 text; what described one provider's design went to ax25-netrom-architecture.md (2026-12-15). |
| The review's gaps | All sixteen resolved as proposed, and the smaller points with them (section 7; 2026-12-15). |
| Digipeater endpoints | An AX.25 endpoint may be bound as a digipeater, named for the digipeater's address; it rings with each connection request whose next digipeater is that address, places calls for other stations through it, and comes before the provider's own repeating and ROSE user access (DG1 to DG4; 2026-12-21).  Mirroring the kernel was rejected, and so was building it from raw frames. |

Linux's `AX25_IAMDIGI` is the precedent for the digipeater endpoint.
When a listening socket has the option set and is bound to an address,
it is given each connection request whose next digipeater not yet
repeated is that address (`net/ax25/ax25_in.c:336-338`).  The socket
that it accepts has the station called as its own address.  Its path
leads back to the caller, with that digipeater address and every
digipeater after it marked as having repeated (`ax25_digi_invert`,
`ax25_addr.c`).  A socket with the option set may also place a call
whose leading digipeaters are marked as repeated (`af_ax25.c:1262`).
FPAC's `fpad`, and `rsuplnk` and `rsdwnlnk` under `ax25d`, build a ROSE
switch's user access on this.

packet.v1 names the endpoint for the digipeater's address, where the
kernel binds a socket to the call's source and marks each hop.  The
owner chose this on 2026-12-21 for four reasons.  The name is then
always the address that the endpoint holds on the air, one endpoint
serves every call in both directions, no far station's callsign is ever
bound, and a list of hops that carries no marks cannot be marked
wrongly.

A client can also repeat frames itself, because BN3 lets it send a raw
frame from an endpoint that is a digipeater in the frame's path, marked
as having repeated it.  A raw frame has no link state, so a client could
build a circuit through itself that way only by running AX.25 in the
client.  The digipeater endpoint gives the provider's links the same
place in the path, so that the circuit's state machine, retries and flow
control stay the provider's.

## 7. The gaps closed on 2026-12-15

A review of the 2026-10-19 design found places where it was silent,
contradicted itself, or could not be implemented as written.  The owner
adopted every resolution proposed (2026-12-15).  What was decided is in
packet-api.md under the labels given.  This section gives the reasons.

**The client is named in each request (CL2).**  A client cannot be
identified by its "connection", because gRPC replaces connections
without telling the program, and a proxy carries many programs on one.
Each request therefore carries the client's descriptor in its metadata.

**An event is not named after a descriptor.**  `Ringing` is the
descriptor of a call, so the event that announces the call is `Ring`.
`Bind` replies `Bound`, which has room for the answer time and backlog
granted.

**Abandoning and connecting can cross (LC4).**  A `Reject` of a dialed
call that has connected reports that it did and changes nothing.  The
alternative was to end the circuit, but the client would then have
disconnected a far end that it had not yet been told of.

**Abandoning a NET/ROM call (LC4).**  A CONNECT ACK for a call already
abandoned is answered with a DISCONNECT REQUEST, which every
implementation accepts.  If it were answered with a reset, the far end's
circuit could stay up, because Linux ignores a reset unless told
otherwise and JNOS2 has none.

**Stale and ended descriptors (DS3, DS4, LC6).**  The instance
is checked first because the key that made an earlier instance's
descriptors is gone, so nothing else about them can be checked.
`Reject` and `Close` succeed on them, since a client that
is cleaning up has what it wants.

**Replies never read (DS5).**  A client that gives up waiting for the
reply to an `Answer` or a `Bind` needs a way to find what the request
made.  `Objects` therefore gives a client its own descriptors, and not
only numbers.

**Dispatch, beyond SABM (AN5, DP1 to DP5).**  There are rules for
NET/ROM and ROSE calls, UI frames and frames to repeat, as well as for
SABM.  A name is answered for only in its own protocol, so that a
NET/ROM endpoint's callsign does not cause DMs to be sent to AX.25
callers.

**Routing (RG1 to RG3, RT1).**  `RouteAdd` takes ROSE routes, and the
names of ROSE nodes, which route nothing.  It takes no NET/ROM routes, as
NET/ROM's static routing is a property of its neighbors, and none for
FlexNet, which learns all of its routes.  Where a first hop is a neighbor
on two ports and the request names neither, the provider refuses rather
than guesses, since the wrong choice transmits on the wrong channel.

**Far-end options (NB1, SI1).**  The implementation that a ROSE call
option works around may be several nodes past the neighbor, so a station
needs to name it by a range of addresses.  A route has a prefix, but
routes are the wrong place for the options, for two reasons.  The
options describe the far end, which is the same whichever neighbor a
call goes through, while a route describes the next hop.  The two also
have different owners.  A routing program clears the routes when it
starts, adds its own, and deletes and adds them as links fail.  None of
its requests says anything about options, so each clear would discard
what the operator had set.

The options are therefore a table in the ROSE node's own configuration,
by address prefix, and no route request reads or changes it.  The same
options can be set on a neighbor, for a station that knows only what its
neighbor runs, and a call has those of both.  Options that describe a
neighbor's AX.25 are a separate type, so that a far end cannot be given
one of them.

The table is set with `Configure`, which otherwise restarts ROSE when
its node changes.  A circuit reads the table once, when it is set up, so
replacing it cannot leave a circuit inconsistent, and ending every call
to correct one prefix would be a cost with no purpose.

**Holds (HO1 to HO3, BN2).**  Names of different protocols do not
conflict, because a frame's protocol is known before its address is
looked up.  A call being dialed or ringing holds its link, or two
clients could dial the same pair at once.

**Every ending has an event and a reason.**  That includes a caller who
gives up, and an endpoint that is closed under a ringing call.
`Abandoned` is telephony's word for a caller who hangs up before an
answer, and `Local.ABANDONED` is the same for a dialed call that its
client rejected.

**Each failure is reported one way (ER1, ER2).**  A failure is never
both a status and a `Local` reason, and never has two statuses.  Which
one it gets depends on when it happens.  A request that is refused makes
nothing, and is reported as a status.  Something that existed and then
ended has a reason.

**Nothing follows a goodbye (LC2).**  Data written after a `Disconnect`
is a client's mistake, and ends its stream.  The disconnect still
completes in order, because the far end was promised that.

**NET/ROM aliases (BN1).**  An alias in NODES must name one station, so
the identity's alias cannot be advertised by an endpoint, nor any alias
by an endpoint whose SSID is open.

**Configuration in any order (SI1, RT1).**  A route for a protocol that
is not yet running is accepted, and takes effect when the protocol
starts.  A NET/ROM or ROSE endpoint is not, because until there is an
identity the station has no address of that protocol to bind.  The
program that administers the station sets the identity before clients are
served, so a client that comes up in the usual order does not meet this.

**When a shared link ends (DP8).**  Layer 3 uses a link only while a
circuit's traffic rides it or routing keeps it up.  If having once
carried a layer 3 frame were enough, the link would stay up forever.

**Labels.**  One letter and a number read as AX.25's T1 and N2, or as
layer 2, or as a page of the SDL, so every label has two letters.

## 8. A circuit that carries every PID

*Proposed 2026-12-24 (urf-ln5.19.37); built 2026-12-26.*

A circuit had one PID (TY7), and a frame on its link under a PID that
nothing took was acknowledged and dropped.  Two kinds of client need
those frames.  A switch's user access passes a user's link into a call
and must keep each frame's PID, since Moulton and Beattie's 1992 status
update has ROSE carry it across the network so that NET/ROM nodes and IP
stations can link through a call.  A program written for Linux's sockets
may set `AX25_PIDINCL`, and then reads and writes the PID with every
frame of its link.  Unconnected packets already worked this way: an
endpoint that lists no PIDs receives a UI frame under any PID that
nobody lists, and is told which.  Circuits did not.

The proposal is an option given when the call is placed or answered
(PK4).  Three other shapes were considered.

*A circuit for each PID.*  A frame under an unlisted PID could ring the
endpoint, as a frame under a listed PID rings the endpoint that lists
it, and the client would hold one circuit for each PID it had seen.
AX.25 numbers the I frames of a link in one sequence whatever their
PIDs, and separate streams lose the order between them.  Such circuits
also share the link's window, so each would have to drop packets when
its client fell behind where one circuit can hold the far end off.

*Every circuit of an endpoint that lists no PIDs.*  This needs no
option, and matches unconnected packets exactly.  But every program that
talks text to a user would then have to look at each packet's PID to
keep another protocol's frames off the user's screen, where today the
provider drops them.  A program that forgets is wrong in a way that
shows only when such a frame arrives.

*An option that can change on a live circuit.*  `AX25_PIDINCL` can be
set at any time.  A frame that arrived before the change has already
been acknowledged and dropped, so a client that might want every PID
later has to ask from the start in any case.  Asking costs no other
client anything, because a PID that another endpoint lists still goes to
that endpoint, and the client can discard what it does not want.

The circuit of a digipeater endpoint carries the PIDs of NET/ROM, ROSE
and FlexNet too.  Its link is between two other stations, and those
frames are their traffic and not this station's; the paper's own
examples are two NOS users and two G8BPQ nodes connecting through a ROSE
network.  Segmentation's PID stays the provider's on every link, because
the pieces are the link's business and the client reads whole packets.

One number still gives the largest packet.  A text packet and a packet
under another PID can have different limits on a modulo-8 link that
segments, where text goes in plain frames.  The circuit reports the
smaller of the two, which is the text circuit's, and a client need not
know which PID it will write under to know what fits.
