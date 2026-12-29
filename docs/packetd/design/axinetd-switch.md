# axinetd: a switch for the stations on a channel

This is a design for the owner to edit and approve.  Nothing in it is
built.

## Since this draft

The owner said three things on 29 December 2026 after this draft was
written, and the draft has not been changed to them yet.

"The only reason we might want to push arngll frames over e.g. tcp or
udp is for testing."  The draft treats ARNGLL over a channel of
axinetd's as a service of the station, and it is the reason the draft
gives for the switch.  As a path for tests it needs much less: the
table that remembers where a station was heard, keyed by an ARNGLL
address as well as an AX.25 one, and the `broadcast` line for frames to
a group.

"We perhaps should rename axinetd.  Perhaps ipmodemd or something since
that's what it is: an IP modem."  A modem sends what packetd gives it
and gives packetd what it hears.  It does not send a frame from one of
its peers on to another.  The spanning tree below exists only because
the draft's switch does that ("Once a switch sends frames from one port
to another"), so a program that is a modem has no loop to break and
needs no tree, no hellos and no `switch` line.

"It strikes me also that the actual packet switch should probably be in
packetd."  packetd already has a switch, which knows the station's
ports, digipeats a frame from one to another and relays an ARNGLL
frame.  A channel of the modem's is one of its ports.  Sending a frame
from one port to another is therefore packetd's to do for every kind of
port, and the draft puts a second switch one layer down, inside one kind
of modem.

Taken together they put the draft's decision in question as a whole.
What is left for the modem is the table that says which Internet
address a station is at, for AX.25 and, for tests, for ARNGLL.  Whether
packetd's switch should learn and forward as the draft describes, and
whether a tree is then needed among stations, is a design of packetd's
that this document does not make.  Which of this stands is the owner's
to say.

## The problem

axinetd sends a frame from packetd to the Internet address of the next
station that has to handle it, and it finds that station in the frame's
AX.25 path (`axinetd-config.md`, "Which route a frame goes to").  An
ARNGLL frame has no AX.25 path.  Its addresses are HAM-64 addresses, a
destination, a source and sometimes a relay, and its acknowledgment
carries no destination at all.  axinetd therefore refuses every ARNGLL
frame packetd gives it, and ARNGLL does not run over a channel of
axinetd's (urf-knn.68.576).

The table in which axinetd remembers where a station was last heard is
already what an Ethernet switch keeps.  It is keyed by an AX.25 address
because AX.25 was the only protocol when it was written, and it is used
in one direction only: a frame from packetd goes to an address of the
channel, and a frame from an address goes to packetd and nowhere else.

## The decision

axinetd has a switch for each channel.  The switch learns over time
where each station is, sends a frame only where its next station is,
and keeps a spanning tree with the other switches it is connected to,
so that a frame cannot go around a loop of them.  The stations are
known by their link-layer addresses, whatever the protocol: an AX.25
address or an ARNGLL address.  The switch is one mechanism that every
protocol axinetd carries uses, and ARNGLL is not a special case of it.

An ARNGLL frame is closer to an Ethernet frame than to a NET/ROM one.
ARNGLL is a link layer; it is not routed, and its relay is a station
that repeats a frame once.  The switch sits below it and below AX.25,
and alters no frame of either.

## Ports and stations

The switch of a channel has a port for each place a frame can come from
or go to: one for packetd, which is where this station's own frames
enter and leave, and one for each address of the channel, which is a
route's host or a stranger that has been heard (`axinetd-config.md`,
"Strangers").  Two routes with the same socket, host and port number
are one port with two names.

A station is a link-layer address.  The switch does not interpret it
beyond telling one from another, and an AX.25 address and an ARNGLL
address are never the same station, whatever callsign each spells.

## What the switch asks of a protocol

The switch reads three things from a frame, and each protocol says how
they are read.  Nothing else about a protocol is known to the switch.

The first is which stations have handled the frame.  They are at the
port the frame arrived on, and the switch learns so.

The second is what the frame is for.  It is for one station, the next
that has to handle it; or it is for a group, which every station on the
channel should hear; or it answers an earlier frame and goes where that
frame came from.

The third is whether the frame asks for such an answer, and how the
answer will name it.

| | AX.25 | ARNGLL |
| --- | --- | --- |
| Have handled it | the source, and each digipeater that has repeated it | the source; the relay too, when the direction bit says the relay sent it; for an acknowledgment, the station that acknowledges |
| For one station | the first digipeater that has not repeated it, or the destination | the relay, when there is one and it has not sent the frame; otherwise the destination |
| For a group | a UI frame whose next station is on the channel's `broadcast` line | a destination that is the broadcast address or a multicast address, where the `broadcast` line allows ARNGLL's groups |
| Answers a frame | never | an acknowledgment, which names the frame by its checksum |
| Asks for an answer | never | a frame with the acknowledgment bit set |

