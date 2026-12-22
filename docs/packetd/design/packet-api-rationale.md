# The Packet API: rationale

Why [packet-api.md](packet-api.md) describes the interface it does:
what `packet.v1` replaced, what other packet radio and networking
interfaces do, the models considered, and the owner's decisions.
Rule labels of two letters, and section names in quotation marks, are
packet-api.md's, except that rules labeled DP, RG and LM are explained
further in
[ax25-netrom-architecture.md](ax25-netrom-architecture.md), which holds
packetd's own policy.  A section number is this document's.

## 1. What v1 replaced

`packet.v1` replaced `service Packet` v0 and the session interface,
both deleted on 2026-10-16.  The owner (2026-10-13) found v0 "just
too sloppy" to show other groups, and asked for something "a lot more
robust and sockets-like".  v0's faults, and the rules that answer
them:

| v0 | v1 |
|---|---|
| A listener was a number, closed by `Hangup`, which answered `NotFound` the second time.  A circuit ended four ways that behaved differently, and a dial could not be abandoned. | Objects named by descriptors (DS1 to DS5); idempotent ends (LC6); orderly disconnect, abort and abandon (LC2 to LC4). |
| The same condition came back as a gRPC status on one path and in-band on another.  One reason enum served every protocol and lost what the protocol said, such as a ROSE clear's cause. | Two error layers (ER1); typed outcomes per protocol (ER2). |
| `Address` was a oneof of a bare station, an X.121 string and a TCP socket, with a `Protocol` tag beside it.  Digipeaters had no H bit.  The monitor carried raw bytes and a protocol tag. | Per-protocol packages (TY1); `Digipeater.repeated`; decoded frames ("Monitoring"). |
| It carried telnet, SSH and SFTP listeners, terminal flags, and the modem and channel behind each port. | Packet radio only. |
| No bind, abort, per-circuit options or link parameters. | Endpoints, `Abort`, options ("Control"). |
| A restart of the server was invisible. | Instances (DS4, IN1). |
| Monitor and datagram subscribers dropped silently. | `Dropped` (ST8). |

The owner also directed that addresses be protocol-specific, never a
generic address with a kind tag; that `oneof` be used wherever
something may be one of several protocols; and that the proto be the
parse boundary, with invalid states unrepresentable as far as protobuf
allows and every other constraint written down in packet-api.md.

## 2. What other packet radio APIs do

The 2026-10-13 design drew on Linux's AF_AX25, AF_NETROM and AF_ROSE
(`/home/cross/reference/mod-orphan/net/{ax25,netrom,rose}`), LinBPQ's
BPQ host API, AGWPE emulation and RHP (`/home/cross/reference/linbpq`),
and JNOS2 (`/home/cross/reference/jnos2/2.0q`).  What that survey
decided:

1. **Protocol-specific addresses, as Linux has them.**  A callsign and
   a digipeater path for AX.25, a node and a user for NET/ROM, an
   X.121 address and a callsign for ROSE.
2. **Reasons arrive as events and are typed per protocol.**  None of
   the three gets this right.  Linux keeps them out of band
   (`SO_ERROR`, `SIOCRSGCAUSE`); LinBPQ scrapes node text.  The
   kernel's classes (refused, reset, timed out, unreachable) are the
   floor, and ROSE's cause and diagnostic are carried whole.
3. **An orderly close drains before disconnecting.**  None of the
   three does, and Linux and JNOS2 lose queued data on close.  Abort
   is separate.
4. **Backpressure is the reader's.**  A client that stops reading
   causes RNR or a choke, as in JNOS2 and Linux.  It never comes from
   a global pool, as in LinBPQ.
5. **Ownership ends with the owner.**  As JNOS2 frees a dead process's
   sockets and RHP a closed WebSocket's handles, but by stated rules
   ("Object Lifetimes").
