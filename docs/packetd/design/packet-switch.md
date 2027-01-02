# packetd's switch: frames between switched ports

This is a design for the owner to edit and approve.  All five of its
stages are built: the IP modem's part, the model, the switching of
ARNGLL and AX.25 frames in packetd, and the spanning tree, which is off
unless the operator turns it on.

## The problem

packetd's switch is where the station's ports meet.  The network layers,
NET/ROM, ROSE and FlexNet, carry data from a link on one port to a link
on another.  Below them, something has to carry a frame from one port to
another.  An AX.25 frame can name the digipeaters it goes through, but
its path does not say on which of a digipeater's channels the next
station is.

An ARNGLL frame has less.  ARNGLL is a link layer.  It is not routed,
and its frame has a destination, a source and at most one relay, which
is a station that repeats the frame once on the channel it heard it on.
So without a switch, two ARNGLL stations on different channels of this
station, one on a VHF port and one on a UHF port, cannot reach each other
through it.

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

Every port is on a switch, and the switch is the only way a frame gets
from one port to another or is repeated on the port that heard it.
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

A port that names no switch is on a switch of its own, which has no name
and which no other port can join.  The rules below need no exception for
it.  A frame that is not this station's to repeat or relay goes to every
other port of its switch, and there is none, so it goes nowhere.  A frame
that this station digipeats leaves by the port its next station was last
heard on, or by every port of the switch when that station has not been
heard, and either way that is the one port.  The switch keeps its table
of where stations were heard there too, though the table decides nothing,
so that there is one path through the code.

A port may name a switch that no other port names, and its switch then
behaves in the same way.  Two ports that are to repeat for each other name
one switch.  That joins them for the frames that are not digipeated as
well, and there is no way to ask for the one without the other.

packetd refuses at start a switch whose ports have different ARNGLL
`netid`s.  A frame is tested against the network of the port it arrived
on and is then sent on without another test, so the ports of a switch are
on one network.

A port block may name stations that are always at that port:

```kdl
port "uhf" {
    switch "lan"
    bind "K1MAL-7" "W1AW"
}
```

A bound station is in the switch's table from the start.  It is never
forgotten, a frame from it heard on another port does not move it, and it
does not count toward the most stations the switch remembers.  A frame
whose next station is bound leaves by that port and by no other, so it is
not sent to every port while the station is silent.  When the spanning
tree has blocked the port, such a frame goes nowhere.  A station that is
neither bound nor heard is still sent to on every port until it is heard.

An address is written as it is for a `key`'s `peer`, and stands for the
AX.25 address and for the ARNGLL address of the same text.  Text that is
an ARNGLL address and not an AX.25 one, such as `KZ2X/P`, stands for the
ARNGLL address alone.  A station is bound on one port of a switch, and
packetd refuses a file that binds it on two.  On a port that shares its
switch with no other, `bind` changes nothing, because every frame leaves
by that port already.

A switch may have a block of its own for the spanning tree:

```kdl
switch "lan" {
    spanning_tree #true
    priority 128
}
```

`spanning_tree` turns the tree on.  It is off unless the operator sets
it, as the owner asked on 30 December 2026, and a switch with the tree
off sends no hellos, takes none and blocks no port.  `priority` takes
part in choosing the root; its default is the one shown, and it means
nothing with the tree off.  Both are described under "The spanning
tree".

### What it learns

A station is an ARNGLL address.  From every ARNGLL frame it hears on a
switched port, the switch learns that the station that put the frame on
the channel is at that port: the relay when the direction bit says the
relay sent it, otherwise the source, and for an acknowledgment the
station that acknowledges.  A learned station is forgotten after an hour
of silence, and a switch remembers at most 1024.  A switch whose
spanning tree is on forgets sooner, for the reason given under "After
the tree changes".  A frame that is not of the port's network teaches
nothing and is not sent on, as a relay sends none on.  An acknowledgment
carries no network number, so this does not apply to it.

