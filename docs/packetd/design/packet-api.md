# The Packet API

DRAFT for owner review (urf-e5u, 2026-10-13).  A sockets-like gRPC
interface to a packet radio protocol engine: AX.25, NET/ROM, ROSE
and ARNGLL.  It replaces `service Packet` in
`proto/packet/proto/packet.proto`, whose rules are in
[session-interface.md](../../sessiond/design/session-interface.md).
Once approved, this document governs the new proto, and the two
change together.

The interface is meant to be published: another group writing a
node, a BBS, an APRS client or a TNC emulator should be able to
implement a client or an engine from this document and the proto
alone.  Sections 1 to 5 are the case for the change and the
choice among options.  Sections 6 to 9 are the interface.  Sections
10 to 12 are urf's examples, migration and open questions.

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
  protobuf cannot express is a normative rule written down here.

## 2. Today's API and its clients

### 2.1 The service

`service Packet` (`proto/packet/proto/packet.proto:13-54`) has these
RPCs:

- `Listen` and `Hangup`, unary, to create and destroy a listener.
- `Accept` and `Dial`, bidirectional, one per circuit.
- `SendMsg`, unary, and `RecvMsg`, server-streaming, for datagrams.
- `Ports`, `Routes`, `Status` and `Monitor`, read-only.

Two programs serve it:

- packetd serves the radio protocols (`packetd/src/sessions.rs:1135`).
- sessiond serves telnet and SSH listeners only
  (`sessiond/src/terminals/mod.rs:369`).  Its other RPCs answer
  `Unimplemented`, and `Ports` answers an empty list.

### 2.2 Clients and what each relies on

| Client | RPCs | What it relies on |
|---|---|---|
| urf attachment (`urf/src/engine/mod.rs`, `circuit.rs`), used by ubbnode and ttylinkd | Ports, Listen, Accept, Dial, Hangup, SendMsg, RecvMsg, Monitor (frames only), Routes, Status | The first engine message on a circuit is `Established` or `Failed`.  A circuit ends with `Close`; bare EOF is engine failure (`circuit.rs:222-225`).  Status is a 30 s heartbeat (`mod.rs:805-810`).  It keeps 4 Accepts outstanding per listener (`mod.rs:88`).  It reconnects with backoff from 100 ms to 30 s (`mod.rs:568-589`) and re-Listens on every attachment. |
| ubbnode (`ubbnode/src/main.rs:296-354`) | Through the attachment: two of them, one to packetd and one to sessiond | Dial for node CONNECT, chat and CONVERS links, relay, forwarding, ABTP and RHP.  SendMsg for beacons.  Routes for NODES and ROUTES.  Status for LINKS and the web pages.  Monitor for the monitor and MHEARD.  Ports, cached, for PORTS. |
| RHP (`ubbnode/src/rhp/handler.rs`) | Dial, through `Connector` | Opens AX.25 calls for WhatsPac.  `connect().await` runs inside the WebSocket loop (`handler.rs:155`), so one slow call stalls every other handle on that socket. |
| ttylinkd (`ttylinkd/src/main.rs:78-82`) | Listen, Accept, Hangup, and the attachment's Monitor, RecvMsg and Status | Inbound AX.25 talk sessions. |
| aprsd (`aprsd/src/main.rs:34-53`, `task.rs`) | Ports once, RecvMsg (AX.25 UI on its ports, PID 0xF0), SendMsg | Receives every UI frame on a port whatever its destination (APRS destinations are APxxxx).  Transmits UI with PID 0xF0. |
| kissemud (`kissemud/src/engine.rs`, `server.rs`) | Dial, Listen, Accept, Hangup, SendMsg, Monitor (frames, one port) | `AnswerAs` changes callsign with a Hangup then a Listen (`server.rs:265-287`).  BUSY and REFUSED become the TNC's `*** BUSY`. |
| `packetd/src/bin/call.rs` | Dial, SendMsg, RecvMsg | Interactive test client.  Half-closes its request stream to hang up. |
| packetd and sessiond tests | All | `packetd/tests/support/mod.rs:24-215`. |

No client asks Monitor for `heard`; only packetd's tests do
(`packetd/src/sessions/tests.rs:3493`).  MHEARD is derived from
frames.  No client sets `paclen` or `report_outstanding` on a Take.

## 3. What is wrong today

### 3.1 Lifecycle and teardown

- **A circuit has four endings, and they differ.**  `pump_into_link`
  (`packetd/src/sessions.rs:863-899`) handles them like this:
  - The client sends `Disconnect`: graceful.  The engine then holds
    the stream until the client ends it.
  - The client ends its request stream: graceful.
  - The request stream fails: returns without `disconnect()` (:894),
    so the link drops at once.
  - The client drops the response: the link ends when the session
    channel finds no reader.

  sessiond's server treats a failed request stream as graceful
  (`sessiond/src/terminals/mod.rs:312-328`).  The two servers of one
  interface disagree.
- **No half-close or abort is defined.**  "Disconnect" means drain
  then DISC.  There is no way to say "discard what is queued and go
  now" other than breaking the stream.
- **A Dial cannot be abandoned.**  `placed()` waits on the session's
  first message without watching the request stream
  (`sessions.rs:1604`).  A client that gives up during a two-minute
  AX.25 retry sequence still gets a link, which the engine then
  takes down.  The far end sees a connect and an immediate
  disconnect.
