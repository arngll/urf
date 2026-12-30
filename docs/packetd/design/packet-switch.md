# packetd's switch: frames between switched ports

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
| Next station | the first digipeater that has not repeated it, or the destination | the relay, when there is one and it has not sent the frame; otherwise the destination; for an acknowledgment, the station whose frame it answers |
| For every station | a UI frame whose next station is on the channel's `broadcast` line | the broadcast address or a multicast address, on a channel whose `broadcast` line allows ARNGLL's groups |

A route's name pins an AX.25 station.  An ARNGLL station is always
learned.

An ARNGLL acknowledgment names no destination, only the checksum of the
frame it answers.  On a radio channel every station hears it.  The modem
learns where to send it, as the owner decided on 30 December 2026:

> The whole point of a switch is to learn.

When the modem hears a frame that asks for an acknowledgment, it
remembers the Internet address the frame came from under the checksum
that the acknowledgment will carry.  The acknowledgment goes to that
address, on any channel, and the entry is forgotten.  An entry that is
not used is forgotten after an hour, and a channel keeps at most 1024 of
them, the same bounds as for the stations it has learned.  An
acknowledgment that matches no entry is refused, as a frame for a
station that has not been heard is.

The `broadcast` line allows ARNGLL's groups with a property, because
the group addresses are not callsigns:

```kdl
channel "test" {
    broadcast "NODES" "QST" arngll=#true
    route "peer" udp "udp0" "127.0.0.1" 10094
}
```

A channel without `arngll=#true` sends no ARNGLL frame to more than one
address.

The modem sends no frame from one of its peers on to another, keeps no
tree and sends no hellos.

## The switch in packetd

### Switched ports

Nothing passes between two ports unless the operator says so.  A port
block names the switch it belongs to, and the ports that name the same
switch are joined:

```kdl
port "vhf" {
    switch "lan"
}
port "uhf" {
    switch "lan"
}
```

A port that names no switch behaves as it does today.  packetd refuses
at start a switch with one port.

### What it learns

A station is an ARNGLL address.  From every ARNGLL frame it hears on a
switched port, the switch learns that the stations that have handled the
frame are at that port: the source, the relay when the direction bit
says the relay sent it, and for an acknowledgment the station that
acknowledges.  A learned station is forgotten after an hour of silence,
and a switch remembers at most 1024.  A frame the port's security
refuses teaches nothing.

### Where a frame goes

A frame heard on a switched port that is not for this station, and is
not this station's to relay, goes to the first of these that applies.

1. A frame for the broadcast address or a multicast address goes to
   every other port of the switch.  The station also takes it for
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
the copy on the other channel as it can overhear a relay's.  A frame
that asks for an acknowledgment crosses the switch all the same, as the
owner settled on 30 December 2026: the sender's retries cover the
delay, at the cost that the frame may be sent twice.

### AX.25

Switching is a matter of layer two, and AX.25 is a layer two as ARNGLL
is, so the switch is to carry AX.25 frames by the same rules.  That is
a later stage and is not part of the first.  Until it is built, a
station on another port is reached through this station as a digipeater
or through a network layer, as today.

Nothing in the rules above is ARNGLL's alone.  A station is then an
address of either protocol, as it already is in the modem's table, and
the table under "What the modem keeps" says for each protocol which
stations have handled a frame and which station is next.  The switch
learns the first and sends the frame toward the second.  For AX.25 the
next station is the first digipeater that has not repeated the frame,
or the destination.  A frame whose next station is an address of ours
is taken or digipeated as today and is not switched.

Two things are AX.25's own and have to be settled when that stage is
designed.  AX.25 has no group addresses, so which UI frames go to every
other port needs a rule; the modem has the `broadcast` line for it.
And a link reckons its first T1 for one channel, while a frame across
the switch crosses two; the smoothed round trip corrects T1 once an
exchange has been timed.

### The spanning tree

Two stations that each switch between the same two channels send a
group frame around forever, because ARNGLL does not count the hops a
frame has made.  A station that does not switch cannot be part of a
loop.  So the tree is
a matter between switches, and it is kept by the algorithm Ethernet
bridges use (IEEE 802.1D).  The rules below are that algorithm in this
document's words.  The standard's text was not read for this draft, and
nothing here is quoted from it.

Each switch has an identity, which is the station's ARNGLL address, and
the switch with the least identity is the root of the tree.  Each switch
says in a hello, on every switched port, what it believes: who the root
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

## What a client sees

Nothing new.  A frame for this station is taken as it is today, and a
client's ARNGLL packet is sent on the port the client names.

## Models and tests

Each part is modeled before it is built, as NET/ROM and ROSE routing
are.  For switching, a model `arngll_switch.tla` in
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
joined through channels of the IP modem show a frame crossing a switch.
That is the use the modem's ARNGLL table is for.

## Stages

1. The modem's table keyed by a station of either protocol, and
   `arngll=#true`.  This stage is built, and ARNGLL can be tested over
   the modem.
2. The model.
3. Switched ports, learning, where a frame goes, hellos and the tree,
   together, for ARNGLL frames.  Switching without the tree fails open,
   so it is not built as a stage of its own.
4. AX.25 frames across the switch.  Later.

## Open points

1. Whether a frame for a station nobody has heard should go nowhere, as
   written, or to every port as on an Ethernet.  One case needs an
   answer either way: packetd asks a station whose counter it does not
   know for a beacon, and the request is addressed to that station.  As
   written, the request crosses a switch only once something the station
   sent has been heard on the other side.
2. Which AX.25 UI frames go to every other port of a switch, for the
   stage that carries AX.25.
3. The hello: its form, its period, and whether an operator should be
   able to choose the root.
4. A frame longer than the other port carries.  The draft has not said
   what happens; dropping it and counting it is the plain answer, and a
   beacon's PHY-MTU is what a sender has to go by.
5. The ARNGLL specification.  I searched it for bridging, switching,
   forwarding and hops and found nothing; I did not read it through for
   this draft, so whether it forbids or foresees a switch is not
   settled.
