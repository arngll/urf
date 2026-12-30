# packetd

packetd is a daemon that provides packet radio to other programs.  It
speaks AX.25 (v2.0 and v2.2), NET/ROM with INP3, ROSE, FlexNet and ARNGLL
over one or more radio ports, and digipeats and bridges between them.
Applications reach it through `packet.v1`, a gRPC interface that gives
them circuits and unconnected packets.  packetd does no modulation of
its own: each port is a channel of a modem that packetd reaches over
gRPC, such as [timberwolf](../timberwolf) or one of the two programs in
this crate, `ether` and `ipmodemd`, that present the same interface as a
modem.

The live tests start LinBPQ, JNOS2 and Direwolf and talk to them, and
talk to the Linux kernel's AX.25, NET/ROM and ROSE in a virtual machine.
`docs/packetd/interop-gaps.md` compares the implementation with JNOS,
the Linux kernel AX.25 stack, Direwolf and others, and records what
remains to be done.

Commands and paths in this file are given from the top of the workspace.

## Layout

| Crate | What it is |
|-------|------------|
| `packetd/protocol/` | The protocols as pure state machines: frames, windows, timers, digipeating.  It does no I/O.  It is property-tested, and modeled in TLA+ (`docs/packetd/formal/`). |
| `packetd` (`packetd/src/`) | The daemon: ports, links, the switch, the router, the session interface.  It has one OS thread per port and per link, and one tokio runtime for the modem client and the gRPC server. |
| `testkit/` | Starts a packetd, a modem and a caller for live tests, both here and in stationd. |

Binaries:

* `packetd <config.kdl>`: the node.
* `packetctl`: gives a running packetd its identity, neighbors and
  routes, and tells it to serve its clients and start its ports.
* `ether`: a modem with no radio in it, for tests.  Its channels lose
  and delay frames as decided by a seed.
* `ipmodemd <ipmodemd.kdl>`: an IP modem, which carries frames over UDP
  or TCP, for reaching other stations on the Internet or other software
  on a network.
* `call`: places a call, sends a datagram or prints what the node
  hears, through a node's session interface.

## Building and testing

The tools emit JSON and exit 0 when clean, 2 when blocked.

```sh
tools/check.sh          # compile
tools/test.sh           # build and test the workspace
tools/verify-build.sh   # format, clippy, doc, test: run before every commit
tools/interop.sh        # build LinBPQ, JNOS2 and Direwolf, run the live tests
```

`tools/verify-build.sh` names the test binaries that have ignored tests
it did not run.  In packetd those are the simulation's seeds, which
`tools/sim.sh` runs.  Over the whole workspace they also include
timberwolf's GPU tests, which `tools/gpu.sh` runs.  The live tests are
in the package `interop`, which only `tools/interop.sh` runs.

## Configuration

packetd's configuration is a KDL document.  It names the control socket,
where packetd is configured, and the address of the session interface,
where its clients reach it.  It also says which modems packetd reaches,
and which modem channel each port uses.  The `descriptors` line of the
`clients` stanza names the Unix-domain socket on which packetd passes
file descriptors to its clients.  It is needed only when a client hands
ringing calls to other programs, and may be left out.

```kdl
control {
    address unix "/run/packetd-control/control.sock"
}

clients {
    address unix "/run/packetd/client.sock"
    descriptors unix "/run/packetd/descriptors.sock"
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
    broadcast-interval 300
    ttl 7
    min-quality 10
    max-destinations 200
    obsolescence-init 6
    window-size 4
}

mqtt {
    address tcp "mqtt.example.net" 1883
}
```

packetd does NET/ROM only if the file has a `netrom` block, ROSE only if
it has a `rose` block and FlexNet only if it has a `flexnet` block.  Every
key of the `rose` and `flexnet` blocks may be left out, so `rose {}` and
`flexnet {}` will do.  The one key of `flexnet` is `version`, the AX.25
version that FlexNet neighbors are taken to speak, in the words of the
`peers` block: `flexnet { version "v20" }` is for neighbors that answer
neither an XID nor a SABME.  A `peers` entry for an address comes before
it.  A port finds FlexNet neighbors, and announces the node to them, only
if its own block has `flexnet { find-neighbors #true }`.  An identity that
names a node of a protocol that packetd does not do is refused.

The optional `node` block has the settings of the whole station.  One of
them is `remember_link "1h"`, which says how long packetd remembers
how the last link to a station opened and opens the next one the same way.

The configuration holds no callsign, alias or address of the station.
When packetd starts, it listens on the control socket only, and sends and
receives nothing.  stationd connects there, gives packetd its identity,
and tells it to serve its clients and then to start its ports.  On a
station that does not run stationd, `packetctl apply` and then
`packetctl up` do the same.  `docs/packetd/packetctl.md` describes those
commands and their file.

The identity is also where the station's NET/ROM and ROSE addresses come
from.  A program can bind a NET/ROM or ROSE endpoint only at one of
them, so an address that a program other than stationd uses is listed in
the `reserve` block of the station's configuration.

Whoever may connect to the control socket may reconfigure the station.
packetd creates its sockets with the permissions its umask gives, so put
the control socket in a directory of its own, and let only stationd's
account and the operator's into it.

With an `mqtt` stanza, the node publishes every frame it hears or sends
to the broker under `PACKETNODE/`, both as a JSON trace and as the raw
frame.

## Design

The design documents say why the code is the way it is; read them
before changing what they govern.

* `docs/packetd/design/ax25-netrom-architecture.md`: the node's
  architecture, its decisions and the timer model.
* `docs/packetd/design/sequence-windows.md` and `transmit-window.md`:
  the sequence-number type and the send window that the three connected
  protocols share.
* `docs/packetd/design/arngll-security.md`: the ARNGLL frame security.
* `docs/packetd/design/flexnet.md` and `protocol-lore.md`: how FlexNet
  routes, and protocol behavior that no specification states, with what
  packetd does about each.
* `docs/packetd/formal/`: TLA+ models of the AX.25 link, its version
  negotiation, collisions, recovery, frame lifetime and compression, of
  digipeating, of the NET/ROM circuit, of the ROSE call, transit
  switching and user access, and of the life of a session interface
  circuit, with the configurations that check them.
* `docs/packetd/netrom1.pdf`: the NET/ROM specification.
  `docs/packetd/specs/`: the FlexNet, INP3, XNet and ROSE papers.

The session interface, `packet.v1`, is defined in
[api/packet](../api/packet) and described in
`docs/packetd/design/packet-api.md`.  Why it has a control socket of its
own is in `docs/packetd/design/control-socket.md`.
[stationd](../stationd) is the station daemon that uses it to serve
applications.

## License

ISC.  See `LICENSE`.
