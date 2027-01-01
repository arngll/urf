# ROSE: every logical channel is one X.25 interface

ROSE is the packet layer of X.25 carried over AX.25 links between
switches.  This document says how packetd decides what a packet on a
logical channel does, and why a call switched through this node is
built from the same parts as a call this node places or answers.  The
standard is ITU-T X.25 (10/96); section and table numbers below are
its.  What Linux does comes from the ROSE specification in
`/home/cross/reference/rose-spec` and from the kernel this project
tests against; `docs/design/linux-ax25-errata.md` records each place
where Linux departs from the standard.

## The problem

A packet arrives from a neighbor on a channel, and the channel is in
some state.  X.25 Annex C gives, for every state and every packet, what
a switch does.  If packetd asks that question in several places, each
place has to know the whole table, and the place that forgot a cell is
where the fault is.  Three kinds of channel exist: one with a call
this node placed or answered, one with no call that still waits for a
clear to be confirmed, and one half of a call switched between two
neighbors.  The reading of December 2026 found faults of exactly that
kind in each: a reset that crossed ours was confirmed where X.25 sends
nothing, data from the half of a switched call that had finished its
reset was discarded, a clear confirmation nobody asked for ended a
switched call and left its ends up, and several packets X.25 answers
were dropped in silence.

## The decision

There is one table, one state machine for a channel, and one way to
use it.

The table is Annex C's Tables C.3 and C.4, written once in
`packetd/protocol/src/rose/`.  It takes the channel's state and the
kind of packet and gives the action: the packet is taken, discarded,
or answered by clearing the call or resetting it with the diagnostic
the table names.  Nothing else in packetd chooses a diagnostic for a
packet that does not fit its channel's state.

The state machine is the call in `rose::state`.  A channel that is not
free has one, whether or not anybody is on the other side of it.  A
call this node refused, and a channel cleared for a packet that did
not belong on it, are calls in Awaiting Clear Confirmation whose user
is nobody.  There is no second record for such a channel.

A call switched through this node is two calls: the one this node
answered from the caller's neighbor, and the one it placed to the next
neighbor.  Each is the other's user.  What one is told by its neighbor
is done to the other in the same step.  The switch has no state of its
own for a reset or a clear in progress; each half has its own, as any
call does.

## The states

X.25 has three sets of states.  The restart states r1 to r3 belong to
a neighbor's link and are in `rose::neighbor`.  The call states p1 to
p7 belong to a channel, and the flow control states d1 to d3 exist
inside p4.  Annex C is written for a DCE that receives from a DTE.
Both ends of a ROSE link are switches, so this node applies the table
to every neighbor: where the table says DTE, read the neighbor, and
where it says DCE, read this node.

A call rests in six states.  They are the six Linux numbers its
sockets by, which is how lsockemud reports them.

| State | X.25 | Linux | What is out |
|---|---|---|---|
| Ready | p1 | 0 | Nothing; the channel is free |
| Awaiting Call Accepted | p3 | 1 | Our CALL REQUEST |
| Deferred Call Acceptance | p2 | 5 | The neighbor's CALL REQUEST, not yet answered |
| Data Transfer | p4, d1 | 3 | Nothing |
| Awaiting Reset Confirmation | p4, d3 | 4 | Our RESET REQUEST |
| Awaiting Clear Confirmation | p7 | 2 | Our CLEAR REQUEST |

X.25's other three states are passed through within one step.  This
node confirms a neighbor's clear and a neighbor's reset when it takes
them, which X.25 allows (the confirmation has local significance), so
p6 and d2 last no longer than the handling of one packet.  A call
collision, p5, is settled when it happens.

## The table

Each cell says what a packet from the neighbor does to a channel in
that state.  "Clear n" is Annex C's ERROR (p7) # n: the packet is
discarded, a CLEAR REQUEST with the cause Local Procedure Error and
diagnostic n goes to the neighbor, the call's user is told the call
ended for Remote Procedure Error with the same diagnostic, and the
channel waits for the confirmation.  "Reset n" is ERROR (d3) # n, the
same with a reset.  "Discard" does nothing.

