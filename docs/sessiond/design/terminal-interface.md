# The Terminal Interface

The gRPC interface between sessiond, which answers telnet and SSH
callers, and the programs that serve them.  It is
`proto/terminal/proto/terminal/v1/terminal.proto`, package
`terminal.v1`, and this document governs it; the two change
together.  [packet-api.md](../../packetd/design/packet-api.md) 10.9
and section 11 step 15 call for it (urf-e5u.21).

## Problem

Until now sessiond served `service Packet`, the radio protocols'
interface, for telnet and SSH: a `TelnetListen` or `SshListen` in
place of an AX.25 address, circuits whose `Established` carried
terminal flags (`authenticated`, `local_echo`) and whose stream
carried `binary`, and every radio RPC answered `Unimplemented`
(packet-api.md 2.1, 3.1).  The owner ruled (2026-10-13) that telnet
and SSH leave the published packet API for an interface of their own
between urf's programs.  The owner ruled (2026-10-16) that nothing
needs to stay compatible: sessiond stops serving `service Packet` in
the same change that moves its client, with no old path beside the
new one.

## Who serves and who uses it

- **sessiond serves it.**  It binds the TCP addresses it is asked
  for, speaks telnet or SSH there, logs each caller in against
  `identity.db`, and offers the caller as a session.
- **ubbnode uses it**, through `urf::terminal::Handle`.  The handle
  hands each session to ubbnode's router as a `urf::transport::Info`
  and a `urf::circuit::Circuit`, the same session-facing types a radio
  circuit arrives as (packet-api.md 10.9).
- **ttylinkd does not use it.**  It is a client of packetd only, and
  answers no TCP address through sessiond; its router reads the same
  `Info` and so needs nothing new if it ever does.

It is not published.  It has one server and the clients are urf's,
so it carries only what those programs use today.

## The model

As in packet.v1 (5.1), the interface is server-side objects named by
opaque descriptors:

- a **listener**: a TCP address sessiond serves telnet or SSH on for
  a client;
- a **session**: one logged-in caller: a telnet connection, an SSH
  shell channel, or an SSH connection's SFTP subsystem.

Unary RPCs create and end listeners.  Sessions are offered on a
stream and carried on a stream of their own.

What it leaves out of packet.v1, and why:

- **No `Register`, no grace period.**  The connection is the client.
  When a connection is lost, sessiond closes its listeners and hangs
  up its sessions, as packet.v1 does with a grace of 0 (5.3).  A
  caller's TCP connection cannot outlive sessiond, so nothing would
  be resumed across a sessiond restart, and a client restart has no
  callers worth keeping.
- **No hold, accept or refuse.**  A caller has connected and logged
  in before it is offered; there is no protocol answer to withhold.
- **No re-attach and no counted bytes.**  A session has one
  attachment.  Its end without a `Disconnect` hangs the caller up.
- **No instance.**  Descriptors are keyed by a secret chosen at each
  start, so one from another instance is unknown (D2 below).
- **No status, ports or monitor.**  No client asks sessiond for them.

## Rules

**The server** is sessiond.  **A client** is a gRPC connection to it.

### Types and descriptors

**T1. Socket address.**  `SocketAddress` is an IP address of 4 or 16
bytes and a port of 0 to 65535.  Port 0 in a `Listen` lets sessiond
choose; `ListenReply.bound` says what it chose.

**T2. Callsign.**  1 to 6 characters from `A`-`Z` and `0`-`9`, upper
case.  A telnet caller types a callsign at the login prompt and an
SSH caller gives one as its user name; both fold to upper case, and
neither may give an SSID.

**T3. Enums.**  Every enum's zero is `*_UNSPECIFIED`, which sessiond
never sends.  A client that reads zero or a value it does not know
treats the field as not known to it.

**T4. Boundary validation.**  A request that breaks T1, a range
stated in the proto, or leaves a required field unset is
`INVALID_ARGUMENT` (`MALFORMED`).  Past the boundary, values are
parsed types on both sides.

