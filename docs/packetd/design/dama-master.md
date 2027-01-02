# A DAMA master

The owner asked for this design on 2 January 2027 and approved it the same
day, to be built as written with the choices it makes.  Nothing in it is
built yet.  The last section lists those choices, which could be made
otherwise later.

packetd can be a DAMA slave, a station that transmits only when a master
polls it ([dama.md](dama.md)).  This document proposes the other role: a
port on which packetd is the master, and polls the stations that have a
link with it.  A master is what a node with a user access of the European
kind runs.  We know of none in North America, and KZ2X would not use it.

## What a master has to do

[dama.md](dama.md) says under "What a master does" what FlexNet/32's
master does, from FluxNet's measurements, and what XNet's manual adds.  In
short: it marks every frame that it originates, it polls one station at a
time with a command that has P set, and it sends no other command until
that station has answered or has been given time to.  It polls a station
that has data more often than one that is idle.  It does not take a
station's silence after one poll as the loss of the link, since the
station may simply not have heard.

A station that has no link with the master cannot be polled, so it calls
by carrier sense.  XNet's master stops polling for one second in every
thirty so that such a call finds the channel quiet.

## What is proposed

### Configuration

A port is a master when its block in `packetd.kdl` says so.

```kdl
port "user" {
    dama_master {
        answer_time "600ms"
        station_silence "90s"
        connect_slot every="30s" lasts="1s"
        idle_every 5
    }
}
```

An empty `dama_master` block is enough.  It then has the values above,
except that it has no connect slot: a port has one only if its block has
`connect_slot`.  `answer_time` is how long the channel has to stay quiet after a
poll before the master goes on to the next station.  `station_silence` is
how long a station may leave polls unanswered before the master takes it
to be gone.  `connect_slot` is the pause for stations that have no link
yet.  `idle_every` is the largest number of passes between two polls of a
station whose link is idle.  A port cannot have both a `dama_master` and a `dama_slave` block;
the configuration's type for a port has one of the two roles or neither,
so the parser refuses a file with both.

The defaults are FlexNet/32's and XNet's.  FlexNet/32 waits 6 ticks of
100 ms after a poll and drops a silent station after about 90 seconds,
and XNet's connect slot is one second in thirty, which the example shows.
FlexNet/32 has no connect slot, and neither has a port that does not ask
for one.

### The mark

The port clears bit 0x20 of the source SSID octet of every frame that
packetd originates on it.  A frame that the port repeats for another
station passes as it came.  The port does this as it hands a frame to the
modem, because the rule is the port's and not a link's.

### Polling

The rule that one station transmits at a time is about the channel, as the
slave's rule is, so the port keeps it.  `packetd/src/dama.rs` has
`dama::Sending`, which holds a slave port's frames until a turn.  A
`dama::Polling` beside it would keep a master port's order.  The port
thread owns one or the other.

The port knows the links that it has, because each link of a master port
holds a value that the port's `Mac` gave it when the link was made, as a
link under a master holds a `dama::Master` today.  Dropping the value
takes the link off the port's list, so a link whose thread ends for any
reason is no longer polled.

The port works in passes.  In a pass it takes the next station that is
due, after the one it polled last, and tells that station's link that it
is its turn.  The link gives the port the frames of the turn: the I frames
that its window allows, with P on the last, or an RR or RNR with P if it
has nothing to send.  A REJ that was waiting goes as the poll.  The port
hands them to the modem and then waits.  The wait ends when a frame with F
arrives from that station, and the next pass begins at once.  It also ends
when the channel has been quiet for `answer_time` since the poll left.
The port already knows when the modem hears a carrier and when it is
sending (`busy::Report`), and neither counts as quiet, so a station that
has begun a long answer is waited for.

This is the slave's arrangement turned around.  A slave's link takes its
turn when the master's poll arrives, and a master's link takes its turn
when its port says so.  In both, the link keeps its own frames in its
window until the turn, and the port never holds a link's I frames.

A station is due on every pass while data moves on its link in either
direction.  Each turn in which nothing moved makes it due one pass later
than before, up to every fifth pass, and the first data brings it back to
every pass.  A link that is new is due at once.  FlexNet/32 has this
shape, and XNet has a setting for the shortest time between two polls of
an idle station.  `idle_every` is that setting here, counted in passes:
it replaces the five above, and 1 polls every station on every pass.

### What does not wait for a turn

A response answers a command that a station sent, and no station answers
a response, so a response goes at once: the UA or DM that answers a SABM,
the UA that answers a DISC, and the answer to a command with P from a
station that does not know of DAMA and polls on its own.

Everything else that the port is handed waits for the next pass: a beacon,
a NODES broadcast, a UI frame that a client sends, and a frame that the
port repeats.  The port sends them at the start of the pass, ahead of the
poll, so that they and the poll are one transmission and the poll is its
last frame.  The station that is polled then answers into a quiet channel.

