# Session Wiring: Transports and Sessions

## Problem

The L2/L4 session wiring was a patchwork — each connection type
had its own channel topology, cancel token hierarchy, and
disconnect sequence.  The root cause: rigid OSI-style layering
(L2 → L3 mux → L3 → L4 → session) on a stack where the layers
aren't cleanly separable.

## Architecture

### Transport boundary, not layer boundary

The abstraction boundary is at the **transport** level.  An AX.25
connected-mode link, a NET/ROM, INP3 or ROSE circuit, a telnet or
SSH connection: each is a transport, and each presents the same
`transport::Circuit` to the session layer.  Sessions don't know
which transport they sit on.  The links and circuits themselves,
their windows, timers and digipeating, live in packetd behind `packet.v1`
([packet-api.md](../../packetd/design/packet-api.md)); telnet and SSH
live in stationd ([session-manager.md](session-manager.md)).  Nothing
here sees a frame.

### transport::Circuit

```rust
pub struct Circuit { sender: Sender, reader: Box<dyn Reader> }

#[derive(Clone)]
pub struct Sender { tx: mpsc::Sender<Bytes>, closed: CancellationToken }

#[async_trait]
pub trait Reader: Send + Sync {
    async fn recv(&mut self) -> Result<Received, Error>;
}
```

A circuit is two halves.  Every transport sends the same way, through
a bounded channel and a cancellation token, so the sending half is
one concrete type that clones wherever something writes.  Only the
reading half differs (an in-memory pair's `mpsc::Receiver`, the
gRPC stream from packetd), so it is a trait, and `recv` takes `&mut self`:
the one task that reads owns it, and no receiver sits behind a lock.
Where one task writes and another reads, `Circuit::split` gives each
its half.

The session owns its `transport::Circuit` and calls:
- `send().await` — pushes data toward the wire.  Blocks if the
  transport's input buffer is full (backpressure).
- `recv().await` — pulls from the wire.  Blocks until something
  arrives.  Returns `Received::Data`, `Received::Reset` when the
  link beneath started over, or `Received::Closed` with the reason
  when the far end or the transport ended the conversation.
- `disconnect()` — non-blocking teardown request.

`transport::Error` is only `Disconnected`: this side hung up.  Why
a conversation ended from the other side is `Received::Closed`'s
`Close { reason, detail }`, which `urf::packetd` makes of the cause in
the circuit's `Closed` in
[packet-api.md](../../packetd/design/packet-api.md).  `Received`,
`Close` and their companions are `urf::types::circuit`, below the
packet client and the in-process circuits alike.

### Where circuits come from

- **packetd.**  `urf::packetd::Protocol` takes each circuit from
  `urf::packet`: `Handle::dial` for a call the station places, and the
  answer to what rings at an `Endpoint` for one it takes.  `adapt`
  (`urf/src/packetd/circuit.rs`) makes it a
  `transport::Circuit`: one task writes what the `Sender` sends to the
  circuit's `Writer`, in packets of the circuit's paclen, and ends
  with `Disconnect` once the token is cancelled or the sender dropped,
  after what was sent before; another reads the circuit's packets,
  resets and losses into the `Reader`.  The
  circuit's attachment window is the only queue: a `Sender` holds at
  most `circuit::QUEUE` chunks ahead of it, so backpressure is
  packetd's RNR or choke, not a buffer of ours.
- **The terminals.**  stationd serves telnet, SSH and the web
  terminal itself, and offers each logged-in caller to its router as
  a circuit.
- **Tests** use `transport::pair` directly, or a `Reader` that
  scripts what a session hears.

### Arrival

`Protocol::listen(router)` answers each call that rings at one of the
station's endpoints and hands its circuit to stationd's `Router` (`stationd/src/router.rs`) with its `Info`: who called, what
they called, over which protocol and port.  The router resolves the
called address against the station's `Destinations`, refuses a barred
caller, and has the session manager spawn the service's program over
the circuit, with the attachment and environment
[session-manager.md](session-manager.md) 4.1.1 and 4.6 give; a caller
it cannot name or will not serve is disconnected with a line saying
why.  A program stationd spawns places its calls through station.v1
`Call` (session-manager.md 4.5), and stationd places them on its own
attachment.

### CTEXT

Node mode sends CTEXT the first time a session enters it, before its
prompt, whatever the transport: an AX.25 link, a NET/ROM or ROSE
circuit, telnet, SSH or the web terminal.  A return to the node
from the BBS, chat or a call gets the prompt alone.  The transports
greet no one; packetd sends nothing either, and the session
interface has no CTEXT.

### Disconnect

