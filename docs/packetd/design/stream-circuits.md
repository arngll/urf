# Stream Circuits and the Effective Packet Size

This document proposes two things that belong together.  The first is a
second kind of circuit in the packet interface, the **stream circuit**,
which carries octets without boundaries and leaves it to packetd to
decide where each frame is cut.  The second is the **effective packet
size**, the size at which packetd cuts a stream at a given moment, which
moves between a floor and the configured paclen as the channel changes.

The four stages below are built.  A circuit of any of the three protocols
may be a stream, a program behind lsockemud opens one with `SOCK_STREAM`,
and our own programs' circuits are streams.  A stream is cut at the
effective packet size, and its status gives that size.  The answer to
`Ports` gives each port's measured loss, its occupancy and the size at
which a new link starts, and `packetctl ports` prints them.  The open
points are listed at the end.

## Problem

Most of what crosses a packet link is a byte stream: a session's text,
a forwarding exchange, a file transfer, a terminal.  The packet
interface has no way to say so.  A circuit carries packets, each write
is one packet and is sent as a unit, and a client that wants a stream
"builds [it] from the packets itself" (packet-api.md, PK3).  Every such
client therefore decides where frames are cut, and it decides when it
writes, with what it knows then: the circuit's paclen.

Two things follow.  The cut is made by the party that knows least about
the channel, and it is made early, so a program that writes forty short
lines sends forty short frames, each with its own header, where three
full frames would have carried the same octets.  And because a write is
a unit that packetd may not join to another or cut differently, packetd
cannot do better even when it knows better.

The same gap shows in Linux's sockets.  Linux refuses
`socket(AF_AX25, SOCK_STREAM, …)`, and the same call for NET/ROM and
ROSE, with `ESOCKTNOSUPPORT`.  A program written for a stream has to be
rewritten around packets before it can use Linux's stack at all.

The size itself is the other half.  A port's `paclen` is one number,
chosen by the operator once.  On a quiet channel the best frame is the
largest the link allows, because each frame carries about twenty octets
of address, control, PID and check whatever it holds.  On a channel
where frames are being lost, a long frame is the wrong choice: it is on
the air longer, is more likely to be hit, and costs more to send again.
No one number is right for both, and nothing in packetd adapts it.

## Decision

A circuit is a packet circuit, as every circuit is today, or a stream
circuit.  The client says which when it connects or answers, and the
choice lasts as long as the circuit.

On a stream circuit the client writes octets and reads octets.  packetd
decides where each frame is cut, and it decides as late as it can, when
the link is about to send.  It cuts at the effective packet size, which
it computes for each link between a floor and the paclen from how the
link's own frames have fared.  A short remainder is held briefly, in
case more is written, and is then sent as it is.  A client that knows
its output is complete says so with a flush, and the remainder then
waits for nothing.

Packet circuits do not change.  A write on a packet circuit is still one
packet, sent as a unit, and the effective packet size has nothing to do
with it.  packetd chooses the cut for streams and only for streams.

## Stream circuits

### What the client sees

The data messages of a stream circuit have no boundaries in either
direction.  What the client writes in one message may leave in several
frames or share a frame with the message before it.  What it reads in
one message may be part of a frame, or several frames together.  The
octets arrive in the order they were written, none lost and none twice,
and that is all the circuit promises about them.

There is no largest write.  A client writes as much as the stream's flow
control admits, and packetd reads from the stream only as fast as the
link takes the data, as "Data and Flow Control" already describes.  A
message with no octets means nothing on a stream circuit and is ignored.
When the far end disconnects, the client reads every octet that arrived
and then the end of the circuit.

A stream circuit is under one PID, text unless the client names another.
It cannot also carry every PID, because the frames of several protocols
are not one stream.

Nothing on the air says that a circuit is a stream.  The far end may
treat the same connection as packets, as a Linux `SOCK_SEQPACKET`
program does, and it then receives each frame as a packet of its own,
which is what it receives today from any station that sends text.

### What packetd sends

