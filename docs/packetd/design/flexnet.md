# FlexNet

FlexNet is the packet switch software of the RMNC node computers.  It
was written in Darmstadt by Jost, DK7WJ, and Sonnabend, DG3FBL.  The
1995 paper listed below says that it was conceived in 1987, and the 1990
paper that it first ran on an RMNC at the beginning of 1989, as version
2.0.  It is the standard in the packet networks of Central Europe:
Germany, Austria, Switzerland, and their neighbors.

This document has three parts.  The first says how a FlexNet network
routes, from the published papers.  The second says what two FlexNet
nodes send each other, which the papers leave out.  The third is a
design for packetd to take part in such a network as a node, beside
NET/ROM, ROSE and ARNGLL.  **All of the design is built but the finding of
neighbors by `FLXNET` frames and the search for a station, which are the
last stage in "Order of work".**  A node that is configured learns the
network and announces what it has learned, other nodes learn the way to it
and through it, and calls placed by it and through it follow the table.

## Sources

The papers are in `docs/packetd/specs`: the 1990 ARRL CNC paper
"FlexNet, the European Solution" (`flexnet-cnc1990-dk7wj-dg3fbl.pdf`),
the 1995 DCC paper (`flexnet-dcc1995-dk7wj.pdf`), XNet's "Secret
Internals" (`xnet-internals-dl1gji.pdf`, in German) and the XNet manual.
They describe the algorithm and the node, but not the frames.

The frames come from FluxNet (github.com/dg1yfe/FluxNet), a
reimplementation of FlexNet in Elixir under the BSD 3-Clause license.
We read it at its release candidate 26-12-01-rc.3.  FluxNet has no
protocol document.  What it knows is in its source, its tests and its
notes on decisions, and the second part of this document is that
knowledge written out in our words.  FluxNet's authors say that they
worked from the behavior of FlexNet/32 and of a FlexNet node of 2002,
and that their studies of it are kept outside their repository, so we
cannot check a rule against anything but their code.  "What is
uncertain" below says which rules they report as measured against the
original and which they do not.

Nothing of FluxNet's code is to be translated.  The code that speaks
this protocol is written from this document, and FluxNet is credited in
`THIRD-PARTY-NOTICES.md`.

## How it routes

FlexNet routes at the link layer.  A frame that crosses the network is
an ordinary AX.25 frame whose digipeater field names the node where it
enters and the node where it leaves.  The hops between those two are the
network's business and do not appear in the frame.  The 1990 paper calls
this "simulated digipeating".

When the network sees a SABM on such a path, it builds a virtual circuit
hop by hop.  Each hop has its own acknowledgments and its own flow
control with RR and RNR, and the UA is held back until the far end has
answered.  A frame that belongs to no circuit, such as a UI frame, is
routed as a datagram.  The PID is passed through unchanged, so NET/ROM,
ROSE and IP can all travel over FlexNet.

FlexNet has no network or transport layer of its own, so it adds no
header and has no end-to-end acknowledgment, fragmentation or time to
live.  The digipeater addresses are the route.  Because every frame
carries the entry node, the path is reversible: the station being called
can see the way back even if the caller did not name it.

A node has one callsign for all of its channels.  It decides which
channel to send a frame on from its list of links, or from the SSID if
it has more than one user channel.  Users cannot address a link channel
directly, which keeps the links free of collisions.

## How it chooses a route

In the papers the sysop enters the neighbors by hand.  Two nodes that
each list the other keep a permanent AX.25 connection open and exchange
the destinations they know over it.  With a connection always open,
there is no need for periodic broadcasts.  A node sends an update when a
runtime has changed enough to matter, and when the connection drops,
every route through that neighbor is deleted at once.

The metric is time.  Every five minutes a node measures the round trip
of a 200-octet test frame to each neighbor, and the average of the last
sixteen measurements is the runtime of that link, so it reflects both
the load on the line and the retries.  The cost of a route is the sum of
the runtimes of its links, and the route with the smallest sum wins.

XNet's notes add that each hop increases the figure it passes on by a
quarter, so the figure for a long path grows exponentially and routing
information does not travel far.  With the ceiling of 5000 times 100 ms,
news of a destination reaches about 30 hops.  A node has room for 600
destinations, and lowers the ceiling when it would otherwise have to
hold more.  Because of the surcharge the figures are not real times, and
a fast path with many hops can lose to a slow path with few.

Loops are prevented by a sink-tree algorithm with an adaptive hold-down
timer, under which bad news travels faster than good.  That is why no
time to live is needed.  A neighbor that does not speak the internode
protocol, a mailbox for example, is probed with periodic connection
attempts.  Either a UA or a DM is enough of an answer to time the link,
and to notice when the neighbor goes down.

## Using a FlexNet network as a user

packetd can use a FlexNet network the way a user does, and needs nothing
special to do so.  A call names the entry and exit nodes as digipeaters
(`call --via`, or `Dial.via` in `packet.v1.ax25`), the network builds
the circuit, and the answer comes back along the reverse of that path.
UI frames with digipeaters travel the same way.  Since a FlexNet node
passes every PID, NET/ROM and ROSE work across one as they would across
an ordinary digipeater.

A FlexNet network that wants packetd to take part in its routing without
the protocol below can use INP3, which packetd speaks and XNet speaks
alongside FlexNet (see INP3 in the
[architecture](ax25-netrom-architecture.md)).

# The protocol between nodes

Everything in this part is FluxNet's account of the protocol.  Times
are in ticks of 100 ms unless a unit is given.

## The link between two nodes

