# IP over packet radio: ipgated

## Problem

A station that runs packetd has no way to carry IP over its radio
ports.  On Linux the kernel did this: an AX.25 port was a network
interface, and the host's own TCP/IP stack sent and received on it.
That code left the kernel and lives on out of tree
(`/home/cross/reference/mod-orphan`), and it could never have served
this station anyway, because packetd owns the ports and the kernel
sees none of them.  ARNGLL has never had a host interface at all; its
reference implementation carries no IP.

The owner asked for this on 2026-12-17: a TUN or TAP device for IP
over AX.25, equivalent to what the kernel had, and for IP over ARNGLL,
which is new, in a program shaped like kissemud.  IPv4 over AX.25 is
to interoperate with Linux and with LinBPQ.  On 2026-12-18 the owner
added IP over NET/ROM, which LinBPQ, JNOS2 and Linux all carry, and
IP over ROSE, which nothing yet carries in a form that works.

## What the kernel did

The kernel's behavior is the reference for the AX.25 side, so it is
set down here with where it lives in mod-orphan.

An AX.25 port is a network device of type `ARPHRD_AX25` whose hardware
address is the port's seven-octet AX.25 address and whose broadcast
address is `QST-0` (`ax25_addr.c`, `ax25_bcast`).  Because the device
type is the kernel's own, the kernel's ARP speaks it natively: hardware
type 3, protocol type 0x00CC, hardware addresses of seven octets, sent
as UI frames under PID 0xCD, requests to `QST-0`.  A packet whose
protocol type is anything else is dropped (`net/ipv4/arp.c`,
`arp_process`).

An IP datagram leaves in one of two modes (`ax25_ip.c`,
`ax25_ip_xmit`).  In datagram mode it is the information field of a UI
frame under PID 0xCC, sent to the neighbor's address by way of any
digipeaters the neighbor's entry in the AX.25 route table names.  In
virtual circuit mode it is handed to the connected-mode link to that
neighbor, which is made if there is none, and goes out in I frames
under PID 0xCC, segmented if it is longer than the link's paclen
(`ax25_out.c`, `ax25_output`).  The mode is the neighbor's entry in
the AX.25 route table (`ax25_route.c`, `ip_mode`), or the device's
default (`AX25_VALUES_IPDEFMODE`, datagram).  That table is not an IP
routing table: it maps a destination address to a digipeater path and
a mode.

Arriving, a UI frame under PID 0xCC or 0xCD addressed to the device or
to `QST-0` goes to the IP stack or to ARP (`ax25_in.c`, `ax25_rcv`),
and so does an I frame under PID 0xCC on any link, whoever made the
link (`ax25_rx_iframe`).  A SABM to the device's address is accepted
with no socket listening, so that a neighbor may open a link for IP.
The device's address is shared: `ax25d` listens for text calls on the
same address the IP stack uses, and the PID of each frame decides
which of them it is for.

## Who else speaks it

| | Linux | LinBPQ's IP gateway (`IPCode.c`) | JNOS2 |
|---|---|---|---|
| ARP | Type 3, protocol 0x00CC, UI under 0xCD to `QST-0` | The same (`AXARPREQMSG`), and it answers for addresses it routes to | The same |
| Datagram mode | UI under 0xCC | UI under 0xCC (`Send_AX_Datagram`) | UI under 0xCC |
| Virtual circuit mode | I frames under 0xCC, segmented past paclen | I frames under 0xCC on a link it makes if it has none, segmented past 256 (`Send_AX_Connected`, `SendNetFrame`) | I frames under 0xCC |
| A SABM it receives | Accepted, no socket needed | UA, and its connect text where it is set to send one; the first text frame starts the node | UA; the first text frame starts the mailbox |
| Over NET/ROM | A datagram of family 0x0C, id 0x0C, to the node; no ARP, a fixed entry for each host (`nr_dev.c`) | The same (`SendNetFrame`, `L4Code.c`) | The same (`nr3.c`, `nr_sendraw`) |
| Over ROSE | A DATA packet on no call, and no way in (`rose_dev.c`) | None | None |

All three agree on the wire, and ipgated speaks what they speak.  They
differ in what a link's far end does with text, which is why the
dispatch rules below say what becomes of text on a link made for IP.

Over NET/ROM the three agree as well.  An IP packet is the payload of
a NET/ROM datagram, the frame whose opcode is zero and whose index and
id octets name a family in place of a circuit; IP's are 0x0C and 0x0C.
It is addressed from node to node and routed as any NET/ROM frame is.
None of the three runs ARP over it: each is told which node an IP
address is at.

Over ROSE there is nothing to agree with.  The kernel's ROSE device
writes a DATA packet with the Q bit on channel zero and never places a
call, and nothing in `net/rose` hands a packet to IP.  FPAC, the ROSE
node software for Linux (`/home/cross/reference/fpac`), carries none
either: its TCP/IP is the host's.  The standard for IP over X.25 is
RFC 1356, and this design follows it.

What ROSE itself does is set down in F6BVP's descriptive specification
(`/home/cross/reference/rose-spec/rose-spec.md`), written from the
RATS switch, the kernel and a day's capture on a working node.  Three
things in it bear on IP.  ROSE has no port numbers, and the called
callsign chooses the application: FPAC's white pages answer at `WP`,
its route exchange at `FPACRT` (7.3, and FPAC's
`doc/fpac-protocols.md`).  No CALL REQUEST in the capture carries user
data, though a transit switch sends one on unchanged but for its
channel (5.3, 7.4).  And Linux never sets the M bit nor reads it,
sending each write as one packet however long, for AX.25 to segment
(5.5).

An earlier attempt in this station's history, `../ubpq/ip`, opened a
TUN device with `tun-rs` and kept its own routes, NAT and ARP table.
Its ARP wrote protocol type 0x0800, which Linux drops and LinBPQ does
not send, and it set addresses by running `ip` and `ifconfig`.  It is
licensed GPL-3.0-or-later with portions from LinBPQ, so nothing is
copied from it into this workspace; what it shows is that `tun-rs`
serves a layer 3 device without the packet-information header.

## What stands in the way

Three things keep a client of packetd from doing the same today.

**The device.**  A program cannot register an `ARPHRD_AX25` device.
What a kernel offers a program is a TUN device, which carries bare IP
packets and leaves address resolution to the program, or a TAP device,
which carries Ethernet frames and has the kernel resolve addresses in
Ethernet's form.

**The address.**  packetd gives an AX.25 UI frame to the one endpoint
that holds its destination address, whatever its PID, and an ARNGLL
frame for a station to one endpoint, whatever protocol it carries
(`packetd/src/listener.rs`, `deliver` and `deliver_arngll`).  A name
belongs to one client, so the station daemon and an IP program cannot
both hold `KZ2X-7`.

**The next hop.**  A TUN device hands over the packet and not the
kernel's routing decision.  For a destination reached through a
gateway station the program sees only the far destination.

## Decisions

The owner decided each of these on 2026-12-17 and 2026-12-18.

