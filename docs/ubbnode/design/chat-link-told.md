# Chat links: what each link was told

Bead `usrv-6so.189.52`. Status: approved (Dan, 2026-10-09), with loop closing as below.

## Problem

`chat_links_cycle.cfg` has never held: every recorded TLC result
violates `PresenceAgreesWhenQuiet`, and the manifest expects it to
hold. Two counterexamples, each found after the previous one was
patched:

1. (22 steps, main.) n1 links n3 and tells n2 `N(n1, n3)`. n2 relays
   n3's user to n1. n1 loses n3, and sends n2 no unlink, since it
   still knows n3 through n2. n2 loses n3. The stale `N(n1, n3)`
   arrives at n2, and n2 keeps a phantom n3 for good.
2. (27 steps, the `chat-unlink-wip` patch: an unlink goes to each link
   except the node's own neighbour and one on which it is known beside
   a third link.) After the n1-n3 link comes back, n2 knows n3 through
   n1, but neither n1 nor n2 knows n3's user.

Each patch to the `link_drop` rules has moved the failure rather than
removed it. The three rules `BreakLoops` adds to make up for a closed
link (`link_drop` keeps a user whose node is known on another circuit;
a leave for a user known elsewhere is answered with the user; an
unlink for a node known elsewhere is answered with a node link) each
fix one case of the same missing fact. A node does not know what it
has told each link. So when what it can reach changes, it cannot tell
a link what that link must now forget, and it guesses from what it
knows instead.

## Options

- **Keep patching the `link_drop` rules.** Three rounds have each
  produced a new counterexample. Rejected.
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
each frame. A node never tells a neighbour about itself: LinBPQ's
`node_xmit` and `user_xmit` send nothing about a node known on the
circuit, or about that node's users (`cn_find`, `HanksRT.c` 2153,
2191), and the far end is always known on its own circuit.

Whenever a node's state changes (a frame is read, a local user moves,
a link comes up or is lost), it compares, for every linked link, what
the link should be told with what it was told. It then sends:
- a node link, or a join and the user's topic, for what is missing;
- an unlink or a leave for what is no longer due;
- a topic frame for a user whose topic differs.

It then records the new told set.

A new link starts with an empty told set at both ends, so what the
comparison sends on it is `state_tell`. `link_drop` forgets what was
heard on the lost link and its told set, and the comparison on the
other links tells them what follows. Nothing is kept or answered as a
special case.

The three `BreakLoops` repair rules go. Finding a loop (a node link
naming a node already heard on another link, or naming the reader)
stays, and so does closing the later link of the two in callsign
order, which keeps a triangle whose links came up at once from closing
all three. What changes is what the reader keeps:
- When the later link is the one the node link came on, the reader
  closes it and reads nothing more from it, as before.
- Either way, the comparison that ends the step does not tell the
  circuit it closes anything more.
- When the later link is another one, the reader records the node
  link on the circuit it came on, and forgets everything it heard on
  the circuit it closes in the same step, as `link_drop` would.

The old rule, that a node closing the circuit a node was known on
learns nothing from the one it was heard on, is wrong with told sets.
The far end recorded that it told the node link, so not recording it
leaves what the reader heard on that link short of what it was told,
and nothing tells it again. TLC found this on `cycle` with the told
sets in place (2026-10-09): n1 closes its link to n3 on hearing `N(n2, n3)`
from n2, keeps nothing of n3 on n2's link, and forgets n3 and its
user when the closed link drops. Later n1 hears n3's user again from
n3, and n2's stale leave for that user, sent when n2 lost n3, removes
it. Forgetting the closed circuit at once matters as well: a node
holds each user on one circuit, so a join that follows the node link
on the surviving circuit would otherwise be ignored as already known,
and then lost when the closed circuit drops.

The redial delays, and the relay of what users say, stay as they are.

## Why it converges

For a far end running our chat, what an end has heard on a link is exactly what the
far end told it. Frames on a circuit arrive in order and are applied in
order, and the far end records them. What the far end told is, once
the network is quiet, what it should tell. So when the network is
quiet, every node's heard sets are what its neighbours should tell it.

On a tree, these are the nodes and users on the far side of each link.
By induction from the leaves, each node then knows exactly the nodes
and users connected to it, which is `PresenceAgreesWhenQuiet`.

A phantom needs some node to tell a link about a node or user it
heard only on that same link, and the rule above never does. Hence
the first counterexample cannot recur: once n1 loses n3, n3 is heard
only on n2's link, so it is no longer due to n2, and n1 sends n2 the
unlink.

A cycle of three or more links can still hold a phantom while it
stands. Loop breaking leaves the links a tree, and on a tree a phantom
needs a chain of links that ends at a leaf, which tells nothing back.

## LinBPQ far ends

LinBPQ does not record everything it is told.
- **A node link** for a node it already knows on any circuit is
  ignored (`HanksRT.c` 1435-1460).
- **A join** for a user it already has is ignored (1322-1342).
- **A leave** within 3 seconds of the user's join is ignored, and not
  relayed (1371-1377).  A web post logs its poster in, says the line,
  and holds the poster's leave until the chat task's 10-second timer
  finds at least 3 seconds gone since the join, so LinBPQ does not
  keep the poster listed.
- **An unlink** within 3 seconds of the node's link is ignored
  (1404-1409).

So against LinBPQ, a told set can hold what LinBPQ did not record.
That happens only while LinBPQ knows a node on two circuits, and
LinBPQ's own refusal of known nodes keeps that rare; it is LinBPQ's
window, as now. What LinBPQ tells us is recorded as heard exactly as
it arrives. The frames sent are LinBPQ's own `J`, `L`, `T`, `N` and
`Q`, in LinBPQ's form:
- A node link names the sending node, then the node and its alias
  (`id_link OurNode node alias`, as `node_xmit`, `HanksRT.c` 2155).
