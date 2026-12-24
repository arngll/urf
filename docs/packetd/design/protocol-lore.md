# Protocol lore

These notes are about parts of the packet radio protocols that are easy
to get wrong.  Each says what was found and what packetd does about it.

## L2 RNR and head-of-line blocking on an internode link

An AX.25 link between two nodes multiplexes everything that goes between
them: every NET/ROM circuit, every ROSE call, IP if anyone does that,
and a text session if a user connected to the node's own callsign.  If
the link says RNR because *one* consumer is slow, all of them stop.  A
slow text session, for example, will choke the NET/ROM traffic behind
it.  The specification and LinBPQ agree on how to avoid this:

* The NET/ROM specification (1989-07-01) puts flow control for circuit
  data at L4, per circuit and end to end, using the choke flag (bit 7 of
  the opcode byte).  It says nothing about L2 backpressure for L3
  traffic.
* LinBPQ's code does the same.  Internode links (`LINKTYPE == 3`) skip
  the session-busy check entirely and send RNR only when the node is
  short of buffers (`QCOUNT < 20`, in `RR_OR_RNR` in `L2Code.c`).  A
  comment in `ProcessIframe`, in `L4Code.c`, says that "it is possible
  to multiplex netrom and ip stuff on the same link".

The design that follows from this is to hand NET/ROM frames up from the
link without waiting for anyone, since L4 retransmits whatever is
dropped, and to let only text delivery to a session hold the link's
receive window.  RNR is then sent because that window is full, never
because of a channel behind it.

Acknowledgment must also not run ahead of delivery.  If a frame is
accepted into the window, N(R) advances and the far end considers the
frame acknowledged.  If the frame is then lost because the session's
channel is full, nothing will retransmit it.  Accepting a frame and
delivering it therefore have to be separate steps: the frame is stored
at its sequence slot, and the session takes frames from the head.

**packetd:** the receive window (`seq::ReceiveWindow`) separates the two
in this way.  What the session has not yet taken lies between `read` and
`vr`, and when the window is full the link sends RNR.  NET/ROM and ROSE
frames go from the link thread to the network layer through a tap
(`switch::Taps`), without passing through a session.  When the tap is
full, the frame stays in the window and is not lost.  This is stricter
than LinBPQ's fire-and-forget delivery, and it was chosen deliberately.
It leaves one problem open.  A text session and a network tap that share
a link can hold each other up through the window.  LinBPQ avoids that
case by never sending RNR for a session on an internode link.  See "PID
Multiplexing and Head-of-Line Blocking" in the
[architecture](ax25-netrom-architecture.md).

## NET/ROM semantics that are easy to get wrong

These were checked against LinBPQ, Direwolf and the Linux kernel's
`net/netrom`:

* **L3 is datagram-routed.**  Every intermediate node decides where to
  send each packet from its current table.  There is no path setup, and
  no node except the two endpoints has any circuit state.  Two adjacent
  nodes with links on two bands have two routes to the same destination,
  and traffic can move from one to the other without any circuit
  noticing, so a router must not assume path affinity.
* **L4 is message-oriented, not a byte stream.**  The MORE flag (bit 5
  of the opcode) fragments one message across several INFO frames, and
  the receiver reassembles them and delivers whole messages.
  Fragmentation belongs to L4 and is invisible above it.
* **236 bytes of INFO per frame** is the figure in the specification: a
  256-byte AX.25 I frame less the 20-byte NET/ROM header (two callsigns,
  TTL, and the five-byte transport header).  PACLEN varies by path, and
  L3 may move a circuit's packets between links with different PACLENs,
  so fragment conservatively.
* **Choke (bit 7) is the flow control; NAK (bit 6) asks for a
  retransmission.**  Both are per circuit.
* NODES broadcasts travel in UI frames, which are recognized by their
  PID before they reach the forwarding path.

**packetd:** `netrom::transport` and `router` work this way.  Property
tests in `transport.rs` cover L4 resequencing and choke, and the tests
over a channel that reorders and duplicates frames
(`interop/tests/ours/packetd/reorder.rs`) show that a circuit's data
survives such a link.

## WIDEn-N digipeating

There are three ways to repeat an APRS frame:

* **Standard:** if the next unrepeated hop is one of our callsigns or
  aliases, set its H bit and repeat the frame.
* **Trace (`TRACEn-N`):** insert our own callsign as a repeated hop
  before the alias, and decrement N.  When N reaches 0 the alias hop
  itself is marked repeated.  The path of the packet then records every
  station that repeated it.
* **Flood (`WIDEn-N`):** decrement N in place without inserting our
  callsign, and mark the hop repeated when N reaches zero.  This takes
  less air time.  Because the hop names no particular station, every
  digipeater in range can repeat the packet without any of them knowing
  about the others.

Each alias has a configured maximum n.  A hop is skipped if its n is
above that maximum, if its N is zero, or if its N is greater than its n.
Both n and N are a single digit.

**packetd:** `Path::repeat`, in `urf::codec::ax25`, handles the standard
case and matches only an exact station identity.  `ax25::n_n::repeat`
handles trace and flood, and like `repeat` it is pure path rewriting.  A
port's `digipeat-trace` and `digipeat-flood` settings name the aliases
and the maximum n for each, and they apply only to UI frames.  See "n-N
aliases" in the [architecture](ax25-netrom-architecture.md).

## Protecting an active session's route from eviction

When a NET/ROM node's destination table is full, a burst of NODES
broadcasts from elsewhere can evict a destination that a circuit is
using, and the session in progress loses its route.  A destination with
an L4 session open to it should therefore never be evicted.  One way to
do that is to keep a reference count for each station, incremented when
a session opens and decremented when it closes.

**packetd:** `netrom::routing` keeps an active destination through both
eviction and aging, and the router marks a node active while any circuit
to it is open.  The router works this out from its circuits after each
circuit's effects instead of keeping a separate count, so the mark
cannot drift from what is actually open.

## Do not say Connected before the far end has

It is easy to report a NET/ROM circuit as connected as soon as our own
side has *sent* the connect request, before the CONNECT ACK has come
back.  The caller then writes into a circuit that does not exist yet,
and what it writes is lost or answered with a disconnect.

**packetd:** `netrom::transport::Circuit` gives `Indication::Connected`
only when the CONNECT ACK arrives (`transport.rs`, `connected` in its
tests), and the session interface's `Established` follows from that.
The same is true of a ROSE call and its CALL ACCEPTED, and of an AX.25
link and its UA.  Data that a caller writes before then is held by the
circuit and sent once the acknowledgment arrives, just as a link thread
holds data it is given before the UA.
