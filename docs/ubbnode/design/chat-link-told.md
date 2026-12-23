# Chat links: what each link was told

## Problem

If a chat node passes presence on to its other links only when it is
news, as LinBPQ does, the nodes can end up disagreeing when the links
form a cycle.  stationd breaks a cycle by closing one of its links.
Three rules were tried to make up for the closed link: `link_drop` keeps
a user whose node is known on another circuit, a leave for a user known
elsewhere is answered with the user, and an unlink for a node known
elsewhere is answered with a node link.  With them, the model in
`docs/ubbnode/formal/chat_links.tla` still violated
`PresenceAgreesWhenQuiet` on a cycle of three nodes.  TLC found two
counterexamples, the second after a patch for the first:

1. (22 steps.) n1 links n3 and tells n2 `N(n1, n3)`.  n2 relays n3's
   user to n1.  n1 loses n3, but sends n2 no unlink, because it still
   knows n3 through n2.  n2 loses n3.  The stale `N(n1, n3)` then
   arrives at n2, which keeps a phantom n3 for good.
2. (27 steps, with the patch, which sends an unlink to each link except
   the node's own neighbor and one on which it is known beside a third
   link.)  After the n1-n3 link comes back, n2 knows n3 through n1, but
   neither n1 nor n2 knows n3's user.

Each patch moved the failure, because each of these rules covers one
case of the same missing fact: a node does not know what it has told
each link.  When what it can reach changes, it cannot tell a link what
that link must now forget, so it guesses from what it knows itself.

## Options

- **Keep patching the `link_drop` rules.**  Three rounds each produced a
  new counterexample.  Rejected.
- **Sequence numbers on presence.** Each node numbers its own
  announcements, and a receiver drops one older than what it holds.
  This needs a field LinBPQ's frames do not have. Rejected.
- **Record what each link was told, and send each link the
  difference.** Chosen.

## Decision

Each end of a link records what it has told that link: the nodes it
sent a node link for, and the users it sent a join for, each with the
topic it last sent. Call this the link's *told* set. What a link
should be told follows from the rest of the node's state:

> told to link L = this node's own users, and every node and user
> heard on a link other than L, except L's far end and its users.

This is the split horizon LinBPQ already applies to relaying (`echo`,
`user_xmit`, `node_xmit`), applied to the whole state rather than to
each frame.  The exception is there because a node never tells a
neighbor about itself.  LinBPQ's `node_xmit` and `user_xmit` send
nothing about a node known on the circuit, or about that node's users
(`cn_find`, `HanksRT.c` 2153, 2191), and the far end is always known on
its own circuit.

Whenever a node's state changes (a frame is read, a local user moves, a
link comes up or is lost), the node compares, for every linked link,
what the link should be told with what it was told.  It then sends:
- a node link, or a join and the user's topic, for what is missing;
- an unlink or a leave for what is no longer due;
- a topic frame for a user whose topic differs.

It records each of these changes in the told set as it queues the change
for the link.  If a link has fallen so far behind that a change cannot
be queued in full, neither that change nor any after it is recorded, and
that link is closed ([chat-link-tasks.md](chat-link-tasks.md)).  The
same comparison also runs every 10 seconds.

A new link starts with an empty told set at both ends, so the first
comparison sends the whole state on it, as LinBPQ's `state_tell` does.
When a link is lost, `link_drop` forgets what was heard on it and its
told set, and the comparison tells the other links what follows.  No
case needs a rule of its own.

A node link that names a node already heard on another link, or that
names the reader, shows a loop.  The reader closes the later of the two
links in callsign order, or the circuit the node link came on when it
names the reader.  The order is what keeps a triangle whose links came
up at once from closing all three.  What the reader keeps depends on
which link it closes:
- When the later link is the one the node link came on, the reader
  closes it and reads nothing more from it.
- When the later link is another one, the reader records the node link
  on the circuit it came on, and in the same step forgets everything it
  heard on the circuit it closes, as `link_drop` would.
- Either way, the comparison that ends the step tells the closed circuit
  nothing more.

The reader has to record the node link in the second case because the
far end recorded that it told it.  If the reader did not, what it heard
on that link would fall short of what it was told, and nothing would
tell it again.  TLC found this on the cycle of three nodes: n1 closes
its link to n3 on hearing `N(n2, n3)` from n2, keeps nothing of n3 on
n2's link, and forgets n3 and its user when the closed link drops.
Later n1 hears n3's user again from n3, and n2's stale leave for that
user, sent when n2 lost n3, removes it.