Two neighbors keep one connected AX.25 link between them, from each
node's lowest address to the other's.  Either may place it.  Every I
frame on it has PID 0xCE and carries one message.  A message is ASCII
text that begins with a digit, which says what it is, and ends with a
carriage return.  An I frame under another PID on this link is a fault.

| Digit | Message | Contents after the digit |
|---|---|---|
| `0` | hello | the node's highest SSID as one character (0x30 plus the SSID), two spaces, one octet of flags |
| `1` | link time | the sender's mean round trip in ticks, in decimal |
| `2` | probe | 199 spaces, so that the frame carries 201 octets |
| `3` | routes | any number of entries, then an optional suffix `+`, `-`, `:` or `;` |
| `4` | ceiling | a cost in decimal, then a space or `!` |

FluxNet's older decoder also knows messages that begin with `6` and `7`
and calls them relays.  Its peer does nothing with them, and neither it
nor we know what they carry.

A decimal number is one or more digits with no sign.  A hello is read
from its first five octets, and whatever follows them is ignored.  Its
SSID character is 0x30 to 0x3F, the two spaces must be spaces, and the
flags octet is kept whatever it is.  A link time message is the digit,
the number and the carriage return, and a ceiling message is the digit,
the number, the space or `!`, and the carriage return.  A routes message
ends with its carriage return too, and one with anything after it, or
without it, cannot be read.  Any message that begins with `2` is a
probe.  A message that cannot be read, or that begins with any other
octet, is ignored.

**Hello.**  The node that answered the other's SABM sends its hello as
soon as the link is up.  The node that placed the link waits for that
hello and then sends its own.  A node sends one hello on a link, and
sends it again only when the link is reset.  No other message is sent
before the hello.  A hello that has not come 600 ticks after the link
came up fails the link.

The flags octet is 0x20, plus 2 if the node is "extended", plus 1 if it
offers compression.  FluxNet sets the extended bit when the last digit
of the node's callsign is not among its first three characters, or when
the callsign has no digit, and never offers compression.  A node that
has the extended bit drops a link whose other end does not.  We do not
know what the bit means to the original.

A node that receives a hello forgets everything it learned from and
announced to that neighbor before, takes the SSID in it as the top of
the range of addresses the neighbor serves, and begins the exchange of
routes.  The bottom of the range is the SSID of the address the link is
to, and a hello whose SSID is under it gives a range of that one
address.

A hello that arrives when the exchange has already begun starts it over
as the first one did.  The turn goes back to the node whose address
sorts lower.  A probe that is still unanswered is forgotten, because the
neighbor has forgotten it, and the next probe is due as it was after the
first hello.  The samples of the link time are kept.  Since the node
forgets what it announced, the neighbor is again owed the node's ceiling
if that is under 3000.

**Timing the link.**  A node sends a probe, and the neighbor answers
with a link time message that carries its own mean.  The time from the
probe to the answer is one sample, held between 1 and 4095 ticks.  The
node's mean is the rounded mean of its last sixteen samples.  The node
that placed the link takes twice the time the link took to come up as
its first sample.  The cost of the link is half the sum of the two
means, rounded up, and never less than 1.  When the neighbor's mean is
0 the cost is the node's own mean.

The node that answered the link probes as soon as it has the hello, and
the node that placed it 50 ticks after.  The next probe follows the
answer by 32 × (cost + 4) ticks, or by 3200 ticks when the cost is 96 or
more.  A node that has no sample yet answers a probe with a mean of 0.
A link time message that no probe asked for changes the cost without
adding a sample.  A probe that has no answer after 3000 ticks fails
the link.  While a probe is unanswered the node announces no new route
and no lower cost, because the answer may change them.

**Routes.**  An entry is a callsign padded with spaces to six
characters, the lowest and the highest SSID of the range it covers as
one character each (0x30 plus the SSID), the cost in decimal, and one
space.  A cost of 0 withdraws the destination.  A routes message holds
whole entries, and a node starts a new message once the one it is
filling has passed 202 octets, counting the digit and the entries and
not the suffix or the carriage return.  A routes message may have no
entry and no suffix, which says nothing, and a node does not send one.

When a routes message is read, an entry is left out, and the rest are
kept, if either SSID character is not 0x30 to 0x3F, if the highest SSID
is under the lowest, or if the six characters are not a callsign padded
with spaces at its end.  FluxNet also leaves out a callsign in lower
case; we read it in upper case, as we read every callsign.  A message in
which an entry has no cost, or no space after its cost, cannot be read
at all.

**Turns.**  Routes go one way at a time.  When the exchange begins, the
node whose address sorts lower has the turn.  Addresses are compared as
the padded callsign followed by the SSID character.  The node with the
turn sends entries as it has them.  The other, when it has entries to
send, sends a routes message with no entry and the suffix `+`, and waits
up to 3000 ticks, after which it fails the link.  The node with the turn
then sends everything it has to send and ends its last routes message
with `-`, which gives the turn away.  That last message has no entry
when there was nothing left to send.  A node that is given the turn when
it did not ask sends what it has, which may be nothing, and gives it
straight back.

A node fails the link when the other breaks these rules: entries arrive
while the node itself has the turn, a `+` arrives when the node does not
have the turn to give, or a `-` arrives while the node has it.  The
suffixes `:` and `;` are not part of the turns.  They tell the neighbor
that it may send new routes again, and that it should stop sending
them.  FluxNet obeys them and never sends them, and so do we.  A `+`
that comes with entries is judged as the entries and then as the `+`.

A node keeps at most six frames waiting on the link, and gathers
entries for 10 ticks before it sends a message that is not yet full.