The switch learns less from a frame than the modem does.  The modem
learns every station that has handled a frame, because all of them are
behind the Internet address the frame came from.  A switch cannot,
because a frame may have crossed it already: a station on one port sends
through a relay on the other, the switch sends the frame on, and the
relay's copy comes back to the switch from the relay's port with the
source's address still in it.  The source is not at that port.  Only the
station that sent the copy is.

### Where a frame goes

A frame heard on a switched port that is not for this station, and is
not this station's to relay, goes to the first of these that applies.

1. A frame for the broadcast address or a multicast address goes to
   every other port of the switch.  The station also takes it for
   itself.
2. An acknowledgment goes to the port on which the frame it answers
   arrived.
3. A frame for one station that the switch has heard goes to the port
   the station was last heard on, when that is another port.  One for a
   station that a port binds goes to that port, wherever it was heard.
4. A frame for one station that the switch has not heard and no port
   binds goes to every other port of the switch.

The station a frame is for is its next station, as in the table under
"What the modem keeps".  A frame on its way to a relay is therefore for
the relay, even when its destination is a group or this station, and it
goes to the port the relay is at and not to every port.  The relay's copy
is for the destination, and the switch sends that on in its turn.  This
station's addresses on a port are its own there and those that clients
have bound there, and a frame for either is not sent on.

A frame is never sent back to the port it arrived on, since the stations
there have heard it.  So a frame for a station last heard on the port
the frame arrived on goes nowhere, and so does an acknowledgment that
answers no frame the switch remembers.

The fourth rule is an Ethernet switch's, and the owner chose it on
30 December 2026 over a draft that sent such a frame nowhere.  It costs
air time on each port until the station answers.  The first frame the
station sends, which may be the answer, teaches every switch that hears
it where the station is.  It also means that a request for a beacon,
which packetd addresses to a station whose counter it does not know,
crosses a switch before anything from that station has been heard.

A frame longer than the other port carries is dropped and counted.  What
a port carries is what it carries for a client: the payload may be as
long as the port's largest ARNGLL packet, which the framing of the
port's default mode does not bound, and less when a beacon heard there
announced a smaller PHY-MTU.  A beacon's PHY-MTU is what a sender has to
go by.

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
the time packetd waits for an acknowledgment, and the switch keeps at
most 1024 of them.  That time is what packetd waits when the
acknowledgment has to come back through a relay, since here too the
frame crosses a second channel: 18 seconds with the defaults of the
`arngll` block, and the longest among the switch's ports when they
differ.  An acknowledgment that matches no entry is not sent on.  packetd
keeps the same kind of memory for the frames it relays and the frames it
sends.

The switch may hear one frame twice, from its source on one port and from
its relay on another, and the same acknowledgment answers both.  The
entry stays with the port the frame arrived on first, because that is
where the source is.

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
is, so the switch carries AX.25 frames by the same rules.  That is
stage 4, which the owner asked for on 30 December 2026.

Nothing in the rules above is ARNGLL's alone.  A station is then an
address of either protocol, as it already is in the modem's table, and
the table under "What the modem keeps" says for each protocol which
station is next.  The switch learns the station that put the frame on
the channel, which for AX.25 is the last digipeater that has repeated
it, or the source when none has.  So it knows on which port each AX.25
station was last heard, and it sends the frame toward the next station,
which is the first digipeater that has not repeated the frame, or the
destination.

AX.25 has no group addresses, and the fourth rule makes one unnecessary.
A UI frame to `NODES`, `QST` or `APRS` is for an address that no station
sends from, so the switch never hears it and the frame goes to every
other port.

Digipeating follows from this, on one port and across ports.  packetd
marks its own hop as repeated, and the frame then has a next station like
any other frame: it leaves by the port that station was last heard on,
which may be the port the frame arrived on, since the repeated frame is a
new one that the stations there have not heard.  When the next station
has not been heard it leaves by every port of the switch.  A frame whose
destination, once its path is done, is an address of ours on the port has
arrived and is not repeated.

A UI frame that the port repeats by an n-N alias or by preemption is
digipeated too, and leaves in the same way.  When the port would repeat a
frame so but has already repeated a copy of it, the copy is not sent on
either.  When the port's `digipeat` setting does not let it repeat a frame
through one of its addresses, the frame goes nowhere.