| Question | Decision | Passed over |
|---|---|---|
| Device | Both, TUN first.  The device sits behind one boundary so that TAP is a second front end. | TUN alone; TAP alone |
| Address | Shared with the station's own, divided by PID on AX.25 and by protocol number on ARNGLL, as Linux and JNOS divide it. | An address of its own for IP, which needs no change to packetd but makes every IP peer learn a second SSID and lets one client hold `QST` |
| How the interface shares it | The PIDs or protocol numbers are part of an endpoint's name, and a circuit is one PID's use of a link. | A separate layer 3 service carrying (neighbor, packet) on one stream, which is a second way to reach a link; the monitor for receiving, which loses frames and cannot carry a circuit |
| An unlisted PID on a link | An I frame under a PID that is not text and that no endpoint lists is dropped and counted, as packetd does today. | Delivery to the text circuit, which DP5 said and the code never did |
| A slow reader on such a circuit | Its frames are acknowledged, dropped and counted.  No other reader is treated so. | Holding the receive window, which would stall a text circuit on the same link |
| A station that opens a link for IP | An endpoint that lists PIDs names the stations it expects links from, and a SABM from one rings nobody. | Ringing the text endpoint as any SABM does, so that the node greets a peer that wanted IP and two nodes' prompts answer each other; an address of its own for virtual circuit mode |
| A text call to a station an IP link already reaches | It joins the link. | Refusing it as a call onto an internode link is refused |
| Next hop | The kernel's routing table, asked for each new destination. | Routes in ipgated's own configuration, a second table to keep in agreement |
| IP versions | IPv4 and ARP over AX.25; IPv4 over NET/ROM and ROSE; over ARNGLL, IPv4 and ARP (protocol 4), IPv6 (protocol 5) and AR-6LoWPAN (protocol 6). | IPv4 alone; IPv6 over ROSE, where every neighbor would be fixed by configuration |
| IP over ROSE | RFC 1356: a call whose user data begins 0xCC, one circuit to a peer, a datagram to a packet sequence.  The call is to and from the callsign `IP`, as FPAC's services have callsigns.  The owner kept the user data after the ROSE specification had been read. | The called callsign alone, which is ROSE's own way and needs no change to the interface; the kernel's bytes, which never worked |
| Live tests | Against LinBPQ and JNOS2. | Against Linux, for now |
| ARNGLL and the MTU | One device for each family: an ARNGLL interface carries IPv4 or IPv6, as Linux has `wpan0` for an 802.15.4 radio and `lowpan0` above it. | One device at 1280 with ipgated fragmenting IPv4; one device the size of a frame, which the kernel will not run IPv6 on |
| Who configures the device | ipgated makes or opens it and sets its MTU.  Its IP addresses and routes are the operator's. | ipgated applying addresses and routes from its configuration; a device configured wholly beforehand |
| Systems | Linux, FreeBSD, OpenBSD, illumos and macOS. | Linux alone |
| Name | `ipgated`, after LinBPQ's IP Gateway. | `tund`, `netattachd` |

## What the packet interface must offer

The interface's own description is
[packet-api](/docs/packetd/design/packet-api.md), and its messages are
`ax25.proto`, `netrom.proto`, `rose.proto`, `arngll.proto` and
`common.proto` under `proto/packet/proto/packet/v1/`.  This section says what must change there and why;
the first feature below writes it into those and into the dispatch
rules of [architecture](/docs/packetd/design/ax25-netrom-architecture.md).
One idea runs through all of it: a name may list the protocols it
takes, and what arrives for an address goes to the name that lists its
protocol before it goes to the name that lists none.  The protocol is
a PID on AX.25, a family on NET/ROM, the first octet of call user data
on ROSE, and a protocol number on ARNGLL.

### Names with PIDs

An AX.25 endpoint's name may list PIDs.  A name that lists none is
what a name is today: it takes the UI frames under every PID that no
other name on its address claims, and its circuits are text circuits,
under PID 0xF0.  A name that lists some takes exactly those, in UI
frames and in I frames alike.  A PID that packetd keeps for itself
(0x01, 0x08, 0xCF) cannot be listed.  A name is in use only if another
client holds the same address on a common port for a common PID, or
both list none; so the station daemon holds `KZ2X-7` with no PIDs
while ipgated holds `KZ2X-7` for 0xCC and 0xCD, and a second IP
program asking for 0xCC there is refused.

The PID is looked at before the address is.  A UI frame goes to the
endpoints that list its PID, the most specific address among them
first (AN8); only if none of them matches its destination does it go
to the most specific endpoint that lists none.  This is all that ARP
and datagram mode need.  `QST-0` is a name like any other: ipgated
binds it for 0xCC and 0xCD and leaves the rest of what is sent to
`QST` to whoever else wants it.

### Circuits by PID

Virtual circuit mode needs a link shared by PID, which packetd already
has for its own layer 3 (DP5 to DP8).  The rules extend to a client's
PIDs without a new kind of object.

**A circuit is one PID's use of a link.**  DP5 gains an arm: an I
frame under a PID that an endpoint lists goes to that PID's circuit on
the link.  Text, PID 0xF0, goes to the text circuit as it does today,
and a frame under any other PID that no endpoint lists is dropped and
counted.  A circuit's stream carries no PID with a packet, so a text
circuit handed such a frame would take it for text; the kernel drops
it likewise.  A link carries at most one text circuit and at most one
circuit for each listed PID.  A call names its PID with the circuit's
`pid` option, which on such a circuit is fixed once the call is
placed.

**The first frame rings.**  DP6 generalizes: the first I frame under a
listed PID on a link that has no circuit for it rings the endpoint
that lists it, as a call that rides the link.  `Answer` sends nothing,
and the frame that rang is the first the circuit delivers.  Frames
under that PID that arrive while the call rings are kept, as many as a
circuit holds, and the rest are dropped and counted.

**Connecting joins.**  A `Connect` from an endpoint that lists PIDs,
naming one of them, joins the link there is to that station, or makes
one.  A text `Connect` to a station that such a link already reaches
joins it likewise and sends no SABM, where today it would fail with
`ALREADY_LINKED`; the far end learns of the text circuit from its
first frame.  A second text circuit, or a second circuit under one
PID, is still `ALREADY_LINKED`.

**Peers.**  An endpoint that lists PIDs may name the stations it
expects links from.  A SABM from one of them to the endpoint's address
is answered UA by packetd and rings nobody, as DP1 answers a neighbor
node: the link is held for the endpoint, and what arrives on it goes
by PID.  The first text frame on it rings the text endpoint under DP6,
so a person who calls from that station is greeted once they have sent
something.  A SABM from any other station is dispatched as it is
today.  An address that only PID-listing endpoints hold takes no calls
but its peers', and a SABM to it from anyone else is not this
station's and is ignored under DP4, as one to `QST-0` should be.

**Text on a link made for a PID.**  A link this station places for a
listed PID has no text circuit, and text that arrives on it while it
has none is offered to nobody.  This is the rule for a link the router
places for a neighbor, for the same reason: no one called the node,
and what arrives is the far end's connect text, which LinBPQ can be
set to send to every SABM.  Offered to the node here, each prompt
would answer the other's.

