# Chat link model

[`docs/chatd/formal/chat_links.tla`](/docs/chatd/formal/chat_links.tla)
specifies BPQ chat nodes linked in a graph that may have cycles.  It
covers links coming up and going down, users joining, leaving and
changing topic, the gossip of user, topic and node presence between
nodes, and the relay of what users say with duplicate suppression.

The specification is written from LinBPQ's chat server, with which
`services.chat` interoperates, and not from `chatd`'s own
`chat::Server` (`chatd/src/chat/`), so that the code can be checked
against it.  Where `chatd` departs from LinBPQ, a constant turns its
behavior on.  The specification and its configurations have only an SPDX
line, and this document explains them.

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

Each configured link has a caller and a callee.  Each end of a link is
`Idle`, `Calling`, `Linked`, or `Lost` (the link is gone and this end
has not yet run `link_drop`).  A link runs over a circuit, named by the
end that dialed it, and each end is on at most one circuit at a time
(`on`).

Each direction of each circuit is an in-order sequence of frames
(`chan`).  A frame is `*RTL`, the disconnect of a refused call, the
close of a circuit whose far end failed, one of the gossip frames `J`,
`L`, `T`, `D`, `N` and `Q`, each naming its node as LinBPQ's do, or a
new link's state.  The constant `BreakLoops`, which turns on `chatd`'s
way of breaking loops (see Breaking loops, below), decides the form of
that state.  With it, the state is the frames the comparison sends (see
What each link was told), and each is read by a step of its own (see
Reading a new link's state, below).  Without it, what `state_tell` sends
is one record, read at once, and the gossip rules apply to each of its
frames in order.  The callee's record goes with its `OK`, and the
caller's follows it.

Each node holds LinBPQ's per-circuit node references (`cn`), its
duplicate list (`dups`), and the users it knows (`users`), each with the
circuit it learned the user on and the topic it believes the user is in.
A node is known when some circuit refers to it.  A node knows itself
when it has local users.  Whether a circuit has users, and users in a
topic, is computed from `users`.  With `BreakLoops`, each end of a link
also holds what it has told that link (`told`, see What each link was
told, below).

LinBPQ also counts references to a node from its users and keeps a node
that a user still points to (`node_inc`, `node_dec`, 1624-1706).  The
model does not have that separate count or its guard.  It counts only
per circuit, and a user's reference is the count that the user's join
added on the circuit it arrived on.

Users in `Present` are in chat at the start, before any link is up;
the others join as moves.

A message is said once. The model records who was shown it
(`shown`), whether anyone was shown it twice, its audience, and
whether it was disturbed. Counters bound link losses, duplicate-list
expiries, dials, and user moves (joins, leaves and topic changes).

## Actions

- `Dial(a, b)`: an end dials a link whose node it does not know, on a
  new circuit, and sends `*RTL`.  With the constant `Race`, either end
  may dial, even while the other end is calling or has not yet heard
  that the last circuit failed.  It does not dial while a call from the
  other end waits to be answered.
- `Answer(n, c)`: the callee reads `*RTL`. It refuses a known node;
  otherwise it links, answers `OK`, sends its state, and tells its
  other links of the new node.
- `Replace(n, c)`: with `Race`, an end that is linked, or calling and
  ordered after the caller (`Order`), hears `*RTL` on the other end's
  circuit. The newer circuit wins: the end closes its own, becomes
  `Lost` if it was linked (so `link_drop` runs before it answers) or
  `Idle` if it was calling, and answers next.
- `Decline(n, c)`: with `Race`, an end that is calling and ordered
  before the caller refuses the caller's circuit and keeps its own.  The
  other end gives up its call and answers this one, so when both ends
  call at once, one link comes up (see Where `chatd` does not follow
  LinBPQ, below).
- `ReadOk(n, c)`, `ReadDisc(n, c)`: the caller reads `OK` or the
  refusal.  On `OK`, it drops the link if the node became known
  meanwhile, and otherwise links and sends its state.  With
  `BreakLoops`, the caller sends its whole state, as the server's
  `linked` and LinBPQ's `state_tell` on `OK` do (3766-3780).  It then
  reads the callee's state, which follows the `OK` on the circuit, a
  frame at a time with `ReadFrame`.
- `ReadFrame(n, c)`: an end reads a gossip frame by the rules above.
  With `BreakLoops`, `chatd`'s loop rules apply too (see Breaking
  loops, below).  A node link for a node already known on another
  circuit closes, in the same step, whichever of those circuits is the
  later link in callsign order, and a node link for the reader itself
  closes the circuit it came on.  With `BreakLoops` a frame is recorded
  and not relayed, and the comparison that ends the step tells the other
  links what has changed for them.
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
- `LinkDrop(n, c)`: one end runs `link_drop`.  With `BreakLoops`, it
  forgets everything heard on the lost circuit and what it told that
  circuit, and the comparison tells the other links what has changed for
  them.