A frame whose next station is an address of ours on the port it arrived
on is taken and not sent on.  A port repeats a frame only through an
address it holds, and answers a call only to an address it holds or a
client has bound there.  An address this station holds only on another
port of the switch is not learned, because the station does not hear
itself, so a frame for it is sent on to the other ports and nothing
answers it there.  A caller reaches a service only on a port that serves
it, and a client that binds an address without naming a port serves it on
every port.  This is so of a digipeater's address as well as of a
destination.  A station that gives each port a different address, and is
to repeat or answer for both on either port, gives both ports both
addresses.  Once the port has marked a hop of its own, though, it marks
the hops of this station that follow it, whichever port they belong to,
because nobody else would.

The addresses of ours on a port are the port's own and its digipeat
aliases, those of the network layers on it, the FlexNet node's range, and
those that clients have bound there.  A client that binds an address such
as `QST` on a port therefore keeps frames for it from crossing.  A frame
for a link this station has on the port is also for this station, though
the link be placed for an operator from an address that is not ours.

An n-N alias that a digipeater has marked as repeated names no station.
The switch learns the last hop marked that is not such an alias, and
nothing when only aliases are marked.

The length of an AX.25 frame is that of its information field, held
against the other port's `max_frame_size` in its default mode.  A frame
does not say whether its link counts modulo 8 or modulo 128, so the
control field of any but a UI frame is taken to be two octets, and one
octet too many may pass on a link that counts modulo 8.

One thing is AX.25's own.  A link reckons its first T1 for one channel,
while a frame across the switch crosses two.  Nothing is done about it:
the smoothed round trip corrects T1 once an exchange has been timed.

### What a link settled

A link to a station whose version is not named, and of which the switch
remembers nothing, opens as `auto` does: an XID first, then a SABM or
SABME as the answer says, or the tentative SABME when nothing answers,
and an XID on the link where the first settled nothing
(ax25-netrom-architecture.md, "Interop Strategy").  That is right for a
station nobody knows, and it costs time with most of them.  Linux answers
no XID, so a link to it waits out two before the SABME and two more
after.  Direwolf waits out two.  A TNC that ignores a SABME gets its SABM
only after N2 of them have gone unanswered.  If nothing remembered what
the last link found, the next one to the same station would pay all of it
again.  The owner asked on 30 December 2026 for the switch to keep what a
connection negotiated "until the entry expired; that way, repeated calls
to the same node wouldn't have to negotiate every time."

The switch already keeps each station with the port it was last heard
on.  Beside that table, and keyed by station in the same way, it keeps
how the station's last negotiated link opened, as one of the values a
`peers` line can give:

| The link opened by | Remembered as |
| --- | --- |
| an XID that the station answered before the connection | `v22` |
| a SABME, after which the station answered an XID on the link | `v22-` |
| a SABME, after which it answered no XID on the link | `v20+` |
| a SABM, because it refused or ignored the SABME | `v20` |

A station that answers the XID on the link with an FRMR has answered none
and is `v20+`.  One that refuses the XID before the connection with FRMR
in both orders, or answers it with one that cannot be read, is sent a SABM
with no SABME before it, and is `v20` once it answers that.

The link itself says what it found (`Lesson` in
`packetd/protocol/src/ax25/state.rs`), at the point where the question is
settled: when the link comes up, or when the XID on it has been answered
or given up on.  A link that ends before then teaches nothing, and
neither does one that a DAMA master keeps from asking.  The table is in
`Ports` (`packetd/protocol/src/switched.rs`), so each switch has its own,
and a port that is in no named switch is one by itself.

The next link placed to the station opens with what a `peers` line of that
value would send, so it goes straight to what worked.  The remembered
value is only another source for a choice the link already makes.  A
`peers` line still comes first, then the `version` of a FlexNet range,
then what the switch remembers, and `auto` when it remembers nothing.  A
caller that asks for version 2.0 has a SABM sent whatever these say, and
one that asks for version 2.2 of a station remembered as `v20` has it
asked afresh.  What a link opened from a remembered value runs with,
before any XID agrees otherwise, is what `auto` would have come to by the
same frame.