### Calls and releases

A call that packetd places on a master port begins with a SABM, and a
release with a DISC.  Both are commands that the station answers, so each
goes in a turn of its link and is that turn's poll.  A link that is being
set up or released is due on every pass.

A call from a station arrives by carrier sense.  Its UA goes at once, as
above, and the new link is polled on the next pass.

During a connect slot, on a port that has one, the port begins no pass.
It still answers what arrives.

### The link's timers

A link on a master port sends a command only in its turn.  T1 therefore
says nothing, as it says nothing under a master, and the turn does T1's
work: each turn sends again from V(A) what the station has not
acknowledged.  T2 still builds the acknowledgment that is owed, which goes
with the next turn or as the answer to the station's own command.

T3 becomes `station_silence`.  Every frame from the station starts it
over, and it runs only while the station has been polled and has not
answered.  When it expires the master takes the station to be gone: the
link ends as a timeout, and the port sends a DM once, as AX.25 has a
station do when it gives up on a link.

The window is the link's own, from the port's configuration or from the
client, as on any port.

### The modem's part

The frames of a pass are marked `skip_persistence` in the modem's transmit
request, as a slave's turn is.  timberwolf sends them in the first slot in
which it hears no carrier, without the random draw.  A master that drew
lots with its own stations for the channel would wait for nothing, since
they are silent until it polls.  It still does not transmit over a
carrier, which matters for a station that is calling.

### Stations that do not know of DAMA

They are polled like any other and answer like any other.  They also
transmit by carrier sense when they have something to send, which a master
cannot stop.  What they send is handled as it arrives.

### What an operator sees

The port logs that it is a master when it starts.  The monitor shows its
polls like any other frame.  A station that is given up on is logged with
its address and the time for which it was silent.

## The model

`docs/packetd/formal/dama_master.tla` would model the port beside
`dama_port.tla`, which models the slave.  It has the master, two stations
that it serves and that do not hear each other, and a third that has no
link yet.  The two stations keep the slave's rule, which `dama_port.tla`
checks on its own: each transmits only after a poll of its own.

The model would check that at most one poll is unanswered at any time and
that the master sends no command while one is (`OnePollAtATime`), that the
two stations therefore never transmit at the same time (`NoCollision`),
that every station with a link is polled again however busy the others
are (`AllArePolled`), that a station that stops answering is given up on
and the others are still served (`SilenceEndsALink`), and that the third
station's call is heard in a connect slot (`ACallGetsIn`).

Configurations that seed a bug each would be expected to fail: a master
that polls the next station without waiting, a station that is idle and
is never due again, a master without a connect slot on a channel whose
stations always have data, and a UI frame that is sent after the poll
instead of before it.

The tests of `dama::Polling` would take it through the model's steps, as
the tests in `packetd/src/dama/tests.rs` do for the slave.

## Testing with other programs

FluxNet is a DAMA slave toward any station that polls it with marked
frames, and it already runs in the Linux guest for `interop`.  A test
there would have packetd as the master and FluxNet as its station: a call
each way, text both ways, and no frame from FluxNet outside a turn.

packetd's own slave is the second peer.  A test in `interop`'s `ours`
would run two of packetd, one with `dama_master` and one with
`dama_slave`, and a third without either that calls the master.

## Where it would differ from FlexNet/32

FlexNet/32's scheduler counts in ticks, and FluxNet reproduces it tick for
tick.  The proposal keeps its rules, one station at a time, busy stations
more often, and a wait that a carrier extends, and does not keep its
numbers beyond the defaults above.

FlexNet/32's master opens a link's window at 2 and widens it by one, up to
7, each time everything is acknowledged.  The proposal uses the window
that the link has.

FlexNet/32 drops a silent station without a frame.  The proposal sends a
DM.

FlexNet/32 sends a beacon just after the next poll.  The proposal sends
what waited just before it.

## The choices made here

Each of these could be decided the other way without changing the rest.
The owner decided the fourth and the sixth on 2 January 2027 and kept the
others as first written.

1. The scheduler follows FlexNet/32's rules and not its ticks.  Following
   the ticks would make packetd's master indistinguishable from
   FlexNet/32's to a station that measures it, at the price of a
   scheduler whose constants mean nothing outside FlexNet/32.
2. The window is the link's own and not FlexNet/32's adaptive one.
3. A station that is given up on is sent a DM.
4. The connect slot is off unless the port's block has `connect_slot`, as
   FlexNet/32 has none.  It was first written as on by default with
   XNet's values.
5. What waited goes before the poll and not after it.
6. `idle_every` sets how often an idle station is polled.  It was first
   written with no setting.