- **Listener lifetime is a number, not an object.**
  - `Hangup` by id is not idempotent: a second call answers
    `NotFound` (`sessions.rs:1189-1202`; sessiond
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
  - kissemud's accept task exits on its first error and leaves the
    listener registered (`kissemud/src/server.rs:95-108`).  Callers
    then fill its backlog and wait for nobody.
  - aprsd never resubscribes after RecvMsg ends
    (`aprsd/src/task.rs:287-294`), so APRS is deaf after a packetd
    restart.
  - Neither kissemud nor aprsd reconnects at all.
- **Engine restarts are invisible.**  Circuit ids restart at 1
  (session-interface.md, IdsNeverConfused).  The only liveness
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
  - engine shutdown to `UNSPECIFIED` with a detail string.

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
  - Engine to client: the up channel is `UP_CAPACITY` (8) plus two
    reserved slots (`packetd/src/session.rs:51,186`).  When it is
    full, the link leaves I frames unacknowledged, and the far end
    sees RNR.
  - Client to engine: a bounded channel of `DOWN_CAPACITY` (8)
    (`session.rs:57`), behind a 16 KiB HTTP/2 stream window
    (`sessions.rs:75,1862-1866`).
- **It is not the API's.**  The window is a server setting, not a
  rule of the interface.  sessiond sets none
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
2. **Reasons arrive in the stream and are typed per protocol.**
   None of the three surveyed APIs gets this right.  The kernel's
   errno classes (refused, reset, timed out, unreachable) are the
   floor, and ROSE's cause and diagnostic are carried whole.
3. **Graceful close drains before disconnecting.**  None of the
   three does, and two lose data on close.  Abort is separate.
4. **Backpressure is the reader's.**  A client that stops reading
   causes RNR or a choke, as in JNOS2 and Linux.  It never comes
   from a global pool.
5. **Ownership ends with the owner.**  As in JNOS2's `freesock`,
   RHP's WebSocket close and BPQ's PID sweep, but structurally,
   not by a sweep.
6. **Accept-before-confirm is an option, not the default.**  As in
   `ROSE_DEFER`.
7. **Never succeed early.**  RHP's `open` succeeds before the call
   connects, and AGW announces DISCONNECTED before the link drops.

## 5. Options

All three options below follow the owner's rule on types (section
6): protocol-specific messages, with `oneof` at each point where
protocols diverge.  They differ in how a socket is represented and
who owns it.

### Option A: a socket is a stream

Each socket is one gRPC call.  The call's lifetime is the socket's
lifetime, and the HTTP/2 stream is its flow-control window.

- **Connected sockets.**  `Connect` and `Accept` are
  bidirectional.  The first message opens the socket.  Then come
  data and in-band control, such as option changes and abort.
  Half-closing the request stream is `shutdown(SHUT_WR)`.
  Cancelling the call before that is an abort.
- **Listeners.**  `Listen` is server-streaming.  The listener
  exists for as long as that call does: cancelling it closes the
  listener, and nothing names it by number to close it.
- **Datagram sockets.**  A bidirectional `Datagram` call, bound by
  its first message.
- **Monitor.**  `Monitor` is server-streaming.

Trade-offs:

- Ownership, teardown and idempotence fall out of gRPC call
  lifetimes.  There is no table of handles to reap, and no close
  RPC that can name a stale id.  This removes the class of bugs in
  3.1.
- Per-socket flow control is HTTP/2's, which both ends already
  have.
- Every socket costs one HTTP/2 stream.  A node with a few hundred
  circuits needs `max_concurrent_streams` raised, which is a
  server setting.
- A socket cannot outlive its client's connection.
- `getsockopt`, and status for one socket, are messages on its
  stream rather than RPCs.

### Option B: a socket is a handle in an engine table

This is the BSD shape.  Unary RPCs create a socket and operate on it
by id: `Socket`, `Bind`, `Listen`, `Connect`, `SetOption`,
`Shutdown`, `Close`.  Data and events flow on `Attach(socket_id)`,
a bidirectional call.  The engine owns sockets in a table, leased
to a client session token.  A socket whose lease is not renewed
within a grace period is aborted.

Trade-offs:

- It reads most like BSD sockets.
- Sockets can survive a client's reconnect: a client that comes
  back within the grace period with its token can `Attach` again.
- It is the shape of today's listener table, and it has that
  table's failure modes:
  - stale ids;
  - non-idempotent close;
  - leases to expire;
  - ownership checks on every RPC;
  - a race between `Close` and an in-flight `Attach`.
- Each of those needs a rule and a test.  Circuit survival also
  needs the engine to buffer what arrives while nobody is attached,
  bounded, and to keep the far end in RNR.
- Two round trips to open a call (Socket, then Connect) where A
  has one.

### Option C: one multiplexed stream per client

This is the shape of AGWPE and RHP.  One bidirectional call carries
every socket's control and data, keyed by handle.  Per-socket flow
control is credits granted in-band.

Trade-offs:

- One HTTP/2 stream, so there is no stream limit.  It is easy to
  bridge to WebSocket clients such as RHP.
- It reimplements per-stream flow control (credits) that HTTP/2
  already gives Option A.
- One misbehaving socket's events queue behind another's unless the
  credits are exact.  session-interface.md rejected this shape for
  head-of-line blocking.
- Ownership is per client call, as in A.  It is equally unable to
  survive a reconnect without B's leases.

### Recommendation: Option A

A is recommended.  The reasons:

- **Most robustness bugs disappear.**  Most of section 3.1 comes
  from naming long-lived objects by number across RPCs.  A removes
  the numbers.  RAII on the client becomes cancellation on the
  wire.
- **It fits the design principles.**  CSP: each socket's state is
  owned by one task at each end, with the stream as its channel.
  Handle pattern: the Rust client wraps each call in a typed
  handle.  "Absence over presence": no close RPC, no lease, no
  reaper.
- **Flow control already exists.**  HTTP/2's per-stream windows
  are the per-circuit flow control that session-interface.md
  requires, and packetd already relies on them.
- **Circuit survival is not wanted.**  Survival across a client
  reconnect is the one thing A cannot do, and session-interface.md
  already ruled it out: "Resuming a link whose application state
  vanished would present the far end with a circuit that has
  forgotten the conversation."  If the owner decides otherwise,
  B's lease can be added to A for connected sockets alone (open
  question 2).

## 6. Rules of the interface

These are normative.  "Engine" is the server; "client" is the
program that holds sockets.

### 6.1 Types

**T1. Protocol-specific types.**  Each protocol has its own proto
package (`packet.v1.ax25`, `packet.v1.netrom`, `packet.v1.rose`,
`packet.v1.arngll`) with its own `Address`, request and event
messages.  The prost names are `ax25::Address`, `netrom::Address`
and so on.  This follows the workspace rule that modules are
namespaces (`ax25::station::Id`, not `Ax25StationId`).  In other
languages the full names are `packet.v1.ax25.Address` and so on.

Where a socket, request or event may be one of several protocols,
the field is a `oneof` whose arms are those packages' messages.
No message carries a protocol tag beside loosely typed fields.

**T2. Callsign.**  1 to 6 characters from `A`-`Z` and `0`-`9`.  A
client sends upper case.  An
engine folds lower case to upper on receipt and always sends upper
case.

**T3. SSID.**  0 to 15.