What one end can remember is how the other answers.  What an XID agreed,
the window, the longest I field and the kind of reject, binds both ends,
and the other end does not know that this one remembers.  A station
remembered as `v22` or `v22-` is therefore still asked its XID, once and
in the place where it answers, and the values come from that exchange.
The time saved is that of the questions nobody answers.

What is remembered has a time of its own, which the owner settled on
30 December 2026: "the metadata would be cached beside the entry and
timed out separately.  If it exists, great; if it doesn't, it is
rebuilt.  The normal timeouts would prevent it from being reused
indefinitely."  The time runs from the link that negotiated, and a link
that opened from the remembered value does not start it again.  So the
value is used for that long however often the station is heard, and the
first link after it has run out opens as `auto` and remembers afresh.
The time is an hour unless the operator sets another, which the owner
asked for the same day: "Make it configurable, default an hour."
`remember_link` in the `node` block sets it:

```kdl
node {
    remember_link "1h"
}
```

It is one time for the station and not one for each switch, because a
port that names no switch is on a switch that has no block to hold a
key.  With a time of 0 nothing is remembered.

The value also goes whenever the switch forgets which port the station
is on, which the owner settled the same day: "It should be discarded if
the station's port is discarded."  That happens
when the station has been silent for the forgetting time, sooner in a
switch whose tree is on, and when the table is full and the station is
the one heard longest ago.  So a value lasts until its time is up or its
station is forgotten, whichever comes first.  A station that a `bind`
line fixes to a port is never forgotten, and what is remembered of it
goes only when its time is up.  The same is true of a station that is
heard only through a digipeater, because the switch keeps the port of the
station that transmitted, which is the digipeater.

A remembered value can be wrong before its time is up: the station has
new software, or another station now has the address.  The link then
fails where the value put it, and falls back from there exactly as a
link under `auto` would, and what it settles replaces the value without
starting its time again.  If the value has gone in the meantime, the
correction is not kept.  A station remembered as `v20` that has since
learned SABME still takes a SABM, so that one is corrected only when the
value runs out, and the same is true of one remembered as `v20+` that has
since learned to answer an XID.

A link that the station places to this one teaches too, which the owner
settled on 30 December 2026.  A station that sends an XID command with
no link up negotiates before the connection, and is remembered as `v22`.
A station that sends a SABME with no XID before it takes a SABME, and is
remembered as `v22-`: the next link placed to it opens with a SABME and
asks its XID on the link, and if that goes unanswered the value becomes
`v20+`.  A station that sends a SABM teaches nothing, because a station
may call with a SABM and still take a SABME, and LinBPQ sends its SABM
after an XID of its own.  What a call from the station teaches is kept
only when nothing is remembered of it, since a link this station placed
has found out more, and it starts the time as a negotiated link does.

A link to or from a station whose version is named teaches nothing.

`packetctl neighbors` shows the remembered value beside the station on
each port, which it reads with `NeighborStat`.  That lists the stations
whose frames the port has heard directly and the configured neighbors, so
a station that is reached only through a digipeater, and is not
configured, is not listed though its value is kept.

Nothing is written to disk.  A packetd that restarts asks every station
afresh.

### The spanning tree

The switches of this section are different stations.  One station's
switch cannot make a loop by itself: it hears no hellos, and all its
ports carry traffic.  The tree is for the day a second station
in range switches too, which is why it is off unless the operator turns
it on.  With it off, two stations that switch between the same two
channels send a group frame around forever.

Two stations that each switch between the same two channels send a
group frame around forever, because ARNGLL does not count the hops a
frame has made.  A station that does not switch cannot be part of a
loop.  So the tree is a matter between switches, and it is kept by the
algorithm Ethernet bridges use (IEEE 802.1D).  The rules below are that
algorithm in this document's words, with what the model showed it needs
here.  The standard's text was not read for this draft, and nothing here
is quoted from it.

