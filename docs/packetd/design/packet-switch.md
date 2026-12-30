# packetd's switch: frames between ports, and the choice of a port

This is a design for the owner to edit and approve.  The first of its
stages, which is the IP modem's part, is built.  Nothing of the switch in
packetd is.

## The problem

packetd's switch is where the station's ports meet.  It moves a frame
from one port to another in two ways today.  An AX.25 frame that names
one of our addresses in its path is digipeated, and leaves by the port
the operator chose for it.  And the network layers, NET/ROM, ROSE and
FlexNet, carry data from a link on one port to a link on another.

An ARNGLL frame has neither.  ARNGLL is a link layer.  It is not routed,
and its frame has a destination, a source and at most one relay, which
is a station that repeats the frame once on the channel it heard it on.
So two ARNGLL stations on different channels of this station, one on a
VHF port and one on a UHF port, cannot reach each other through it.

The owner's words for what an ARNGLL frame is: "conceptually closer to
an Ethernet frame than to a NET/ROM frame."  What joins the segments of
an Ethernet is a switch, which learns where each station is and keeps a
spanning tree so that a frame cannot go around a loop.

## Where the switch belongs

A first draft put that switch inside the IP modem, the program that
carries frames over TCP and UDP, because ARNGLL did not run over the
modem's channels then (urf-knn.68.576).  The owner decided otherwise
on 29 December 2026:

> The only reason we might want to push arngll frames over e.g. tcp or
> udp is for testing.

> It strikes me also that the actual packet switch should probably be in
> packetd.

> And putting a switch into ipmodemd is making complecting unrelated
> concerns.

So the switch is packetd's.  packetd already classifies every frame,
digipeats, relays an ARNGLL frame and matches its acknowledgments, and
every kind of port is the same to it, a radio channel of timberwolf's
and a channel of the IP modem's alike.  The modem stays a modem: it
sends what packetd gives it and gives packetd what it hears.

## What the modem keeps

The IP modem keeps one table for each channel, which says at which
Internet address a station is ([ipmodemd-config.md](ipmodemd-config.md),
"Which route a frame goes to").  For tests, the table is keyed by a
station of either protocol, so that an ARNGLL frame goes to the address
its next station was last heard from.  This section is built.  Each
protocol says which stations have handled a frame and which station is
next:

| | AX.25 | ARNGLL |
| --- | --- | --- |
| Have handled it | the source, and each digipeater that has repeated it | the source; the relay too, when the direction bit says the relay sent it; for an acknowledgment, the station that acknowledges |
| Next station | the first digipeater that has not repeated it, or the destination | the relay, when there is one and it has not sent the frame; otherwise the destination |
| For every station | a UI frame whose next station is on the channel's `broadcast` line | the broadcast address or a multicast address, on a channel whose `broadcast` line allows ARNGLL's groups |

A route's name pins an AX.25 station.  An ARNGLL station is always
learned.

An ARNGLL acknowledgment names no destination.  On a radio channel
every station hears it.  On a channel of the modem's that allows
ARNGLL's groups it goes to every address of the channel, which is the
same thing and needs no memory of which frame it answers.

The `broadcast` line allows ARNGLL's groups with a property, because
the group addresses are not callsigns:

```kdl
channel "test" {
    broadcast "NODES" "QST" arngll=#true
    route "peer" udp "udp0" "127.0.0.1" 10094
}
```

A channel without `arngll=#true` sends no ARNGLL frame to more than one
address, and refuses an acknowledgment.

The modem sends no frame from one of its peers on to another, keeps no
tree and sends no hellos.

## The switch in packetd

### Bridged ports

Nothing passes between two ports unless the operator says so.  A port
block names the bridge it belongs to, and the ports that name the same
bridge are joined:

```kdl
port "vhf" {
    bridge "lan"
}
port "uhf" {
    bridge "lan"
}
```

A port that names no bridge behaves as it does today.  packetd refuses
at start a bridge with one port.

### What it learns

A station is an ARNGLL address.  From every ARNGLL frame it hears on a
bridged port, the switch learns that the stations that have handled the
frame are at that port: the source, the relay when the direction bit
says the relay sent it, and for an acknowledgment the station that
acknowledges.  A learned station is forgotten after an hour of silence,
and a bridge remembers at most 1024.  A frame the port's security
refuses teaches nothing.

### Where a frame goes

A frame heard on a bridged port that is not for this station, and is
not this station's to relay, goes to the first of these that applies.

1. A frame for the broadcast address or a multicast address goes to
   every other port of the bridge.  The station also takes it for
   itself, as it does today.
2. An acknowledgment goes to the port on which the frame it answers
   arrived.
3. A frame for one station goes to the port that station was last heard
   on, when that is another port.

