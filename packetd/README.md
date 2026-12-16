# packetd

packetd is a packet radio provider.  It speaks AX.25 (v2.0 and v2.2),
NET/ROM with INP3, ROSE and ARNGLL over one or more radio ports,
digipeats and bridges between them, and serves circuits and unconnected
packets to applications over `packet.v1`, a gRPC interface.  It does no modulation
of its own: each port is a channel of a modem it reaches over gRPC,
such as [timberwolf](../timberwolf) or the two modem-shaped
transports in this repository.

The live tests stand LinBPQ and JNOS2 up and talk to them;
`docs/interop-gaps.md` compares the implementation with JNOS, the Linux
kernel AX.25 stack, Direwolf and others, and records what remains.

## Layout

| Crate | What it is |
|-------|------------|
| `protocol/` | The protocols as pure state machines: frames, windows, timers, digipeating.  No I/O.  Property-tested and modeled in TLA+ (`docs/formal/`). |
| `packetd` (`src/`) | The daemon: ports, links, the switch, the router, the session interface.  One OS thread per port and per link; one tokio runtime for the modem client and the gRPC server. |
| `testkit/` | Stands a packetd, a modem and a caller up for live tests, here and in stationd. |

Binaries:

* `packetd <config.kdl>`: the node.
* `ether`: a modem with no radio in it, for tests: channels with
  loss and delay decided by a seed.
* `axinetd`: a frame transport over UDP or TCP, shaped like a modem,
  for reaching other software on a network.
* `call`: places a call, sends a datagram or prints what the node
  hears, through a node's session interface.

## Building and testing

The tools emit JSON and exit 0 when clean, 2 when blocked.

```sh
tools/check.sh          # compile
tools/test.sh           # build and test the workspace
tools/verify-build.sh   # format, clippy, doc, test: run before every commit
tools/interop.sh        # build LinBPQ and JNOS2, run the live tests
```

`tools/verify-build.sh` names the test binaries it did not run; those
are the live ones, and only `tools/interop.sh` runs them.

## Configuration

A node is a KDL document: its callsign and hamaddr, where the session
interface listens, the modems it reaches, and a port per channel.

```kdl
node {
    callsign "N7LEM"
    hamaddr "N7LEM"
}

sessions {
    address tcp "127.0.0.1" 60052
}

modem "tw" {
    address url "http://127.0.0.1:50051"
}

port "vhf" {
    modem "tw"
    channel "2m"
    modulation "AFSK1200"
    framing "HDLC"
}

netrom {
    quality 200
}

mqtt {
    address tcp "mqtt.example.net" 1883
}
```

With an `mqtt` stanza the node publishes every frame it hears or
sends to the broker, as a JSON trace and as the raw frame, under
`PACKETNODE/`.

## Design

The design documents say why the code is the way it is; read them
before changing what they govern.

* `docs/packetd/design/ax25-netrom-architecture.md`: the node's architecture,
  its decisions and the timer model.
* `docs/packetd/design/sequence-windows.md` and `transmit-window.md`: the one
  sequence-number type and send window the three connected protocols
  share.
* `docs/packetd/design/arngll-security.md`: the ARNGLL frame security.
* `docs/packetd/design/flexnet.md` and `protocol-lore.md`: what the reference
  implementations do, and why it matters here.
* `docs/formal/`: TLA+ models of the AX.25 link, its collisions,
  frame lifetime and compression, with the configurations that check
  them.
* `docs/`: the AX.25 and NET/ROM specifications; `docs/specs/`: the
  FlexNet, INP3, XNet and ROSE papers.

The session interface is the `usession` protocol, defined in its own
repository beside this one; [stationd](../stationd) is the station daemon that
speaks it to applications.

## License

MIT.  See `LICENSE`.