Every frame of a stream circuit is complete in itself.  On AX.25 it is a
plain I frame under the circuit's PID, never a segment.  On NET/ROM it
is an information message without the more-follows flag, and on ROSE a
data packet without the M bit.  A stream has no packets to reassemble,
so it never needs the protocol's fragmentation, and a far end that does
not reassemble loses nothing.

The exception is text on an AX.25 link whose two ends have agreed to
compress.  What is due at one chance to send is cut at the effective
packet size as on any link, and the pieces are then the writes of one
compressed batch, under the limits that a packet circuit's writes have
(see "Data Compression" in ax25-netrom-architecture.md).  Pieces that
the batch has no room for go in the next one, and a piece that is no
shorter compressed goes as a plain frame.  The far end has agreed to put
the batch back together, and the boundary it draws means nothing on a
stream.

In the other direction packetd delivers the octets of each frame as they
arrive in sequence.  If the far end segments, or sets more-follows or
the M bit, packetd reassembles as it does now and delivers the octets;
the boundary that the marking drew is not passed on.  Qualified data,
interrupts and resets on a ROSE circuit are what they are on a packet
circuit.

Qualified data on a ROSE stream is still in packets, and keeps its place
among the octets.  Those written before it go first.  They are due at
once, because nothing written later may join them, and no frame holds
octets from both sides of it.  A reset loses what was on the air and
leaves what had not been cut, except that a reset the client asks for
discards that too, as it does on a packet circuit.

### When a frame is cut

packetd keeps a stream's unsent octets as octets.  It cuts a frame from
them only when the link can send one: the link is connected, its window
has room, and nothing it sent earlier is still waiting for the channel.
While the window is closed, or the channel is busy, what the client
writes simply joins what is waiting, and costs nothing.  A stream that
is written faster than the link can carry it is therefore always sent in
full frames, without any timer being involved.

When the link can send and the stream holds at least the effective
packet size, packetd cuts a frame of exactly that size.

What remains is the case the owner described: the link is idle, and the
stream holds less than a frame.  Sending it at once is right for a
prompt or a line someone typed, and wrong for the first of forty lines
that a program is in the middle of writing.  packetd cannot know which
it has, but the stream's recent past is a good guide, so the rule is in
terms of that:

- A remainder is sent when no octet has been written for the **quiet
  time**, or when its oldest octet has waited the **hold limit**,
  whichever comes first.
- The quiet time is twice the smoothed interval between the stream's
  recent writes, and never more than the hold limit.  An interval longer
  than the hold limit is a pause between bursts and is not a sample.
  The average is exponential: the newest interval counts for a quarter,
  and the first is taken whole.
- A stream that has never been written in a burst has a quiet time of
  zero, so its remainders go at the first chance.
- A remainder is sent at once when the client flushes or ends the
  stream.

A program that writes its output a line at a time has intervals of a
millisecond or so.  Its quiet time is a few milliseconds, each line it
writes arrives inside the quiet time of the one before, and the output
leaves in full frames with one short frame at the end, a few
milliseconds after the last line.  A person typing has intervals of
seconds, which are pauses and not samples, so each line leaves as it is
written.  A source that produces a little every few hundred
milliseconds is sent at least once in every hold limit.

The hold limit is the T2 in force on the link, which is the port's unless
the circuit's client set another.  T2 is the time a link already waits
before it acknowledges, in case another frame is coming; the hold limit
is the same wait at the sending end, and one number serves both.

A link looks at its channel once for each thing that wakes it, and cuts
every frame then due for which its window has room, so what one chance
allows goes in one transmission.  When the channel clears, every link on
the port has its chance, even if another has taken the channel again by
the time it looks; otherwise a stream could be passed over for as long
as the channel is busy.  A DAMA slave's chance is the master's poll, of
that link or of any other on the port, because nothing of the station's
leaves before it.

Several circuits can share one AX.25 link and its window: text, circuits
under other PIDs, and the network layers.  The packets among them wait
in one queue, in the order they were written, and that queue and each
stream with a frame due take turns.  A packet that has gone in part is
finished first, because a frame between two segments ends the
reassembly at the far end.

