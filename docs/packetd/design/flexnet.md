# FlexNet

FlexNet is the packet switch software of the RMNC node computers.  It
was written in Darmstadt by Jost, DK7WJ, and Sonnabend, DG3FBL.  The
1995 paper listed below says that it was conceived in 1987, and the 1990
paper that it first ran on an RMNC at the beginning of 1989, as version
2.0.  It is the standard in the packet networks of Central Europe:
Germany, Austria, Switzerland, and their neighbors.

This document has three parts.  The first says how a FlexNet network
routes, from the published papers.  The second says what two FlexNet nodes
send each other, which the papers leave out.  The third is a design for
packetd to take part in such a network as a node, beside NET/ROM, ROSE and
ARNGLL.  **All of the design is built but the sending of a search for a
station, which is the last of the work in "Order of work".**  A node that is
configured finds neighbors on the ports set to do so, learns the network
and announces what it has learned, other nodes learn the way to it and
through it, and calls placed by it and through it follow the table.

## Sources

The papers are in `docs/packetd/specs`: the 1990 ARRL CNC paper
"FlexNet, the European Solution" (`flexnet-cnc1990-dk7wj-dg3fbl.pdf`),
the 1995 DCC paper (`flexnet-dcc1995-dk7wj.pdf`), XNet's "Secret
Internals" (`xnet-internals-dl1gji.pdf`, in German) and the XNet manual.
They describe the algorithm and the node, but not the frames.

The frames come from FluxNet (github.com/dg1yfe/FluxNet), a
reimplementation of FlexNet in Elixir under the BSD 3-Clause license.
We read it at its release candidate 26-12-01-rc.3, and read what changed
up to 26-12-01-rc.5, which is where "Neighbors that run (X)Net" comes
from.  FluxNet has no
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
(`call PORT ADDRESS via ...`, or `Dial.via` in `packet.v1.ax25`), the network builds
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
carriage return.  FluxNet keeps the link for FlexNet alone and fails it
when an I frame comes under another PID.  packetd does not ("Addresses",
below).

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
before the hello.  When no hello has come 600 ticks after the link came
up, the node leaves the link ("Failing" below).

The flags octet is 0x20, plus 2 if the node is "extended", plus 1 if it
offers compression.  FluxNet sets the extended bit when the last digit
of the node's callsign is not among its first three characters, or when
the callsign has no digit, and never offers compression.  A node that
has the extended bit does not begin with a neighbor that lacks it, and
leaves the link.  We do not know what the bit means to the original.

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

A link on which the exchange has not begun is left instead of failed.
That is the case when the neighbor sends no hello, or one that we refuse.
The neighbor has learned no route from us, so there is nothing that it has
to forget.  To leave a link is to stop using it, as any of its users may:
what was sent on it is still delivered, and it is disconnected only if
nobody else uses it.  A node takes up a link it has left when the neighbor
sends something on it, when it starts over, or after 1800 ticks if the
neighbor is one whose link we place.  If the link has stayed up meanwhile,
the node waits for the neighbor's hello for another 600 ticks.  It sends
its own then only if it had not sent it on that link before.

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

## Neighbors that run (X)Net

(X)Net speaks the routing link of FlexNet with differences, and a node
that holds its neighbor to the rules above never keeps a link with one.
Its greeting has other octets where a FlexNet hello has two spaces, so the
node ignores it, sees no hello for 600 ticks, and leaves the link.  If that
were mended, the link would fail soon after, because (X)Net sends routes,
`+` and `-` without regard to who has the turn, and the node fails a link
for each of those.

What follows is FluxNet's account, in its decision FD-31.  FluxNet
worked from a description of (X)Net's behavior and has tested it only
against a program that plays the part, never against a real (X)Net.  We
have none to test against either.

**What (X)Net does.**  It sends its greeting at once whichever end placed
the link: `0`, an SSID character, `%`, `!` and a carriage return, which
is one octet shorter than a FlexNet hello and has no flags.  It repeats
the greeting about every 1890 ticks until it has ours, and until then it
sends no probe and no route.  It probes first within 210 ticks and then
about every 1890.  It looks for routes to send about every 210 ticks.  It
reports a link time of 600 ticks or more before it has measured one.  Its
ceiling message may end without the space or the `!`.  It may send a link
time or a probe under PID 0xF0, and sends frames under PID 0xCF that have
nothing to do with the routing link.

**The option.**  packetd can be relaxed about the rules of "The link
between two nodes" for one neighbor and not for another.  The option is
meant for a neighbor that runs (X)Net, and the operator sets it with
`relaxed=#true` on the neighbor's line in the `flexnet` block:

```kdl
flexnet {
    id "N7LEM-3"
    neighbor "VK2DOT" port="vhf" relaxed=#true
}
```

It is `#false` if it is not given.  The rules below hold only for a
neighbor that has the option.  Every other neighbor, and every one that
packetd finds by itself, is held to the rules above, so a neighbor that
breaks them by mistake is still noticed.

