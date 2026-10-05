# proto/packet

The gRPC programming interface for interacting with the packet
protocol server.  

The packet protocol server, `packetd`, implements the packet
protocols themselves: AX.25, NET/ROM, INP3, ROSE, and ARNGLL.
This crate provides the programming interface for interacting
with those protocols.  The API is modeled losely on BSD sockets,
with some tweak; the RF protocols are message oriented, for
example, so the raw "read" and "write" are gone.

Similarly, we pass some metadata with each RPC; there is no file
descriptor, so a "channel" identifier is an explicit argument.
And there is no routing socket or similar interface for getting
stack state, so we provide explicit RPCs for such things.

The major API entry points are:

* `Listen`: create a `Listener` object that looks for incoming
  connections for an address (AX.25 station identifier, NET/ROM
  alias, ROSE X.121 identifier, etc).
* `Accept` takes a `Listener` identifier and returns connections,
  when they are available.
* `Connect` opens an outbound circuit to a remote station.

Routing decisions are largely the up to `packetd`, which
maintains protocol-specific routing tables, though of course
AX.25 allows for source-routing by specifying explicit station
hops.

Once established, a connection provides a stream of messages,
and messages sent to a connection are encoded and transmitted by
sending to a configured "modem".

## Design Document

[docs/design/packet-proto-api]