**D1. Typed descriptors.**  `Listener` and `Session` each wrap opaque
bytes, and a listener's descriptor never names a session.

**D2. Unforgeable.**  A descriptor is an object number and a MAC over
the object's kind and number, keyed by a secret sessiond chooses at
each start.  A descriptor sessiond did not issue in this run, or one
issued to another connection, is `NOT_FOUND` (`UNKNOWN_DESCRIPTOR`);
the two are not told apart.

**D3. Never reused.**  Listener and session numbers each count up
from 1 for the life of the server.  The numbers appear in sessiond's
logs and in the client's session table; a number names nothing in a
request.

### Errors

**E1.**  A gRPC status reports misuse or a request sessiond cannot
carry out.  Its `google.rpc.ErrorInfo` has domain `terminal.v1` and,
as reason, a `terminal.v1.ErrorReason` value's name without the
`ERROR_REASON_` prefix:

| Status | Reasons |
|---|---|
| `INVALID_ARGUMENT` | `MALFORMED` |
| `NOT_FOUND` | `UNKNOWN_DESCRIPTOR` |
| `ALREADY_EXISTS` | `IN_USE`: another listener of this server holds the address |
| `FAILED_PRECONDITION` | `CANNOT_SERVE`: the address cannot be bound, or the TLS certificate or SSH host key cannot be had; `NOT_ATTACHED_FIRST`; `NOT_WAITING`: the session was attached before, or has ended |
| `ABORTED` | `REPLACED`: a newer `Calls` on the same listener took over |

**E2.**  How a session ended is an event on it (`Closed`), never a
status.  Events carry no free text.

### Listeners

**A1. Listen.**  `Listen` names telnet or SSH and a socket address,
and the server binds it at once.  Telnet may ask for TLS, with PEM
files on sessiond's host or a self-signed certificate, and for SRP-6a
logins.  SSH may name a host key file, which sessiond generates when
it is missing; unset keeps a key for the listener's life only.  The
reply carries the listener's descriptor, its number, the address
bound and the backlog granted.  `service` is a name for sessiond's
logs and nothing else.

**A2. Backlog.**  A caller who has logged in waits in the listener's
backlog until a `Calls` stream takes it: 16 callers unless the
request names 1 to 1024.  A caller arriving at a full backlog is told
"The station is busy; try again later." and hung up.

**A3. Calls.**  `Calls(listener)` delivers each waiting caller once,
as `Offered`.  sessiond takes a caller from the backlog only when the
stream has room for it, so no caller is taken and then lost.  A new
`Calls` on the same listener ends the old one `ABORTED` (`REPLACED`).
Ending a `Calls` stream does not close the listener; its callers
wait in the backlog for the next.

**A4. Offered.**  An offer carries the session's descriptor and
number, the caller's and the listener's socket addresses, the
callsign logged in as, and by protocol:
- telnet: whether the login was proven by a password or an SRP-6a
  proof (`authenticated`), and whether the caller's terminal echoes
  its own typing (`local_echo`);
- SSH: whether the session is a shell or the SFTP subsystem.  An SSH
  caller is always authenticated, by password or by a registered
  public key.

**A5. Close.**  `Close(listener)` stops accepting on the address and
releases it, and hangs up the callers still in its backlog after
telling them "Nothing answers here now.".  It never ends a session
already offered.  It succeeds on a listener already closed.

### Sessions

**S1. Attach.**  `Attach` is a bidirectional call whose first
message names an offered session.  sessiond answers `Attached`, and
then the session's events.  A first message of another kind is
`FAILED_PRECONDITION` (`NOT_ATTACHED_FIRST`); a session attached
before, or ended, is `NOT_WAITING`.

**S2. Up the attachment**, in order: data for the caller, a telnet
session's `binary` (ask the caller for binary transmission both
ways, RFC 856, or leave it; nothing on SSH), and `Disconnect`.