**T4. NET/ROM alias.**  1 to 6 bytes from the wire's alphabet, 0x20
to 0x7A, folded to upper case.  Trailing spaces are padding,
not part of the alias.

**T5. X.121 address.**  A DNIC of exactly 4 decimal digits and a
national number of exactly 6.  They are separate fields with no
separator.

**T6. HAM-64 address.**  1 to 12 characters from `A`-`Z`, `0`-`9`,
`/` and `-`, folded to upper case.  The empty string is not an
address.

**T7. AX.25 PID.**  0 to 255.  A connected or datagram AX.25 socket
may not use a PID the engine itself owns: 0x01 (ROSE), 0x08
(segmentation fragment) or 0xCF (NET/ROM).  Such a request is
`INVALID_ARGUMENT`.

**T8. Port name.**  1 to 32 characters from `A`-`Z`, `a`-`z`,
`0`-`9`, `-` and `_`.  Port names are case-sensitive.  A port name
is an engine's name for one of its channels, and `Ports` lists
them in the engine's order.

**T9. Unknown enum values.**  Every enum's zero value is
`*_UNSPECIFIED`.  An engine never sends it, and a request that
leaves a required enum unspecified is `INVALID_ARGUMENT`.  A client
that reads zero or an unknown value in an event treats the field as
"not known to this client".  It never treats it as an error of the socket, so
that an engine can add values without breaking clients.

**T10. Boundary validation.**  Every message is validated at the
boundary.  A violation of T2 to T8 or of a range stated in the
proto is `INVALID_ARGUMENT` on the call.  The status carries a
`google.rpc.BadRequest` detail naming the field path.  Inside
engine and client, values are parsed types; nothing downstream
re-checks.

### 6.2 Errors

**E1. Two layers.**  A gRPC status reports a fault in the use of
the API:

| Status | Meaning |
|---|---|
| `INVALID_ARGUMENT` | A malformed message (T10). |
| `FAILED_PRECONDITION` | A message out of order: data before open, a second open. |
| `NOT_FOUND` | A listener id this connection does not hold (A3). |
| `UNIMPLEMENTED` | A protocol or socket type this engine does not offer. |
| `RESOURCE_EXHAUSTED` | The engine's own limits on sockets or streams. |
| `UNAVAILABLE` | The engine is stopping or unreachable. |
| `PERMISSION_DENIED` | The source policy in A9. |

Everything the protocol or the radio network says is an in-band,
typed event, after which the engine ends the call with `OK`.  A
call that ends with a status other than `OK` has no protocol
outcome.

**E2. Typed outcomes per protocol.**  Connect failures, closes,
resets and losses are `oneof`s over protocol-specific messages
(section 8).  Each reports what the protocol said:

- AX.25: DM, retries exhausted, FRMR.
- NET/ROM: choke on CONNECT ACK, timeout.
- ROSE: the CLEAR's cause and diagnostic bytes.

Conditions of the engine itself (no route, no such port, engine
full, already linked, engine stopping) are a separate `Local` arm,
so they are never blamed on a station that was never asked.

**E3. No detail strings carry meaning.**  An event has no free-text
field.  Text is for gRPC status messages and for logs.

**E4. Ending a stream.**  A connected socket's engine stream ends
with `Closed`.  A stream that ends any other way means the engine
was lost.

### 6.3 Lifecycle

**L1. Open.**  The first client message on `Connect`, `Accept` or
`Datagram` opens the socket.  A call whose first message is
anything else is `FAILED_PRECONDITION`.

**L2. Answer to open.**
- `Connect`: the engine answers `Established` or `ConnectFailed`
  and nothing earlier.  The engine sends `Established` only once
  the protocol is connected: AX.25 UA received, NET/ROM CONNECT ACK
  without choke, ROSE CALL CONNECTED.
- `Accept`: the engine answers `Established`, or with a screening
  listener `Offered` (A5).

**L3. Shutdown.**  The client half-closing its request stream is
`shutdown(SHUT_WR)`.  The engine then:
1. sends everything the client wrote before it;
2. waits until the far end has acknowledged it, bounded by the
   protocol's retries (AX.25 T1 x N2);
3. disconnects (AX.25 DISC, NET/ROM DISCONNECT REQUEST, ROSE
   CLEAR REQUEST);
4. goes on delivering what the far end sends until the protocol's
   disconnect completes;
5. sends `Closed`.

None of AX.25, NET/ROM or ROSE has a protocol half-close.  A
shutdown is therefore the end of the circuit after a drain, not a
one-way close.

**L4. Abort.**  The client sends `Abort`, or cancels the call before
half-closing it.  The engine discards what is queued and
disconnects at once:
- AX.25: DISC, without waiting for acknowledgment.
- NET/ROM: DISCONNECT REQUEST.
- ROSE: CLEAR REQUEST.

If the client sent `Abort`, the engine answers `Closed` with
`Local.ABORTED`.

**L5. Shutdown is not cut short.**  A call cancelled after its
request stream was half-closed still completes the drain and
disconnect of L3.  The engine sends nothing more on the call.  This
is GoodbyeLosesNothing in `circuit_lifecycle.tla`.

**L6. Cancel during connect.**  A `Connect` cancelled, half-closed
or aborted before `Established` abandons the call.  The engine stops
retrying and sends whatever ends the attempt:
- AX.25: DISC, if a SABM went out.
- NET/ROM: DISCONNECT REQUEST.
- ROSE: CLEAR REQUEST.

The far end never sees a completed connect.

**L7. Nothing after `Closed`.**  After `Closed`, the engine ends
the call with `OK`.  Data the far end sent before its disconnect,
and that the engine acknowledged, is delivered before `Closed`
(NothingLostUnsaid).

**L8. Resets and losses are told.**  Every reset and every loss is
told before the `Closed` that follows it (ResetHeard).  Several of
the same kind while the client has no room for the first collapse
into one.

### 6.4 Listeners and accept

**A1. Listener lifetime.**  A listener exists from the engine's
`Listening` event on a `Listen` call until that call ends.  The
client ends it by cancelling the call.  The engine ends it with
`UNAVAILABLE` only when it is stopping.  Closing is idempotent by
construction: there is nothing to close twice.

**A2. Calls waiting when a listener closes.**  These are refused by
the protocol: AX.25 DM, NET/ROM CONNECT ACK with choke, ROSE CLEAR.
A waiting `Accept` on that listener ends with `NOT_FOUND`.

