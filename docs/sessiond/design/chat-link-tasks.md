# Chat Link Task Architecture

## Problem

The chat system's inter-node link management is tangled into the chat
task's select loop: bridge spawning, retry scheduling, disconnect
handling, and data forwarding are all interleaved with engine command
dispatch.  The timer-based reconnection polls every 10 seconds and
uses a tick counter for fixed 120-second backoff — wasteful and
inflexible.

The link protocol these tasks speak, and what it must hold to, is
specified in [chat-link-model.md](chat-link-model.md).

## Design

Each configured chat link gets its own **link task** that owns the
full lifecycle: connect, bridge, disconnect, backoff, retry.  The
chat task becomes a thin command dispatcher that spawns link tasks
at startup and communicates with them via channels.

### Per-link task

The link task runs a loop:

```
loop {
    dial (via the Connector), or take a circuit answered for this link
    on success:
        notify engine (LinkTaskUp, or LinkAnswered)
        bridge loop: forward data bidirectionally, until the circuit
            ends, the engine sends Close, or a newer answered circuit
            replaces it; when the engine sends Linked, drain outbox →
            send non-expired messages
    on disconnect / failure:
        notify engine (LinkDisconnected / LinkConnectFailed)
        sleep(backoff_delay), or wake for an answered circuit
        increment retry count
}
```

The task owns:

- **Outbox** (`VecDeque<(Instant, LinkMessage)>`): bounded queue of
  outbound messages from the engine.  When a message arrives on the
  inbound channel and the queue is at capacity, the oldest entry is
  evicted.  The outbox is replayed on a new circuit only once the
  engine sends `Outbound::Linked`: a LinBPQ callee drops a link whose
  first line is not `*RTL`, and a LinBPQ caller drops one whose reply
  to `*RTL` is not `OK`.  Messages older than the TTL are discarded
  during that drain.  This is task-local state — no shared
  data structures, no coordination.

- **Backoff state** (`Backoff`, and the task's `rng`): exponential
  backoff computed as `min(5s * 2^(n-1), 300s)`, plus a delay drawn
  from zero to half that, so two ends that failed together do not call
  together again.  Reset when the engine says the link is linked
  (`Outbound::Linked`), not when a circuit connects: one that dies
  before `OK` counts as a failure.  See
  [chat-link-model.md](chat-link-model.md) on a simultaneous call.

- **Loop wait** (a second `Backoff`): a link the engine closes as a
  loop (`Outbound::Close(Ending::Looped)`: a node heard of on two
  links, or `OK` from a node that became known meanwhile) waits a
  minute, then twice as long each time, up to ten minutes, as CONVERS
  does.  It starts over once a link stays linked ten minutes.  On a
  triangle whose links come up at once, the ends that closed a link
  wait while the node they cut off calls back after the usual 5
  seconds, so the triangle settles into a tree rather than coming up
  together again ([chat-link-model.md](chat-link-model.md), Breaking
  loops).

- **Inbound channel** (`mpsc::Receiver<Outbound>`): receives
  outbound messages from the engine via the chat task.  The engine
  calls `send_to_link` which sends on the corresponding
  `mpsc::Sender`.  `Outbound::Close` asks the task to end the
  circuit once what is queued ahead of it is sent; one that arrives
  while the link is down is dropped, so a replayed outbox cannot
  close the next circuit.

- **Answered channel** (`mpsc::Receiver<Circuit>`): a circuit from
  this link's node, answered by the chat service.  The router asks
  `Handle::answer`, which knows each configured link's node; a
  caller that is not one is handed back and becomes a chat user.
  As in LinBPQ's `rtloginl`, a newer circuit replaces the one the
  task has: the engine's `link_answered` drops the old link's users
  and nodes before it waits for the caller's `*RTL`.  It first sends
  `[BPQChatServer-` and our version `]`, as LinBPQ's chat server does
  on every circuit it answers: a LinBPQ caller sends `*RTL` only once
  it has read that line, and takes the text after the dash as our
  version (`ProcessChatConnectScript`, `HanksRT.c` 3807-3826).

### Chat task simplification

The chat task:

1. Spawns one link task per configured link at startup.
2. Holds `mpsc::Sender<Outbound>` per link for outbound data.
3. Receives `LinkTaskUp` / `LinkAnswered` / `LinkDisconnected` /
   `LinkConnectFailed` as commands from link tasks.
4. Forwards those to the engine for state bookkeeping.
5. No longer manages bridge tasks, retry scheduling, or the
   `link_data_rx` aggregation channel.

### Engine changes

- `timer_tick()` returns `()` — only sends keepalives, no connect
  requests.
- `link_connect_failed()` / `link_disconnected()` return `()`: the
  link task manages its own retry; the engine only tracks the link's
  state, and `link_connected()` puts any link into `Greeting`, since
  the task's word that the session is up is what counts.
- `/F` sets idle links `Connecting` and raises a flag the chat task
  reads after every user input (`take_link_wake()`) to wake the link
  tasks.
- `make_links()` deleted.
- `delay_counter` field replaced by `retry_count` on `Link`.
- `LinkState::Failed` removed — failure transitions to `Idle`.

### Message queue parameters

- `queue_capacity`: max buffered messages per link (default 64).
- `message_ttl`: max age for delivery on reconnect (default 60s).

Both are per-link, derived from chat config.

### Data flow

The bridge strips the CR line delimiter before decoding a `LinkMessage`.
Empty lines produce no message. Structured chat frames are decoded as
frames; other lines retain their complete text as handshake messages.
Only the exact handshake strings `OK` and `*RTL` advance the engine's
handshake state. A line beginning with either string and additional text
must not be shortened into a successful handshake.

Frame decoding splits the positional fields according to the frame type.
Join, Leave, UserInfo, Send and NodeLink have three fields; Data, Topic and
Keepalive have two; NodeUnlink, Poll and PollResp have one. The final field
retains its complete text, including spaces. This preserves multiword QTH,
topics, messages and version strings for the engine and for relaying, matching
the field splitting in LinBPQ's `HanksRT.c` `chkctl`.

```
Engine ──send_to_link──▸ mpsc::Sender ──▸ Link Task
                                            │
                                     VecDeque (outbox)
                                            │
                              ┌─────────────┴─────────────┐
                              │  connected?                │
                              │  yes: pop → TTL filter     │
                              │        → send on wire      │
                              │  no:  buffer, evict oldest │
                              └───────────────────────────┘
```

### Force-reconnect

`/F` command: chat task sends a cancel signal to each link task
(via `CancellationToken` or a command channel), causing it to
break out of backoff sleep and immediately retry.

### Keepalives

Keepalives remain on the 10-second timer in the chat task's select
loop via `engine.timer_tick()`.  They are sent through the same
`mpsc::Sender` per link, flowing through the link task's outbox.