- `ExpireDup(n)`: a duplicate-list entry is removed, because the 5
  seconds run out or a newer entry evicts it (bounded).

The liveness property holds under weak fairness of the ends' reading,
replacing, discarding and `link_drop`, taken together: while any end has
something to do, some end does it.  Dialing, the users and the faults
are not fair, and each is bounded.  Links stop changing when the dials
reach `MaxDials`.  Without that bound, a caller refused by a node that
knows it could dial again forever, as LinBPQ's `makelinks` would every
two minutes, and the network would never be quiet even though no frame
was circulating.

## What must hold

The network is *quiet* when nothing is in flight and no end is
`Calling` or `Lost`.

- **NoMessageShownTwice**: no user is shown a message twice.
- **ReachesItsTopic**: once the network is quiet, a message said when
  the network was quiet and presence agreed has been shown to its
  audience.  The audience is every other user who was in its topic, at a
  node connected to the speaker's, when it was said.  A message said at
  any other time is disturbed, and so exempt, as is one in flight when a
  link was lost or a user moved.
- **PresenceAgreesWhenQuiet**: when the network is quiet, every node
  knows exactly the nodes connected to it, and knows exactly the users
  in chat at connected nodes, each in the topic it is in.  This is how
  the model checks, as an invariant, that presence converges after links
  stop changing.  The model allows a finite number of changes, so the
  network becomes quiet after the last one, and this property says that
  presence is then right.
- **EventuallyQuiet**: the network is eventually quiet for good. This
  is "no frame circulates forever".
- **ToldIsHeard**: when the network is quiet, what each end of a
  linked link has told it is what the far end heard on it: the nodes
  the far end counts on that circuit, and the users it learned there,
  each in the topic told. `PresenceAgreesWhenQuiet` rests on this (see
  What each link was told), and checking it on its own says which
  half failed.

The configurations that hold rest on two assumptions, and a variant
shows what happens without each:

- A duplicate-list entry outlives every copy of its message in flight.
  LinBPQ's entry lasts 5 seconds, and a copy slower than that on a
  cycle is shown again (`chat_links_dup_expires.cfg`).
- One user does not say the same text twice. The duplicate list keys
  on the user and the text, so a user's second identical line is
  dropped as a duplicate everywhere but the node it was said at
  (`chat_links_same_text.cfg`).

## What each configuration shows

These configurations run with `BreakLoops`, and the variants below keep
it off unless they say otherwise.

`chat_links.cfg` is a cycle of three nodes, each link dialed by one end,
with a user at each node in chat from the start, one message, two
topics, one move and four dials.  It holds NoMessageShownTwice,
PresenceAgreesWhenQuiet (with `ToldIsHeard`) and ReachesItsTopic in one
run.  The speaker's line goes to both its links, so the node across the
cycle can hear it twice, and only the duplicate list keeps it from being
shown twice (`dup_expires`).  Presence and delivery hold with `chatd`'s
loop breaking and told sets, and without them they do not (see LinBPQ's
limitations and Breaking loops, below).

`chat_links_liveness.cfg` is the same cycle with no moves and three
dials, and holds EventuallyQuiet, the one property it checks.