A hello is a short frame that each switch sends on every switched port
once a minute.  That minute is the hello time.  A hello is how switches
find each other and agree on the tree.  It is an ARNGLL frame to the
broadcast address that a switch takes and does not send on.  An Ethernet
bridge says hello every two seconds, which is far too often at 1200
baud; at one minute a port waits about five minutes before it carries
other stations' frames, and the tree mends in about as long.  Each
switch counts the others' silence and its own wait in hello times, and
the hello time is the same for every switch, because switches that
counted differently could close a loop while one of them had not yet
heard the root.

Each switch has an identity, which is its `priority` and then the
station's ARNGLL address, and the switch with the least identity is the
root of the tree.  The priority is a number from 0 to 255, and 128
unless the operator says otherwise.  With every priority left alone the
root is the switch with the least address, which is an accident of
callsigns; the tree is shortest when the root is the switch in the
middle of the network, and its operator gives it a lower priority.
Addresses are compared as the numbers that their eight octets make when
they are sent, in which letters come before digits.

So the hellos settle which switch is the root: the one with the least
priority, and among those with the same priority the one with the least
address.  Nothing about that is open.

Each switch
says in its hello what it believes: who the root is, how many switches
lie between it and the root, who it is, and which of its ports the hello
left by.  From the hellos its ports keep, a switch finds the root, which
is the least identity it has heard of or its own, and its root port,
which is the port with the best hello toward that root.  Two ports that
hear the same hello are equally good, and the one with the lesser number
is then the root port.  On every other
port it compares what it would say with what it heard: if its own hello
is the better, or it has heard none, the channel is its to serve.  A
port that is the root port or the switch's to serve is open, and any
other is blocked.  A blocked port carries hellos and this station's own
frames, and nothing is sent on to it or from it.  That holds for every
frame the switch would send on: an AX.25 frame that this station
digipeats is one of them, and an acknowledgment whose way back is a port
that no longer takes part goes nowhere.

A hello heard is for the tree only.  The switch learns no station from
it, and one of another network is neither taken nor sent on.  packetd
logs a line when a port is blocked, opens or begins to take part, and
when the root changes.

A radio channel is one port of a switch.  The owner's words: the ARNGLL
specification "defines how it behaves in a single shared medium; we may
think of that as analogous to an Ethernet collision domain; ie, a single
switch port."  A shared segment is the case the algorithm was made for:
of the switches on one channel, one serves it.

The model found five rules that the tree needs beyond these, and a
draft of this section had two of them wrong.

Which hello a port keeps.  A port keeps the hello it hears when it
keeps none, when the hello is better than the one it keeps, and when it
is from the switch whose hello it keeps.  The third case matters when a
switch has worse news than before, as when its root has stopped: a port
that kept only the best hello it ever heard would believe in the stopped
root for good.  A port forgets the hello it keeps when the port of the switch
that sent it has been silent for some hello times.  Other hellos heard
meanwhile do not make up for that: of three switches on one channel, two
hear the third stop while they still hear each other.  A hello that is
heard and not kept is not remembered, so when a port has forgotten the
one it kept, it keeps the next it hears.

How far a root may be.  When a root stops, the switches that are left
each still hear the others speak of it, and each says it is one switch
further from the root than its neighbor said.  The number rises without
end unless it has a ceiling.  So a hello that says the root is at the
ceiling or beyond is kept and not believed: it counts for nothing when
the switch finds its root.  The ceiling is a number of switches no path
in a real network reaches.

The wait.  A port sends frames on only after it has been open for a
wait.  Until then it carries hellos and this station's own frames, so
the station's own traffic starts at once.  The wait is two hello times,
and one more for each hello in a row that may be lost, and one more for
each hello time a frame may spend waiting for a channel.  The second
term keeps a loop from closing while two switches have not yet heard
each other.  The third keeps a frame that was sent on before the tree
changed from arriving after it and being sent on again by the new tree.
The hello time in which the port opens is not a whole one and is not
counted.

A port that opens waits again.  The wait starts over whenever a port is
blocked, so a port that was blocked and opens because its hellos stopped
waits as a port that has just come up does.  A draft had a separate
rule, that a port on which the hellos stop stays blocked until one is
heard.  With the wait starting over, the model holds without it, so it
is gone.