**S3. Down the attachment**, in order: data the caller typed, a
telnet session's `local_echo` when the caller's terminal takes up or
gives up its own echo, and `Closed`, the last event, after which the
stream ends `OK`.

**S4. Disconnect.**  sessiond writes to the caller everything sent
before the `Disconnect` and hangs up; the attachment ends with
`Closed{DISCONNECTED}`.

**S5. Ends.**  `Closed` says why:
- `HUNG_UP`: the caller closed its connection, or its SSH channel;
- `BROKEN`: the caller's connection failed;
- `DISCONNECTED`: the client's `Disconnect` (S4).

**S6. An attachment that ends without `Disconnect`** — cancelled, or
with its connection — hangs the caller up.  A stream that ends
without `Closed` means sessiond has gone.

**S7. Owner gone.**  When a connection is lost, sessiond closes its
listeners (A5) and hangs up every session offered to it, attached or
not.

### Flow control and liveness

**F1.**  Each session is its own stream.  sessiond reads a session's
attachment only as fast as the caller's connection takes it, and
reads the caller's connection only as fast as the attachment takes
it, beyond a fixed queue of 32 messages each way.  Both ends receive
into an HTTP/2 stream window of 16 KiB.

**F2.**  Both ends send HTTP/2 keepalive pings every 20 s, with a
10 s timeout, idle or not.  A connection that misses one is lost
(S7).

### Restarts

**R1. sessiond restarts.**  Its callers' connections end with it.
The client's calls fail `UNAVAILABLE`; it connects again, retrying
from 100 ms, doubling to 30 s, and asks for every listener again.

**R2. The client restarts or loses its connection.**  By S7 the
listeners' addresses are free again at once, and the client's next
connection listens on them anew.

## The service

```proto
// SPDX-License-Identifier: ISC
syntax = "proto3";
package terminal.v1;

service Terminal {
  rpc Listen (ListenRequest)   returns (ListenReply);   // A1
  rpc Calls  (CallsRequest)    returns (stream Offered); // A3
  rpc Close  (CloseRequest)    returns (CloseReply);    // A5
  rpc Attach (stream AttachUp) returns (stream SessionEvent);  // S1
}

message Listener { bytes descriptor = 1; }  // D1
message Session  { bytes descriptor = 1; }

enum ErrorReason {                // google.rpc.ErrorInfo.reason (E1)
  ERROR_REASON_UNSPECIFIED = 0;
  ERROR_REASON_MALFORMED = 1;
  ERROR_REASON_UNKNOWN_DESCRIPTOR = 2;
  ERROR_REASON_IN_USE = 3;
  ERROR_REASON_CANNOT_SERVE = 4;
  ERROR_REASON_NOT_ATTACHED_FIRST = 5;
  ERROR_REASON_NOT_WAITING = 6;
  ERROR_REASON_REPLACED = 7;
}

message SocketAddress {           // T1
  bytes ip = 1;                   // 4 or 16 bytes
  uint32 port = 2;                // 0-65535
}

// ---- Listeners ------------------------------------------------------

message Pem {                     // files on sessiond's host
  string cert = 1;
  string key = 2;
}

message SelfSigned {}

message Tls {
  oneof certificate {
    Pem pem = 1;
    SelfSigned self_signed = 2;
  }
}

message TelnetListen {
  SocketAddress address = 1;
  optional Tls tls = 2;
  bool srp = 3;                   // offer SRP-6a logins
}

message SshListen {
  SocketAddress address = 1;
  optional string host_key = 2;   // a file; unset: a key for this listener's life
}

message ListenRequest {
  oneof protocol {
    TelnetListen telnet = 1;
    SshListen ssh = 2;
  }
  optional uint32 backlog = 3;    // 1-1024; unset: 16 (A2)
  string service = 4;             // for sessiond's logs only
}

message ListenReply {
  Listener listener = 1;
  uint64 number = 2;              // D3
  SocketAddress bound = 3;
  uint32 backlog = 4;             // as granted
}

message CallsRequest { Listener listener = 1; }

message TelnetCaller {
  bool authenticated = 1;         // a password or an SRP-6a proof held
  bool local_echo = 2;            // the caller's terminal echoes its typing
}

message SshCaller {
  enum Channel {
    CHANNEL_UNSPECIFIED = 0;
    CHANNEL_SHELL = 1;
    CHANNEL_SFTP = 2;             // the subsystem's bytes
  }
  Channel channel = 1;
}

message Offered {                 // A4
  Session session = 1;
  uint64 number = 2;              // D3
  SocketAddress remote = 3;       // the caller
  SocketAddress local = 4;        // the listener's address
  string user = 5;                // T2
  oneof protocol {
    TelnetCaller telnet = 6;
    SshCaller ssh = 7;
  }
}

message CloseRequest { Listener listener = 1; }
message CloseReply {}

// ---- Sessions -------------------------------------------------------

message Attach { Session session = 1; }
message Disconnect {}             // S4

message AttachUp {
  oneof message {
    Attach attach = 1;            // first, and only first (S1)
    bytes data = 2;
    bool binary = 3;              // telnet only (S2)
    Disconnect disconnect = 4;
  }
}

message Attached {}

message Closed {                  // S5
  enum Reason {
    REASON_UNSPECIFIED = 0;
    REASON_HUNG_UP = 1;
    REASON_BROKEN = 2;
    REASON_DISCONNECTED = 3;
  }
  Reason reason = 1;
}

message SessionEvent {
  oneof event {
    Attached attached = 1;        // first (S1)
    bytes data = 2;
    bool local_echo = 3;          // telnet only (S3)
    Closed closed = 4;            // last (S3)
  }
}
```