A NET/ROM circuit or a ROSE call is cut by the node, when the circuit's
own window has room, the far end is not holding it (a choke, or RNR),
nothing the node has sent waits for the link to the first neighbor, and
the channel of that link's port is clear.  The hold limit is that port's
T2.  When the channel clears, the node looks at its links once and then
cuts every stream that is due, so several circuits through one neighbor
share the chance.  A node that is a DAMA slave there has no poll of its
own to wait for: it cuts when the channel is clear, and the link holds
the frame until the master's poll.

When an AX.25 link is set up again under its circuits, a frame that was
sent and not acknowledged goes back to the head of its stream, and its
octets are cut again with those behind it.  This is for the circuits
whose data survives a new link.  A text circuit is told of the reset and
loses what was on the air, stream or not, and what it had not yet sent
stays.

### Flush

A program that has written a prompt and is about to wait for its user
knows what packetd can only guess: nothing more is coming.  It says so
with a **flush**.  A flush tells packetd that everything written so far
should go at the link's next chance, and the remainder is then sent
without the quiet time or the hold limit.  It is the same act as
flushing standard output before reading standard input.

A flush changes when octets leave and nothing else.  It draws no
boundary that the far end or the reader can see, it does not send a
frame when nothing is unsent, and it does not let a frame leave while
the link cannot send.  Octets written after it are held or sent by the
ordinary rule.  A flush is not a sample of the stream's write
intervals.

The quiet time remains for the programs that cannot flush or do not: a
program behind a socket, and one that writes through a pipe or a pty to
a program of ours that cannot see where its output ends.

## The effective packet size

### The bounds

The port's `paclen` is a range, written as two sizes, the floor and the
ceiling:

    paclen 64 236

The ceiling is what `paclen` has always been: the most octets a frame of
the port's own traffic carries, still limited to what the port's framing
is sure to carry.  The floor is the least the effective packet size may
fall to, however badly the channel is doing, because below some size a
frame is mostly header and a smaller one gains nothing.  A frame of 64
octets is three quarters data; one of 32 is three fifths.

A `paclen` with one size is a range whose ends are the same, so the
effective size is that size and never moves.  The files that exist say
`paclen 160` and the like, and mean what they meant.  Nothing switches
the adaptation on or off; a range that has room in it is what allows
it.

With no `paclen` at all the range is 64 to what the framing is sure to
carry, or to the port's `max_frame_size` if that is less.  A port whose
ceiling is then under 64 has that one size.  A floor above the ceiling
is refused.  A link that carries less than the port's ceiling, because
of its mode or its digipeaters, has what it carries as its ceiling, and
a floor above that comes down to it.  The (X)NET manual in
`docs/packetd/specs` has the same lower bound: its table of transport
parameters gives a packet length of 236 with the range 64 to 236.

A remainder may still be shorter than the floor.  The floor bounds the
size at which a stream with data in hand is cut, not the size of the
last frame of what there was to send.

### The size between them

Suppose a frame of n octets on the air is lost with probability
1 − (1 − h)^n, where h is the chance per octet that something ends the
frame: noise, or a station that does not hear this one and begins to
send.  A frame that carries L octets of data under H octets of overhead
then delivers, for each octet sent,

    L / (L + H) · (1 − h)^(L + H)

octets of data.  The first factor favors long frames and the second
short ones.  The product is greatest at

    L = (H / 2) · (√(1 + 4 / (H·x)) − 1),    x = −ln(1 − h)

which is close to √(H / h) when h is small.  With H = 20:

| A 256-octet frame is lost | Best size | Gain over 256 |
|---|---|---|
| 8% of the time  | 248 | none |
| 24% of the time | 132 | 6% |
| 50% of the time | 80  | 34% |
| 75% of the time | 54, so the floor | more than double |

The table says two things about the design.  The size matters a great
deal on a bad channel and hardly at all on a fair one, so this is a
remedy for links that are in trouble and not a refinement of links that
are well.  And the curve is flat near its best, so the estimate of h
need not be fine: the effective size moves in steps of 32 octets, and a
link that loses one frame in twenty stays at the ceiling.

