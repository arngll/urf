# The Packet API

Approved by the owner (urf-e5u, 2026-10-13; the decisions are in
12.1).  A sockets-like gRPC
interface to a packet radio protocol implementation: AX.25, NET/ROM, ROSE
and ARNGLL.  It replaced `service Packet` v0 and its rules, the
session interface, which are deleted (steps 17 and 18).  This
document governs the proto, and the two change together.

The interface is meant to be published: another group writing a
node, a BBS, an APRS client or a TNC emulator should be able to
implement a client or a server from this document and the proto
alone.  Sections 1 to 5 are the case for the change and the model.
Sections 6 to 9 are the interface.  Sections 10 to 12 are urf's
examples, migration, and what is decided and still open.

## 1. Problem

The owner (2026-10-13): the API "could be a lot more robust and
sockets-like", and the proto is "just too sloppy" to show to other
groups.  Specifically:

1. **Lifecycle and teardown are loose.**  A listener lives until a
   unary `Hangup` names its number.  A circuit ends four different
   ways, and they behave differently.  A dial in progress cannot be
   abandoned.  Several clients tear down every listener and circuit
   they hold on one failed accept.
2. **Errors mix layers.**  The same condition comes back as a gRPC
   status on one path and as an in-band `Failed` on another.  A
   reason enum collapses protocol outcomes that the operator acts on
   differently.  The reasons are protocol-neutral and lose what the
   protocol said, for example a ROSE clear's cause and diagnostic.
3. **Types are generic and tagged.**  `Address` is a oneof of a bare
   `Station`, an `X121` string and a TCP `Socket`, with a
   `Protocol` enum beside it saying how to read it.  A digipeater
   path has no has-been-repeated bits.  The monitor carries raw
   frame bytes plus a separate `FrameProtocol` tag.  Options such
   as `paclen` and `report_outstanding` sit on generic messages,
   with a rule that they are refused on every protocol but AX.25.
4. **It is not free of urf.**  The service carries telnet, SSH and
   SFTP listeners and terminal flags (`binary`, `local_echo`,
   `authenticated`), and ports name timberwolf's modem and channel.
   None of these are packet radio.
5. **It is far from sockets.**  There is no socket type (stream,
   sequenced packet, datagram, raw), no bind, no half-close, no
   abort, no per-socket options, and no link parameters.

The owner also directed (2026-10-13) that:

- addresses are protocol-specific messages carried in
  protocol-specific frames and requests, never a generic address
  with a kind tag;
- `oneof` is used wherever a socket or event can be one of several
  protocols, so each arm is fully typed.  The same rule covers
  options, errors, events and monitor frames;
- the proto is the parse boundary.  Invalid states are
  unrepresentable as far as protobuf allows, and every constraint
  protobuf cannot express is a normative rule written down here;
- a circuit is a server-side object, named by an opaque descriptor
  the implementation issues, and live until it is explicitly disconnected or
  reaped (5.1).

The owner's other decisions on the first draft are in 12.1.

## 2. Today's API and its clients

As they were on 2026-10-13, before v1; a record.

### 2.1 The service

`service Packet` (`proto/packet/proto/packet.proto:13-54`) has these
RPCs:

- `Listen` and `Hangup`, unary, to create and destroy a listener.
- `Accept` and `Dial`, bidirectional, one per circuit.
- `SendMsg`, unary, and `RecvMsg`, server-streaming, for datagrams.
- `Ports`, `Routes`, `Status` and `Monitor`, read-only.

Two programs serve it:

- packetd serves the radio protocols (`packetd/src/sessions.rs:1135`).
- stationd serves telnet and SSH listeners only
  (`stationd/src/terminals/mod.rs:369`).  Its other RPCs answer
  `Unimplemented`, and `Ports` answers an empty list.

### 2.2 Clients and what each relies on

| Client | RPCs | What it relies on |
|---|---|---|
| urf attachment (`urf/src/engine/mod.rs`, `circuit.rs`), used by ubbnode and ttylinkd | Ports, Listen, Accept, Dial, Hangup, SendMsg, RecvMsg, Monitor (frames only), Routes, Status | packetd's first message on a circuit is `Established` or `Failed`.  A circuit ends with `Close`; bare EOF means packetd failed (`circuit.rs:222-225`).  Status is a 30 s heartbeat (`mod.rs:805-810`).  It keeps 4 Accepts outstanding per listener (`mod.rs:88`).  It reconnects with backoff from 100 ms to 30 s (`mod.rs:568-589`) and re-Listens on every attachment. |
| ubbnode (`ubbnode/src/main.rs:296-354`) | Through the attachment: two of them, one to packetd and one to stationd | Dial for node CONNECT, chat and CONVERS links, relay, forwarding, ABTP and RHP.  SendMsg for beacons.  Routes for NODES and ROUTES.  Status for LINKS and the web pages.  Monitor for the monitor and MHEARD.  Ports, cached, for PORTS. |
| RHP (`ubbnode/src/rhp/handler.rs`) | Dial, through `Connector` | Opens AX.25 calls for WhatsPac.  `connect().await` runs inside the WebSocket loop (`handler.rs:155`), so one slow call stalls every other handle on that socket. |
| ttylinkd (`ttylinkd/src/main.rs:78-82`) | Listen, Accept, Hangup, and the attachment's Monitor, RecvMsg and Status | Inbound AX.25 talk sessions. |
| aprsd (`aprsd/src/main.rs:34-53`, `task.rs`) | Ports once, RecvMsg (AX.25 UI on its ports, PID 0xF0), SendMsg | Receives every UI frame on a port whatever its destination (APRS destinations are APxxxx).  Transmits UI with PID 0xF0. |
| kissemud (`kissemud/src/engine.rs`, `server.rs`) | Dial, SendMsg, Monitor (frames, one port) | It registers no listener: no remote station may connect to it (usrv-6so.240).  BUSY and REFUSED become the TNC's `*** BUSY`. |
| `packetd/src/bin/call.rs` | Dial, SendMsg, RecvMsg | Interactive test client.  Half-closes its request stream to hang up. |
| packetd and stationd tests | All | `packetd/tests/support/mod.rs:24-215`. |

No client asks Monitor for `heard`; only packetd's tests do
(`packetd/src/sessions/tests.rs:3493`).  MHEARD is derived from
frames.  No client sets `paclen` or `report_outstanding` on a Take.

## 3. What is wrong today

### 3.1 Lifecycle and teardown

- **A circuit has four endings, and they differ.**  `pump_into_link`
  (`packetd/src/sessions.rs:863-899`) handles them like this:
  - The client sends `Disconnect`: graceful.  packetd then holds
    the stream until the client ends it.
  - The client ends its request stream: graceful.
  - The request stream fails: returns without `disconnect()` (:894),
    so the link drops at once.
  - The client drops the response: the link ends when the session
    channel finds no reader.

  stationd's server treats a failed request stream as graceful
  (`stationd/src/terminals/mod.rs:312-328`).  The two servers of one
  interface disagree.
- **No half-close or abort is defined.**  "Disconnect" means drain
  then DISC.  There is no way to say "discard what is queued and go
  now" other than breaking the stream.
- **A Dial cannot be abandoned.**  `placed()` waits on the session's
  first message without watching the request stream
  (`sessions.rs:1604`).  A client that gives up during a two-minute
  AX.25 retry sequence still gets a link, which packetd then
  takes down.  The far end sees a connect and an immediate
  disconnect.
- **Listener lifetime is a number, not an object.**
  - `Hangup` by id is not idempotent: a second call answers
    `NotFound` (`sessions.rs:1189-1202`; stationd
    `terminals/mod.rs:388-399`).
  - Pending Accepts hold clones of the backlog receiver, so a caller
    already queued can still be taken after Hangup.  The code says
    they are refused (`packetd/src/listener.rs:376-377`).
  - The proto names the RPC for circuits (`Hangup`) while it closes
    listeners (`packet.proto:31-33`).
- **Advertisements are withdrawn by callsign.**  urf registers a
  NET/ROM and an INP3 listener on the same callsign with the same
  aliases (`urf/src/engine/mod.rs:312-327`).  Hanging up either one,
  or a late `connection_lost` from a previous connection
  (`sessions.rs:352-370`), withdraws an alias that a live listener
  still advertises.
- **Clients amplify one failure into a full restart.**
  - urf ends the whole attachment on any single Accept error
    (`urf/src/engine/mod.rs:702-704`), and when Monitor or RecvMsg
    ends (`mod.rs:733-747`).  Every listener is torn down and
    re-registered, and callers are refused in the meantime.
  - aprsd never resubscribes after RecvMsg ends
    (`aprsd/src/task.rs:287-294`), so APRS is deaf after a packetd
    restart.
  - Neither kissemud nor aprsd reconnects at all.
