# Chat link model

Bead `usrv-6so.189.12`. [`docs/formal/chat_links.tla`](/docs/formal/chat_links.tla)
specifies BPQ chat nodes linked in a graph that may have cycles: links
coming up and going down, users joining and leaving and changing
topic, the gossip of user, topic and node presence between nodes, and
the relay of what users say with duplicate suppression. It is written
from LinBPQ's chat server, which `services.chat` interoperates with,
not from `chat::Engine`, so the code can be checked against it. usrv's
behavior appears only as seeded variants. The specification and its
configurations have an SPDX line only; this document is their prose.

## Sources

- LinBPQ `HanksRT.c` and `bpqchat.h`, the RoundTable link protocol:
  - frames from an unknown node or from ourselves are dropped
    (`chkctl`, 1266-1268);
  - `id_data` is checked against the duplicate list, shown, and relayed
    to linked circuits on which its node is not known and that have a
    user in its topic (1277-1302); `CheckforDups` keys on the user and
    the first 99 characters of the text and keeps 10 entries for 5
    seconds (1169-1219, `MAXDUPS` and `DUPSECONDS` in `bpqchat.h`);
  - `id_join` is relayed only for a new user (1322-1360), `id_leave`
    only for a known one (1362-1394), `id_topic` only when the topic
    changed (1478-1489), `id_link` only for an unknown node
    (1435-1460), `id_unlink` only when the node was on the arriving
    circuit (1396-1433);
  - `echo` relays to every linked circuit on which the frame's node is
    not known (2394-2403), and `user_xmit` and `node_xmit` skip a
    circuit the same way (2145-2195);
  - a new link is told every known node, then every known user and its
    topic (`state_tell`, 1532-1555), and the other links are told of
    the new node (`node_tell`);
  - a lost link sends a leave for every user and an unlink for every
    node learned on it, and forgets them (`link_drop`, 2338-2392);
  - a local user's line is shown in its topic and sent to the linked
    circuits that have a user in it (975-989); a local join, leave or
    topic change is told to every link (`rtloginu` 2669-2721, `logout`
    2723-2751, `rt_cmd` 3152-3170);
  - the live links are kept a tree: no dialing a node already known
    (`makelinks`, 3190-3251), no answering one (`rtloginl`, 2593-2605),
    and a caller drops the link if the node became known before its
    `OK` (3766-3776, "There is a window here that could cause a loop").
- JNOS2 2.0q `convers.c` 2920-2941 is the same rule in CONVERS: a host
  heard through a second neighbor is a loop, and the link is dropped.
  CONVERS is a different protocol and is not modeled.

## State

Each configured link has a caller and a callee. Each end of a link is
`Idle`, `Calling`, `Linked`, or `Lost` (the link is gone and this end
has not yet run `link_drop`), and each direction is an in-order
sequence of frames (`chan`): `*RTL`, the disconnect of a refused call,
the gossip frames `J`, `L`, `T`, `D`, `N` and `Q`, each naming its node
as LinBPQ's do, and a new link's state. What `state_tell` sends is one
record, read at once: the callee's goes with its `OK`, the caller's
follows it. The frames of a `state_tell` are contiguous on the wire,
and reading them as one keeps the state space small enough to check;
the gossip rules apply to each in order.

Each node holds LinBPQ's per-circuit node references (`cn`), the users
it knows with the circuit it learned each on and the topic it
believes the user is in (`users`), and its duplicate list (`dups`). A
node is known when some circuit refers to it, or, for the node
itself, when it has local users. Whether a circuit has users, and
users in a topic, is computed from `users`.

LinBPQ also counts references to a node from its users and keeps a
node that a user still points to (`node_inc`, `node_dec`, 1624-1706).
The model counts per circuit only, and a user's reference is the
count its join added on the circuit it arrived on; the separate node
count and its guard are not modeled.

Users in `Present` are in chat at the start, before any link is up;
the others join as moves.

A message is said once. The model records who was shown it
(`shown`), whether anyone was shown it twice, its audience, and
whether it was disturbed. Counters bound link losses, duplicate-list
expiries, dials, and user moves (joins, leaves and topic changes).

