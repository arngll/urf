# axinetd: a configuration file, and channels with several routes

## The problem

axinetd is told everything on its command line: where it serves the
modem interface, the UDP address it sends from, and each channel with
its peer.  And a channel has exactly one peer.  A station with a dozen
AXUDP peers therefore has a dozen `--peer` arguments on one line of
`station.kdl`, a dozen `port` blocks in `packetd.kdl` that differ only
in their names, and no place for a note about any of them.

The station this was written for ran ax25ipd before, with one AX.25
port for all of its Internet peers and a `route` line in `ax25ipd.conf`
for each.  That is the arrangement an operator expects, and it is what
LinBPQ's BPQAXIP port is too.  axinetd should offer it: a channel with
a set of routes, described in a file that axinetd reads itself.

## Why a channel has one peer today

A channel with one peer is a wire between two stations.  axinetd sends
every frame transmitted on the channel to that peer and never looks
inside a frame to decide where it goes.  That kept axinetd small, and it
moved the cost to the operator, who writes a channel and a port for
every peer.  It also made a port of packetd's stand for a neighbor,
which is not what a port is anywhere else: a radio port has every
station on the frequency.

## The file

It is axinetd's own file, as `packetd.kdl` is packetd's and
`timberwolf.kdl` is timberwolf's, and not a stanza of the station's
configuration.  packetd and its modems run without stationd, on a
digipeater that has no services, and a program that has to work there
cannot depend on stationd to hand it its configuration.  stationd
starts axinetd with the file as its one argument, as it starts packetd:

```kdl
programs {
    axinetd "axinetd" "/etc/urf/axinetd.kdl"
}
```

The file:

```kdl
// /etc/urf/axinetd.kdl: AX.25 over the Internet, where ax25ipd was.

// Where packetd finds this modem.  packetd.kdl names the same socket in
// a `modem` block.
listen unix "/run/urf/axinetd/axinetd.sock"

// The sockets axinetd has on the Internet, each with a name that the
// routes below use.
socket "udp0" bind udp "*" 10093
socket "udp1" bind udp "127.0.0.1" 10094
socket "tcp0" bind tcp "*" 10093

// The stations reached over the Internet, which were ax25ipd.conf's
// routes.  packetd.kdl has one port for the channel.
channel "inet" {
    route "kz2x-12" udp "udp1" "localhost"          10095
    route "kz2x-13" udp "udp0" "pi1.kz2x.ampr.org"  10093
    route "kw1u"    udp "udp0" "kw1u.net"           10093
    route "hb1bbs"  udp "udp0" "hb1bbs.net"         93
    route "gb7xyz"  tcp connect "gb7xyz.example.net" 8093
    route "gb7zyx"  tcp listen "tcp0" "gb7zyx.ampr.org"
}

// F6BVP, Paris: the ROSE test link (FPAC on Linux).  A channel of its
// own, so that its port in packetd.kdl can have the window he asked for
// and no NET/ROM.
channel "f6bvp" {
    route "f6bvp" udp "udp0" "f6bvp.org" 10096
}
```

`listen` is the address of the modem interface, written as the other
files write an address: `unix` and a path, or `tcp` with a host and a
port.  It is required.

`mtu` is the largest frame a peer reads, 500 when left out, as on the
command line.  It does not limit what axinetd reads.  On a TCP connection
that limit is what a datagram could carry, 65,535 octets before escaping,
and axinetd closes a connection on which a longer frame arrives and makes
or accepts another.

### Sockets

`socket` names a socket and says what it is bound to: `udp` or `tcp`, a
host and a port number.  A UDP socket is the one its routes send from
and receive on.  A TCP socket is where axinetd accepts connections.  A
station may have several of each, as the one above has a second UDP
socket on the loopback address.  axinetd refuses a socket that no route
uses, and two sockets with one name or one address.

The host `"*"` is every address of the machine, IPv4 and IPv6.  axinetd
binds one socket of each family under the one name, and not a single
IPv6 socket that also carries IPv4, because not every system has those
(OpenBSD does not).  A machine may lack one of the families, as one does
whose kernel has IPv6 switched off: the kernel then refuses to make a
socket of that family or to bind its unspecified address
(`EAFNOSUPPORT` or `EADDRNOTAVAIL`).  axinetd logs once that the socket
is without that family and uses the other.  It does not start if
neither family can be opened, or if one that the machine has cannot be
bound, because the port is taken, for example.

