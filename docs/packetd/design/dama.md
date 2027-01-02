# DAMA

On a DAMA channel one station, the master, says who transmits.  It is
how the user accesses of many European nodes work, FlexNet's among
them.  packetd can be a DAMA slave, a station such a master serves, and
cannot be a master.  [dama-master.md](dama-master.md) proposes one.

This document says what a master expects of a slave, what packetd's
slave does, how the port is modeled, and where packetd and FlexNet/32
differ.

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

A port that has a master is a slave, and its block in `packetd.kdl` says
so:

```kdl
port "user" {
    dama_slave {
        master_silence "3m"
    }
}
```

A port without the block is on a channel with no master.  The links of a
slave run standard AX.25 until a master's frame arrives on one.  From then
on that link is under the master, for as long as it is up or being
released.  `master_silence` says how long the station waits for a master
that has fallen silent before it takes the master to be gone.  It is three
minutes when the block does not give it, so an empty `dama_slave` block is
enough to make a port a slave.  Zero is refused.

The rule a slave keeps is about the channel and not about one link, so it
is the port that keeps it (`dama::Sending` in `packetd/src/dama.rs`).  A
port sends in one of two ways, by carrier sense or in turns, and it sends
in turns exactly while one of its links is under a master.  While it
does, it holds every frame it is handed: a beacon, a NODES broadcast, a
UI frame a client sends, a frame it repeats, a call to another station,
and the frames of a link to a station that is not the master.

A marked poll on a link of the port is the station's turn.  The polled
link's answer goes first, then what the port held, in the order it came,
and then the link's I frames.  The switch then wakes the port's other
links, and each one that is under a master takes its turn too.  When the
last link under a master is gone, the port sends what it still holds by
carrier sense.

A master may poll a link that the station no longer has, because the
station lost it and the master did not hear of it.  That poll is the
station's turn as well.  The switch answers it with a DM, as it answers
any frame for a link that does not exist, and the DM is the turn's
answer: it goes at once, and what the port held goes after it.  A DM
that waited with the port's other frames would leave the master waiting
on its poll until another link's turn.  The switch then wakes the port's
links, as after any other poll.  A link whose thread is still there
after the link went down answers the poll itself, in the same way.

The switch also answers a marked DISC, a marked TEST, and a marked SABM
that it refuses as it hears it, and each of these answers is a turn's if
the command has P set.

A call that rings is different.  The program that it was offered to may
take seconds to answer, and the master may be polling another station by
then.  The answer to such a call is therefore never part of the turn that
its SABM gave, however quickly the program answers.  The DM that refuses
it goes as any other frame of the port does.  When the program accepts
it, the link comes up under the master and holds its UA, as it holds
anything else it has to send, until the master next polls this station.
The master's repeated SABM is such a poll, and so is a poll of another
link of the port.  The UA goes first in that turn, and what the program
has written in the meantime goes after it.  A repeated SABM does not add
a second UA to one that is waiting.

A call to the master goes by carrier sense, since no poll can come before
the link exists, and XNet's connect slot is there for it.  If another link
of the port is under a master already, the call waits for a turn like any
other frame.

### The link's part

A link under a master keeps its own frames in its window until its turn,
and the port never sees them before then.  Three things about them change
while they wait, and only the link knows of them.  An acknowledgment from
the master removes frames that need not go again.  The answer to the poll
acknowledges what has arrived by the time it goes.  A REJ that was waiting
goes as that answer, with F set.  Frames that waited at the port could
have none of this done to them.  [transmit-window.md](transmit-window.md)
describes the frames of a turn, and `docs/packetd/formal/ax25_outbox.tla`
checks them: the answer first, I frames in order from V(A), nothing to a
peer that is busy, and nothing outside a turn.

The link also gives the master's poll the meaning that T1 has elsewhere.
T1 says nothing, each turn sends again from V(A), and N2 turns in which
the master acknowledged nothing end the link.  T3 starts over with each of
the master's frames, and its expiring means that the master is gone and
ends the link too.  A client may set T3 to a day or turn it off, but a port
that waits for a master which is gone sends nothing at all.  Under a master
T3 is therefore never longer than the port's `master_silence`.  A
shorter T3 that a client sets still stands.  A link that is being
released sends its DISC in a turn and gives up after N2 of them.  "DAMA
slave" in [ax25-netrom-architecture.md](ax25-netrom-architecture.md) has
the details.

A link tells its port of the master by holding a `dama::Master`, which the
port's `Mac` gives it when the master first speaks.  Dropping it tells the
port that the link is no longer under the master.  A link whose thread ends
for any reason drops it, so a port cannot be left in turns by a link that
has gone.  The port counts the links that hold one.