An AX.25 frame never answers in this sense, because every AX.25 frame
names its destination.  The row is there for ARNGLL's acknowledgment,
which has a source and a checksum and nothing else.

## Where a frame goes

A frame that arrives on a port, packetd's included, is handled the same
way.  The switch first learns from it: each station that has handled
the frame is at this port.  Then the frame goes to the first of these
that applies.

1. A frame for a group goes to every other port.
2. A frame that answers an earlier frame goes to the port that frame
   arrived on.
3. A frame for one station goes to the port a route names for the
   station.
4. A frame for one station goes to the port the station was last heard
   on.

A frame is never sent back to the port it arrived on.  If none applies,
the frame is not sent.  A frame from packetd that is not sent is
refused as it is now, with the value `no_route`, and packetd ends the
link the frame belongs to.  A frame from another port that is not sent
is dropped and counted.

The fourth rule is where this departs from an Ethernet switch, which
sends a frame for a station it has not heard to every port.  Here the
ports are other people's hosts, a frame for one station is not theirs
to receive, and a connect request may be answered by each of them.  So
a frame for a station nobody has heard goes nowhere.  A station becomes
known by what it sends: a NODES broadcast, an ID beacon, an ARNGLL
beacon, or a frame of a call it places.  packetd already asks for an
ARNGLL beacon before it sends to an ARNGLL station it has not heard,
and the request is a group frame, so its answer is what teaches the
switch.

Rules 3 and 4 are today's, with the port packetd is on now one of the
ports.  A route's name pins its station to the route's port, and a
pinned station does not move when a frame that claims to be from it
comes from elsewhere.  A learned station is forgotten after an hour of
silence, and a channel remembers at most 1024.  A route's name is an
AX.25 address or a callsign, so it pins AX.25 stations only; ARNGLL
stations are always learned.

What is new is that a frame from one address of the channel may go to
another.  Two stations at different hosts can then reach each other
through this station's axinetd with no digipeater between them, as two
hosts on an Ethernet reach each other through a switch.
`axinetd-config.md` says today that axinetd is a modem with several
stations on its channel and not a repeater.  It stays a modem to
packetd, and it still marks no frame as repeated, but the sentence that
a frame from one address is not sent on to the others is no longer
true.

### Answers

When the switch sends on a frame that asks for an answer, it remembers
the port the frame arrived on, under the checksum by which the answer
will name the frame.  An acknowledgment with that checksum goes to that
port, and the entry is then forgotten.  An entry that is not used is
forgotten after the time packetd waits for an acknowledgment, and the
switch keeps a bounded number of them, forgetting the oldest to make
room.  An acknowledgment that matches no entry is not sent.

The checksum is sixteen bits, so two frames that wait at the same time
can have the same one.  The later replaces the earlier, and the
acknowledgment goes to the later frame's port.  On a radio channel every
station hears every acknowledgment and matches it against what it
waits for by the same checksum, so the protocol already accepts this.

A relay changes a frame's direction bit, and with it the frame's
checksum.  The switch changes nothing, so the checksum it remembers is
the checksum of the frame as every station on the path saw it.

### Groups

The `broadcast` line of a channel names the AX.25 destinations whose UI
frames every station should hear.  ARNGLL says in its addresses which
of them are groups: the broadcast address `FFFF` and the two multicast
ranges.  They are not written as callsigns, and `"FFFF"` on the line
would be a callsign.  So the line takes a property:

```kdl
channel "inet" {
    broadcast "NODES" "QST" arngll=#true
    route "kw1u" udp "udp0" "kw1u.net" 10093
}
```

With `arngll=#true`, an ARNGLL frame to the broadcast address or to a
multicast address goes to every other port.  Without it such a frame is
not sent, as a NODES broadcast is not sent on a channel whose line does
not name NODES.  The multicast addresses are included because IPv6 over
ARNGLL finds its neighbors with them.

## The spanning tree

Once a switch sends frames from one port to another, two switches with
two ways between them send a group frame around forever: neither AX.25
nor ARNGLL counts the hops a frame has made.  A host that does not
forward, which is every program on these channels except another
axinetd, cannot be part of a loop.  So the tree is a matter between
switches, and it is kept by the algorithm Ethernet bridges use
(IEEE 802.1D).  The rules below are that algorithm in this document's
words.  The standard's text was not read for this draft, and nothing
here is quoted from it.

Each switch has an identity, and the switch with the least identity is
the root of the tree.  Each switch says in a hello, on every port, what
it believes: who the root is, how many switches lie between it and the
root, who it is, and which of its ports the hello left by.  A switch
that hears a hello on a port keeps the best one heard there.  From what
it has kept it finds the root, which is the least identity it has heard
of or its own, and its root port, which is the port with the best hello
toward that root.  On every other port it compares what it would say
with what it heard: if its own hello is the better, or it has heard
none, the port is its to serve.  A port that is neither the root port
nor its to serve is blocked.  A blocked port carries hellos and nothing
else, in either direction, and nothing is learned from it.