6. **The application decides before the call is confirmed.**  Linux's
   `ROSE_DEFER` offers this for ROSE alone, as an option: with it set,
   a call is held until the application issues `SIOCRSACCEPT`
   (`af_rose.c:1143-1149,1480-1491`); without it, and always for AX.25
   and NET/ROM, the kernel confirms the call before the application
   sees it.  LinBPQ attaches a call to the first free stream before
   any application can refuse it.  In packet.v1 every call rings
   until answered (AN2).
7. **Never succeed early.**  RHP's `open` succeeds before the call
   connects, and AGWPE announces DISCONNECTED before the link drops.

Where each system gets the callsigns it answers to, and what it does
with a call to one of them, decided what the station's identity holds
(SI1, SI2) and how packetd dispatches what arrives (DP1 to DP9):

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

Hence the server-side objects of "Objects and Descriptors".  Two other
models were rejected:

- **A socket is a stream.**  It ties the circuit's lifetime to a gRPC
  call.
- **One multiplexed stream per client**, the AGWPE and RHP shape.  It
  reimplements HTTP/2's per-stream flow control as in-band credits,
  and blocks unrelated circuits behind one another.

## 4. Lifetimes

From 2026-10-13 until 2026-12-16 the design let a client that had lost its
connection come back within a grace period, 30 s by default, and find its
endpoints, calls and circuits as it had left them.  The argument was that
a connection between two live processes might fail briefly, and that
losing every caller to it was the worse outcome.  It was never an answer
to a restart of the implementation, after which there is nothing to come
back to.

The owner ended it (2026-12-16): "Sudden disconnection from a client
should be gracefully cleaned up; client reconnect is not a supported
use-case."  The clients are programs of the same station, most often on
the same host, and no case was known of the failure the grace period was
for.  Its cost was known.  The implementation had to time each client's
absence, count the bytes delivered on every circuit, number its events,
recognize a call asked for twice, and keep the result of every call and
circuit for five minutes, and the client library had to do its part of
each.  Meanwhile the far end of a circuit was held busy on behalf of a
client that might never return.

So every object now lasts as long as the stream it is used through (OS1),
and a client as long as its `Register` stream (CL3).  This comes near to
the model the owner had ruled out in section 3, in which a socket is a
stream, and differs from it in what that ruling asked for: the object is
still the implementation's, named by a descriptor, and may exist before
its stream is opened.  The order in which a client takes its steps is the
owner's as well (2026-12-16): "Bind merely creates an endpoint, thus
associating some client with an address.  Until the client issues a Listen
or Connect on it, anything arriving for that endpoint should be dropped."
`Connect` on an endpoint replaces `Dial`, which named its own source.  The
endpoint stays when the call it placed connects or fails, as an XTI
endpoint stays bound, so that a client may call out from the endpoint it
listens on.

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
| `read` and `write` move bytes | Socket types exist only to say whether boundaries matter | Packets, with no types (PK1 to PK3) |
| Errors are `errno` integers; reasons sit out of band | Why a call ended is lost or hard to reach | Typed outcomes in order with the data (ER2) |
| One process blocks in `accept` or `select` | Polling loops | A stream per object (ST2) |
| The kernel confirms a call before `accept` returns | The application cannot decide | Every call rings until answered (AN2) |
| Configuration goes through ioctls, attach tools and procfs | Identity and routes are scattered | The station surface ("The Station") |

### 5.2 What other networking interfaces do

The owner asked what systems other than BSD sockets offer that fits
packet radio better.  What the survey found, and what was taken:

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

Socket types (`STREAM`, `SEQPACKET`) went with the kernel's byte
streams.  Every circuit carries packets, a write is a packet, and the
implementation fragments a packet larger than a frame by the
protocol's own means (PK1).  Continuation marking, `T_MORE` and the
NET/ROM more-follows flag, belongs to the implementation: on the air
the same flag also serves the sender's own fragmentation and LinBPQ's
compressed batches (PID 0xF1 and 0xF2), so it cannot be handed to
clients as their records.  Real NET/ROM receivers differ: Linux
reassembles up to 64 KiB (`nr_in.c`), LinBPQ reassembles compressed
sequences into an 8 KiB buffer (`L4Code.c`), and JNOS2 ignores the
flag.  A packet is therefore whole only where the far end
reassembles, and the interface says so (PK3).