A turn comes from the master's poll and not from a link, so giving one to
the port takes no `dama::Master`.  Whatever answers the poll, the link or
the switch, gives the port the turn's frames with `Mac::take_turn`.

### The modem's part

A turn has to begin at once.  With timberwolf's defaults a frame is sent
in each 100 ms slot with a chance of 64 in 256, so the chance that it has
not begun after six slots is about 18 in 100.  FlexNet/32 polls the next
station about 0.7 seconds after a poll if it has heard nothing.  About one
turn in five would then begin while the master is polling someone else, or
while that station is answering.

packetd therefore marks the frames of a turn with `skip_persistence` in
the modem's transmit request.  timberwolf sends a marked frame in the
first slot in which it hears no carrier, without the random draw
([channel-access.md](../../timberwolf/design/channel-access.md)).  It
still does not transmit over a carrier, so the turn waits for the end of
the master's own transmission.  `ipmodemd` and `ether`, which serve the
same interface for other kinds of modem, ignore the mark, and a KISS TNC
applies its own persistence.  A DAMA slave port on a KISS TNC should have
the TNC's persistence set to 255.

### What an operator sees

The port logs a line when it begins to send in turns and another when it
goes back to carrier sense.  A frame that the port holds is not lost, and
goes in the next turn or when the master is gone, which the link finds out
after the port's `master_silence` at the latest.  The time for which
the port holds a frame counts as time the channel is busy (`busy::Report::Holding`),
so T1 of a link to a third station does not run while its frame waits, and
neither does the wait for an ARNGLL acknowledgment.

The monitor and the port's counts show a frame when the port gives it to
the modem.  A frame that waits for a turn is therefore shown when its turn
comes, and one that is lost on the way to the modem is not shown.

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

The master in the model may also list a link to us that we no longer
have, and poll it.  It waits for an answer as long as one can come and
gives up on one that cannot.  The model checks that the master stops
waiting for us only when our turn ends, so that no poll of ours goes
unanswered (`PollsAreAnswered`).

Four configurations seed a bug each and are expected to fail.

| Configuration | The bug | What fails |
|---|---|---|
| `dama_port_per_link.cfg` | Only the link to the master waits for a turn. | `NoCollision` |
| `dama_port_backoff.cfg` | A turn's frames wait for the channel like any others. | `NoCollision` |
| `dama_port_no_release.cfg` | The port stays closed when the last link to a master is gone. | `AllIsSent` |
| `dama_port_stale_waits.cfg` | The DM for a link we no longer have is held like any other frame while another link is under the master. | `PollsAreAnswered` |

The tests in `packetd/src/dama/tests.rs` take `dama::Sending` through the
same steps.  They visit every state that the model's actions reach with
three frames, check the three invariants in each and `PollsAreAnswered`
at each step between two, and check that from each one everything can
still be sent.  Each of the four bugs also has a test of its own.  For the
fourth, `packetd/src/port_thread/tests.rs` and
`packetd/src/switch/tests.rs` check that the switch gives its answer to
the port as a turn's.

The model has the port transmit a frame as soon as it stops holding it.
In packetd the frame goes to the modem, which may keep it while it waits
for the channel.  A frame that is already in the modem when a master first
speaks cannot be called back, so it goes by carrier sense and may collide
with another station once.  An ordinary frame that is in the modem's queue
when the first turn begins is also ahead of that turn, and the turn waits
for its draw.  This can happen only around the moment at which a link
comes under the master.

## Where packetd and FlexNet/32 differ

packetd's SABM has P set, as AX.25 says, and a master answers it.
FlexNet/32 sends one in slave mode with P clear.

packetd sends a DISC in a turn where FlexNet/32 sends none.  The master
answers it with UA, and the link is gone at both ends either way.

FlexNet/32 waits about two seconds after its last link under a master is
gone before it sends by carrier sense, and packetd does not wait.

FlexNet/32 closes the opening one tick after its first frame.  packetd has
no such timer: a turn is the set of frames that the polled link gives the
port, and what arises later waits for the next poll.

FlexNet/32 sends the opening without carrier sense, and packetd's turn
waits until no carrier is heard.

## The decision to build it

DAMA is off unless a port asks for it, and KZ2X does not.  We know of no
DAMA master in North America.  FlexNet's links between nodes do not use
DAMA, which is for a node's user access, so packetd as a FlexNet node
([flexnet.md](flexnet.md)) does not need it either.  The rules above matter
to a station on a European user access with other users.  A slave that
breaks them there transmits out of turn on a channel where nobody else
does.  The owner decided on 29 December 2026 that packetd keeps them, so
that `dama_slave` is fit for a channel shared with others.  The same day the
owner decided that the longest silence of a master is set for each port, in
the block that makes the port a slave.