`chat_links_redial.cfg` is the same cycle with a user at each node, no
moves and four dials, and checks the same invariants as
`chat_links.cfg`.  Three dials call each link once.  The fourth is an
end calling again on the link that closes the cycle, after its first
call was refused or the loop rule closed the circuit, and this
configuration checks what the users are shown across that second call.

`chat_links_two_users.cfg` is the same cycle with two users: one at `n1`
in chat from the start, and one at `n3` who can join as the move.  It
checks the same invariants as `chat_links.cfg`, on a state space small
enough to finish in hours even though a new link's state is read a frame
at a time.

`chat_links_tree.cfg` is a chain of three nodes with users at the ends
who join as moves, three moves, four dials and up to two lost links, and
holds every property.

Each other configuration must violate what the manifest names.

| Configuration | Changes | Violates |
|---|---|---|
| `flood` | a relay with no duplicate check on a frame from a link, which sends or relays every frame to every link but the one it came on | NoMessageShownTwice |
| `flood_live` | the same, on the cycle with a fourth node hanging off it where the speaker is; that user's join and topic frames go round the cycle for good | EventuallyQuiet |
| `dup_expires` | duplicate-list entries may expire, once | NoMessageShownTwice |
| `same_text` | two messages from one user with the same text, on the chain | ReachesItsTopic |
| `forget_neighbor_only` | on the chain, a lost link forgets only the neighbor's users and tells the others one unlink | PresenceAgreesWhenQuiet |
| `topic_as_sender` | LinBPQ's `topic_xmit` in `state_tell`, on the chain (see below) | PresenceAgreesWhenQuiet |
| `cycle_no_break` | `chat_links` without `BreakLoops`: LinBPQ's window | PresenceAgreesWhenQuiet |
| `cycle_reach_no_break` | `chat_links` without `BreakLoops` | ReachesItsTopic |
| `race_keeps_state` | on `race` (below), an end that replaces a linked circuit answers the new one without `link_drop` | PresenceAgreesWhenQuiet |

`chat_links_race.cfg` is the chain with `Race`: both ends of a link may
dial, and a lost circuit is lost at one end first, with users at the
ends in chat from the start, one message, one move, three dials and one
lost circuit.  It holds every property, including `ToldIsHeard`, as
`tree` does.

`race_keeps_state` shows why `Replace` runs `link_drop`.  The end whose
circuit failed forgets the other end and redials.  The other end is
still linked on the dead circuit when it hears the call.  If it keeps
what it learned there, it still lists the far node and its users when
the network is quiet.

`flood_live` bounds each direction to two frames in flight
(`ChanBound`), which keeps the state space finite while a copy
circulates.

## LinBPQ's limitations

The model follows LinBPQ except in one place.  LinBPQ's `state_tell`
names the sending node in each user's topic frame (`topic_xmit`,
2136-2140), and the receiver looks the user up at that node.  It
therefore ignores the topic of every user behind the sender and believes
them in the default topic.  The model names the user's node, as
`user_xmit` does for the join, and `topic_as_sender` shows what LinBPQ's
frame does.

LinBPQ keeps the live links a tree only when each link comes up after
the gossip of the one before it has arrived. Two links can come up in
the window before either end hears of the other's node, and then:

- Presence does not converge (`cycle_no_break`).  A caller that finds
  the node known when its `OK` arrives drops the link.  The callee's
  `link_drop` then forgets, and tells its other links to forget, a node
  it still reaches another way.  Nodes that know that node on another
  circuit ignore the unlink, and nothing tells the callee again.
- A message said on a quiet network with presence agreed can miss a user
  (`cycle_reach_no_break`).  This happens when a node knows the
  speaker's node on the circuit toward the listener as well as on
  another, because the split horizon then stops the relay toward the
  listener.

Neither shows a message twice or keeps a frame circulating. `chatd`
breaks the cycle instead (below).

## Breaking loops

`chatd` does not keep LinBPQ's window.  It finds a cycle of links and
breaks it, as its CONVERS does
([convers](/docs/chatd/design/convers.md)) and as JNOS2 does
(`convers.c` 2920-2941).  `BreakLoops` is that behavior.  The
configurations that show a fault without it keep it off, so that each
shows only the one thing it names.