- **Remote disconnect:** the circuit closes; the session's `recv()`
  returns `Received::Closed` with the reason.
- **User BYE:** the session calls `circuit.disconnect()`; the token
  fires, the writer sends `Disconnect`, and packetd takes the link
  down.
- **packetd gone:** the circuit ends without a cause packetd gave;
  `recv()` returns `Received::Closed` with `DaemonFailure`.

All paths converge: the session sees the end through `recv()`, and
what it had written before hanging up is delivered first (packet-api.md,
orderly disconnect).

## Calls in and out

What urf does with the circuits packetd gives it, written down from
building it, so the next reader does not rediscover them:

* **A caller is the operator packetd names, else the address.**
  `urf::session::Info` names each end as `packet.v1` does — a
  station or an X.121 number — and the operator behind the circuit
  where the caller's `user` reports one.  No service addresses an X.121
  number, and a ROSE endpoint always names a callsign, so over ROSE the
  node answers at each of the ROSE node's addresses, for calls to the
  station callsign or to the ROSE node's own; a call to another
  callsign there is refused.  The addresses are those the station's
  configuration states, and when it states no identity at all they are
  read from packetd's, which `packetctl` set, and read again every
  thirty seconds.  A NET/ROM or ROSE caller gets a session as that
  operator, with the node or the X.121 number as the session's remote.
* **A link the node places names who placed it.**  `CONNECT` places
  an AX.25 link from the callsign of the user who typed it, as LinBPQ
  does (`Cmd.c`, `CMDC00`), so the far end hears and lists the
  operator rather than the node.  Every user calls with the SSID
  flipped, 15 less the SSID, whether they arrived over the air or by
  telnet, SSH or the web, so the same callsign and SSID are not on
  the air twice; stationd places the call and refuses one whose
  source is any of the station's own callsigns
  ([session-manager](session-manager.md) 4.5).  The far end decides
  what an arriving link is for
  by the callsign that sent it: LinBPQ takes a link from a station it
  knows as a node, from a NODES broadcast, to be an inter-node link
  and expects NET/ROM on it, so a node whose only callsign is its
  NET/ROM one cannot reach LinBPQ's node prompt over AX.25 at all.
  packetd places a call from any callsign another client does not
  hold (packet-api.md, HO1) and delivers the answers to the link it
  holds.
* **The node's own alias is the `netrom` block's.**  A NET/ROM
  listener advertises the aliases the services configure, each with
  its configured quality.  The node's alias is not one of them: it is
  half of the NET/ROM identity, `netrom { id "N7LEM-3"; alias
  "LEMHUB" }`, in station.kdl and packetctl.kdl alike, which stationd
  or packetctl gives packetd with `Configure`, and it is the alias in
  the header of every NODES broadcast packetd sends (Dan, 2026-10-17,
  urf-6ku.82; until then the node service named it as an `address
  netrom`, after Dan, 2026-09-15: KZPAD is the name of a NET/ROM
  endpoint, not the node alias).  The prompt and INFO show the same
  alias.  A service's alias is a different matter: a
  NET/ROM connect request names a callsign, not an alias, so an
  alias advertised as reaching the node's own callsign arrives as a
  circuit to that callsign and packetd cannot report the alias as
  what was called.  LinBPQ pairs each application alias with the
  application's own callsign, and so does urf: a service's aliases
  are advertised as reaching the service's own callsign, by a NET/ROM
  listener on that callsign, and a service that advertises an alias
  without answering on a callsign is a configuration error
  ([services-config.md](services-config.md)).

* **A port is its name; its number is the node's.**  urf numbers the
  ports by the order `Ports` reports them in, which is the order
  packetd's configuration names them, and shows those numbers to
  operators as a node's PORTS command always has.  Within urf,
  `port::Name` identifies a port of packetd's and `port::Num` is its
  position in the offered list, starting at one.  Names are opaque
  and case-sensitive; conversion does not trim or normalize them.
  Configuration, gRPC replies and stored records convert names at
  their boundaries.  Sessions, routing, monitoring and beacons retain
  the type until a wire, storage or display boundary needs text.
* **An X.121 address is dialled as the bare number.**  At the node
  prompt it is `C 2043651001`, or with the callsign called there,
  `C 2043651001 VK2DOT-9`, beside `C <callsign>` and
  `C <port> <callsign> [VIA ...]`.  A port is 1-65535 and an address
  is ten digits, so the two never collide: a run of ten digits is the
  address, a shorter run is a port, and a longer run is neither, so an
  address typed with a digit too many is reported as such rather than
  read as a port with leading zeros.  The lexer keeps the digits as
  typed, so no marker before the address is needed.