A socket bound to one address has that address's
family alone.  When a route's host is a name, axinetd takes the
addresses in the order the resolver gives them and uses the first whose
family the route's socket has, which for a `"*"` socket with both
families is the first.  axinetd refuses a file in which a route's host is
an IP address of a family its socket cannot have.  It cannot know from
the file what the machine lacks, so when a `"*"` socket is without a
family, a route to an address of that family is accepted, and each frame
sent there is refused.

### Channels and routes

`channel` names a channel, which is a port's `channel` in `packetd.kdl`.
Each `route` in it says where a station on that channel is.  The
route's name is the station, as the first word of a `route` line in
`ax25ipd.conf` is: an address such as `"kz2x-12"`, or a callsign alone,
which stands for the callsign with every SSID.  Case does not matter.
The rest of the line is how frames for that station travel.

| Route | Then | What it is |
| --- | --- | --- |
| `udp` | socket, host, port number | AXUDP.  Frames go to that host and port number from the named UDP socket, and a datagram that arrives there from the host is a frame received.  The host is an IP address or a DNS name, which axinetd looks up when it starts and every five minutes after. |
| `tcp connect` | host, port number | A station that listens for TCP.  axinetd connects, as LinBPQ's `TCP-Master` does, and looks the name up each time it connects. |
| `tcp listen` | socket, host | A station that connects to the named TCP socket, as to LinBPQ's `TCP-Slave`.  It is known by the address it connects from. |
| `kiss listen` | socket, host | A KISS host that connects to the named TCP socket, as to a TNC's TCP port, and is known by the address it connects from. |

A file needs at least one channel, and a channel at least one route.
Two channels may not have one name, nor two routes of one channel.
This includes the name `"*"`, which the section on strangers and the one
on choosing a route describe: a channel has at most one route that names
no station.  A second host whose station is not known is given a name
once the station is, or a channel of its own until then.
Several routes of a channel may have the same socket, host and port
number under different names, which is how a host with several stations
is written.  Routes of two channels may not, since axinetd could not
say which channel a datagram from there belongs to.  axinetd refuses a key it does not
know, with the line it is on, as the other programs do.

`axinetd --check FILE` reads the file, prints what it understood, and
exits without binding a socket or looking up a name.

### Strangers

A route whose host is `"*"` takes whatever arrives on its socket from
an address no other route has, IPv4 or IPv6.  It has no station to
name, so its name is `"*"`: any station, from anywhere.

```kdl
channel "inet" {
    route "kw1u" udp "udp0" "kw1u.net" 10093
    route "*"    udp "udp0" "*"
}
```

Without such a route a datagram from an unknown address is dropped, as
it is today, and with one it is a frame received on that channel.
axinetd then knows the address as it knows a configured one: it learns
the stations there, as the next section says, and sends them their
frames and the channel's broadcasts.  The same host on a `tcp listen` or `kiss listen` route
accepts a connection from anywhere.  A socket may have one such route.
It has one connection at a time, as every TCP route does, and the newest
takes the place of the one before it, whichever host each is from.  Hosts
that are to be connected at the same time need a route each.

A stranger is forgotten after an hour in which nothing arrived from its
address, and axinetd keeps at most 64 of them for a socket, forgetting
the one heard least recently to make room.  Both bounds are there so
that a flood of forged datagrams cannot fill the table or turn the
station's broadcasts into traffic aimed at someone else for long.
This is an open door all the same: anyone who can send a datagram to
the socket is on the channel, which is why it takes a line in the file.

LinBPQ's BPQAXIP port has the same choice.  Its `MAP` lines name a
callsign and where it is, and a frame from a callsign that no line
names is dropped unless the port says `AUTOADDMAP`, which adds an entry
for the sender's address and brings it up to date when that address
changes.

## Which route a frame goes to

Once a channel has several routes, something has to choose among them
for each frame packetd transmits.  A frame is for the next station that
has to handle it: the first digipeater in its path that has not
repeated it, or its destination if there is none.  axinetd looks for
that station in three places, in this order.

The first is the routes' names.  A route named with an address is for
that address alone, and a route named with a callsign is for every SSID
of it that no other route names, so the more specific name wins:

```kdl
channel "inet" {
    route "kw1u"   udp "udp0" "kw1u.net"     10093
    route "kw1u-7" udp "udp0" "bbs.kw1u.net" 10093
}
```

Here a frame for KW1U-7 goes to the second route and a frame for KW1U,
KW1U-3 or any other SSID to the first.  This is what ax25ipd does with
two differences.  ax25ipd takes the first line that matches, so the
specific line has to come before the general one, and here the order of
the lines does not matter.  And ax25ipd reads a callsign with no SSID
and one with SSID 0 as the same thing, a match for every SSID, so it
cannot route SSID 0 by itself; here `"kw1u"` is every SSID and
`"kw1u-0"` is that one.