- **Finding a cycle.**  On a tree a node is heard of only on the circuit
  toward it, so a node heard of on two circuits means a cycle.  The
  reader sees this as a node link naming a node already known on another
  circuit and not on this one, or naming the reader itself.  The state a
  new link sends names every node its sender knows, so a link that
  closes a cycle is found when that state arrives.
- **Which circuit closes.**  The reader closes the later of the two
  links in the same step.  Links are ordered by the callsigns of their
  two ends, the lesser first, so both ends of a link give it the same
  place.  On a triangle whose three links come up at once, every node
  finds the loop.  If each closed the circuit it heard the loop on, all
  three would close.  The later link is the same link seen from both of
  its ends, so at most two close, and the node they cut off calls one of
  the others again.  A node link naming the reader closes the circuit it
  came on, because the reader cannot tell which of its other links the
  name went out on.
- **When the closed circuit is the one the node was known on.**  The
  reader forgets, in the same step, everything it heard on that circuit,
  as `link_drop` would, and counts the node on the circuit it was just
  heard on.  It has to count the node there because the far end recorded
  that it told this link of the node, and with told sets it will not
  tell it again.  It has to forget the closed circuit at once because a
  join that follows on the kept circuit would otherwise be ignored as
  known, and then lost when the closed circuit drops.
- **Closing.**  The reader says why in a line that does not start with
  `OK`, hangs up, reads nothing more from that circuit, and tells it
  nothing more.  The far end sees the circuit close and runs
  `link_drop`, as for any lost link, and so does a LinBPQ far end.
- **What is forgotten.**  Closing one link of a cycle leaves every node
  connected, so nothing ought to be forgotten.  A node does forget what
  it learned only on the closed circuit, and tells its other links so.
  The told sets (below) then correct what each link should know, so no
  special case is needed.
- **Dialing again.**  A closed link is not dialed again while its node
  is known, which it is for as long as the other way round the cycle is
  up.  An end that closed a link as a loop, or dropped it on `OK`
  because its node became known meanwhile, waits a minute before asking,
  then twice as long each time up to ten minutes, as CONVERS does
  ([chat-link-tasks](/docs/chatd/design/chat-link-tasks.md)).  An end
  that only saw its link close waits the usual 5 seconds.  A triangle
  configured on purpose settles with one link down, or with two if its
  links came up at once, until the node cut off calls back.

## What each link was told

LinBPQ passes a frame on only when it is news, so a node does not know
what it has told each link.  When what it can reach changes, it cannot
tell a link what that link must now forget.  Three repair rules (keeping
a user whose node was known on another circuit, answering a leave,
answering an unlink) each fix one case of that, but on a cycle each only
moves the failure elsewhere
([chat-link-told](/docs/chatd/design/chat-link-told.md)).  With
`BreakLoops`, `chatd` instead records what it has told each link.

- Each end of a link holds `told[n][c]`: the nodes it sent a node
  link for, and the users it sent a join for, each with the topic it
  last sent.
- What a link should be told, which is what is *due* to it, follows from
  the rest of the node's state.  It is every node heard on a circuit
  other than that link, and every user who is here or was heard on a
  circuit other than that link, in the topic the node believes the user
  is in.  The far end of the link and its users are left out: like
  LinBPQ, which sends nothing about a node known on the circuit
  (`cn_find`, 2153, 2191), a node never tells a neighbor about itself.
  This is LinBPQ's split horizon (`echo`, `user_xmit`, `node_xmit`),
  applied to the whole state rather than to each frame, and to the
  circuit a fact was heard on rather than to where its node is known.
- Every step that changes a node's state (`Answer`, `ReadOk`,
  `ReadFrame`, `LinkDrop`, `UserJoin`, `UserLeave`, `ChangeTopic`) ends
  with a comparison.  For each linked circuit, the end sends the
  difference between what is due and what was told, then records what is
  due as told.  (`chatd` records only the changes that it could queue
  in full, and closes a link that has fallen too far behind to take
  one.  The model has no such limit.)  It sends node links first, then
  joins (each followed by a topic frame, even for the default topic),
  then topic frames for users whose topic changed, then leaves, then
  unlinks, so that a frame never names a node the far end does not know.
