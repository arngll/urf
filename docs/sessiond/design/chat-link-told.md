# Chat links: what each link was told

Bead `usrv-6so.189.52`. Status: proposed, for review.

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
> heard on a link other than L.

This is the split horizon LinBPQ already applies to relaying (`echo`,
`user_xmit`, `node_xmit`), applied to the whole state rather than to
each frame. Whenever a node's state changes (a frame is read, a local
user moves, a link comes up or is lost), it compares, for every linked
link, what the link should be told with what it was told. It then
sends:
- a node link or a join for what is missing;
- an unlink or a leave for what is no longer due;
- a topic frame for a user whose topic differs.

It then records the new told set.

A new link starts with an empty told set at both ends, so what the
comparison sends on it is `state_tell`. `link_drop` forgets what was
heard on the lost link and its told set, and the comparison on the
other links tells them what follows. Nothing is kept or answered as a
special case.

The three `BreakLoops` repair rules go. Finding a loop (a node link
naming a node already heard on another link, or naming the reader) and
closing the later link stay as they are. So do the redial delays, and
the relay of what users say.

## Why it converges

For a usrv far end, what an end has heard on a link is exactly what the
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
- **An unlink** within 3 seconds of the node's link is ignored
  (1404-1409).

So against LinBPQ, a told set can hold what LinBPQ did not record.
That happens only while LinBPQ knows a node on two circuits, and
LinBPQ's own refusal of known nodes keeps that rare; it is LinBPQ's
window, as now. What LinBPQ tells us is recorded as heard exactly as
it arrives. The frames sent are LinBPQ's own `J`, `L`, `T`, `N` and
`Q`, so nothing changes on the wire.

## The model

`BreakLoops` keeps loop detection and closing. A new variable, `told`,
replaces the three repair rules:
- `told[n][c]` holds the nodes and the users with their topics.
- Every action that changes a node's state ends with a comparison
  step that sends each linked circuit its difference. The comparison
  is part of the same step, as `state_tell` is now.
- `Answer`, `ReadOk` and `LinkDrop` reset or clear the circuit's told
  set.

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

`chat-link-model.md` will describe the told sets in place of the three
rules. The engine tests for the three rules become tests of
`tell_links`'s differences, and the two counterexamples become engine
tests.

## Plan

Each step is a bead under `usrv-6so.189.52`.

1. Model: `told`, the comparison, `ToldIsHeard`; remove the three
   rules. TLC runs it in the daily run; `cycle` and `cycle_reach` must
   hold.
2. Spec: engine tests for the two counterexamples and for the
   differences `tell_links` sends.
3. Engine: `Told`, `tell_links`, and the removals above.
4. Design: `chat-link-model.md`.

The bookmark `chat-unlink-wip` is dropped once this is accepted.
