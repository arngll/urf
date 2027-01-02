# ipmodemd: a configuration file, and channels with several routes

## The problem

ipmodemd is an IP modem: it carries packetd's frames over UDP and TCP as
timberwolf carries them over the air.  A station may have a dozen AXUDP
peers.  ipmodemd has to be told where each of them is, along with the UDP
address it sends from and where it serves the modem interface.  If each
peer were a channel, `packetd.kdl` would need a dozen `port` blocks that
differ only in their names.  And if all of this were on ipmodemd's
command line, it would be one long line of `station.kdl` with no place for
a note about any of the peers.

The station this was written for ran ax25ipd before, with one AX.25
port for all of its Internet peers and a `route` line in `ax25ipd.conf`
for each.  That is the arrangement an operator expects, and it is what
LinBPQ's BPQAXIP port is too.  ipmodemd therefore offers it: a channel with
a set of routes, described in a file that ipmodemd reads itself.

## Why a channel has several routes

A channel with one peer is a wire between two stations.  ipmodemd could
send every frame transmitted on it to that peer and never look inside a
frame to decide where it goes.  ipmodemd would be smaller for it, and the
operator would pay, by writing a channel and a port for every peer.  A
port of packetd's would also stand for a neighbor, which is not what a
port is anywhere else: a radio port has every station on the frequency.

## The file

It is ipmodemd's own file, as `packetd.kdl` is packetd's and
`timberwolf.kdl` is timberwolf's, and not a stanza of the station's
configuration.  packetd and its modems run without stationd, on a
digipeater that has no services, and a program that has to work there
cannot depend on stationd to hand it its configuration.  stationd
starts ipmodemd with the file as its one argument, as it starts packetd:

```kdl
programs {
    ipmodemd "ipmodemd" "/etc/urf/ipmodemd.kdl"
}
```

The file:

```kdl
// /etc/urf/ipmodemd.kdl: AX.25 over the Internet, where ax25ipd was.

// Where packetd finds this modem.  packetd.kdl names the same socket in
// a `modem` block.
listen unix "/run/urf/ipmodemd/ipmodemd.sock"

// The sockets ipmodemd has on the Internet, each with a name that the
// routes below use.
socket "udp0" bind udp "*" 10093
socket "udp1" bind udp "127.0.0.1" 10094
socket "tcp0" bind tcp "*" 10093

// The stations reached over the Internet, which were ax25ipd.conf's
// routes.  packetd.kdl has one port for the channel.
channel "inet" {
    broadcast "NODES" "QST"
    route "kz2x-12" udp "udp1" "localhost"          10095
    route "kz2x-13" udp "udp0" "pi1.kz2x.ampr.org"  10093
    route "kw1u"    udp "udp0" "kw1u.net"           10093
    route "hb1bbs"  udp "udp0" "hb1bbs.net"         93
    route "gb7xyz"  tcp connect "gb7xyz.example.net" 8093
    route "gb7zyx"  tcp listen "tcp0" "gb7zyx.ampr.org"
    route "g8pzt"   xaxtcp connect "g8pzt.ath.cx" 9393 alias="KIDDER" from="KZ2X-10"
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

`mtu` is the largest frame a peer reads, 500 when left out.  It does
not limit what ipmodemd reads.  On a TCP connection that limit is what
a datagram could carry, 65,535 octets before escaping, and ipmodemd
closes a connection on which a longer frame arrives and makes or
accepts another.  The length field of an AXTCP record cannot say more
than that.

### Sockets

`socket` names a socket and says what it is bound to: `udp` or `tcp`, a
host and a port number.  A UDP socket is the one its routes send from
and receive on.  A TCP socket is where ipmodemd accepts connections.  A
station may have several of each, as the one above has a second UDP
socket on the loopback address.  ipmodemd refuses a socket that no route
uses, and two sockets with one name or one address.

The host `"*"` is every address of the machine, IPv4 and IPv6.  ipmodemd
binds one socket of each family under the one name, and not a single
IPv6 socket that also carries IPv4, because not every system has those
(OpenBSD does not).  A machine may lack one of the families, as one does
whose kernel has IPv6 switched off: the kernel then refuses to make a
socket of that family or to bind its unspecified address
(`EAFNOSUPPORT` or `EADDRNOTAVAIL`).  ipmodemd logs once that the socket
is without that family and uses the other.  It does not start if
neither family can be opened, or if one that the machine has cannot be
bound, because the port is taken, for example.

A socket bound to one address has that address's
family alone.  When a route's host is a name, ipmodemd takes the
addresses in the order the resolver gives them and uses the first whose
family the route's socket has, which for a `"*"` socket with both
families is the first.  ipmodemd refuses a file in which a route's host is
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
| `udp` | socket, host, port number | AXUDP.  Frames go to that host and port number from the named UDP socket, and a datagram that arrives there from the host is a frame received.  The host is an IP address or a DNS name, which ipmodemd looks up when it starts and every five minutes after. |
| `tcp connect` | host, port number | A station that listens for TCP.  ipmodemd connects, as LinBPQ's `TCP-Master` does, and looks the name up each time it connects. |
| `tcp listen` | socket, host | A station that connects to the named TCP socket, as to LinBPQ's `TCP-Slave`.  It is known by the address it connects from. |
| `kiss listen` | socket, host | A KISS host that connects to the named TCP socket, as to a TNC's TCP port, and is known by the address it connects from. |
| `xaxtcp connect` | host, port number, `alias=`, `from=` | An XRouter node that is an AXTCP server.  ipmodemd connects, and looks the name up each time, as for `tcp connect`.  `alias` is the server's NET/ROM alias and `from` the address this station gives it; the section on AXTCP describes both. |

ipmodemd binds its sockets and then looks up the host name of every `udp`
route, all at the same time.  It serves the modem interface once each of
those lookups has ended, whether it found an address or failed.  packetd
sends its first NODES broadcast on a port when it reaches the port's
modem, so a modem that answered before it knew its peers' addresses would
have nowhere to send that broadcast.  A name that does not resolve holds
ipmodemd up only for as long as the system's resolver tries: with the
usual settings of `resolv.conf`, five seconds and two attempts for each
name server.  A peer whose name is found only by a later lookup misses the
first broadcast and hears the next.

A TCP route has one connection, which ipmodemd makes or takes again
whenever it is lost.  A connection that lasted five seconds or more is
made again at once.  One that was lost sooner counts as an attempt that
failed, as one that could not be made does, and ipmodemd waits before the
next: a tenth of a second at first and twice as long after each failure,
up to five seconds, with as much again added at random.  A host that
accepts connections and closes them is therefore not called without
pause.  A route that listens waits in the same way before it takes its
peer's next connection.

`broadcast` names the destinations whose UI frames every station on the
channel should hear.  There is at most one such line in a channel, and a
channel without it has no broadcasts.  A destination is written as a
route's name is: `"NODES"` is NODES with every SSID, and `"NODES-0"` is
that address alone.  The name `"*"` is refused here, because it would
make every destination a broadcast.

ARNGLL has group addresses of its own, the broadcast address and the
multicast addresses.  They are not callsigns, so the line cannot name
them, and it allows them all with a property instead:

```kdl
channel "test" {
    broadcast "NODES" "QST" arngll=#true
    route "peer" udp "udp0" "127.0.0.1" 10094
}
```

Without `arngll=#true` no ARNGLL frame goes to more than one address.  A
channel that carries only ARNGLL says `broadcast arngll=#true` and names
no destination.  A line that names none and does not say `arngll=#true`
is refused.

A file needs at least one channel, and a channel at least one route.
Two channels may not have one name, nor two routes of one channel.
This includes the name `"*"`, which the section on strangers and the one
on choosing a route describe: a channel has at most one route that names
no station.  A second host whose station is not known is given a name
once the station is, or a channel of its own until then.
Several routes of a channel may have the same socket, host and port
number under different names, which is how a host with several stations
is written.  Routes of two channels may too, if they are `udp` routes
with different names, and the names then say which channel a frame from
there belongs to, as the section on receiving describes.  If the names are
the same too, the routes are refused, because a frame from that station
would belong to both channels.  A TCP connection belongs to one route, whatever
stations send frames over it, so ipmodemd refuses `tcp listen` and
`kiss listen` routes of two channels with one socket and host.

ipmodemd refuses a key it does not know, with the line it is on, as the
other programs do.

`ipmodemd --check FILE` reads the file, prints what it understood, and
exits without binding a socket or looking up a name.  A channel's
broadcast destinations are on a line before its routes, with
`arngll=#true` after them, or alone, if the channel allows ARNGLL's
groups:

```
channel inet broadcast: NODES QST
channel inet route KW1U: udp to kw1u.net:10093 from udp0
channel inet route G8PZT: xaxtcp connect to KIDDER at g8pzt.ath.cx:9393 from KZ2X-10
```

### AXTCP

XRouter has a TCP framing of its own, which it calls AXTCP, and several
public XRouter nodes run a server for it.  It is not the framing of a
`tcp connect` route, which is LinBPQ's: AXTCP puts no FEND between frames
and escapes nothing.  An `xaxtcp connect` route makes ipmodemd a client of
such a server.  The keyword begins with an `x`, for XRouter, because
LinBPQ's framing is called AX/TCP as well, and that is the one a `tcp`
route speaks.  ipmodemd is not a server itself, so another AXTCP client
cannot connect to it.