**Ceiling.**  A ceiling message gives the largest cost the sender will
accept.  The neighbor sends it no route that costs more.  When the
message ends in `!` the neighbor sends every route again that it had
already announced.

**Failing.**  A node that fails a link forgets what it learned over it,
disconnects without waiting for what is queued, and places the link
again after 1800 ticks.  A link that takes more than 600 ticks to come
up is failed in the same way.  A link that the AX.25 layer reports as
down is forgotten and placed again after the same wait, and there is
nothing to disconnect; the report that follows a failure changes
nothing, so the 1800 ticks are counted from the failure.  A neighbor may
be one whose link we only answer and never place.  Its link is failed in
the same way, and is answered again at once.  FluxNet refuses a call
from a neighbor whose link it places itself while those 1800 ticks run;
we answer it, because a link that the neighbor has brought up is a link.

When the neighbor resets the AX.25 link, the node forgets what it
learned over it and begins again as the node that answered: it sends its
hello.

**What is sent when.**  Of what arrives before the neighbor's hello,
only a probe has an effect: it is answered, even by the node that
placed the link and has not sent its own hello yet.  A node whose own
ceiling is
under 3000 sends a ceiling message after its hello, and sends another
whenever its ceiling changes.  When several things are due at once they
go in this order: the hello, a ceiling, the answer to a probe, a probe,
routes.

The model `docs/packetd/formal/flexnet_link.tla` checks the hello and
the turns: two nodes that follow these rules never see a fault, never
both have the turn, and each sends everything it has.

## Choosing and announcing routes

A node keeps, for each destination, what each neighbor last announced
for it.  A destination is the lowest address of a range of SSIDs of one
callsign.  The costs are kept as they arrived, because the sender has
already added the cost of the link.  The node uses the neighbor with the
lowest cost, and among equals the one that was configured first.  An
address is looked up by its own entry first, and then by the cheapest
range that covers it.

A neighbor is itself a destination: its address and the range from its
hello, at the cost the node measured for the link.  A node therefore
never announces its own range, and it ignores an entry for its own
lowest address.  An entry a neighbor sends for its own address is kept
like any other, beside the cost the node measured, and the measured cost
is the lower of the two in practice.

FluxNet also sends a neighbor nothing new while its own best route to
that neighbor goes through another node.  We leave that out: the tests
above already keep new routes from a link without a measured cost, and
a further rule would be a second check of the same condition.

What a node announces to a neighbor for a destination is the cost of
its own route, plus the cost of the link to that neighbor, plus 1.  It
announces nothing when its own route goes through that neighbor, when
the destination is in its own range, or when the sum is over that
neighbor's ceiling.  The figure it sends is the sum plus an eighth of
it.

The neighbor holds the figure, not the sum, against its own ceiling.  A
route whose sum is within an eighth of the neighbor's ceiling is
therefore announced and then taken as a withdrawal, and a destination
that costs nearly as much as the ceiling is not reachable through that
neighbor.  FluxNet does the same, and we have not changed it, because
what the original accepts is not known.

What it sends depends on what it sent before.

- A destination it announced and can no longer announce is withdrawn
  with a cost of 0.
- A sum that has risen above the figure last sent is sent at once, and
  so is a change of the range, and so is everything after a ceiling
  message with `!`.
- A destination not announced before is sent only when the link to that
  neighbor has a measured cost, the neighbor has not asked for a pause,
  no probe is unanswered, nothing is waiting on the link, the
  destination is not held down, and the sum plus a quarter of it is less
  than what the neighbor itself announces for the destination, if it
  announces one.
- A lower cost is sent only when the sum plus a quarter of it is less
  than what the neighbor announces, or than the figure last sent if the
  neighbor announces nothing, and the destination is not held down and
  no probe is unanswered.

A destination is held down when the node's own route to it gets worse.
When the cost rises to 600 or less, the hold lasts 600 ticks plus twice
the new cost.  When it rises higher, or the route is lost, the hold
lasts 1800 ticks.  During the hold the node announces only bad news for
that destination.  This is what the papers call the adaptive hold-down
timer.

An announced cost above the node's own ceiling, or above 10000, is taken
as a withdrawal.  The ceiling is never over 3000, so the second limit
needs no code of its own.  The node's own ceiling starts at 3000.  A node holds
at most 2000 destinations.  At the end of a pass over its table, and not
more often than every 1200 ticks, it changes its ceiling.  When it holds
more than 1990, the new ceiling is an eighth under the old one or under
the cost of its dearest route, whichever is less, though not under 16.
When it holds fewer than 1950, the ceiling rises by a sixteenth plus 1,
though not over 3000.
It tells every neighbor the new ceiling.  When a destination could not
be stored for lack of room, it does this after 300 ticks and marks the
ceiling message with `!`.

When a link fails, every route through that neighbor is removed, and
everything announced to it is forgotten.

The model `docs/packetd/formal/flexnet_routes.tla` checks these rules
for one destination: when the nodes come to rest, every route leads to
the destination and every node that is joined to it has a route, however
long a hold lasts, and they do come to rest.  A route to a destination
that is gone is counted up to the ceiling and then dropped.  It also checks
that at every moment, at rest or not, a node's route goes through a
neighbor whose link is up, so that no call is sent to a neighbor that is
gone.  The model leaves out the eighth that is added to the figure sent,
the ranges, the pause, and the changing of ceilings.  In it every link costs
1 for good, and a node may send whenever it has something to say, where a
node here measures its links again and again and waits for its turn.