**What packetd does for such a neighbor.**  It sends what it sends to any
neighbor, and accepts more.

- *Hello.*  A hello is `0`, an SSID character, any octets and the
  carriage return.  Its flags are its fifth octet, unless that is the
  carriage return, and a hello without flags is accepted, including by a
  node that has the extended bit itself.  A hello that has flags is judged
  by them, as any other neighbor's is.  A second hello starts the exchange
  over, as it does with any neighbor.  packetd sends its own again in
  answer only if 600 ticks have passed since it last sent one to this
  neighbor, on this link or an earlier one, which keeps two nodes from
  greeting each other without end.
- *Turns.*  No message out of turn fails the link.  Entries are learned
  whoever has the turn.  A `+` that arrives when packetd does not have the
  turn is answered with `-` and no entries; one that arrives while it
  waits for the answer to its own `+`, or while it is ending its turn, needs
  no answer of its own.  A `-` that arrives while packetd has the turn
  changes nothing.  A `-` that nobody asked for is given straight back with
  what packetd has to send, as any neighbor's is, but not more than once in
  600 ticks, since two nodes that both gave it back at once would pass it
  between them for as long as the link was up.  One that comes sooner is
  ignored, and is not given back later.
- *Link time.*  A link time of 600 ticks or more from a neighbor whose
  hello had no flags is not used while packetd's own mean is under 300.
  packetd probes again after 300 ticks, five times at most, and then takes
  what it is told.  The time that each answer took is a sample for
  packetd's own mean all the same.  Such a link time that answers no probe
  is not used either, and brings no probe of its own.  Any link time above
  4095 counts as 4095.
- *Ceiling.*  A ceiling without its last character is read as one that
  ends in a space.  One above 10000 counts as 10000.
- *Entries.*  An entry that cannot be read is skipped up to the next
  space, and the rest of the message counts, its suffix included.  The
  space is looked for after the entry's eight octets of callsign and SSIDs,
  because the callsign is padded with spaces.  If there is none, the rest
  of the entries are skipped.  A cost above 10000 withdraws the
  destination.
- *PIDs.*  A link time or a probe under PID 0xF0 is read as if it came
  under 0xCE only where no user's session holds the text of the link,
  because packetd's links carry every network and PID 0xF0 is a user's
  text.  FlexNet also has to be using the link.  Any text that begins with
  `2` is a probe there, as it is under 0xCE, and a line of `1` and a number
  is a link time, so a session does not begin with such a line on this link.
  PID 0xCF on the link goes to NET/ROM, as it does on any other.

The probe and the wait for the turn still fail a link whose far end has
stopped answering.

**The model.**  `flexnet_link.tla` has a second kind of neighbor, one
that may ask for the turn, give it away and send entries whenever it
likes.  It checks that such a neighbor never fails the link of a node that
is relaxed about it, that each node still sends everything it has, and
that the messages between the two come to an end once neither has anything
to say.  It also checks that two nodes that are relaxed about each other
take turns as any two do.  Two configurations seed a fault.  In one the
node is not relaxed, and the link fails.  In the other it gives back every
`-` that it did not ask for, and the two never come to rest.  The model
takes the neighbor's answer to a `-` to arrive within the 600 ticks.  On a
link so slow that it does not, the two may go on passing the turn, once in
600 ticks at most.

**What is not in it.**  (X)Net's path queries, messages `6` and `7`, stay
ignored: FluxNet does not know what a node should answer when the query
is for the node itself.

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
without being told.  Its manual warns that a port so set can put frames
on the air and place links with no command from anyone.

The node announces itself on such a port with a UI frame from its lowest
address to `FLXNET`, with PID 0xCE, no digipeaters and no information.
How often depends on the speed of the channel.  FluxNet looks at its
ports 2.1 seconds after it starts and every 10.1 seconds after that, and
announces on a port when the last announcement there is older than
368,640 seconds divided by the channel's bit rate: 307 seconds at 1200
bit/s and 38 seconds at 9600 bit/s.  On a channel without a rate, such
as one over UDP, it announces every time it looks.

A node that hears an announcement on such a port looks at who sent it.
One from its own address, or from a neighbor it was configured with, is
ignored.  One from a neighbor that it found on the same port shows that
the neighbor is still there.  One from a station that it found on
another port is ignored, and so is one from a new station when the node
has 20 neighbors already, configured and found together.  Any other
sender is a new neighbor on that port, and the node announces itself
once at once so that the new neighbor hears of it too.

Of the two nodes, the one whose address sorts lower places the link and
the other waits to be called.  Addresses are compared by their
callsigns, as text filled with spaces to six characters, and then by
their SSIDs.  The node that places the link waits at least 250 ms after
its announcement, because a node that is called sooner has not yet taken
the caller as a neighbor and answers it as it answers a user.  If the
other node calls during that wait, the call is taken and none is placed.