Between two switches there is one link, and exactly one end of a link
that is not in the tree blocks it.  The port the hello left by settles
the choice when two switches have two links between them.

A port on which no hello has ever been heard is a leaf, and a leaf is
never blocked.

### Failing closed

Three rules keep the tree from failing open.

A port takes part in sending frames between ports only after it has
been known for two hello times.  Until then it carries hellos, and it
carries frames to and from packetd, but nothing from another port goes
out by it and nothing that arrives on it goes to another port.  This
station's own traffic therefore starts at once, and a loop cannot form
through a port that has not yet had the time to say what it is.

A port on which a hello has been heard is a switch's port from then on.
If its hellos stop, the port is blocked; it does not become a leaf
again.  A lost datagram can therefore close a path and cannot open a
loop.  The port serves again when a hello is heard.

A switch that has no identity does not send between ports at all.  It
handles frames as axinetd does today, between packetd and each port,
and takes no part in a tree.

### Hellos

A hello has to pass through hosts that know nothing of it.  On these
channels a UI frame to an address no station has is already familiar,
because a NODES broadcast is one.  A hello is therefore an AX.25 UI
frame to the address `SWITCH`, from the switch's identity, and it is
the same frame on a channel that carries ARNGLL.  axinetd takes a hello
that arrives and gives it neither to packetd nor to another port.

The identity is an AX.25 address, which axinetd does not otherwise
have, so the file names it:

```kdl
switch "kz2x-10"
```

Identities are compared as addresses are sorted, callsign first and
then SSID.  A hello is sent on a port when the port becomes known, in
answer to the first hello heard on it, and once a minute after that.  A
hello that is not renewed is forgotten after three minutes.  A minute
is long for a bridge and short for this network: the peers that are not
switches see one small frame a minute, and a path that fails is
replaced in three.

## What packetd sees

Nothing new.  A channel is a channel.  An ARNGLL frame on a port of
axinetd's is sent where it was refused, or refused with `no_route` when
its station has not been heard.

## Models and tests

The switch is modeled before it is built, as NET/ROM and ROSE routing
are.  A model `axinetd_switch.tla` in `docs/packetd/formal/` has a few
switches joined in a triangle, a station or two behind each, hellos
that can be lost, and frames of the three kinds.  It checks that:

- once hellos have been exchanged, the ports that are not blocked form
  a tree that reaches every switch;
- a group frame reaches each station at most once, and reaches every
  station that the tree connects;
- no frame is sent on without end;
- a frame for one station is delivered to that station's host and to
  no other;
- an answer goes to the host the answered frame came from and to no
  other;
- a lost hello never unblocks a port.

Its seeded faults are a switch that never blocks, one that lets a
silent port become a leaf again, one that learns from a blocked port,
one that sends a frame for an unheard station to every port, and one
that sends back to the port a frame arrived on.  Each has to violate
the property it is seeded against.

The tests of the table are worked examples of the same rules, with the
protocol's reading of a frame tested apart from the switch.

## What this deletes

- The refusal of a frame that is not AX.25, and the reason
  `NotSent::NotAx25`.
- The parsing of an AX.25 path inside the table of routes.  The table
  is keyed by a station of either protocol, and each protocol's reading
  of a frame is outside it.
- The separate path by which a received frame is learned from and then
  given to packetd.  A frame from a host and a frame from packetd enter
  the switch the same way.
- In `axinetd-config.md`: that a frame which is not AX.25 is refused,
  and that a frame received from one address is not sent on to the
  others.

## Stages

1. The model.
2. The switch as one mechanism for AX.25, with packetd as a port:
   today's behavior, and no sending between ports yet.
3. ARNGLL's reading of a frame, answers, and `arngll=#true` on the
   `broadcast` line.  ARNGLL then runs over axinetd.
4. The `switch` line, hellos and the tree, and with them sending
   between ports.

## Open points

1. Whether a frame for a station nobody has heard should go nowhere, as
   written, or to every port as on an Ethernet.  The draft chooses the
   first because of what happened when everything went to every peer.
2. Whether sending between ports should wait for the `switch` line, as
   written, or be what axinetd always does, with the identity taken
   from somewhere else.
3. The hello: a UI frame to `SWITCH` once a minute.  The address, the
   period and whether an operator should be able to choose the root
   (a priority before the address) are all open.
4. The spelling `arngll=#true`, and whether multicast belongs with it.
5. Whether a route's name should be able to pin an ARNGLL station.  The
   draft says no: a route names an AX.25 address, and an ARNGLL address
   is not one.
6. Whether the switch should also send AX.25 frames between ports, as
   written, or only ARNGLL's.  The draft treats the protocols alike.