## Finding neighbors and stations

FluxNet has a port setting under which a node finds its neighbors
without being told.  The node sends a UI frame from its lowest address
to `FLXNET` with PID 0xCE and no information, first after about 2.1
seconds and then every 10.1 seconds.  A node that hears one from a node
it does not know announces itself once at once, and the one whose
address sorts lower places the link after at least 250 ms.

A station that is in no table can be searched for.  The search is a UI
frame with PID 0xF0 whose destination is the station and whose
information is the 14 octets `FlexNet-Search`.  It is sent with the poll
bit and with the searching user in the path, and a DM that comes back
along that path is the answer.

## Connections through a node

A node takes a frame whose next digipeater that has not repeated it is
one of the node's own addresses.  The station it has to reach next is
the digipeater after that, or the destination when there is none.  The
node looks that station up, in this order: a route the sysop set, the
table of destinations, its neighbors, and the port the station was heard
on.  When the table gives a neighbor that is not the station itself, the
node puts the neighbor's address into the path after its own.

The node marks its own hop as repeated.  It also drops from the path the
nodes before it that the network can find again without them, so the
path does not grow at every hop.  It looks at the last of them first, and
drops it if it knows the station that sent the frame to that hop, which is
the hop before it, or the source when there is none.  Then it looks at the
hop that is now the last in the same way, and it stops at the first hop
whose sender it does not know.  Every hop before that one stays, even if
its own sender is known, because the frame's way back leads through it.  A
station is known when it is a configured neighbor or when the table has a
route to it.  One that was only heard on a port is not known.

The neighbor that a station belongs to is the one with its exact address,
or else the one whose range of SSIDs holds the address.  A hop inside a
neighbor's range is therefore that neighbor.

Suppose a frame from `S` was repeated by `A` and then by `B` before it
reached the node.  What the node keeps of the two hops depends on which
stations it knows:

| Known stations | Hops kept |
|---|---|
| none | `A`, `B` |
| `A` | `A` |
| `S` | `A`, `B` |
| `S`, `A` | none |

A frame whose path would hold more than eight digipeaters is dropped, and
so is one with more than 300 octets of information.

A SABM(E) is also dropped when it would go straight back to the neighbor
that sent it.  That is so when it would leave on the port it came in on,
the station it came from (the last hop that repeated it, or its source)
belongs to a configured neighbor on that port reached without digipeaters,
and the next station in the rewritten path belongs to that same neighbor.
A call that `DB0FHN` sent on with `DB0FHN-5` as its last hop is dropped if
it would go back to `DB0FHN`.  A UI frame is sent back all the same.

A SABM is not passed on as a frame.  The node places a link of its own
toward the next station, with the caller's address as its source and the
rewritten path, and sends that SABM once.  It answers the caller with a
UA when the UA of the far side arrives, with a DM when the far side
refuses, and not at all when 4 seconds pass in silence.  After that the
two links are joined.  Each acknowledges and retries on its own, what
arrives on one is sent on the other under the same PID, and when one
ends the node disconnects the other.  When one fails, the other is told
`Link failure with` and the address before it is disconnected.

FluxNet also gives each port of a node an SSID in the node's range.  The
node writes the SSID of the port a frame arrived on into its own hop, so
that the way back names the port, and it takes frames from stations that
are not its neighbors only on ports that have one.

## What is uncertain

FluxNet reports the following as tried against a FlexNet node of 2002
over AXUDP: the two negotiated a link without compression, the original
accepted an announcement of a range of SSIDs, it accepted a new cost
when FluxNet changed to another neighbor after a withdrawal, joined
connections crossed both nodes, the frames a node sends on for thirteen
frames through it matched octet for octet, and the search and its answer
matched.

It reports as open: compression, any neighbor other than that one node,
and every timing in the field.  The figures in this document for
hold-down, retry and gathering are therefore FluxNet's and may not be
the original's.  They also differ from XNet's notes above, which give a
surcharge of a quarter where FluxNet adds an eighth, a ceiling of 5000
where FluxNet starts at 3000, and room for 600 destinations where
FluxNet has 2000.  The meaning of the extended bit and of the messages
`6` and `7` is unknown.

We have no FlexNet node to test against, and FluxNet cannot be run on
the build machine today because Elixir is not installed there.

# Design for packetd

## Where it belongs

FlexNet is a network layer above AX.25 links, as NET/ROM and ROSE are.
In packetd each of those is a thread that owns its tables, is a user of
links in the place of a network layer, and is given the frames of its
PID by the switch (see "The users of a link" and "PID Multiplexing" in
the [architecture](ax25-netrom-architecture.md)).  FlexNet is a third
such thread, `flexnet`.

The other possibility was a program outside packetd that uses the packet
interface: it would bind the node's address, hold the links to the
neighbors under PID 0xCE, and take through-connections as a digipeater's
endpoint.  That works for the exchange of routes, but the routes would
then be in a program that packetd cannot ask, so a call placed through
packetd could not follow them, and every through-connection would cross
the interface twice.  The routes belong where calls are placed, which is
packetd.  The owner chose packetd on 29 December 2026.

## The pieces

The protocol itself is written without I/O in `packetd/protocol`, in a
module `flexnet` with three parts, as the other protocols there are.
`wire` holds the messages as types and their encoding, and divides the
entries a node has to send into messages.  `peer` is one neighbor's
link: the hello, the timing, the turns and the failures, as a state
machine that is given messages and ticks and says what to send.
`routes` is the table: what each neighbor announced, which is used, what
is owed to each neighbor, the hold-down and the ceiling.  Time is given
to them, so tests run them without a clock.

