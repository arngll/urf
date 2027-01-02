# packetctl

packetctl sets packetd's station identity, neighbors, ROSE routes and
named ROSE nodes, and tells packetd to serve its clients and start its
ports.  It also shows what packetd measures on each port ("The ports",
below) and the frames that packetd sends and receives ("Watching the
frames", below), it tests whether a station answers ("Testing a
station", below), it asks a station what it can do ("Asking a station
what it can do", below), and it sends and prints datagrams ("Sending and
receiving datagrams", below).
It configures packetd over `packet.v1.Control` (packet-api.md, "The
Station"), which packetd serves on its control socket.  packetd's own
configuration holds no callsign, alias, address, neighbor or route, so
all of these are given to it once it runs.  packetctl reads them from a
KDL file of its own, which is `/etc/urf/packetctl.kdl` unless `--config`
names another.

`urf::packet::identity` reads the file and applies it (`File`,
`Identity`).  The `netrom`, `rose`, `flexnet`, `arngll`, `reserve` and `port`
statements are the same as those in the station configuration
(`docs/stationd/config.md`), and the same parser,
`urf::packet::identity::parse`, reads both.  In both files, the node's
`alias` goes in the `netrom` block.

## A station with no node

A pure digipeater, a NET/ROM or ROSE switch, or an ARNGLL relay needs
no program but packetd: it runs neither stationd nor an application.
packetctl supplies the identity, neighbors and routes that such a
station needs.  packetd sends and receives nothing until it is told to
start its ports, so the station's start-up runs packetd, then `packetctl
apply`, and then `packetctl up`.
A full node does not need packetctl for this, because stationd derives
the identity, neighbors and routes from the station configuration
(`urf_config::packetd::identity`).  It applies them by the same `urf::packet`
operations and brings packetd up itself, and does both again after
packetd restarts.

## Commands

| Command | Does |
|---|---|
| `packetctl apply` | Makes packetd's configured neighbors, ROSE routes, named ROSE nodes and identity match the file.  It removes the routes and named nodes the file does not list, adds the neighbors, routes and named nodes it does, sends `Configure` with the whole identity from the file, and then removes the neighbors the file does not list.  The identity goes after the neighbors so that a node that starts knows them before it answers them, and it is sent even if packetd refuses a neighbor or a route.  The neighbors are removed last because packetd refuses to remove one that a ROSE route or the FlexNet node in force still names.  Routes for the same prefix end in the order the file gives them: one that packetd has out of that order is removed and added again.  What packetd has learned is left alone.  Prints the generation in force. |
| `packetctl up` | Tells packetd to serve its clients (`ServeClients`) and then to start its ports (`StartPorts`).  Prints a line for each, which says whether it was already done; doing it again has no effect.  If packetd's configuration has no `clients` stanza, as a digipeater's need not, `up` says that no clients are served and starts the ports.  If packetd cannot create the client socket, `up` says so and fails, and does not start the ports. |
| `packetctl --check` | Reads the file and prints what `apply` would send, without connecting to packetd. |
| `packetctl identity` | Prints the identity in force (`Configuration`).  The ROSE node's prefix blocks follow the node, one to a line, in the syntax of the file, and the FlexNet node's neighbors follow it. |
| `packetctl neighbors` | Prints the neighbor table, configured and learned (`NeighborStat`).  A line ends with `opens` and `v20`, `v20+`, `v22-` or `v22` if the switch remembers how the last link to the station opened, in the words of packetd's `peers` block (packet-switch.md, "What a link settled"). |
| `packetctl routes` | Prints the NET/ROM destinations, the ROSE routes, the ROSE nodes that the station names, the FlexNet destinations and the names answered at this station (`RouteStat`).  A FlexNet destination that is held down has `held-down` at the end of its line. |
| `packetctl ports` | Prints a line for each port, with its paclen, the size at which streams are cut, the measured loss and how busy the channel is (`Ports`; "The ports", below). |
| `packetctl neighbor add NEIGHBOR PORT [--via DIGIPEATER]... [--mode MODULATION FRAMING] [--netrom [--quality QUALITY] [--inp3 [--negative-limit TIME\|none]]] [--max-calls CALLS] [--option NAME]...` | Adds a neighbor, or replaces its settings if it is already configured.  `--negative-limit` is `negative_limit` of the file, below.  `--max-calls` sets the highest channel, 1 to 4095, for ROSE calls to and from the neighbor.  It is the range agreed for the link and binds both ends, so for a Linux neighbor it must be at least that system's `rose_maximum_vcs`, 50 unless changed.  Each `--option` names a workaround for an erratum in the neighbor's implementation: `long_info_fields`, `segment_unnegotiated`, `long_data_packets`, `message_per_packet`, `nointerrupts`, `resend_after_reset`, `confirms_collisions`, `nodiagnostics` or `dce_when_restarts_cross`; or is `calls_survive_link_reset`, which keeps the ROSE calls through the neighbor when its AX.25 link starts over (linux-ax25-errata.md, "Options"). |
| `packetctl neighbor remove NEIGHBOR PORT` | Removes a neighbor. |
| `packetctl route add PREFIX MASK NEIGHBOR PORT` | Adds a ROSE route through a neighbor that is already configured. |
| `packetctl route remove PREFIX MASK NEIGHBOR PORT` | Removes a ROSE route. |
| `packetctl route forget NODE` | Forgets a learned NET/ROM destination. |
| `packetctl monitor [PORT]... [--capture FILE]` | Prints each frame that packetd sends or receives on the ports named, or on every port if none is named, until it is interrupted ("Watching the frames", below).  With `--capture` it also saves each frame in a new pcapng file ("Saving the frames", below). |
| `packetctl test STATION PORT --from ADDRESS [--via DIGIPEATER]... [--count N] [--size OCTETS] [--timeout TIME]` | Sends the station AX.25 TEST commands from the address, and prints a line for each with what came back and how long it took ("Testing a station", below). |
| `packetctl query STATION PORT --from ADDRESS [--via DIGIPEATER]... [--timeout TIME]` | Asks the station with an AX.25 XID command which functions and sizes it supports, and prints what it names ("Asking a station what it can do", below). |
| `packetctl send STATION PORT TEXT --from ADDRESS [--via DIGIPEATER]... [--pid PID]` | Sends the text to the station as one AX.25 UI frame ("Sending and receiving datagrams", below).  `--pid` is the PID of the frame, in decimal, and is 240 (0xF0, no layer 3) if not given. |
| `packetctl send STATION PORT TEXT --from ADDRESS --arngll [--relay ADDRESS] [--no-ack]` | Sends the text as one ARNGLL message, through a relay if one is named, and says whether the station acknowledged it. |
| `packetctl recv PORT --from ADDRESS [--arngll] [--timeout TIME]` | Prints each AX.25 UI frame, or with `--arngll` each ARNGLL message, that arrives on the port for the address, until it is interrupted or the time is over. |

A ROSE route in the file does not need a separate statement for its
neighbor.  `apply` configures the station that the route goes through as
a neighbor on the route's port.

packetd has two sockets, and packetctl takes an option for each before
the command: `packetctl --control PATH routes`, `packetctl --server
ADDRESS monitor`.

Every command but `monitor`, `test`, `query`, `send` and `recv` connects
to packetd's control socket, the one that `control` names in packetd's own
configuration.  `--control` gives its path.  Without that option
packetctl uses the `control` line of the file's `packetd` block, which
is written `control unix "PATH"`.  There is no default, and if neither
names a socket, packetctl says so and exits.
Whoever may connect to that socket may reconfigure the station, so the
permissions of its directory decide who can use these commands.

## The ports

`packetctl ports` prints a line for each port, the loopback port `LOCAL`
among them, and ends:

```
$ packetctl ports
vhf0: paclen 236, streams cut at 160, 0.52 frames lost per 1000 octets, channel busy 12%
inet: paclen 256, streams cut at 256
LOCAL: paclen 65535
```

`paclen` is the most that a frame of the port's own traffic carries.
packetd cuts a stream at a smaller size while a port loses frames, and
the size shown is the one that a new link with no digipeaters would start
with, in the port's default mode.  The loss is what the port's links have
measured lately, so a port that has sent no I frames has none.  How busy
the channel is comes from the modem, which packetd asks each time.  A
modem that does not measure it, as ipmodemd does not, or that does not
answer within a second, leaves it out of the line.
[stream-circuits.md](design/stream-circuits.md) says how the loss is
counted and how the size follows from it.

Only the answer to `Ports` gives the three figures that packetd measures.
The event that tells a client of a changed port, `PortChanged`, carries
none of them.

## Watching the frames

`packetctl monitor` is for an operator at a terminal who wants to see
what is on the air.  It prints an entry for each frame as packetd sends
or receives it:

```
$ packetctl monitor vhf0 udp0
14:32:07 rx vhf0  N7LEM>NJ7P via RELAY*,WIDE2-2  I s3 r5 pid=F0 len=12
    Hello, world
14:32:08 tx vhf0  NJ7P>N7LEM via RELAY  RR r4
```

An entry gives the time in UTC, whether the frame was received or sent,
the port, the path and the type of the frame.  What the frame carries is
indented under it.  The node's `LISTEN` command and the web server's
monitor page show the same text, which
[monitor.md](../urf/design/monitor.md) describes in full.  A frame
that packetd cannot decode is shown as its length and its first octets
in hexadecimal.

A program that watches frames is a client of packetd, and packetd does
not serve its clients on the control socket.  `monitor` therefore
connects to the client socket, the one that `clients` names in packetd's
own configuration.  packetctl's file gives that socket's address in the
`server` line of its `packetd` block, and `--server`, which is
`unix:PATH` or a URL, gives another.  There is no default, and if neither
names the socket, packetctl says so and exits.  The client socket exists
once packetd has been told to serve its clients, which `packetctl up` or
stationd does.  Whoever may connect to it may watch; the control socket
is not needed.

packetctl refuses to watch a port that packetd does not have, and says
which ports it has:

```
Error: packetd has no port vhf9; its ports are vhf0, udp0, LOCAL
```

If packetctl reads more slowly than the frames arrive, packetd drops
some, and a line among the entries says how many.  When packetd stops,
`monitor` says that packetd ended the stream of frames and exits with a
failure status.  It does not connect again.

### Saving the frames

`packetctl monitor --capture FILE` saves the frames in a file while it
prints them, so that they can be studied later with a program such as
Wireshark or tcpdump:

```
$ packetctl monitor vhf0 --capture vhf0.pcapng
```

The file is in the pcapng format.  Each frame is saved whole, as it was
on the air but without its frame check sequence, together with the time
at which packetd saw it, to the nanosecond, and whether it was received
or sent.  Each port is an interface of the capture, which has the port's
name and is described in the file when the port's first frame arrives.

An interface in a pcapng file has one link type, and that of a port is
AX.25 (`LINKTYPE_AX25`, 3).  A program that reads the file would take
any other frame on that interface for bad AX.25.  The ARNGLL frames of a
port, and the frames that packetd cannot decode, are therefore saved on
a second interface, which has the port's name followed by ` (not AX.25)`
and the link type `LINKTYPE_USER0`, 147, which the format leaves for
private use.

packetctl writes each frame out to the file as it arrives, so the file
can be read while the capture runs, and is complete up to the last frame
when `monitor` is interrupted.  FILE must not exist yet, so that one
capture never replaces another:

```
Error: vhf0.pcapng already exists; a capture needs a new file
```

The frames that packetd drops because packetctl reads too slowly are
missing from the file too.  The line that says how many is printed among
the entries, and the file does not record it.

## Testing a station

`packetctl test` asks whether a station can be reached, without calling
it.  It sends AX.25 TEST commands, which a station answers by sending
their information field back:

```
$ packetctl test N7LEM vhf0 --from KZ2X-9 --via RELAY
1: 64 octets back in 1.204 s
2: no answer within 10s
3: 64 octets back in 1.310 s
3 sent, 2 answered: least 1.204 s, mean 1.257 s, greatest 1.310 s
```

The time runs from the moment packetd hands the command to the port until
the answer arrives, so it includes the wait for a clear channel and the
repeats of every digipeater in both directions.

`--count` is the number of tests, 3 if not given, with a second between
them.  `--size` is how many octets of information each carries, 64 if not
given; packetd refuses more than the port's longest frame has room for.
The octets are printable ASCII, with the number of the test first, so
that the frames can be told apart in `packetctl monitor`.  `--timeout` is
how long to wait for each answer, with its unit, and is 10 s if not
given.

A station need not return the octets to be there.  One that answers with
none, or with other octets than it was sent, is counted as having
answered, and its line says so:

```
1: 0 octets back in 0.950 s: the answer is empty, and 64 were sent
2: 64 octets back in 1.102 s: they differ from the 64 sent
```

An answer that arrives after its test was given up may be taken for the
next one's, and then differs from it in the number.  Not every station
implements TEST, so one that does not answer may still take a call.
packetctl exits with a failure status if none of the tests was answered.

`test` is a client of packetd like `monitor` and uses the same socket.
It binds the address that `--from` gives for as long as it runs, so the
address must be one that no other program has bound, and must be given: a
station's own programs hold its usual addresses, and a spare SSID serves.
A station that calls the address meanwhile gets no answer.  The test
leaves alone any link with the station.

## Asking a station what it can do

`packetctl query` sends a station the XID command with which packetd
would begin a call to it, and prints what the station names in its
answer.  No call is made:

```
$ packetctl query N7LEM vhf0 --from KZ2X-9
N7LEM answered with an XID in 1.204 s
modulo: 128
reject: SREJ/multi-SREJ
segmentation: no
longest information field: 256 octets
window: 32 frames
acknowledgment timer T1: 4096 ms
retries N2: 10
```

A station may leave any of these out, and packetctl prints no line for
what it leaves out.  `longest information field` and `window` are what
the station can receive.  `compression: yes` is printed for a station
that offers LinBPQ's compression.

A station that speaks only AX.25 2.0 refuses the command:

```
N7LEM refused the XID with FRMR in 1.204 s: as far as this shows, it speaks AX.25 2.0 only
```

The refusal does not prove it, since a station may also answer DM to any
command while there is no link.  An XID that cannot be read is shown as
its length and its octets in hexadecimal.

`--from`, `--via` and `--timeout` are those of `test`, and `query` uses
the same socket.  The command is sent once, or twice to a station that
answers the first with FRMR, because LinBPQ reads part of the frame in
the other order.  The timeout covers both.  If the station does not
answer in that time, packetctl says so and exits with a failure status;
a refusal is an answer.  packetd refuses the query while it has a link
with the station from the same address, or a call between them is being
made.

## Sending and receiving datagrams

`packetctl send` sends one datagram, without a call.  It is an AX.25 UI
frame, or with `--arngll` an ARNGLL message:

```
$ packetctl send CQ vhf0 "hello all" --from KZ2X-9 --via RELAY
sent to CQ on port vhf0
$ packetctl send N7LEM vhf0 "hello" --from KZ2X --arngll
acknowledged by N7LEM on port vhf0, try 1
```

Nothing acknowledges a UI frame, so `send` says only that packetd took it.
packetd sends an ARNGLL message again until the station acknowledges it or
the tries of the port are used up.  If no acknowledgment came, packetctl
says so and exits with a failure status.  With `--no-ack` the message
asks for none and goes once.

`packetctl recv` prints the datagrams that arrive on a port, one to a
line:

```
$ packetctl recv vhf0 --from KZ2X --arngll
listening on port vhf0
ARNGLL N7LEM > KZ2X via VK2DOT, from relay on port vhf0: hello
```

It binds the address that `--from` gives for as long as it runs, as `test`
does, and says on standard error when it has.  A control character in a
datagram is printed as a dot, because the text comes from the air and could
otherwise change the settings of the terminal.  `recv` runs until it is
interrupted, or for the time that `--timeout` gives.

## The file

```kdl
operator "KZ2X-7"

packetd {
    control unix "/run/packetd-control/control.sock"
    server unix "/run/packetd/client.sock"
}

netrom {
    id "KZ2X"
    alias "KZNODE"
    route "KA5D-7" port="ka5d" quality=200 inp3=#true
}

rose {
    ax25 "KZ2X"
    address "2403110100"
    route "2403110" via="KA5D-7" port="ka5d"
    node "2403110300" "N7LEM-9"
    prefix "2080" {
        options {
            message_per_packet
            long_data_packets
        }
    }
}

flexnet {
    id "KZ2X-3"
    highest_ssid 9
    neighbor "DB0FHN" port="vhf1"
    neighbor "N7LEM" port="ka5d" passive=#true
    neighbor "VK2DOT" port="vhf1" relaxed=#true
}

arngll {
    address "KZ2X"
}

reserve {
    address netrom "KZ2X-5"
    address rose "2403110101"
}

port "vhf1" {
    address "KZ2X-1"
    digipeat "RELAY" "WIDE1-1"
}
```

| Statement | Means |
|---|---|
| `operator ADDRESS` | The address that `call` calls from when it is not given one (call.md).  packetctl itself does not use it, and the line may be left out. |
| `packetd { control unix ... }` | packetd's control socket, the one that `control` names in packetd's own configuration. |
| `packetd { server unix\|url ... }` | packetd's client socket, the one that `clients` names in packetd's own configuration.  Only `monitor`, `test`, `query`, `send` and `recv` use it, and the line may be left out. |
| `netrom { id; alias }` | The NET/ROM node.  `id` is the address that its links, circuits and NODES broadcasts come from, and `alias` is the alias that NODES gives it; without `alias` it has none.  Without this block packetd runs no NET/ROM. |
| `netrom { route NEIGHBOR port= quality= inp3= negative_limit= }` | A static NET/ROM route.  The neighbor is locked on the port at the quality given, 1 to 255, and packetd brings up the link to it and keeps it up.  With `inp3=#true`, packetd also measures the link with INP3.  `negative_limit="30s"`, which only a neighbor with `inp3=#true` can have, is how long the link may take to accept word that a node is lost or further away.  When it takes longer, packetd drops the link and makes it again, as INP3 asks.  The limit is a time more than zero, with its unit, and is 10 s if not given; a slow link with a large window may need more.  `negative_limit="none"` leaves a slow link up (interop-gaps.md, "INP3 without a limit for negative news"). |
| `rose { ax25; address ... }` | The ROSE node: the AX.25 address of its links, and every X.121 address it answers for, with one `address` for each.  Without this block packetd runs no ROSE. |
| `rose { route PREFIX via= port= mask= }` | A static ROSE route: calls for addresses that begin with the prefix, 1 to 10 digits, go to the neighbor `via` on the port.  `mask` is the number of digits that must match, and defaults to the length of the prefix.  Routes for the same prefix are tried in the order the file gives them. |
| `rose { node X121 AX25 }` | A ROSE node that a caller can reach: its ten-digit X.121 address and its AX.25 address.  packetd gives the list to its clients and routes nothing by it, so a call to the node needs a `route` for its address.  An AX.25 address may be given only once, and two may name one X.121 address. |
| `rose { prefix PREFIX mask= { options { NAME ... } } }` | A prefix block: the options for calls whose far end has an address that begins with the prefix, one name to a line.  Each is a workaround for an erratum in the ROSE implementation there: `long_data_packets`, `message_per_packet`, `nointerrupts`, `resend_after_reset` or `confirms_collisions` (linux-ax25-errata.md, "Options").  The prefix and `mask` are written as they are for a route, and a prefix may be given only once.  packetctl refuses an option that only a neighbor can have, a name packetd does not know, a prefix block without options, and an `options` block under a `route`. |
| `flexnet { id; highest_ssid }` | The FlexNet node.  `id` is the address that its links to the neighbors come from, and may be the NET/ROM node's `id` or the ROSE node's `ax25`.  The node answers for the SSIDs from that of `id` to `highest_ssid`, which is 0 to 15 and not below it; without `highest_ssid` it answers for `id` alone.  Without this block packetd runs no FlexNet. |
| `flexnet { neighbor NEIGHBOR port= passive= relaxed= }` | A FlexNet node on the port, which `apply` also configures as a neighbor.  packetd places the link to it, or with `passive=#true` only answers it.  With `relaxed=#true` packetd is relaxed about the rules of the routing link for this neighbor, which is meant for one that runs (X)Net (flexnet.md, "Neighbors that run (X)Net").  Both are `#false` if left out.  A neighbor may be given only once, and may not be an address in the node's own range. |
| `arngll { address }` | The station's ARNGLL address. |
| `reserve { address netrom ADDRESS }` | A further NET/ROM address of the station's, with one line for each.  Every address where a program receives NET/ROM calls has to be listed here unless it is the node's `id`, because packetd refuses a program that binds any other.  packetd takes no NET/ROM route to it from a neighbor, whatever a broadcast says, and refuses a call to it while no program has it bound.  Adding an address does not restart NET/ROM.  Taking one away does, which ends every NET/ROM circuit, and packetd closes the endpoints bound there. |
| `reserve { address rose ADDRESS }` | A further X.121 address of the station's, held for a program other than the node.  packetd adds it to those of the `rose` block, and a program can bind a ROSE endpoint only at one of them all. |
| `port NAME { address; digipeat ... }` | The port's own address, and the aliases it repeats frames for.  A port without `address` uses the NET/ROM node's address or, if there is no NET/ROM node, the ROSE node's, or, if there is neither, the FlexNet node's lowest. |
| `port NAME { options { long_info_fields } }` | Every station on the port may send information fields of up to 260 octets, whether or not it is a neighbor (linux-ax25-errata.md, R1).  It is the only option that a port can have; any other name is refused. |
| `port NAME { neighbor ADDRESS via= mode= max_calls= }` | How a neighbor on the port is reached: the digipeaters on the way, as in `via="RELAY,W1XX"`, and the modulation and framing of its links, as in `mode="G3RUH9600 IL2PC"`.  A neighbor that a route names, but that has no such line, is reached directly and in the port's default mode.  `max_calls=254` sets the highest channel, 1 to 4095, for ROSE calls to and from the neighbor: packetd places none above it, and answers one the neighbor places there with a DIAGNOSTIC packet.  Without it any channel up to 4095 is used.  The limit is the range of channels agreed for the link, as X.25 has it, and it binds both ends.  A RATS ROSE switch accepts channels only up to 254.  For a Linux neighbor it must be at least that system's `rose_maximum_vcs`, which is 50 unless it has been changed. |
| `port NAME { neighbor ADDRESS { options { NAME ... } } }` | The neighbor's options, one name to a line.  Each is a workaround for an erratum in the neighbor's implementation: `long_info_fields`, `segment_unnegotiated`, `long_data_packets`, `message_per_packet`, `nointerrupts`, `resend_after_reset`, `confirms_collisions`, `nodiagnostics` or `dce_when_restarts_cross`; or is `calls_survive_link_reset`, which keeps the ROSE calls through the neighbor when its AX.25 link starts over (linux-ax25-errata.md, "Options").  A name packetd does not know is refused. |

A node that runs packetd without stationd has only this file to say which
addresses are the station's, so the operator reserves each one that a
program will use.  AX.25 addresses are not routed and need no
reservation, so `reserve` has no line for them.  packetctl refuses a file
that reserves an address the `netrom` or `rose` block already gives, and
one that reserves an address of a protocol for which it has no block.

Every block is optional.  A station that only repeats needs just one
`port` block (`docs/packetd/stations/n7lem-1`).