How long a frame is held.  The third term of the wait is a promise the
switch has to keep: it drops, and counts, a frame that has waited for a
channel longer than that many hello times.  The frame waits in two
places, first in packetd and then in the port's modem, and one limit
covers both.  packetd drops a frame whose time has passed before the
modem has it.  When packetd gives the frame to the modem, it says how much
of the time is left (`longest_wait_ns` in `TransmitRequest`), and the modem
drops the frame if it has not begun to send it by then.  What is handed
over is a length of time and not a time of day, because the two are
separate processes and neither can read the other's clock.  A hello is
held to its own limit, the moment the next one is due, in the same way.
Every other frame is handed over without a limit.

The modem counts from when it takes the request, so the time that the
request spends between the two processes is not counted.  A frame whose
transmission has begun is sent to its end.

The modem answers that it dropped a frame for this reason (`too_late` in
`TransmitResponse`), and packetd counts the frame for `modem_too_late`,
beside `switched_too_late` and `hello_too_late`, its reasons for the frames
that it dropped itself.

The numbers.  The rules above leave four numbers to choose.  They are
fixed in the code and are not keys.  Two hellos in a row may be lost,
and a frame may wait one hello time for a channel, so the wait is five
hello times, which is five minutes.
A port forgets the hello it kept after three hello times of silence,
which is one more than may be lost.  A hello that says eight switches or
more lie between its sender and the root is not believed.  By these
numbers the tree mends about eight minutes after a switch that is not
the root stops, and up to about fifteen after the root does, because the
others first count up to the ceiling.  The model's runs use smaller
numbers that stand in the same relation.

After the tree changes.  What a switch has learned belongs to the tree
it was learned on.  In the model's triangle, switch 1 hears the station
of channel c through switch 2 and learns that the station is at its
port toward 2.  When 2 stops, the tree mends through switch 3, and 1
still sends a frame for that station toward 2, where nothing sends it on
any more.  The frame does not arrive until the station sends something
or 1 forgets it, and with an hour's memory that may be an hour.  An
Ethernet bridge has the same trouble, and shortens its memory when the
tree changes, which it learns from a notice the bridges pass along.
Here the memory is short whenever the tree is on: a switch whose tree is
on forgets a station when the wait has passed since it last heard it.
That needs no notice and adds nothing to the hello.  It costs air time:
a frame for a station that has been silent for five minutes goes to
every other port, as a frame for an unheard station does.  So once the
tree has settled again, a station that stays silent is reached after
one more wait at the latest, and a station that sends anything is found
at once.

A hello that does not go out.  A port's hello may not go out: the modem
refuses it, or the channel is busy until the next hello is due, and
packetd or the modem then drops the old one.  To the other switches that
is a hello lost.  A port that has not said its hello for three hello
times in a row, which is as many as make the others forget it, starts
its wait over as a port that has just come up does, and goes on starting
over for as long as its hellos do not go out.  So a port that cannot say
hellos never sends frames on, and a switch that hears the others and is
not heard does not close a loop.  The model has every running switch say
every hello; this rule holds the code to that.

A hello has gone out when the port's modem answers that it sent it, and
one that is answered after the next is due counts as not said.  When a
hello time ends, the switch first counts the silence and the wait of
each port, and then says the next hello, which carries what it believes
after counting.

A switch whose tree is off.  Such a switch takes no hello.  To it a
hello is a frame for the broadcast address, and it sends the hello on as
it does any other.  The switches around it whose tree is on then hear
each other through it as if its ports were one channel, and a loop that
passes through it and through one of them is cut by one of them.  A
switch may hear its own hello that way, on another of its ports, and it
may also when two of its ports are on one channel.  It treats that hello
as any other.  The number of the port a hello left by is the last thing
compared, so of two ports of one switch that hear each other, the one
with the lesser number serves and the other is blocked.  A port that
hears the very hello it sent is blocked too, since what it sends comes
back to it.  Because one switch may be heard from two of its ports, a
port keeps a newer hello in place of the one it keeps when both came
from the same port of the same switch, and not merely from the same
switch.