- **packetd restarts are invisible.**  Circuit ids restart at 1
  (the session interface's IdsNeverConfused).  The only liveness
  check is urf's 30 s Status poll.

### 3.2 Errors

- **The same condition is reported two ways.**  An Accept on a
  foreign listener is `Failed{NO_SUCH_LISTENER}` in-band
  (`sessions.rs:1217-1222`).  A listener closed under a waiting
  Accept is gRPC `Unavailable("listener closed")` (:1238), and a
  caller gone before Accept is also `Unavailable` (:1811-1820).
- **Reasons are not what the protocol said.**  `failure_of`
  (`sessions.rs:389-404`) maps:
  - a clean close before connect to `REFUSED`;
  - packetd's shutdown to `UNSPECIFIED` with a detail string.

  A ROSE clear's cause and diagnostic bytes are not carried at all.
  `CloseReason` has five values for every protocol (`packet.proto:271-278`).
- **Strings carry meaning.**  `detail` fields, the `Socket` address
  as `"host:port"` text, X.121 as a ten-digit string, and ports
  named by free text that clients must match exactly.
- **An unknown message after open closes the circuit.**  The urf
  reader treats `Outstanding` or a second `Failed` as "the engine
  reopened a circuit" (`urf/src/engine/circuit.rs:219-221`).

### 3.3 Backpressure

- **The circuit path is right in packetd.**
  - packetd to client: the up channel is `UP_CAPACITY` (8) plus two
    reserved slots (`packetd/src/session.rs:51,186`).  When it is
    full, the link leaves I frames unacknowledged, and the far end
    sees RNR.
  - Client to packetd: a bounded channel of `DOWN_CAPACITY` (8)
    (`session.rs:57`), behind a 16 KiB HTTP/2 stream window
    (`sessions.rs:75,1862-1866`).
- **It is not the API's.**  The window is a server setting, not a
  rule of the interface.  stationd sets none
  (`terminals/mod.rs:577-578`), and clients that dial with
  `urf::dial::dial` (kissemud, aprsd, `call`) take hyper's default.
- **Monitor and RecvMsg drop silently.**  Subscribers are
  `mpsc(64)` with `try_send`; a drop increments a metric and the
  client is never told (`packetd/src/subscribers.rs:23,84-86`).
- **Datagram sends block the caller's loop.**  aprsd awaits
  `SendMsg` inline with no timeout (`aprsd/src/task.rs:173-193`).

### 3.4 Types

- `Station { string callsign; uint32 ssid }`
  (`packet.proto:68-71`) serves as an AX.25 address, a NET/ROM
  node, a NET/ROM user, a ROSE calling station and a digipeater.
  The digipeater carries no H bit, so the monitor cannot say which
  hops a frame has taken.
- `Address` (`packet.proto:374-381`) and `Protocol` (:360-370) are
  the tag-plus-payload form the owner rejected.  A NET/ROM
  circuit's remote is a `Station`, and its user is a separate
  optional field on `Established`.
- `MonitoredFrame` (`packet.proto:578-588`) is raw bytes with
  `src`, `dst` and `via` copied out of them, plus a
  `FrameProtocol` tag.  Each client decodes the frame itself.
- INP3 appears as a protocol (`Inp3Listen`, `Inp3Endpoint`,
  `PROTOCOL_INP3`), but INP3 is a NET/ROM routing method.  Its
  circuits are NET/ROM circuits.
- `Status` reports every connection's listeners
  (`sessions.rs:1309-1329`), although the proto says "for this
  client" (`packet.proto:650`).

### 3.5 Distance from a socket model

| Sockets | Today |
|---|---|
| `socket(family, type)` | Implied by the first message's oneof arm.  There is no type. |
| `bind` | Only on listen, and not for datagrams. |
| `listen` / `accept` | Present.  Close is by id. |
| `connect` | Present.  It cannot be cancelled. |
| `shutdown(SHUT_WR)` | Exists only as the drain in `Disconnect`. |
| `close` / abortive close | No abort. |
| `setsockopt` | `paclen` on AX.25 only.  There are no timers, window or PID. |
| `getsockname` / `getpeername` | Only on `Established`. |
| `SO_ERROR`, typed errno | Collapsed reason enums. |
| `SOCK_DGRAM` | Two unrelated RPCs, and receive cannot bind to an address. |
| `SOCK_RAW` / packet socket | A monitor of raw bytes. |

## 4. What comparable APIs do

### 4.1 Linux AF_AX25, AF_NETROM, AF_ROSE

Kernel source: `/home/cross/reference/mod-orphan/net/{ax25,netrom,rose}`.

**Addresses**
- AX.25 uses `full_sockaddr_ax25`: a callsign plus up to 8
  digipeaters.  The device ("port") comes from `SO_BINDTODEVICE`,
  or from the first digipeater slot at bind
  (`af_ax25.c:1097-1172`).
- NET/ROM uses the same struct, with the user callsign in the
  digipeater slot (`af_netrom.c:584-608`).
- ROSE uses `sockaddr_rose`: a 10-digit X.121 address in BCD, a
  callsign, and up to 6 digipeaters (`include/uapi/linux/rose.h:50-64`).

**Socket types**
- AX.25 offers SEQPACKET (connected mode), DGRAM (UI frames) and RAW
  (`af_ax25.c:855-902`).  There is no STREAM.
- NET/ROM and ROSE offer SEQPACKET only.
- AX.25 SEQPACKET does not keep record boundaries above paclen for
  PID 0xF0: the record is cut into I frames with no marker
  (`ax25_out.c:138-191`).
- NET/ROM keeps record boundaries with the more-follows flag
  (`nr_out.c:37-67`).

**Accept**
- With no listener, or a full backlog, AX.25 answers DM
  (`ax25_in.c:342-345`).
- ROSE answers CLEAR with cause and diagnostic
  (`af_rose.c:1079-1083`).
- NET/ROM answers CONNACK with the choke flag (`af_netrom.c:964-972`).
- `ROSE_DEFER` holds a call unconfirmed until the application
  issues `SIOCRSACCEPT` (`af_rose.c:1111-1117,1441-1452`).  It is
  the only accept-before-confirm in the stack.

**Close**
- No family supports `shutdown()` (`af_ax25.c:1762-1766`;
  `sock_no_shutdown` for the others).
- `close()` discards unacknowledged data and sends DISC
  (`af_ax25.c:995-1089`).  SO_LINGER is ignored.

**Options**
- AX.25: `AX25_WINDOW`, `T1`, `T2`, `T3`, `N2`, `IDLE` (minutes),
  `BACKOFF`, `EXTSEQ`, `PIDINCL`, `IAMDIGI` and `PACLEN`, at level
  `SOL_AX25` (`af_ax25.c:555-812`).  Accepted sockets inherit them.
- NET/ROM: `T1`, `T2`, `T4`, `N2` and `IDLE`.
- ROSE: `DEFER`, `T1`, `T2`, `T3`, `HOLDBACK`, `IDLE` and `QBITINCL`.
- `SIOCAX25GETINFO` reports timers, state, sequence variables and
  queue lengths.

**Errors**
- AX.25: DM during connect gives ECONNREFUSED, DM while connected
  gives ECONNRESET, N2 exhausted gives ETIMEDOUT, and the device
  going down gives ENETUNREACH.
- A peer DISC is a clean EOF (`ax25_std_in.c:80-83,169`;
  `ax25_std_timer.c:126`).
- `recv` after close says only ENOTCONN.  The reason is read
  through `SO_ERROR`.
- ROSE keeps the clear cause and diagnostic for `SIOCRSGCAUSE`.

**Flow control**
- A full receive buffer sets own-receiver-busy and sends RNR
  (`ax25_in.c:144-147`).
- The busy condition is cleared by a heartbeat poll.

**Good for us**
- Typed, protocol-specific addresses with a digipeater path.
- Socket types by protocol mode.
- Per-socket link parameters inherited by accepted sockets.
- Link introspection.
- `ROSE_DEFER`.
- Refused, reset, timed out and unreachable kept apart.

**Bad for us**
- Reasons reachable only out of band.
- No half-close, and close loses data.
- SEQPACKET that is not.
- Unbound DGRAM sockets cannot receive UI to any destination, so
  APRS needs RAW and `CAP_NET_RAW`.
- Administrative ioctls mixed with per-socket ones.

### 4.2 LinBPQ's BPQ host API, AGWPE emulation and RHP

Source: `/home/cross/reference/linbpq`.

**BPQ host API**
- A global table of 64 streams (`cheaders.h:214`).
- Listening is an application bitmask (`SetAppl`,
  `CommonCode.c:2211`).  The first free matching stream is attached
  implicitly (`Cmd.c:824-878`), so an application cannot refuse a
  call before it is bound.
- `SessionControl` attaches the stream to the node's command
  interpreter (`CommonCode.c:1341-1408`).  The application then
  types `C port call` and parses the reply text.
- State is polled.  One "changed" bit collapses events
  (`CommonCode.c:1529-1566`), and there are no reason codes.
- `SendMsg` silently ignores frames over 256 bytes and refuses with
  "busy" from a global buffer pool, not per stream
  (`CommonCode.c:1636-1752`).
- `TXCount` and `RXCount` give per-stream queue depths
  (`CommonCode.c:1928-1979`).

**AGWPE emulation** (`AGWAPI.c`)
- Keys a session by port and both callsigns (`AGWAPI.c:1506-1521`),
  so one pair can have only one connection.
- Learns connect results by parsing node text (`AGWAPI.c:1569-1627`).
- Ignores the busy result on send.

**RHP** (`RHP.c`, G8PZT's Remote Host Protocol)
- JSON over WebSocket: handle, request id, server-pushed `recv`,
  `status` and `close`, and keepalive.
- `open` succeeds before the call does, and ignores `port` and
  `remote` (`RHP.c:346-439`).
- No flow control.  Handles are global and unchecked against the
  socket (`RHP.c:466-472`).
- ubbnode implements RHP for WhatsPac over its `Connector`
  (`ubbnode/src/rhp/`).

**Good for us**
- The "application" as a named service with a pool of listeners.
- Per-connection queue depths.
- `GetConnectionInfo`-style metadata.
- RHP's handles, async events and cleanup when the client
  disconnects.

**Bad for us**
- Polling.
- Lost events.
- Scraped text instead of errors.
- Global pools for backpressure.
- Unowned handles.
- Silent drops.

### 4.3 JNOS2

Source: `/home/cross/reference/jnos2/2.0q`.

**Sockets**
- Berkeley sockets renamed: `j2socket`, `j2bind`, `j2listen`,
  `j2connect`, `j2accept`, `j2shutdown`, `close_s`
  (`socket.h:242-270`).
- AF_AX25 offers STREAM (I frames) and DGRAM (UI).  AF_NETROM
  offers SEQPACKET (`socket.c:157-257`).

**Lifecycle**
- There is one AX.25 listener for the whole system (`Axi_sock`,
  `socket.c:468-472`).
- A server socket is cloned on the first data, not on connection
  (`socket.c:2391-2469`).
- An AX.25 connect to a peer that already has a link silently takes
  over that link (`socket.c:695-763`).
- `shutdown` for AX.25 and NET/ROM is a full disconnect.
  `disc_ax25` discards the transmit queue (`ax25user.c:170-178`).
- When a process dies, every socket it owns is aborted
  (`socket.c:2213-2227`).

**Errors**
- The disconnect reason is kept per socket (`up->errcodes`,
  `socket.c:2503,2554`).
- `recv` returns ENOTCONN, not EOF.

**Flow control and options**
- Receive-side flow control is right: a full queue sends RNR or
  chokes (`lapb.c:353-360`; `nr4user.c:161-165`).
- Non-blocking send queues the data and then returns EWOULDBLOCK
  (`socket.c:1611-1631`).
- There is no `setsockopt`.

**Good for us**
- One handle abstraction across protocols.
- Reader-driven RNR.
- Per-connection reason.
- Ownership-based cleanup.

**Bad for us**
- No half-close.
- Data lost on close.
- No EOF.
- One global listener.
- Silent link takeover.
- No options.

### 4.4 What the survey decides

1. **Protocol-specific socket addresses, as Linux has them.**
   Callsign plus digipeater path for AX.25, node plus user for
   NET/ROM, X.121 plus callsign for ROSE.
2. **Reasons arrive as events and are typed per protocol.**
   None of the three surveyed APIs gets this right.  The kernel's
   errno classes (refused, reset, timed out, unreachable) are the
   floor, and ROSE's cause and diagnostic are carried whole.
3. **Graceful close drains before disconnecting.**  None of the
   three does, and two lose data on close.  Abort is separate.
4. **Backpressure is the reader's.**  A client that stops reading
   causes RNR or a choke, as in JNOS2 and Linux.  It never comes
   from a global pool.
5. **Ownership ends with the owner.**  As in JNOS2's `freesock`,
   RHP's WebSocket close and BPQ's PID sweep, but by stated reaping
   rules (6.5).
6. **The application decides before the call is confirmed.**
   `ROSE_DEFER` offers this for ROSE alone, as an option.  BPQ's
   implicit attach is the opposite.  Here it is the only mode
   (6.7).
7. **Never succeed early.**  RHP's `open` succeeds before the call
   connects, and AGW announces DISCONNECTED before the link drops.

### 4.5 Node and interface callsigns

Where each system gets the callsigns it answers to, and what it does
with a call to one of them:

| | Linux | LinBPQ | JNOS2 |
|---|---|---|---|
| Where callsigns come from | Per device: an AX.25 port's address by SIOCSIFHWADDR (kissattach, `ifconfig hw ax25`; `drivers/net/hamradio/mkiss.c:343-349`); nr0's by nrattach (`net/netrom/nr_dev.c:98-117`); rose0's X.121 address by rsattach; one ROSE L2 callsign by SIOCRSSL2CALL (`net/rose/af_rose.c:1427-1434`).  No node callsign exists. | Configuration: NODECALL, NODEALIAS, NETROMCALL (default NODECALL), PORTCALL and PORTALIAS, APPLICATION lines with APPLCALL, APPLALIAS and APPLQUAL (`config.c:299-400,3160-3235`; `cMain.c:747-810`).  At run time only SetApplCall, SetApplAlias and SetApplQual (`Bpq32.c:3827-3880`). | Commands: `ax25 mycall`, `ax25 bbscall`, `ax25 ttycall`, `ax25 alias` (= `netrom alias`), `ifconfig linkaddress`, `netrom call` (`ax25cmd.c:236-262,1616-1710`; `nrcmd.c:919-950`; `iface.c:263-285`). |
| Which calls are "for us" | A device address, or a callsign on the listen list.  Bringing nr0 up adds its callsign on every port (`nr_dev.c:119-129`); SIOCRSSL2CALL adds the ROSE L2 callsign (`ax25_iface.c:101-187`). | NETROMCALL, port call and alias, NODECALL, NODEALIAS, then each APPLCALL and alias permitted on the port (`L2Code.c:400-489`). | The alias, the NET/ROM call on a NET/ROM port, the interface address, the BBS call, the TTY call (`ax25.c:836-891`). |
| SABM for none of them | Ignored; no DM (`ax25_in.c:372`). | Ignored, or digipeated if the next digipeater is one of ours (`L2Code.c:311-345,493-524`). | Ignored, or digipeated (`ax25.c:780-805,891-897`). |
| SABM for one of them, nothing listening | Accepted with no socket behind it (`ax25_in.c:375-410`). | UA and CTEXT; the first text frame starts the node prompt (`L2Code.c:1302ff`). | UA (`lapb.c:111-121`). |
| I frames on that link | By PID: 0xCF to NET/ROM, 0x01 to ROSE; text with no socket is acknowledged and dropped (`ax25_in.c:136-148`). | The first 0xCF frame makes the link an inter-node link for good, ends any user session on it, and text on it is then discarded (`L4Code.c:1394-1450`). | By PID: 0xCF to NET/ROM whatever the link; text starts a mailbox session on that same link (`lapb.c:670-690`; `socket.c:2404-2433`). |
| Inter-node links out | ROSE: from the L2 callsign, else the port's address (`net/rose/rose_link.c:96-126`).  NET/ROM: not surveyed. | From NETROMCALL (`L2Code.c:1868-1950`). | From the NET/ROM call (`nr3.c:219-225`). |
| NET/ROM alias | Userspace (netromd); the kernel holds none for itself. | NODEALIAS and APPLALIAS, in NODES. | `Nralias`, in NODES (`nr3.c:632,744`). |

What they share:
- Every callsign a station answers for comes from an explicit act of
  configuration.
- A frame for a callsign the station does not own is ignored, never
  answered with DM.
- Inter-node traffic is dispatched by PID, not by the callsign the
  link was made to.

They differ on text arriving on an inter-node link.  Linux drops it,
LinBPQ discards it once the link has carried NET/ROM, and JNOS2
serves it.  Section 6.11 follows JNOS2, as session-wiring.md
requires.

## 5. The model

### 5.1 Decided: server-side objects named by descriptors

The first draft recommended "a socket is a stream", where each
socket was one gRPC call and lived exactly as long as that call.
The owner ruled against it (2026-10-13):

> "Sockets" are an abstraction.  It seems axiomatic that we want
> something server side to identify the circuit, with an opaque
> descriptor of some kind handed to a client to represent the
> circuit server-side; whether that token survives a client
> reconnect is a separate decision, but I would imagine that a
> circuit would remain "live" until explicitly closed or reaped.
> That's what the "Disconnect" RPC is supposed to be.

The interface is therefore built on server-side objects:

- **client**: the program holding objects;
- **circuit**: a connected-mode AX.25 link, NET/ROM circuit or ROSE
  virtual call;
- **listener**: a held claim to answer calls to an address;
- **bind**: a held claim to a source address on a port, for
  datagrams and raw frames.

The implementation owns each object and hands its client an opaque
**descriptor** that names it.  Each object lives until its client
ends it explicitly or the implementation reaps it by the rules in 6.5.
Unary RPCs create and end objects.  Data and events flow on streams
that **attach** to a descriptor.  Ending a stream detaches; it does
not end the object.

Rejected:

- **Option A, a socket is a stream.**  It ties the circuit's
  lifetime to a gRPC call.  The owner wants the circuit to be the
  implementation's object, live until it is disconnected or reaped.
- **Option C, one multiplexed stream per client.**  This is the
  AGWPE and RHP shape.  It reimplements HTTP/2's per-stream flow
  control as in-band credits.  The session interface rejected it for
  head-of-line blocking between unrelated circuits.

### 5.2 What the descriptor model must keep

The robustness goals of the first draft stand.  Each is met here as
follows:

| Goal | How |
|---|---|
| Idempotent close | `Disconnect`, `Abort` and `Close` succeed on any genuine descriptor of the caller, whatever the object's state and even once it is forgotten (6.4). |
| No stale or forged names | Descriptors are unforgeable, never reused, and name their instance (6.1). |
| Typed errors | gRPC status with a typed `ErrorReason` for misuse (6.2).  Typed protocol outcomes as events. |
| Backpressure | One attachment per circuit, with HTTP/2 windows.  A detached circuit holds the far end in RNR or choke and loses nothing (6.6). |
| Restart detection | Every descriptor names its instance.  `Info.instance` and `STALE_INSTANCE` (6.10). |
| Owner gone | A client that no connection acts for is reaped after a grace period, and its objects with it (6.5). |

### 5.3 Decided: descriptors survive a reconnect for a grace period

A client is registered (6.3).  A connection acts for one client.
When a client's last connection is lost, the implementation keeps the
client and its objects for a **grace period**.  A new connection
that presents the client's descriptor within that period resumes
it, and its circuits are attached again.  When the grace period
ends, the client is reaped (6.5).  Whether descriptors survive a
reconnect is therefore one number: the grace period.  The rest of
the design is the same either way.

**Grace 0: descriptors do not survive.**
- Every object ends when its client's connection does, as
  the session interface had it ("No circuit resumption").
- Pro: the far end is never held in RNR by a client that is gone.
- Pro: there is no question of what was delivered across the gap.
- Con: a brief connection loss between a client and the implementation
  drops every caller, even though the client process and its
  session state are intact.  This includes an HTTP/2 GOAWAY, a
  proxy restart or a missed keepalive.

**Grace G (seconds to minutes): descriptors survive.**
- Pro: a client whose process lives through a connection loss
  re-registers, re-attaches and carries on.  Its callers see at
  most a pause, held in RNR or choke.
- Pro: a client that restarts and has persisted its client
  descriptor can recover its circuits, for example to tell each
  caller "the node restarted".
- Con: received data in flight on a lost attachment may have been
  acknowledged to the far end but not read by the client.  The
  implementation cannot replay it without keeping a copy.  This design
  counts bytes instead: the client says on attach how much it has
  read, and the implementation reports the exact shortfall as `Loss`
  (6.6, F6).  It does not replay.
- Con: writes in flight are reported the same way.  `Attached`
  says how many bytes the implementation has accepted, so the client can
  resend from there if it kept a copy.
- Con: for up to G, the far end is held busy by a client that may
  never return.

**Decided: a grace period** (owner, 2026-10-13).  It is configured
by the implementation, 30 s by default, and reported in
`RegisterReply.grace`.  Loss in the gap is reported exactly, by
counted bytes, and nothing is replayed.  The common failure is a
connection blip between two live processes, and losing every caller
to it is the worse outcome.  A process restart without a persisted
client descriptor costs the far end at most the grace period of busy
before an orderly disconnect.  An implementation configured with
grace 0 gives the old behaviour.

## 6. Rules of the interface

These are normative.  **The implementation** is any server of
`packet.v1`; packetd is urf's.  A **client** is a registered
program that holds objects (6.3).

### 6.1 Types and descriptors

**T1. Protocol-specific types.**  Each protocol has its own proto
package (`packet.v1.ax25`, `packet.v1.netrom`, `packet.v1.rose`,
`packet.v1.arngll`), with its own `Address`, request and event
messages (owner, 2026-10-13).  The prost names are `ax25::Address`,
`netrom::Address` and so on.  Where a request or event may be one of
several protocols, the field is a `oneof` whose arms are those
packages' messages.  No message carries a protocol tag beside
loosely typed fields.

**T2. Callsign.**  1 to 6 characters from `A`-`Z` and `0`-`9`.  A
client sends upper case.  An implementation folds lower case to upper on
receipt and always sends upper case.

**T3. SSID.**  0 to 15.

**T4. NET/ROM alias.**  1 to 6 bytes from the wire's alphabet, 0x20
to 0x7A, folded to upper case.  Trailing spaces are padding, not
part of the alias.

**T5. X.121 address.**  A DNIC of exactly 4 decimal digits and a
national number of exactly 6.  They are separate fields with no
separator.

**T6. HAM-64 address.**  1 to 12 characters from `A`-`Z`, `0`-`9`,
`/` and `-`, folded to upper case.  The empty string is not an
address.

**T7. AX.25 PID.**  0 to 255.  A circuit or a UI datagram may not
use a PID the implementation itself owns: 0x01 (ROSE), 0x08 (segmentation
fragment) or 0xCF (NET/ROM).  A raw frame (6.8) may use any PID.

**T8. Port name.**  1 to 32 characters from `A`-`Z`, `a`-`z`,
`0`-`9`, `-` and `_`.  Port names are case-sensitive.  `Ports` lists
them in the implementation's order.

**T9. Enums.**  Every enum's zero value is `*_UNSPECIFIED`.  An
implementation never sends it.  A request that leaves a required enum
unspecified is `INVALID_ARGUMENT`.  A client that reads zero or an
unknown value in an event treats the field as "not known to this
client".  It does not treat it as an error, so that an implementation can
add values without breaking clients.

**T10. Boundary validation.**  A message that violates T2 to T8, or
a range stated in the proto, is `INVALID_ARGUMENT`.  The status
carries a `google.rpc.BadRequest` naming the field path.  Inside
the implementation and the client, values are parsed types; nothing downstream
re-checks them.

**D1. Descriptors are typed.**  There is one message per kind:
`Client`, `Circuit`, `Listener` and `Bind`.  Each wraps opaque
bytes of at most 64, so a listener's descriptor cannot be passed
where a circuit's is expected.

**D2. Descriptors are unforgeable.**  An implementation issues descriptors
that a client cannot construct.  A MAC keyed by the implementation over an object
number is one way to do this.  A descriptor the implementation did not
issue, or that belongs to another client, is `NOT_FOUND`
(`UNKNOWN_DESCRIPTOR`).  The two cases are not told apart.

**D3. Descriptors are never reused** within an instance.  An
implementation can therefore tell "an object I issued and have since
forgotten" from "never issued".

**D4. Descriptors name their instance.**  A descriptor from another
instance is `FAILED_PRECONDITION` (`STALE_INSTANCE`), except
where 6.4 makes the operation succeed.

**D5. Numbers are not descriptors.**  Each object also has a
`number`, unique within the instance, for logs and the station's
`Objects` listing.  A number names nothing in a request.  Anyone may
see another client's numbers.  Only the owner holds the descriptor.

### 6.2 Errors

**E1. Two layers.**  A gRPC status reports misuse of the API.  Its
`google.rpc.ErrorInfo` has domain `packet.v1`.  Its `reason` is the
name of a `packet.v1.ErrorReason` value without the `ERROR_REASON_`
prefix:

| Status | Reasons |
|---|---|
| `INVALID_ARGUMENT` | `MALFORMED` (with `BadRequest`), `SOURCE_NOT_BOUND` |
| `FAILED_PRECONDITION` | `NOT_REGISTERED`, `STALE_INSTANCE`, `WRONG_STATE`, `HOLD_EXPIRED`, `NOT_ATTACHED_FIRST` |
| `NOT_FOUND` | `UNKNOWN_DESCRIPTOR` |
| `ALREADY_EXISTS` | `IN_USE` (6.9), `ALIAS_IN_USE` |
| `UNIMPLEMENTED` | `PROTOCOL_NOT_OFFERED`, `TYPE_NOT_OFFERED` |
| `RESOURCE_EXHAUSTED` | `NO_ROOM` |
| `UNAVAILABLE` | `STOPPING` |
| `ABORTED` | `REPLACED`: a newer `Attach`, `Calls` or `Datagram` for the same object took over (F2).  `CONFIGURATION_CHANGED` (6.11, I1) |

Everything the protocol or the radio network says is a typed event
on the circuit, never a status.

**E2. Typed outcomes per protocol.**  Connect failures, closes,
resets and losses are `oneof`s over protocol-specific messages
(section 8):

- AX.25: DM, retries exhausted, FRMR.
- NET/ROM: choke on CONNECT ACK, timeout.
- ROSE: the CLEAR's cause and diagnostic bytes.

The implementation's own conditions are a separate `Local` arm, so they are
never blamed on a station that was never asked.  They are: no
route, no such port, no room, already linked, aborted, idle,
owner gone, port down, stopping, hold expired, refused by
us, and listener closed.

**E3. No detail strings carry meaning.**  Events have no free-text
fields.  Text belongs in gRPC status messages and logs.

### 6.3 Clients

**C1. Register.**  A program calls `Register` before anything else.
It gets back a `Client` descriptor, the implementation's `instance` and the
grace period.  Every other RPC on a connection that has not
registered is `FAILED_PRECONDITION` (`NOT_REGISTERED`).

**C2. One client per connection.**  A connection acts for the
client it registered or resumed.  A program may hold several
clients on separate connections.  They are separate clients for
6.9.

**C3. Resume.**  `Register` with an existing `Client` descriptor
resumes that client on the new connection.  Its objects are kept,
and any connection that acted for it before stops doing so.  A
descriptor from another instance is `STALE_INSTANCE`, and the
program registers anew.

**C4. Unregister.**  `Unregister` reaps the client at once (6.5).
It is idempotent.

### 6.4 Circuits

A circuit is in one of five states:

| State | Means | Entered by |
|---|---|---|
| `CONNECTING` | Our call is placed and unanswered. | `Connect` |
| `HELD` | A far end's call is waiting for our answer (6.7). | An incoming call to a listener |
| `ESTABLISHED` | Data flows. | AX.25 UA received or sent; NET/ROM CONNECT ACK without choke, received or sent; ROSE CALL CONNECTED received or CALL ACCEPTED sent |
| `CLOSING` | An orderly disconnect is draining. | `Disconnect`, idle, owner gone, stopping |
| `CLOSED` | Over, with a typed cause. | Any end |

**L1. Connect.**  `Connect` returns a `Circuit` descriptor at once,
in `CONNECTING`.  The outcome is an event: `Established` or
`ConnectFailed`.  The implementation sends `Established` only when the
protocol has connected.

**L2. Disconnect (orderly).**
- On an `ESTABLISHED` circuit, the implementation:
  1. sends everything the client wrote before the `Disconnect`;
  2. waits for the far end to acknowledge it, bounded by the
     protocol's retries (AX.25 T1 x N2);
  3. disconnects (AX.25 DISC, NET/ROM DISCONNECT REQUEST, ROSE
     CLEAR REQUEST);
  4. goes on delivering what the far end sends until the protocol's
     disconnect completes.

  The circuit is then `CLOSED`, with the protocol's
  shutdown-complete cause.
- On a `CONNECTING` circuit, the call is abandoned as in L4.
- On a `HELD` circuit, it is a refusal (6.7).
- On `CLOSING` or `CLOSED`, it does nothing and succeeds.

None of AX.25, NET/ROM or ROSE has a protocol half-close.  An
orderly disconnect therefore ends the circuit after a drain; it is
not a one-way close.

**L3. Abort.**  The implementation discards what is queued and disconnects
at once:
- AX.25: DISC, without waiting for acknowledgment.
- NET/ROM: DISCONNECT REQUEST.
- ROSE: CLEAR REQUEST.

The circuit is `CLOSED` with `Local.ABORTED`.  On a `CLOSING`
circuit, `Abort` cuts the drain short.  On a `CLOSED` circuit it
does nothing and succeeds.

**L4. Abandon.**  `Disconnect` or `Abort` on a `CONNECTING` circuit
abandons the call.  The circuit is `CLOSED` at once, and what the
far end sees depends on the protocol:
- AX.25: the link follows AX.25 2.2 SDL C4.2, which requeues a
  disconnect request made while awaiting connection.  The SABM(E)
  retries go on.  If the far end answers with UA, the link comes
  up and is disconnected at once with DISC; a DM or N2 unanswered
  ends it without a link.  The far end may therefore see a
  completed connect followed by a disconnect.  This is the
  behaviour ukza-831.96.33 chose (owner, 2026-10-15), and
  `ax25_connected.tla` models it as `HangUpWhileAwaiting` and
  `PeerUaWhileHungUp`.
- NET/ROM: the implementation stops sending CONNECT REQUEST and
  closes the circuit.  A CONNECT ACK that arrives later names no
  circuit and is answered with a reset.
- ROSE: CLEAR REQUEST.

The client's side of the call ends at once in every protocol
(urf-e5u.5).

**L5. Ordered with data.**  `Disconnect` and `Abort` exist both as
unary RPCs and as messages on the circuit's attachment.  On the
attachment they are ordered after the data written before them.
The unary form applies after the data the implementation has already
accepted, so a client that writes on an attachment ends it on the
attachment too.

**L6. Idempotent.**  `Disconnect`, `Abort` and `Close` succeed on
any descriptor the caller genuinely holds, in any state.  This
includes one the implementation has forgotten (D3) and one from another
instance, since neither names anything live.  The reply says what
the implementation found: the state, `FORGOTTEN` or `STALE_INSTANCE`.

**L7. The cause is kept.**  A `CLOSED` circuit remains until its
`Closed` event has been delivered on an attachment and that
attachment has ended.  If that does not happen, it remains for the
implementation's retention period (`RegisterReply.retention`, default
5 min).  It is then forgotten.

**L8. Nothing after `Closed`.**  `Closed` is the last event on an
attachment, and the implementation then ends the stream `OK`.  Data the far
end sent before its disconnect, and that the implementation acknowledged,
is delivered before `Closed`.

**L9. Resets and losses are told.**  Every reset and every loss is
told before the `Closed` that follows it.  Several of the same kind
while the client has no room for the first collapse into one.

### 6.5 Reaping

The implementation ends an object without its client's request only for
these reasons.  Each reason is reported.

**Circuit, by the protocol**, to `CLOSED` with the protocol's
cause:
- the far end disconnects or clears: AX.25 DISC or DM, NET/ROM
  DISCONNECT REQUEST, ROSE CLEAR;
- retries are exhausted: AX.25 N2 polls unanswered, NET/ROM N2
  transmissions unacknowledged, ROSE T1 to T3;
- an FRMR the link cannot recover from.

**Circuit, by the implementation**, with `Local`:
- `PORT_DOWN`: the port beneath an AX.25 link failed.  This is
  abortive, since nothing can be sent.
- `IDLE`: no I frame or data in either direction for the circuit's
  `idle` option.  This is an orderly disconnect.  Unset takes the
  port's configured value, and 0 is off.  A circuit whose far end is
  held in RNR because nobody reads counts as idle.
- `OWNER_GONE`: the client was reaped.  This is an orderly
  disconnect: what the client wrote is delivered.
- `STOPPING`: orderly, bounded by the implementation's shutdown time.

**Held call**, to `CLOSED`:
- the hold expired (6.7, A4);
- its listener was closed (A6);
- the far end gave up: AX.25 DISC, NET/ROM DISCONNECT REQUEST, ROSE
  CLEAR.

**Forgotten circuit**: by L7.

**Listener and bind**: closed when their client is reaped, or the
implementation stops.

**Client**:
- `Unregister`;
- no connection has acted for it for the grace period (5.3).

Reaping a client ends its circuits (as `OWNER_GONE`), closes its
listeners (A6) and releases its binds.

There is no other reaping.  A circuit with `idle` 0, whose client
lives, lives until it is disconnected or the protocol ends it.

### 6.6 Attachments and flow control

**F1. Attach.**  `Attach` is a bidirectional call.  Its first
client message names a circuit and says how many bytes the client
has read from it before.  The implementation answers `Attached`, carrying:
- the state;
- the protocol's `Established` details, if established;
- how many bytes of the client's data the implementation has accepted.

Then come the events the client has not yet read, in order.  A
first message of any other kind is `FAILED_PRECONDITION`
(`NOT_ATTACHED_FIRST`).

**F2. One attachment.**  A circuit has at most one attachment.  A
new `Attach` from its client replaces the old one, which ends
`ABORTED` (`REPLACED`).  The same holds for a listener's `Calls`
and a bind's `Datagram`.  Writes on the old stream that the implementation had not
accepted are discarded.  `Attached.accepted` tells the client how
much was accepted.

**F3. Detaching is not disconnecting.**  When an attachment ends,
by cancellation, by half-close or with its connection, the circuit
is untouched.  The implementation keeps receiving into its window, then
holds the far end with AX.25 RNR or the NET/ROM choke flag.  It
never drops data.

**F4. Receive direction.**  A client that stops reading stops the
far end, as in F3.

**F5. Send direction.**  When the protocol's send window and the
implementation's queue are full, the implementation stops reading the attachment,
and the client's writes block on HTTP/2.

**F6. Counted bytes.**
- The implementation counts the bytes it has put on each circuit's
  attachments.
- On `Attach`, if the client's `read` count is less than that, the
  implementation reports `Loss{Local.DETACHED, bytes}` with the shortfall
  before any new data.
- `Attached.accepted` lets the client resend what the implementation did
  not take.

**F7. The window.**  Each end sets the HTTP/2 stream window it
receives into.  Neither end queues beyond it on the other's behalf,
beyond a fixed small count of messages the implementation publishes in
`Info.max_queued` (default 8).  The implementation's default window is
16 KiB.  A client should use the same order, since 1 MiB is over
two hours at 1200 baud queued where no session sees it.

**F8. Lossy streams say so.**  `Calls`, `Datagram` receive and
`Monitor` may drop when the client falls behind.  `Calls` drops
only `Refused` notices, never a held call.  Each drop is reported
in order as `Dropped{count}` before the next event delivered.

**F9. Liveness.**  Both ends send HTTP/2 keepalive pings, at the
interval `Info.keepalive` publishes (default 20 s, 10 s timeout).
A connection that misses one is lost.

### 6.7 Listeners and screening

Screening is the only mode (owner, 2026-10-13).  The implementation
confirms no incoming call until a client has accepted it.

**A1. Listen.**  `Listen` names an address, by protocol.  It returns
a `Listener` descriptor and holds that address under 6.9.
- An AX.25 listener may name ports.
- A NET/ROM listener names the aliases it advertises.

There is one NET/ROM listener per callsign, across the implementation.  An alias
is advertised for one callsign at a time, so a second
advertisement of it for another callsign is `ALREADY_EXISTS`
(`ALIAS_IN_USE`).

**A2. Hold.**  When a call arrives for an address with a live
listener, the implementation holds it unanswered and offers it on the
listener's `Calls` stream as a `HELD` circuit:
- AX.25: a SABM or SABME, with no UA sent.
- NET/ROM: a CONNECT REQUEST, with no CONNECT ACK sent.
- ROSE: a CALL REQUEST, with no CALL ACCEPTED sent.

The far end's own retransmissions of the same call (AX.25 SABM on
T1, NET/ROM CONNECT REQUEST on its timeout) are the same held call,
not new ones.

