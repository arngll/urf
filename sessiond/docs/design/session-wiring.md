# Session Wiring: Transports, Links, and Sessions

## Problem

The L2/L4 session wiring was a patchwork — each connection type
had its own channel topology, cancel token hierarchy, and
disconnect sequence.  The root cause: rigid OSI-style layering
(L2 → L3 mux → L3 → L4 → session) on a stack where the layers
aren't cleanly separable.

## Architecture

### Transport boundary, not layer boundary

The abstraction boundary is at the **transport** level.  Both
AX.25 connected-mode links and NET/ROM circuits are transports.
They present the same `transport::Circuit` to the session layer.
Sessions don't know which transport they sit on.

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

### AX.25 subsystem

```
Mac (per port, async, owns hardware)
  │
  │ frame channel (justified: async hardware boundary)
  ▼
ax25::Ax25 (one task, link table + fan-out)
  │
  │ dispatches to per-link tasks by (src, dst, digis)
  ▼
ax25::Link (per link, owns full lifecycle)
  ├── Protocol state (windowing, timers, queues, stats)
  ├── PID demux (match on Payload variants)
  │     ├── Netrom → netrom_tx channel
  │     └── Text → link_to_session_tx channel
  ├── ax25::Transport (Arc-shared session handle)
  └── Session (holds Arc<dyn transport::Adapter>)
```

### ax25::Link

One struct per connected-mode link.  Owns all state:

- **Protocol state** — addressing (remote, local, digis),
  windowing (seq_mode, window), outbound fragment
  (`pending_frag`), retry config (t1_value, retries,
  max_retries), stats, compression, flow control (paclen),
  default_pid.  These were previously in
  `protocol::l2::link::Link` — now folded directly into
  `ax25::Link`.

- **Channels** — `session_to_link_rx` (outbound data from
  session), `link_to_session_tx` (inbound text to session),
  `netrom_tx` (PID=0xCF routing), `frame_rx` (frames from
  AX.25 subsystem).

- **Infrastructure** — link_layer (TX handle), port, DCD watch,
  port_counters, cancel token, CTEXT config, connected oneshot.

- **Transport handle** — `Arc<ax25::Transport>`, created in
  `Link::new()`.  The session gets a clone via
  `link.transport()`.

The free functions (`run_connected_loop`, `run_outgoing_link`,
etc.) are methods on `Link`.  The helper `drain_ring` (free
function) delivers frames from the receive ring to the session
channel and the NET/ROM task.
`Link::new()` creates the struct and the transport handle.
The caller spawns `link.run()`.

### ax25::Transport

The session-facing handle.  Implements `transport::Adapter`.
Shared via `Arc`.

```rust
pub struct Transport {
    session_to_link_tx: mpsc::Sender<Bytes>,
    link_to_session_rx: Mutex<mpsc::Receiver<Bytes>>,
    cancel: CancellationToken,
}
```

- `send().await` — pushes to `session_to_link_tx.send().await`.
  Blocks if the link's input channel is full (backpressure from
  session to link).
- `recv().await` — reads from `link_to_session_rx` (behind
  Mutex, uncontended — only the session reads).  Returns
  `Received::Closed` when the link task drops the sender.
- `disconnect()` — cancels the token.

Created by `Link::new()`.  Handed out via `link.transport()` —
either immediately for outgoing user connects, or lazily when
the first text frame triggers session creation.

### PID demux

The link task matches on `Payload` variants (parsed at frame
parse time — no raw PID bytes in interior code):

- `Payload::Text(bytes)` → `link_to_session_tx.try_send()`.
  If the channel is full, delivery stops at the ring head.
- `Payload::Netrom(bytes)` → `netrom_tx.try_send()`.
  Fire-and-forget (NET/ROM channel is large and non-blocking).
- Other → drop silently.

Dispatched by `drain_ring` (called after every I-frame
received).  `window.rx_full()` drives the RNR/RR decision:
when the receive ring is full the next supervisory response is
RNR; once `drain_ring` empties the ring head the response
reverts to RR.  There is no separate `busy` field.