The implementation may cut any circuit packet into frames as the
channel suggests.  An unconnected packet is always one frame (BN5).
The difference is the mechanism: an unconnected packet is an explicit
request, and a circuit is a stream.  A Kantronics TNC, for example,
learns nearby nodes from beacon and ID frames, which it cannot read in
pieces.

### 5.5 Endpoints, routing and link modes

An endpoint is a name and is owned by one client.  Fan-out, such as
several programs interested in beacons, belongs to a service that
owns the name.  Watching traffic one does not own is the monitor's
job, which is why APRS reception, whose frames go to any of hundreds
of destinations and to names others own, goes through the monitor.

Every call is routed, and a bound name is a loopback route (RG1, RG2).
Unconnected packets are link-local.  An endpoint may leave its SSID
open, since an address is a callsign and an SSID; there is no
endpoint for every callsign, which on a shared channel would answer
other stations' calls.

That reason is about AX.25, and about NET/ROM above it, where the
callsign is the first thing a frame names and the only thing that says
it is for this station.  A ROSE call is addressed by X.121 address
first: the network routes it by address, and one that arrives for an
address bound here is this station's to answer or refuse whatever
callsign it names.  An endpoint for every callsign at its address then
answers no other station's call, so a ROSE endpoint may name its
address alone and take the callsigns no other endpoint names, as Linux
gives such a call to a listener bound with no callsign (rose-spec 7.3)
and as FPAC relies on for the calls no program of its own takes.  The
callsign still comes before the call user data identifier, since the
callsign is the service asked for and the identifier only what the call
carries, and the endpoint places no calls, since the callsign of a ROSE
call is the user it is placed for (BN1; 2026-12-21).

The modem changes modulation and framing per frame.  A circuit keeps
the mode it was set up in (LM4): no protocol negotiates a mode change,
the digipeaters in a path must hear it too, the channel is shared,
symbol rates are limited by band (FCC Part 97, §97.307(f)), and
several circuits may ride one link.  A call's mode comes from the
request, the configured neighbor, or the port's default (LM1).  What
the implementation learns is never used to choose a mode (LM2): if the
stations around a node call in AX.25 only because none tried IL2P,
learning would entrench AX.25 and the better mode configured as the
port's default would never be used.

### 5.6 Control in band