## The client in urf

`urf::terminal` is the client ubbnode uses.  The wire types stay
inside it; what it takes and gives are urf's parsed types.

- `terminal::Listen` is a listener to ask for: telnet on a socket
  address with its TLS and SRP, or SSH with its host key, and the
  service that answers it.  `terminal::listens(&config)` reads them
  from the station configuration's `services.telnet`,
  `services.ssh` and spawn services' `address tcp`.
- `terminal::Handle::spawn(address, listens, router)` starts the
  task that holds the connection.  The task listens, keeps one
  `Calls` stream per listener, attaches each session offered, and
  hands it to the router as `transport::Info` and
  `circuit::Circuit`.  When a call fails or a stream ends it closes
  its listeners, and connects again as R1 says.  Dropping the
  handle ends the task.
- A session's `Circuit` sends data and `Terminal::Binary` up its
  attachment, and reads data, `Terminal::LocalEcho` and `Closed`.
  `HUNG_UP` and `DISCONNECTED` read as `circuit::Reason::Normal`,
  `BROKEN` as `LinkFailure`, and a stream ending without `Closed` as
  `EngineFailure`.  Dropping the circuit or disconnecting it sends
  `Disconnect` after what was sent before it.
- `Info.protocol` is `Telnet`, `Ssh` or `Sftp`; `remote` and `local`
  are `Address::Socket`; `user` is the callsign logged in as;
  `circuit` is the session's number; `service` is the listener's.

## Testing

- sessiond's tests drive the service over a Unix socket: a telnet
  and an SSH caller logged in are offered with their callsigns and
  flags; data, `binary` and `local_echo` reach the other side;
  `Disconnect`, a caller's hang-up and a reset end the session as
  S5 says; a dropped attachment hangs up; `Close` and a lost
  connection free the address; descriptors from another connection
  or never issued are `UNKNOWN_DESCRIPTOR`; a second `Calls`
  replaces the first.
- urf's tests pin the conversions: socket addresses, listen
  requests both ways, offers to `Info`, and session events to what a
  `Circuit` reads.
- ubbnode's `tests/terminal.rs` runs sessiond and ubbnode as
  processes: telnet and SSH logins reach the node prompt, `B` ends
  the session with the connection closed, and after sessiond is
  killed and started again a telnet login reaches the prompt again.