**A3. Accept and refuse.**
- `Accept(circuit, options)` answers the call: AX.25 UA (F equal to
  the P of the SABM being answered), NET/ROM CONNECT ACK, ROSE CALL
  ACCEPTED.  The circuit is then `ESTABLISHED`, and the reply
  carries the protocol's `Established`.
- `Refuse(circuit, reason)` answers: AX.25 DM, NET/ROM CONNECT ACK
  with the choke flag, ROSE CLEAR REQUEST with the client's cause
  and diagnostic.  The circuit is then `CLOSED` with
  `Local.REFUSED_BY_US`.

`Accept` or `Refuse` on a circuit that is not `HELD` is
`FAILED_PRECONDITION`.  The reason is `HOLD_EXPIRED` if the hold
ran out, `WRONG_STATE` otherwise.

**A4. Hold timeout.**  A held call that is neither accepted nor
refused within the listener's hold time is refused by the implementation.
The far end sees exactly what it would see if nobody listened:
- AX.25: DM.  A TNC shows `*** BUSY fm <call>`.
- NET/ROM: CONNECT ACK with the choke flag.  LinBPQ shows "Busy
  from".
- ROSE: CLEAR REQUEST with cause 0x05 (network congestion) and
  diagnostic 120, as Linux sends for no listener
  (`af_rose.c:1079-1083`).

