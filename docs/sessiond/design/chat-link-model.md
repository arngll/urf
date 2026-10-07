# Chat link model

Bead `usrv-6so.189.12`. [`docs/formal/chat_links.tla`](/docs/sessiond/formal/chat_links.tla)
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
  - a circuit for a link that is already linked or calling replaces
    the old one: the old circuit is closed and dropped with
    `link_drop`, and the new one is answered (`rtloginl`, 2616-2640,
    "Used to Disconnect, but that can cause sync errors").
- JNOS2 2.0q `convers.c` 2920-2941 is the same rule in CONVERS: a host
  heard through a second neighbor is a loop, and the link is dropped.
  CONVERS is a different protocol and is not modeled.

## State

Each configured link has a caller and a callee. Each end of a link is
`Idle`, `Calling`, `Linked`, or `Lost` (the link is gone and this end
has not yet run `link_drop`). A link runs over a circuit, named by the
end that dialed it, and each end is on at most one circuit at a time
(`on`). Each direction of each circuit is an in-order sequence of
frames (`chan`): `*RTL`, the disconnect of a refused call, the close
of a circuit whose far end failed, the gossip frames `J`, `L`, `T`,
`D`, `N` and `Q`, each naming its node as LinBPQ's do, and a new
link's state. What `state_tell` sends is one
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

- `Dial(a, b)`: an end dials a link whose node it does not know, on a
  new circuit, and sends `*RTL`. With `Race`, either end may dial, and
  may do so while the other end is calling, or has not yet heard that
  the last circuit failed; it does not dial while a call from the other
  end waits to be answered.
- `Answer(n, c)`: the callee reads `*RTL`. It refuses a known node;
  otherwise it links, answers `OK`, sends its state, and tells its
  other links of the new node.
- `Replace(n, c)`: with `Race`, an end that is linked, or calling and
  ordered after the caller (`Order`), hears `*RTL` on the other end's
  circuit. The newer circuit wins: the end closes its own, becomes
  `Lost` if it was linked (so `link_drop` runs before it answers) or
  `Idle` if it was calling, and answers next.
- `Decline(n, c)`: with `Race`, an end that is calling and ordered
  before the caller refuses the caller's circuit and keeps its own,
  which the caller, calling too, gives up for it. When both ends call
  at once, one link comes up (see below).
- `ReadOk(n, c)`, `ReadDisc(n, c)`: the caller reads `OK`, and drops
  the link if the node became known meanwhile, or links and sends its
  state; or it reads the refusal.
- `ReadFrame(n, c)`: the gossip rules above, and with `BreakLoops`,
  usrv's loop rules (see Breaking loops, below): a node link for a
  node already known on another circuit closes, in the same step,
  whichever of those circuits is the later link in callsign order,
  and one for the reader itself closes the circuit it came on; a
  leave for a user
  known on another circuit, or here, is answered with the user; an
  unlink for a node known on another circuit is answered with the
  node.
- `UserJoin`, `UserLeave`, `ChangeTopic`, `Say`: a local user.
- `LoseLink(e)`: without `Race`, the link fails at both ends at once
  (bounded). Frames in flight are lost.
- `LoseEnd(n, c)`: with `Race`, one end's circuit fails (bounded). Its
  frames in flight are lost, and the far end is told by a close that
  arrives after the frames it has already been sent; until then the
  far end is still linked, on a circuit whose other end is gone.
- `ReadClose(n, c)`: an end reads that close, and is `Lost` if it was
  linked.
- `Discard(n, c, k)`: an end drops a frame that arrives on a circuit it
  is not on.
- `LinkDrop(n, c)`: one end runs `link_drop`. With `BreakLoops`, a
  user learned on the lost circuit whose node is still known on
  another is kept, on that circuit, rather than forgotten and told
  gone, and a node still known on another circuit is not told
  unlinked.
- `ExpireDup(n)`: a duplicate-list entry goes, as the 5 seconds run
  out or a newer entry evicts it (bounded).