The reader also has to forget the closed circuit at once.  A node holds
each user on one circuit, so a join that follows the node link on the
surviving circuit would otherwise be ignored as already known, and then
lost when the closed circuit drops.

The redial delays, and the relay of what users say, do not depend on
told sets.

## Why it converges

When the far end runs our chat, what an end has heard on a link is
exactly what the far end told it, because frames on a circuit arrive in
order and are applied in order, and the far end records them.  Once the
network is quiet, what the far end told is what it should tell.  So in a
quiet network every node's heard sets are what its neighbors should tell
it.

On a tree, these are the nodes and users on the far side of each link.
By induction from the leaves, each node then knows exactly the nodes
and users connected to it, which is `PresenceAgreesWhenQuiet`.

For a phantom to survive, some node must tell a link about a node or
user it heard only on that same link, and the rule above never does.
The first counterexample therefore cannot recur: once n1 loses n3, n3 is
heard only on n2's link, so it is no longer due to n2, and n1 sends n2
the unlink.

A cycle of three or more links can still hold a phantom for as long as
the cycle stands.  Loop breaking leaves the links a tree, and on a tree
a phantom needs a chain of links that ends at a leaf, which tells
nothing back.

## LinBPQ far ends

LinBPQ does not record everything it is told.
- **A node link** for a node it already knows on any circuit is
  ignored (`HanksRT.c` 1435-1460).
- **A join** for a user it already has is ignored (1322-1342).
- **A leave** within 3 seconds of the user's join is ignored, and not
  relayed (1371-1377).  A web post from someone who is not in chat logs
  its poster in under their callsign, says the line, and holds the
  poster's leave until the chat task's 10-second timer finds at least 3
  seconds gone since the join, so LinBPQ does not keep the poster
  listed.  If the poster joins chat before then, there is no leave to
  hold.  A web post from someone who is already in chat at this node is
  said as that user's line, in the topic they are in.
- **An unlink** within 3 seconds of the node's link is ignored
  (1404-1409).

So against LinBPQ, a told set can hold something LinBPQ did not record.
That happens only while LinBPQ knows a node on two circuits, which is
rare because LinBPQ refuses to link a node it already knows.  It is a
window in LinBPQ that told sets do not close.  In the other direction,
what LinBPQ tells us is recorded as heard exactly as it arrives.

The frames sent are LinBPQ's own `J`, `L`, `T`, `N` and `Q`, in LinBPQ's
form:
- A node link names the sending node, then the node and its alias
  (`id_link OurNode node alias`, as `node_xmit`, `HanksRT.c` 2155).
- An unlink has the same form (`id_unlink OurNode node alias`,
  `HanksRT.c` 2157), and LinBPQ reads it as the node then its alias.
  Our unlink gives the alias that the node link gave, which the told set
  keeps.
- What a user says keeps the node the user is on and the user.
- A join is always followed by the user's topic, the default topic
  included.
- A join and a leave both carry the user's name and QTH, as
  `user_xmit` sends them.
- A user is an address at a node, and is in one topic.  Two sessions of
  one address here are therefore one user on the links.  That user is in
  the topic of whichever session last joined one or spoke, and leaves
  when the last session does.

## The model

[chat-link-model.md](chat-link-model.md) describes the model in full.
With `BreakLoops` it finds and breaks loops as above, and the variable
`told` records what each link was told:
- `told[n][c]` holds the nodes and the users with their topics.
- Every action that changes a node's state ends with the comparison,
  which sends each linked circuit its difference as part of the same
  step.
- `Answer`, `ReadOk` and `LinkDrop` reset or clear the circuit's told
  set.
- What a circuit is due leaves out its far end and the far end's
  users, and a join in the difference is followed by its topic frame.
- A circuit the step closes for a loop is left out of the comparison,
  because stationd has hung it up before `tell_links` runs.

The variants with `BreakLoops` off, LinBPQ's among them, have no told
sets.

The model shows that:
- `chat_links`, `tree`, `race` and `liveness` hold.
- `cycle_no_break` and `cycle_reach_no_break` still show LinBPQ's
  window.
- The invariant `ToldIsHeard` holds.  It says that when the network is
  quiet, each end's told set for a link equals what the far end heard on
  it.  The argument above rests on this property, and checking it
  separately localizes a failure.