| Packet | Ready | Awaiting Call Accepted | Deferred Call Acceptance | Data Transfer | Awaiting Reset Confirmation | Awaiting Clear Confirmation |
|---|---|---|---|---|---|---|
| CALL REQUEST | a new call | call collision | Clear 21 | Clear 23 | Clear 23 | Discard |
| CALL ACCEPTED | Clear 20 | accepted | Clear 21 | Clear 23 | Clear 23 | Discard |
| CLEAR REQUEST | confirmed | confirmed; the call was refused | confirmed; the call is over | confirmed; the call is over | confirmed; the call is over | the call is over; nothing is sent |
| CLEAR CONFIRMATION | Clear 20 | Clear 22 | Clear 21 | Clear 23 | Clear 23 | the call is over |
| RESET REQUEST | Clear 20 | Clear 22 | Clear 21 | confirmed; the user is told | the reset is over; nothing is sent | Discard |
| RESET CONFIRMATION | Clear 20 | Clear 22 | Clear 21 | Reset 27 | the reset is over | Discard |
| DATA, RR, RNR, REJ, INTERRUPT, INTERRUPT CONFIRMATION | Clear 20 | Clear 22 | Clear 21 | taken | Discard | Discard |
| A restart packet on a channel other than 0 | Clear 41 | Clear 41 | Clear 41 | Reset 41 | Discard | Discard |
| A packet too short to have a type | Clear 38 | Clear 38 | Clear 38 | Reset 38 | Discard | Discard |
| A type this node does not know | Clear 33 | Clear 33 | Clear 33 | Reset 33 | Discard | Discard |

A packet that is taken in Data Transfer is then checked as Table C.4's
notes say: an invalid P(S) resets with diagnostic 1 and an invalid
P(R) with 2, a packet longer than the channel takes with 39, an
INTERRUPT while one is unconfirmed with 44, an INTERRUPT CONFIRMATION
nothing asked for with 43, and a DATA packet with the D bit, which
ROSE does not carry, with the cause Incompatible Destination and
diagnostic 40.  An INTERRUPT with no user data or more than 32 octets
is a packet too short or too long and resets with 38 or 39.

A CALL REQUEST that is cut short, or whose address lengths or digits are
not valid, is a CALL REQUEST to the table.  On a free channel it is
refused with the cause Local Procedure Error and the diagnostic Table
C.3's list a gives the fault: 38, 67 or 68.  In Awaiting Call Accepted it
is no call to collide with, and clears the call with that diagnostic.
Everywhere else the table's own answer stands.

"A new call" and "call collision" are actions of their own in the table.
The machine of one channel cannot carry them out, since a new call needs
the listeners and the routes, and a collision needs a second channel.
The switch asks the table, and does those two itself.  Every other action
is the call's.

On a free channel "Clear n" has no call to end.  The CLEAR REQUEST
goes, and the channel is a call in Awaiting Clear Confirmation with no
user until the neighbor confirms or T3 runs out.

Table C.1 and Table C.2 cover what is not on a call's channel: a
packet of fewer than two octets, a general format identifier ROSE
does not use, a channel number above the neighbor's `max_calls`, and
anything but a restart packet on channel 0.  X.25 answers these with
a DIAGNOSTIC packet (38, 40, 36 and 36) and changes no state.  On
channel 0, a packet with no type draws 38 and one of a type this node
does not know draws 33 (Table C.2).  packetd does the same.  A
neighbor that has no DIAGNOSTIC packet is given the option
`nodiagnostics`, and is then sent none.  `max_calls` is the range of
channels agreed for the link and binds both ends, so it must take in
every channel the neighbor may choose.  A Linux neighbor may place its
first call on the channel its `rose_maximum_vcs` names, 50 by default,
and does nothing about the DIAGNOSTIC packet it draws when that is above
`max_calls`.

## What is decided outside the table