A frame is never sent back to the port it arrived on, since the stations
there have heard it.  If none applies, the frame goes nowhere: a frame
for a station nobody has heard is not sent to every port.  On an
Ethernet it would be, but here every port is a radio channel that other
stations share, and a frame for one station is air time taken from all
of them.  A station becomes known by what it sends: its beacon, a frame
to a group, or a frame to a station on its own channel.

The switch alters nothing in a frame it sends on.  It is not the
frame's relay, so it sets no direction bit, and a sealed frame crosses
it sealed.  The frame leaves in the other port's default modulation and
in the framing its sender in packetd names for it
(urf-knn.68.626); the mode it was heard in says nothing of another port.

### Acknowledgments

An ARNGLL frame may ask for an acknowledgment, and the acknowledgment
names the frame only by its checksum.  When the switch sends on a frame
that asks for one, it remembers the port the frame arrived on under that
checksum.  An acknowledgment with that checksum goes to that port, and
the entry is forgotten.  An entry that is not used is forgotten after
the time packetd waits for an acknowledgment, and the switch keeps a
bounded number of them.  An acknowledgment that matches no entry is not
sent on.  packetd keeps the same kind of memory today for the frames it
relays and the frames it sends.

The switch does not acknowledge a frame it sends on, and does not send
it again.  The owner ruled for a relay that it repeats the frame with
the bit set and does not itself acknowledge; a switch is less than a
relay, and the same holds.  The cost is time: the acknowledgment
reaches the sender only after the frame has crossed the other channel
and the acknowledgment has crossed both, and the sender cannot overhear
the copy on the other channel as it can overhear a relay's.  The first
open point is about this.

### AX.25

The switch does not bridge AX.25 frames.  An AX.25 frame names its
path, a digipeater marks its hop, and the link's timers reckon with the
hops in the path.  A station on another port is reached through this
station as a digipeater or through a network layer, as today.

### The spanning tree

Two stations that each bridge the same two channels send a group frame
around forever, because ARNGLL does not count the hops a frame has made.
A station that does not bridge cannot be part of a loop.  So the tree is
a matter between switches, and it is kept by the algorithm Ethernet
bridges use (IEEE 802.1D).  The rules below are that algorithm in this
document's words.  The standard's text was not read for this draft, and
nothing here is quoted from it.

Each switch has an identity, which is the station's ARNGLL address, and
the switch with the least identity is the root of the tree.  Each switch
says in a hello, on every bridged port, what it believes: who the root
is, how many switches lie between it and the root, who it is, and which
of its ports the hello left by.  A switch that hears a hello on a port
keeps the best one heard there.  From what it has kept it finds the
root, which is the least identity it has heard of or its own, and its
root port, which is the port with the best hello toward that root.  On
every other port it compares what it would say with what it heard: if
its own hello is the better, or it has heard none, the channel is its
to serve.  A port that is neither the root port nor its to serve is
blocked.  A blocked port carries hellos and this station's own frames,
and nothing is sent on to it or from it.

A radio channel is a shared segment, which is the case the algorithm was
made for: of the switches on one channel, one serves it.

Three rules keep the tree from failing open.

A port takes part in sending frames on only after it has been up for
two hello times.  Until then it carries hellos and this station's own
frames.  The station's own traffic therefore starts at once, and a loop
cannot form through a port that has not yet had the time to hear who
else is there.

A port on which a hello has been heard has another switch on it from
then on.  If the hellos stop, the port is blocked, and it serves again
when a hello is heard.  A lost frame can therefore close a path and
cannot open a loop.

A hello is an ARNGLL frame to the broadcast address that the switch
takes and does not send on.  Its form and its period are open; a hello
is air time on a radio channel, and the period that suits an Ethernet
does not suit 1200 baud.

## Layer three over more than one port

The owner added, on the same day, what a switch in packetd makes
possible beyond ARNGLL:

> By putting a switch into packetd, however, we can do things like
> dynamically switch between two paths when routing layer three packets,
> based on dynamic channel conditions.  If we were passing over an RF
> link on 2m and that gets congested but a link to the same distant end
> is available on 70cm, we can start routing over that.  This suggests a
> table of known nodes per protocol per port with weighted preferences
> between them.  Note that net/ROM already does something similar.

This section says what exists and what the table would be.  It is a
direction to design, and less worked out than the bridging above.

What exists.  Each network layer names a neighbor by its address and a
port.  NET/ROM keeps, for each destination, routes through several
neighbors, each with a quality, and uses the best.  A station heard on
two ports is two neighbors to it, so a destination behind that station
already has a route by each port.  But a neighbor's quality is the
quality the operator gave its port, and it does not move with the
channel; only INP3's measured time does.  A ROSE route and a FlexNet
neighbor each name one port.