- A new link starts with an empty told set at both ends, so the state
  a new link sends is the comparison's difference for it, and the
  other links are told of the new node by the same comparison.
  `link_drop` clears the lost circuit's told set.

Frames on a circuit arrive in order and are applied in order, and the
far end recorded what it sent.  So once the network is quiet, what an
end heard on a link is what the far end told it (`ToldIsHeard`), and
what the far end told is what it should tell.  On a tree that is the
nodes and users on the far side of each link, and by induction from the
leaves each node knows exactly what is connected to it.  For a fact to
be stale, some node would have to tell a link something it heard only on
that link, which the comparison never does.  When a node loses its link
to another node that it now hears of only on a second link, it sends
that second link the unlink, which is the first counterexample in
[chat-link-told](/docs/chatd/design/chat-link-told.md).

The receiving rules are LinBPQ's.  Against a LinBPQ far end a told set
can hold what LinBPQ did not record (a node link for a node it knows on
another circuit, a join for a user it has, an unlink within 3 seconds of
the link).  This happens only while LinBPQ knows a node on two circuits,
which is the window described above.  The frames are LinBPQ's own `J`,
`L`, `T`, `N` and `Q`, in LinBPQ's form: a node link names the sending
node (`node_xmit`, 2155), and a join or a leave carries the user's name
and QTH (`user_xmit`).

## Reading a new link's state

The server sends a new link's state as separate `J`, `T` and `N` frames:
the callee sends `OK` and then the frames of its comparison
(`handle_rtl`, `linked`, `tell_links`), and the caller, on reading `OK`,
sends the frames of its own (`handle_ok`, `linked`).  Each end reads the
other's a line at a time (`link_message_received`,
`process_control_frame`), and each read ends with `tell_links`.  So
between two frames of a state:

- the reader may read frames from its other circuits, including a node
  link that closes a loop, and the `OK` or `*RTL` of another link;
- the reader's users may join, leave, change topic and speak;
- the new link's circuit, or another of the reader's, may fail, and
  the reader may run `link_drop` on it, with part of the state
  applied;
- the reader tells its other links, and the sender, what each frame
  changed before it reads the next, so a fact can be told and then
  withdrawn within one state, where a single read would tell only the
  net difference.

With `BreakLoops` the model sends the state as those frames, in the
comparison's order, and `ReadFrame` reads each in its own step and
ends it with the comparison, so it has every interleaving above. The
`OK` is a frame of its own ahead of the callee's state; the caller
sends no handshake ahead of its own. Within each group (node links,
then a join and a topic frame for each user) the server sends in
callsign order, and the model in one fixed order of its own; the order
within a group is not explored. The keepalive the callee sends after its state
is out of scope, as are all keepalives.

Without `BreakLoops` the model reads the whole state at once.  Those
configurations exist to show faults, so each must find a violation, and
a single read is enough for that.  It is one of the schedules that
frame-by-frame reading allows, the one in which nothing happens between
the frames: the same frames are applied in the same order and their
relays sent in the same order.  A violation found with it is therefore
also possible when frames are read one at a time.

## Where `chatd` does not follow LinBPQ

When both ends of a link call each other at once, each hears the other's
`*RTL` while its own call waits for `OK`.  In LinBPQ the newer call wins
(`rtloginl`, 2616-2640), so each closes its own call and answers the
other's, and both circuits die.  It has no tie-break, but its two-minute
`makelinks` delay and the time its connect scripts take make this rare.
`chatd` redials in seconds, so without a tie-break two `chatd` nodes
that started together would call each other in step for good. `chatd`
breaks the tie by chat callsign.  Of two ends that are both calling, the
one whose callsign orders first keeps its call and declines the other's,
and the other yields (`Decline`, and `Replace` from calling only for the
end that orders after).  A linked end still yields to a newer call, as
LinBPQ does, since its circuit may be dead at the far end.