## Actions

- `Dial(e)`: the caller dials a link whose node it does not know and
  sends `*RTL`.
- `Answer(n, c)`: the callee reads `*RTL`. It refuses a known node;
  otherwise it links, answers `OK`, sends its state, and tells its
  other links of the new node.
- `ReadOk(n, c)`, `ReadDisc(n, c)`: the caller reads `OK`, and drops
  the link if the node became known meanwhile, or links and sends its
  state; or it reads the refusal.
- `ReadFrame(n, c)`: the gossip rules above.
- `UserJoin`, `UserLeave`, `ChangeTopic`, `Say`: a local user.
- `LoseLink(e)`: the link fails (bounded). Frames in flight are lost.
- `LinkDrop(n, c)`: one end runs `link_drop`.
- `ExpireDup(n)`: a duplicate-list entry goes, as the 5 seconds run
  out or a newer entry evicts it (bounded).

The liveness property holds under weak fairness of the ends' reading
and `link_drop`, taken together: while any end has something to do,
some end does it. Dialing, the users and the faults are not fair, and
each is bounded: dials by `MaxDials`, which is where links stop
changing. Unbounded, a caller refused by a node that knows it could
dial again forever, as LinBPQ's `makelinks` would every two minutes,
and the network would never be quiet for a reason that is not a frame
circulating.

## What must hold

The network is *quiet* when nothing is in flight and no end is
`Calling` or `Lost`.

- **NoMessageShownTwice**: no user is shown a message twice.
- **ReachesItsTopic**: once the network is quiet, a message said when
  the network was quiet and presence agreed has been shown to its
  audience: every other user who was in its topic, at a node connected
  to the speaker's, when it was said. A message is disturbed, and
  exempt, if it was said at any other time, or if a link was lost or
  a user moved while it was in flight.
- **PresenceAgreesWhenQuiet**: when the network is quiet, every node
  knows exactly the nodes connected to it, and knows exactly the users
  in chat at connected nodes, each in the topic it is in. This is the
  bead's "presence converges after links stop changing", checked as an
  invariant: every change the model allows is finite, so after the
  last one the network becomes quiet, and this says it is then right.
- **EventuallyQuiet**: the network is eventually quiet for good. This
  is "no frame circulates forever".

Two assumptions stand behind the configurations that hold, and a
variant shows each:

- A duplicate-list entry outlives every copy of its message in flight.
  LinBPQ's entry lasts 5 seconds, and a copy slower than that on a
  cycle is shown again (`chat_links_dup_expires.cfg`).
- One user does not say the same text twice. The duplicate list keys
  on the user and the text, so a user's second identical line is
  dropped as a duplicate everywhere but the node it was said at
  (`chat_links_same_text.cfg`).

## What each configuration shows

`chat_links.cfg` is a cycle of three nodes, each link dialed by one
end, with a user at each node in chat from the start, one message, two
topics, one move and four dials; it holds NoMessageShownTwice. The
speaker's line goes to both its links, so the node across the cycle
can hear it twice, and only the duplicate list keeps it from being
shown twice (`dup_expires`). `chat_links_liveness.cfg` is the same
cycle with no moves and three dials, and holds EventuallyQuiet, the one
property it checks. `chat_links_tree.cfg` is a chain of three nodes
with users at the ends who join as moves, three moves, four dials and
up to two lost links, and holds every property. ReachesItsTopic and
PresenceAgreesWhenQuiet hold on the chain and not on the cycle; see
LinBPQ's limitations below.

Each other configuration must violate what the manifest names.

