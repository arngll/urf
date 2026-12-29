# DAMA

On a DAMA channel one station, the master, says who transmits.  It is
how the user accesses of many European nodes work, FlexNet's among
them.  packetd can be a DAMA slave, a station such a master serves, and
cannot be a master.

This document says what a master expects of a slave, what packetd's
slave does, and where the two differ.  It has a model of the part that
was not modeled, the port, and a proposal for the two places where
packetd falls short of it.  **The proposal is not built.**  The last
section says why it may not be worth building.

## Sources

No specification of DAMA is among our references, and this document
quotes none.  What a master and a slave do is taken from two places.

FluxNet (`/home/cross/reference/FluxNet`) implements both roles as the
kernel of FlexNet/32 does, from 27 recorded exchanges with two builds of
it.  Its decision record FD-20 and the two modules named `dama` give the
rules and say which were measured and which inferred.  The facts below
that concern FlexNet/32 are FluxNet's, in our words.

The XNet manual (`docs/packetd/specs/xnet-manual-v138.pdf`, section
4.3.2) gives the four settings of XNet's master.  One of them matters
here: every 30 seconds by default the master stops polling for one
second, the "connect slot", so that a station it does not yet serve can
call it.

What packetd's slave does is described under "DAMA slave" in
[ax25-netrom-architecture.md](ax25-netrom-architecture.md) and, for the
frames of a turn, in [transmit-window.md](transmit-window.md).  It
follows Linux's slave.

## What a master does

A master marks every frame it originates by clearing bit 0x20 of the
SSID octet of the source address, which other stations send set.

It polls one station at a time.  A poll is a command with P set: an I
frame, RR, RNR or REJ, and not a SABM or a DISC.  FlexNet/32 sends data
to a station as a burst of I frames with P on the last, so the burst is
the poll.  After a poll has left, the master sends no other command
until its next pass.  That pass comes 6 ticks of 100 ms later if the
channel stayed quiet, or one tick after an answer with F.  The timer
counts only while the master hears nothing, so a station that has begun
to answer is waited for.

How often a station is polled follows what it has done lately: a
station that sent data is polled on every pass, and an idle one on every
fifth.  XNet has a setting for the shortest time between two polls of an
idle station.

A master's T1 on such a link is long, 90 seconds and more in FlexNet/32.
It starts at a poll and any frame from the station stops it.

## What a slave does

FlexNet/32 as a slave, as FluxNet measured it, treats the whole port as
the slave.  The port is in slave mode while it has a link whose other
end sends marked frames.  In slave mode every frame the port would send
is held, whatever link or station it is for.  A marked command with P to
any link of the port opens the port.  The answer of the polled link goes
first, then what was held, then the I frames the port's links have
ready.  The transmission begins at once, without carrier sense or a
random wait, and the opening ends one tick after its first frame.  A
poll that is not marked opens nothing.  When the last such link is gone
the port stays closed for about two seconds more and then sends by
carrier sense again.

Two smaller things were measured.  A SABM sent in slave mode has P
clear.  A slave that disconnects sends no DISC: it drops the link and
answers the master's later polls with DM.

## What packetd does

A port block says `dama-slave #true`.  Its links run standard AX.25
until a master's frame arrives on one, and from then on that link holds
what it would send until a poll.  A marked poll on one link of the port
is a turn for every link of the port that a master has spoken on.  In a
turn a link sends its answer, then what the master has not acknowledged
from V(A), then new data.  T1 says nothing under a master.  T3 expiring
means the master has stopped polling, and the link ends.  A link that is
being released sends its DISC in a turn and gives up after N2 of them.

The model `docs/packetd/formal/ax25_outbox.tla` checks the frames of a
turn: the answer first, I frames in order from V(A), nothing to a peer
that is busy, and nothing outside a turn.

## The port, as a model

`docs/packetd/formal/dama_port.tla` models when a station's port may
transmit.  It has the master, our station, and a second station the
master serves that we do not hear.  That last point is why such a
channel has a master: carrier sense tells a station nothing about
another that only the master hears.