```kdl
route "G8PZT" xaxtcp connect "g8pzt.ath.cx" 9393 alias="KIDDER" from="KZ2X-10"
```

What is known of AXTCP comes from XRouter's manual, in its AXTCP(9) and
AXTCP-IFACE(6) pages, and from one independent description.  They say
that the client makes the connection, and that each frame on it is a
two-octet length, the AX.25 frame, and a two-octet CRC.  The independent
description says that the length is big-endian.  The first packet
"needs to have your alias in the destination field, and your callsign in
the source field, the control field can be anything, and the CRC must
match."  XRouter's own client is configured with the NET/ROM alias of the
server, a host and a port number.  No port number is conventional.

The manual leaves the rest open, and ipmodemd does what seems most likely.
None of the following has been tried against a real server, so it is the
place to look when one does not answer:

- The manual gives the length as "(framelength-2)" and does not say what
  the frame length includes.  ipmodemd counts the octets that follow the
  length, which are the frame and its CRC, and not the length itself.
- The independent description calls the CRC "AX.25 CRC16", and the order
  of its octets is not stated.  ipmodemd uses the one it puts after a frame
  for LinBPQ and ax25ipd, CRC-16/X.25 with the low octet first.
- "Your alias" could be the alias of either end.  ipmodemd takes it to be
  the server's, because that is the alias XRouter's client is configured
  with.  The first frame on every connection therefore
  goes from the address in `from` to the alias in `alias`.  The alias is
  written in the address field as a callsign is, padded with spaces to six
  characters, with SSID 0.
- Since the control field can be anything, the first frame is a UI frame
  (control 0x03) with PID 0xF0 and no information.
- The manual describes no keepalive, no timeout and no rule for connecting
  again.  ipmodemd sends nothing on the connection that is not a frame.  It
  finds a dead connection by the limits it sets on every TCP connection,
  connects again as it does for `tcp connect`, and sends the first frame
  again before any other.

A record whose CRC does not agree with its frame is skipped, and the next
is read.

`alias` and `from` are both required on an `xaxtcp` route and refused on
any other.  They are written on the route because the alias is a fact
about that server, and because ipmodemd's file says nowhere else what this
station's address is: ipmodemd runs without stationd, and no other route
needs the address.  The alias has one to six letters and digits, which are
the characters that an AX.25 address field can hold.  The route's name is
still the station that frames are for, as on any route, and need not be
the alias.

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
ipmodemd then knows the address as it knows a configured one: it learns
the stations there, as the next section says, and sends them their
frames and the broadcasts that the channel names.  The same host on a
`tcp listen` or `kiss listen` route accepts a connection from anywhere.
A socket may have one such route.  It has one connection at a time, as
every TCP route does, and the newest takes the place of the one before
it, whichever host each is from.  Hosts that are to be connected at the
same time need a route each.

A stranger is forgotten after an hour in which nothing arrived from its
address, and ipmodemd keeps at most 64 of them for a socket, forgetting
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
has to handle it.  For an AX.25 frame that is the first digipeater in
its path that has not repeated it, or its destination if there is none.
For an ARNGLL frame it is the relay, if the frame has one that has not
sent it yet, or else its destination.  An ARNGLL acknowledgment names
no destination, and is for the station whose frame it answers.
ipmodemd is meant to know where each station is, and a channel only
groups the stations that packetd reaches through one port.  The
addresses of a channel are other people's hosts, so a frame for one
station is not theirs to receive, and least of all a connect request,
which each of them may answer.  A frame goes to the first of these that
applies:

1. every address of the channel, once each, if the frame is a broadcast
   that the channel's `broadcast` line allows;
2. the route that names the station;
3. the address the station was last heard from, or, for an ARNGLL
   acknowledgment, the address the frame it answers came from.

If none applies, the frame is not sent.

The first is for broadcasts.  In AX.25 that is a UI frame whose next
station the line names.  A NODES broadcast is a UI frame to NODES, and
an ARP request is one to QST.  No station has either address, and every
station on the channel should receive the frame.  The operator lists
such destinations, because nothing in a frame says that its destination
is not a station.  The frame has to be a UI frame, so that a frame of a
link never goes to more than one host, whatever the line names.  The
line is looked at first, so that neither a route with one of its names
nor a frame that arrives from one can narrow a broadcast to a single
host.

In ARNGLL a broadcast is a frame whose next station is a group address,
and the line allows it with `arngll=#true`.

