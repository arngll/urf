# packetctl

packetctl sets packetd's station identity and static routes over
`packet.v1` (packet-api.md, "The Station").  It reads them from a
KDL file of its own, `/etc/urf/packetctl.kdl` unless `--config`
names another.  packetd's own configuration holds no callsign, alias,
address or route.

`urf::packet::identity` reads the file and applies it (`File`,
`Identity`).  Its `netrom`, `rose`, `arngll`, `port` and `route`
statements are the station configuration's (`docs/stationd/config.md`),
read by the same parser, `urf::packet::identity::parse`; the node's
`alias` is in the `netrom` block in both.

## A station with no node

A pure digipeater, a NET/ROM or ROSE switch, or an ARNGLL relay needs
no program but packetd: no session daemon and no application.
packetctl supplies the identity and routes such a station needs.  Its
start-up runs packetd, then `packetctl apply`.  On a full node,
stationd applies the identity and routes it derives from the station
configuration (`urf::packetd::identity`), by the same `urf::packet`
operations, when it attaches to packetd and again after packetd
restarts.

## Commands

| Command | Does |
|---|---|
| `packetctl apply` | Sends `Configure` with the file's whole identity, then makes packetd's static routes the file's: removes the static routes the file does not list and adds those it does.  Learned routes are left alone.  Prints the generation in force. |
| `packetctl --check` | Reads the file and prints what `apply` would send, without reaching packetd. |
| `packetctl identity` | Prints the identity in force (`Configuration`). |
| `packetctl routes` | Prints the tables (`RouteStat`). |
| `packetctl route add netrom NEIGHBOUR PORT [QUALITY] [--inp3]` | Adds or changes one static NET/ROM route. |
| `packetctl route add rose PREFIX MASK NEIGHBOUR PORT` | Adds one static ROSE route. |
| `packetctl route remove netrom NEIGHBOUR PORT` | Removes one. |
| `packetctl route remove rose PREFIX MASK NEIGHBOUR PORT` | Removes one. |
| `packetctl route forget NODE` | Forgets a learned NET/ROM destination. |

packetd is reached at `--packetd`, else at the file's `packetd`
address, else at `http://127.0.0.1:50052`.  `--packetd` is a URL or
`unix:` and a socket path; the file's is `address url "URL"` or
`address unix "PATH"`, as every other service address is written.

## The file

```kdl
packetd {
    address unix "/run/packetd/sessions.sock"
}

netrom {
    id "KZ2X"
    alias "KZNODE"
    route "KA5D-7" port="udp0" quality=200 inp3=#true
}

rose {
    callsign "KZ2X"
    address "2403110100"
    route "2403110" via="KA5D-7" port="udp0"
}

arngll {
    address "KZ2X"
}

port "vhf1" {
    callsign "KZ2X-1"
    digipeat "RELAY" "WIDE1-1"
}
```

| Statement | Means |
|---|---|
| `packetd { address unix\|url ... }` | Where packetd serves `packet.v1`. |
| `netrom { id; alias }` | The NET/ROM node: the callsign its links, circuits and NODES are from, and the alias NODES gives it, none when unset.  Without this block packetd runs no NET/ROM. |
| `netrom { route NEIGHBOUR port= quality= inp3= }` | A static NET/ROM route: the neighbour locked on the port at the quality, 0 to 255, and placed and measured by INP3 with `inp3=#true`. |
| `rose { callsign; address ... }` | The ROSE node: its L2 callsign and every X.121 address it answers for, one `address` each.  Without this block packetd runs no ROSE. |
| `rose { route PREFIX via= port= mask= }` | A static ROSE route: calls for addresses beginning with the prefix, 1 to 10 digits, go to the neighbour on the port.  `mask` counts the digits that match, the prefix's length unless given.  Routes for one prefix are tried in the order the file gives them. |
| `arngll { address }` | The station's ARNGLL address. |
| `port NAME { callsign; digipeat ... }` | The port's callsign, the NET/ROM node's or else the ROSE node's when unset, and the aliases it repeats for. |

Each block is optional; a station that only repeats needs one `port`
block (`docs/packetd/stations/n7lem-1`).