## The code

The code is `stationd/src/chat/server.rs` and `types.rs` beside it.

- **Data:**
  - `Link` holds `told: Told`, the nodes and the users with their
    topics.
  - `Node::refs` and `User::via` are the heard sets.
- **One function, `tell_links`,** compares and sends for every linked
  link.
- **Frame handlers** record what they read, and `tell_links` runs after
  each frame and on the 10-second timer.  They do not relay joins,
  leaves, topics, node links or unlinks, because the comparison sends
  them.  What users say is still relayed frame by frame
  (`handle_data_frame`).
- **Local user moves** (`arrived`, `departed_here`, `moved`) call
  `tell_links`.
- **Loop closing** (`heard_again`): when the later link is not the one
  the node link came on, stationd closes it, forgets what it heard there
  at once, and records the node on the link it came on.  `tell_links`
  then runs once, after the frame.

The tests in `stationd/src/chat/server/tests/told.rs` check the
differences `tell_links` sends, and those in `cycle.rs` beside it check
loop breaking on a triangle.

## Per-origin versions: dropped

Per-origin versions between our own nodes were also considered.  Each
node would number the changes to its own users' presence, keep the
number across restarts, and send it with every presence fact.  A
receiver would keep the highest number applied for each origin and drop
any fact whose number was not above it.  This was rejected because it
loses presence even on a tree.

- **A reconnect loses a user.**  On a chain O - A - B, user U1 joins at
  O as O's change 1, and B applies the join, so its highest for O is 1.
  The A-B link drops, and B's `link_drop` forgets U1, as the told sets
  require, but keeps its highest for O.  When the link comes back, A
  sends its state, with U1's join numbered 1 again.  One is not above
  one, so B drops it and does not list U1 again until U1 moves.
  Forgetting the highest number when the link drops does not help on a
  cycle, where O is still known another way.
- **A new link's state is out of order.**  If U2 joins O as change 1 and
  U1 as change 2, a new link is sent the difference in key order: U1's
  join (2) and then U2's (1).  The receiver drops U2's.
- **Loss-driven leaves have no number.** A node that loses a link
  tells its other links to forget what it heard there. Those leaves
  and unlinks are not changes at the origin, so they have no origin
  number. Sent with the origin's last number, they would be dropped
  and leave phantoms. Sent with none, versions would say nothing
  about them.

The two do not compose, because a single number per origin orders that
origin's changes as a stream, while told sets send the difference of a
state, which reorders and repeats facts.  Nor are versions needed, since
told sets and loop breaking already converge.  A version kept with each
fact, where the last writer wins per user and a leave is kept as a
tombstone, would compose with told sets, and could be added if the
window before loop breaking ever matters.

## Local users

Chat is stationd's chat component.  Each local user is a `ubbnode chat`
process, which subscribes to what the component publishes and makes its
requests through `Conferences`
([session-manager.md](../../stationd/design/session-manager.md) 4.4.1).
Users connected to the local node do not go through the link protocol.
Each topic is a publish-subscribe channel in the node: a local user
subscribes to the topics it is in, and what a local user says is
published to its topic once.  The links subscribe too, one subscriber
per linked node, and send on what the told sets and split horizon allow.

The channels are kept in `chat::roster::Roster`.  It holds the users
and, updated in every step that adds, removes or moves one, each topic's
subscribers: how many local users are in it, and each link with the
number of users heard on it who are in the topic.  Which local users
they are is known to the hub (`stationd/src/hub.rs`), which publishes to
them.  A link subscribes to a topic while a user heard on it is in the
topic, not because its told set holds one.  A line a local user says
goes once to the topic's local subscribers and its subscribing links.  A
line read from a link goes to the subscribing links on which its node is
not known.  A topic with no subscribers is dropped.

## Plan

Each step is a bead under `usrv-6so.189.52`.

1. Model: `told`, the comparison, `ToldIsHeard`; remove the three
   rules. Every `chat_links` configuration, `liveness` included, runs
   to completion in this step; `cycle`, `cycle_reach`, `tree`, `race`
   and `liveness` must hold.
2. Spec: engine tests for the two counterexamples and for the
   differences `tell_links` sends.
3. Engine: `Told`, `tell_links`, and the removals above.
4. Design: `chat-link-model.md`.

The bookmark `chat-unlink-wip` is dropped once this is accepted.