The table knows the state of one channel and the kind of one packet.
Three decisions about a packet need more than that and are made in
`packetd/src/rose.rs`.

**Which end keeps the channel in a call collision.**  This depends on
whether this node is the DTE or the DCE on the link, and on whether the
call placed here has another channel or another neighbor to go to.  The
rule is under "Calls", below.

**Where a refused call goes next.**  In Awaiting Call Accepted the table
says that a CLEAR REQUEST is confirmed and the call was refused.  If the
cause is Out of Order or Not Obtainable and the routes name another
neighbor that can take the call, the clear is confirmed and the call
moves there, so it is not over and the call's own machine is not given
the clear.  If they name none, the call is given the clear with the cause
Out of Order.  The table cannot say which, because it knows no routes.

**When a free channel's clears are no longer confirmed.**  The table
confirms a CLEAR REQUEST on a free channel each time.  An old Linux
neighbor answers the confirmation with another CLEAR REQUEST, and the two
would go on for as long as the link is up.  This node confirms two in a
row on a free channel and drops those after them, until another packet
comes on the channel or a call is placed there.  A neighbor that follows
X.25 sends the CLEAR REQUEST of one call twice at most, so it is always
confirmed.  The count is of what came before, and the table has no past.

One thing is done before a call is given a packet and decides nothing
about it.  When a neighbor resets one half of a switched call in Data
Transfer, that half drops what it still holds unsent.  It has to be done
first, since the call sends what it holds as soon as it has confirmed the
reset, and what was written before a reset may not follow it.

## Where two packets cross

X.25 settles a crossing in favor of the DCE, and here both ends are
one.  Three crossings need a rule that works when the neighbor follows
the same standard and when it runs Linux.

**Clears.**  Our CLEAR REQUEST and the neighbor's cross.  X.25 4.1.9
has each end take the other's as the end of the call and send no
confirmation.  Linux, awaiting a confirmation, answers a CLEAR REQUEST
with a CLEAR CONFIRMATION.  That confirmation then arrives on a
channel which is free, where the table says Clear 20, and this node
answers it so.  The per-neighbor option `confirms_collisions` is for a
neighbor that does as Linux does.  With it, after a clear collision the
channel discards one CLEAR CONFIRMATION: it stays unavailable for a new
call of ours until one arrives, a CALL REQUEST arrives, or T3 runs out.
Without it the channel is free as soon as the clears cross.

**Resets.**  The same, inside Data Transfer.  X.25 4.4.3.3 has the
reset complete at both ends with no confirmation.  Linux answers with
a RESET CONFIRMATION, which arrives in Data Transfer, where the table
says Reset 27, and this node answers it so.  With
`confirms_collisions`, after a reset collision the call discards one
RESET CONFIRMATION that arrives before anything else on the channel.

**Calls.**  Our CALL REQUEST and the neighbor's name the same channel.
X.25 has one end of a link the DTE and the other the DCE, and 4.1.6
decides by that: the DTE's call stands and the DCE cancels its own.
This node does the same.  When it is the DTE it keeps its call on the
channel and discards the neighbor's CALL REQUEST.  When it is the DCE
it takes the incoming call on the channel and places its own again on
another channel, as a call does when it goes to an alternative route.

The two ends number their channels from opposite ends, the DTE from the
top and the DCE from the bottom, so two calls placed at once take
different channels until every channel between them is in use.  A call
that waited for the restart is the exception.  Its channel was chosen
before the roles were known, so two such calls may name the same one,
and the roles then decide between them.  All of this holds only while
the two roles differ, and X.25 does not say how two equal switches come
by them.  ROSE takes them from the restart: the end that asked is the
DTE and the end that answered is the DCE.  When the two RESTART REQUESTs
cross, each end has both asked and answered, and this node then takes
the roles from the link's two addresses: the end whose address sorts
lower is the DTE.