The effective packet size of a link is this L, computed from the link's
estimate of h, rounded down to a step, and held between the floor and
the paclen.  It is a function of four numbers and is written and tested
as one.

H is what an I frame of the link carries around its data: the two flags,
the addresses with the link's digipeaters, the control field, the PID
and the frame check.  That is 20 octets on a direct link under modulo 8,
7 more for each digipeater and 1 more under modulo 128.  What FX.25 or
IL2P adds to a frame is left out; the second open point is about it.

### What a link measures

A link knows the fate of every I frame it sends.  It keeps two counts:
the octets it has put on the air in I frames, and the frames it lost.
The estimate of h is the second divided by the first.  Both are halved
whenever the octets pass a fixed horizon, so the estimate follows the
channel and old history fades.  The horizon is 8192 octets, about a
minute of sending at 1200 baud.  The counts keep fractions when they
are halved, because one lost frame rounded to none or to two would change
the estimate.

A frame is counted lost when the far end asks for it again, by a REJ or
an SREJ that names it, or when the answer to a poll shows that it did
not arrive.  Such an answer reports one frame lost, the one it names,
because those behind it may have arrived and been discarded for being out
of order.  A frame that was first sent after the poll is not reported by
its answer, and one that a REJ or an SREJ has named since the poll is not
counted a second time.  What a far end did not take because it was busy
is not a loss either.  A DAMA slave sends all that is unacknowledged again
in each of its turns, which says nothing of what arrived, so a slave
counts only what a REJ or an SREJ names.

Two more things are not losses.  The frames after a rejected one
that are sent again only because REJ makes the link go back were not
reported lost, and are not counted.  A T1 expiry whose poll is answered
with everything acknowledged lost an acknowledgment, not a frame, and
says nothing about the size.  FlexNet draws the same line for the
quantity it adapts (see "Prior art").

A link that has just been made has no history.  It starts from the
port's estimate, which is the same two counts kept over all the port's
links, and from then on counts for itself and for the port.  A link that
is set up again keeps its counts.  A port with no history starts at the
ceiling.  On a port without a radio, where nothing is lost, the estimate
stays at zero and the size stays at the ceiling, with no rule that says
so.

A NET/ROM or ROSE stream circuit is cut at the effective size of the
link to its first neighbor, less the protocol's own header, and never
above the circuit's own paclen.  If a better route takes a NET/ROM
circuit to another neighbor, the next frame is cut for the link to that
one.  While a link's effective size is its paclen, a stream over it is
cut as it would be with no adaptation: on a link that segments, a frame
of the circuit may then be longer than one frame of the link.  Once the
size has fallen, each frame of the circuit goes in one frame of the
link, because the loss of one segment loses all of them.  Before the
link is up the size is the one that a new link would start with.  What a
station farther along does with the frame is as it is for any transit
frame.

### The modem's view of the channel

timberwolf already measures how busy the channel is.  Its telemetry
carries the occupancy, as the fraction of time with a signal, and a
count of collisions.  packetd reads the occupancy and not the collisions.

Occupancy is the obvious signal for "the channel is busy, send less",
and it has one advantage over a link's own losses: it is known before
anything is lost.  It also has a limit.  It is what this station's
receiver hears, and a frame is lost by what the far station's receiver
hears, which on a channel with hidden stations is not the same thing.
The link's own history measures the outcome on the path that matters.

The size is therefore set from the links' history alone today, and the
occupancy is only shown beside each port's measured loss.

*Proposed on 2 January 2027 at the owner's request, and neither approved
nor built:* the occupancy also holds the size down.  A station sends in
the time that the others leave free, and on a busy channel there is less
of it.  A long frame there keeps more stations waiting, and is exposed for
longer to a station that does not hear this one.  On a quiet channel
neither matters, and a long frame spreads its overhead over more data.

Each port therefore has a second size, which the occupancy alone gives.
It lies as far above the floor as the channel is free:

    floor + (paclen − floor) · (1 − occupancy)