**A3. Who may accept.**  `Accept` names a listener by the id from
`Listening`.  Only a call on the same HTTP/2 connection may use it.
Ids are random 64-bit values, so a stale id is not a live one.

**A4. Cancel-safe accept.**  An `Accept` cancelled while waiting
takes nothing: the next caller stays queued.  Several `Accept`s may
wait on one listener.

**A5. Screening.**  A listener opened with `screen` holds each
caller unconfirmed and offers it with `Offered`, carrying the
caller's typed addresses.  The accepting client answers `Answer`
or `Refuse`.  Only then does the engine send AX.25 UA (or DM),
NET/ROM CONNECT ACK, or ROSE CALL ACCEPTED (or CLEAR with the
client's cause).  The caller's own timer bounds the wait.  Without
`screen`, the engine confirms the call before offering it, which
is today's behaviour.

**A6. Advertisements belong to their listener.**  A NET/ROM alias
is advertised while at least one listener that names it lives.
Each listener's advertisements are counted separately, so closing
one never withdraws an alias that another still advertises.

**A7. Backlog.**  A full backlog refuses further callers by the
protocol, as in A2.  The engine reports each refusal as `Refused`
on the `Listen` stream, so the client can see that it is falling
behind.

**A8. Overlap.**  Several listeners may match one call.  The most
specific wins:

1. a named port before every port;
2. an address before a wildcard;
3. the earlier listener among equals.

A listener with a full backlog passes the call to the next match.

**A9. Source policy.**  An engine may restrict which source
callsigns a client may open sockets as.  A socket outside the
policy is `PERMISSION_DENIED`.  This takes the place of Linux's
uid-to-callsign map.  This document does not fix the policy (open
question 12).

### 6.5 Flow control

**F1. The window is the socket's buffer.**  Each end sets the HTTP/2
initial stream window it receives into.  Neither end queues beyond
it on the other's behalf.  The engine buffers at most a fixed small
count of messages beyond the window, which it publishes in
`Info.max_queued` (default 8).

**F2. Receive direction.**  A client that stops reading stops the
far end: the engine stops acknowledging, which shows as AX.25 RNR
or the NET/ROM choke flag.  It never drops data.

**F3. Send direction.**  When the protocol's send window and the
engine's queue are full, the engine stops reading the request
stream, and the client's writes block on HTTP/2.

**F4. Default window.**  An engine's default per-stream receive
window is 16 KiB.  A client should set its own to the same order,
since a large window is time queued where no session sees it: 1 MiB
is over two hours at 1200 baud.

**F5. Lossy streams say so.**  `Monitor` and the receive side of
`Datagram` may drop when the client falls behind.  Each drop is
reported in order, as `Dropped{count}`, before the next event that
is delivered.

**F6. Liveness.**  Both ends send HTTP/2 keepalive pings, with an
interval the engine publishes in `Info` (default 20 s, with a 10 s
timeout).  A connection that misses one is lost, and every call on
it ends.

### 6.6 Restarts

**R1. Engine instance.**  `Info` returns `instance`, 16 random bytes
chosen at each engine start.  A socket id is unique within one
instance.  A client that sees `instance` change knows that every
socket it held is gone.

**R2. Engine restart.**  Every call ends `UNAVAILABLE`.  Listeners
and sockets do not survive.

**R3. Client restart or connection loss.**  Each call ends:
- listeners close (A1);
- connected sockets that were not shut down abort (L4);
- shut-down sockets finish (L5);
- datagram and monitor subscriptions end.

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
  rpc Connect  (stream ConnectUp)  returns (stream CircuitDown);
  rpc Listen   (ListenRequest)     returns (stream ListenEvent);
  rpc Accept   (stream AcceptUp)   returns (stream CircuitDown);
  rpc Datagram (stream DatagramUp) returns (stream DatagramDown);
  rpc Monitor  (MonitorRequest)    returns (stream MonitorEvent);
}

service Station {
  rpc Info    (InfoRequest)    returns (InfoReply);
  rpc Ports   (PortsRequest)   returns (PortsReply);
  rpc Routes  (RoutesRequest)  returns (RoutesReply);
  rpc Sockets (SocketsRequest) returns (SocketsReply);
}

// ---- Connected sockets ----------------------------------------------

// STREAM: data is a byte stream; message boundaries mean nothing.
// SEQPACKET: each Data message is one record and arrives as one,
// kept whole by AX.25 v2.2 segmentation, NET/ROM more-follows or the
// X.25 M bit.  A record longer than the protocol can keep whole is
// INVALID_ARGUMENT.
enum SocketType {
  SOCKET_TYPE_UNSPECIFIED = 0;
  SOCKET_TYPE_STREAM = 1;
  SOCKET_TYPE_SEQPACKET = 2;
}

message ConnectRequest {
  SocketType type = 1;
  oneof protocol {
    ax25.Connect ax25 = 2;
    netrom.Connect netrom = 3;
    rose.Connect rose = 4;
  }
}

message ConnectUp {
  oneof message {
    ConnectRequest open = 1;   // first, and only first (L1)
    bytes data = 2;
    Options options = 3;       // change options in flight
    Abort abort = 4;           // L4
  }
}

message Abort {}

message Options {
  oneof protocol {
    ax25.Options ax25 = 1;
    netrom.Options netrom = 2;
    rose.Options rose = 3;
  }
}

message CircuitDown {
  oneof message {
    Established established = 1;
    ConnectFailed connect_failed = 2;
    Offered offered = 3;           // screening listeners only (A5)
    bytes data = 4;
    Reset reset = 5;
    Loss loss = 6;
    Outstanding outstanding = 7;
    Options options = 8;           // effective options after a change
    Closed closed = 9;             // last (E4, L7)
  }
}

message Established {
  fixed64 socket = 1;   // unique within Info.instance (R1)
  oneof protocol {
    ax25.Established ax25 = 2;
    netrom.Established netrom = 3;
    rose.Established rose = 4;
  }
}