`peer` does not hold the table and `routes` does not hold a link.  A
`peer` is told that its link came up, and whether we placed it, that it
was reset, and that it went down.  It is given each message that
arrives, each tick, how many frames wait on the link, and what `routes`
owes its neighbor: a ceiling message, if one is owed, and entries.  It
answers with the messages to send and with what `routes` has to know: the
neighbor's range from its hello, the cost of the link, the entries the
neighbor announced, its ceiling, its pause, which entries and which
ceiling were sent, and that the neighbor is to be forgotten.  Only
`routes` keeps what a neighbor has been told.  Both are given the time
as ticks since the caller's clock began.  `routes` is asked what it owes
a neighbor, and whether new routes and lower costs may be among it,
which `peer` knows from its probe and its queue.

The states of `peer` are those of `flexnet_link.tla`, and its tests
drive two of them joined by queues through that model's actions and
check its invariants after each.  The tests of `routes` join several
tables, take links down and bring them back, and check what
`flexnet_routes.tla` checks when the tables are at rest.

The thread in packetd owns one `routes` and a `peer` for each neighbor.
It places and answers the links with the calls the NET/ROM router uses
for its neighbors, reads and writes them under PID 0xCE, and feeds the
state machines.  A message that cannot be read is ignored.  It exposes a
handle with typed requests, as every
thread does: to resolve an address to a neighbor and port, with whether
the neighbor is a digipeater on the way or the address is its own, and to
read the table.

Whether our hello goes at once depends on who placed the link, so the link
thread says that when it reports a link up.  When both nodes call at once
their two calls make one link, and each node counts as the one that was
called: both send their hello without waiting, and neither can wait for the
other.  A link that was up before the thread first used it is treated as one the
neighbor placed, for the same reason.

On every tick the thread asks each `peer` what may be sent to its neighbor
now, asks `routes` what is owed to that neighbor within those limits, and
gives the entries, with a ceiling message if one is owed, back to the
`peer`.  The `peer` sends them when the turn and the gathering allow, and
what it says it has sent goes back to `routes`.

A connection through the node is the work of the switch and the thread
together, as a user's call to a ROSE address is.  The switch decides whose
a frame is and holds the caller's SABM unanswered, and the thread, which
has the table, chooses the way onward, places the link and joins the two.
"Connections taken here" below describes it.  A UI frame through the node
is rewritten in the same way and sent on.

## Addresses

A FlexNet node is one callsign and a range of its SSIDs, and its
neighbors send it everything addressed to that range.  A urf station is
already that: its services are SSIDs of one callsign.  So the node's
FlexNet identity is the station's callsign with a lowest and a highest
SSID, the links to neighbors are held from the lowest address, and the
range should cover the addresses the station answers on.

A call that arrives through the network for one of the station's
addresses needs nothing new.  The last node sends it to us as an
ordinary frame for that address with every digipeater marked as
repeated, and packetd answers along the reverse path as it does today.

A link that carries FlexNet carries no other PID, so the lowest address
may not be the one that the NET/ROM node or the ROSE node has for its
links.  A neighbor may not be an address in the node's own range.  Both
are refused in the configuration, and again by packetd in the identity
that it is given.

The lowest address is one more address of the station that is in use
and that no service may bind.  The station's configuration is refused if
it puts a service there.  packetd refuses to bind an AX.25 endpoint to it
with `IN_USE`, and closes one that was bound there before the identity
named the address.  An endpoint that leaves its SSID open stays bound,
but it does not answer at the lowest address, and it may not call or send
from it.  A text call to it from a neighbor is refused as one to a
NET/ROM neighbor's link is.

## Proposed: the node's address is given, and a link carries every network

*Not built.  This section is a proposal to edit.  When it is built it
replaces "Addresses" above and the sentences of "The link between two
nodes", "Calls placed from here" and "Configuration" that it names, and
this heading goes.*

### What is wrong now

The design above took one rule from FluxNet, that a link between two
FlexNet nodes carries nothing but FlexNet, and wrote it as a property of
FlexNet's links.  Everything that makes FlexNet awkward beside NET/ROM
and ROSE follows from that one sentence.

Because the link could carry nothing else, the node needed an address
that NET/ROM and ROSE did not hold their links from, and the
configuration refuses a FlexNet node at their address.  Because the
address had to be a spare one, it was not given but derived, as the
station's callsign with the lowest SSID of a range, and the range was
drawn to cover the services.  A station whose services have the low
SSIDs, as KZ2X's do, then has no range that fits.  The address also had
to be one that nothing may bind, which is a rule that NET/ROM's and
ROSE's address does not have.  The link code got a rule for one network
only, by which a frame under another PID is reported to FlexNet as a
fault.  And a call placed for a user had no address of ours to carry,
since the one address that the neighbors are sure to route to us was the
one nothing else might use (urf-fxq.22).

The rule is FluxNet's and not the protocol's.  Every I frame carries its
PID, and FlexNet's messages are the frames under 0xCE.  The link in
packetd already works that way for everything else.  A link has one user
for each kind of traffic on it: a text session, NET/ROM, ROSE, FlexNet,
and a client for a PID that it listed.  Each frame goes to the user that
takes its PID on that port, and a frame under a PID that nobody takes is
dropped and counted (`taker` and `pass_to_circuit` in
`packetd/src/link_thread.rs`).  NET/ROM and ROSE may hold their links
from one address and share a neighbor's link by this alone, with no rule
that names either.  FlexNet was made the exception to a mechanism that
was already general.

### The proposal