**When the link ends.**  DP8 gains a third user: the link ends when
neither a text circuit, nor layer 3, nor a client's circuit uses it.
A link held for a peer with no circuit on it yet is in use until no
frame under a listed PID has gone either way on it for five minutes,
the measure the router uses, and belongs to packetd meanwhile, which
OW1 must allow for.  A far end's DISC or DM ends the link and every
circuit on it.

**A slow reader loses frames.**  A circuit under a listed PID never
holds the link's receive window: a frame the client has no room for is
acknowledged on the link and dropped, and the circuit's stream reports
how many were, as an endpoint's `Dropped` does.  No other reader is
treated so.  Text waits in the window until its reader has room, and
so do NET/ROM and ROSE frames while their taps are full, and ST3 and
ST4 must except the circuit that names a PID.  The client named a PID because it speaks a protocol
with its own recovery, and holding the window for it would stall the
text circuit that shares the link ("PID Multiplexing and Head-of-Line
Blocking" in the architecture).  Segmentation applies to it on any
link, v2.0 as well as v2.2, as the kernel, LinBPQ and JNOS2 segment
IP whatever the version, so a packet longer than the link's N1
arrives whole and the circuit's largest packet is what 128 segments
carry.

### NET/ROM datagrams by family

A NET/ROM datagram is the frame whose opcode is zero.  packetd passes
one on toward another node as it does any frame, but one addressed to
this node is looked up as though it named a circuit, finds none, and
is answered with a reset; and no client can send one.

A NET/ROM endpoint's name may list families, each the pair of octets a
datagram carries where a circuit's frame carries its index and id.
Such an endpoint takes datagrams and no calls, and it names the
identity's node address: a datagram is answered to the node it came
from, and only the node's own address is one that other nodes hold a
route to.  Each protocol's names being its own, this conflicts with
nothing the station daemon holds.

A client sends a datagram from the endpoint to a node, naming the
family.  This is not the unconnected packet of BN4 and BN5, which is
link-local and never routed: a datagram names no port and no path,
packetd routes it as it routes a frame of its own, and the reply comes
when the frame has been handed to the link toward its first hop, or
refuses it where there is no route to the node.  The two sequence
octets of its header are sent as zero and ignored on arrival, as Linux
and LinBPQ have them.  A datagram holds 236 octets, the constant the
kernel and JNOS2 use, whatever links it will cross.

A datagram addressed to this node never goes to the circuits.  One
whose family an endpoint lists is delivered there, with the node it
came from and its family; any other is dropped and counted, and
nothing is sent in answer.

### ROSE calls by protocol identifier

A ROSE CALL REQUEST may carry call user data, and by RFC 1356 its
first octet says what the call carries.  A client gives call user data
when it dials, at most the sixteen octets X.25 allows a call without
fast select, and a call that rings shows the caller's.  A ROSE
endpoint's name may list identifiers: a call whose user data begins
with a listed one rings that endpoint, and any other call, with no
user data or with another first octet, rings the endpoint that lists
none, as today.  Nothing else changes: a ROSE circuit has a channel
and a window of its own, so it shares nothing with a text call, and a
slow reader holds its own window and no one else's.

Call user data is new to ROSE as it is used.  packetd already sends a
call it switches onward with its user data intact, as the kernel does;
what a RATS switch does with one is not known.

### Names with protocol numbers

ARNGLL carries a protocol number for the whole network in its beacon,
and on a multi-protocol network (protocol 1) each data frame begins
with the number of what it carries.  packetd passes the payload
through untouched today.

An ARNGLL endpoint's name may list protocol numbers, by the same rules
as PIDs, so that two endpoints of one client may hold one address for
different protocols.  A packet sent from such an endpoint names its
protocol, and a packet received says which it was.  packetd writes the
leading number and takes it off on a multi-protocol network; on a
network of one protocol it writes none, and every data frame is that
protocol's.  A send under a protocol the network does not carry is
refused.  A frame for one station goes to the endpoint that lists its
protocol, and failing that to the one that lists none.  A frame to all
stations or to a group goes to every endpoint that lists its protocol
and, for a group, named the group; and, as today, to every endpoint
that lists none.  An endpoint that lists none sends and receives
payloads as they are on the air.

A client must be able to learn what the network carries, since IPv6
goes out differently under protocols 5 and 6: what the interface
reports of a port includes its ARNGLL protocol number.

The groups an IP interface listens to change while it runs, as the
kernel joins and leaves multicast groups.  A client must be able to
replace the groups of an endpoint it holds without giving up the
endpoint.

## ipgated

ipgated is a program beside kissemud: a client of packet.v1 over
`urf::packet`, depending on `urf` and `urf-protocol` and on no other
program.  It needs nothing of stationd.  Each interface it presents is
one task that owns its device, its neighbor table and its endpoints,
and nothing is shared between interfaces.

### Configuration

```kdl
daemon {
    address unix "/run/packetd/sessions.sock"
}
interface "ax0" {
    ax25 {
        port "vhf"
        id "KZ2X-7"
        mode "datagram"
        neighbor "W1AW-5" mode="vc"
        neighbor "N7LEM-1" {
            via "RELAY-1" "RELAY-2"
        }
        arp "44.0.0.9" "K1ABC-4"
    }
}
interface "nr0" {
    netrom {
        id "KZ2X"
        host "44.0.1.9" "K1ABC-4"
    }
}
interface "rs0" {
    rose {
        address "2403110100"
        host "44.0.2.20" "2403110200"
    }
}
interface "ar4" {
    arngll {
        port "uhf"
        address "KZ2X"
        family "ipv4"
        neighbor "W1AW" relay="K1RLY"
    }
}
interface "ar6" {
    arngll {
        port "uhf"
        address "KZ2X"
        family "ipv6"
        encapsulation "6lowpan"
    }
}
```

An interface is named as the kernel will name it and has one link
layer, and names it in one block.  One over AX.25 or ARNGLL is on one
of packetd's ports, named in that block; NET/ROM and ROSE cross ports
and name none.  A port carries one AX.25
interface, since each binds `QST-0` there listing 0xCC and 0xCD.  `daemon.address` is what
kissemud's is.  `daemon.telemetry #true` exports ipgated's counts over
OpenTelemetry, as packetd's `node.telemetry` does its own; they are
kept either way.

For AX.25, `id` is the address the interface sends from and answers
at.  `mode` is how IP goes to a neighbor that has no entry, `datagram`
by default.  Each `neighbor` is an entry of what was the kernel's
AX.25 route table: the digipeaters to reach that station through, in
order, and its mode.  Every neighbor, in either mode, is a peer the
interface's endpoint names, since mode says how this station sends and
a neighbor may open a link whatever that is.  `arp` fixes an IP
address to a station, which is then never asked for.

For NET/ROM, `id` is the station's node address, which the interface
sends from and answers at; packetd refuses a bind for any other.  Each
`host` says which node an IP address is at.  For ROSE, `address` is
the X.121 address the interface answers at, and each `host` gives the
X.121 address to call for an IP address.  The callsign at both ends of
every call is `IP`, and is not configured.  Any number of IP addresses
may be at one X.121 address.  Neither link layer has any other way to
find a host.

For ARNGLL, `address` is the interface's HAM-64 address and `family`
is `ipv4` or `ipv6`; two interfaces may share an address, one of each
family.  An `ipv6` interface's address must have an ARNCE EUI-64 form,
which every address of eleven characters or fewer has, and one of
twelve only when it ends in `1` to `4`; the configuration refuses any
other, since the interface's link-local address is made of that form.
A `neighbor` names the relay to reach a station through.
`encapsulation` says how IPv6 goes out on a multi-protocol network,
`6lowpan` by default or `plain`; a network of one protocol decides it
for itself.

A `tap #true` in an interface makes its device a TAP device.

### Modules

| Module | What it holds |
|---|---|
| `config` | The configuration above, parsed into types that cannot hold an invalid interface |
| `device` | The kernel device: opening or making it, its MTU and carrier, reading and writing packets.  The only module that differs for TUN and TAP |
| `fib` | The next hop for a destination, and the device's own addresses, from the kernel |
| `resolve` | Neighbor resolution without IO: ARP in AX.25's and ARNGLL's forms, IPv6 neighbor discovery, the neighbor table and what waits on it |
| `hosts` | The host entries of NET/ROM and ROSE without IO, and which hosts are unreachable |
| `circuits` | The circuits of AX.25's virtual circuit mode and of ROSE without IO: which to call, which carry, which are idle |
| `ethernet` | The TAP front end without IO: the Ethernet address of each station, assigned where it has no ARNCE form, and the rewriting of frames, ARP and neighbor discovery between Ethernet's form and the link's |
| `groups` | The multicast groups the kernel has joined on an ARNGLL device, as its IGMP and MLD reports say, which `urf::codec::igmp` and `urf::codec::mld` read |
| `sixlowpan` | AR-6LoWPAN: header compression and fragmentation, without IO |
| `ax25` | The AX.25 side: the endpoints, unconnected packets under 0xCC and 0xCD, the circuits of virtual circuit mode |
| `netrom` | The NET/ROM side: the endpoint and datagrams of family 0x0C |
| `rose` | The ROSE side: the endpoint and one circuit to each host |
| `arngll` | The ARNGLL side: the endpoint, packets under protocols 4, 5 and 6, groups |
| `interface` | One interface's task and its `Handle`: it reads the device and the endpoints and drives the rest |

`resolve`, `hosts`, `circuits`, `groups` and `sixlowpan` are the
functional core.  Each takes what happened
(a packet from the device, a frame from the air, a call that connected
or failed, the time) and returns what to do (send this frame, place
this call, write this packet, wait this long); none opens anything or
reads a clock.  `device`, `fib`
and the four sides are the shell.

### The device

`device` presents one type to the rest of ipgated: packets in, packets
out, an MTU and a carrier to set.  Under it:

| System | TUN | TAP | Routing table |
|---|---|---|---|
| Linux | `/dev/net/tun`, `IFF_TUN` | `IFF_TAP` | rtnetlink |
| FreeBSD | `/dev/tun` | `/dev/tap` | routing socket |
| OpenBSD | `/dev/tunN` | `/dev/tapN` | routing socket |
| illumos | the `tun` driver | the `tap` driver | routing socket |
| macOS | `utun` | none of its own; a pair of `feth` interfaces | routing socket |

OpenBSD and macOS put the address family ahead of each packet on a TUN
device, and `device` hides that.

ipgated opens the device its configuration names, making it if it is
not there, sets its MTU, and brings it up once.  All of that takes the
privilege the system asks of whoever configures an interface
(`CAP_NET_ADMIN` on Linux), and ipgated runs with it.

The MTU is what one frame carries, and it follows the port.  For
AX.25 it is the largest information field of a UI frame on the port;
virtual circuit mode adds reliability and not size.  For NET/ROM it
is 236, what a datagram holds.  For ROSE it is
1500, RFC 1356's default, since a circuit carries a datagram as a
packet sequence however long the link's frames are.  For an ARNGLL
interface of family `ipv4` it is the largest payload of a data frame,
less the octet that names the protocol on a multi-protocol network.
For one of family `ipv6` it is 1280, which a port whose data frame
holds that much carries under protocol 5, and a port whose frame holds
a first fragment carries under protocol 6's fragmentation.  When the interface reports that an AX.25
or ARNGLL port's largest frame has changed, the MTU follows.

While ipgated does not hold its endpoints on packetd the device has no
carrier, where the system lets a program say so, as Linux does with
`TUNSETCARRIER`, and elsewhere packets from it are dropped and
counted.  ipgated never takes the device down:
on Linux that would delete the operator's routes through it.

### Next hop

On a TUN device the destination of a packet is its next hop only when
the destination is on the link.  `fib` asks the kernel which gateway
it chose: a route lookup for the destination on this interface, over
rtnetlink on Linux and the routing socket elsewhere.  It keeps the
answers, and discards them all when the kernel says a route has
changed.  The operator's `ip route` or `route add` is thus the only
routing table, as it was for the kernel's AX.25 device.  `fib` also
follows the addresses the operator gives the device, since ipgated
answers for them.

On a TAP device the Ethernet destination names the next hop, the
kernel answers for its own addresses, and `fib` is not used.

### Resolution

`resolve` turns a next hop into a station, and holds the neighbor
table: for each IP address, the station, when it was learned, and
whether it is fixed by configuration.  While an address is being
resolved one packet for it waits, a later one replacing it, as the
kernel's ARP queue held few.  An address that does not answer three
requests five seconds apart is unreachable for a minute, and the
packet that waited is answered with ICMP host unreachable (ICMPv6
address unreachable), written to the device from the next hop that did
not answer, since the kernel drops a packet that arrives bearing one of
its own addresses as its source.  An entry is asked for
again when used twenty minutes after it was learned, and a reply or
request heard from a station refreshes its entry.

**NET/ROM and ROSE** have nothing to ask and no one to ask it of.  The
table is the configuration's `host` entries and nothing else, and a
next hop that is not among them is unreachable at once.

**ARP over AX.25** is the kernel's and LinBPQ's: hardware type 3,
protocol type 0x00CC, seven-octet addresses, UI under PID 0xCD,
requests to `QST-0`, replies to the station that asked.
`urf::codec::arp` reads it and gains the writing of it.  ipgated
answers requests for the addresses its device holds and for no others.

**ARP over ARNGLL** is the ARNGLL specification's: hardware type
0x2201, protocol type 0x0800, eight-octet HAM-64 addresses, in a data
frame under protocol 4, told from an IPv4 packet by the first nibble.
Requests go to all stations.

**IPv6 over ARNGLL** uses neighbor discovery as RFC 4861 has it, with
ipgated sending and answering the solicitations, since a TUN device
sends none.  The link-layer address option carries the HAM-64 address
in the sixteen-octet form RFC 4944 gives an EUI-64.

A link-local address whose interface identifier is the ARNCE EUI-64
form of a HAM-64 address is not asked for: the station is read from
it.  Any other address, link-local or not, is solicited.  So that this
station's own link-local address can be read that way, ipgated gives
the device that address, made from the interface's HAM-64 address, and
turns off the kernel's own; this is the one address ipgated sets.  The
order matters to Linux.  ipgated first sets the device's MTU to 1280,
since below that the kernel keeps no IPv6 state for the device and
would refuse the next step; then it sets the device's address
generation to none, removes any other link-local address, and adds its
own with a prefix of 64; only after that may the carrier come on,
since a device that gains its carrier or its MTU with generation still
on is given a link-local address of the kernel's choosing.  Whenever
the kernel says the device's addresses have changed, ipgated gives the
address again if it has gone.  An
identifier reads as a station only when it is the one encoding ARNCE
gives that station, so `N6DRC` is read from `fe80::5c:acff:fe70:f800`
and from no other address.  An identifier made elsewhere may still read
as a form by chance; a station read from an identifier that does not
acknowledge is solicited before it is given up as unreachable.

Router solicitations and advertisements, and MLD, are the kernel's and
pass through as multicast packets.

### The AX.25 side

ipgated binds two endpoints on the interface's port, each listing
PIDs 0xCC and 0xCD: the interface's address, naming its neighbors as
peers, and `QST-0`, naming none.

A packet for a neighbor in datagram mode is one UI frame under 0xCC
from the interface's address, through the neighbor's digipeaters.  A
broadcast or multicast packet goes the same way to `QST-0`.  A UI
frame arriving at either endpoint under 0xCC is written to the device,
and one under 0xCD goes to `resolve`.  AX.25 defines no carriage for
IPv6, and an IPv6 packet from the device, which the kernel will send
unasked, is dropped and counted.

A packet for a neighbor in virtual circuit mode goes on the circuit to
that neighbor under PID 0xCC, which ipgated connects if it has none,
holding the packet until the circuit is up or the call fails.  A call
that fails makes the neighbor unreachable as an unresolved address
does.  A call that rings under 0xCC is answered, whoever calls, and
what it delivers is written to the device; one that rings under 0xCD
is rejected, since ARP does not ride a link.  A circuit on which no
packet has gone either way for five minutes is disconnected, and the
link goes with it when nothing else uses it.

Mode governs sending only.  A UI frame, and an I frame on a link that
is up, are accepted from any station in either mode, as the kernel
accepted them.  Setting a link up is narrower than the kernel's: a
neighbor's SABM rings nobody, and a SABM from a station that is not a
neighbor rings the node as any call does, IP following on the link it
makes.

### The NET/ROM side

ipgated binds one NET/ROM endpoint: the station's node address,
listing the family 0x0C, 0x0C.  A packet for a host goes as one
datagram of that family to the host's node, and a datagram that
arrives is written to the device.  A node packetd has no route to
makes the host unreachable, as an address that does not resolve does.
There is no broadcast on a NET/ROM network, and a broadcast or
multicast packet from the device is dropped and counted, as is an IPv6
packet.

### The ROSE side

ipgated binds one ROSE endpoint: the interface's X.121 address and
the callsign `IP`, listing the identifier 0xCC.  A packet for a host
goes on the circuit to that host's X.121 address, each packet one
write and so one packet sequence.  With no circuit, ipgated calls that
address, from `IP` to `IP`, with the one octet 0xCC as call user data,
and holds the packet until the call is answered; a call that is
cleared makes the host unreachable.

A call that rings is answered, whoever calls, and what it delivers is
written to the device.  If the caller's X.121 address is a `host`
entry's and ipgated has no circuit to it, the answered call becomes
the circuit to it, for every IP address there.  A caller at no entry's
address is read from and never sent to.  Where each end has called the other at once there are two
circuits, and each end sends on the one it placed and reads both.  A circuit on which no packet has gone either way for five
minutes is cleared.  Broadcast, multicast and IPv6 packets from the
device are dropped and counted.

### The ARNGLL side

ipgated binds one endpoint for the interface: its address, listing
protocol 4 for family `ipv4` and protocols 5 and 6 for `ipv6`, with
the groups of the multicast addresses the device has joined.  ipgated
learns the groups from the IGMP and MLD reports the kernel
sends on the device, and replaces the endpoint's groups as they change.
An IPv6 interface also names, itself, the all-nodes group and the
solicited-node group of each of the device's addresses, worked out
again whenever those addresses change: a TUN device takes no part in
neighbor discovery, so the kernel joins no solicited-node group on it
and reports none, and without them no solicitation would reach the
interface.  An interface binds its
protocols whether or not the network carries them, since packetd takes
the bind either way and tells only an endpoint of a change to its
port; while the network carries none of them the device has no carrier
and the interface is reported, and each change the endpoint hears of
is looked at again.

IPv4 and ARP go under protocol 4.  IPv6 goes under protocol 5 as it
is where the network carries protocol 5, or where it carries many and
the interface's `encapsulation` is `plain`; it goes under protocol 6,
compressed and cut to the port's frame, where the network carries
protocol 6, or many with `6lowpan` chosen.  Both are read on arrival.
A packet cut into fragments goes as one send of its fragments in turn,
which stops at the first one not acknowledged and reports the packet
once.  Neighbor discovery heard
on the air is taken by ipgated's own table and not written to the
device, and the solicitations and advertisements the kernel writes are
dropped, since the kernel would answer a solicitation without the
link-layer address it needs.  Protocol 5 needs a port whose data frame
holds 1280 octets, and 1281 on a multi-protocol network, where the
protocol octet travels in the frame.  Protocol 6 needs a frame that
holds a first fragment with the longest header compression without
contexts leaves, fifty octets, and fifty-one on a multi-protocol
network; on a smaller port the interface has no carrier.  The port's frame is learned from packetd and
may change, so an interface that must send under protocol 5 on a
smaller port is treated as one whose protocol the network does not
carry, for as long as the port stays smaller.

A packet for one station goes through the relay its `neighbor` names,
if any, and asks for the MAC acknowledgment; one that is never
acknowledged makes the neighbor unreachable.  An IPv4 broadcast goes
to all stations.  A multicast packet goes to its group: the last three
octets of an IPv4 group, the last seven of an IPv6 one, as ARNCE lays
them out.

### AR-6LoWPAN

The ARNGLL specification says that protocol 6 is 6LoWPAN with HAM-64
addresses in place of EUI-64 and ARNCE's twelve-bit temporary short
addresses in place of sixteen-bit ones, and leaves the rest to be
written.  ipgated takes the rest from the RFCs it cites.

Compression is RFC 6282's IPHC and its UDP next-header compression,
with no shared contexts: an address is elided where it lies in
fe80::/64 and its identifier is the one made of the ARNCE EUI-64 form
of the frame's source or destination address, the same identifier
resolution reads, and carried otherwise, in sixty-four bits, sixteen,
or whole.  A station whose address has no ARNCE form has its addresses
carried, and a frame that elides one is refused, as is one that names
a context.  Fragmentation is RFC 4944's, used when a
compressed packet does not fit the port's data frame: the first
fragment carries the whole compressed header, sizes and offsets count
the uncompressed datagram, and every fragment but the last carries a
multiple of eight octets of it.  Fragments are gathered by link source,
link destination, size and tag, in any order, and a datagram not whole
sixty seconds after its first fragment is dropped, as that RFC says.
A fragment heard again exactly is taken once, since packetd sends an
unacknowledged frame again; one that overlaps differently starts its
datagram afresh.  At most eight datagrams are gathered at once, the
oldest giving way, and none larger than 1280 octets.  A datagram whose
first fragment elides its UDP checksum is refused, since the checksum
cannot be worked out until the datagram is whole.  An uncompressed
IPv6 packet under dispatch 0x41 is read as it is; any other dispatch
is refused and counted.  Temporary
short addresses are never sent, since nothing yet leases them, and a
frame from or to one is refused when it arrives, as ARNCE says a link
layer without them must.  Mesh addressing and broadcast
headers are not sent, and a frame that carries one is dropped: ARNGLL
relays at its own layer.

### The TAP front end

With `tap #true` the device carries Ethernet frames, the kernel runs
ARP and neighbor discovery in Ethernet's form, and its own neighbor
table shows the stations.  ipgated stands between the two forms.

Every station has an Ethernet address: the ARNCE EUI-48 form of its
address as it is written, `W1AW` for an AX.25 SSID of zero, where that
form exists, which is every address of eight characters or fewer and
every one of nine that ends in `1` to `4`; and otherwise an address
that ipgated assigns and remembers while it runs.  An assigned address
is locally administered unicast with the low three bits of its first
octet 110, which no ARNCE form has, so none is ever read as a station's
form: `06:00:00:00:00:01` for the first, counting up.  A ROSE station,
whose X.121 address has no form, is always assigned one.  ipgated sets the device's
own hardware address the same way.  For an address of eight characters
or fewer the link-local address the kernel makes from it is the one a
TUN interface would be given; for a longer one it is not, and peers
solicit for it.

Going out, the Ethernet destination names the station, a broadcast or
multicast destination maps as on a TUN device, and the frame's type
chooses the PID or protocol.  ARP packets are rewritten between
Ethernet's form and the link's, both ways.  So are the link-layer
address options of router solicitations and advertisements, neighbor
solicitations and advertisements, and redirects, between Ethernet's six
octets and the sixteen that hold a HAM-64 address, as the owner chose
for all five; every other option, such as the nonce of duplicate
address detection, is kept, and the payload length and checksum are
made good.  An option naming an Ethernet address that is no known
station is dropped.  On a TUN device, which has no link-layer address,
the sixteen-octet options of router solicitations, advertisements and
redirects heard on the air are taken out before the packet is written,
since Linux drops a router advertisement whose option is not the
length its device expects.  `resolve` keeps no table of its own in
this mode and `fib` is idle; the neighbor entries of the configuration
still give a station its digipeaters, relay and mode, and an `arp`
entry answers the kernel's ARP for its address at once, from its
station's Ethernet address, with nothing sent on the air.  As the owner
chose, ipgated writes no ICMP error in this mode: when a station does
not acknowledge or a call fails, the kernel's own neighbor probing
finds it out and reports the packets it holds.  So that the kernel's
probing suits packet radio, ipgated sets the TAP device's own neighbor
times, as the owner chose: five seconds between solicitations, three
of them unicast or multicast, and one packet held while an address
resolves.  It sets them for the one IP version the interface carries,
before it binds to packetd and, for IPv6, after the MTU is 1280, since
Linux keeps no IPv6 settings for a device whose MTU is less.
That is Linux, where every one of those times is the device's own.  On
FreeBSD, OpenBSD and macOS the IPv4 neighbor times are the system's,
shared by every interface, and ipgated, which changes nothing but its
own device, leaves them alone; of IPv6's it sets what the system keeps
for the device, which is the retransmit time on FreeBSD and nothing on
OpenBSD or macOS.

On an ARNGLL interface in TAP mode the kernel does its own neighbor
discovery: its solicitations and advertisements go on the air with
their options rewritten, and those heard are written to the device the
same way, instead of being taken by ipgated's table.  ipgated still
names the all-nodes group and the solicited-node groups of the device's
addresses, which `fib` keeps learning, and, as the owner chose, still
gives the device its ARNCE link-local address with the kernel's own
generation turned off, so that a TAP interface has the addresses a TUN
interface would.  A frame to a group goes out to its ARNGLL group, and
one heard for a group is written to the device to the group's Ethernet
address, which the kernel takes.  On a NET/ROM or ROSE
interface nothing goes on the air to resolve an address, so ipgated
answers the kernel's ARP itself from the `host` entries, with the
Ethernet address of the host's station: the ARNCE form of a node's
address, and an assigned one for a ROSE station, which has no such
form.  An address that is no host's goes unanswered, so the kernel
gives up on it after its own ARP times out, where a TUN interface would
have written host unreachable at once.

### Failure

Nothing is resumed.  ipgated attaches to packetd as kissemud does,
trying again with a doubling backoff until packetd answers.  If
packetd goes away, the device loses its carrier, every circuit and
held packet is dropped, and the neighbor table is kept; `urf::packet`
registers again and binds the endpoints anew, as it does for every
client, and when both are bound again the carrier returns.  An
interface whose bind is refused, because another client holds its
PIDs, is reported and tried again with a backoff, and the other
interfaces are untouched.

A packet that cannot be sent is dropped and counted, with an ICMP
error to the device where IP defines one: an unreachable neighbor, as
above.  An interface carries one version of IP, and a packet from the
device that is not of that version is dropped and counted as not
IPv4, or not IPv6, before any side sees it.  A packet from the air that does not parse as what its PID or
protocol says is dropped and counted.  ipgated reports its counts
through `urf::telemetry`.

## Examples

**A ping in datagram mode.**  The operator has given `ax0` the address
44.0.0.1/24.  `ping 44.0.0.2` puts an ICMP echo on the device.  `fib`
finds 44.0.0.2 on the link; `resolve` has no entry, holds the packet,
and returns an ARP request, which goes out as a UI frame from `KZ2X-7`
to `QST-0` under PID 0xCD.  W1AW-5 answers to `KZ2X-7` under 0xCD;
packetd gives the frame to ipgated's endpoint, since it lists 0xCD,
though stationd holds `KZ2X-7` too.  `resolve` records 44.0.0.2 as
`W1AW-5` and releases the echo, which goes out as a UI frame to
`W1AW-5` under 0xCC.  The reply arrives under 0xCC and is written to
the device.

**The same in virtual circuit mode.**  `W1AW-5` has `mode="vc"`.  The
echo is held while ipgated connects from its endpoint to `W1AW-5`
under PID 0xCC.  A user at W1AW-5 is at this moment connected to the
node here, so there is a link already and the circuit joins it; no
SABM goes out.  The echo goes out in an I frame under 0xCC between the
user's text frames, and the reply comes back the same way to ipgated's
circuit while the text goes on to stationd's.

The user types `BYE` and the node closes its text circuit: no DISC is
sent, and the link stays for ipgated's circuit.  When no packet has
crossed that for five minutes ipgated disconnects, and packetd sends
DISC.  Had the user's own station sent DISC instead, the link and both
circuits would have ended with it, and the next packet for 44.0.0.2
would have ipgated connect again, this time with a SABM.

**A link opened from the far end.**  W1AW-5 runs LinBPQ and sends a
SABM to `KZ2X-7` to carry IP.  W1AW-5 is a peer of ipgated's endpoint,
so packetd answers UA and rings nobody; the node here says nothing.
The first I frame under 0xCC rings ipgated, which answers, and the
packet is written to the device.

**A host across NET/ROM.**  `nr0` has 44.0.1.1/24 and the entry
`host "44.0.1.9" "K1ABC-4"`.  A packet for 44.0.1.9 is found on the
link by `fib` and in the table by `resolve`, and goes as a NET/ROM
datagram of family 0x0C, 0x0C from `KZ2X` to `K1ABC-4`, which
packetd's router sends to whichever neighbor is its best route there.
K1ABC-4 runs LinBPQ, whose reply comes back the same way and is
delivered to ipgated's endpoint, since it lists that family.

**A gateway.**  The operator adds `ip route add 44.56.0.0/16 via
44.0.0.2`.  A packet for 44.56.1.1 arrives on the device; `fib` asks
the kernel and is told 44.0.0.2, and from there it is the first
example.  The operator deletes the route; the kernel says so, `fib`
forgets what it knew, and the next packet is asked for afresh.

## Testing

`resolve`, `sixlowpan`, and the ARP and neighbor discovery codecs are
tested as the protocol crate's are: worked examples with the bytes
written out, and properties of at least 1024 cases that what is
written reads back and that no input panics.  The ARP examples are the
bytes Linux and LinBPQ send, taken from their sources.  RFC 6282 gives
no examples, so the compression examples are worked by hand from its
text and checked against `smoltcp`'s 6LoWPAN, a development dependency
held at 0.14.0, both ways: an ARNCE EUI-64 given to it as an IEEE
802.15.4 extended address yields the same identifier.  That release
writes no traffic class or flow label and keeps only sixteen bits of a
flow label it reads, its four-bit UDP port form is wrong both ways,
and it reads the destination port of the form that carries eight of
its bits from the wrong octet; so what it writes is compared only
without a traffic class, what it reads only with none or a class alone
and never in either of those port forms, and the four-bit port form
rests on the worked examples alone.  `resolve` takes the time as an argument, so its
timeouts are tested without waiting.

`interface` is tested against an in-memory device and a packetd from
testkit: a packet written to the device comes out on the simulated
channel as the frame the examples name, and a frame put on the channel
comes out of the device.  packetd's own tests cover the names with
PIDs: two clients on one address, a UI frame to each by PID, a circuit
under a listed PID sharing a link with a text circuit, a text call
joining a link made for a PID, a peer's SABM that rings nobody,
connect text on a link placed for a PID that reaches no one, a slow
reader that loses frames without the link saying RNR, a NET/ROM
datagram delivered by family and one routed on, and a ROSE call rung
by its call user data.

The live tests, under `tools/interop.sh`, run ipgated on a real device
in a user and network namespace.  They ping two other
implementations, over AX.25 in datagram and in virtual circuit mode
and over NET/ROM:

* JNOS2, which has its own IP stack and answers there, gated on
  `JNOS2_BIN` as packetd's JNOS2 tests are;
* LinBPQ's IP gateway, at the address its configuration gives it,
  gated on LinBPQ's binary as packetd's LinBPQ tests are.  Over
  NET/ROM its host is an ARP entry on port 0, and the pings are of 236
  octets or fewer, since LinBPQ sends a longer packet in a form no
  receiver can read (`Send_AX_Connected` to `SendNetFrame`).

Linux is not tested live for now (the owner, 2026-12-18); what it
sends and accepts is in the worked examples.  Nothing else carries IP
over ROSE or over ARNGLL, so those tests run two ipgated instances on
two packetds across a simulated channel, each in its own namespace,
and ping from one to the other: over ROSE, and over ARNGLL in IPv4,
IPv6 and AR-6LoWPAN.

`device` and `fib` have tests of their own on each system, which run
when the tools run there: a device is made, a route is added, and the
next hop is the one named.

## Order of work

One epic, its features in this order.  Each feature's tasks are
written when it starts.

1. **Names that list protocols.**  packet-api.md, the dispatch rules,
   the `.proto` files, `urf::wire` and `urf::packet`, and packetd: UI
   frames by PID, circuits by PID, peers, text joining a link, NET/ROM
   datagrams by family, ROSE calls by identifier, ARNGLL by protocol,
   the port's protocol number, and replacing an endpoint's groups.
2. **ipgated over AX.25 in datagram mode on Linux.**  The crate, its
   configuration, the TUN device, `fib`, `resolve` with ARP, and the
   live tests against JNOS2 and LinBPQ.
3. **Virtual circuit mode.**
4. **IP over NET/ROM.**
5. **IP over ROSE.**
6. **IPv4 over ARNGLL.**
7. **IPv6 over ARNGLL**, with neighbor discovery and groups.
8. **AR-6LoWPAN.**
9. **The TAP front end.**

`device` and `fib` for FreeBSD, OpenBSD, illumos and macOS are tasks
of feature 2, after Linux's, and of feature 9 for TAP.  The crate's
row in [layering](/docs/design/layering.md) and in `CLAUDE.md` comes
with feature 2.

## Where the specifications are silent

These are this design's own choices, for want of a specification to
follow, and each is the owner's to overrule.

* **IPv6 interface identifiers.**  The ARNGLL specification does not
  say how a HAM-64 address becomes an identifier.  This design uses
  ARNCE's EUI-64 form, made into an identifier as RFC 4291 makes any
  EUI-64.  ARNCE gives no form to an address of twelve characters
  that does not end in `1` to `4`, and the owner chose to refuse an
  IPv6 interface at such an address rather than give it an identifier
  that two stations might share, which nothing would notice, since
  duplicate address detection does not run on a TUN device.
* **Neighbor discovery.**  The specification cites RFC 6775 for
  protocol 6, whose registration needs border routers that ARNGLL does
  not yet define.  This design uses RFC 4861 for protocols 5 and 6
  alike, and reads link-local addresses from their identifiers as
  RFC 6775 does.
* **The link-layer address option.**  Sixteen octets, as RFC 4944 has
  for an EUI-64, holding the HAM-64 address.
* **AR-6LoWPAN beyond its addresses**, as the section above says.
  The specification's "HAM-64 addresses in place of EUI-64" is read
  as the ARNCE EUI-64 form of the HAM-64 address, so that compression
  and neighbor discovery derive the same identifier.  The beacon's
  IPv6-MTU parameter is not read: ipgated sends at 1280, which that
  parameter may not go below, and refuses a datagram larger than 1280
  as Linux does.
* **IP over ROSE.**  All of it: RFC 1356 was written for X.25 and
  nothing applies it to ROSE.  The MTU of 1500 and the one octet of
  call user data are that RFC's.  The callsign `IP` is this design's,
  after FPAC's `WP` and `FPACRT`.  A datagram is a packet sequence
  because packetd cuts a write at its paclen with the M bit; a Linux
  end would not join the pieces, and none is an end here.
* **ARP beside IPv4 under protocol 4.**  The ARNGLL specification
  tells them apart by the first nibble, 0x4 for IPv4 and 0x0 for ARP,
  but the ARP it lays out begins with the hardware type 0x2201, whose
  first nibble is 0x2.  ipgated takes 0x4 for IPv4 and reads anything
  else as ARP, which refuses what is not ARP over ARNGLL.
* **The times.**  Three ARP or neighbor requests five seconds apart, a
  minute unreachable, twenty minutes before an entry is asked for
  again, and five minutes before an idle circuit is disconnected.  The
  kernel's own were tuned for Ethernet.

## To be confirmed when the work reaches it

* **The crates.**  `device` opens the device through `tun-rs` on
  Linux, FreeBSD, OpenBSD, macOS and illumos.  On illumos `tun-rs`
  offers TUN alone, so there `device` opens the `tap` driver itself:
  it takes the unit the name asks for, joins an IP and an ARP stream
  for it beneath `/dev/udp`, and gives `tun-rs` only the stream that
  carries the frames to read and write.  The hardware address and the
  MTU are set with `ifconfig`, and the streams are unlinked when
  ipgated ends.  Its interfaces there are named `tunN` and `tapN`.
  `tun-rs` does not build for FreeBSD on 32-bit systems, so ipgated
  does not either.  No crate looks up a next hop for a destination on every
  system, so `fib` speaks `rtnetlink` on Linux and the routing socket
  itself, through `libc`, on the other four.  It writes and reads the
  routing messages as octets laid out as each system's headers have
  them: the header's size and the offsets of its fields differ on all
  four, and the addresses after it are padded to a `long` on FreeBSD
  and OpenBSD, to four octets on macOS, and not at all on illumos,
  whose addresses carry no length and are sized by their family.  The
  requests that give the device its link-local address and neighbor
  times are the systems' own ioctls, with their numbers made from the
  sizes of the structures they carry.  That code has been checked to
  compile against each system's `libc` and has run on none of them;
  the first run on each confirms the layouts and the ioctl numbers,
  which were written from the systems' headers as they are known and
  not read from the headers themselves.  IPv6, ICMPv6 and neighbor
  discovery are urf's own codecs, beside `ip`, `arp` and `igmp`, as
  the owner chose: `smoltcp`'s `wire` module writes the link-layer
  address option only in Ethernet's and IEEE 802.15.4's forms, not the
  sixteen octets that hold a HAM-64 address.  Its 6LoWPAN is written to
  IEEE 802.15.4's addresses too; an extended address bends to HAM-64
  through the ARNCE EUI-64 form, but ipgated compresses with its own
  code, beside resolution's addresses, and uses `smoltcp` only to
  check it.
* **Carrier.**  What the systems other than Linux offer a program in
  place of `TUNSETCARRIER`.  Until that is known ipgated leaves the
  carrier alone there, and drops and counts what it reads from the
  device while its endpoints are not held.
* **The next hop on a TUN device.**  That a route through a gateway on
  a point-to-point device answers a lookup with that gateway on each
  of the five systems.  Feature 2's `fib` tests say so for Linux.
  Elsewhere `fib` writes an `RTM_GET` for the destination alone and
  reads replies until the one that bears its own process and sequence
  number.  A reply with an error is that error.  The gateway it names
  is the next hop only when the route's `RTF_GATEWAY` flag is set,
  since a route to the far end of a point-to-point device names the
  device's own address as its gateway without that flag, and illumos
  names the interface's address for every route on the link; without
  the flag, or with a gateway that is a link-layer address, the
  destination is its own next hop.  The BSDs and macOS embed the
  interface index in the second and third octets of a link-local
  address, which `fib` clears in what it reads and sets in a
  link-local destination it asks about, where illumos takes the index
  as the address's scope.  Unlike Linux's lookup the request names no
  interface, so a destination the kernel routes out of another
  interface is answered with that interface's gateway.  The first run
  on each system confirms that the lookup answers as on Linux, and
  whether naming the interface is needed.  The routing socket's change
  notices stand in for rtnetlink's groups: an added, deleted or
  changed route, or an address added or deleted, discards what `fib`
  holds, and a socket that overflowed and lost notices discards both.
* **The link-local address and neighbor times elsewhere.**  FreeBSD
  keeps a switch for each interface, `ND6_IFF_AUTO_LINKLOCAL`, for the
  kernel's own link-local address: ipgated clears it, adds its address
  with a prefix of 64 and lifetimes that never end, and removes any
  other link-local address.  It sets the device's IPv6 retransmit time
  to five seconds through the same neighbor discovery request.
  OpenBSD has no such switch, and macOS's public headers show none:
  OpenBSD makes its own link-local address when the first IPv6
  address is added to an interface that has none, so ipgated adds its
  own first and then removes any other, as it does again whenever the
  addresses change.  Neither keeps an IPv6 retransmit time for each
  interface that a program may set, so a TAP interface there has the
  system's.  illumos keeps an interface's link-local address on its
  zeroth logical interface.  ipgated plumbs IPv6 on the device when
  `tun-rs` has not, sets the interface's `IFF_NOLINKLOCAL` flag, gives
  the zeroth logical interface its own address with a prefix of 64,
  and removes any other link-local logical interface; it would set
  the retransmit time through `SIOCSLIFLNKINFO`, but illumos gives
  ipgated no TAP device, so nothing asks for it.  The first run on
  each system confirms that these requests do what the headers say,
  that the kernel makes no address of its own while ipgated's is held,
  and on illumos that the IPv6 interface, which ipgated plumbs after
  `tun-rs` has set the MTU, carries the device's MTU.
* **Call user data in transit.**  That a CALL REQUEST with user data
  crosses the switches between two stations.  packetd's and the
  kernel's send it on; a RATS switch is untried.
* **The live rigs.**  The first runs, on 2026-12-20, settled these.
  LinBPQ's IP gateway does not run without an `ADAPTER`, an Ethernet
  interface it opens through `pcap`, and it answers no ping itself: it
  rewrites a packet for its own address to the adapter's and hands it
  to the host through a TAP device.  Its rig therefore runs in a
  namespace of its own, with a TAP device as the adapter.  LinBPQ
  learns the station of an address it has no route to from the frame
  that brings a packet from it.  JNOS2 answers only for an address one
  of its interfaces holds, and reaches a host over NET/ROM by a host
  route on its `netrom` interface and an entry `arp add <address>
  netrom <node>`.
* **LinBPQ on 64-bit systems.**  Built for a 64-bit system, LinBPQ
  sends every IP packet on a virtual circuit or over NET/ROM with four
  stray octets before it and its last four missing: `SendNetFrame`
  (`IPCode.c`) counts its offsets from a four-octet pointer.  On a link
  the first stray octet stands where the PID should.  No receiver can
  read these, and ipgated drops them.  Its UI frames are sound, and it
  reads what ipgated sends in every mode.  So that the live tests prove
  both directions, `tools/interop.sh` corrects those offsets in the
  copy of LinBPQ it builds, as the owner chose on 2026-12-20; an
  uncorrected LinBPQ on a 64-bit system exchanges IP with ipgated in
  UI frames alone.
