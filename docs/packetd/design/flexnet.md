# FlexNet

FlexNet is the packet switch software of the RMNC node computers.  It
was written in Darmstadt by Jost, DK7WJ, and Sonnabend, DG3FBL.  The
1995 paper listed below says that it was conceived in 1987, and the 1990
paper that it first ran on an RMNC at the beginning of 1989, as version
2.0.  It is the standard in the packet networks of Central Europe:
Germany, Austria, Switzerland, and their neighbors.  This note says what
is known about it, what packetd can do with such a network today, and
why packetd does not speak its routing protocol.

The sources are all in `docs/packetd/specs`: the 1990 ARRL CNC paper
"FlexNet, the European Solution" (`flexnet-cnc1990-dk7wj-dg3fbl.pdf`),
the 1995 DCC paper (`flexnet-dcc1995-dk7wj.pdf`), XNet's "Secret
Internals" (`xnet-internals-dl1gji.pdf`, in German) and the XNet manual.

## How it routes

FlexNet routes at the link layer.  A frame that crosses the network is
an ordinary AX.25 frame whose digipeater field names the node where it
enters and the node where it leaves.  The hops between those two are the
network's business and do not appear in the frame.  The 1990 paper calls
this "simulated digipeating".

When the network sees a SABM on such a path, it builds a virtual circuit
hop by hop.  Each hop has its own acknowledgments and its own flow
control with RR and RNR, and the UA is held back until the far end has
answered.  A frame that belongs to no circuit, such as a UI frame, is
routed as a datagram.  The PID is passed through unchanged, so NET/ROM,
ROSE and IP can all travel over FlexNet.

FlexNet has no network or transport layer of its own, so it adds no
header and has no end-to-end acknowledgment, fragmentation or time to
live.  The digipeater addresses are the route.  Because every frame
carries the entry node, the path is reversible: the station being called
can see the way back even if the caller did not name it.

A node has one callsign for all of its channels.  It decides which
channel to send a frame on from its list of links, or from the SSID if
it has more than one user channel.  Users cannot address a link channel
directly, which keeps the links free of collisions.

## How it chooses a route

The sysop enters the neighbors by hand; there is no discovery.  Two
nodes that each list the other keep a permanent AX.25 connection open
and exchange the destinations they know over it.  With a connection
always open, there is no need for periodic broadcasts.  A node sends an
update when a runtime has changed enough to matter, and when the
connection drops, every route through that neighbor is deleted at once.

The metric is time.  Every five minutes a node measures the round trip
of a 200-octet test frame to each neighbor, and the average of the last
sixteen measurements is the runtime of that link, so it reflects both
the load on the line and the retries.  The cost of a route is the sum of
the runtimes of its links, and the route with the smallest sum wins.

XNet's notes add that each hop increases the figure it passes on by a
quarter, so the figure for a long path grows exponentially and routing
information does not travel far.  With the ceiling of 5000 times 100 ms,
news of a destination reaches about 30 hops.  A node has room for 600
destinations, and lowers the ceiling when it would otherwise have to
hold more.  Because of the surcharge the figures are not real times, and
a fast path with many hops can lose to a slow path with few.

Loops are prevented by a sink-tree algorithm with an adaptive hold-down
timer, under which bad news travels faster than good.  That is why no
time to live is needed.  A neighbor that does not speak the internode
protocol, a mailbox for example, is probed with periodic connection
attempts.  Either a UA or a DM is enough of an answer to time the link,
and to notice when the neighbor goes down.

## What is not known

We have not found the wire format of the internode exchange documented
anywhere.  The papers describe the algorithm and the node, but not the
frames.  XNet's internals describe the routing arithmetic and its
faults, but not the encoding.  The internode frames are said to use PID
0xCE, which appears in no specification.  There is no open-source
implementation either: FlexNet itself is closed source, and so is XNet,
which speaks FlexNet alongside NET/ROM and INP3.

To speak the protocol we would first have to reverse engineer XNet or
read internode traffic off the air.  packetd would then have to hold a
permanent connection to every neighbor, keep a table of up to 600
destinations, time each link every five minutes, and reproduce the
hold-down timing exactly enough not to create loops for the nodes that
trust it.

## What packetd does

packetd can use a FlexNet network the way a user does, and needs nothing
special to do so.  A call names the entry and exit nodes as digipeaters
(`call --via`, or `Dial.via` in `packet.v1.ax25`), the network builds
the circuit, and the answer comes back along the reverse of that path.
UI frames with digipeaters travel the same way.  Since a FlexNet node
passes every PID, NET/ROM and ROSE work across one as they would across
an ordinary digipeater.

packetd does not route for a FlexNet network, and will not until the
internode format is known.  A FlexNet network that wants packetd to take
part in its routing can use INP3, which packetd speaks and XNet speaks
alongside FlexNet.  INP3 comes from the same community and solves the
same problem.  It uses true runtimes instead of surcharged ones and a
hop count with a horizon instead of an exponential ceiling, and its
routing information carries aliases and IP addresses (see INP3 in the
[architecture](ax25-netrom-architecture.md)).