What the switch knows that the layers do not is the state of each
channel and of each link on it: how much of the time the modem reports
the channel busy, how often a link's frames are sent again, and the
round trip a link has smoothed for its T1.

The table.  The switch keeps, for each protocol, each node that is known
and each port it can be reached on, a weight.  The operator gives each
port a preference, and the weight is that preference lowered by what the
channel and the link are doing now.  A network layer that has data for a
neighbor asks the switch which port to use and does not fix one itself.
A node is the same node on two ports when its address is the same.

What has to be settled before this is designed:

- What moves.  A link is an AX.25 connection on one port.  Using another
  port means another link, placed when it is wanted or kept up beside
  the first.  A NET/ROM datagram can go by either link at any time.  A
  ROSE call is a virtual circuit on one link and cannot move while it is
  up, so only a new call can choose.  FlexNet measures each link's time
  itself and routes by it, so for FlexNet the table may add nothing but
  a second port for a neighbor.
- How quickly it moves.  A weight that follows every busy second makes
  traffic flap between the channels, and each change reorders what is
  in flight.  The hold that FlexNet and INP3 put on a change is the kind
  of rule it needs, and it is the part a model has to bound.
- What the weights are made of, and whether one figure can stand for a
  busy channel and a lossy link at once.
- Where NET/ROM's own qualities go.  If the switch chooses the port,
  NET/ROM's routes name a neighbor and the port is no longer part of
  what it advertises or stores, which is a change to its table and to
  its models.

## What a client sees

Nothing new.  A frame for this station is taken as it is today, and a
client's ARNGLL packet is sent on the port the client names.

## Models and tests

Each part is modeled before it is built, as NET/ROM and ROSE routing
are.  For bridging, a model `arngll_bridge.tla` in
`docs/packetd/formal/` has a few switches joined in a triangle of
channels, a station or two on each,
hellos that can be lost, and frames for a group, for one station and
acknowledgments.  It checks that:

- once hellos have been exchanged, the ports that are not blocked form
  a tree that reaches every channel;
- a group frame reaches each station at most once, and reaches every
  station that the tree connects;
- no frame is sent on without end;
- an acknowledgment reaches the station whose frame it answers, and no
  other channel than those on the way.

Each property has a configuration with a seeded fault that breaks it:
a port that serves before it has waited, a port that opens when its
hellos stop, a frame sent back to the port it arrived on.

The code is tested as the model is stepped, and two packetd stations
joined through channels of the IP modem show a frame crossing a bridge.
That is the use the modem's ARNGLL table is for.

## Stages

1. The modem's table keyed by a station of either protocol, and
   `arngll=#true`.  This stage is built, and ARNGLL can be tested over
   the modem.
2. The model.
3. Bridged ports, learning, where a frame goes, hellos and the tree,
   together.  Bridging without the tree fails open, so it is not built
   as a stage of its own.

## Open points

1. Whether a frame that asks for an acknowledgment should cross a
   bridge at all.  The sender waits for an acknowledgment for a time
   reckoned for one channel, and across a bridge the frame and its
   acknowledgment each cross two.  The draft sends it on and lets the
   sender's retries cover the delay, which may send the frame twice.
   The other ways are for the sender to wait longer when the station is
   known to be behind a bridge, which it cannot know from the frame, or
   for the switch to acknowledge and take the frame on as its own, which
   makes it a relay and is what the owner ruled a relay does not do.
2. Whether a frame for a station nobody has heard should go nowhere, as
   written, or to every port as on an Ethernet.  One case needs an
   answer either way: packetd asks a station whose counter it does not
   know for a beacon, and the request is addressed to that station.  As
   written, the request crosses a bridge only once something the station
   sent has been heard on the other side.
3. Whether AX.25 frames should be bridged too.  The draft says no.
4. The hello: its form, its period, and whether an operator should be
   able to choose the root.
5. The word `bridge` in a port block.  The modem's word, `arngll=#true`
   on the `broadcast` line, is built as written.
6. A frame longer than the other port carries.  The draft has not said
   what happens; dropping it and counting it is the plain answer, and a
   beacon's PHY-MTU is what a sender has to go by.
7. Whether the modem should send an ARNGLL acknowledgment to every
   address of a channel, as written, or remember where the frame it
   answers came from.  The first is simpler and is enough for a test,
   and it is what is built.
8. Layer three over more than one port: the four points under that
   heading.  It could be a document of its own once they are settled.
9. The ARNGLL specification.  I searched it for bridging, switching,
   forwarding and hops and found nothing; I did not read it through for
   this draft, so whether it forbids or foresees a bridge is not
   settled.
