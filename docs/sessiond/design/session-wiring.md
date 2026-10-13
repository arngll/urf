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
their windows, timers and digipeating, live in the protocol engine
(packetd) behind the gRPC session interface
([session-interface.md](session-interface.md)); nothing here sees a
frame.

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
engine's gRPC stream), so it is a trait, and `recv` takes `&mut self`:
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
`Close { reason, detail }`, per
[session-interface.md](session-interface.md).

### Where circuits come from

- **The engine.**  `core::engine` opens one gRPC stream per circuit:
  `connect` for a call the station places, `accept` for one a
  listener answers.  The stream's request side is the channel the
  `Sender` writes to, drained by `circuit::requests`, which ends the
  stream with `Disconnect` when the token is cancelled or the sender
  dropped; its response side is the `Reader`
  (`engine::circuit::Stream`), which turns the engine's `Data`,
  `Reset` and `Close` messages into `Received`.  The engine's
  per-circuit window is the only queue: a `Sender` holds at most
  `circuit::QUEUE` chunks ahead of it, so backpressure is the
  engine's RNR or choke, not a buffer of ours.
- **The terminals.**  sessiond's own telnet and SSH listeners
  (`apps::terminals`) make an in-memory `transport::pair` per
  logged-in caller and offer one end to whoever accepts the listener
  over the same session interface; ubbnode takes it as any other
  circuit.
- **Tests** use `transport::pair` directly, or a `Reader` that
  scripts what a session hears.

### Arrival

`Connector::listen(router)` hands each accepted circuit to the
`Router` (`apps::session_router::ServiceRouter`) with its `Info`:
who called, what they called, over which protocol and port.  The
router resolves the called address against the station's
`Destinations`, records the session, and spawns the session in the
service's initial mode over the circuit; a caller it cannot name or
will not serve is disconnected with a line saying why.

### CTEXT

Node mode sends CTEXT the first time a session enters it, before its
prompt, whatever the transport: an AX.25 link, a NET/ROM, INP3 or
ROSE circuit, telnet, SSH or the web terminal.  A return to the node
from the BBS, chat or a call gets the prompt alone.  The transports
greet no one; the engine sends nothing either, and the session
interface has no CTEXT.

### Disconnect

- **Remote disconnect:** the engine sends `Close` on the stream; the
  session's `recv()` returns `Received::Closed` with the reason.
- **User BYE:** the session calls `circuit.disconnect()`; the token
  fires, the request stream ends with `Disconnect`, and the engine
  takes the link down.
- **Engine gone:** the stream ends without a `Close`; `recv()`
  returns `Received::Closed` with `EngineFailure`.

All paths converge: the session sees the end through `recv()`, and
what it had written before hanging up is delivered first
(session-interface.md).