- An unlink has the same form (`id_unlink OurNode node alias`,
  `HanksRT.c` 2157): it is read as the node then its alias, and ours
  names the alias the link was told with the node, which the told set
  keeps.
- What a user says keeps the node the user is on and the user.
- A join is always followed by the user's topic, the default topic
  included.
- A join and a leave both carry the user's name and QTH, as
  `user_xmit` sends them.

## The model

`BreakLoops` keeps loop detection and closing the later link, with
the change above to what the reader keeps. A new variable, `told`,
replaces the three repair rules:
- `told[n][c]` holds the nodes and the users with their topics.
- Every action that changes a node's state ends with a comparison
  step that sends each linked circuit its difference. The comparison
  is part of the same step, as `state_tell` is now.
- `Answer`, `ReadOk` and `LinkDrop` reset or clear the circuit's told
  set.
- What a circuit is due leaves out its far end and the far end's
  users, and a join in the difference is followed by its topic frame.
- A circuit the step closes for a loop is left out of the
  comparison, as the engine has hung it up before `tell_links` runs.

The LinBPQ nodes of the variants with `BreakLoops` off are unchanged.

What should hold:
- `cycle`, `cycle_reach`, `tree`, `race` and `liveness` hold.
- `cycle_no_break` and `cycle_reach_no_break` still show LinBPQ's
  window.
- A new invariant, `ToldIsHeard`, says that when the network is quiet,
  each end's told set for a link equals what the far end heard on it.
  This is the property the argument above rests on, and checking it
  separately localizes a failure.

## The code

- **Data:**
  - `Link` gains `told: Told`, the nodes and the users with their
    topics.
  - `Node::refs` and `User::via` stay, as the heard sets.
- **One function, `tell_links`,** compares and sends for every linked
  link. It replaces `state_tell`, `node_tell`, `tell_link_drop`,
  `answer_leave`, the unlink answer in `handle_node_unlink_frame`, and
  `link_drop`'s keeping of users.
- **Frame handlers** record what they read and call `tell_links`.
  Their relays of joins, leaves, topics, node links and unlinks go: the
  comparison sends them. The relay of what users say (`relay`, `id_data`)
  stays.
- **Local user moves** (`user_login`, `user_logout`, `cmd_topic`) call
  `tell_links`.
- **Loop closing** (`heard_again`): when the later link is not the
  one the node link came on, the engine closes it, forgets what it
  heard there at once, and records the node on the link it came on;
  `tell_links` then runs once, after the frame.

`chat-link-model.md` will describe the told sets in place of the three
rules. The engine tests for the three rules become tests of
`tell_links`'s differences, and the two counterexamples become engine
tests.

## Per-origin versions: dropped

An addendum once proposed per-origin versions between our own nodes.
Each node would number the changes to its own users' presence, keep
the number across restarts, and send it with every presence fact.
A receiver would keep the highest number applied for each origin and
drop any fact whose number was not above it. Dan dropped it on
2026-10-11 (`usrv-6so.189.52.9`), because it loses presence even on a
tree.

- **A reconnect loses a user.** On a chain O - A - B, user U1 joins
  at O as O's change 1, and B applies the join, so its highest for O
  is 1. The A-B link drops, and B's `link_drop` forgets U1, as the
  told sets require, but keeps its highest for O. When the link comes
  back, A's state tell sends U1's join numbered 1 again. One is not
  above one, so B drops it and does not list U1 again until U1 moves.
  Forgetting the highest number when the link drops does not help on
  a cycle, where O is still known another way.
- **A state tell is out of order.** If U2 joins O as change 1 and U1
  as change 2, a new link's state tell sends the difference in key
  order: U1's join (2) and then U2's (1). The receiver drops U2's.
- **Loss-driven leaves have no number.** A node that loses a link
  tells its other links to forget what it heard there. Those leaves
  and unlinks are not changes at the origin, so they have no origin
  number. Sent with the origin's last number, they would be dropped
  and leave phantoms. Sent with none, versions would say nothing
  about them.

A single number per origin orders that origin's changes as a stream.
Told sets send the difference of a state, which reorders and repeats
facts, and the two do not compose. Nor are versions needed: told
sets and loop breaking already converge. The argument is under "Why
it converges", and `cycle`, `cycle_reach`, `tree`, `race` and
`liveness` hold. A version kept with each fact, last writer wins per
user with a tombstone for a leave, would compose with told sets. It
is recorded on the bead in case the window before loop breaking ever
matters.

## Local users

Chat is stationd's chat component, and each local user is a `ubbnode
chat` process that subscribes to what the component publishes and
asks it through `Conferences`
([session-manager.md](../../stationd/design/session-manager.md) 4.4.1).
Users connected to the local node do not go through the link protocol:
each topic is a publish-subscribe channel in the node, a local user subscribes to the topics it is in, and what
a local user says is published to its topic once. The links subscribe
too, one subscriber per linked node, and send on what the told sets
and split horizon allow.

In the engine the channels are `chat::roster::Roster`, which holds the
users and, kept with them in every step that adds, removes or moves
one, each topic's subscribers: its local users, and each link with
the number of users heard on it who are in the topic. A link
subscribes to a topic while a user heard on it is in the topic, not
because its told set holds one. A line a local user says goes once to
the topic's local subscribers and its subscribing links; a line read
from a link goes to the subscribing links on which its node is not
known. A topic with no subscribers is dropped.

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