The hold time is the listener's `hold` option.  The defaults are
AX.25 5 s, NET/ROM 30 s and ROSE 60 s (owner, 2026-10-13).  A
listener may ask for a longer hold, up to a maximum the
implementation is configured with.  A request beyond it is granted
the maximum, and `ListenReply.hold` says what was granted.
Each is shorter than a typical caller's retry span (AX.25 T1 x N2,
NET/ROM's connect timeout, ROSE T1 of 200 s in Linux).  A caller
therefore gets a refusal rather than giving up first.  An AX.25
caller retransmits its SABM during the hold, and the UA answers the
latest one.

**A5. No listener.**  A call for an address the implementation
answers for (6.11, S3) with no live listener is refused at once, as
in A4.  A call for an address it does not answer for is not its
business, and is ignored (6.11, S4).  A full backlog (`backlog` held calls)
refuses further calls the same way, and the `Calls` stream reports
`Refused` with the caller's typed addresses.

**A6. Closing a listener never drops a live connection** (owner,
on urf-e5u.2):
- `Close(listener)` refuses its held calls, as in A4.
- It never touches a circuit already accepted from it.
- It withdraws only the aliases this listener advertised.  Under A1
  no other listener advertises them.

An `Accept` that races the `Close` either wins, and the circuit
lives, or loses with `HOLD_EXPIRED`.

**A7. Calls stream.**  `Calls(listener)` delivers each held call
once, as `Held{circuit, caller}`.  A new `Calls` call from the same
client replaces the old one.  Held calls not yet accepted or
refused are offered again on it.  A hold that runs out reports
`Expired{circuit}`.

**A8. Overlap.**  Among AX.25 listeners, the most specific wins:
1. a named port before every port;
2. an address before a wildcard;
3. the earlier among equals.

A wildcard listener names no address and holds nothing under 6.9.
NET/ROM and ROSE listeners follow the same order, without ports.

**Relation to Linux's ROSE_DEFER.**  `ROSE_DEFER` is a per-socket
option.  With it set, a ROSE call is held in STATE_5 until the
application issues `SIOCRSACCEPT` (`af_rose.c:1111-1117,
1441-1452`).  Without it, which is the default, the kernel accepts
the call before `accept()` returns.  Linux has no such option for
AX.25 or NET/ROM: their calls are confirmed by the kernel before
the application sees them.  Here holding is the only mode, for
every protocol.  A client always decides, and a call nobody decides
on gets the same answer as a call nobody listens for.

### 6.8 Binds, datagrams and raw frames

**B1. Bind.**  `Bind` names a port and a source address, AX.25 or
ARNGLL.  It returns a `Bind` descriptor and holds that address on
that port under 6.9.

**B2. Datagram.**  `Datagram` attaches to a bind.  Its first message
names the bind and a receive filter: destination (any or one) and,
for AX.25, the PIDs.  On it the client:
- sends AX.25 UI frames or ARNGLL messages whose source is the
  bound address;
- sends raw AX.25 frames;
- receives the UI frames or ARNGLL messages the filter matches, on
  the bound port.

Ending a `Datagram` stream does not release the bind.

**B3. Raw frames.**  A raw frame is an `ax25.Frame`: any control
field, any PID, any digipeater H bits.  The bound address must be
the frame's source, or a digipeater in its path with H set (owner,
2026-10-13).  The second lets a client digipeat: it repeats another
station's frame with itself marked as having repeated it.  Any other
raw frame ends the stream `INVALID_ARGUMENT` (`SOURCE_NOT_BOUND`),
and the bind is kept.  The implementation sends it on the bound port as
given, with no link state.  A raw frame may therefore confuse a far
end's link.  That is the client's responsibility, as with Linux's
SOCK_RAW.

**B4. Sent.**  Each send carries a client sequence number, and the
implementation answers `Sent{sequence, outcome}` once the frame is handed to
the port.  For an ARNGLL send asking for an acknowledgment, the
answer comes once an acknowledgment arrives or the tries run out.
An acknowledgment that never came is `Sent` with `acknowledged`
false, not an error.

**B5. APRS.**  APRS is AX.25 UI frames, PID 0xF0, to a destination
such as `APZURF`, through a path such as `WIDE2-1`.  aprsd binds its
callsign and SSID on each APRS port and opens a `Datagram` stream
with any destination and PID 0xF0.  It sends `UiFrame`s and
receives every APRS frame on the port, whatever its destination.
It never needs raw frames.  Raw frames are for clients that build
frames themselves: a KISS pass-through, or a client digipeater
(B3).

### 6.9 Address in use

Any callsign may be used.  The implementation refuses only an address that
another client already holds (owner, 2026-10-13).

**U1. What is held.**
| Object | Holds |
|---|---|
| AX.25 bind | (port, address) |
| AX.25 listener | (port, address) for each named port, or for every port if none is named |
| AX.25 circuit | (port, local address), for its lifetime |
| NET/ROM listener | its callsign, across the implementation |
| ROSE listener | its (X.121 address, callsign) |
| ARNGLL bind | (port, address) |

A wildcard listener holds nothing.  A NET/ROM or ROSE circuit holds
nothing: its user callsign is a field of the protocol, not a source
address on a port.  The station identity (6.11) is no client's and
conflicts with nothing: a client listens on the node callsign to
serve the node, and binds it to send the node's beacons.

**U2. Conflict.**  A `Bind`, `Listen` or `Connect` that would hold
what a *different* client holds is `ALREADY_EXISTS` (`IN_USE`).  A
client may hold the same address many times: one listener and any
number of circuits and binds on it.  A wildcard listener is not
offered a call to an address that another client holds; that call
is refused as in A5.

**U3. Release.**  A hold ends with its object: a bind when it is
closed or reaped, a listener likewise, a circuit when it is
`CLOSED`.

### 6.10 Restarts

**R1. Instance.**  `Info.instance` and `RegisterReply.instance` are
16 random bytes chosen at each start of the implementation.  Every descriptor names
its instance (D4).

**R2. Restart of the implementation.**
- Every call fails `UNAVAILABLE`.
- On reconnect, `Register` with the old client descriptor is
  `STALE_INSTANCE`.
- The client registers anew.  Every object it held is gone, and its
  handles report `Closed{Local.RESTARTED}`.

**R3. Client restart.**  The old client is reaped after the grace
period (5.3), unless the program resumes it with a persisted
descriptor.

### 6.11 Station identity

The implementation knows no callsign of its own (owner,
2026-10-13).  Every address it answers for, sends from or relays
for comes from one of three operations:

| Operation | Gives it | Lasts |
|---|---|---|
| `Listen` | An address to answer calls to (6.7). | As long as the listener. |
| `Bind` | An address to send from and receive for, on a port (6.8). | As long as the bind. |
| `Configure` | The station's identity for its own protocol work: the NET/ROM node callsign and alias, the ROSE L2 callsign and X.121 addresses, the ARNGLL station address, and each port's callsign and digipeat addresses. | Until replaced, or until the implementation restarts. |
| `RouteAdd` | A static route: a NET/ROM neighbour, locked at a quality and probed by INP3 if asked, or a ROSE route to a neighbour for an address prefix (6.13). | Until removed, or until the implementation restarts. |

Until `Configure` is called, the implementation runs no NET/ROM or
ROSE, sends no NODES broadcast and repeats nothing.  A NET/ROM or
ROSE `Connect` before the identity names that node fails
`FAILED_PRECONDITION` (`NOT_CONFIGURED`); a `Listen` is taken, and
its advertisements reach NET/ROM when it starts.  Parameters that
name no address (ports, modems, timers, broadcast intervals, link
limits) are the implementation's own configuration, as a kernel's
protocol stack takes its interfaces' addresses and routes from
`ifconfig` and `route` (owner, 2026-10-16).  Its configuration file
holds no callsign, alias, X.121 address, HAM-64 address or route.

A port's callsign, when `Configure` names none for it, is the
NET/ROM node callsign, or else the ROSE L2 callsign.  A port with
no callsign sends no NODES and repeats nothing, since a repeater
puts its own callsign in the path.

A change to the NET/ROM part of the identity starts NET/ROM afresh:
its circuits end `Local(STOPPING)` and its learned routes are
forgotten, and the static routes stay.  A change to the ROSE part
does the same for ROSE.  A change to a port's part takes effect
from the next frame.

**I1. Configure is declarative.**  `Configure` takes the whole
identity and replaces the one in force.  Sending the same identity
again changes nothing.  The reply carries a `generation`, and a
request may name the generation it expects.  If another `Configure`
came between, the request fails `ABORTED`
(`CONFIGURATION_CHANGED`), so two writers cannot overwrite each
other unseen.  `Configuration` reads the identity in force.

**I2. The identity is the station's.**  It belongs to no client, is
not reaped with one, and does not conflict with any hold (6.9).

**I3. Dispatching a SABM or SABME**, by its destination, in this
order:

- **S1. A layer 3 link.**  The destination is the configured NET/ROM
  node callsign or ROSE L2 callsign, and the caller is a neighbour:
  a static route's (6.13), or learned from NODES or INP3.  The
  implementation answers UA itself, without holding the call.  The
  link is its own, for layer 3, as Linux's listen list makes such a
  link the kernel's.
- **S2. A listener.**  A live listener matches the destination (A8).
  The call is held and offered (A2).
- **S3. Answered for, with no listener.**  The destination is one
  the implementation answers for: in the identity, held by a bind,
  or matched by a listener on another port.  The call is refused at
  once (A5).
- **S4. Anything else is not ours.**  The frame is ignored, unless
  its next unrepeated digipeater is a digipeat address configured
  for that port, in which case it is repeated.  No DM is sent, as in
  Linux, LinBPQ and JNOS2: on a shared channel, most calls are
  between other stations.

**I4. I frames are dispatched by PID on every link**, as in Linux and
JNOS2:
- 0xCF goes to NET/ROM and 0x01 to ROSE, whoever accepted the link.
- 0x08 segments are reassembled first.
- Any other PID goes to the link's text circuit.

A link carries at most one text circuit and any number of layer 3
circuits.  session-wiring.md requires this, and NET/ROM's choke
flag exists for it.

**I5. Text on a layer 3 link.**  A link accepted under S1 has no text
circuit.  The first I frame with a text PID is offered to the
AX.25 listener on that callsign, if there is one, as a held circuit
that rides the link (`ax25.Caller.on_layer3_link`):
- `Accept` sends nothing on the air, since the link is up.
- `Refuse`, the hold timeout, or no listener discard the text, and
  `ObjectsReply.text_on_layer3_links` counts the pieces and bytes
  discarded.  The link stays up for layer 3, and the next text on it
  is offered again.

**I6. Layer 3 on a text link.**  NET/ROM or ROSE frames that arrive
on a link accepted under S2 go to layer 3.  The text circuit is
untouched.  LinBPQ instead ends the user's session the first time
NET/ROM appears on its link.

**I7. A shared link ends when nothing uses it.**  A text circuit that
ends by `Disconnect` while layer 3 still uses its link closes as
`ax25.Closed.SHUTDOWN` once its data is acknowledged, and no DISC is
sent; one that is aborted, or whose client goes, leaves it without
DISC as well.  Layer 3 uses a link accepted under S1, and a link that
NET/ROM or ROSE placed or has carried a frame on.  The implementation
sends DISC when neither a text circuit nor layer 3 uses the link.  A
far end's DISC or DM ends the text circuit and every layer 3 circuit
on the link.

**I8. Links out.**  The implementation's own links to neighbours,
and the NET/ROM and ROSE frames it originates, are from the
configured node callsign and ROSE L2 callsign.

### 6.12 The circuit, checked

