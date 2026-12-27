# Chat Link Task Architecture

## Problem

`chatd` keeps a link to each configured BPQ chat node.
It has to dial each link, carry data over it, notice when it drops, and
dial it again.  If the chat task did all of that itself, starting links,
scheduling retries, handling disconnects and forwarding data would be
interleaved with command dispatch in one select loop.  Retrying from
that loop's 10-second timer, with a fixed delay, would also be wasteful
and inflexible.

[chat-link-model.md](chat-link-model.md) specifies the protocol spoken
on a link, and the properties it must keep.  In outline, the caller
opens a link by sending `*RTL` and the other end answers `OK`, after
which the link is *linked*.  Each end then tells the other which nodes
and users it can reach.  What an end has told a link so far is that
link's *told set* ([chat-link-told.md](chat-link-told.md)).

## Design

Each configured chat link has its own **link task** (`LinkTask` in
`chatd/src/chat/task.rs`), which handles the link's full lifecycle:
connect, bridge, disconnect, backoff, retry.  The chat task starts the
link tasks at startup, dispatches commands, and communicates with the
link tasks over channels.  The chat state itself, including the state of
each link, is in `Server` (`chatd/src/chat/server.rs`), which the
chat task owns.

### Per-link task

The link task runs a loop:

```
loop {
    dial (via packetd), or take a circuit answered for this link
    on success:
        make the circuit's channel; notify the server (LinkTaskUp, or
            LinkAnswered), handing it the sender
        bridge loop: forward data bidirectionally, until the circuit
            ends, the server sends Close, or the server lets a newer
            answered circuit replace it
    on disconnect / failure:
        notify the server (LinkDisconnected / LinkConnectFailed)
        sleep(backoff_delay), or wake for an answered circuit or /F
}
```

The task owns:

- **Backoff state** (`Backoff`, and the task's `rng`).  The delay is
  exponential, `min(5s * 2^(n-1), 300s)`, plus a random delay between
  zero and half of that, so that two ends that failed together do not
  call together again.  It is reset when the server reports that the
  link is linked (`Outbound::Linked`), and not when a circuit connects,
  so a circuit that dies before `OK` counts as a failure.  See
  [chat-link-model.md](chat-link-model.md) on a simultaneous call.

- **Loop wait** (a second `Backoff`).  The server closes a link as a
  loop (`Outbound::Close(Ending::Looped)`) when a node is heard of on
  two links, or when `OK` comes from a node that became known through
  another link in the meantime.  The task then waits a minute, and twice
  as long each further time, up to ten minutes, as CONVERS does.  The
  wait starts over once a link has stayed linked for ten minutes.  On a
  triangle whose links come up at once, the ends that closed a link are
  still waiting when the node they cut off calls back after the usual 5
  seconds, so the triangle settles into a tree rather than coming up
  together again ([chat-link-model.md](chat-link-model.md), Breaking
  loops).

- **Circuit channel** (`backlog::Reader<Outbound>`, from
  `chatd/src/backlog.rs`), one per circuit.  The task makes it when a
  circuit comes up and hands the writing end to the server with
  `LinkTaskUp` or `LinkAnswered`; the server drops it on
  `LinkDisconnected`.  What the server sends for a circuit goes only to
  that circuit.  A frame sent for a circuit that has ended is discarded
  with its channel.  It must not reach the next circuit, because that
  one starts from an empty told set at both ends.  Nothing is buffered
  while the link is down.  `Outbound::Close` asks the task to end the
  circuit once everything queued ahead of it has been sent.

  The channel is bounded, so a slow circuit cannot grow the server's
  memory.  A circuit has fallen behind when 64 or more items have been
  waiting for longer than a minute, or when 1024 are waiting.  What was
  waiting is then discarded, and the task ends the circuit and dials
  again after the usual backoff.  When the server compares the told set
  with what the link should be told, it sends each difference as a
  change, such as a node link, or a join with its topic.  It records a
  change in the told set only if it could queue every frame of it.  If
  it could not, it records neither that change nor any later one in the
  same comparison.

- **Answered channel** (`mpsc::Receiver<Circuit>`), which carries
  circuits on which this link's node called us.  stationd passes `chatd`
  each call for chat that comes from another chat node
  ([conferences](conferences.md), "The links"), and `chatd` answers it
  and gives the circuit to `Handle::answer`, which knows the node of each
  configured link.  If the caller is not one of them, but is a chat node
  that a link has told us of, it is told that no chat link to it is
  configured here, and is disconnected.  Any other caller's circuit is
  handed back and disconnected.  That happens only if the node was
  forgotten between stationd's question and the answer, because stationd
  gives a person's call to `ubbnode`.

  As in LinBPQ's `rtloginl`, a newer circuit replaces the one the task
  has: the server's `link_answered` drops the old link's users and nodes
  before it waits for the caller's `*RTL`.  There is one exception.
  While our own call is waiting for `OK`, the task asks the server
  (`Server::may_replace`) whether to yield, and if our callsign orders
  before the caller's, it does not.  The task then tells the caller that
  the link is refused and disconnects the newer circuit
  ([chat-link-model.md](chat-link-model.md), Where `chatd` does not
  follow LinBPQ).

  On a circuit it answers, the server first sends a line made up of
  `[BPQChatServer-`, our version and `]`, as LinBPQ's chat server
  does on every circuit it answers.  This is necessary because a LinBPQ
  caller sends `*RTL` only once it has read that line.  The caller takes
  the text after the dash as our version (`ProcessChatConnectScript`,
  `HanksRT.c` 3807-3826).

### Chat task

The chat task:

1. Spawns one link task per configured link at startup.
2. Holds, through `Server`, a `backlog::Writer<Outbound>` for each link
   that is up.
3. Receives `LinkTaskUp` / `LinkAnswered` / `LinkDisconnected` /
   `LinkConnectFailed` as commands from link tasks.
4. Passes those to the server, which keeps each link's state.

### Link state in the server

The server tracks the state of each link but never retries one, because
each link task manages its own retries:

- `timer_tick()` compares told sets and sends keepalives.  It never asks
  for a connection.
- `link_connect_failed()` and `link_disconnected()` set the link to
  `Idle`.
- `link_connected()` puts a link into `Greeting` whatever state it was
  in, because the task knows for certain that the circuit is up.

### Data flow

The bridge strips the CR line delimiter before decoding a `LinkMessage`.
Empty lines produce no message.  Structured chat frames are decoded as
frames; other lines keep their complete text as handshake messages.
Only the exact handshake strings `OK` and `*RTL` advance the server's
handshake state.  A line that begins with either string and has more
text after it must not be mistaken for a successful handshake.

Frame decoding splits the positional fields according to the frame type.
Join, Leave, UserInfo, Send and NodeLink have three fields; Data, Topic,
Keepalive and NodeUnlink have two; Poll and PollResp have one.  The
final field keeps its complete text, including spaces.  A QTH, topic,
message or version string of several words therefore reaches the server,
and is relayed, intact.  Nothing on the link says which character set a
field is in, so a field is the octets that arrived, whether or not they
are UTF-8 (`docs/design/octets.md`).  This matches the field splitting in LinBPQ's
`HanksRT.c` `chkctl`.

```
Server ──push──▸ circuit's backlog::Writer
                       │
                       ▼
          Link Task bridge ──▸ circuit
```

### Force-reconnect

A user's `/F` command reaches `chatd` as a `Relink` request.
`Handle::relink` then notifies every link
task, and each one that is waiting in its backoff or loop wait stops
waiting and retries immediately.

### Keepalives

Keepalives are sent from the 10-second timer in the chat task's select
loop, by `timer_tick()`, which also compares every linked link's told
set with what it is due.  They go on the circuit's channel like any
other frame.  The timer first fires as the chat task starts, and every
10 seconds after that.  A neighbor whose `*RTL` we answer is also sent a
keepalive then, after the `OK` and what its link is due.