The second is what axinetd has learned, as an Ethernet switch learns.
When a frame arrives from some address, the stations that have already
handled it (its source, and each digipeater that has repeated it) are
at that address, and axinetd remembers so unless a route names the
station.  That is how it finds a station behind a `"*"` route, which no
line can name, and a station at a named host that the file does not
list.  A learned station that is heard later from another address moves
there.  A named station does not move: a frame that claims to be from
it and comes from somewhere else is still a frame received, and frames
for the station keep going where the file says.

A learned station is forgotten after an hour in which no frame came from
it, and a channel remembers at most 1024, forgetting the one heard
longest ago to make room for another.  The bounds are there as they are
for strangers: the source address of a frame is whatever its sender
writes, so one sender that invents them could otherwise fill the table.
Forgetting a station costs little, since the next frame for it goes to
every address of the channel, as the next paragraph says, and the station
is learned again from its answer.  A station that a route names is never
forgotten.

The third is everyone.  A frame for a station that no route names and
that axinetd has not learned goes to every address of the channel, once to
each.  That is how a NODES broadcast or a beacon reaches every peer,
since nothing is ever heard from NODES, with no list of broadcast
addresses and no flag on the routes that take them, both of which
ax25ipd needs.  It is also how the first frame to an unnamed station
finds it.  ax25ipd's `default` route has no counterpart, because a
frame with nowhere to go already goes to all.

What axinetd has learned is gone when it restarts.  It is a property of
the channel and stays inside axinetd: packetd sees a channel with
stations on it, as it sees a radio channel.

A frame received from one address is not sent on to the others.
axinetd is a modem with several stations on its channel, not a
repeater.

A route with a host may be named `"*"` too.  It names no station, so
every station at its address is learned.  That is what a route given by
an option is, as the section on the options says.

## What packetd sees

Nothing new.  A channel is a channel, and `packetd.kdl` has a port for
each:

```kdl
modem "inet" {
    address unix "/run/urf/axinetd/axinetd.sock"
}

port "inet" {
    modem "inet"
    channel "inet"
    modulation "AFSK1200"
    framing "HDLC"
    netrom {
        quality 200
    }
}

port "f6bvp" {
    modem "inet"
    channel "f6bvp"
    modulation "AFSK1200"
    framing "HDLC"
    window-size 2
    netrom {
        enabled #false
    }
}
```

The station above goes from thirteen ports to three.  What is said of
one neighbor stays where it is: `station.kdl`'s `port "f6bvp" { neighbor
"F6BVP-11" { options { … } } }`, a static route's `port=`, and
`packetd.kdl`'s `peers` table all name stations, not routes.  A setting
of the port itself (its window, its frame size, whether NET/ROM runs on
it and at what quality) applies to every station on the channel, which
is the reason to give a route a channel of its own.

## The options

The options stay as they are, for the tests and for trying a route by
hand, and say less than the file can: one UDP socket (`--bind`), and
`--peer`, `--tcp-connect`, `--tcp-listen` and `--kiss-listen`, each
`name=host:port`, where the name is the channel's.  A route given by an
option names no station, as a route named `"*"` in the file, so its
stations are learned.  An option that names a channel twice adds a
second route to it, so a test that gives each channel one peer reads as
it does now, and a test of a channel with several needs no file.
axinetd is given a file or it is given these options, and refuses both
together, so that there is never a question of which of two answers it
took.

`--port-file` may accompany either.  It says nothing of sockets or
routes: it names a file in which axinetd writes the address of each
socket it has bound, so that a test can bind port 0 and learn the port
axinetd was given.  The modem interface is listed there as `modem` when
it is served over TCP, and a socket of the configuration file as
`socket.NAME`, where `NAME` is its name in the file.  A socket may
therefore have any name, `modem` included, and its entry cannot be
mistaken for another's.

`--peer` keeps its name.

## What changes elsewhere

`docs/stationd/config.md` says that `programs.axinetd` takes the file.
`docs/packetd/design/ax25-netrom-architecture.md` describes the file,
the learning and the strangers where it describes axinetd.  The KZ2X
example under `docs/stationd/stations/kz2x/` gets an `axinetd.kdl` and
loses its per-peer ports.  The tests that give a channel one peer do
not change; new ones cover a channel with several routes, an address
and its callsign named on different routes, a learned station that
moves and a named one that does not, a socket of both families, and a
stranger.