// What this engine could not do, as opposed to what the far end said.
message Local {
  enum Reason {
    REASON_UNSPECIFIED = 0;
    REASON_NO_ROUTE = 1;        // no route to the address
    REASON_NO_SUCH_PORT = 2;
    REASON_ENGINE_FULL = 3;     // no room for another link or circuit
    REASON_ALREADY_LINKED = 4;  // a link to that station is already in use
    REASON_ENGINE_STOPPING = 5;
    REASON_ABORTED = 6;         // the client aborted (L4)
    REASON_PORT_DOWN = 7;       // the channel beneath the link failed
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
  oneof protocol {
    ax25.Loss ax25 = 1;
    netrom.Loss netrom = 2;
  }
}

// Sent only when the socket's options ask for it.  The latest
// counts replace any not yet read.
message Outstanding {
  oneof protocol {
    ax25.Outstanding ax25 = 1;
    netrom.Outstanding netrom = 2;
  }
}

// ---- Listening ------------------------------------------------------

message ListenRequest {
  SocketType type = 1;
  oneof protocol {
    ax25.Listen ax25 = 2;
    netrom.Listen netrom = 3;
    rose.Listen rose = 4;
  }
  optional uint32 backlog = 5;  // 1-1024; unset takes the engine's default
  bool screen = 6;              // A5
}

message ListenEvent {
  oneof event {
    Listening listening = 1;    // first
    Refused refused = 2;        // A7
  }
}

message Listening {
  fixed64 listener = 1;         // random (A3)
  uint32 backlog = 2;           // as granted
}

message Refused {
  oneof caller {
    ax25.Caller ax25 = 1;
    netrom.Caller netrom = 2;
    rose.Caller rose = 3;
  }
}

message Take {
  fixed64 listener = 1;
  // Options for the accepted socket.  Unset fields take the listener's,
  // which took them from its own request.  Must name the listener's
  // protocol.
  optional Options options = 2;
}

message Answer {}

message Refuse {
  oneof protocol {
    ax25.Refuse ax25 = 1;
    netrom.Refuse netrom = 2;
    rose.Refuse rose = 3;
  }
}

message Offered {
  oneof caller {
    ax25.Caller ax25 = 1;
    netrom.Caller netrom = 2;
    rose.Caller rose = 3;
  }
}

message AcceptUp {
  oneof message {
    Take take = 1;              // first (L1)
    Answer answer = 2;          // after Offered
    Refuse refuse = 3;          // after Offered
    bytes data = 4;
    Options options = 5;
    Abort abort = 6;
  }
}

// ---- Datagrams ------------------------------------------------------

message DatagramBind {
  oneof protocol {
    ax25.DatagramBind ax25 = 1;
    arngll.Bind arngll = 2;
  }
}

message DatagramSend {
  uint64 sequence = 1;          // the client's, echoed in Sent
  string port = 2;              // T8; the port to send on
  oneof protocol {
    ax25.UiFrame ax25 = 3;
    arngll.Send arngll = 4;
  }
}

message DatagramUp {
  oneof message {
    DatagramBind bind = 1;      // first (L1)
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
  string port = 1;
  google.protobuf.Timestamp at = 2;
  oneof protocol {
    ax25.UiFrame ax25 = 3;
    arngll.Received arngll = 4;
  }
}

message Dropped {
  uint64 count = 1;             // F5
}

message DatagramDown {
  oneof message {
    Bound bound = 1;            // first
    Received received = 2;
    Sent sent = 3;
    Dropped dropped = 4;
  }
}

message Bound {}

// ---- Monitor --------------------------------------------------------

enum Direction {
  DIRECTION_UNSPECIFIED = 0;
  DIRECTION_RECEIVED = 1;
  DIRECTION_TRANSMITTED = 2;
}

message MonitorRequest {
  repeated string ports = 1;    // empty: every port
  oneof filter {                // unset: every frame
    ax25.MonitorFilter ax25 = 2;
    arngll.MonitorFilter arngll = 3;
  }
}

message Observed {
  string port = 1;
  google.protobuf.Timestamp at = 2;
  Direction direction = 3;
  bytes raw = 4;                // the frame as on the air, without FCS
  oneof frame {
    ax25.Frame ax25 = 5;
    arngll.Frame arngll = 6;
    Undecodable undecodable = 7;
  }
  // An AX.25 I or UI frame's information field, decoded by its PID.
  // Unset when the PID is neither or the field did not decode.
  oneof layer3 {
    netrom.Packet netrom = 8;   // PID 0xCF
    rose.Packet rose = 9;       // PID 0x01
  }
}

message Undecodable {}

message MonitorEvent {
  oneof event {
    Observed observed = 1;
    Dropped dropped = 2;
  }
}

// ---- Station --------------------------------------------------------

message InfoRequest {}

message InfoReply {
  bytes instance = 1;           // 16 bytes (R1)
  string engine = 2;            // product name and version, for logs
  bool ax25 = 3;                // the protocols offered
  bool netrom = 4;
  bool rose = 5;
  bool arngll = 6;
  uint32 max_queued = 7;        // F1
  google.protobuf.Duration keepalive = 8;  // F6
}

message PortsRequest {}

message Port {
  string name = 1;                       // T8
  repeated ax25.Address answers_as = 2;  // the callsigns it answers on
  string description = 3;                // operator's text; no meaning
}

message PortsReply {
  repeated Port ports = 1;      // in the engine's configured order
}

message RoutesRequest {}

message RoutesReply {
  repeated netrom.Destination destinations = 1;
  repeated netrom.Neighbour neighbours = 2;
}

message SocketsRequest {}

message SocketsReply {
  repeated ListenerStatus listeners = 1;
  repeated SocketStatus sockets = 2;
}

message ListenerStatus {
  fixed64 listener = 1;
  bool mine = 2;                // held by the asking connection
  oneof protocol {
    ax25.Listen ax25 = 3;
    netrom.Listen netrom = 4;
    rose.Listen rose = 5;
  }
  uint32 backlog = 6;
  uint32 waiting = 7;
}

message SocketStatus {
  fixed64 socket = 1;
  bool mine = 2;
  bool inbound = 3;
  google.protobuf.Timestamp opened = 4;
  oneof protocol {
    ax25.Established ax25 = 5;
    netrom.Established netrom = 6;
    rose.Established rose = 7;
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
  optional google.protobuf.Duration idle = 9;  // 0 = off
  optional uint32 pid = 10;        // T7; connected data's PID, default 0xF0
  optional bool outstanding = 11;  // send Outstanding as counts change
}

// The parameters a link settled on, by XID or by default.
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
  Address source = 2;
  repeated Address via = 3;        // 0-8, in order; part of the address
  optional string port = 4;        // T8; unset lets the engine choose
  Options options = 5;
}

message Listen {
  optional Address address = 1;    // unset: every address dialled
  repeated string ports = 2;       // empty: every port
  Options options = 3;             // inherited by accepted sockets
}

message Caller {
  Address remote = 1;
  Address local = 2;               // as dialled
  repeated Address via = 3;        // the reply path, already reversed
  string port = 4;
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
    REASON_IDLE = 5;               // the idle timer expired
    REASON_SHUTDOWN = 6;           // our shutdown finished: UA to our DISC
    REASON_SHUTDOWN_UNACKNOWLEDGED = 7;  // our DISC went unanswered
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

message Refuse {}                  // answered with DM

// ---- Datagrams ----

message DatagramBind {
  repeated string ports = 1;       // empty: every port
  optional Address destination = 2;  // unset: any destination
  repeated uint32 pids = 3;        // empty: 0xF0 only
}

message UiFrame {
  Address source = 1;
  Address destination = 2;
  repeated Digipeater via = 3;     // on a send, repeated is false
  uint32 pid = 4;                  // T7
  bool command = 5;                // C bits: command (true) or response
  bool poll = 6;                   // P/F bit
  bytes info = 7;
}

message Sent {}                    // handed to the channel

// ---- Monitor ----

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
  Modulus modulus = 6;             // UNSPECIFIED when the engine has no link to say
  optional uint32 pid = 7;         // I and UI frames
  bytes info = 8;                  // the information field, if any
}
```

Rules that protobuf cannot express:
- `via` has at most 8 entries.
- On a `Connect`, each `via` address is a digipeater the operator
  chose.  It is not a route, and the engine does not change it.
- `Options` values outside the stated ranges are `INVALID_ARGUMENT`.
  A `window` above 7 with `version` 2.0 is also `INVALID_ARGUMENT`.
- `Effective` is what the link settled on.  It may differ from
  what was asked: XID negotiates down, and a v2.0 far end refuses
  SABME.
- A `Frame` whose control field the engine cannot classify, or
  whose address field is malformed, is sent as `Undecodable`, with
  `raw`.
- `ax25` does not import `netrom` or `rose`, since both import it.
  The decoded layer 3 of a monitored frame is therefore
  `Observed.layer3`, beside the frame, not inside it.

### 8.2 NET/ROM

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
  optional packet.v1.ax25.Address address = 1;  // unset: every address
  repeated Advertisement advertise = 2;         // A6
  Options options = 3;
}

message Caller {
  Address remote = 1;   // originating node and user
  packet.v1.ax25.Address local = 2;   // as dialled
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
    REASON_IDLE = 4;
    REASON_SHUTDOWN = 5;      // our shutdown finished
    REASON_SHUTDOWN_UNACKNOWLEDGED = 6;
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
  }
  Opcode opcode = 5;
  bool choke = 6;
  bool nak = 7;
  bool more = 8;
  bytes info = 9;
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

INP3 is not a separate family.  It is how a NET/ROM route was
learned (`Destination.learned`).  A NET/ROM listener's
advertisements are carried by whichever routing the engine runs.
This retires `Inp3Listen`, `Inp3Endpoint` and `PROTOCOL_INP3`
(open question 4).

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

// The calling or called station at an address: the X.121 address
// and the callsign, as a ROSE CALL REQUEST's facilities carry them.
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

// A CLEAR REQUEST or CLEAR INDICATION: ISO 8208's cause, and its
// diagnostic.
message Cleared {
  uint32 cause = 1;        // 0-255, ISO 8208 table 6
  uint32 diagnostic = 2;   // 0-255, ISO 8208 annex E
  bool local = 3;          // we cleared it: timeout, shutdown or refusal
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
8208's codes, and a client shows or acts on them as that standard
defines them.  Copying the standard's tables into the proto would
leave two copies to keep in agreement.

### 8.4 ARNGLL

```proto
syntax = "proto3";
package packet.v1.arngll;

message Address {
  string address = 1;   // T6
}

message Bind {
  repeated string ports = 1;            // empty: every port
  optional Address destination = 2;     // unset: every destination
}

message Send {
  Address source = 1;
  Address destination = 2;
  optional Address relay = 3;
  // Ask for a MAC-layer acknowledgment, resending until one comes.
  // Unset: ask from a single station, not from all stations.
  optional bool acknowledge = 4;
  bytes payload = 5;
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

A send that asks for an acknowledgment and does not get one is
still `Sent`, with `acknowledged` false.  It is not a gRPC error,
because the radio network said it (E1).  Today's `SendMsg` answers
`UNAVAILABLE` (`packet.proto:508-515`).

## 9. The Rust client handle

`urf::engine` today exposes `Attached` behind the `Connector` trait
(`urf/src/transport.rs:221-256`), with circuits as
`urf::circuit::Circuit`.  The new client is a set of handles, each
wrapping the channel to a task that owns one gRPC call:

```rust
// urf::packet: the client of packet.v1.

#[derive(Clone)]
pub struct Engine { /* tonic channel, Info */ }

impl Engine {
    pub async fn attach(address: &dial::Address) -> Result<Engine, Error>;
    pub fn info(&self) -> &Info;
    pub async fn connect(&self, to: connect::Request) -> Result<Socket, connect::Failed>;
    pub async fn listen(&self, on: listen::Request) -> Result<Listener, Error>;
    pub async fn datagram(&self, bind: datagram::Bind) -> Result<Datagram, Error>;
    pub async fn monitor(&self, filter: monitor::Filter) -> Result<Monitor, Error>;
    pub async fn ports(&self) -> Result<Vec<Port>, Error>;
    pub async fn routes(&self) -> Result<netrom::Routes, Error>;
    pub async fn sockets(&self) -> Result<Sockets, Error>;
}

pub struct Listener { /* task handle */ }

impl Listener {
    pub async fn accept(&self) -> Result<Socket, accept::Error>;  // cancel-safe
}
// Drop ends the Listen call (A1).

pub struct Socket { /* Writer + Reader */ }

impl Socket {
    pub fn established(&self) -> &Established;
    pub fn split(self) -> (Writer, Reader);
}

impl Writer {
    pub async fn send(&self, data: Bytes) -> Result<(), Closed>;  // blocks on F3
    pub async fn set(&self, options: Options) -> Result<(), Closed>;
    pub fn abort(self);
}
// Drop half-closes: shutdown (L3).

impl Reader {
    pub async fn recv(&mut self) -> Event;  // Data | Reset | Loss | Outstanding | Closed
}
```

- `connect::Request`, `listen::Request`, `Options`, `Established`
  and `Closed` are Rust enums over `ax25`, `netrom` and `rose`.
  They hold urf's parsed types (`station::Id`, `netrom::Alias`,
  `rose::Address`, `port::Name`).  The proto types never leave
  `urf::packet`.  Conversion is `TryFrom` at the boundary (T10).
- `connect` is cancel-safe: dropping its future cancels the call,
  and L6 abandons the attempt.  RHP can then open several calls
  concurrently instead of awaiting one in its WebSocket loop.
- A `Listener` keeps a configurable number of `Accept`s
  outstanding.  An error on one `Accept` restarts that `Accept`,
  not the listener, and never other listeners.  When the engine is
  lost, the `Listener` re-listens with backoff and keeps the same
  handle.  The caller sees one log line and no restart.
- `Datagram` and `Monitor` resubscribe the same way, and surface
  `Dropped` as an event.  aprsd stays subscribed through a packetd
  restart.
- `Event::Closed` carries the typed cause.  A call that ends
  without `Closed` is `Closed::EngineLost` (E4).
- A station with no engine configured holds no `Engine`.  The
  places that today call `Unattached` take `Option<Engine>`, which
  retires the `Connector` trait in favour of the handle.

## 10. Worked examples

### 10.1 ubbnode: node CONNECT over AX.25, with digipeaters

The operator types `C 2 W1AW VIA K1ABC`.

1. The node resolves port 2 to `port::Name("vhf")`.
2. It calls:

   ```rust
   engine.connect(connect::Request::Ax25 {
       destination: w1aw,
       source: user.flipped(),
       via: vec![k1abc],
       port: Some(vhf),
       options: ax25::Options::default(),
   })
   ```

3. Wire: `ConnectUp{open{STREAM, ax25{...}}}`.  The engine sends
   SABM, or SABME and XID as the port's version says, and gets UA.
   It answers `CircuitDown{established{socket, ax25{remote, local,
   via, port, effective{V2_2, MOD_128, window 32, n1 256}}}}`.
4. The node relays bytes in both directions.
5. W1AW sends DISC.  The engine delivers what it had acknowledged,
   then `closed{ax25{DISCONNECTED}}`.  The node prints
   `*** Disconnected from W1AW` and returns to the prompt.
6. If instead the operator presses the abort key during step 3,
   the node drops the `connect` future.  The call is cancelled, and
   the engine stops retrying SABM and sends DISC (L6).

### 10.2 ubbnode: answering NET/ROM and AX.25

At start, for the node service (`address { netrom "LEMHUB"
quality=200 }`):

```rust
let node = engine.listen(listen::Request::Netrom {
    address: Some(node_call),
    advertise: vec![(alias("LEMHUB"), 200)],
    ..
}).await?;
```

The engine answers `Listening{listener, backlog 8}` and advertises
LEMHUB in its next NODES broadcast.

1. A caller connects.  `node.accept()` yields a `Socket` whose
   `Established::Netrom` names `remote{node: GB7XYZ, user: G4ABC}`.
2. The router runs the session as G4ABC.
3. The user types BYE.  The session drops its `Writer`, which
   half-closes the request stream.  The engine delivers the
   session's last lines, sends DISCONNECT REQUEST, and sends
   `closed{netrom{SHUTDOWN}}`.

If packetd restarts:
- every call ends `UNAVAILABLE`, and every socket is
  `Closed::EngineLost`;
- the `Listener` handle re-listens once packetd is back, and
  `Info.instance` has changed;
- the router's `node` value is unchanged throughout.

### 10.3 ubbnode: BBS forwarding over a typed failure

The forward task connects to GB7ABC over NET/ROM.

- If the far node answers CONNECT ACK with choke, `connect` returns
  `connect::Failed::Netrom(Refused)`.  The forward log says
  "refused".
- If no route is known, it is `connect::Failed::Local(NoRoute)`.
  The forward log says "no route", and the task retries on the
  next routes change instead of the next timer.

### 10.4 ttylinkd

```rust
let talk = engine.listen(listen::Request::Ax25 { address: Some(talk_call), ports: vec![], .. }).await?;
loop {
    let socket = talk.accept().await?;
    tokio::spawn(converse(socket));
}
```

ttylinkd keeps one `Listener` for its life, and nothing else.

### 10.5 aprsd

```rust
let mut aprs = engine.datagram(datagram::Bind::Ax25 {
    ports: config.ports.clone(),
    destination: None,
    pids: vec![Pid::NO_LAYER_3],
}).await?;
```

- Each received `UiFrame` is decoded as APRS.
- A transmit is `aprs.send(port, UiFrame { source, destination:
  APZURF, via: wide2_1, pid: 0xF0, info })`.  It returns once
  the engine has read it, and the `Sent` event follows.
- aprsd never awaits a send in its receive loop.
- After a packetd restart, the `Datagram` handle rebinds.  aprsd
  keeps hearing, and logs the gap.

### 10.6 kissemud (TNC emulator)

- The TNC's `MYCALL` is a `Listener` on that callsign and port.
  `AnswerAs` drops the old `Listener` and opens a new one, with no
  `Hangup` (A1).
- `C W1AW` is `connect` with `STREAM`.  `ConnectFailed{ax25{REFUSED}}`
  prints `*** BUSY fm W1AW` as a TNC2 does.  `TIMED_OUT` prints
  `*** retry count exceeded`.
- The TNC's `PACLEN`, `MAXFRAME`, `FRACK` and `RETRY` set
  `ax25::Options` paclen, window, T1 and N2 on the next connect.
  They go to the live socket with `Writer::set` where the protocol
  allows.
- `MONITOR ON` is `engine.monitor(ports: [port])`.  The emulator
  formats from `ax25::Frame` rather than decoding bytes.
- `UNPROTO` sends go through a `Datagram` bound to the port.

### 10.7 RHP for WhatsPac

- `open` maps to `engine.connect(ax25)` in a task per handle.  The
  WebSocket loop answers `openReply` when `Established` or
  `ConnectFailed` arrives.  It is never awaited inline.
- `close` drops the `Writer` (shutdown).  The RHP `close` push is
  sent on `Closed`.
- RHP has no flow control of its own.  The handle's `send` blocking
  is the only backpressure, so the WebSocket reader stops reading
  for that handle.

### 10.8 `call`

```
call --engine unix:/run/packetd.sock ax25 W1AW --via K1ABC --port vhf
```

`call` opens a `Connect`, prints `Established.effective`, and
copies stdin to the socket and the socket to stdout.  On EOF of
stdin it half-closes, then prints the `Closed` cause.

### 10.9 sessiond's terminals

The published API does not carry telnet or SSH.  Section 11 step 12
and open question 3 decide where they go.

## 11. Migration

Each step is one bead-sized task under urf-e5u.  Each is test-first,
and each leaves the workspace building with its tests passing.  The
old service stays until step 13, so packetd serves both meanwhile.

1. **Approve this document.**  Then mark session-interface.md as
   superseded where this document replaces it.
2. **Add the v1 protos** under `proto/packet/proto/packet/v1/`
   (`packet.proto`, `ax25.proto`, `netrom.proto`, `rose.proto`,
   `arngll.proto`) and generate them beside the old ones.  No
   server or client yet.
3. **Conversions in urf.**  `TryFrom` between each v1 message and
   urf's parsed types, for T2 to T8.  Proptests (1024 cases)
   round-trip each pair and are entered in `tools/proptests.json`.
4. **The circuit model.**  Update `circuit_lifecycle.tla` for L3 to
   L6: shutdown, abort, cancel during connect and "shutdown is not
   cut short".  Add a negative configuration for each.  This
   precedes any server code (CLAUDE.md: the model and the code
   agree).
5. **packetd serves `Station`**: `Info` with `instance`, `Ports`,
   `Routes` with `learned`, and `Sockets` with `mine`.
6. **packetd serves `Monitor`** with decoded `ax25.Frame`,
   `netrom.Packet` and `rose.Packet`, and `Dropped` (F5).  This
   moves frame decoding out of `urf::monitor` into packetd, and
   `urf::monitor` reads the typed frame.
7. **packetd serves `Datagram`** for AX.25 UI and ARNGLL, with
   `Sent` and `Dropped`.
8. **packetd serves `Listen` and `Accept` for AX.25**, with
   listener lifetime equal to the call (A1, A2), random ids (A3),
   cancel-safe accept (A4) and `Refused` (A7).
9. **packetd serves `Connect` for AX.25**, with options and
   `Effective`, typed `ConnectFailed` and `Closed`, and L3 to L6.
   This also sets the server's keepalive (F6) and the stream window
   and `max_concurrent_streams` (F1, F4).
10. **NET/ROM on v1**, with INP3 folded in (open question 4) and
    advertisements counted per listener (A6).
11. **ROSE on v1**, with `Cleared` cause and diagnostic.  Screening
    (A5) lands here if approved, ROSE first since `ROSE_DEFER` is
    its precedent.
12. **The urf handle** (`urf::packet`, section 9) over v1.  It
    covers the listener, datagram and monitor resubscription and
    the `Option<Engine>` in place of `Connector`.
13. **Clients move to the handle, one bead each:**
    - aprsd;
    - kissemud;
    - ttylinkd;
    - ubbnode's sessions and router;
    - ubbnode's RHP;
    - `call`.
14. **Terminals.**  Move sessiond's telnet and SSH listeners off the
    packet API, as open question 3 decides.
15. **Remove `service Packet`**, the old messages, `urf::engine`'s
    `Attached` and the `Connector` trait.  Update
    session-interface.md, session-wiring.md and
    ax25-netrom-architecture.md to point here.

Today's defects in section 3 that do not wait for the redesign could
be filed and fixed now.  The owner decides which (open question 11):
- aprsd resubscription (`aprsd/src/task.rs:287-294`);
- kissemud's orphaned listener (`kissemud/src/server.rs:95-108`);
- urf ending the attachment on one Accept error
  (`urf/src/engine/mod.rs:702-704`);
- per-callsign withdraw (`packetd/src/sessions.rs:352-370`);
- the Dial that cannot be abandoned (`packetd/src/sessions.rs:1604`).

## 12. Open questions for the owner

1. **Option A** (a socket is a stream), as recommended, or B (a
   socket table with leases)?
2. **Circuit survival across a client reconnect.**  Recommended:
   no, as session-interface.md ruled.  If yes, add B's lease to
   connected sockets only.  The engine then holds the circuit in
   RNR for a grace period while no one is attached.
3. **Telnet and SSH.**  The published API carries packet radio
   only.  Should sessiond's terminals become a urf-internal service
   (`proto/terminal`) whose circuits the urf handle presents as the
   same `Socket`?  Or should `packet.v1` keep an extension point for
   them?  The first keeps the published API clean.  It narrows the
   2026-09-17 ruling that the interface has two servers.
4. **Fold INP3 into NET/ROM** (8.2)?  A client then cannot ask for
   INP3 routing per listener.  Today urf registers both on the same
   callsign, which triggers the withdraw bug.
5. **STREAM and SEQPACKET.**  Offer both on AX.25?  SEQPACKET
   requires v2.2 segmentation to be used for every record longer
   than N1.
6. **Screening (A5).**  Include in v1 or defer?  It changes when
   the engine sends UA, and so how long a caller waits.
7. **A raw transmit socket.**  Linux offers SOCK_RAW.  No urf client
   needs one.  Recommended: leave it out of v1.
8. **Naming.**  Per-protocol packages (`packet.v1.ax25.Address`, in
   Rust `ax25::Address`) as here, or flat names (`Ax25Address`) as
   in the owner's example?
9. **Monitor `heard`.**  It is dropped here, since no client uses
   it and MHEARD derives from frames.  Agreed?
10. **Ports.**  `modem` and `channel` become free-text
    `description`, since they are timberwolf's terms.  Agreed?
11. **Defects that do not wait.**  Which of the defects in section
    11 should be filed and fixed on the current API now?
12. **Source policy (A9).**  How does an engine decide which
    callsigns a client may transmit as?  Options are by Unix socket
    peer credentials, by mTLS identity, or not at all for a local
    socket.  This matters once the API is published.
13. **Where this document lives.**  It is in `docs/packetd/design/`.
    Should session-interface.md be retired once step 15 is done, or
    kept for urf's own usage rules?