rounded down to a step and held between the floor and the paclen, as the
other size is.  The effective size of a link is the smaller of the two.
With `paclen 64 236`:

| The channel is busy | Size from the occupancy |
|---|---|
| never | 236 |
| a quarter of the time | 192 |
| half of the time | 128 |
| three quarters of the time | 96 |
| nine tenths of the time | 64 |

The two sizes answer different questions and neither replaces the other.
The occupancy is known before anything is lost, and it is the only one of
the two that a link with no history has.  The link's losses are the only
one that sees what the far station's receiver hears.  A link on a quiet
channel that still loses frames is held down by its history, and a link
that loses nothing on a busy channel is held down by the occupancy, for the
sake of the other stations.

The occupancy is the share of the time in which the modem's receiver hears
a signal.  The receiver is muted while the station itself transmits, so
what the station sends does not count, and sending a great deal does not
shorten the station's own frames.

packetd asks each port's modem for the statistics of its channel every ten
seconds and keeps the last answer.  A port whose modem keeps no
statistics, or whose last answer is more than thirty seconds old, has no
size from the occupancy, and its links' histories alone set the size, as
now.  A port without a radio is such a port.  The size applies to frames
cut from then on, and a frame that has been sent keeps its size.

Today packetd keeps no copy of the occupancy.  When a client asks for the
ports, packetd asks each port's modem for the statistics of the port's
channel (`GetChannelStats`) and puts the occupancy in the answer.
It asks for all the ports at once and waits at most a second, so a modem
that keeps no statistics, is not connected or does not answer leaves its
ports without an occupancy and does not hold up the answer for long.

## The sockets

`socket(AF_AX25, SOCK_STREAM, pid)` opens a stream circuit, and so do
`AF_NETROM` and `AF_ROSE` with `SOCK_STREAM`.  librax25 represents the
socket as a Unix stream socket to lsockemud, where a `SOCK_SEQPACKET`
socket is a Unix sequenced-packet socket, so partial reads, `MSG_PEEK`,
`poll` and the rest of what a program expects of a stream come from the
kernel's own implementation.  The protocol of a NET/ROM or ROSE socket
is 0, as it is for `SOCK_SEQPACKET`.  A listening stream socket accepts
stream sockets.  `AX25_PACLEN` on a stream socket asks for a lower
ceiling for that circuit, as it asks for a paclen on a packet socket.
The sockets have no call that flushes, so a program behind one is served
by the quiet time.  The options that put an octet in front of each
packet, `AX25_PIDINCL` and `ROSE_QBITINCL`, do not exist on a stream
socket and fail with `ENOPROTOOPT`.

Linux refuses these calls, so no program written for Linux makes them,
and none can be surprised by the answer.  This is an addition and not an
erratum.  The section "Stream sockets" of lsockemud's
[document](../../lsockemud/design/linux-sockets.md) says so, and says
what each call, option and flag does on one.

## In the packet interface

[packet-api.md](packet-api.md) has these statements, in its own words:

- A circuit is a packet circuit or a stream circuit, chosen by an
  option of `Connect` and `Answer` that cannot be changed on a live
  circuit, as `every_pid` cannot.  The two options exclude each other.
- On a stream circuit a data message has no boundary in either
  direction, there is no largest write, and the provider cuts and joins
  as it sees fit, in the terms of "What the client sees" above.
- The client of a stream circuit may flush it, in the terms of "Flush"
  above.  A flush of a packet circuit is malformed.
- A circuit's status gives the size at which a stream is being cut at
  the time, beside the largest packet it gives now.
- The answer to `Ports` gives three figures for each port: the loss
  measured on it, as the frames reported lost for each octet sent in I
  frames; the fraction of the time that its modem finds the channel
  occupied; and the size at which a new link's stream would be cut, in the
  port's default mode and with no digipeaters.  A port that has sent no I
  frame has no loss, which is not a loss of zero.  A port whose modem gives
  no occupancy has none, and the loopback port has none of the three.