A neighbor's request that arrives while this node's own is unanswered
does not by itself show that the two crossed, because the neighbor may
never have taken this node's request.  Linux, for one, drops every
packet from a station that none of its routes names.  Such a neighbor
asked and was answered, and is the DTE.  So the neighbor's request makes
this node the DCE, as it always does, and T0 stops, since nothing is
sent again on a link that is restarted.  The crossing is settled when
the neighbor's RESTART CONFIRMATION of this node's request arrives after
that: only a neighbor that took the request confirms it.  A CALL
REQUEST from the neighbor always follows its confirmation, so a
collision finds the roles settled.

Linux makes itself the DCE whenever a RESTART REQUEST arrives, also one
that crosses its own, so two Linux nodes whose requests cross are both
the DCE and both number from channel 1.  It also always gives up its own
call for an incoming one, as a DCE does, and does not tell the program
whose call it was (errata R9).  The per-neighbor option
`dce_when_restarts_cross` is for such a neighbor.  With it this node is
the DTE after a crossing whatever the addresses, so the two ends number
from opposite ends, and in a collision this node's call stands and
Linux answers it.  Without the option, a node whose address sorts
higher than a Linux neighbor's is the DCE beside it after a crossing:
calls placed at the same moment collide on channel 1, this node's call
moves and arrives at Linux as a new one, and the first, which Linux
took on the old channel, ends when Linux answers it there (Clear 21).

**Restarts.**  The neighbor's link keeps its present handling.  It
confirms a RESTART REQUEST that crosses its own, as Linux does, and
discards a RESTART CONFIRMATION it was not waiting for, where Table
C.2 would restart the link again; two ends that both confirm would
otherwise restart each other without end.

An AX.25 link that starts over and loses what this node had on it
(ax25-netrom-architecture.md, "The users of a link") is an out of order
condition that has been recovered, in the terms of X.25 4.6.  The calls
on the neighbor are lost, what this node knew of the restart goes with
them, and it asks for a restart again, so that the roles are taken anew
from what follows.  Nothing yet marks where the old link's packets end:
one that the link gives twice, or that was still waiting to be sent, is
read as the new link's (urf-knn.68.655).

**Proposal: a link that starts over always begins the interface again
(urf-knn.68.655).**  This waits for the owner's approval, and nothing of
it is built.

Today ROSE begins again only when the link was let go with DISC and
asked for anew.  When a SABM or SABME arrives on a link that is up, or
this node sends one after an FRMR, the link gives the neighbor again
what it had not acknowledged, and ROSE changes nothing.  If the neighbor
had taken those packets and only the acknowledgments were lost, it is
given them twice.  A second RESTART REQUEST looks like a new one, so the
end that receives it clears its calls and becomes the DCE, and the other
end may already be the DCE.  Both ends then give way when two calls
collide, and neither call stands until the link is next restarted.

The proposal is that ROSE treats every link that starts over as it now
treats one that was let go.  The calls on the neighbor are lost, and
ROSE asks for a restart at once.  Nothing it wrote for the old link goes
on the new one, whether it was sent and not acknowledged or was still
waiting to be sent.  X.25 4.6.1 asks for the packet layer to be told of
any recovery that may have lost or duplicated data, and 4.6.2 names the
reset of the data link layer among the conditions that a network may
take for out of order.

The link drops what ROSE wrote by closing ROSE's end of it, as it does
for any user that leaves, and ROSE takes a new end before it asks for
the restart.  An end then belongs to one link only.  A packet that ROSE
writes before it has read that the link started over goes to the closed
end and is lost with the rest, so the time between the two needs no rule
of its own.  The tap already has the start of the new link in its place
among the frames that arrive.  NET/ROM and FlexNet keep their present
handling, and what they wrote still goes again.

The cost is that an AX.25 reset ends the ROSE calls through that
neighbor, where most of them now survive it.  A narrower rule would keep
them: begin again only if a restart packet of ours was unacknowledged
when the link started over.  It is enough between two packetd nodes, but
not beside Linux, which sends its own unacknowledged frames again after
a reset and does not tell its ROSE layer.  Its old RESTART REQUEST then
reaches a node that has nothing of its own outstanding, and makes it the
DCE beside a DCE.