Frames arise at our port at any time: data for the master, and frames
that belong to no link with it, as a beacon or a frame for a third
station.  While no master speaks to us the port sends by carrier sense.
Once the master accepts our link, everything waits for a turn, and a
turn begins at once.  When the link is gone the port sends by carrier
sense again.

The model checks that under a master we transmit only in our turn
(`OnlyInTurn`), that we therefore never transmit at the same time as the
other station (`NoCollision`), that the port is closed exactly while a
master speaks to us (`GateMatches`), and that everything that arises is
sent, given that the master goes on polling (`AllIsSent`).

Three configurations seed a bug each and are expected to fail.

| Configuration | The bug | What fails |
|---|---|---|
| `dama_port_per_link.cfg` | Only the link to the master waits for a turn. | `NoCollision` |
| `dama_port_backoff.cfg` | A turn's frames wait for the channel like any others. | `NoCollision` |
| `dama_port_no_release.cfg` | The port stays closed when the last link to a master is gone. | `AllIsSent` |

## Where packetd differs

The first two bugs in that table are what packetd does today.

**The hold is the link's, not the port's.**  Only a link that a master
has spoken on waits for a turn.  A beacon, a NODES broadcast, a UI
frame a client sends, a call to another station and a link to a station
that is not the master all go by carrier sense on the same channel.  On
a channel where the other stations cannot be heard, each of them can
land on another station's answer.  A call to the master itself has to go
this way, since no poll can come before the link exists, and XNet's
connect slot is there for it.  Everything else has no such excuse.

**A turn waits for the channel.**  packetd hands a turn's frames to the
modem like any others, and the modem applies carrier sense and
p-persistence to them: with its defaults it keys in each 100 ms slot
with a chance of 63 in 256.  FlexNet/32 polls the next station about
0.7 seconds after a poll if it has heard nothing.  The chance that our
answer has not begun after six slots is about 18 in 100, so about one
turn in five would begin while the master is polling someone else or
that station is answering.  The modem has no way to be told that a
frame goes without the random wait
([channel-access.md](../../timberwolf/design/channel-access.md) leaves
the priority queue out).

The two smaller things differ too, and need no change.  packetd's SABM
has P set, as AX.25 says, and a master answers it.  packetd sends a DISC
in a turn where FlexNet/32 sends none; the master answers it with UA and
the link is gone at both ends either way.

## Proposal

The hold belongs to the port, because the rule is about the channel and
not about one link.  The port has two ways to send: by carrier sense, or
in turns.  It sends in turns exactly while one of its links has a master
on it, which is `GateMatches`.  While it does, every frame handed to it
waits, from links and from everything else alike.  A marked poll opens
it: the polled link's answer, then what waits, in the order it came.
The frames of a turn go to the modem with a mark that says they are sent
as soon as the channel is clear, without the random wait.  When the last
link under a master ends, the port sends what it still holds by carrier
sense.

What a link still does for itself under a master is what only it can
know: T1 says nothing, a poll sends again from V(A), N2 polls without an
acknowledgment end the link, and T3 means the master is gone.  It no
longer holds frames back.  The window's `holding` and the link's
`unheld_frames` should go away, and with them the rule that an empty set
of effects may still owe a turn.  I have not traced every use of them,
so this is what the change aims to delete and not yet a list of what it
does.

The modem's transmit request gains the mark, and its transmit thread
skips the persistence draw for a marked frame while still waiting for
carrier to drop.  That is the priority queue of AX.25 2.2, which
timberwolf left out for want of a use.

The tests of the port follow `dama_port.tla` in the way the link's tests
follow its models: the model's actions are the steps, and its four
properties are checked.

## Whether to build it

DAMA is off unless a port asks for it, and KZ2X does not.  I know of no
DAMA master in North America.  FlexNet's links between nodes do not use
DAMA; it is for a node's user access, so packetd as a FlexNet node
(`flexnet.md`) does not need it either.  The two differences above
matter only to a station that sits on a European user access with other
users, and there they matter a good deal: the station would be the one
user that transmits out of turn.

The choice is the owner's.  Until it is made, the model and its three
failing configurations record what a slave owes the channel, and the
architecture document says beside `dama-slave` that the port is not yet
fit for a channel shared with other users.