- These three figures are in the answer to `Ports` only.  They move all the
  time, so a `PortChanged` event is not sent when one of them does, and it
  carries none of them when it is sent for another reason.
- The interface says nothing of how the size is chosen.  That is the
  provider's.

In the definitions the option is `stream`, on each protocol whose
circuits it can shape; the flush is a message of its own on the
attachment, because its place among the data messages is what gives it
its meaning and it has no answer; and the status field is
`effective_packet_size`, which a packet circuit's status leaves out.  In
the `urf` library `Writer::flush` sends the flush.  `Writer::send` on a
stream circuit refuses no length, and divides what is longer than one
message may be into several, which the stream does not show.

## Prior art

The references here were checked to exist and to say what is claimed of
them, from their abstracts, indexes or commit messages.  The RFCs' and
papers' full texts were not read for this document, and nothing is
quoted from them.

**Holding a short remainder.**  Nagle's RFC 896 describes the
small-packet problem, in which a program that writes a character at a
time fills a loaded network with headers, and the remedy of holding
small segments while earlier data is unacknowledged.  RFC 813 and
RFC 1122 section 4.2.3.4 give the sender's side of silly-window
avoidance: send when a full segment can go, or when everything queued
can go and nothing is outstanding.  The rule above is of this family.
It uses the stream's own write intervals with a bound, where Nagle uses
the acknowledgment, because on a half-duplex radio link the
acknowledgment is seconds away and would be the wrong clock for a
prompt.

**Cutting late.**  Linux sizes what TCP hands to the interface from the
connection's current rate ("tcp: TSO packets automatic sizing", commit
95bd09eb), and a later change ("tcp: refine TSO autosizing", 605ad7f)
moved the decision from the time of the write to the time of
transmission, on the grounds that the first was the wrong place.  That
is the argument for cutting when the link is about to send.

**A record size that follows the connection.**  TLS servers have the
same choice between small records, which a slow client can use at once,
and large ones, which cost less per octet.  Cloudflare's nginx patch
starts each connection with records that fit one segment and moves to
full records once data is flowing, between a configured low and high
size.

**A frame size that follows the channel.**  Lettieri and Srivastava
(INFOCOM 1998) adapt the frame length of a wireless link to its error
rate to improve throughput, range and energy.  Modiano (Wireless
Networks, 1999) chooses the packet size of an ARQ protocol from the
acknowledgment history of the most recent packets, and reports
near-optimal results from a history of ten thousand bits; the two
counts above are that idea in its simplest form.  Dong and others
(DPLC, INFOCOM 2010) adjust the packet length per link in sensor
networks from a light link estimate, and offer upper layers the joining
of small messages and the cutting of large ones.

**Packet radio.**  FlexNet adapts the count of frames in a
transmission, not their size.  The 1995 DCC paper in
`docs/packetd/specs` says that "MAXframe is regulated according to the
capability of the link", that it falls when the other station begins
missing frames, that "the throughput is actually increased with a lower
MAXframe", and that a poll in which all frames are acknowledged, or a
lost acknowledgment, does not reduce it.  This design leaves the count
of frames alone; see the open points.

## Models and tests

The cutting of a stream is protocol logic and has a model,
`docs/packetd/formal/stream_cut.tla`, small enough to check in seconds:
one writer, one link whose window opens and closes, a clock.  The
effective size and the quiet time are left free within their bounds, so
what it shows does not depend on how either is computed.  It holds
that the frames sent, joined in order, are exactly the octets written; that no frame is larger than the effective
size at the time it was cut; that a frame shorter than the effective
size is sent only as a remainder whose quiet time or hold limit has
passed, or after a flush, or at the end of the stream; that no frame is
cut while the link cannot send; that while the link can send no octet
waits longer than the hold limit and a flushed one does not wait at
all; and that no octet waits forever.  Four configurations seed a fault
each, and each breaks the property named for it: a remainder sent
without waiting, no hold limit, a flush that is ignored, and a frame cut
while the link is closed.