### Backpressure

**Inbound (wire → session):** `drain_ring` calls
`link_to_session_tx.try_send()` for each Text frame at the
ring head.  If the session channel is full, delivery stops and
the frame stays at the ring head.  `window.rx_full()` returns
true while undelivered frames sit in the ring, causing the next
supervisory frame to be RNR.  When `drain_ring` succeeds on the
next pass the ring empties and RR is sent.  Channel capacity
(`FROM_LINK_CAPACITY = 1024`) provides hysteresis — large
enough that slow sessions don't trigger RNR on NET/ROM traffic
sharing the link.

**Outbound (session → wire):** `transport.send().await` blocks
until `session_to_link_tx.send()` succeeds.  The link task
reads from `session_to_link_rx` in its select loop, wraps with
`link.default_pid`, and stores in `pending_frag`.  The connect
loop drains `pending_frag` when the window has room, splitting
at PACLEN if necessary.  If the session is faster than the link,
it blocks in `send()` (back-pressured by the small
`TO_LINK_CAPACITY = 8` channel).

### NET/ROM as a peer transport

NET/ROM is a peer transport, not a layer on AX.25.

- **Inbound:** link task sees PID=0xCF → `netrom_tx` channel.
- **Outbound:** netrom subsystem → neighbor's data channel.
- **Circuit tasks** will implement the same `transport::Adapter`
  trait (as `netrom::Transport`), so sessions are polymorphic.
- Circuit lifecycle is independent of L2 link lifecycle.

### Justified channels

1. **Mac ↔ AX.25 subsystem.**  Port hardware is async.
2. **AX.25 subsystem ↔ link task.**  Fan-out to independent
   timer-driven tasks.
3. **Link task ↔ session** (inside Transport).  Session's
   async send/recv.  SPSC in each direction.
4. **Link task ↔ NET/ROM subsystem.**  Shared routing state.

### CTEXT

Node mode sends CTEXT the first time a session enters it, before its
prompt, whatever the transport: an AX.25 link, a NET/ROM, INP3 or
ROSE circuit, telnet, SSH or the web terminal.  A return to the node
from the BBS, chat or a call gets the prompt alone.  The transports
greet no one; the engine sends nothing either, and the session
interface has no CTEXT.

### Disconnect

- **Remote DISC:** link task exits → channels close → session's
  `recv()` returns `Received::Closed`.
- **User BYE:** session calls `circuit.disconnect()` → cancel
  token fires → link task sends DISC → exits.
- **Timeout:** link task exhausts retries → exits → channels
  close.

All paths converge: link task exits, channels close, session
sees the closure through `recv()`.

## Open bugs

- **dsvo.3** (P1): L2 self-connect guard.  Fixed in 1mac.5.
- **dsvo.4** (P0): Outgoing L2 data path.  Fixed by the
  connected loop rewrite (1mac.10).
- **dsvo.5** (P1): Digipeated L2 connect hangs.

## Status

Completed:
- 1mac.1: transport::Adapter trait defined.
- 1mac.5: L2/L3 AX.25 collapsed into one subsystem.
- 1mac.9: Payload enum in FrameBody (PID parsed at frame level).
- 1mac.6: ax25::Link struct owns all state (protocol fields folded
  from protocol::l2::link::Link, task infrastructure from Channels).
  Free functions are methods.  ax25::Transport implements
  transport::Adapter (async send/recv, disconnect via cancel token).
  Channels and ChannelAdapter deleted.  protocol::l2::link::Link
  gutted.  ConnectResult uses Arc<dyn transport::Adapter>.
- 1mac.10: Connected loop rewrite.  No internal queues — receive
  ring + pending_frag only.  drain_ring dispatches by Payload
  variant.  rx_full() drives RNR (no busy field).  FROM_LINK_CAPACITY
  = 1024 (was 32).  reserve()-based round-robin TX.

Remaining:
- Wire lazy session creation (factory for incoming links).
- NET/ROM circuit Transport impl (1mac.7).