Against LinBPQ the tie-break is not enough, because LinBPQ always yields
to `chatd`'s call.  If `chatd` orders first, it declines LinBPQ's call
and the link comes up.  If it orders after, both yield and both circuits
die.  So `chatd` also spreads its redials.  The delay grows from 5
seconds up to 5 minutes until a link comes up.  It is reset only when
the link is linked, not by a circuit that connects and dies before `OK`.
Each delay is drawn from a range, so two ends that failed together do
not call together again.

## Out of scope

The model leaves out:

- keepalives and polls (a dead link is `LoseLink` or `LoseEnd`);
- connect scripts and retry delays;
- the limit on what waits for a circuit.  A circuit has fallen behind
  when 64 or more items have waited longer than a minute, or when 1024
  are waiting, and its link is then ended
  ([chat-link-tasks.md](chat-link-tasks.md));
- closing links when no users are left (3268-3291);
- the join and leave storm timers (1331-1344, 1374-1377, 1405-1407),
  since the model has no clock;
- name and QTH (`id_user`), and private messages (`id_send`);
- history, character sets, aliases, versions, and the corrupt-frame
  check;
- CONVERS.

Delivery to the users here is taken to be reliable, though a subscriber
that falls behind loses what its queue of 1000 events cannot hold, and
one misses what is published before its subscription reaches `chatd`
([conferences](conferences.md)).

## The code

| Model | `chatd` |
|---|---|
| `Dial` | `LinkTask::dial` asks `Server::may_dial` (`Command::MayDial`), which refuses while the link's node is known, then `connect_link`, and `Server::link_connected` sends `*RTL` |
| `Answer`, `Replace`, `Decline` | stationd passes `chatd` a call from another chat node, and the chat `Handle::answer` hands the circuit from a configured link's node to its link task; while the task's own call waits for `OK`, `Server::may_replace` (`Command::MayReplace`) says whether it yields, and the task declines the new circuit if not; otherwise it replaces its circuit, and `Server::link_answered` runs `link_disconnected` (`link_drop`) on a link that was not idle, then `handle_rtl` refuses a known node (`close_link`) or answers `OK`, `linked` and a keepalive |
| `ReadOk` | `handle_ok`: `hang_up` if the node became known, else `linked`, which clears the link's `told` (`Link::told`, a `Told` of nodes and `Joined` users) and calls `tell_links` |
| `ReadFrame` | `process_control_frame` (the drop of a frame from our own node or one not known), `handle_data_frame`, `handle_join_frame`, `handle_leave_frame`, `handle_topic_frame`, `handle_node_link_frame` (with `heard_again`, which picks the later link by `edge`, `break_loop` for a node heard of on a second link, and, when the later link is not the one the node link came on, `forget` of that link and `hear` of the node on the one it came on), `handle_node_unlink_frame`, then `tell_links` after every frame, which compares, for every linked link, `due` with the link's `told` and sends the `difference` (`node_link_frame`, `join_frames`, topics, leaves, unlinks); `cn` is `Node::refs`, a user's circuit is `User::via`, and `told[n][c]` is `Link::told` |
| `UserJoin`, `UserLeave` | `Server::arrived` and `Server::departed_here`, each with `tell_links`, from the `Arrived` and `Departed` that `chatd::hub::Hub` returns for a member here |
| `ChangeTopic` | a `Join` while in another room, which the hub returns as `Here::Moved`, then `Server::moved` and `tell_links` |
| `Say` | `Hub::say`, which publishes the line to the room's subscribers (`Show`), then `Server::said` and `send_to_links_where` with `interested`; a line from a link is published the same way by `Hub::heard` |
| `LoseLink`, `LoseEnd`, `ReadClose`, `LinkDrop` | `LinkTask::bridge`, `Command::LinkDisconnected`, `link_disconnected`, `link_drop` (which forgets every user and node reference heard on the lost link, clears its `told`, and calls `tell_links`); a frame from a link that is not linked is not read (`link_message_received`) |
| `ExpireDup` | `dup_cache` and `DUP_TTL_SECS`, read for a message from a link |