What a hello looks like on the air.  A hello is an ARNGLL MAC command
frame for the broadcast address, from the station's ARNGLL address, on
the port's network, and it asks for no acknowledgment.  The
specification numbers its MAC commands from 1 and has three.  The hello
takes 128, which is ours and is in no specification.  After the command
octet come these, each with its most significant octet first:

| Octets | What it says |
|---:|---|
| 1 | The root's priority |
| 8 | The root's ARNGLL address, at its full length |
| 1 | How many switches lie between the sender and the root |
| 1 | The sender's priority |
| 2 | The number of the port the hello left by |

A frame with that command and any other length is not a hello, and a
switch whose tree is on drops it.  A station that is not a switch drops
the frame, as it drops any MAC command it does not know.  On a port with
security a hello is sealed and opened as the port's other frames for the
broadcast address are, so the switches of one tree hold the network's
key; a hello that a switch cannot open is to it a frame for the
broadcast address like any other.  A hello whose counter was used
before, or whose sender's counter the switch does not know, is neither
taken nor sent on.  In the second case the switch asks the sender for a
beacon, as it does for any secured frame, and takes the sender's next
hello.

A switch whose tree is on needs an ARNGLL address for its identity.  The
station's addresses are not in packetd's configuration; a client gives
them with `Control.Configure`.  So packetd refuses a station identity
with no ARNGLL address when a switch has `spanning_tree` on.  Until the
station has one, such a switch says no hello and none of its ports takes
part.  When the address changes the switch is another switch to the
others, and starts its tree over.

### Detecting a loop directly

The owner asked on 30 December 2026 whether a switch could "just use a
random nonce" instead of the tree, and then chose the tree, because it
is already modeled.  This section records the other way, which is not
built and not modeled.

Each switch sends a probe on every switched port at an interval of its
own choosing.  A probe is a frame to the broadcast address that carries
a random number.  Other switches send a probe on as they send on any
group frame, and each remembers the numbers it has sent on so that it
sends none on twice.  A switch that hears its own number on a port
other than the one it sent it from knows that a loop passes through
those two ports.

The root, the priority, the count of switches to the root and its
ceiling, the rule for which hello a port keeps, and the hello time that
every switch has to share all go.  Each switch counts in its own time
only.

Working it through by hand shows three things it still needs.

Who blocks.  Every switch on a loop hears its own probe come back.  If
each of them blocked a port, the loop would be cut in several places and
its channels cut off from one another.  So a probe also carries the
greatest of the ports it has passed, a port being a switch's address
and the number of its port, and each switch that sends it on raises
that to its own two ports when they are greater.  The switch whose
probe comes back blocks only when a port of its own is the greatest on
the loop.  One port of each loop is blocked, and always the same one.

A number for each port.  If a switch sent the same number from all its
ports, the copies would meet at a switch in the middle and the second
would be dropped as already sent on, so nothing would come back.

Starting and opening again.  A port that comes up sends probes and
passes those of others, and carries no other station's frames until a
few of its own probes have shown no loop in which it is the greatest.
A blocked port goes on sending probes, and starts again in that way
when a few in a row have not come back.  "A few" has to be more than
the probes that may be lost in a row, and has to cover a frame that is
still waiting for a channel, as the wait of the tree does.

It costs more air time than the tree in a large network.  A hello is
heard by the switches on one channel.  A probe crosses every channel,
so each channel carries one probe in each interval for every switched
port in the whole network.

## What a client sees

Nothing new.  A frame for this station is taken and not sent on, and a
client's ARNGLL packet is sent on the port the client names.

## Models and tests

Each part is modeled before it is built, as NET/ROM and ROSE routing
are.  The model `arngll_switch.tla` in `docs/packetd/formal/` has three
switches joined in a triangle of channels and a station on each channel.
Hellos can be lost, a switch can stop and start again, a frame can wait
for a channel, and the stations send frames to the group and frames to
one station that ask for an acknowledgment.  It has no relay and no
digipeater, so every frame in it comes from its source.  It checks that:

- the ports that send frames on never close a loop (`NoLoop`);
- once every running switch has waited and keeps what the others now
  say, those ports join every channel in a tree (`Tree`), and that
  state is reached again whatever stops (`Settles`);
- no frame is sent more than once on a channel, so no station hears it
  twice and none goes around (`Once`);
- an acknowledgment is sent only on channels its frame crossed
  (`AckOnTheWay`);
- on a settled tree, a group frame crosses every channel, and a frame
  for one station reaches it, whether or not the station has been heard,
  and its acknowledgment comes back (`Reached`);
- the same holds after a switch has stopped, once the tree has been
  settled for as long as a switch remembers a station
  (`arngll_switch_mended.cfg`).

Four configurations seed a fault and expect a property to fail: a port
that sends frames on as soon as it opens again, a port that keeps the
best hello it ever heard, a group frame sent back to the port it arrived
on, and a frame for an unheard station that goes nowhere.  Two more show
what the wait is for: one too short for the hellos that may be lost
closes a loop, and one too short for a frame that is still on its way
sends the frame twice.  A third shows what forgetting is for: with
switches that never forget, a frame sent after a switch has stopped and
the tree has mended goes the old way and does not arrive
(`arngll_switch_never_forgets.cfg`).

The model's instances of the wait are these.  With one hello lost, a
wait of two hello times closes a loop and three holds; with two lost,
four holds.  With a frame held one hello time on each channel and no
hello lost, three sends a frame twice and four holds.  Lost hellos and
held frames together have not been run.

What this station does with an AX.25 frame that names it as a digipeater
is in `digipeat.tla`, the model of one heard frame.  That model has the
switch's answer and not its table: the ports of the hearing port's switch
that take part, and the port where the switch has the frame's next
station, heard or bound.  It checks that a port begins to repeat a frame
only at a hop it holds itself (`BeginsAtItsOwnHop`); that the station
answers a frame only at an address answered on the port that heard it
(`DeliveredExactly`); and that a repeated frame leaves by the port where
its next station is known, by every port that takes part when the station
is not known, and by none when the hearing port or the known one takes no
part (`SentWhereTheSwitchSays`).  Four configurations seed a fault each: a
port that repeats at a hop only another port holds, a station that
answers at an address of another port, a frame sent back on the port
that heard it whatever the switch knows, and a frame sent on a port that
takes no part.

The code is tested as the model is stepped.  Three packetd stations in a
row, joined through channels of the IP modem, show AX.25 and ARNGLL
frames crossing the switch of the station in the middle.  That is the use
the modem's ARNGLL table is for.

One live test turns the tree on.  Two stations each switch between the
same two channels, a third station is on one channel and a fourth on the
other.  One switch has the lower `priority` and is the root.  The test
waits until the switches' logs say that the root's two ports and the
other switch's first port take part and that the other's second port is
blocked.  That is the wait of five hello times, so the test runs for a
little over five minutes.  A packet for all stations that the third
station sends before then is not sent on.  One sent afterward is heard
once by the fourth station: the root sends it on, and the other switch
hears it on both of its ports and sends nothing.  A packet from the
fourth station comes back the same way.

## Stages

1. The modem's table keyed by a station of either protocol, and
   `arngll=#true`.  This stage is built, and ARNGLL can be tested over
   the modem.
2. The model.  This stage is built.
3. Switched ports, learning, where a frame goes and acknowledgments,
   for ARNGLL frames.  This stage is built.
4. AX.25 frames across the switch.  This stage is built.
5. The spanning tree, off unless the operator turns it on.  This stage is
   built.

## Open points

1. Four things under "The spanning tree" were chosen on 30 December 2026
   in the owner's absence, and are the owner's to change: the numbers,
   the shorter memory of a switch whose tree is on, the rule for a hello
   that does not go out, and the hello's layout with its command number.
2. The model has no switch whose tree is off, no switch that hears its
   own hello, no hello that does not go out, and no security.  What the
   document says of those was worked through by hand.
3. The model counts the hellos that may be lost in all, where the rules
   speak of hellos lost in a row, and its runs use a silence of two
   hello times where the code uses three.