Option changes and the ends of a circuit are `Control` messages on the
circuit's stream (CO1), so that each takes effect at its place among
the data: a paclen change applies from the packet after it.  Each is
answered by a `ControlResponse`, and a refusal leaves the stream open.
A unary `SetOption` was considered and rejected for losing that
ordering.  `Control` is for circuits only; an endpoint's and a dialed
call's operations stay unary, because the point is to control the
circuit.  The `Outstanding` event and the option that enabled it are
gone; a client that wants its send queue polls `CircuitStat`.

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
| Telnet and SSH | Leave the interface.  From urf-e5u.21 until urf-5l8.4 (both 2026-10-16) they had an interface of their own, `proto/terminal`; since then stationd answers them itself, and `proto/terminal` is deleted. |
| INP3 | A NET/ROM routing method ("Protocol Notes"). |
| Retention | None.  A circuit that closes before its client has attached keeps what arrived, and its cause, for that one attachment (LC7; 2026-12-16). |
| Station callsigns | The implementation knows none of its own; each comes from `Bind`, `Configure`, or a neighbor or route (SI1). |
| Station identity | A declarative, station-owned `Configure`; dispatch DP1 to DP4; PID dispatch and shared links (SI1, DP1 to DP9). |
| Implementation configuration | Holds no address or route; those come from the station surface (SI1, SI2; 2026-10-16). |
| Monitor `heard` | Kept ("Monitoring"). |
| Closing an endpoint | Never drops a connected call (AN6, from urf-e5u.2). |
| Abandoning an AX.25 call | Follows SDL C4.2: the link goes on asking and disconnects after a UA (LC4; ukza-831.96.33, 2026-10-15). |
| The circuit model | `circuit_lifecycle.tla` revised in place from the old interface's model (2026-10-15); again for this design, adding `Owned` and `UnownedEnds` (2026-10-19); and again when objects came to end with their streams, adding `RingsAListener` and dropping `DialedOnce` (ax25-netrom-architecture.md, "The circuit specification"; 2026-12-16). |
| Terminology | "The implementation" is any server of `packet.v1`; packetd is urf's. |
| urf's client | One concrete `urf::packetd::Protocol`, no trait (2026-10-16). |
| Migration | A cutover, not a staged plan: "Get rid of the old API now.  Just delete it.  Then fix everything to build and work with the new API" (2026-10-16). |
| Objects | Full typestate: `Endpoint`, `Dialed`, `Ringing`, `Circuit`, each typed by protocol (DS1; 2026-10-19). |
| Names | Plan 9's, with `Bind` for announce: `Bind`, `Listen`, `Answer`, `Reject`, with `Connect` in place of `Dial` since 2026-12-16; `Dialed` and `Ringing`; `Unanswered`; `Connected` and `Failed`; `Attach`, `SendPkt`, `CircuitStat`; `Control` and `ControlResponse`; `Port` (2026-10-19). |
| Answering | Every call rings until answered or rejected; answer times AX.25 5 s, NET/ROM 30 s, ROSE 60 s, longer on request up to a configured maximum (AN4; 2026-10-13, renamed 2026-10-19). |
| Endpoints | One object for a name, for calls and unconnected packets alike; owned by one client; no endpoint for every callsign, but an open SSID allowed, the most specific winning (BN1, AN8; 2026-10-19); a ROSE endpoint may name its X.121 address alone and takes the callsigns there no other endpoint names, since a call for an address bound here is already this station's (BN1; 2026-12-21). |
| Packets | No circuit types; a write is a packet; continuation marking is the implementation's; each circuit reports its largest packet (PK1 to PK3; 2026-10-19). |
| Unconnected packets | Sent explicitly by `SendPkt`, from an endpoint or an address no other client holds; always one frame; never looped back; link-local (BN4, BN5; 2026-10-19). |
| Raw transmit | From an endpoint whose address is the source or a repeated digipeater (BN3). |
| Sources | A call or packet comes from an endpoint the client holds or an address no other client holds; AX.25 allows one link per pair of addresses on a port (BN2, HO2; 2026-10-19). |
| Routing | Every call is routed: the request's route, a configured neighbor or route, a learned route, the port's default; a bound name is a loopback route (RG1, RG2; 2026-10-19). |
| NET/ROM aliases | A call may name an alias, resolved to the best route, ties by node callsign; a route the request gives outranks it (RG3; 2026-10-19). |
| Link modes | Per frame: the frame's own, then the configured neighbor's for the next hop, then the port's default; never what was learned; fixed for a circuit's life (LM1 to LM4; 2026-10-19). |
| Neighbors | A callsign on a port; configured by the station through their own RPCs, learned and tracked by the implementation (NB1 to NB3; 2026-10-19).  A neighbor carries a set of options, each a workaround for another implementation's erratum that the station names for that neighbor alone; none is on by default, because each departs from a standard (NB1; 2026-12-21).  The options that describe the neighbor's AX.25 are the neighbor's alone; those that describe the ROSE implementation at the far end of a call may be set on a neighbor or, in the ROSE node's configuration, on a prefix of the far end's address (NB1, SI1; 2026-12-22). |
| Port description | A port reports its medium, bit rate, largest frame, default mode and the modes it offers; a modem's and channel's names stay out ("Information and Statistics"; 2026-10-13, revised 2026-10-19). |
| Control | In band on a circuit's stream, one `ControlResponse` for each `Control`; options one at a time; circuits only (CO1, CO2; 2026-10-19). |
| Abort | A request of its own, as XTI's `t_snddis` is, so that it never waits behind data; in place of the message on the stream (LC3; 2026-12-16). |
| Statistics | Per circuit (`CircuitStat`) and per neighbor (`NeighborStat`), queried; no reception data on circuit packets; `Outstanding` removed ("Information and Statistics", NB3, "Monitoring"; 2026-10-19). |
| Encoding | Protobuf, with per-protocol types generated from generic definitions (5.7; 2026-10-19). |
| Dialing | `Connect` places a call from a bound endpoint, and returns the call's stream: its descriptor, progress, then `Connected` or `Failed`.  Ending the stream abandons the call, as `Reject` does (LC4, LC5; 2026-12-16). |
| The text | The draft of 2026-10-23, in prose, is the contract, and replaces the 2026-10-19 text; what described one provider's design went to ax25-netrom-architecture.md (2026-12-15). |
| The review's gaps | All sixteen resolved as proposed, and the smaller points with them (section 7; 2026-12-15). |
| Digipeater endpoints | An AX.25 endpoint may be bound as a digipeater, named for the digipeater's address; it rings with each connection request whose next digipeater is that address, places calls for other stations through it, and comes before the provider's own repeating and ROSE user access (DG1 to DG4; 2026-12-21).  Mirroring the kernel was rejected, and so was building it from raw frames. |