Once a minute a node looks at each neighbor that it found.  A neighbor
whose link is up has three chances, and so has one that has announced
itself since the last look.  One whose link is not up loses a chance,
and when it has one left and the link is still not up it is dropped: its
link is ended and what it announced is forgotten.  A neighbor that is
found and never joined is therefore dropped after about three minutes of
silence, and a neighbor whose link is up is kept however long it has not
announced itself.

A station that is in no table can be searched for.  The search is a UI
frame with PID 0xF0 whose source is the node, whose destination is the
station searched for, and whose information is the 14 octets
`FlexNet-Search`.  It has the poll bit.  Its path begins with the user
who asked, marked as having repeated it, and goes on with the hops of a
path that the sysop gave the node for searching; a node that was given
none sends no search.  The frame travels as any UI frame through nodes
does.  The station that it reaches answers as AX.25 has a station answer
a polled frame on which it has no link, with a DM that has the final
bit, and the DM comes back along the path reversed.  The node that
searched knows the answer by its path, in which its own address and the
user are all that is left, and tells the user that the station was found
and through which hop.  FluxNet's manual calls the result a hint: the
answer does not say which search it answers, and a DM that nobody asked
for looks the same.

A node without SSIDs for its ports searches in an older way.  It sends
the frame, without a path, to each neighbor on a list, and a node that
hears a search for a station that it cannot reach sends it on to its own
list once, keeping for 30 seconds which searches it passed on.  Nothing
comes back from such a search.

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

We have no FlexNet node to test against.  FluxNet runs in the Linux test
guest, and "Checking it" says what the tests against it show.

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

The protocol itself is written without I/O.  `urf::flexnet::codec` holds
the messages as types and their encoding, and divides the entries a node
has to send into messages.  It is in `urf`, as NET/ROM's and ROSE's codecs
are, so that a program other than packetd can read what FlexNet nodes
send each other.  The rest is in `packetd/protocol`, in a module
`flexnet`, as the other protocols there are.  `peer` is one neighbor's
link: the hello, the timing, the turns and the failures, as a state
machine that is given messages and ticks and says what to send.
`routes` is the table: what each neighbor announced, which is used, what
is owed to each neighbor, the hold-down and the ceiling.  `discovery`
decides when the node announces itself, which stations are new neighbors
and which are forgotten ("Finding neighbors").  `polls` remembers the
polled UI frames that the node has sent on, whose answers it lets through
("The search").  Time is given to them, so tests run them without a clock.

`peer` does not hold the table and `routes` does not hold a link.  A
`peer` is told that its link came up, and whether we placed it, that the
link is a new one, that it was reset, and that it went down.  It is given
each message that arrives, each tick, how many frames wait on the link,
and what `routes` owes its neighbor: a ceiling message, if one is owed,
and entries.  It answers with the messages to send and with what `routes`
has to know: the neighbor's range from its hello, the cost of the link,
the entries the neighbor announced, its ceiling, its pause, which entries
and which ceiling were sent, and that the neighbor is to be forgotten.
Only `routes` keeps what a neighbor has been told.  Both are given the
time as ticks since the caller's clock began.  `routes` is asked what it
owes a neighbor, and whether new routes and lower costs may be among it,
which `peer` knows from its probe and its queue.

A neighbor's line in the configuration says whether it is held to the
rules of "The link between two nodes" or packetd is relaxed about them, and
`urf::flexnet::Rules` is that choice as a type.  The codec is given it and
reads a message under it, so what a relaxed neighbor may write differently
is known there and nowhere else.  A `peer` is given it when it is made, and
judges the hello, the turns and the link time by it.  Nothing in `routes`
or `discovery` depends on it.  The thread in packetd tells the switch which
neighbors are relaxed, because a link thread has to know that before it
gives FlexNet a frame of text.

The states of `peer` are those of `flexnet_link.tla`, and its tests
drive two of them joined by queues through that model's actions and
check its invariants after each.  They do so once with two that hold each
other to the rules and once with two that are relaxed.  Another test joins
a relaxed `peer` to a neighbor that takes no heed of turns.  The tests of
`routes` join several tables, take links down and bring them back, and check what
`flexnet_routes.tla` checks when the tables are at rest.  Those of
`discovery` drive two nodes on a channel through the actions of
`flexnet_neighbors.tla`, check its invariants after each, and then check
that the two join once nothing more fails.

The thread in packetd owns one `routes`, one `discovery`, one `polls` and a
`peer` for each neighbor.  It places and answers the links with the calls
the NET/ROM router uses for its neighbors, reads and writes them under PID
0xCE, and feeds the state machines.  A message that cannot be read is
ignored.  It exposes a handle with typed requests, as every thread does: to
resolve an address to a neighbor and port, with whether the neighbor is a
digipeater on the way or the address is its own, and to read the table.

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
neighbors send it everything addressed to that range.  The configuration
gives the node's address, as it gives the NET/ROM node's and that of the
ROSE node's links, and the three may be one address or different ones.

