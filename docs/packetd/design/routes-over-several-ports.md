# Routes over more than one port

This is a direction to design, for the owner to edit.  Nothing of it is
built, and it is less worked out than the designs beside it.

## The problem

A station may reach the same distant node by two of its ports, a link
on 2 m and a link on 70 cm for example.  When one channel is congested
and the other is not, the network layer should send by the other.  The
owner, on 29 December 2026:

> we can do things like dynamically switch between two paths when
> routing layer three packets, based on dynamic channel conditions.  If
> we were passing over an RF link on 2m and that gets congested but a
> link to the same distant end is available on 70cm, we can start
> routing over that.  This suggests a table of known nodes per protocol
> per port with weighted preferences between them.  Note that net/ROM
> already does something similar.

This is routing, and the table is a routing table.  The owner again, the
next day: "Certainly we should not use the switch metaphor for layer 3;
that's a routing table.  Switching is a layer 2 matter."  So the choice
belongs to each network layer's own table, and the link layer's part is
only to measure.

## What exists

Each network layer names a neighbor by its address and a port.  NET/ROM
keeps, for each destination, routes through several neighbors, each
with a quality, and uses the best.  A station heard on two ports is two
neighbors to it, so a destination behind that station already has a
route by each port.  But a neighbor's quality is the quality the
operator gave its port, and it does not move with the channel; only
INP3's measured time does.  A ROSE route and a FlexNet neighbor each
name one port.

The link layer knows the state of each channel and of each link on it,
which the network layers do not use: how much of the time the modem
reports the channel busy, how often a link's frames are sent again, and
the round trip a link has smoothed for its T1.

## The table

Each network layer's routing table keeps a weight for each node that it
knows on each port by which the node can be reached.  The operator gives
each port a preference, and the weight is that preference lowered by
what the channel and the link are doing now.  The layer chooses the port
with the best weight when it has data for the node.  A node is the same
node on two ports when its address is the same.

The link layer reports its measurements to the network layers and makes
no choice itself.

## What has to be settled

- What moves.  A link is an AX.25 connection on one port.  Using another
  port means another link, placed when it is wanted or kept up beside
  the first.  A NET/ROM datagram can go by either link at any time.  A
  ROSE call is a virtual circuit on one link and cannot move while it is
  up, so only a new call can choose.  FlexNet measures each link's time
  itself and routes by it, so for FlexNet the table may add nothing but
  a second port for a neighbor.
- How quickly it moves.  A weight that follows every busy second makes
  traffic flap between the channels, and each change reorders what is
  in flight.  The hold that FlexNet and INP3 put on a change is the kind
  of rule it needs, and it is the part a model has to bound.
- What the weights are made of, and whether one figure can stand for a
  busy channel and a lossy link at once.
- Where NET/ROM's own qualities go.  If the weight chooses the port,
  NET/ROM's routes name a neighbor and the port is no longer part of
  what it advertises or stores, which is a change to its table and to
  its models.
- Whether the three layers share one table of weights or each keeps its
  own.  The measurements are the same for all three; what each does with
  them is not.
