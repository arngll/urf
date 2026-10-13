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
        make the circuit's channel; notify engine (LinkTaskUp, or
            LinkAnswered), handing it the sender
        bridge loop: forward data bidirectionally, until the circuit
            ends, the engine sends Close, or a newer answered circuit
            replaces it
    on disconnect / failure:
        notify engine (LinkDisconnected / LinkConnectFailed)
        sleep(backoff_delay), or wake for an answered circuit
        increment retry count
}
```

The task owns:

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

- **Circuit channel** (`mpsc::Receiver<Outbound>`, 64 slots): one
  per circuit.  The task makes it when a circuit comes up and hands
  the sender to the engine with `LinkTaskUp` or `LinkAnswered`; the
  engine drops it on `LinkDisconnected`.  What the engine sends for a
  circuit goes only to that circuit: a frame sent for a circuit that
  has ended is discarded with its channel, and never reaches the next
  one, which starts from an empty told set at both ends
  ([chat-link-told.md](chat-link-told.md)).  Nothing is buffered while
  the link is down.  `Outbound::Close` asks the task to end the
  circuit once what is queued ahead of it is sent.

  The channel stays bounded, so a slow circuit cannot grow the
  engine's memory.  The engine queues a told-set change, a node link
  or a join with its topic, only when every frame of it fits
  (`try_reserve_many`); a change that does not fit is not sent and is
  not recorded in the link's told set, and neither is any change after
  it in that comparison.  The next comparison sends the difference
  again: any change to the node's state runs one, and so does the
  chat task's 10-second timer (`timer_tick`), so a link whose channel
  was full catches up even when nothing else changes.

  Told-set changes, keepalives, poll answers and relayed text leave
  three slots free (`CONTROL_SLOTS`), and are dropped rather than take
  them.  The handshake lines, a close's reason, `Outbound::Close` and
  `Outbound::Linked` may use them, so a full channel never loses a
  close: a circuit sends at most `Linked`, then a reason and `Close`.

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
Engine ──try_send / try_reserve_many──▸ circuit's mpsc::Sender (64)
                                            │
                                            ▼
                               Link Task bridge ──▸ circuit
```

### Force-reconnect

`/F` command: chat task sends a cancel signal to each link task
(via `CancellationToken` or a command channel), causing it to
break out of backoff sleep and immediately retry.

### Keepalives

Keepalives remain on the 10-second timer in the chat task's select
loop via `engine.timer_tick()`, which also compares every linked
link's told set with what it is due.  Keepalives go on the circuit's
channel like any other frame.