The `flexnet` block gives the node's address, as the `netrom` block
gives NET/ROM's and the `rose` block gives ROSE's.  The three may be one
address or different ones.

```kdl
netrom { id "KZ2X-10" }
rose { ax25 "KZ2X-10"; address "3100617401" }
flexnet {
    id "KZ2X-10"
    neighbor "DB0XYZ-1" port="inet"
}
```

The node's range begins at that address.  The protocol makes it so: a
node places the link from its lowest address, and its hello says only
the highest SSID.  `highest_ssid` gives the other end of the range and
may be left out, in which case the range is the one address.  The range
says which addresses the FlexNet network routes to us by itself.  It is
not the list of what the station answers on.  A service at an SSID
outside the range is reached as it is at any FlexNet node, by naming the
node as the last digipeater, or by connecting to the node and calling on
from its prompt.

A link between the node's address and a neighbor's carries each network
that this station does with that neighbor.  A frame under 0xCE goes to
FlexNet, one under 0xCF to NET/ROM and one under 0x01 to ROSE.  A frame
under a PID that nothing here takes is dropped and counted, on this link
as on every other, and the link stays up.  That is the whole of the
error for a protocol we do not do; there is no error for one we do.

What we send is unchanged.  FlexNet's messages go only to the stations
that the `flexnet` block names as neighbors, and NET/ROM and ROSE send
on a link only to a station that is their neighbor.  A FlexNet neighbor
that keeps FluxNet's rule therefore hears no other PID from us, unless
the operator has also made it a NET/ROM or a ROSE neighbor.

A call for a user that follows the FlexNet table carries the node's
address before the neighbor's, as a digipeater already passed.  That
address is in the range by construction, so the network always knows the
way back.  The address belongs to the route and not to the endpoint:
`Route::of` adds it when it takes a route from the table for a call
whose source is not in the node's range.  The client binds nothing at
the node's address and needs no digipeater endpoint, and the answers
reach the call as those of any call with digipeaters do, because the
switch gives a frame between the two ends of a link it has to that link
before it considers repeating it (`between_ends` in
`packetd/src/switch.rs`).  This settles urf-fxq.22 without a choice for
the operator.

The node's address is then one more address that a network holds its
links from, and the rule for it is the one that NET/ROM's and ROSE's
already has ([reserved-addresses.md](reserved-addresses.md)).  A
FlexNet user expects the node's prompt at the node's address, and
that rule decides whether the node program may answer there.

### What it removes

- The refusal of a FlexNet node at NET/ROM's or ROSE's address:
  `identity::nodes_apart` and `flexnet_beside` in
  `urf/src/packet/identity.rs`, their two callers, and the error that
  names two blocks at one address.
- The fault for another PID: `Owner::allows_other_pids`,
  `tell_of_another_pid` in the link, `FromLink::AnotherPid` with the
  arms of the router and of ROSE that ignore it, and
  `Peer::heard_another_pid` in the protocol crate.
- The addresses that nothing may bind: `kept_addresses` in
  `packetd/src/identity.rs`, the `IN_USE` refusal that it feeds, and the
  refusal of a service at the lowest address in the station's
  configuration.
- `ssid_range`, and the `callsign` key that a packetd without stationd
  needs for FlexNet alone.  The address carries the callsign.
- In this document: the sentence "An I frame under another PID on this
  link is a fault", the last two paragraphs of "Addresses", and in
  "Calls placed from here" the sentences that say the address in the
  path is the endpoint's, that it is never the node's lowest, and that
  the operator chooses a range to cover it.

### What the code needs

The configuration takes `id` and `highest_ssid` in the `flexnet` block
and makes the range from them, so a range whose highest SSID is below
the address's cannot be written down twice in two keys that disagree; it
is refused where it is read.  The identity that packetd is given does
not change shape, since it already carries the range.

`Route::of` puts the node's address in the path of a call that it routes
by the table when the source is outside the range.  It has the table's
answer and the node already; it needs nothing from the endpoint.

FlexNet joins a neighbor's link when the link comes up, as it does now,
and is one user of it among the others.  NET/ROM and ROSE join at their
first frame, as they do now.

One thing does not come free.  When FlexNet's exchange with a neighbor
fails, FlexNet disconnects the link and places it again, because the
exchange begins with the link.  On a link that NET/ROM or ROSE also use,
that ends the link for them too, and they recover as they do from any
loss of a link.  A reset of the link by either network has the same
reach.  An operator who wants FlexNet's failures kept apart gives the
`flexnet` block an address of its own, which stays possible.

No model has the fault for another PID, so `flexnet_link.tla` does not
change.  `digipeat.tla` is still to be given FlexNet's claim on a frame
through the node (urf-fxq.14), and that work is not changed by this.

The tests that prove it: a station with `netrom`, `rose` and `flexnet` at
one address is read; a link that FlexNet uses gives a NET/ROM frame to
the router and FlexNet is told nothing; two nodes exchange hellos and
NET/ROM information frames over one link; a call for a user by the table
goes out through the node's address and its answer reaches the call.
FluxNet itself cannot be the peer for the shared link, since it keeps
its rule, so the test against it in the Linux guest (urf-fxq.7) covers
FlexNet alone.

## Calls placed from here

A call through the packet interface names its destination and may give
a route.  A route given with the call is always followed as given.  When
the call gives none and the FlexNet table has the destination, packetd
sends the call to the neighbor the table names, on that neighbor's port,
with the neighbor as a digipeater.  When the destination is the neighbor
itself, or in its range, the call goes to it directly.