| Configuration | Changes | Violates |
|---|---|---|
| `flood` | usrv's relay before usrv-6so.189.39 and usrv-6so.189.40: no duplicate check on a frame from a link, and every frame sent or relayed to every link but the one it came on (usrv-6so.189.39, usrv-6so.189.40) | NoMessageShownTwice |
| `flood_live` | the same, on the cycle with a fourth node hanging off it where the speaker is; that user's join and topic frames go round the cycle for good | EventuallyQuiet |
| `dup_expires` | duplicate-list entries may expire, once | NoMessageShownTwice |
| `same_text` | two messages from one user with the same text, on the chain | ReachesItsTopic |
| `forget_neighbor_only` | usrv's `link_disconnected` before usrv-6so.189.41, on the chain: a lost link forgets only the neighbor's users and tells the others one unlink (usrv-6so.189.41) | PresenceAgreesWhenQuiet |
| `topic_as_sender` | LinBPQ's `topic_xmit` in `state_tell`, on the chain (see below) | PresenceAgreesWhenQuiet |
| `cycle` | nothing: the cycle checked for presence | PresenceAgreesWhenQuiet |
| `cycle_reach` | nothing: the cycle checked for delivery | ReachesItsTopic |

`flood_live` bounds each direction to two frames in flight
(`ChanBound`), which keeps the state space finite while a copy
circulates.

## LinBPQ's limitations

The reference follows LinBPQ except in one place: its `state_tell`
names the sending node in each user's topic frame (`topic_xmit`,
2136-2140), and the receiver looks the user up at that node, so it
ignores the topic of every user behind the sender and believes them
in the default topic. The model names the user's node, as `user_xmit`
does for the join; `topic_as_sender` shows what LinBPQ's frame does.

LinBPQ keeps the live links a tree only when each link comes up after
the gossip of the one before it has arrived. Two links can come up in
the window before either end hears of the other's node, and then:

- presence does not converge (`cycle`): a caller that finds the node
  known when its `OK` arrives drops the link, and the callee's
  `link_drop` forgets, and tells its other links to forget, a node it
  still reaches another way. Nodes that know that node on another
  circuit ignore the unlink, and nothing tells the callee again;
- a message said on a quiet network with presence agreed can miss a
  user (`cycle_reach`): a node knows the speaker's node on the circuit
  toward the listener as well as on another, and the split horizon
  stops the relay toward the listener.

Neither shows a message twice or keeps a frame circulating. How usrv
should break cycles is a design question, usrv-6so.189.52.

## Out of scope

Keepalives and polls (a dead link is `LoseLink`); connect scripts,
retry delays and the link task's outbox; both ends dialing one link
at once (2616-2640); closing links when no users are left
(3268-3291); the join and leave storm timers (1331-1344, 1374-1377,
1405-1407), since the model has no clock; name and QTH (`id_user`);
private messages (`id_send`, usrv-6so.189.49); history, character
sets, aliases, versions, and the corrupt-frame check; CONVERS.

## The code

| Model | usrv |
|---|---|
| `Dial` | `LinkTask::dial` and `connect_link`, then `Engine::link_connected` sends `*RTL`; no check for a known node (usrv-6so.189.44) |
| `Answer` | `ServiceRouter::answer_chat_link` and `Handle::answer` hand a circuit from a configured link's node to its link task, which replaces any circuit it had; `Engine::link_answered`, then `handle_rtl` refuses a known node (`close_link`) or answers `OK`, `linked` and a keepalive |
| `ReadOk` | `handle_ok`, `linked`, `state_tell`; no check for a known node |
| `ReadFrame` | `process_control_frame` (the drop of a frame from our own node or one not known), `handle_data_frame`, `handle_join_frame`, `handle_leave_frame`, `handle_topic_frame`, `handle_node_link_frame`, `handle_node_unlink_frame`, `relay` (to every other linked link on which the frame's node is not known); `cn` is `Node::refs` and a user's circuit is `User::via` |
| `UserJoin`, `UserLeave` | `user_login`, `user_logout`, `publish_message` |
| `ChangeTopic` | `cmd_topic` |
| `Say` | `user_input`, `show`, `text_tell_topic`, `send_to_links_where` with `interested` |
| `LoseLink`, `LinkDrop` | `LinkTask::bridge`, `Command::LinkDisconnected`, `link_disconnected`, `link_drop`, `tell_link_drop` |
| `ExpireDup` | `dup_cache` and `DUP_TTL_SECS`, read for a message from a link and, unlike LinBPQ, for a local user's input (usrv-6so.189.50) |

The code differs from the model in usrv-6so.189.39 through
usrv-6so.189.51.