The second is the routes' names.  A route named with an address is for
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

A route's name is an AX.25 address or callsign and says nothing of an
ARNGLL station.  With the routes above, the ARNGLL station KW1U still has
to be heard before a frame can be sent to it.

The third is what ipmodemd has learned, as an Ethernet switch learns.
When a frame arrives from some address, the stations that have already
handled it (its source, and each digipeater that has repeated it) are at
that address, and ipmodemd remembers so unless a route names the
station.  An ARNGLL frame has been handled by its source, and by its
relay too if the frame's direction bit says that the relay sent it.  An
acknowledgment has been handled by the station that acknowledges.
Learning is how ipmodemd finds a station behind a `"*"` route, which no
line can name, a station at a named host that the file does not list,
and every ARNGLL station.  A learned station that is heard later from
another address moves there.  A named station does not move: a frame
that claims to be from it and comes from somewhere else is still a frame
received, and frames for the station keep going where the file says.

A learned station is forgotten after an hour in which no frame came from
it, and a channel remembers at most 1024 of both protocols together,
forgetting the one heard longest ago to make room for another.  The
bounds are there as they are for strangers: the source address of a
frame is whatever its sender writes, so one sender that invents them
could otherwise fill the table.  Once a station is forgotten, no frame
is sent to it until it is heard again, so a station that this one calls
should have a route.  A station that a route names is never forgotten.

ipmodemd learns where an ARNGLL acknowledgment goes in the same way.  An
acknowledgment names the station that acknowledges and the checksum of
the frame it answers.  When a frame arrives that asks for one, ipmodemd
remembers the address it came from under the checksum that the
acknowledgment will carry.  The two checksums are the same unless the
frame is still on its way to a relay: the relay changes the direction bit
when it sends the frame on, and the acknowledgment answers the frame as
the relay sent it.  The acknowledgment goes to the address remembered
under its checksum, and that entry is then forgotten.  An entry that no
acknowledgment uses is forgotten after an hour, and a channel keeps at
most 1024 of them beside the stations it has learned, forgetting the
oldest to make room for another.

A frame that is not sent is refused, and the answer to packetd names the
station: `no route names KA5D-7 and it has not been heard`.  packetd logs
the answer.  The answer also says, as a value (`no_route`), that ipmodemd has
no way to the station.  packetd then ends the link that the frame belongs
to, whether it is still being made or is up, so a call to such a station
fails at once with the reason "no route".  No other refusal ends a link:
a TCP peer that is not connected may be back before the next retry.

A frame for a UDP peer is sent at once.  A frame for a TCP peer is queued
until the connection has taken the frames before it, which a peer that
reads slowly can delay.  packetd may say how long a frame may wait
(`longest_wait_ns` in `TransmitRequest`), and ipmodemd then drops the
frame if its turn has not come by the end of that time.  It answers such a
frame once it has written or dropped it, and with `too_late` in the second
case.  Any other frame for a TCP peer is answered when it is queued.  A
frame for several peers is accepted if one of them has taken it.
What the connection itself still holds after ipmodemd has written the
frame is out of its reach.

An ARNGLL frame for a station that has not been heard is refused in the
same way: `no route names ARNGLL station KA5D and it has not been
heard`, with `no_route`.  So is an acknowledgment that answers no frame
ipmodemd remembers: `no frame has been heard that asks for the ARNGLL
acknowledgment 8515`, where 8515 is the checksum.  A channel whose
`broadcast` line does not say `arngll=#true` refuses a frame for a
group, and the answer says that the word is missing.  A frame that is
neither AX.25 nor ARNGLL is refused too.

The two protocols differ in which stations have handled a frame, which
is next, whether the frame is a broadcast, and whether it asks for an
acknowledgment.  `protocol::hops` answers for both, except that
`Broadcast` in `ipmodemd/broadcast_line.rs` says what the channel's
`broadcast` line makes a broadcast.  `Routes` in `ipmodemd/routes.rs`
chooses the addresses without knowing which protocol a frame is.

A datagram is a frame if its trailer agrees with its octets, and ipmodemd
drops any other.  A keepalive needs no rule of its own.  LinBPQ's is the
nine letters `Keepalive`, whose last two are not the CRC of the rest, and
an ARNGLL acknowledgment, which can also be nine octets, has a trailer
that agrees.

ax25ipd chooses in much the same way.  It looks up the same next station
in its routes.  If it finds none it uses the default route, if there is
one, and otherwise sends the frame to every route that has the `b` flag if
the station is on its `broadcast` line, and drops it if not.  Besides the
two differences in matching above, ipmodemd differs in these:

- It learns where stations are, and has the route `"*"` for hosts that
  the file cannot name.  ax25ipd learns nothing.
- It has no default route, so that a frame for an unknown station cannot
  go to a host that has nothing to do with it.
- It has no flag on a route for broadcasts.  They go to every address of
  the channel, and a station that should not have them is given a channel
  of its own.
- It sends only UI frames as broadcasts, where ax25ipd looks at the
  address alone.
- A broadcast destination for which there is a route goes to every
  address of the channel once, where ax25ipd sends the frame to that route
  and to the `b` routes as well.

What ipmodemd has learned is gone when it restarts.  It is a property of
the channel and stays inside ipmodemd: packetd sees a channel with
stations on it, as it sees a radio channel.

A frame received from one address is not sent on to the others.
ipmodemd is a modem with several stations on its channel, not a
repeater.

A route with a host may be named `"*"` too.  It names no station, so
every station at its address is learned, and until one is heard only
broadcasts are sent there.

## Which channel a frame is received on

A datagram is from the routes whose host and port number are its source.
If no route has both, it is from the routes that have the host, provided
that they all have one port number, so a station whose router changes the
port is still heard.  Usually those routes are all of one channel.  Every
frame from the address is then received on that channel, whichever station
sent it, and the channel learns the stations that no route names.

A host may have several stations that belong on different channels, because
their ports in `packetd.kdl` are to have different settings.  Here every
station of F6BVP is on a channel of its own except F6BVP-5, which is with
the other stations reached over the Internet:

```kdl
channel "inet" {
    broadcast "NODES" "QST"
    route "KW1U"    udp "udp0" "kw1u.net"          10093
    route "F6BVP-5" udp "udp0" "f6bvp.example.net" 10096
}
channel "f6bvp" {
    broadcast "NODES"
    route "F6BVP" udp "udp0" "f6bvp.example.net" 10096
}
```

When routes of several channels are at the address, ipmodemd looks for the
station that the frame came from among their names.  That station is the
last one that handled the frame: the last digipeater that has repeated it,
or its source if none has, and for an ARNGLL frame the relay if the relay
sent it, or else its source.  The most specific name wins, as it does when
a frame is sent: a route named with the station's address, then one named
with its callsign, and then one named `"*"`.  With the channels above, a
frame from F6BVP-5 is received on `inet` and one from F6BVP-11 on `f6bvp`,
and so is a frame of any other station that F6BVP-11 has repeated.  An
ARNGLL station has no route named for it, so its frames are received there
only on a channel whose route is named `"*"`.

A frame from a station that none of those routes names is dropped, and so
is a datagram that holds no frame, since nothing says which channel either
belongs to.  ipmodemd logs both at debug level, with the address and, for
a frame, the station that sent it.

ipmodemd compares hosts as the file writes them when it looks for two
routes with one name, so it does not see that two different host names
have one address.  If they do, and routes of two channels there have the
same name, a frame from that station is received on the channel whose name
sorts first.

## What packetd sees

Nothing new.  A channel is a channel, and `packetd.kdl` has a port for
each:

```kdl
modem "inet" {
    address unix "/run/urf/ipmodemd/ipmodemd.sock"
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
    window_size 2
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

## The command line

ipmodemd takes one argument, the file, and will not start without it.  No
option describes a channel or a socket.  Such an option would have to
name the station at the other end and the channel's broadcast
destinations too, since without them ipmodemd can only answer the
stations it has heard, and the file already has a place for each.  The
two options are `--check`, which is described above, and `--port-file`.

`--port-file` names a file in which ipmodemd writes the address of each
socket it has bound, so that a test can bind port 0 and learn the port
ipmodemd was given.  The modem interface is listed there as `modem` when
it is served over TCP, and a socket of the configuration file as
`socket.NAME`, where `NAME` is its name in the file.  A socket may
therefore have any name, `modem` included, and its entry cannot be
mistaken for another's.

## What changes elsewhere

`docs/stationd/config.md` says that `programs.ipmodemd` takes the file.
`docs/packetd/design/ax25-netrom-architecture.md` describes the file,
the learning and the strangers where it describes ipmodemd.  The KZ2X
example under `docs/stationd/stations/kz2x/` gets an `ipmodemd.kdl` and
loses its per-peer ports.  The live tests write a file for each ipmodemd,
in which every peer is a route named for its station and the channel has
a `broadcast` line.  Tests cover a channel with several routes, an
address and its callsign named on different routes, a learned station
that moves and a named one that does not, a socket of both families, a
stranger, a UI frame for a broadcast destination, and a frame of each
other kind for a station that is not known.
