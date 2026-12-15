# proto/packet

The definitions of `packet.v1`, the interface to a packet radio
provider, and the Rust types generated from them.
[packet-api.md](/docs/packetd/design/packet-api.md) describes the
interface, and
[packet-api-rationale.md](/docs/packetd/design/packet-api-rationale.md)
says why it is as it is.

The published interface is the `.proto` files in `proto/packet/v1`.
`packet.proto` and `common.proto` are written by hand.  Each protocol's
file is generated, because protobuf has no generics and each protocol
has descriptors, streams and replies of its own:

* `generic/<protocol>.proto` holds what is particular to the protocol:
  its addresses, options, outcomes and frames.
* `generic/endpoint.proto.in` and `generic/call.proto.in` hold what
  every protocol, or every protocol with calls, has in the same shape.
  A line that begins with a part's name in brackets is only for the
  protocols that have that part.

After a change to anything in `generic`, write the protocols' files
again and check them in:

```
PACKET_GENERATE=1 cargo test -p packet --test generated
```

The same test without the variable fails when a file is out of date.

`v0` holds the definitions that `packet.v1` replaces.  It goes when the
last program has moved.