The liveness property holds under weak fairness of the ends' reading,
replacing, discarding and `link_drop`, taken together: while any end
has something to do, some end does it. Dialing, the users and the
faults are not fair, and each is bounded: dials by `MaxDials`, which
is where links stop changing. Unbounded, a caller refused by a node
that knows it could dial again forever, as LinBPQ's `makelinks` would
every two minutes, and the network would never be quiet for a reason
that is not a frame circulating.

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
up to two lost links, and holds every property. `chat_links_cycle.cfg`
and `chat_links_cycle_reach.cfg` are the cycle with a user at each node,
one message, one move and four dials, checked for presence and for
delivery; they hold with usrv's loop breaking, and without it they
do not (see LinBPQ's limitations and Breaking loops, below). These
configurations run with `BreakLoops`; the variants below keep it off
unless they say otherwise.

Each other configuration must violate what the manifest names.

| Configuration | Changes | Violates |
|---|---|---|
| `flood` | usrv's relay before usrv-6so.189.39 and usrv-6so.189.40: no duplicate check on a frame from a link, and every frame sent or relayed to every link but the one it came on (usrv-6so.189.39, usrv-6so.189.40) | NoMessageShownTwice |
| `flood_live` | the same, on the cycle with a fourth node hanging off it where the speaker is; that user's join and topic frames go round the cycle for good | EventuallyQuiet |
| `dup_expires` | duplicate-list entries may expire, once | NoMessageShownTwice |
| `same_text` | two messages from one user with the same text, on the chain | ReachesItsTopic |
| `forget_neighbor_only` | usrv's `link_disconnected` before usrv-6so.189.41, on the chain: a lost link forgets only the neighbor's users and tells the others one unlink (usrv-6so.189.41) | PresenceAgreesWhenQuiet |
| `topic_as_sender` | LinBPQ's `topic_xmit` in `state_tell`, on the chain (see below) | PresenceAgreesWhenQuiet |
| `cycle_no_break` | `cycle` without `BreakLoops`: LinBPQ's window | PresenceAgreesWhenQuiet |
| `cycle_reach_no_break` | `cycle_reach` without `BreakLoops` | ReachesItsTopic |
| `race_keeps_state` | on `race` (below), an end that replaces a linked circuit answers the new one without `link_drop` | PresenceAgreesWhenQuiet |

`chat_links_race.cfg` is the chain with `Race`: both ends of a link
may dial, and a lost circuit is lost at one end first, with users at
the ends in chat from the start, one message, one move, three dials
and one lost circuit. It holds every property. `race_keeps_state`
shows what the `link_drop` in `Replace` is for: the end whose circuit
failed forgets the other end and redials; the other end, still linked
on the dead circuit, hears the call, and if it keeps what it learned
there it still lists the far node and its users when the network is
quiet.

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

Neither shows a message twice or keeps a frame circulating.
`cycle_no_break` and `cycle_reach_no_break` show this with
`BreakLoops` off; usrv breaks the cycle instead (below).

## Breaking loops

usrv finds a cycle of links and breaks it (usrv-6so.189.52), as its
CONVERS does ([convers](/docs/sessiond/design/convers.md)) and as JNOS2 does
(`convers.c` 2920-2941), rather than keep LinBPQ's window.
`BreakLoops` is that behavior. The configurations that show one of
LinBPQ's or an old usrv's quirks keep it off, so each still shows
the one thing it names.

- A cycle shows itself as a node heard of on two circuits: a node
  link naming a node already known on another circuit and not on
  this one, or naming the node that reads it. On a tree a node is
  heard of only on the circuit toward it. The state a new link sends
  names every node its sender knows, so a link that closes a cycle is
  found when that state arrives.
- The reader closes one of the two circuits in the same step, the
  one that is the later link: links are ordered by the callsigns of
  their two ends, the lesser first, so both ends of a link place it
  alike. On a triangle whose three links come up at once, every node
  finds the loop; closing the circuit each heard it on would close
  all three, while the later link is the same link seen from both of
  its ends, so at most two close, and the node they cut off calls
  one of the others again. A node that closes the circuit the node was
  known on learns nothing from the one it was heard on: counting it
  there, where the far end may be about to forget it, leaves two
  nodes each believing the other reaches it. A node link naming the
  reader closes the
  circuit it came on, as the reader cannot tell which of its other
  links the name went out on.
- Closing says why in a line that does not start with `OK`, hangs
  up, and reads nothing more from that circuit. The far end sees the
  circuit close and runs `link_drop`, as for any lost link, and so
  does a LinBPQ far end.
- Closing one link of a cycle leaves every node connected, so
  nothing ought to be forgotten. But the gossip passes on only what
  is new, so what a node learned on the closed circuit it may have
  heard nowhere else, and `link_drop` would forget it and tell its
  other links to forget it too. Three rules make up for that:
  - `link_drop` keeps a user whose node is still known on another
    circuit, and moves the user to that circuit, and does not tell
    its other links that such a node is unlinked;
  - a node told that a user left, when it knows that user on another
    circuit or has the user here, answers with the user's node, join
    and topic, and passes nothing on;
  - a node told that a node is unlinked, when it knows that node on
    another circuit, answers with a node link.

  The answers go back on the circuit the stale frame came on, so a
  node that forgot what it can still reach hears it again from the
  neighbor that told it to forget. LinBPQ sends such frames and does
  not answer them; it takes the answers as news, as it takes any
  join or node link.
- A closed link is not dialed again while its node is known, which
  it is while the other way round the cycle stands. An end that
  closed a link as a loop, or dropped it on `OK` because its node
  became known meanwhile, waits a minute before asking, then twice
  as long each time up to ten minutes, as CONVERS does
  ([chat-link-tasks](/docs/sessiond/design/chat-link-tasks.md)); an end that
  only saw its link close waits the usual 5 seconds. A triangle
  configured on purpose settles with one link down, or two if its
  links came up at once, until the node cut off calls back.

`cycle` and `cycle_reach` hold with `BreakLoops`.

## Where usrv does not follow LinBPQ

When both ends of a link call each other at once, each hears the
other's `*RTL` while its own call waits for `OK`. LinBPQ's newer-wins
(`rtloginl`, 2616-2640) has each close its own call and answer the
other's, so both circuits die; its two-minute `makelinks` delay and
the time its connect scripts take make that rare, and there is no
tie-break. usrv redials in seconds, so two usrv nodes that started
together called each other in step for good. usrv breaks the tie by
chat callsign: of two ends that are both calling, the one whose
callsign orders first keeps its call and declines the other's, and the
other yields (`Decline`, and `Replace` from calling only for the end
that orders after). A linked end still yields to a newer call, as
LinBPQ does, since its circuit may be dead at the far end.

Against LinBPQ the tie-break does not help: LinBPQ yields to usrv's
call while usrv, if it orders first, declines LinBPQ's, and the link
comes up; but if usrv orders after, both yield and both circuits die.
So usrv also spreads its redials: the delay grows from 5 seconds up to
5 minutes until a link comes up, reset only by a link that is linked,
not by a circuit that connects and dies before `OK`, and each delay is
drawn from a range, so two ends that failed together do not call
together again.

## Out of scope

Keepalives and polls (a dead link is `LoseLink` or `LoseEnd`);
connect scripts, retry delays and the link task's outbox; closing
links when no users are left (3268-3291); the join and leave storm
timers (1331-1344, 1374-1377, 1405-1407), since the model has no
clock; name and QTH (`id_user`); private messages (`id_send`,
usrv-6so.189.49); history, character sets, aliases, versions, and the
corrupt-frame check; CONVERS.

## The code

| Model | usrv |
|---|---|
| `Dial` | `LinkTask::dial` asks `Engine::may_dial` (`Command::MayDial`), which refuses while the link's node is known, then `connect_link`, and `Engine::link_connected` sends `*RTL` |
| `Answer`, `Replace`, `Decline` | `ServiceRouter::answer_chat_link` and `Handle::answer` hand a circuit from a configured link's node to its link task; while the task's own call waits for `OK`, `Engine::may_replace` (`Command::MayReplace`) says whether it yields, and the task declines the new circuit if not; otherwise it replaces its circuit, and `Engine::link_answered` runs `link_disconnected` (`link_drop`) on a link that was not idle, then `handle_rtl` refuses a known node (`close_link`) or answers `OK`, `linked` and a keepalive |
| `ReadOk` | `handle_ok`: `hang_up` if the node became known, else `linked` and `state_tell` |
| `ReadFrame` | `process_control_frame` (the drop of a frame from our own node or one not known), `handle_data_frame`, `handle_join_frame`, `handle_leave_frame`, `handle_topic_frame`, `handle_node_link_frame` (with `heard_again`, which picks the later link by `edge`, and `break_loop` for a node heard of on a second link), `handle_node_unlink_frame` (answering an unlink for a node known on another link with `node_link_frame`), `answer_leave` (a leave for a user known on another link or here), `relay` (to every other linked link on which the frame's node is not known); `cn` is `Node::refs` and a user's circuit is `User::via` |
| `UserJoin`, `UserLeave` | `user_login`, `user_logout`, `publish_message` |
| `ChangeTopic` | `cmd_topic` |
| `Say` | `user_input`, `show`, `text_tell_topic`, `send_to_links_where` with `interested` |
| `LoseLink`, `LoseEnd`, `ReadClose`, `LinkDrop` | `LinkTask::bridge`, `Command::LinkDisconnected`, `link_disconnected`, `link_drop` (which keeps a user whose node is known on another link, by `Node::other_link`, and tells no unlink for such a node), `tell_link_drop`; a frame from a link that is not linked is not read (`link_message_received`) |
| `ExpireDup` | `dup_cache` and `DUP_TTL_SECS`, read for a message from a link |

usrv-6so.189.39 through usrv-6so.189.51, which were the code's
differences from the model, are fixed, and usrv-6so.189.52 is the
loop breaking above.
