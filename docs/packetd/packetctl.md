# packetctl

packetctl sets packetd's station identity, neighbors and ROSE routes
over `packet.v1` (packet-api.md, "The Station").  It reads them from a
KDL file of its own, `/etc/urf/packetctl.kdl` unless `--config`
names another.  packetd's own configuration holds no callsign, alias,
address, neighbor or route.

`urf::packet::identity` reads the file and applies it (`File`,
`Identity`).  Its `netrom`, `rose`, `arngll`, `port` and `route`
statements are the station configuration's (`docs/stationd/config.md`),
read by the same parser, `urf::packet::identity::parse`; the node's
`alias` is in the `netrom` block in both.

## A station with no node

A pure digipeater, a NET/ROM or ROSE switch, or an ARNGLL relay needs
no program but packetd: no session daemon and no application.
packetctl supplies the identity, neighbors and routes such a station
needs.  Its start-up runs packetd, then `packetctl apply`.  On a full node,
stationd applies the identity, neighbors and routes it derives from the station
configuration (`urf::packetd::identity`), by the same `urf::packet`
operations, when it attaches to packetd and again after packetd
restarts.

## Commands

| Command | Does |
|---|---|
| `packetctl apply` | Sends `Configure` with the file's whole identity, then makes packetd's configured neighbors and ROSE routes the file's: removes those the file does not list and adds those it does.  A route already there stays where it is.  What packetd has learned is left alone.  Prints the generation in force. |
| `packetctl --check` | Reads the file and prints what `apply` would send, without reaching packetd. |
| `packetctl identity` | Prints the identity in force (`Configuration`).  The ROSE node's prefix blocks follow the node, one to a line, as the file gives them. |
| `packetctl neighbors` | Prints the neighbor table, configured and learned (`NeighborStat`). |
| `packetctl routes` | Prints the NET/ROM destinations, the ROSE routes, and the names answered at this station (`RouteStat`). |
| `packetctl neighbor add NEIGHBOR PORT [--via DIGIPEATER]... [--mode MODULATION FRAMING] [--netrom [--quality QUALITY] [--inp3]] [--option NAME]...` | Adds one neighbor, or replaces its settings.  Each `--option` names a workaround for an erratum of the neighbor's: `long-info-fields`, `segment-unnegotiated`, `long-data-packets`, `message-per-packet`, `nointerrupts` or `resend-after-reset` (linux-ax25-errata.md, "Options"). |
| `packetctl neighbor remove NEIGHBOR PORT` | Removes one. |
| `packetctl route add PREFIX MASK NEIGHBOR PORT` | Adds one ROSE route, through a neighbor already configured. |
| `packetctl route remove PREFIX MASK NEIGHBOR PORT` | Removes one. |
| `packetctl route forget NODE` | Forgets a learned NET/ROM destination. |

A ROSE route in the file needs no statement for its neighbor: `apply`
makes the station it goes through a neighbor on its port.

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
    ax25 "KZ2X"
    address "2403110100"
    route "2403110" via="KA5D-7" port="udp0"
    prefix "2080" {
        options {
            message-per-packet
            long-data-packets
        }
    }
}

arngll {
    address "KZ2X"
}

port "vhf1" {
    address "KZ2X-1"
    digipeat "RELAY" "WIDE1-1"
}
```

| Statement | Means |
|---|---|
| `packetd { address unix\|url ... }` | Where packetd serves `packet.v1`. |
| `netrom { id; alias }` | The NET/ROM node: the address its links, circuits and NODES are from, and the alias NODES gives it, none when unset.  Without this block packetd runs no NET/ROM. |
| `netrom { route NEIGHBOR port= quality= inp3= }` | A static NET/ROM route: the neighbor locked on the port at the quality, 1 to 255, and placed and measured by INP3 with `inp3=#true`. |
| `rose { ax25; address ... }` | The ROSE node: the AX.25 address of its links and every X.121 address it answers for, one `address` each.  Without this block packetd runs no ROSE. |
| `rose { route PREFIX via= port= mask= }` | A static ROSE route: calls for addresses beginning with the prefix, 1 to 10 digits, go to the neighbor on the port.  `mask` counts the digits that match, the prefix's length unless given.  Routes for one prefix are tried in the order the file gives them. |
| `rose { prefix PREFIX mask= { options { NAME ... } } }` | A prefix block: the options of calls whose far end's address begins with the prefix, one name to a line, each a workaround for an erratum of the ROSE implementation there: `long-data-packets`, `message-per-packet`, `nointerrupts` or `resend-after-reset` (linux-ax25-errata.md, "Options").  The prefix and `mask` are written as a route's are, and a prefix is given once.  An option that only a neighbor can have is refused, as are a name packetd does not know, a prefix block without options, and an `options` block under a `route`. |
| `arngll { address }` | The station's ARNGLL address. |
| `port NAME { address; digipeat ... }` | The port's address, the NET/ROM node's or else the ROSE node's when unset, and the aliases it repeats for. |
| `port NAME { neighbor ADDRESS via= mode= }` | How a neighbor on the port is reached: the digipeaters on the way, `via="RELAY,W1XX"`, and the modulation and framing of its links, `mode="G3RUH9600 IL2PC"`.  A neighbor a route names without such a line is reached directly, in the port's default mode. |
| `port NAME { neighbor ADDRESS { options { NAME ... } } }` | The neighbor's options, one name to a line, each a workaround for an erratum of the neighbor's: `long-info-fields`, `segment-unnegotiated`, `long-data-packets`, `message-per-packet`, `nointerrupts` or `resend-after-reset` (linux-ax25-errata.md, "Options").  A name packetd does not know is refused. |

Each block is optional; a station that only repeats needs one `port`
block (`docs/packetd/stations/n7lem-1`).