The range begins at the node's address, because the protocol has it so: a
node holds its links from its lowest address, and its hello says only the
highest SSID.  The configuration may give the highest SSID, and without it
the range is the one address.  The range says which addresses the FlexNet
network routes to us by itself.  It is not a list of what the station
answers on.  A service at an SSID outside the range is reached as it is at
any FlexNet node, by naming the node as the last digipeater.

A call that arrives through the network for one of the station's
addresses needs nothing of FlexNet's here.  The last node sends it to us
as an ordinary frame for that address with every digipeater marked as
repeated, and packetd answers along the reverse path.

A link between the node's address and a neighbor's carries each network
that this station does with that neighbor.  Every I frame names its PID,
and the link gives a frame to the user that takes its PID: one under 0xCE
to FlexNet, one under 0xCF to NET/ROM, one under 0x01 to ROSE, and text to
a text circuit ("The users of a link" in the
[architecture](ax25-netrom-architecture.md)).  The one exception is a link
time or a probe that a relaxed neighbor sends as text ("Neighbors that run
(X)Net").  A frame under a PID that
nobody here takes is dropped and counted, and the link stays up.  AX.25
endpoints may be bound at the node's address, as they may at the NET/ROM
node's.

FlexNet's messages go only to its neighbors, which the configuration names
or the node finds, and NET/ROM and ROSE send on a link only to a station that
is a neighbor of theirs.  A FlexNet neighbor that takes another PID for a
fault, as FluxNet does, hears none from them unless the operator has also
made it a NET/ROM or a ROSE neighbor.

A neighbor of NET/ROM or ROSE need not run FlexNet.  If one that is
configured as a FlexNet neighbor sends no hello, FlexNet leaves the link,
and the others that use it notice nothing.

Once the exchange has begun, the neighbor holds routes of ours and a turn,
and it drops them only when it sees the link start over or end.  So when
the exchange fails after that, FlexNet gives the link up.  If FlexNet is
the only user, the link is disconnected, and placed again after the wait
that "Failing" gives.  If others use it, the link starts over with a new
SABM and stays theirs.  What NET/ROM and ROSE had unacknowledged is sent
again and their circuits stay up, and a text circuit is told of a reset
and loses what it had on the air.  FlexNet joins the link again as soon as
it is up, and the hellos follow at once, without the wait.  An operator
who wants FlexNet's failures kept apart gives the node an address that the
others do not have.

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
its source is in that node's range.  A call from an address in our range
therefore carries no hop for our node, because our neighbors route its
source to us and the way back is known.  A call from any other address,
such as one placed for a user under the user's own callsign, carries the
node's address before the neighbor's, as a digipeater already passed.
That is the frame the user would have sent through us over the air, and it
is what FluxNet's node sends and reports as matching the original.

The node's address belongs to the route and not to the endpoint.
`Route::of` adds it when it takes the route from the table and the source
is not in the node's range, whether the call goes through the neighbor or
to an address in the neighbor's range.  The client binds nothing at the
node's address, and `Established` names only the digipeaters ahead of us.
The answer comes with the node's address as its next digipeater, and the
switch gives a frame between the two ends of a link that it holds to that
link before it considers anything else ("Connections taken here", below).

The packet interface places a call for another station from a digipeater
endpoint (see "A Digipeater's Calls" in [packet-api.md](packet-api.md)).
Such a call has passed the address that the endpoint is bound to, and if
that is outside the range it passes the node's address after it.  The
node's address counts toward the eight digipeaters that a path may have,
and a call whose path would have more does not go by the table.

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
address this station answers to on the port that heard it has arrived, and
FlexNet does not take it.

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
the one onward.  Any other frame that is not of a link we hold is treated as
it would be for an address of ours.  A DISC, and an I, RR, RNR or REJ frame
that is a command, is answered with DM, and a TEST command with a TEST.  A
response, such as a UA or a DM, is not answered and goes no further, except
that a DM with the final bit is sent on if it answers a poll that the node
sent on ("The search").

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

A UI frame through the node goes to the thread in the same way and takes
the same way onward, with the same path, but nobody is answered, and
nothing is kept of it unless it has the poll bit ("The search").  Its poll
bit, its PID and its information are unchanged.  One with more than 300
octets of information is dropped.  The limit is one on frames that the node
sends on, so it does not apply to a connection, whose two links each divide
data into frames of their own.  A UI frame whose next station is in no
table and was never heard is dropped too.  That includes a beacon sent
through the node to an address such as `BEACON`, which a plain digipeater
would repeat.

## Finding neighbors

packetd finds neighbors on the ports that its own file sets to do so
(see "Configuration"), and on no port otherwise, because such a port
transmits without anyone asking.

A neighbor that was found is a neighbor like any other.  It gets a
`peer` and a column in the table, its link is placed and answered by the
same calls and carries the same messages, its routes are learned and
announced by the same rules, and the listings show it with the rest.
Three things differ: the identity does not name it, it can be forgotten,
and the first call to it waits a moment.  So the thread adds a neighbor
to what it built for the configured ones at its start, and removes one,
and tells the table and the ports as it does when a neighbor's range
changes.  To the table a neighbor that is not there is one whose link is
down, which `flexnet_routes.tla` covers.

The rules are a fourth part of the protocol module, `discovery`, written
without I/O as the other three are.  It keeps when each port last
announced and, for each neighbor that was found, its port and when it
last gave a sign of itself.  It is given the time, each announcement
that is heard with what the thread knows of its sender, and which of the
found neighbors have a link that is up.  It says on which ports to
announce now, which station is a new neighbor and which of the two nodes
calls, and which neighbors are forgotten.

**Announcing.**  The announcement is the frame of "Finding neighbors and
stations", from the node's lowest address.  A port announces when
packetd's ports start, and every five minutes after that.  A port whose
modem is down announces when its modem is up, and its five minutes begin
then.  The announcement that answers a new neighbor does not change when
the next one is due.  Five minutes
is what FlexNet has at 1200 bit/s.  packetd has it on every port, where
FluxNet announces more often on a faster channel, because one
announcement that is heard is enough for two nodes to join and a
neighbor whose link is up is kept without any.  On a fast channel
packetd finds a new neighbor later than FluxNet would, by five minutes
at most, and sooner if the neighbor announces first.

The frame goes out as any UI frame of packetd's does.  On a port of the
IP modem it goes to every address of the channel if `FLXNET` is on the
channel's `broadcast` line.  Where it is not, the modem refuses the
frame and nothing is sent.

**Hearing.**  The switch gives the thread an announcement by the rule
that gives the NET/ROM router its `NODES` broadcasts: a UI frame under a
network's PID to that network's broadcast address, heard on a port that
takes such frames, goes to the network's thread with its sender and its
port.  For FlexNet the address is `FLXNET` and the ports are those that
find neighbors.  An announcement that came through a digipeater is not
taken, since a neighbor is a station on the channel.  A node that is
stopping its links before packetd stops announces nothing and takes no
announcement.

What the thread does depends on the sender:

| The sender | What packetd does |
|---|---|
| is an address of the node's own range | nothing |
| is the address of a neighbor found on this port | notes that the neighbor gave a sign |
| belongs to any other neighbor: a configured one, one found on another port, or an address inside a neighbor's range | nothing |
| is new, and the node has 20 neighbors | nothing |
| is new | announces once at once on that port, and takes the sender as a neighbor there |

Whether an address belongs to a neighbor is the question that the port
already answers ("Configuration").  The 20 are FlexNet's limit, and they
count configured and found neighbors together.

packetd places the link to a new neighbor if the node's lowest address
sorts below the neighbor's, by the comparison above, and waits for the
neighbor's call if not.  It places the link three ticks after the
announcement, which is 300 ms and the first whole number of ticks that
is not below FluxNet's 250 ms.  A call that the neighbor places meanwhile
is its link, as it would be for a configured neighbor.

**Forgetting.**  A neighbor that was found is forgotten when three
minutes have passed in which its link was not up and it did not announce
itself.  This is FluxNet's three chances, said as a time.  The link
meant is the one the thread uses for the neighbor, so a link that the
thread has left ("Failing") does not count.  To forget a neighbor is to
end its link if one is being placed, to drop from the table what it
announced, as when its link fails, and to remove its `peer` and its
column.  A neighbor whose link is up is never forgotten.  On each tick the
thread forgets before it announces and before it asks each `peer` what to
do, so a neighbor whose time has passed is not called once more.

Two waits of three minutes meet here.  A link that failed, and one that
was left, is placed again after 1800 ticks.  If the neighbor has not
announced itself by then, it is forgotten at about the same moment, and
found again when it next announces; packetd then announces at once and
calls 300 ms later, when the neighbor has just heard of it.  So two
nodes that did not join try again whenever either of them announces.
A node that is called by one it does not list answers the link, as it
answers any station, and does not read the caller's hello; the caller
leaves that link by the rule in "Failing".

When FlexNet starts again because the identity changed, the neighbors
that were found are lost with everything else, and are found again.

packetd logs at `info` that a neighbor was found, with its port and
which node calls, and that one was forgotten.

The model `docs/packetd/formal/flexnet_neighbors.tla` checks these
rules for two nodes on a channel, with time counted in minutes and with
announcements that are lost, SABMs that go unanswered and links that
fail, each a limited number of times.  From whatever minute each node
first announces, the two end with their link up for good; a link that is
up goes down only by failing; and no more than two announcements are
sent at once in answer to one.  It has a configuration for each of three
faults that these have to find: a node that forgets a neighbor by its
announcements alone, one that answers every announcement, and a caller
that keeps a link on which the other says nothing.  The hello on the
link is left to `flexnet_link.tla`.

## The search

packetd answers a search for one of its own addresses, and passes on
other nodes' searches and the answers to them.  It sends no search of its
own.

A polled UI frame for an address that packetd answers, from a station with
no link to it, is answered with a DM along the path reversed, as AX.25
says.  A search for one of the node's addresses is therefore answered.  A
search on its way through the node is a UI frame through the node, and is
sent on.

The DM that answers a search belongs to no connection that the node has
joined.  The node sends on such a DM only if it answers a polled UI frame
that the node itself sent on a short time before.  When the node sends on a
UI frame with the poll bit, it remembers the frame's source and destination
and the port it went out on, for 30 seconds.  A DM with the final bit that
arrives on that port, from that destination to that source, is sent on
along its path as a UI frame is, and the node then forgets the entry, so
that one poll lets one DM through.  The node remembers at most 64 polls,
and one more than that is sent on without being remembered.  Every other DM
that belongs to no link of the node's goes no further.

Sending on every DM that belongs to no joined connection would be simpler,
but such a DM can do harm where it arrives, because a station ends its link
on any DM from the other end, whether or not the final bit is set.  Suppose
the far station of a joined connection has hung up while the node still has
text to deliver to the near one.  The link to the far station is gone, so a
late DM from there belongs to no link the node holds.  Sent on, it would
reach the near station under the far station's address and end its link
before the text had arrived.  In the same way a late DM could refuse a new
call between the two stations, or answer a call that the node had already
let pass in silence.

FluxNet sends on any DM except one that would arrive or go out as a frame
of a link it holds, and it holds such frames back until both links of a
joined connection have ended.  That protects a connection while the node
has it, and not a call that comes after.  packetd's rule sends nothing on
unless it was asked for, and a search has the searching node as its source,
whereas a connection through the node has a user's address, so the two are
seldom between the same pair of stations.  Its cost is that the node has to
remember each polled UI frame for a while.  If a node does search for a
station while it has a call of its own to that station through us, the DM
can still end that call.

To send a search, a client has to ask for one, and nothing in the packet
interface sends a polled UI frame and reports the DM that answers it.
That request is the owner's to design.  FluxNet's paths for searching
also begin with the SSID of one of the node's ports, and packetd's ports
have no SSIDs.

The older way, in which a node sends a search to a list of neighbors and
each passes it on, is not built.  Nothing comes back from it, so it
would put frames on the air that tell nobody anything.

## Configuration

packetd does FlexNet if its own file has a `flexnet` block, as it does
NET/ROM and ROSE if it has a `netrom` and a `rose` block.  The block has
one key, and may be written `flexnet {}` without it.  The figures of the
protocol (the ceiling, the room for destinations, the timers) have the
values above and get keys there only when a network shows that one has
to change.

The key is `version`, the AX.25 version that FlexNet neighbors are taken
to speak, in the words of the `peers` block:

```kdl
flexnet {
    version "v20"
}
```

It holds for a link to any address in the range of a FlexNet neighbor,
whether the neighbor is configured or was found, and an entry for the
address in `peers` comes before it.  As with such an entry, a SABME from
a station that is taken to speak `v20` is refused with DM.  Without the
key such a link is placed as any other is, by what the switch remembers
of the station or else by negotiating first.  The key
is there because a node that speaks only version 2.0 and answers neither
an XID nor a SABME, as FluxNet does, is reached only when the tries of
both have run out, about 40 seconds, and a neighbor that is found cannot
be listed under `peers` beforehand.  The owner chose the key on 30
December 2026 over a rule that FlexNet links start with SABM, which would
have been a rule for one protocol.
Without the block, packetd refuses an identity that names a FlexNet
node, and PID 0xCE is one that a client may list.

A port finds neighbors if its block in packetd's file has a `flexnet`
block that says so, as its `netrom` block says whether it broadcasts:

```kdl
port "vhf" {
    flexnet { find_neighbors #true }
}
```

It is `#false` when left out.  packetd refuses at start a file in which
a port finds neighbors and there is no `flexnet` block, because such a
packetd never has a FlexNet node.  A port with the key announces nothing
until an identity names a FlexNet node.

What the node itself needs is its address, the highest SSID of its range,
and the neighbors, each with its address, its port, whether we place
the link or only answer it, and whether we are relaxed about the rules for
it.  These are station configuration and reach
packetd as those of NET/ROM and ROSE do, in a `flexnet` block:

```kdl
netrom { id "KZ2X-10" }
rose { ax25 "KZ2X-10"; address "3100617401" }
flexnet {
    id "KZ2X-10"
    highest_ssid 12
    neighbor "DB0FHN" port="vhf"
    neighbor "N7LEM-2" port="udp0" passive=#true
    neighbor "VK2DOT" port="vhf" relaxed=#true
}
```

`id` is required.  `highest_ssid` may be left out, and is refused if it is
below the SSID of `id`.  A neighbor may not be an address in the node's own
range.  `passive` and `relaxed` are `#false` if left out, and a neighbor may
have both.  "Neighbors that run (X)Net" says what `relaxed` changes.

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
until its hello gives the range, and again when its link has failed.  Whether an address belongs to a neighbor
is then one question with one answer (`port::Neighbors` in
`packetd/src/port.rs`), which the mode of a frame, the options of a link,
the path to a neighbor and the version of a link all use.  The thread asks
it too, for a call that would go back and for a station the table has no route to.  An address that is configured as a neighbor
itself has its own settings.  The version is not one of them, so the
block's `version` holds for such an address too if it is in a FlexNet
neighbor's range.

While the FlexNet node names a neighbor, `NeighborRemove` is refused for it
with `NEIGHBOR_IN_USE`, as it is for one that a ROSE route names.

## What a client sees

The table is read with `RouteStat`, which lists the FlexNet destinations
with the NET/ROM and ROSE routes, each with its range, its cost, the
neighbor and its port, and whether it is held down.  `packetctl routes`
prints them.  A user of the node sees them with `FNODES` and in `NODES`
([connect-commands.md](../../ubbnode/design/connect-commands.md)).

`Info` says whether packetd does FlexNet.

[packet-api.md](packet-api.md) says both, in "Routes" and in
"Information and Statistics".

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
5. Finding neighbors by the `FLXNET` frames, and the search.  The
   finding of neighbors is built, as "Finding neighbors" has it.  Of
   the search, the passing on of searches and of the DMs that answer them
   is built, and sending a search waits for the request that "The search"
   says the packet interface lacks.

Compression is not offered at any stage.

## Checking it

Four models cover the link's hello and turns, the announcing of routes,
the joining of two links, and the finding of neighbors, which
"Finding neighbors" describes.  The third,
`docs/packetd/formal/flexnet_through.tla`, checks that the caller gets a UA
only while the far link is up, a DM only when the far side ended the call,
and nothing after silence; that a link is disconnected only when everything
said on the other has gone into it, the line that names a failed link
included; and that when one link has ended the other does too.  Each
station in it may also poll the other with a UI frame, and a station whose
link has ended may send a DM at any time after.  The model checks that such
a DM reaches only a station that polled, and that one poll lets one DM
through.  It has a configuration for each of seven faults that these have to
find.  The choice of the way onward and the rewriting of the path are under
no model and have worked examples and a property test.  Which DMs the node
sends on also has worked examples in
`packetd/src/flexnet/tests/passing.rs`.

Which frames the node takes is in the switch's model of a heard frame,
`docs/packetd/formal/digipeat.tla`, beside the digipeater's rules and the
other claims of "Connections taken here".  It checks that the node takes a
frame exactly when one of its addresses is the next hop, the frame does not
end here, and no earlier claim holds; that a hop the node takes is not
repeated; and that the node's hops of a frame that ends here are marked
whatever the port's digipeat setting, so the frame is delivered.  Three
configurations seed a fault each: FlexNet asked before ROSE, a frame taken
that ends here, and a taken hop repeated.

The wire format gets round-trip property tests, and the state
machines get worked examples written from the tables above.  Two packetd
nodes joined in a test show that we agree with ourselves, which proves
little about the original.  Two of those tests have no neighbor configured
and find each other by their announcements: one in
`packetd/src/flexnet/tests/two_nodes.rs`, where the test gives the time, and
one in `interop/tests/ours/packetd/flexnet.rs`, where two packetd programs
are joined by ipmodemd.  `packetd/src/flexnet/tests/finding.rs` tests one
node's announcements and what it does with those it hears.
`packetd/src/flexnet/tests/relaxed.rs` has a neighbor that says what (X)Net
says, by FluxNet's account, and checks that the link is kept with the
option and left without it.

The tests that say something about the protocol are against FluxNet,
which runs in the Linux test guest and is joined to packetd over AXUDP.
They are in `interop/tests/fluxnet/packetd/flexnet.rs`, and
`tools/interop.sh fluxnet` runs them.  Except in the two tests of
configured neighbors below, neither node is told of the other.  In one
test FluxNet's node has the address that sorts lower, so FluxNet places
the link and packetd answers it.  In another packetd places it.  In
both, each node hears the other's announcement, the two exchange hellos,
packetd lists FluxNet's range as a destination through the neighbor, and
FluxNet's node tells a user who asks for its destinations that packetd's
node is one, at a cost of 1.

A cost comes from a measured time, and a first measurement may be high.
In one run FluxNet announced at 4 a route that it announces at 3 once
its links are measured.  So where a test names costs, it waits until
packetd's destinations, or the list that FluxNet's node gives, are
exactly what it expects, and it fails with what they were last.

Two more tests put FluxNet between two packetd nodes, which it finds on
one AXUDP port.  The first packetd learns the second's range from
FluxNet at a cost of 3, which is the cost of FluxNet's link to the
second, the cost of the link between FluxNet and the first, and 1.  A
client of the first then calls an address of the second and gives no
route, so the table sends the call through FluxNet, and FluxNet joins it
to a link of its own to the second.  The tests assert the path of every
unnumbered frame at both packetd nodes and what each end hears from the
other.  In one test the caller's address is in the first node's range,
and the path is FluxNet alone.  In the other the address is a user's,
and the path names the first node as a digipeater already passed and
then FluxNet.  The second node answers by FluxNet and then the first
node.  FluxNet sends each frame of an AXUDP port to every peer of the
port, so each packetd also hears what FluxNet sends the other, and the
frames that the tests list include those.

Another test puts one packetd between another and FluxNet, so that the
farther packetd hears only the nearer one.  FluxNet's node then lists
the farther packetd as a destination through the nearer at a cost of 3,
which it can only have from what the nearer one announced.  A client of
the farther packetd calls FluxNet's node and gives no route.  The call
goes to the nearer node, which joins it to a link of its own to FluxNet,
and FluxNet's node answers the user.  The test asserts the destinations
of each packetd, what FluxNet lists, and the path of every unnumbered
frame of the call at the nearer node.

In two tests no port finds neighbors, and each node is configured with
the other as its neighbor.  FluxNet places a link to every neighbor it is
configured with.  In the first test packetd's neighbor is `passive`, so
FluxNet's SABM is the only one, and the test asserts the same frames,
destination and list as the tests of finding.  In the second both place
the link, and the test asserts only that packetd lists FluxNet's range as
a destination through the neighbor.  It leaves the cost out, because the
node whose SABM is answered takes twice the time its call took as its
first sample, and which node that is depends on which was started
first.

Two tests stop a packetd and wait for the other nodes to drop the route
to it.  The stopped node says nothing as it goes, so its neighbor learns
that it is gone only when the link between them fails.  In the first
test the stopped node is the one behind another packetd.  The nearer
packetd's link to it fails, the nearer one removes the destination and
withdraws it, and FluxNet's node no longer lists it.  In the second test
FluxNet is between the two.  FluxNet's link to the stopped node fails,
FluxNet withdraws the destination, and the packetd that is left lists
FluxNet's range alone.  Each took about 45 seconds from the stop when
the tests were first run.

Two tests send a UI frame through two nodes.  A third packetd hears only
the first, and a client of it sends the frame to an address of the
packetd beyond FluxNet, with the first packetd as its only digipeater.
The first packetd's node marks its own hop as passed and puts FluxNet's
node after it, and FluxNet sends the frame on to the last packetd, where
its PID and its information are what the client sent.  What FluxNet
keeps of the path follows the rule under "Connections through a node".
When the source is an address of the third packetd, FluxNet has a route
to it, and the frame arrives with FluxNet's hop alone.  When the source
is a user's callsign that no table holds, the first packetd's hop stays
in front of FluxNet's.

Not yet tried against FluxNet is the search.  After FluxNet comes a
FlexNet or XNet node on the air or over AXUDP.

FluxNet's AX.25 answers neither an XID nor a SABME.  It says nothing to
either.  When packetd has not been told a station's version it sends
XID, then SABME, and then SABM once N2 SABMEs have gone unanswered, so a
link that it places to FluxNet comes up about 40 seconds after the first
XID.  One test shows that opening: two XIDs, ten SABMEs, and the
SABM that FluxNet answers.  The time the call took, doubled, is the
link's first sample, so packetd then reports a link time of about 800
ticks, and the cost of the link stays high until later samples replace
that one.  A `peers` line that gives the station as `v20` makes packetd
send SABM first.  The operator cannot write that line for a neighbor
that the node finds, because its address is not known beforehand, and
writes `version "v20"` in the `flexnet` block instead ("Configuration").
One test finds FluxNet with that key and no `peers` line, and the link
comes up with the first SABM.  The tests other than these two have the
`peers` line.

## Decisions

The owner decided these on 29 December 2026.

FlexNet goes into packetd as a third network layer.  KZ2X's range is
chosen when the node is built.  A call for a user carries our node in its
path and a call from an address in the node's range does not, as "Calls
placed from here" says.  Ports get no SSIDs at first: a spliced
connection knows the port of each of its links, and a UI frame back to a
user goes to the port the user was heard on.  Elixir and Erlang are
installed in the Linux test guest, and FluxNet runs there for the tests.
packetd does FlexNet if its own file has a `flexnet` block.  A neighbor
that calls during the 1800 ticks after its link failed is answered, as
"Failing" says, though FluxNet refuses that call.

The owner approved the design as a whole the same day, and asked that
its behavior be bounded by models, as that of NET/ROM and ROSE is.  The
owner decided afterward that FlexNet is to use the mechanism that NET/ROM
and ROSE use and be no exception to it, so its node's address is given and
its links carry every network.

On 30 December 2026, with the owner away, these were chosen for the
finding of neighbors and are the owner's to confirm.  The key is
`find_neighbors` in a `flexnet` block of the port in packetd's own file,
and is off unless set.  Every port announces every five minutes,
whatever its speed, and first when the ports start.  An announcement
that came through a digipeater is not taken.  A neighbor is forgotten by
a time of three minutes and not by a count of chances.  The search is
left as "The search" says, and its older way is not built.

On 2 January 2027 the owner approved the rule by which the node sends on a
DM that answers a polled UI frame, as "The search" gives it.