The implementation is `stream::Stream` in packetd's protocol crate,
which does no I/O and reads no clock.  Its steps have the names of the
model's actions.  A property test takes it through random sequences of
those actions and checks the model's invariants by name after each one,
and each seeded fault has a test with literal times that the fault would
fail.

The effective size is a pure function, with worked examples from the
table above and properties: it is never outside its bounds, it never
rises when the losses rise, and it is the ceiling when nothing has been
lost.  The counting of losses is tested against the link's own cases:
REJ, SREJ, and a poll answered with everything acknowledged.

## Our own programs

Our programs reach packetd through the attachment in the `urf` library,
and the attachment asks for a stream whenever it connects or answers.
`ubbnode`, `stationd`, `chatd`, `rfmsgsfwd`, `relay` and `term` write
what they have, as they have it, and none of them is told the circuit's
paclen.
`call` and `kissemud`, which use the packet interface directly, ask for
streams too.

A program may ask for a paclen of its own when it places a call.  Two do,
because their users have a `PACLEN` command: `ubbnode` for the calls that
its connect commands place, and `kissemud` for the calls of its TNC2.
packetd cuts the call at the smaller of the paclen asked for and its own,
which is the port's on AX.25 and the node's on NET/ROM and ROSE, so a user
can shorten the frames that the operator chose and cannot lengthen them.
This is the same for a packet circuit and a stream, and for a call that is
already up.
The paclen asked for is never a limit on what the circuit receives.

A program flushes where it turns from writing to reading.  For one that
has the circuit whole, as `rfmsgsfwd` and `chatd`'s links do, the turn
is the read itself: `Circuit::recv` flushes what was sent since the last
flush if it has to wait for something to arrive.  What a forwarding
protocol has said is therefore flushed when the turn passes to the
partner, and the protocol has no flush of its own.  A program that reads
and writes in separate tasks says where the turn is.  `ubbnode` flushes
behind its prompt, before it reads an answer, and after it shows text
that someone else wrote.  TTY-Link flushes each line that it says or
relays, and `kissemud` flushes each line or piece that its terminal
sends.  The terminal line discipline writes what it is given at once and
passes on the flush of its session.  `term` and `relay` carry the octets
of a program that they cannot see into, so they do not flush, and the
quiet time serves them.

A circuit whose units are packets is a packet circuit.  `ipgated` asks
for one, because each packet is a datagram, and so does lsockemud for a
`SOCK_SEQPACKET` socket, where each write of the program is a packet.
`Writer::send` refuses a packet longer than such a circuit takes, and
says how long one may be, which `ipgated` uses to fragment and lsockemud
to divide a longer write as Linux programs expect.

## Stages

1. Stream circuits in the packet interface and in packetd, cut at the
   paclen, with the rule for remainders, the flush and the model.
   (urf-ln5.64)
2. `SOCK_STREAM` in lsockemud and librax25.  (urf-ln5.64)
3. The library's attachment opens stream circuits for our own
   programs, which flush where they turn to read.  (urf-ln5.65)
4. The effective packet size: the two counts, the function, `paclen`
   as a range, and the cut (urf-knn.68.619.2); then the size and the
   measured loss of each port shown by `packetctl ports`, and the
   occupancy beside them (urf-knn.68.619.3).

Each stage stands alone.  After the first three, every stream is cut by
packetd in full frames, which is most of the gain on an ordinary
channel.  The fourth adds the gain on a bad one.

## Open points

1. **Occupancy.**  The modem's occupancy is shown beside the measured
   loss and does not set the size.  "The modem's view of the channel"
   proposes that it holds the size down on a busy channel, and that
   proposal waits for the owner.
2. **Steps and code blocks.**  Steps of 32 octets are proposed.  On an
   FX.25 or IL2P port a frame fills a code block of a fixed size, and
   the better step may be the sizes that fill a block exactly.
3. **Frames in a transmission.**  FlexNet adapts MAXFRAME.  That is a
   second control over the same quantity, time on the air, and is not
   part of this design.

`GetChannelStats`, in the modem's interface, also counts a channel's
collisions.  packetd does not use that count.