Linux's `AX25_IAMDIGI` is the precedent for the digipeater endpoint.
A listening socket with the option set, bound to an address, is given
each connection request whose next digipeater not yet repeated is that
address (`net/ax25/ax25_in.c:336-338`); the socket it accepts has the
station called as its own address, and a path back to the caller on
which that address and every digipeater after it are marked as having
repeated (`ax25_digi_invert`, `ax25_addr.c`).  A socket with the option
set may also place a call whose leading digipeaters are marked as
repeated (`af_ax25.c:1262`).  FPAC's `fpad`, and `rsuplnk` and
`rsdwnlnk` under `ax25d`, build a ROSE switch's user access on it.

packet.v1 names the endpoint for the digipeater's address, where the
kernel binds a socket to the call's source and marks each hop.  The owner
chose this on 2026-12-21: the name is then always the address the
endpoint holds on the air, one endpoint serves every call in both
directions, no far station's callsign is ever bound, and a list of hops
that carries no marks cannot be marked wrongly.  BN3 already lets a
client send a raw frame from an endpoint that is a digipeater in the
frame's path marked as having repeated it, which is how a client repeats
frames itself.  A raw frame has no link state, so a client could build a
circuit through itself that way only by running AX.25 in the client.  The
digipeater endpoint gives the provider's links the same place in the
path, so that the circuit's state machine, retries and flow control stay
the provider's.

## 7. The gaps closed on 2026-12-15

A review of the 2026-10-19 design found places where it was silent,
contradicted itself, or could not be implemented as written.  The owner
adopted every resolution proposed (2026-12-15).  What was decided is in
packet-api.md under the labels given; this is why.

**The client is named in each request (CL2).**  The design tied a
client to a "connection", but gRPC replaces connections without telling
the program, and a proxy carries many programs on one.  So each request
carries the client's descriptor in its metadata.

**An event is not named after a descriptor.**  `Ringing` was both, so
the event is `Ring`, and `Bind` replies `Bound`, which has room for the
answer time and backlog granted.

**Abandoning and connecting can cross (LC4).**  A `Reject` of a dialed
call that has connected reports that it did and changes nothing.  Ending
the circuit instead was the alternative, but the client would then have
disconnected a far end it had not yet been told of.