The three rules were tried in a copy of `rose_restart.tla` in which a
packet can be delivered and not yet acknowledged, and a reset sends such
packets again.  Each row was run with up to four RESTART REQUESTs from
each end and two links that start over.  The Linux column is for a Linux
node at the lower address, with `dce_when_restarts_cross` set for it
here, and for one at the higher address without the option.

| When the link starts over | Two packetd nodes | packetd and Linux |
|---|---|---|
| What is unacknowledged goes again, as built | both can be the DCE | both can be the DCE |
| ROSE begins again if its restart was not settled | the roles differ | both can be the DCE |
| ROSE always begins again | the roles differ | the roles differ |

If this is approved, `rose_restart.tla` gains the unacknowledged packets
and the reset, with a configuration for each of the first two rows that
fails, and "The users of a link" in ax25-netrom-architecture.md says that
ROSE, like text, loses what it had on the air.

## A switched call

A CALL REQUEST for another node is answered as any call is, and held
in Deferred Call Acceptance.  This node places a call for it to the
next neighbor on the route.  The placed call carries what the caller
sent: both addresses, the callsigns and digipeaters, the random number
by which a loop is recognized, and the call user data, unchanged.
When the placed call is accepted the held one is accepted.  When it is
refused for a cause of the network (Out of Order or Not Obtainable) it
goes to the next alternative, the same way a call of this node's own
does.  Network Congestion is not among them, because it is what every
switch answers with when nobody listens at the called address, and
another route would lead to the same station.  When no alternative is left, or the far end
itself refused, the held call is cleared with the cause, the
diagnostic and the facility that says where the call failed.

Once both are in Data Transfer, each is the other's user:

| One half is told | The other half |
|---|---|
| DATA, with its Q and M bits | sends it, cutting it for its own neighbor's packet length if it must; a packet cut keeps M on every piece but the last, which keeps the M it came with |
| An INTERRUPT | sends it; when its neighbor confirms, the first half confirms |
| A reset, by its neighbor | resets, with the same cause and diagnostic |
| A reset this node made for a fault in a packet (the table's "Reset n") | resets, with the cause Remote Procedure Error and the same diagnostic |
| The call is over, cleared by its neighbor | says goodbye: its CLEAR REQUEST, with the same cause and diagnostic, follows what it still holds, within the goodbye timer |
| The call is over for a fault (the table's "Clear n") | is cleared, with the cause Remote Procedure Error and the same diagnostic |
| The call is lost with its neighbor's link, or its neighbor restarted | is cleared, with the cause Out of Order |

Each half runs its own window with its own neighbor.  P(S) and P(R)
are not passed through; X.25 gives P(R) local significance when the D
bit is clear, and ROSE has no D bit.  This node acknowledges what a
half takes when it has room for it.  A half whose partner holds a
window's worth unsent tells its neighbor RNR, and RR when the partner
has sent it.  Nothing is combined: a half never joins two packets into
one.

A call whose user is an AX.25 link follows the same rule for a reset:
one of the call starts the link over, unless `user_link_resets #false`
is set, and a link that starts over resets the call
(ax25-netrom-architecture.md, "User access").

A reset discards what each half had sent and not seen acknowledged,
as X.25 4.4.3 has it.  What a half takes after its own reset is
complete is kept by its partner and goes when the partner's reset is
complete, so nothing sent after a reset is delivered before the reset
is (X.25 4.5).

The per-neighbor options apply to a half as to any call on that
neighbor, with one exception.  `nointerrupts` stops this node from
sending an INTERRUPT of its own to a neighbor that mishandles them; an
INTERRUPT that is passing through is always sent on, and the neighbor
deals with it.  A half has no idle timer.  The ends of a call decide
how long it lives.

## What changes on the wire

Acknowledgments are per hop where they were end to end.  A caller's
window opens when this node has taken its data, not when the far end
has.  A clear and a reset are confirmed by this node when it takes them,
where the confirmation used to come from the far end.  A reset or a
clear that crosses ours draws no confirmation, and a confirmation that a
neighbor sends after such a crossing is an error, unless the neighbor
has the option `confirms_collisions`.  Packets that do not fit their
channel's state are answered as the table says where some were dropped.
DIAGNOSTIC packets go to neighbors that are not marked `nodiagnostics`.

None of this asks anything new of a Linux neighbor that has the option
`confirms_collisions`.  A Linux end sees a neighbor that confirms
promptly and acknowledges promptly.  A Linux switch between this node
and the far end relays every packet of a call with its channel
rewritten, so this node's half and the far end run the call between them
as two ends do.

## Timers

T1, T2 and T3 keep their values and what they do when they run out.
The goodbye timer bounds how long a CLEAR REQUEST waits for what the
call still holds, and that now includes INTERRUPTs written and not yet
confirmed.

## What is cut when

A call keeps what its user wrote as whole messages and cuts each into
packets when it goes out, for the neighbor it goes to.  A call that
moves to an alternative route before it is accepted therefore sends
packets its new neighbor takes.  The paclen that a message is cut at is
the one in force when the user wrote it, since a change of paclen takes
its place among the user's writes.  On a call with `message_per_packet`,
paclen does not come into it.

No packet is cut longer than the AX.25 link to the neighbor carries: 128
segments where the link segments, one frame where it does not.  The link
knows this length, and the call cuts to it, because only the packet layer
has the M bit that keeps the pieces one message.  X.25 has the network do
the same where the receiving interface takes shorter packets than the
sending one (4.3.5).  A reset with diagnostic 39 is for a packet longer
than the interface it arrives on allows (4.3.2), and not for one that is
too long for the next.  The rule is one for a call of a client and for a
half of a switched call, and it comes before `message_per_packet`: a
message too long for one packet on the link goes in several, since the
other choice is to lose it.

A CALL REQUEST cannot be cut.  When the link to the next neighbor cannot
carry it, the call goes to the next alternative, and when there is none it is
cleared at once with incompatible destination, 39, as X.25 clears a call whose
packet is not "compatible in size with all interfaces en route" (5.2, NOTE,
and table C.3, list a, 35).

## Models

`rose_call.tla` is one channel against a neighbor that may send
anything.  Its actions follow the table, and it is checked both with
`confirms_collisions`, where one confirmation is discarded after a
collision, and without.  `rose_transit.tla` is two such channels with
this node between them, and the routing of a call among alternatives;
its properties about alternatives, loops and lost links are stated over
the two calls.  `rose_transit_data.tla` is the same two calls once both
are up: data, an interrupt, resets, RNR and the clear that follows what
is still held.  Neither module needs the state of the other, and one
module for both would have to explore every combination of the two.  `rose_splice.tla` is the splice of a call to a user's
AX.25 link, and has the resets of either side.  `rose_restart.tla` is
the restart of a neighbor's link and the role each end takes from it,
with packetd or Linux at either end.  It checks that the roles differ
once the restart is over (`RolesDiffer`) and that both ends decide a
call collision the same way (`CollisionsAgree`).  Each rule under
"Calls" and "Restarts" above has a configuration that leaves the rule
out and fails, and two more show Linux's own behavior, with and without
`dce_when_restarts_cross` at this node.

## Order of work

1. The table, as a function of state and packet kind, with a test for
   each cell that cites the standard.
2. The call follows the table: the collisions, the INTERRUPT faults,
   the goodbye that waits for INTERRUPTs, and messages cut when sent.
   `rose_call.tla` follows.
3. A channel without a call is a call with no user.  The neighbor's
   link answers Tables C.1 and C.2, and settles a call collision by
   its role on the link.
4. A switched call is two calls.  `rose_transit.tla` follows.

After each step the tests of `protocol` and `packetd` pass and the
live tests against Linux and FPAC pass.