The table comes after what the station has configured and before the last
resort.  A call that gives no route goes, by the first of these that has
the destination, to a name bound at this station, to a configured neighbor,
to the neighbor the FlexNet table names, and otherwise out on the port
whose address is the call's source.  This is RG1 in the
[architecture](ax25-netrom-architecture.md), and one function of packetd
has the whole order (`Route::of` in `packetd/src/api/route.rs`).  It is
given the table's answer, which the packet interface asks the `flexnet`
thread for when a call is placed.  When packetd has no FlexNet node there is
nobody to ask, and the order is the one without the table.

A port is part of a route, so a call that names one has given its route,
even if the port is the neighbor's.  A call goes out only on a port that
its endpoint is bound on, so the table does not route a call whose endpoint
is not bound on the neighbor's.  When the neighbor is itself
configured with digipeaters, as "Configuration" describes, the call goes
through those first.

A hold does not stop a call.  The table gives the route it has selected
whether or not the destination is held down, because a hold only limits
what the node announces to its neighbors.  A destination whose cost is over
the ceiling is not in the table at all.  A call that the table does not
route is placed as it would be with no FlexNet.

UI frames do not follow the table.  A client names the port of each one it
sends, and that is a route it gives.

The path of a frame names the node where it entered the network, unless
its source is that node.  A call from one of the station's own addresses
therefore carries no hop for our node: the source is in the range our
neighbors route to us, so the way back is known.  A call placed for a
user has the user's address as its source, which is not in that range, so
it carries an address of ours before the neighbor's as a digipeater already
passed.  That is the frame the user would have sent through us over the
air, and it is what FluxNet's node sends and reports as matching the
original.

The packet interface places a call for a user from a digipeater endpoint
(see "A Digipeater's Calls" in [packet-api.md](packet-api.md)), and our
address in the path is the one that the endpoint is bound to.  It is never
the node's lowest address, which no endpoint may bind.  The neighbors know
the way back to it only if it is in the node's range, so the operator
chooses a range that covers it.  The node program's calls do not go from
such an endpoint yet (urf-fxq.22).

A call follows the table whatever its source is.  packetd does not check
that the source, or our address in the path of a call for a user, is in the
node's range.  When it is not, the call goes out all the same, but the
network does not bring the answer back.

## Connections taken here

The switch decides in one place what is to be done with a frame whose next
digipeater is an address of this station (`Handle::claimed` in
`packetd/src/switch.rs`), and tries the possibilities in a fixed order.  A
frame of a link that this station already holds through that hop goes to the
link.  A SABM(E) goes to a client's digipeater endpoint that is bound to the
hop.  A frame whose hop is followed by a ROSE address goes to ROSE.  Any
other frame whose hop is in the FlexNet node's range is FlexNet's, and what
is left is digipeated.  ROSE is asked before FlexNet because its test also
needs the field of digits after the hop, so the two can use the same
address.  A frame that has only our own hops left and is addressed to an
address of this station has arrived, and FlexNet does not take it.

A frame is FlexNet's on any port that runs FlexNet, whoever sent it.  Ports
have no SSIDs here, so a station that is not a neighbor can enter the
network on every port.  Whether the port digipeats does not matter.

Several hops of ours in a row are taken together and are all marked as
repeated.  The next station is then looked up as "Connections through a
node" says.  A route the sysop set is a configured neighbor of a port, and
the table comes after it.  Those two steps are the same for a call placed
from here, and one function has them for both (`Way::known` in
`packetd/src/api/route.rs`).  A FlexNet neighbor is itself in the table
while its link is up.  When the table has no route to it, a frame through
the node goes to it directly on its port.  The last step is different.  A
call placed here goes out on the port whose address is its source, but the
source of a call through the node is another station's, so the call goes to
the port on which the next station was last heard.  A caller whose next
station is in none of these gets no answer.  A hold does not stop a call
through the node either.

Whether an earlier hop is dropped is decided by the same lookup without its
last step.  The node knows a station if it is a configured neighbor of a
port, if the table has a route to it, or if it is a FlexNet neighbor whose
link is down.  Those are the stations to which the node can send an answer
without the hops it drops.  Digipeaters that the configuration gives for a
neighbor go into the path before the neighbor, and they count toward the
eight.

A call that would go back to the neighbor it came from gets no answer, as
one with no way onward gets none.  A neighbor counts as reached without
digipeaters unless the configuration gives it some.

The switch holds the caller's SABM(E) as it holds a call for a digipeater
endpoint, and gives it to the thread with the path.  The thread's own link
goes out with the same kind of SABM, but an SABM is all that a neighbor
configured for version 2.0 is sent.  The link makes one try and its T1 is
4 seconds, so its end is also the end of the wait and there is no second
timer.  A caller that gives up while it waits takes the onward link down
with it.  An XID that comes before the SABM is answered by the node itself,
because the parameters it settles are those of the caller's link and not of
the one onward.  Any other frame that is not of a link we hold is answered
with DM, as it would be for an address of ours.

The two links are joined by the splice that also joins a ROSE user's link to
its ROSE call (`packetd/src/splice.rs`).  It passes on what each side says
while the other takes it, keeps one side unanswered until the other is up,
and ends each side after the other once everything said has gone.  ROSE and
FlexNet each give it the two things in which they differ: what a side's
words become on the other side, and what is said last when a side ends.
FlexNet passes data unchanged with its PID.  When a link that was up fails,
because its tries ran out, its port failed or a frame was rejected, the
other side is sent the line `Link failure with DB0FHN` under PID 0xF0, with
the address of the station at the far end of the failed link.  A link that
starts over with a new SABM is not told to the other side.