[circuit_lifecycle.tla](/docs/stationd/formal/circuit_lifecycle.tla)
specifies one circuit of this interface, from a `Connect` or a held
call to `CLOSED`, across the client, the implementation and the far
station (owner, 2026-10-15: revised in place from the old
interface's model).  `tools/tla.sh` checks it.  The specification
holds no prose; this section is its explanation, and the two change
together.

Data is counted, not named.  The client writes whole pieces, which
the implementation accepts at once (`written`), and the far end
acknowledges them in order (`farGot`).  What the far end sends waits
in the implementation, at most `Window` pieces of it (`buf`), until
an attachment has room for it; the attachment is a queue of
`UpCap` events (`established`, `data`, `loss`, `closed`).  An
attachment that ends takes the data on it with it; that count is
what the next `Attach` reports as `Loss{DETACHED}` (F6).  The
client's connection may be lost and resumed, or the grace period may
end and the client be reaped (6.5); detaching and connection losses
together are bounded by `MaxDetach`.  An abandoned AX.25 connect
follows C4.2 (L4): the link goes on asking, and DISC answers a UA.

What it holds to:

* **AnswersAfterAccept** (A2, A3).  No UA goes to a held call before
  a client accepts it.
* **AnsweredOnce** (A3, A4).  A held call is answered once: accepted,
  or refused by the client, the hold timeout or the owner's reaping.
* **GoodbyeLosesNothing** (L2, 6.5).  A circuit closed by an orderly
  disconnect, the client's own or its owner's reaping, has had
  everything the client wrote acknowledged by the far end.
* **NothingLostUnsaid** (F3, F4, F6).  A client that reads `Closed`
  has read everything the far end sent, or been told by `Loss`
  exactly how much it missed.
* **ClosedIsLast** (L8).  Nothing follows `Closed` on an attachment.
* **NeverEstablishedOnceAbandoned** (L4).  A client that abandoned a
  connect never reads `Established`.
* **CauseKept** (L6, L7).  Once `CLOSED`, a circuit's cause does not
  change; `Disconnect` and `Abort` then do nothing.
* **OwnerGoneEnds**, under fairness for the timers: once its client
  is reaped, every circuit closes and its link comes down.

`circuit_lifecycle.cfg` holds every invariant and
`circuit_lifecycle_liveness.cfg` holds OwnerGoneEnds.  Each other
configuration changes one thing and must violate what the manifest
names:

| Configuration | Changes | Violates |
|---|---|---|
| `answer_first` | UA on arrival, as packetd does today (step 9) | AnswersAfterAccept |
| `accept_after_expiry` | the hold timeout answers DM but leaves the call held | AnsweredOnce |
| `disc_undrained` | DISC before the client's data is acknowledged | GoodbyeLosesNothing |
| `reap_aborts` | reaping an owner aborts its circuits | GoodbyeLosesNothing |
| `abandon_late` | `Established` is told after an abandon, when the UA comes | NeverEstablishedOnceAbandoned |
| `silent_detach` | `Attach` reports no loss | NothingLostUnsaid |
| `overrun` | the far end is not held when the window is full | NothingLostUnsaid |
| `data_after_closed` | data delivered after `Closed` | ClosedIsLast |
| `abort_rewrites_cause` | `Abort` on a `CLOSED` circuit sets its cause | CauseKept |
| `unreaped` | reaping a client leaves its circuits | OwnerGoneEnds |

### 6.13 Routes

Static routes are the station's, as the identity is (I2): no client
owns them, they are not reaped, and they last until removed or until
the implementation restarts.  The program that sets the identity
sets them, from its own configuration.

**RT1. A static route is named by what it routes over.**
- A NET/ROM route is a neighbour on a port.  It locks the neighbour
  at its quality, as LinBPQ's ROUTES and JNOS2's `netrom route add`
  do, and with `inp3` the implementation places a link to the
  neighbour at once and measures it by INP3.
- A ROSE route is an address prefix, a count of significant digits
  and a neighbour on a port.  The routes for one prefix are tried in
  the order they were added, as W2VY's switch tries its
  alternatives.

**RT2. `RouteAdd` is idempotent.**  Adding a route that is there
already changes its quality or its INP3 flag, and nothing else.

**RT3. `RouteRemove` removes a static route, or forgets a learned
NET/ROM destination.**  A route that is not there fails `NOT_FOUND`
(`ROUTE_NOT_FOUND`).  A forgotten destination is learned again from
the next NODES or RIF that names it.

**RT4. `RouteStat` reads the tables.**  The NET/ROM destinations,
learned or static, the neighbours, with which are locked, and the
ROSE routes.

**RT5. Routes survive a change of identity.**  A static NET/ROM
route added before NET/ROM runs takes effect when `Configure` names
the node.  A route over a port the implementation does not have
fails `INVALID_ARGUMENT`, and one for a protocol it does not run
(no `netrom` or `rose` section in its own configuration) fails
`FAILED_PRECONDITION` (`PROTOCOL_NOT_OFFERED`).

### 6.14 A station with no node

A pure digipeater, a NET/ROM or ROSE switch, or an ARNGLL relay
needs no program but packetd: no session daemon and no application.
`packetctl` is that program's other half.  It reads the station's
identity and static routes from a KDL file of its own, applies them
with `Configure` and the `Route*` RPCs, and exits:

- `packetctl apply` sends `Configure` with the whole identity and
  makes the static routes the file's: it adds those it lists and
  removes the static routes it does not.
- `packetctl --check` reads the file and prints what it would apply.
- `packetctl identity` prints the identity in force (`Configuration`).
- `packetctl routes` prints the tables (`RouteStat`).
- `packetctl route add` and `packetctl route remove` change one
  route.

A station's start-up runs packetd, then `packetctl apply`.  On a
full node the station daemon applies the same identity and routes
from the station configuration, by the same `urf::packet`
operations, so the station has one source of its identity;
until it does, the full node runs `packetctl apply` too.

## 7. The service

```proto
// SPDX-License-Identifier: ISC
syntax = "proto3";
package packet.v1;

import "google/protobuf/duration.proto";
import "google/protobuf/timestamp.proto";
import "packet/v1/ax25.proto";
import "packet/v1/netrom.proto";
import "packet/v1/rose.proto";
import "packet/v1/arngll.proto";

service Packet {
  // Clients (6.3)
  rpc Register   (RegisterRequest)   returns (RegisterReply);
  rpc Unregister (UnregisterRequest) returns (UnregisterReply);

  // Circuits (6.4)
  rpc Connect    (ConnectRequest)    returns (ConnectReply);
  rpc Attach     (stream AttachUp)   returns (stream CircuitEvent);
  rpc SetOptions (SetOptionsRequest) returns (SetOptionsReply);
  rpc Disconnect (DisconnectRequest) returns (DisconnectReply);
  rpc Abort      (AbortRequest)      returns (AbortReply);

  // Listeners (6.7)
  rpc Listen (ListenRequest) returns (ListenReply);
  rpc Calls  (CallsRequest)  returns (stream CallsEvent);
  rpc Accept (AcceptRequest) returns (AcceptReply);
  rpc Refuse (RefuseRequest) returns (RefuseReply);

  // Binds (6.8)
  rpc Bind     (BindRequest)       returns (BindReply);
  rpc Datagram (stream DatagramUp) returns (stream DatagramEvent);

  // Listeners and binds
  rpc Close (CloseRequest) returns (CloseReply);

  // Watching
  rpc Monitor (MonitorRequest) returns (stream MonitorEvent);
}

service Station {
  rpc Configure     (ConfigureRequest)     returns (ConfigureReply);  // 6.11
  rpc Configuration (ConfigurationRequest) returns (ConfigureReply);
  rpc Info    (InfoRequest)    returns (InfoReply);
  rpc Ports   (PortsRequest)   returns (PortsReply);
  rpc RouteAdd    (RouteAddRequest)    returns (RouteAddReply);     // 6.13
  rpc RouteRemove (RouteRemoveRequest) returns (RouteRemoveReply);
  rpc RouteStat   (RouteStatRequest)   returns (RouteStatReply);
  rpc Objects (ObjectsRequest) returns (ObjectsReply);
}

// ---- Descriptors (6.1) ----------------------------------------------

message Client   { bytes descriptor = 1; }  // 1-64 bytes, opaque
message Circuit  { bytes descriptor = 1; }
message Listener { bytes descriptor = 1; }
message Bind     { bytes descriptor = 1; }

enum ErrorReason {                // google.rpc.ErrorInfo.reason (E1)
  ERROR_REASON_UNSPECIFIED = 0;
  ERROR_REASON_MALFORMED = 1;
  ERROR_REASON_SOURCE_NOT_BOUND = 2;
  ERROR_REASON_NOT_REGISTERED = 3;
  ERROR_REASON_STALE_INSTANCE = 4;
  ERROR_REASON_WRONG_STATE = 5;
  ERROR_REASON_HOLD_EXPIRED = 6;
  ERROR_REASON_NOT_ATTACHED_FIRST = 7;
  ERROR_REASON_UNKNOWN_DESCRIPTOR = 8;
  ERROR_REASON_IN_USE = 9;
  ERROR_REASON_ALIAS_IN_USE = 10;
  ERROR_REASON_PROTOCOL_NOT_OFFERED = 11;
  ERROR_REASON_TYPE_NOT_OFFERED = 12;
  ERROR_REASON_NO_ROOM = 13;
  ERROR_REASON_STOPPING = 14;
  ERROR_REASON_REPLACED = 15;
  ERROR_REASON_CONFIGURATION_CHANGED = 16;
  ERROR_REASON_ROUTE_NOT_FOUND = 17;
  ERROR_REASON_NOT_CONFIGURED = 18;
}

// ---- Clients --------------------------------------------------------

message RegisterRequest {
  optional Client resume = 1;     // C3
}

message RegisterReply {
  Client client = 1;
  bytes instance = 2;             // 16 bytes (R1)
  google.protobuf.Duration grace = 3;      // 5.3
  google.protobuf.Duration retention = 4;  // L7
  bool resumed = 5;
}

message UnregisterRequest { Client client = 1; }
message UnregisterReply {}

// ---- Circuits -------------------------------------------------------

// STREAM: data is a byte stream; message boundaries mean nothing.
// SEQPACKET: each data message is one record and arrives as one,
// kept whole by AX.25 v2.2 segmentation, NET/ROM more-follows or the
// X.25 M bit.  A record longer than the protocol can keep whole is
// INVALID_ARGUMENT.  AX.25 offers both; NET/ROM and ROSE offer
// SEQPACKET, and STREAM over them is SEQPACKET with boundaries
// ignored.
enum SocketType {
  SOCKET_TYPE_UNSPECIFIED = 0;
  SOCKET_TYPE_STREAM = 1;
  SOCKET_TYPE_SEQPACKET = 2;
}

enum State {
  STATE_UNSPECIFIED = 0;
  STATE_CONNECTING = 1;
  STATE_HELD = 2;
  STATE_ESTABLISHED = 3;
  STATE_CLOSING = 4;
  STATE_CLOSED = 5;
}

message ConnectRequest {
  SocketType type = 1;
  oneof protocol {
    ax25.Connect ax25 = 2;
    netrom.Connect netrom = 3;
    rose.Connect rose = 4;
  }
}

message ConnectReply {
  Circuit circuit = 1;            // CONNECTING (L1)
  uint64 number = 2;              // D5
}

message Options {
  oneof protocol {
    ax25.Options ax25 = 1;
    netrom.Options netrom = 2;
    rose.Options rose = 3;
  }
}

message SetOptionsRequest {
  Circuit circuit = 1;
  Options options = 2;
}

message SetOptionsReply {
  Options effective = 1;
}

// What the implementation found (L6).
message Found {
  oneof found {
    State state = 1;
    Forgotten forgotten = 2;
    StaleInstance stale_instance = 3;
  }
}

message Forgotten {}
message StaleInstance {}

message DisconnectRequest { Circuit circuit = 1; }
message DisconnectReply   { Found found = 1; }
message AbortRequest      { Circuit circuit = 1; }
message AbortReply        { Found found = 1; }

message Attach {
  Circuit circuit = 1;
  uint64 read = 2;                // bytes read from this circuit before (F6)
}

message Disconnect {}
message Abort {}

message AttachUp {
  oneof message {
    Attach attach = 1;            // first, and only first (F1)
    bytes data = 2;
    Options options = 3;
    Disconnect disconnect = 4;    // L5
    Abort abort = 5;              // L5
  }
}

message Attached {
  State state = 1;
  optional Established established = 2;
  uint64 accepted = 3;            // bytes of client data accepted (F6)
}

message Established {
  uint64 number = 1;
  oneof protocol {
    ax25.Established ax25 = 2;
    netrom.Established netrom = 3;
    rose.Established rose = 4;
  }
}

// What the implementation did or could not do, as opposed to what the far
// end said.
message Local {
  enum Reason {
    REASON_UNSPECIFIED = 0;
    REASON_NO_ROUTE = 1;
    REASON_NO_SUCH_PORT = 2;
    REASON_NO_ROOM = 3;
    REASON_ALREADY_LINKED = 4;    // the implementation already has that link, with a circuit on it
    REASON_ABORTED = 5;           // L3
    REASON_IDLE = 6;              // 6.5
    REASON_OWNER_GONE = 7;        // 6.5
    REASON_PORT_DOWN = 8;
    REASON_STOPPING = 9;
    REASON_HOLD_EXPIRED = 10;     // A4
    REASON_REFUSED_BY_US = 11;    // A3
    REASON_LISTENER_CLOSED = 12;  // A6
    REASON_DETACHED = 13;         // F6, in Loss only
    REASON_RESTARTED = 14;      // R2, client-side only
  }
  Reason reason = 1;
}

message ConnectFailed {
  oneof cause {
    Local local = 1;
    ax25.ConnectFailed ax25 = 2;
    netrom.ConnectFailed netrom = 3;
    rose.Cleared rose = 4;
  }
}

message Closed {
  oneof cause {
    Local local = 1;
    ax25.Closed ax25 = 2;
    netrom.Closed netrom = 3;
    rose.Cleared rose = 4;
  }
}

message Reset {
  oneof protocol {
    ax25.Reset ax25 = 1;
    rose.Reset rose = 2;
  }
}

message Loss {
  oneof cause {
    Local local = 1;              // DETACHED
    ax25.Loss ax25 = 2;
    netrom.Loss netrom = 3;
  }
  optional uint64 bytes = 4;      // known for DETACHED only
}

// Sent only when the circuit's options ask for it.  The latest counts
// replace any not yet read.
message Outstanding {
  oneof protocol {
    ax25.Outstanding ax25 = 1;
    netrom.Outstanding netrom = 2;
  }
}

message CircuitEvent {
  oneof event {
    Attached attached = 1;        // first (F1)
    Established established = 2;
    ConnectFailed connect_failed = 3;
    bytes data = 4;
    Reset reset = 5;
    Loss loss = 6;
    Outstanding outstanding = 7;
    Options options = 8;          // effective options after a change
    Closed closed = 9;            // last (L8)
  }
}

// ---- Listeners ------------------------------------------------------

message ListenRequest {
  SocketType type = 1;
  oneof protocol {
    ax25.Listen ax25 = 2;
    netrom.Listen netrom = 3;
    rose.Listen rose = 4;
  }
  optional uint32 backlog = 5;              // held calls, 1-1024
  optional google.protobuf.Duration hold = 6;  // A4, within the implementation's bounds
}

message ListenReply {
  Listener listener = 1;
  uint64 number = 2;
  uint32 backlog = 3;                       // as granted
  google.protobuf.Duration hold = 4;        // as granted
}

message Caller {
  oneof protocol {
    ax25.Caller ax25 = 1;
    netrom.Caller netrom = 2;
    rose.Caller rose = 3;
  }
}

message Held {
  Circuit circuit = 1;            // HELD
  uint64 number = 2;
  Caller caller = 3;
}

message Expired { Circuit circuit = 1; }
message Refused { Caller caller = 1; }
message Dropped { uint64 count = 1; }       // F8

message CallsRequest { Listener listener = 1; }

message CallsEvent {
  oneof event {
    Held held = 1;
    Expired expired = 2;
    Refused refused = 3;          // A5
    Dropped dropped = 4;          // of Refused notices only
  }
}

message AcceptRequest {
  Circuit circuit = 1;
  // Unset fields take the listener's options.  Must name the
  // listener's protocol.
  optional Options options = 2;
}

message AcceptReply {
  Established established = 1;
}

message RefuseRequest {
  Circuit circuit = 1;
  oneof protocol {
    ax25.Refuse ax25 = 2;
    netrom.Refuse netrom = 3;
    rose.Refuse rose = 4;
  }
}

message RefuseReply {}

// ---- Binds ----------------------------------------------------------

message BindRequest {
  string port = 1;                // T8
  oneof protocol {
    ax25.Address ax25 = 2;
    arngll.Address arngll = 3;
  }
}

message BindReply {
  Bind bind = 1;
  uint64 number = 2;
}

message DatagramOpen {
  Bind bind = 1;
  oneof filter {
    ax25.ReceiveFilter ax25 = 2;
    arngll.ReceiveFilter arngll = 3;
  }
}

message DatagramSend {
  uint64 sequence = 1;            // the client's, echoed in Sent
  oneof message {
    ax25.UiFrame ui = 2;          // source is the bound address
    ax25.Frame raw = 3;           // B3
    arngll.Send arngll = 4;
  }
}

message DatagramUp {
  oneof message {
    DatagramOpen open = 1;        // first
    DatagramSend send = 2;
  }
}

message Sent {
  uint64 sequence = 1;
  oneof protocol {
    ax25.Sent ax25 = 2;
    arngll.Sent arngll = 3;
  }
}

message Received {
  google.protobuf.Timestamp at = 1;
  oneof protocol {
    ax25.UiFrame ax25 = 2;
    arngll.Received arngll = 3;
  }
}

message Opened {}

message DatagramEvent {
  oneof event {
    Opened opened = 1;            // first
    Received received = 2;
    Sent sent = 3;
    Dropped dropped = 4;
  }
}

// ---- Close ----------------------------------------------------------

message CloseRequest {
  oneof object {
    Listener listener = 1;
    Bind bind = 2;
  }
}

message CloseReply {
  Found found = 1;                // L6
}

// ---- Monitor --------------------------------------------------------

enum Direction {
  DIRECTION_UNSPECIFIED = 0;
  DIRECTION_RECEIVED = 1;
  DIRECTION_TRANSMITTED = 2;
}

message MonitorRequest {
  bool heard = 1;                 // report stations heard
  bool frames = 2;                // report frames
  repeated string ports = 3;      // empty: every port
  oneof filter {                  // unset: every frame
    ax25.MonitorFilter ax25 = 4;
    arngll.MonitorFilter arngll = 5;
  }
}

message Observed {
  string port = 1;
  google.protobuf.Timestamp at = 2;
  Direction direction = 3;
  bytes raw = 4;                  // the frame as on the air, without FCS
  oneof frame {
    ax25.Frame ax25 = 5;
    arngll.Frame arngll = 6;
    Undecodable undecodable = 7;
  }
  // An AX.25 I or UI frame's information field, decoded by its PID.
  // Unset when the PID is none of these or the field did not decode.
  oneof layer3 {
    netrom.Packet netrom = 8;     // PID 0xCF
    rose.Packet rose = 9;         // PID 0x01
    Ip ip = 10;                   // PID 0xCC
    Arp arp = 11;                 // PID 0xCD
  }
}

message Undecodable {}

// An IPv4 datagram's header.  Addresses are the four octets in
// network order, read as one number.
message Ip {
  fixed32 src = 1;
  fixed32 dst = 2;
  uint32 protocol = 3;            // 1 ICMP, 6 TCP, 17 UDP
  uint32 length = 4;              // the datagram's total length
  Ports ports = 5;                // TCP and UDP, when the header holds them
}

message Ports {
  uint32 src = 1;
  uint32 dst = 2;
}

// An ARP packet for IPv4 over AX.25 (hardware type 3).
message Arp {
  uint32 operation = 1;           // 1 request, 2 reply
  ax25.Address sender_hardware = 2;
  fixed32 sender = 3;
  ax25.Address target_hardware = 4;   // unset when it is no callsign
  fixed32 target = 5;
}

// A station was heard: the source of a frame received, or a
// digipeater that repeated it.
message Heard {
  string port = 1;
  google.protobuf.Timestamp at = 2;
  oneof station {
    ax25.Address ax25 = 3;
    arngll.Address arngll = 4;
  }
  repeated ax25.Digipeater via = 6;   // the frame's path
}

message MonitorEvent {
  oneof event {
    Observed observed = 1;
    Heard heard = 2;
    Dropped dropped = 3;
  }
}

// ---- Station --------------------------------------------------------

// The station identity (6.11).  Each part unset runs none of it.
message ConfigureRequest {
  optional uint64 expected_generation = 1;   // I1
  optional netrom.Node netrom = 2;
  optional rose.Node rose = 3;
  optional arngll.Address arngll = 4;
  repeated PortIdentity ports = 5;
}

message PortIdentity {
  string port = 1;                           // T8
  repeated ax25.Address digipeat = 2;        // addresses repeated for (S4)
  optional ax25.Address callsign = 3;        // unset: the node's (6.11)
}

message ConfigurationRequest {}

message ConfigureReply {
  uint64 generation = 1;
  ConfigureRequest identity = 2;             // in force; expected_generation unset
}

message InfoRequest {}

message InfoReply {
  bytes instance = 1;             // R1
  string software = 2;            // product name and version, for logs
  bool ax25 = 3;                  // the protocols offered
  bool netrom = 4;
  bool rose = 5;
  bool arngll = 6;
  uint32 max_queued = 7;          // F7
  google.protobuf.Duration keepalive = 8;  // F9
}

message PortsRequest {}

message Port {
  string name = 1;                // T8
}

message PortsReply {
  repeated Port ports = 1;        // in the implementation's configured order
}

// Static routes and the tables (6.13).
message RouteAddRequest {
  oneof protocol {
    netrom.Route netrom = 1;
    rose.Route rose = 2;
  }
}

message RouteAddReply {}

message RouteRemoveRequest {
  oneof protocol {
    netrom.Route netrom = 1;    // by neighbour and port (RT1)
    netrom.Forget forget = 2;   // a learned destination (RT3)
    rose.Route rose = 3;        // by prefix, digits, neighbour and port
  }
}

message RouteRemoveReply {}

message RouteStatRequest {}

message RouteStatReply {
  repeated netrom.Destination destinations = 1;
  repeated netrom.Neighbour neighbours = 2;
  repeated rose.Route rose = 3;
}

message ObjectsRequest {}

// Netstat for the station: every object, any client's (D5).
message ObjectsReply {
  repeated ListenerStatus listeners = 1;
  repeated CircuitStatus circuits = 2;
  repeated BindStatus binds = 3;
  ax25.Discarded text_on_layer3_links = 4;
}

message ListenerStatus {
  uint64 number = 1;
  bool mine = 2;
  oneof protocol {
    ax25.Listen ax25 = 3;
    netrom.Listen netrom = 4;
    rose.Listen rose = 5;
  }
  uint32 backlog = 6;
  uint32 held = 7;
}

message CircuitStatus {
  uint64 number = 1;
  bool mine = 2;
  bool inbound = 3;
  bool attached = 4;
  State state = 5;
  google.protobuf.Timestamp opened = 6;
  oneof protocol {
    ax25.Established ax25 = 7;
    netrom.Established netrom = 8;
    rose.Established rose = 9;
  }
}

message BindStatus {
  uint64 number = 1;
  bool mine = 2;
  string port = 3;
  oneof protocol {
    ax25.Address ax25 = 4;
    arngll.Address arngll = 5;
  }
}
```

## 8. The protocol packages

### 8.1 AX.25

```proto
syntax = "proto3";
package packet.v1.ax25;

import "google/protobuf/duration.proto";

message Address {
  string callsign = 1;  // T2
  uint32 ssid = 2;      // T3
}

// A digipeater in a frame's path, and whether it has repeated the
// frame (the H bit).
message Digipeater {
  Address address = 1;
  bool repeated = 2;
}

enum Version {
  VERSION_UNSPECIFIED = 0;
  VERSION_2_0 = 1;      // SABM, modulo 8
  VERSION_2_2 = 2;      // SABME and XID, modulo 128 if the far end agrees
}

enum Modulus {
  MODULUS_UNSPECIFIED = 0;
  MODULUS_8 = 1;
  MODULUS_128 = 2;
}

// Link parameters.  Unset takes the port's configured value.
message Options {
  optional uint32 paclen = 1;      // 1-65535: longest piece of a write
  optional Version version = 2;    // the highest to attempt
  optional uint32 window = 3;      // k: 1-7 at modulo 8, 1-127 at 128
  optional uint32 n1 = 4;          // longest I field, 1-2048
  optional uint32 n2 = 5;          // retries, 1-31
  optional google.protobuf.Duration t1 = 6;    // 1 s-300 s
  optional google.protobuf.Duration t2 = 7;    // 0-T1
  optional google.protobuf.Duration t3 = 8;    // 0 = off
  optional google.protobuf.Duration idle = 9;  // 0 = off (6.5)
  optional uint32 pid = 10;        // T7; the circuit's PID, default 0xF0
  optional bool outstanding = 11;  // send Outstanding as counts change
}

// What a link settled on, by XID or by default.
message Effective {
  Version version = 1;
  Modulus modulus = 2;
  uint32 window = 3;
  uint32 n1 = 4;
  uint32 paclen = 5;
  uint32 pid = 6;
}

message Connect {
  Address destination = 1;
  Address source = 2;              // held under 6.9
  repeated Address via = 3;        // 0-8, in order; part of the address
  optional string port = 4;        // T8; unset lets the implementation choose
  Options options = 5;
}

message Listen {
  optional Address address = 1;    // unset: a wildcard (A8)
  repeated string ports = 2;       // empty: every port
  Options options = 3;             // inherited by accepted circuits
}

message Caller {
  Address remote = 1;
  Address local = 2;               // as dialled
  repeated Address via = 3;        // the reply path, already reversed
  string port = 4;
  Version version = 5;             // SABM: 2.0; SABME: 2.2
  bool on_layer3_link = 6;         // text on a layer 3 link (6.11, I5)
}

message Established {
  Address remote = 1;
  Address local = 2;
  repeated Address via = 3;
  string port = 4;
  Effective effective = 5;
}

message ConnectFailed {
  enum Reason {
    REASON_UNSPECIFIED = 0;
    REASON_REFUSED = 1;            // DM in answer to SABM(E)
    REASON_TIMED_OUT = 2;          // N2 SABM(E)s unanswered
    REASON_FRAME_REJECT = 3;       // FRMR during setup
  }
  Reason reason = 1;
}

message Closed {
  enum Reason {
    REASON_UNSPECIFIED = 0;
    REASON_DISCONNECTED = 1;       // the far end sent DISC
    REASON_RESET = 2;              // the far end sent DM while connected
    REASON_TIMED_OUT = 3;          // N2 polls unanswered
    REASON_FRAME_REJECT = 4;       // FRMR the link could not recover from
    REASON_SHUTDOWN = 5;           // our disconnect finished: UA to our DISC
    REASON_SHUTDOWN_UNACKNOWLEDGED = 6;  // our DISC went unanswered
  }
  Reason reason = 1;
}

message Reset {
  enum Reason {
    REASON_UNSPECIFIED = 0;
    REASON_REMOTE = 1;             // SABM(E) on a link that was up
    REASON_FRAME_REJECT = 2;       // FRMR, recovered by re-establishing
  }
  Reason reason = 1;
}

message Loss {
  enum Reason {
    REASON_UNSPECIFIED = 0;
    REASON_REASSEMBLY = 1;         // v2.2 segments that do not make a whole
    REASON_DECOMPRESSION = 2;      // a compressed batch did not inflate
    REASON_BOUND_EXCEEDED = 3;     // a batch inflated past the bound
    REASON_INTERLEAVED = 4;        // a compressed batch cut off
  }
  Reason reason = 1;
}

message Outstanding {
  uint32 unsent = 1;
  uint32 unacknowledged = 2;
  uint32 tries = 3;
}

message Discarded {
  uint64 count = 1;
  uint64 bytes = 2;
}

message Refuse {}                  // answered with DM

// ---- Datagrams and raw frames ----

message ReceiveFilter {
  optional Address destination = 1;  // unset: any destination
  repeated uint32 pids = 2;          // empty: 0xF0 only
}

message UiFrame {
  Address source = 1;              // on a send, the bound address
  Address destination = 2;
  repeated Digipeater via = 3;     // on a send, repeated is false
  uint32 pid = 4;                  // T7
  bool command = 5;                // C bits: command (true) or response
  bool poll = 6;                   // P/F bit
  bytes info = 7;
}

message Sent {}                    // handed to the port

// ---- Frames: the monitor, and raw sends ----

message MonitorFilter {
  repeated Address stations = 1;   // either end; empty: every station
  repeated uint32 pids = 2;        // empty: every PID
}

message Control {
  oneof kind {
    Information i = 1;
    Supervisory s = 2;
    Unnumbered u = 3;
  }
}

message Information {
  uint32 ns = 1;
  uint32 nr = 2;
  bool poll = 3;
}

message Supervisory {
  enum Kind {
    KIND_UNSPECIFIED = 0;
    KIND_RR = 1;
    KIND_RNR = 2;
    KIND_REJ = 3;
    KIND_SREJ = 4;
  }
  Kind kind = 1;
  uint32 nr = 2;
  bool poll_final = 3;
}

message Unnumbered {
  enum Kind {
    KIND_UNSPECIFIED = 0;
    KIND_SABM = 1;
    KIND_SABME = 2;
    KIND_DISC = 3;
    KIND_DM = 4;
    KIND_UA = 5;
    KIND_FRMR = 6;
    KIND_UI = 7;
    KIND_XID = 8;
    KIND_TEST = 9;
  }
  Kind kind = 1;
  bool poll_final = 2;
}

message Frame {
  Address destination = 1;
  Address source = 2;
  repeated Digipeater via = 3;
  bool command = 4;
  Control control = 5;
  Modulus modulus = 6;             // the numbering of I and S frames
  optional uint32 pid = 7;         // I and UI frames
  bytes info = 8;                  // the information field, if any
}
```

Rules that protobuf cannot express:
- `via` has at most 8 entries.
- On a `Connect`, each `via` address is a digipeater the operator
  chose.  It is not a route, and the implementation does not change it.
- `Options` values outside the stated ranges are `INVALID_ARGUMENT`.
  A `window` above 7 with `version` 2.0 is also `INVALID_ARGUMENT`.
- `Effective` is what the link settled on.  It may differ from what
  was asked: XID negotiates down, and a v2.0 far end refuses SABME.
- On a monitored frame, `modulus` is `MODULUS_UNSPECIFIED` when the
  implementation has no link to say which applies.  On a raw send it is
  required for I and S frames.
- A monitored frame whose control or address field does not decode
  is `Undecodable`, with `raw`.
- `ax25` does not import `netrom` or `rose`, since both import it.
  A monitored frame's decoded layer 3 is therefore `Observed.layer3`,
  beside the frame.
- `Observed.layer3` is what the implementation decoded, so a monitor
  renders it and reads no information field itself.  An `Ip` whose
  protocol is above 255, or whose length or ports are above 65535, is
  malformed, and so is an `Arp` whose operation is above 65535 or
  that has no `sender_hardware`.  An ARP packet decodes when
  its hardware type is AX.25 (3), its hardware addresses are seven
  octets and its protocol addresses four, as KA9Q NOS reads it; a
  target hardware address of zeros, as in a request, is no callsign.

### 8.2 NET/ROM

INP3 is a NET/ROM routing method, not an address family (owner,
2026-10-13).  There is one NET/ROM listener per callsign, and its
aliases are advertised by whichever routing the implementation runs.  A
route says how it was learned (`Destination.learned`).

```proto
syntax = "proto3";
package packet.v1.netrom;

import "google/protobuf/duration.proto";
import "packet/v1/ax25.proto";

// A NET/ROM transport endpoint: the node that carries it and the
// user it is for.
message Address {
  packet.v1.ax25.Address node = 1;
  packet.v1.ax25.Address user = 2;
}

message Alias {
  string alias = 1;  // T4
}

message Advertisement {
  Alias alias = 1;
  uint32 quality = 2;   // 1-255
}

// The NET/ROM node this station is (6.11).
message Node {
  packet.v1.ax25.Address callsign = 1;  // its links, origin and NODES
  optional Alias alias = 2;             // NODEALIAS; unset advertises none for itself
}

// A static route: a neighbour locked on a port (6.13, RT1).
message Route {
  packet.v1.ax25.Address neighbour = 1;
  string port = 2;
  uint32 quality = 3;   // 0-255; RouteRemove ignores it
  bool inp3 = 4;        // place a link and measure it by INP3
}

// A learned destination to forget (RT3).
message Forget {
  packet.v1.ax25.Address node = 1;
}

message Options {
  optional uint32 window = 1;                  // 1-127, proposed
  optional google.protobuf.Duration t1 = 2;    // transport timeout
  optional uint32 n2 = 3;                      // 1-31
  optional google.protobuf.Duration busy = 4;  // T4: wait after choke
  optional google.protobuf.Duration idle = 5;  // 0 = off
  optional bool outstanding = 6;
}

message Connect {
  packet.v1.ax25.Address destination = 1;  // the node called
  packet.v1.ax25.Address user = 2;         // the operator it is for
  Options options = 3;
}

message Listen {
  optional packet.v1.ax25.Address address = 1;  // unset: a wildcard
  repeated Advertisement advertise = 2;         // A1
  Options options = 3;
}

message Caller {
  Address remote = 1;                   // originating node and user
  packet.v1.ax25.Address local = 2;     // as dialled
  uint32 window = 3;                    // as proposed
}

message Established {
  Address remote = 1;
  Address local = 2;
  uint32 window = 3;    // as accepted
}

message ConnectFailed {
  enum Reason {
    REASON_UNSPECIFIED = 0;
    REASON_REFUSED = 1;   // CONNECT ACK with choke
    REASON_TIMED_OUT = 2; // N2 CONNECT REQUESTs unanswered
  }
  Reason reason = 1;
}

message Closed {
  enum Reason {
    REASON_UNSPECIFIED = 0;
    REASON_DISCONNECTED = 1;  // DISCONNECT REQUEST from the far end
    REASON_TIMED_OUT = 2;
    REASON_RESET = 3;         // the far end reset the circuit
    REASON_SHUTDOWN = 4;      // our disconnect finished
    REASON_SHUTDOWN_UNACKNOWLEDGED = 5;
  }
  Reason reason = 1;
}

message Loss {
  enum Reason {
    REASON_UNSPECIFIED = 0;
    REASON_REASSEMBLY = 1;    // more-follows fragments that do not make a whole
  }
  Reason reason = 1;
}

message Outstanding {
  uint32 unsent = 1;
  uint32 unacknowledged = 2;
  uint32 tries = 3;
  bool choked = 4;            // the far end has choked us
}

message Refuse {}             // CONNECT ACK with choke

// ---- Routes ----

message Destination {
  packet.v1.ax25.Address node = 1;
  Alias alias = 2;
  packet.v1.ax25.Address neighbour = 3;
  uint32 quality = 4;
  string port = 5;
  oneof learned {
    NodesRoute nodes = 6;
    Inp3Route inp3 = 7;
  }
}

message NodesRoute {
  uint32 obsolescence = 1;
}

message Inp3Route {
  uint32 hops = 1;
  google.protobuf.Duration trip = 2;
}

message Neighbour {
  packet.v1.ax25.Address node = 1;
  string port = 2;
  uint32 quality = 3;
  bool locked = 4;
  bool inp3 = 5;
}

// ---- Monitor ----

message Packet {
  packet.v1.ax25.Address origin = 1;
  packet.v1.ax25.Address destination = 2;
  uint32 ttl = 3;
  oneof body {
    Transport transport = 4;
    Nodes nodes = 5;            // a NODES broadcast
    bytes other = 6;            // a layer 3 payload not decoded
  }
}

message Transport {
  uint32 circuit_index = 1;
  uint32 circuit_id = 2;
  uint32 tx_sequence = 3;
  uint32 rx_sequence = 4;
  enum Opcode {
    OPCODE_UNSPECIFIED = 0;
    OPCODE_CONNECT_REQUEST = 1;
    OPCODE_CONNECT_ACK = 2;
    OPCODE_DISCONNECT_REQUEST = 3;
    OPCODE_DISCONNECT_ACK = 4;
    OPCODE_INFO = 5;
    OPCODE_INFO_ACK = 6;
    OPCODE_DATAGRAM = 7;
    OPCODE_RESET = 8;
  }
  Opcode opcode = 5;
  bool choke = 6;
  bool nak = 7;
  bool more = 8;
  bytes info = 9;
  oneof detail {
    ConnectRequest connect_request = 10;
    ConnectAck connect_ack = 11;
  }
}

message ConnectRequest {
  uint32 window = 1;
  packet.v1.ax25.Address user = 2;
  packet.v1.ax25.Address node = 3;
}

message ConnectAck {
  uint32 window = 1;
}

message Nodes {
  Alias sender = 1;
  repeated NodesEntry entries = 2;
}

message NodesEntry {
  packet.v1.ax25.Address node = 1;
  Alias alias = 2;
  packet.v1.ax25.Address neighbour = 3;
  uint32 quality = 4;
}
```

### 8.3 ROSE

```proto
syntax = "proto3";
package packet.v1.rose;

import "google/protobuf/duration.proto";
import "packet/v1/ax25.proto";

message Address {
  string dnic = 1;     // T5: 4 digits
  string number = 2;   // T5: 6 digits
}

// The ROSE node this station is (6.11).
message Node {
  packet.v1.ax25.Address callsign = 1;  // its L2 links (SIOCRSSL2CALL in Linux)
  repeated Address addresses = 2;       // the X.121 addresses it answers for
}

// A static route: calls for the prefix go to the neighbour (6.13, RT1).
message Route {
  Address prefix = 1;
  uint32 digits = 2;    // 0-10: how many of the prefix's digits match
  packet.v1.ax25.Address neighbour = 3;
  string port = 4;
}

// The calling or called station: the X.121 address and the callsign,
// as a ROSE CALL REQUEST's facilities carry them.
message Station {
  Address address = 1;
  packet.v1.ax25.Address callsign = 2;
}

message Options {
  optional google.protobuf.Duration t1 = 1;    // call request timeout
  optional google.protobuf.Duration t2 = 2;    // reset request timeout
  optional google.protobuf.Duration t3 = 3;    // clear request timeout
  optional google.protobuf.Duration idle = 4;  // 0 = off
  optional bool q_bit = 5;   // carry the Q bit as a leading byte
}

message Connect {
  Address destination = 1;
  // The callsign called at that address.  Unset calls the user's own.
  optional packet.v1.ax25.Address called = 2;
  packet.v1.ax25.Address user = 3;   // the operator the call is for
  repeated packet.v1.ax25.Address via = 4;  // digipeater facility, 0-6
  Options options = 5;
}

message Listen {
  optional Address address = 1;      // unset: every address
  optional packet.v1.ax25.Address callsign = 2;  // unset: any called station
  Options options = 3;
}

message Caller {
  Station remote = 1;
  Station local = 2;
  repeated packet.v1.ax25.Address via = 3;
}

message Established {
  Station remote = 1;
  Station local = 2;
  uint32 lci = 3;
}

// A CLEAR REQUEST or CLEAR INDICATION: ISO 8208's cause and
// diagnostic.
message Cleared {
  uint32 cause = 1;        // 0-255, ISO 8208 table 6
  uint32 diagnostic = 2;   // 0-255, ISO 8208 annex E
  bool local = 3;          // we cleared it: timeout or our disconnect
}

message Reset {
  uint32 cause = 1;
  uint32 diagnostic = 2;
}

message Refuse {
  uint32 cause = 1;        // sent in the CLEAR REQUEST
  uint32 diagnostic = 2;
}

message Packet {
  uint32 lci = 1;
  enum Type {
    TYPE_UNSPECIFIED = 0;
    TYPE_CALL_REQUEST = 1;
    TYPE_CALL_ACCEPTED = 2;
    TYPE_CLEAR_REQUEST = 3;
    TYPE_CLEAR_CONFIRMATION = 4;
    TYPE_DATA = 5;
    TYPE_RR = 6;
    TYPE_RNR = 7;
    TYPE_RESET_REQUEST = 8;
    TYPE_RESET_CONFIRMATION = 9;
    TYPE_RESTART_REQUEST = 10;
    TYPE_RESTART_CONFIRMATION = 11;
    TYPE_DIAGNOSTIC = 12;
  }
  Type type = 2;
  optional Station calling = 3;   // call request
  optional Station called = 4;
  optional Cleared cleared = 5;   // clear request
  bytes data = 6;
}
```

The cause and diagnostic are numbers, not enums.  They are ISO
8208's codes, and a client shows them or acts on them as that
standard defines them.  Copying the standard's tables into the proto
would leave two copies to keep in agreement.

### 8.4 ARNGLL

```proto
syntax = "proto3";
package packet.v1.arngll;

message Address {
  string address = 1;   // T6
}

message ReceiveFilter {
  optional Address destination = 1;     // unset: every destination
}

message Send {
  Address destination = 1;              // source is the bound address
  optional Address relay = 2;
  // Ask for a MAC-layer acknowledgment, resending until one comes.
  // Unset: ask from a single station, not from all stations.
  optional bool acknowledge = 3;
  bytes payload = 4;
}

message Sent {
  bool acknowledged = 1;
  uint32 tries = 2;
}

enum Direction {
  DIRECTION_UNSPECIFIED = 0;
  DIRECTION_TOWARD_RELAY = 1;
  DIRECTION_FROM_RELAY = 2;
}

message Received {
  Address source = 1;
  Address destination = 2;
  optional Address relay = 3;
  Direction direction = 4;    // set when relay is
  bytes payload = 5;
}

message MonitorFilter {
  repeated Address stations = 1;
}

message Frame {
  Address source = 1;
  Address destination = 2;
  optional Address relay = 3;
  Direction direction = 4;
  bool acknowledgment_requested = 5;
  bytes payload = 6;
}
```

## 9. The Rust client handle

Today `urf::engine` exposes `Attached` behind the `Connector` trait
(`urf/src/transport.rs:221-256`), and circuits are
`urf::circuit::Circuit`.  The new client, `urf::packet`, is a set of
handles.  Each wraps the channel to a task that owns the
corresponding object in packetd and its stream:

```rust
#[derive(Clone)]
pub struct Handle { /* command channel to the client task */ }

impl Handle {
    pub async fn register(address: &dial::Address) -> Result<Handle, Error>;
    pub fn instance(&self) -> Instance;
    pub async fn connect(&self, to: connect::Request) -> Result<Circuit, Error>;
    pub async fn listen(&self, on: listen::Request) -> Result<Listener, Error>;
    pub async fn bind(&self, to: bind::Request) -> Result<Bind, Error>;
    pub async fn monitor(&self, filter: monitor::Filter) -> Result<Monitor, Error>;
    pub async fn ports(&self) -> Result<Vec<Port>, Error>;
    pub async fn objects(&self) -> Result<Objects, Error>;
    // The station's identity and routes (6.11, 6.13), as v1 messages.
    pub async fn configure(&self, identity: v1::ConfigureRequest)
        -> Result<v1::ConfigureReply, Error>;
    pub async fn configuration(&self) -> Result<v1::ConfigureReply, Error>;
    pub async fn route_add(&self, route: v1::RouteAddRequest) -> Result<(), Error>;
    pub async fn route_remove(&self, route: v1::RouteRemoveRequest) -> Result<(), Error>;
    pub async fn route_stat(&self) -> Result<v1::RouteStatReply, Error>;
}

pub struct Circuit { /* task owning the descriptor and its attachment */ }

impl Circuit {
    pub async fn established(&mut self) -> Result<&Established, NotEstablished>;
    pub async fn send(&self, data: Bytes) -> Result<(), Closed>;   // F5
    pub async fn recv(&mut self) -> Event;  // Data | Reset | Loss | Outstanding | Closed
    pub async fn set(&self, options: Options) -> Result<Options, Closed>;
    pub async fn disconnect(self) -> Closed;   // L2, on the attachment (L5)
    pub async fn abort(self) -> Closed;        // L3
    pub fn split(self) -> (Writer, Reader);
}
// Drop disconnects (L2): RAII on the client, explicit on the wire.

pub struct Listener { /* task owning the descriptor and Calls */ }

impl Listener {
    pub async fn next(&mut self) -> Held;   // cancel-safe (A7)
}
// Drop closes the listener (A6).

pub struct Held { /* the HELD circuit and its caller */ }

impl Held {
    pub fn caller(&self) -> &Caller;
    pub async fn accept(self, options: Options) -> Result<Circuit, accept::Error>;
    pub async fn refuse(self, why: Refuse);
}
// Drop refuses.

pub struct Bind { /* task owning the descriptor and its Datagram stream */ }

impl Bind {
    pub async fn send(&self, frame: datagram::Send) -> Result<Sent, Error>;
    pub async fn recv(&mut self) -> datagram::Event;   // Received | Dropped
}
// Drop closes the bind.
```

- **Parsed types only.**  Requests, options and events are Rust enums
  over `ax25`, `netrom` and `rose`, holding urf's parsed types
  (`station::Id`, `netrom::Alias`, `rose::Address`, `port::Name`).
  The proto types never leave `urf::packet`, and conversion is
  `TryFrom` at the boundary (T10).
- **The connect outcome.**  `established()` says which of three
  things happened.  `NotEstablished::Failed` carries packetd's
  `ConnectFailed` with its typed reason: `Local`, `Ax25` (refused,
  timed out, frame reject), `Netrom` (refused, timed out) or ROSE's
  `Cleared` cause and diagnostic.  `NotEstablished::Closed` is a
  `Closed` that came before `Established`, with its cause: L1 allows
  only `Established` or `ConnectFailed`, so the client names it rather
  than folding it into a failure.  `NotEstablished::Malformed` is an
  answer that does not parse, such as a `ConnectFailed` with no cause
  or a reason this client does not know.  stationd's `Call` ends such
  a call `BUSY` for a refusal, `NO_ANSWER` for a timeout, `NO_ROUTE`
  for `Local.NO_ROUTE`, and `FAILED` otherwise (urf-e5u.20.1).
- **The client task.**  `Handle` owns registration.  It keeps the
  connection, resumes the client after a connection loss (C3), and
  tells every handle when it has.
  - Each `Circuit` re-attaches, passing its `read` count, and
    resends what `Attached.accepted` says was not taken, from a
    bounded copy of its last writes.
  - Each `Listener` re-opens `Calls`.
  - Each `Bind` re-opens `Datagram`.
  - A `Monitor` resubscribes.
- **packetd restarts.**  On `STALE_INSTANCE` the task registers anew.
  Each `Circuit` ends as `Closed::Restarted`.  Each `Listener` and
  `Bind` re-creates its object with the same request and keeps the
  same handle, so stationd, aprsd and kissemud see a log line and
  nothing else.  This fixes urf-e5u.1, .3 and .4 structurally.
- **Cancellation.**  `connect` returns a `Circuit` in `CONNECTING`,
  and dropping it abandons the call (L4).  RHP can open calls
  concurrently instead of awaiting one in its WebSocket loop.
- **No trait.**  A station holds one concrete
  `urf::packetd::Protocol`, which wraps `Option<Handle>`:
  `Protocol::none()` for a station with no packetd configured, whose
  calls, UI frames, routes and status fail `NotConfigured` and which
  offers no port, and `Protocol::attach` for one with packetd.  A
  test builds `Protocol::double` from `Scripted`, which answers calls
  from in-memory circuit pairs and records UI frames, so a
  simulation of two stations stays deterministic.  The `Connector`
  trait is gone (owner, 2026-10-16).
- **Two modules.**  `urf::packet` is the client alone: the handles,
  and the identity and routes a station configures packetd with,
  which the station configuration and packetctl's file both read.
  `urf::packetd` is the station's attachment over it: `Protocol`,
  its listeners, and `identity`, which derives the identity from the
  station configuration.  `urf::packet` sits below the station
  configuration and `urf::packetd` above it and the session
  interface, so neither closes a cycle (urf-5l8.17).

## 10. Worked examples

### 10.1 stationd: a node CONNECT over AX.25, with digipeaters

The operator types `C 2 W1AW VIA K1ABC` at the node prompt.

1. The node resolves port 2 to `port::Name("vhf")` and asks
   stationd for the call through station.v1 `Call`.
2. stationd calls `packet.connect(connect::Request::Ax25 { destination:
   w1aw, source: user.flipped(), via: vec![k1abc], port: Some(vhf),
   .. })`.
3. Wire:
   1. `Connect` returns a circuit descriptor in `CONNECTING`.
   2. The handle opens `Attach{circuit, read: 0}` and gets
      `Attached{CONNECTING}`.
   3. packetd sends SABM or SABME and gets UA.
   4. `CircuitEvent{established{ax25{..., effective{V2_2, MOD_128,
      window 32, n1 256}}}}` arrives.
4. The node relays bytes both ways.
5. W1AW sends DISC.  packetd delivers what it had acknowledged,
   then `closed{ax25{DISCONNECTED}}`.
6. If the operator aborts during step 3, the node drops the
   `Circuit`.  Its task sends `Disconnect` on the attachment, and
   the circuit is `CLOSED` at once.  The link goes on asking, as
   C4.2 has it: if W1AW answers UA, packetd sends DISC (L4).
7. If another client already holds `vhf` and the user's flipped
   call, `connect` fails `ALREADY_EXISTS` (`IN_USE`), and the node
   prints "in use".

### 10.2 stationd: answering NET/ROM, and a restart

At start, stationd sends `Configure` with its NET/ROM node (callsign
and alias, `netrom { id; alias "LEMHUB" }`), its ROSE node and its
digipeat addresses, and adds its static routes, from the station
configuration (6.14).  packetd begins NODES broadcasts, LEMHUB in
their header.  Then, for the node, stationd calls
`packet.listen(Netrom { address: node_call, advertise: [] })`.
packetd holds the callsign and returns `ListenReply{hold 30 s}`.

1. GB7XYZ sends a CONNECT REQUEST for user G4ABC.  packetd holds
   it and sends `Held{circuit, caller{netrom{remote{node GB7XYZ,
   user G4ABC}}}}` on `Calls`.
2. stationd's router resolves the service and calls `held.accept(..)`.
   packetd sends CONNECT ACK, and the circuit is `ESTABLISHED`;
   stationd spawns `ubbnode node` for the session.
3. If the router cannot serve G4ABC, it calls `held.refuse(..)`, and
   GB7XYZ gets CONNECT ACK with choke.  If stationd is too slow, the
   hold expires after 30 s with the same answer.
4. **Connection loss**, with a grace period (5.3).  If stationd's
   connection to packetd drops for 5 s, the circuit stays
   `ESTABLISHED`, and G4ABC is held choked.  The `Handle` task
   reconnects and resumes the client, and the circuit re-attaches.  If 300 bytes were in flight and lost,
   `Loss{DETACHED, 300}` arrives, and the session tells G4ABC.
5. **Process restart.**  If stationd itself restarts, the old client
   is reaped after the grace period.  Its circuits get an orderly
   disconnect as `OWNER_GONE`, and the new process listens again.
6. **packetd restart.**  If packetd restarts, the `Handle` task gets
   `STALE_INSTANCE`.  Every session reads `Closed::Restarted`, and
   the `Listener` handle listens again.

### 10.3 stationd: BBS forwarding over a typed failure

stationd's forward task connects to GB7ABC over NET/ROM.

- If the far node answers CONNECT ACK with choke, `established()`
  returns `NotEstablished::Failed(ConnectFailed::Netrom(Refused))`,
  and the forward log says "refused".
- If no route is known, it is `ConnectFailed::Local(NoRoute)`, and
  the task waits for a routes change rather than its next timer.

### 10.4 The ttylink operator port

```rust
let mut talk = packet.listen(listen::Request::Ax25 { address: Some(talk_call), ports: vec![], .. }).await?;
loop {
    let held = talk.next().await;
    let circuit = held.accept(Options::default()).await?;
    tokio::spawn(converse(circuit));
}
```

stationd answers at the ttylink address and relays each call to a
free slot of the operator port
([session-manager.md](../../stationd/design/session-manager.md) 4.8).
It keeps one `Listener` for its life.  A packetd restart is a log
line.

### 10.5 aprsd

```rust
let mut aprs = packet.bind(bind::Request::Ax25 { port: vhf, address: n7lem_10 }).await?;
```

The bind's `Datagram` filter is any destination, PID 0xF0.

- Each `Received` `UiFrame` is decoded as APRS.
- A beacon is `aprs.send(Send::Ui(UiFrame { destination: APZURF,
  via: [WIDE2-1], pid: 0xF0, info, .. }))`, which returns on `Sent`.
- If kissemud already holds N7LEM-10 on `vhf`, the bind fails
  `IN_USE`, and aprsd refuses to start with a message naming the
  address.
- After a packetd restart, the `Bind` handle binds again.  aprsd
  keeps hearing, and logs the gap as `Dropped`.

### 10.6 kissemud (TNC emulator)

- The TNC's `MYCALL` is an AX.25 `Listener` on that callsign and
  port, and a `Bind` on the same pair for unproto.  Both are held by
  kissemud's client.
- `AnswerAs` drops both handles, which closes them, and opens new
  ones.  Closing the old listener drops no circuit that is up (A6).
- An incoming call prints `*** CONNECTED to` only after
  `held.accept`.  Before then the caller has had no UA.
- `C W1AW` is `connect` with `STREAM`.
  - `ConnectFailed::Ax25(Refused)` prints `*** BUSY fm W1AW`.
  - `TimedOut` prints `*** retry count exceeded`.
  - `IN_USE` prints `*** callsign in use`.
- `PACLEN`, `MAXFRAME`, `FRACK` and `RETRY` set `ax25::Options`
  paclen, window, T1 and N2.  They apply to the next connect, and
  to a live circuit through `set` where the protocol allows.
- `MONITOR ON` is `packet.monitor(ports: [port], frames: true)`.
  The emulator formats from `ax25::Frame` instead of decoding
  bytes.
- `UNPROTO` text is `Send::Ui` on the bind.
- A KISS mode, if added, is `Send::Raw` on the same bind (B3).

### 10.7 RHP for WhatsPac

- `open` is `packet.connect(ax25)`.  The reply goes out with the
  circuit's number as the RHP handle once `established()` resolves,
  in a task per handle.  It is never awaited in the WebSocket loop.
- `close` is `circuit.disconnect()`.  The RHP `close` push follows
  `Closed`.
- `send` blocks on `Circuit::send`.  That is RHP's only
  backpressure.

### 10.8 `call`

```
call --sessions unix:/run/packetd.sock ax25 W1AW --via K1ABC --port vhf
```

`call` registers, connects, prints `Established.effective`, and
copies stdin and stdout.  On end of stdin it disconnects and prints
the `Closed` cause.  With `--raw`, it binds and sends one raw frame
given in hex.

### 10.9 Terminals

Telnet and SSH leave the published API (owner, 2026-10-13).
stationd terminates them, logs the caller in, and routes the session
as it routes a circuit from packetd, spawning the service's program
([session-manager.md](../../stationd/design/session-manager.md)); no
interface between programs carries them.  From urf-e5u.21 until
urf-5l8.4 (both 2026-10-16) they had one, `proto/terminal`
(`terminal.v1`), which stationd served and ubbnode consumed through
`urf::terminal`; both are deleted.

## 11. Migration

The owner replaced the staged plan below with a cutover (2026-10-16:
"Get rid of the old API now.  Just delete it.  Then fix everything to
build and work with the new API").  There were no users to keep
working, so nothing serves both interfaces: the old `service Packet`,
its messages and every conversion to them are gone, packetd serves
`packet.v1` alone, and every client moved to it at once.  Steps 1 to
5 landed as planned; steps 7 to 13 landed together as the cutover of
packetd, and 14 and 16 with the clients; 18 landed after them.  17
landed as `urf::packet::Protocol`.  The steps are
kept below as the record of what the plan was.

packetd serves `packet.v1` with these differences from sections 6 to 8,
each to be closed later:

- **A refusal's cause is packetd's own** (A5): a refused or expired
  ROSE call is cleared NUMBER BUSY whatever `Refuse` names.  A text
  frame on a link admitted for the network layer is still offered
  once the link is up.
- **A ROSE reset** is reported with cause and diagnostic 0, not the
  RESET REQUEST's own.
- **The monitor** decodes a ROSE REJECT as `TYPE_UNSPECIFIED`:
  `rose.Packet.Type` names no REJECT.
- **`SetOptions`**, and options on an attachment, change only an
  AX.25 circuit's paclen; anything else is `INVALID_ARGUMENT`.

1. **Approve this document.**
2. **Add the v1 protos** under `proto/packet/proto/packet/v1/`:
   `packet.proto`, `ax25.proto`, `netrom.proto`, `rose.proto` and
   `arngll.proto`.  Generate them beside the old ones.  No server or
   client yet.
3. **Conversions in urf.**  `TryFrom` between each v1 message and
   urf's parsed types, for T2 to T8.  Proptests of 1024 cases or
   more round-trip each pair, listed in `tools/proptests.json`.
4. **The circuit model.**  Revise `circuit_lifecycle.tla` for 6.4
   to 6.6:
   - the five states;
   - orderly and abortive disconnect;
   - abandon;
   - detach and re-attach with counted loss;
   - reaping of an owner gone;
   - holding and the hold timeout.

   Add a negative configuration for each rule.  This precedes any
   server code, since the model and the code must agree.
5. **packetd's object table.**  Clients, descriptors (D1 to D4),
   the address-in-use table (6.9) and reaping (6.5), with
   `Register`, `Unregister`, `Close`, `Info` and `Objects`.  No
   protocol yet.
6. **packetd's identity by `Configure`, its routes by `Route*`**
   (6.11, 6.13, 6.14).  The node callsign and alias, the
   HAM-64 address, port callsigns, digipeat aliases, the ROSE L2
   callsign and X.121 addresses, and the static NET/ROM and ROSE
   routes leave packetd's KDL configuration, with no fallback.
   Ports, modems, timers and limits stay.  This step also covers:
   - `Configure`, `Configuration`, `RouteAdd`, `RouteRemove` and
     `RouteStat`, which replaces `Routes`;
   - dispatch by S1 to S4, including ignoring calls that are not
     ours;
   - PID dispatch and shared links (I4 to I7);
   - `packetctl`, a pure-digipeater example station and its live
     test, and the testkit applying each station's identity and
     routes with `packetctl`.
7. **packetd serves `Monitor`**, with decoded `ax25::Frame`,
   `netrom::Packet` and `rose::Packet`, `heard`, and `Dropped`.
   Frame decoding moves out of `urf::monitor` into packetd.
8. **packetd serves `Bind` and `Datagram`**: AX.25 UI, raw frames
   and ARNGLL, with `Sent` and `Dropped`.
9. **packetd holds AX.25 calls.**  The switch and link thread hold a
   SABM or SABME unanswered for a listener, treat its
   retransmissions as the same call, and answer on accept, refusal
   or hold expiry (A2 to A5).  Today packetd sends UA first and
   offers after.
10. **packetd serves `Listen`, `Calls`, `Accept` and `Refuse` for
   AX.25.**
11. **packetd serves `Connect`, `Attach`, `SetOptions`, `Disconnect`
    and `Abort` for AX.25.**  This includes STREAM and SEQPACKET,
    `Effective`, typed outcomes, abandon, counted bytes, the
    keepalive, the stream window and `max_concurrent_streams`.
12. **NET/ROM on v1.**  INP3 as a routing method, one listener per
    callsign, aliases advertised for one callsign, and CONNECT
    REQUEST held.
13. **ROSE on v1.**  CALL REQUEST held, and `Cleared` with cause and
    diagnostic.
14. **The urf handle** (`urf::packet`, section 9): resume,
    re-attach, re-listen, rebind and resubscribe, with
    `Option<Handle>` in place of `Connector`.
15. **The terminal interface.**  stationd's telnet and SSH move
    from the packet API to `proto/terminal` (10.9), with its own
    design note, terminal-interface.md.  The urf handle offers its
    sessions to ubbnode's router.  Done (urf-e5u.21), and undone the
    same day by urf-5l8.4, which deleted the interface and its note.
16. **Clients move to the handle, one bead each:**
    - aprsd;
    - kissemud;
    - ttylinkd (deleted since, urf-5l8.12);
    - ubbnode's sessions and router;
    - ubbnode's RHP;
    - `call`.
17. **Remove the old API.**  Remove `service Packet` v0, its
    messages, `urf::engine`'s `Attached` and the `Connector` trait.
18. **Retire session-interface.md** (owner, 2026-10-13).
    - Move what still governs urf's own use (routing a circuit to a
      service, which callsign a placed link uses) to
      session-wiring.md.
    - Point every link to session-interface.md here or there.
    - Delete the file.
    - Update ax25-netrom-architecture.md's session boundary section.

## 12. Decided and open

### 12.1 Decided by the owner (2026-10-13)

| Question | Decision |
|---|---|
| Socket model | Server-side objects named by opaque descriptors; live until disconnected or reaped (5.1). |
| Reconnect | Descriptors survive for a grace period, configurable and 30 s by default; loss in the gap is reported exactly, with no replay (5.3). |
| Package naming | Per-protocol packages: `packet.v1.ax25.Address`. |
| Telnet and SSH | Leave the published API for `proto/terminal`, an interface between our programs that stationd serves (10.9).  Since urf-5l8.4 stationd answers them itself, and `proto/terminal` is deleted. |
| INP3 | A NET/ROM routing method; one NET/ROM listener per callsign (8.2). |
| AX.25 socket types | STREAM and SEQPACKET both in v1. |
| Screening | Always on; held until accepted or refused (6.7). |
| Hold times | AX.25 5 s, NET/ROM 30 s, ROSE 60 s; a listener may ask for longer, up to a configured maximum (A4). |
| Retention | A closed circuit's cause is kept 5 min (L7). |
| Raw transmit | In v1, after a bind on the port; the bound address is the source or a repeated digipeater (B3). |
| Source callsigns | Any callsign; refused only when another client holds it (6.9). |
| Station callsigns | The implementation knows none of its own; each comes from `Listen`, `Bind` or `Configure` (6.11). |
| Monitor `heard` | Kept. |
| Closing a listener | Never drops a live connection (A6, from urf-e5u.2). |
| session-interface.md | Retired when the migration is done (step 18); retired 2026-10-16. |
| Terminology | "The implementation" is any server of `packet.v1`; "packetd" is ours (6). |
| Station identity | Approved as proposed: `Listen`, `Bind` and a declarative, station-owned `Configure`; dispatch S1 to S4; PID dispatch and shared links (6.11). |
| Port description | `modem` and `channel` leave the published API; a port is its name alone.  Showing them is for urf's own programs, outside this API. |

### 12.2 Still open

Nothing.  Every question raised in review is decided above.
