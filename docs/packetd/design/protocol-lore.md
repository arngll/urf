# Protocol lore from ubpq

What ubpq learned the hard way about these protocols, kept here
because its design documents go with it when the split is done
(ukza-09m).  Each note says what was found, where packetd stands on it,
and what is still worth doing.  Sources are ubpq's
`docs/design/connected-loop-rewrite.md` and `netrom-protocol.md`,
and three places in its code.

## L2 RNR and head-of-line blocking on an internode link

An AX.25 link between two nodes multiplexes everything that goes
between them: every NET/ROM circuit, every ROSE call, IP if anyone
does that, and a text session if a user connected to the node's own
callsign.  If the link says RNR because *one* consumer is slow, all
of them stop.  ubpq found this with a slow text session choking
NET/ROM behind it, and settled the rule from the sources:

* The NET/ROM specification (1989-07-01) puts flow control for
  circuit data at L4, per circuit, end to end, with the choke flag
  (bit 7 of the opcode byte).  It says nothing about L2 backpressure
  for L3 traffic.
* LinBPQ confirms it in code: internode links (`LINKTYPE == 3`) skip
  the session-busy check entirely and send RNR only on global buffer
  exhaustion (`QCOUNT < 20`; `L2Code.c` near line 4153, and
  `L4Code.c:1391`: "it is possible to multiplex NET/ROM and IP stuff
  on the same link").

So the honest design is: NET/ROM frames off a link are handed up
fire-and-forget (the L4 retransmits what is dropped), and only text
delivery to a session may hold the link's receive window; RNR is
driven by that window filling, never by a channel behind it.  The
second half of the lesson is that acknowledgment must not run ahead
of delivery: ubpq's earlier loop accepted a frame into the window
(advancing N(R), so the far end took it as acknowledged) and then
`try_send` to a full session channel lost it, with no retransmission
coming.  Acceptance and delivery were separated: a frame is stored
at its sequence slot and the session pulls from the head.

**packetd:** the receive window (`seq::ReceiveWindow`) is exactly that
separation; what the session has not taken sits between `read` and
`vr`, and a full window is RNR.  The link thread's tap for NET/ROM
and ROSE (`Served::Router`, `Served::Rose`) delivers to the network
layer without going through a session, and a full tap holds the
frame in the window rather than losing it (ukza-5nd.9), which is
stricter than LinBPQ's fire-and-forget and was chosen deliberately.
Still open: a text session and a network tap sharing one link can
hold each other up through the window, which is the head-of-line
case LinBPQ avoids by never saying RNR for a session on an
internode link.  See "PID Multiplexing and Head-of-Line Blocking" in
[architecture](ax25-netrom-architecture.md).

## NET/ROM semantics that are easy to get wrong

From `netrom-protocol.md`, checked against LinBPQ, Direwolf and the
Linux kernel's `net/netrom`:

* **L3 is datagram-routed.**  Every intermediate node decides per
  packet from its current table; there is no path setup and no
  circuit state off the endpoints.  Two adjacent nodes on two bands
  are two routes to the same destination, and traffic shifts between
  them without any circuit noticing.  A router must not assume path
  affinity.
* **L4 is message-oriented, not a byte stream.**  The MORE flag (bit
  5 of the opcode) fragments one message across INFO frames; the
  receiver reassembles and delivers whole messages.  Fragmentation
  is L4's, invisible above it.
* **236 bytes of INFO per frame** is the spec's figure: a 256-byte
  AX.25 I frame less the 20-byte NET/ROM header (two callsigns, TTL,
  and the five-byte transport header).  PACLEN varies by path, and
  since L3 may move a circuit's packets between links with different
  PACLENs, fragment conservatively.
* **Choke (bit 7) is the flow control; NAK (bit 6) asks for a
  retransmission.**  Both per circuit.
* NODES broadcasts travel in UI frames, intercepted by PID before
  the forwarding path.

**packetd:** all of this is how `netrom::transport` and `router` work;
the L4 resequencing and choke are property-tested in
`transport.rs`, and the reordering ether (`tests/reorder.rs`) proves
a circuit's data survives a link that reorders and duplicates.

## WIDEn-N digipeating

ubpq's APRS engine (`aprs/src/digi.rs`) repeats three ways:

* **Standard:** the next unrepeated hop is one of our callsigns or
  aliases; set its H bit and repeat.
* **Trace (`TRACEn-N`):** insert our own callsign as a repeated hop
  before the alias, and decrement N; at N = 0 the alias hop itself
  is marked repeated.  A packet's path then records every station
  that repeated it.
* **Flood (`WIDEn-N`):** decrement N in place without inserting
  ourselves; at zero mark the hop repeated.  Cheaper on the air, and
  the reason a packet can be heard by every digipeater in range
  without any of them knowing the others.

Each alias has a configured maximum n; a hop with n above it, N of
zero, or N greater than n is skipped.  The n-N grammar is a single
digit each.

**packetd:** `ax25::Path::repeat` repeats only by exact station identity
(the standard case) and does not know WIDEn-N, which is an APRS
convention rather than AX.25's.  If packetd ever repeats APRS, the
flood and trace rules above are the whole of it; they belong beside
it on `Path` as pure path rewriting, with the aliases and their
maximum hops in the port's configuration.

## Protecting an active session's route from eviction

ubpq's NET/ROM tables (`protocol/src/tables.rs`) kept a
reference-counted set of station identities with an L4 session up,
`active_sessions: HashMap<station::Id, usize>`, incremented when a
session opened and decremented when it closed.  A destination whose
station is in the set is never evicted when the table is full, so a
session in progress cannot lose its route to a burst of NODES from
elsewhere.

**packetd:** `netrom::routing` keeps an active destination through
eviction and ageing, and the router marks a node active while any
circuit to it is open, after every circuit effect (ukza-1v7).  The
count is derived from the router's circuits rather than kept beside
them, so it cannot drift from what is open.

## Do not say Connected before the far end has

ubpq's circuit mux (`core/src/tasks/l4/circuit_mux.rs`, the
`connect` path near lines 243-254) registered the session, spawned
the connect, and reported `SessionEvent::Connected` when its own
side had *sent* the connect request, before the CONNECT ACK came
back.  A caller then wrote into a circuit that did not exist yet,
and what it wrote was lost or answered with a disconnect.

**packetd:** `netrom::transport::Circuit` says `Indication::Connected`
only on the CONNECT ACK (`transport.rs`, `connected` in its tests),
and the session interface's `Established` follows that; the same
holds for a ROSE call's CALL ACCEPTED and an AX.25 link's UA.
What a caller writes before then is held by the circuit and sent on
the acknowledgment, as a link thread holds what it is given before
the UA (ukza-831.54).