A UI frame through the node goes to the thread in the same way and takes the
same way onward, with the same path, but nothing is kept of it and nobody is
answered.  Its poll bit, its PID and its information are unchanged.  One
with more than 300 octets of information is dropped.  The limit is one on
frames that the node sends on, so it does not apply to a connection, whose
two links each divide data into frames of their own.  A UI frame whose next
station is in no table and was never heard is dropped too.  That includes a
beacon sent through the node to an address such as `BEACON`, which a plain
digipeater would repeat.

## Configuration

packetd does FlexNet if its own file has a `flexnet` block, as it does
NET/ROM and ROSE if it has a `netrom` and a `rose` block.  The block has
no keys, so it is written `flexnet {}`.  The figures of the protocol (the
ceiling, the room for destinations, the timers) have the values above
and get keys there only when a network shows that one has to change.
Without the block, packetd refuses an identity that names a FlexNet
node, and PID 0xCE is one that a client may list.

What the node itself needs is the range of SSIDs and the neighbors, each
with its address, its port, and whether we place the link or only answer
it.

The range and the neighbors are station configuration and reach
packetd as those of NET/ROM and ROSE do.  The keys there are a
`flexnet` block with `ssid_range`, and in it a `neighbor` line for each
neighbor with `port` and `passive`.  `ssid_range` has no default, and its
lowest SSID comes first.  The callsign is the station's, which the
configuration of a packetd that runs without stationd has to give as
`callsign`.

The neighbors are a part of the node's identity, so packetd is given the range
and all the neighbors in one request, and FlexNet starts again when any of
them changes.  A neighbor is known by its address alone, because entries are
announced under an address and the table has one column for each neighbor.
It can therefore be given only once, on one port.

How a neighbor is reached, by digipeaters or in another mode, is set by
adding it as a neighbor of its port, as for a ROSE neighbor.  What is set
there holds for every address in the neighbor's range, because a frame to
any of them goes to that neighbor.  The thread tells the port its FlexNet
neighbors and their ranges.  A neighbor's range is only its own address
until its hello gives the range, and again when its link has failed.  Whether an address belongs to a configured neighbor
is then one question with one answer (`port::Neighbors` in
`packetd/src/port.rs`), which the mode of a frame, the options of a link and
the path to a neighbor all use.  The thread asks it too, for a call that
would go back and for a station the table has no route to.  An address that is configured as a neighbor
itself has its own settings.

While the FlexNet node names a neighbor, `NeighborRemove` is refused for it
with `NEIGHBOR_IN_USE`, as it is for one that a ROSE route names.

## What a client sees

The table is read with `RouteStat`, which lists the FlexNet destinations
with the NET/ROM and ROSE routes, each with its range, its cost, the
neighbor and its port, and whether it is held down.  `packetctl routes`
prints them.  A user of the node sees them with `FNODES` and in `NODES`
([connect-commands.md](../../ubbnode/design/connect-commands.md)).

`Info` says whether packetd does FlexNet.

`packet-api.md` would change in "Routes", which today names only ROSE
and NET/ROM routes, and in "Information and Statistics", which describes
`Info`.  Those edits are the owner's.

## Order of work

Each stage leaves a node that behaves correctly toward its neighbors.

1. The messages, the neighbor's link and the table, in
   `packetd/protocol`, with their tests.  Nothing runs yet.
2. The thread, the links to configured neighbors, and `RouteStat`.  The
   node learns the network and is reachable from it.  It announces no
   destination to anyone, so no neighbor routes through it until the
   fourth stage.
3. Calls placed from here follow the table.
4. Connections and UI frames through the node, and with them the
   announcing of learned destinations to other neighbors.  Stations on
   our own ports can then enter the network through us.
5. Finding neighbors by the `FLXNET` frames, and the search.

Compression is not offered at any stage.

## Checking it

Three models cover the link's hello and turns, the announcing of routes,
and the joining of two links.  The third,
`docs/packetd/formal/flexnet_through.tla`, checks that the caller gets a UA
only while the far link is up, a DM only when the far side ended the call,
and nothing after silence; that a link is disconnected only when everything
said on the other has gone into it, the line that names a failed link
included; and that when one link has ended the other does too.  It has a
configuration for each of five faults that these have to find.  The choice
of the way onward and the rewriting of the path are under no model and have
worked examples and a property test.  The wire format gets round-trip property tests, and the state
machines get worked examples written from the tables above.  Two packetd
nodes joined in a test show that we agree with ourselves, which proves
little about the original.  The test that matters is against FluxNet,
which runs in the Linux test guest and is joined to packetd over AXUDP,
and after that against a FlexNet or XNet node on the air or over AXUDP.

## Decisions

The owner decided these on 29 December 2026.

FlexNet goes into packetd as a third network layer.  The range of SSIDs
is a key that the configuration must give, and KZ2X's range is chosen
when the node is built.  A call for a user carries our node in its path
and a call from one of the station's own addresses does not, as "Calls
placed from here" says.  Ports get no SSIDs at first: a spliced
connection knows the port of each of its links, and a UI frame back to a
user goes to the port the user was heard on.  Elixir and Erlang are
installed in the Linux test guest, and FluxNet runs there for the tests.
packetd does FlexNet if its own file has a `flexnet` block.  A neighbor
that calls during the 1800 ticks after its link failed is answered, as
"Failing" says, though FluxNet refuses that call.

The owner approved the design as a whole the same day, and asked that
its behavior be bounded by models, as that of NET/ROM and ROSE is.
