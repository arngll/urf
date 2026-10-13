# FlexNet

ukza-6mm.  FlexNet is the packet switch software of the RMNC node
computers, written in Darmstadt from 1988 (Jost, DK7WJ and Sonnabend,
DG3FBL), and the standard in Central European packet networks: Germany,
Austria, Switzerland, and their neighbors.  This note says what is
known of it, what packetd can do with such a network today, and why packetd
does not speak its routing protocol.

Sources, all in `docs/specs`: the 1990 ARRL CNC paper "FlexNet, the
European Solution" (`flexnet-cnc1990-dk7wj-dg3fbl.pdf`), the 1995 DCC
paper (`flexnet-dcc1995-dk7wj.pdf`), XNet's "Secret Internals"
(`xnet-internals-dl1gji.pdf`, German) and the XNet manual.

## How it routes

FlexNet routes at the link layer.  A frame through the network is an
ordinary AX.25 frame whose digipeater field names the node it entered
by and the node it leaves by, and every hop between is the nodes' own
business: "simulated digipeating", as the 1990 paper has it.  A SABM
seen on that path builds a virtual circuit hop by hop, each hop
acknowledged and flow-controlled on its own with RR and RNR, and the UA
waits until the far end answers.  A frame belonging to no circuit, a UI
frame among them, is routed as a datagram.  The PID is passed through
untouched, so NET/ROM, ROSE and IP all travel over FlexNet.

There is no network or transport layer of its own: no header, no
end-to-end acknowledgment, no fragmentation, and no time to live.  The
address chain is the route, and because the entry node is in every
frame the path is reversible: the station called sees the way back
whether or not the caller named it.

A node answers to one callsign; which channel a frame leaves by is the
link list's business, or the SSID where a node has more than one user
channel.  Users cannot address a link channel directly, which is what
keeps the links free of collisions.

## How it chooses a route

The sysop enters the neighbors by hand; there is no discovery.
Between two neighbors that both list each other there is a permanent
AX.25 connection, and the destinations each knows are exchanged over
it.  Because the connection stands, nothing is broadcast periodically:
an update goes when a runtime changes enough to matter, and when the
connection drops, every route through that neighbor goes at once.

The metric is time.  Every five minutes a node measures the round trip
of a 200-octet test frame to each neighbor, and the average of the
last sixteen measurements is that link's runtime, so line load and
retries are in the figure.  A route's worth is the sum of its links'
runtimes, and the smallest sum wins.  XNet's notes add that each hop
puts a surcharge of a quarter on what it passes on, which makes a long
path's figure grow exponentially and keeps routing information from
traveling far: with the ceiling of 5000 times 100 ms a destination
reaches about 30 hops, and a node that would hold more than its 600
destinations lowers the ceiling.  The surcharge also means the figures
are not real times, and a fast path of many hops can lose to a slow
path of few.

Loops are kept out by a sink-tree algorithm with an adaptive hold-down
timer, bad news traveling faster than good, which is why no time to
live is needed.  A neighbor that speaks no internode protocol, a
mailbox say, is probed with periodic connect attempts, where a UA or a
DM is answer enough to time the link and to notice it die.

## What is not known

The wire format of the internode exchange is documented nowhere we have
found.  The papers describe the algorithm and the node, not the frames;
XNet's internals describe the routing arithmetic and its faults, not
the encoding; and the PID 0xCE said to hold it appears in no
specification.  No open-source implementation exists: XNet, which
speaks FlexNet alongside NET/ROM and INP3, is closed source, as is
FlexNet itself.

Speaking the protocol would mean reverse engineering XNet or reading
internode traffic off the air, and then holding a permanent connection
to every neighbor, keeping a table of up to 600 destinations, timing
each link every five minutes, and reproducing the hold-down timing
exactly enough not to make loops for the nodes that trust it.

## What packetd does

packetd uses a FlexNet network the way a user does, and needs nothing new
for it: a call names the entry and exit nodes as digipeaters (`call
--via`, `Ax25Endpoint.via`), the network builds the circuit, and the
answer comes back with the path that reverses it.  A UI frame with
digipeaters travels the same way, and a FlexNet node passes every PID,
so NET/ROM and ROSE reach across one as they would across a digipeater.

packetd does not route for a FlexNet network, and will not until the
internode format is known.  INP3, which packetd does speak, is the same
community's answer to the same problem: true runtimes rather than
surcharged ones, a hop count with a horizon instead of an exponential
ceiling, and aliases and IP addresses in the routing information
(`docs/design/ax25-netrom-architecture.md`, INP3).  A FlexNet network
that wants packetd in its routing has INP3 to meet it on, XNet speaking
both.