**Abandoning a NET/ROM call (LC4).**  A CONNECT ACK for a call already
abandoned was to be answered with a reset.  Linux ignores a reset unless
told otherwise and JNOS2 has none, so the far end's circuit would have
stayed up.  It is answered with a DISCONNECT REQUEST, which every
implementation takes.

**Stale and ended descriptors (DS3, DS4, LC6).**  The instance
is checked first because the key that made an earlier instance's
descriptors is gone, so nothing else about them can be checked.
`Reject` and `Close` succeed on them, since a client that
is cleaning up has what it wants.

**Replies never read (DS5).**  What an `Answer` or a `Bind` had made could
not be found by a client that gave up waiting for the reply, since
`Objects` gave numbers only.  It now gives a client its own descriptors.

**Dispatch, beyond SABM (AN5, DP1 to DP5).**  The rules covered SABM
alone.  NET/ROM and ROSE calls, UI frames and frames to repeat now have
theirs, and a name is answered for only in its own protocol, so that a
NET/ROM endpoint's callsign does not draw DMs to AX.25 callers.

**Routing (RG1 to RG3, RT1).**  `RouteAdd` takes ROSE routes only, as
NET/ROM's static routing is a property of its neighbors.  Where a first
hop is a neighbor on two ports and the request names neither, the
provider refuses rather than guesses, since the wrong choice transmits
on the wrong channel.

**Far-end options (NB1, SI1).**  The implementation a ROSE call option
works around may be several nodes past the neighbor, so a station needs
to name it by a range of addresses.  A route has a prefix, and at first
routes carried the options.  But the options describe the far end, which
is the same whichever neighbor a call goes through, and a route
describes the next hop.  The two also have different owners.  A
routing program clears the routes when it starts, adds its own, and
deletes and adds them as links fail, and none of its requests says
anything about options, so each clear discarded what the operator had
set.  The options are therefore a table of the ROSE node's own
configuration, by address prefix, and no route request reads or changes
it.  The neighbor keeps the same options, for a station that knows only
what its neighbor runs, and a call has those of both.  The two kinds of
option are separate types, so that a far end cannot be given one that
describes a neighbor's AX.25.

The table is set with `Configure`, which otherwise restarts ROSE when
its node changes.  A circuit reads the table once, when it is set up, so
replacing it cannot leave a circuit inconsistent, and ending every call
to correct one prefix would be a cost with no purpose.

**Holds (HO1 to HO3, BN2).**  Names of different protocols do not
conflict, because a frame's protocol is known before its address is
looked up.  A call being dialed or ringing holds its link, or two
clients could dial the same pair at once.

**Every ending has an event and a reason.**  A caller who gave up, and
an endpoint closed under a ringing call, produced nothing.  `Abandoned`
is telephony's word for a caller who hangs up before an answer, and
`Local.ABANDONED` is the same for a dialed call its client rejected.
`REJECTED` was never produced and `RESTARTED` was never sent, so both
are gone.

**Each failure is reported one way (ER1, ER2).**  Several reasons sat
under two statuses, or were both a status and a `Local` reason.  The
rule is now one of time: a request that is refused makes nothing and is
a status, and something that existed and ended has a reason.

**Nothing follows a goodbye (LC2).**  Data written after a `Disconnect`
is a client's mistake, and ends its stream, but the far end is owed the
orderly end it was promised.

**NET/ROM aliases (BN1).**  An alias in NODES must name one station, so
the identity's alias cannot be advertised by an endpoint, nor any alias
by an endpoint whose SSID is open.

**Configuration in any order (SI1, RT1).**  A station's programs start
in no particular order, so a route or an endpoint for a protocol not yet
running is taken, and takes effect when the protocol starts.

**When a shared link ends (DP8).**  The rule kept a link up once it had
carried a layer 3 frame, forever.  Layer 3 now uses a link only while a
circuit's traffic rides it or routing keeps it up.

**Labels.**  One letter and a number read as AX.25's T1 and N2, or as
layer 2, or as a page of the SDL, so every label has two letters.
