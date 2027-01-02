# IP over packet radio: ipgated

## Problem

A station that runs packetd, the daemon that speaks the packet-radio
protocols, needs a way to carry IP over its radio ports.  On Linux the
kernel used to do this: an AX.25 port was a network interface, and the
host's own TCP/IP stack sent and received on it.  That code is no longer
in the kernel and is maintained out of tree
(`/home/cross/reference/mod-orphan`).  It could not serve this station
in any case, because packetd owns the ports and the kernel does not see
them.  ARNGLL has never had a host interface at all, and its reference
implementation carries no IP.

ipgated is a client program of packetd, built like kissemud, the TNC
emulator.  It gives the host a TUN or TAP device for IP over AX.25,
equivalent to what the kernel had, and for IP over ARNGLL, which is new.
IPv4 over AX.25 has to interoperate with Linux and with LinBPQ.  ipgated
also carries IP over NET/ROM, as LinBPQ, JNOS2 and Linux all do, and IP
over ROSE, which no other program carries in a form that works.

## What the kernel did

The kernel's behavior is the reference for the AX.25 side, so this
section describes it, and names the file in mod-orphan where each part
is found.

An AX.25 port is a network device of type `ARPHRD_AX25` whose hardware
address is the port's seven-octet AX.25 address and whose broadcast
address is `QST-0` (`ax25_addr.c`, `ax25_bcast`).  Because this device
type is one of the kernel's own, the kernel's ARP supports it directly,
with hardware type 3, protocol type 0x00CC and hardware addresses of
seven octets.  ARP packets are sent as UI frames under PID 0xCD, and
requests go to `QST-0`.  A packet with any other protocol type is
dropped (`net/ipv4/arp.c`, `arp_process`).

An IP datagram is sent in one of two modes (`ax25_ip.c`,
`ax25_ip_xmit`).  In datagram mode it is the information field of a UI
frame under PID 0xCC, which is sent to the neighbor's address through
any digipeaters named in the neighbor's entry in the AX.25 route table.
In virtual circuit mode it is passed to the connected-mode link to that
neighbor, and a link is made if there is none.  There it is sent in I
frames under PID 0xCC, segmented if it is longer than the link's paclen
(`ax25_out.c`, `ax25_output`).

The mode comes from the neighbor's entry in the AX.25 route table
(`ax25_route.c`, `ip_mode`), or, if there is none, from the device's
default (`AX25_VALUES_IPDEFMODE`, datagram).  In spite of its name, that
table is not an IP routing table: it maps a destination address to a
digipeater path and a mode.

When a UI frame arrives under PID 0xCC or 0xCD, addressed to the device
or to `QST-0`, it goes to the IP stack or to ARP respectively
(`ax25_in.c`, `ax25_rcv`).  An I frame under PID 0xCC goes to the IP
stack too, on any link and whoever made the link (`ax25_rx_iframe`).  A
SABM to the device's address is accepted even if no socket is listening,
so that a neighbor can open a link for IP.  The device's address can
also be shared with other programs.  `ax25d` listens for text calls on
the same address that the IP stack uses, and the PID of each frame
decides which of them receives it.

## Who else speaks it

| | Linux | LinBPQ's IP gateway (`IPCode.c`) | JNOS2 |
|---|---|---|---|
| ARP | Type 3, protocol 0x00CC, UI under 0xCD to `QST-0` | The same (`AXARPREQMSG`), and it answers for addresses it routes to | The same |
| Datagram mode | UI under 0xCC | UI under 0xCC (`Send_AX_Datagram`) | UI under 0xCC |
| Virtual circuit mode | I frames under 0xCC, segmented past paclen | I frames under 0xCC on a link it makes if it has none, segmented past 256 (`Send_AX_Connected`, `SendNetFrame`) | I frames under 0xCC |
| A SABM it receives | Accepted, no socket needed | UA, and its connect text where it is set to send one; the first text frame starts the node | UA; the first text frame starts the mailbox |
| Over NET/ROM | A datagram of family 0x0C, id 0x0C, to the node; no ARP, a fixed entry for each host (`nr_dev.c`) | The same (`SendNetFrame`, `L4Code.c`) | The same (`nr3.c`, `nr_sendraw`) |
| Over ROSE | A DATA packet on no call, and no way in (`rose_dev.c`) | None | None |

Over AX.25 all three use the same frames, and ipgated uses them too.
They differ in what the station at the far end of a link does with text.
For that reason the dispatch rules below say what happens to text on a
link made for IP.

Over NET/ROM the three agree as well.  An IP packet is the payload of a
NET/ROM datagram, which is a frame whose opcode is zero and whose index
and id octets identify a protocol family instead of a circuit.  For IP
these are 0x0C and 0x0C.  The datagram is addressed from node to node,
and is routed like any other NET/ROM frame.  None of the three runs ARP
over NET/ROM.  Instead, each has to be configured with the node at which
an IP address is found.

Over ROSE there is no working implementation to agree with.  The
kernel's ROSE device writes a DATA packet with the Q bit on channel zero
and never places a call, and nothing in `net/rose` passes a received
packet to IP.  FPAC, the ROSE node software for Linux
(`/home/cross/reference/fpac`), does not carry IP either, and uses the
host's TCP/IP.  The standard for IP over X.25 is RFC 1356, and this
design follows it.

ROSE itself is described in F6BVP's descriptive specification
(`/home/cross/reference/rose-spec/rose-spec.md`), which was written from
the RATS switch, the kernel and a day's capture on a working node.
Three points in it matter for IP:

- ROSE has no port numbers, and the application is chosen by the called
  callsign.  FPAC's white pages answer at `WP` and its route exchange at
  `FPACRT` (7.3, and FPAC's `doc/fpac-protocols.md`).
- No CALL REQUEST in the capture carries user data.  A transit switch
  does, however, forward a CALL REQUEST unchanged except for its channel
  (5.3, 7.4).
- Linux neither sets nor reads the M bit.  It sends each write as one
  packet, whatever its length, and leaves AX.25 to segment it (5.5).

## What stands in the way

Three things make this harder for a client of packetd than it was for
the kernel.

**The device.**  A program cannot register an `ARPHRD_AX25` device.  The
kernel offers a program two alternatives.  A TUN device carries bare IP
packets and leaves address resolution to the program.  A TAP device
carries Ethernet frames, and the kernel resolves addresses in Ethernet's
form.

**The address.**  A name on packetd belongs to one client.  If a name
were only an address, packetd would give every AX.25 UI frame for that
address to one endpoint, whatever its PID, and every ARNGLL frame for a
station to one endpoint, whatever protocol it carries
(`packetd/src/listener.rs`, `deliver` and `deliver_arngll`).  stationd,
the station daemon, and an IP program could not then both hold `KZ2X-7`.

**The next hop.**  A TUN device passes the packet to the program without
the kernel's routing decision.  If the destination is reached through a
gateway station, the program sees only the final destination.

## Decisions

| Question | Decision | Passed over |
|---|---|---|
| Device | Both, TUN first.  The device sits behind one boundary so that TAP is a second front end. | TUN alone; TAP alone |
| Address | Shared with the station's own, divided by PID on AX.25 and by protocol number on ARNGLL, as Linux and JNOS divide it. | An address of its own for IP, which needs no change to packetd but makes every IP peer learn a second SSID and lets one client hold `QST` |
| How the interface shares it | The PIDs or protocol numbers are part of an endpoint's name, and a circuit is one PID's use of a link. | A separate layer 3 service carrying (neighbor, packet) on one stream, which is a second way to reach a link; the monitor for receiving, which loses frames and cannot carry a circuit |
| An unlisted PID on a link | An I frame under a PID that is not text and that no endpoint lists is dropped and counted. | Delivery to the text circuit |
| A slow reader on such a circuit | Its frames are acknowledged, dropped and counted.  No other reader is treated so. | Holding the receive window, which would stall a text circuit on the same link |
| A station that opens a link for IP | An endpoint that lists PIDs names the stations it expects links from, and a SABM from one rings nobody. | Ringing the text endpoint as any SABM does, so that the node greets a peer that wanted IP and two nodes' prompts answer each other; an address of its own for virtual circuit mode |
| A text call to a station an IP link already reaches | It joins the link. | Refusing it as a call onto an internode link is refused |
| Next hop | The kernel's routing table, asked for each new destination. | Routes in ipgated's own configuration, a second table to keep in agreement |
| IP versions | IPv4 and ARP over AX.25; IPv4 over NET/ROM and ROSE; over ARNGLL, IPv4 and ARP (protocol 4), IPv6 (protocol 5) and AR-6LoWPAN (protocol 6). | IPv4 alone; IPv6 over ROSE, where every neighbor would be fixed by configuration |
| IP over ROSE | RFC 1356: a call whose user data begins 0xCC, one circuit to a peer, a datagram to a packet sequence.  The call is to and from the callsign `IP`, as FPAC's services have callsigns. | The called callsign alone, which is ROSE's own way and needs no change to the interface; the kernel's bytes, which never worked |
| Live tests | Against LinBPQ and JNOS2. | Against Linux, for now |
| ARNGLL and the MTU | One device for each family: an ARNGLL interface carries IPv4 or IPv6, as Linux has `wpan0` for an 802.15.4 radio and `lowpan0` above it. | One device at 1280 with ipgated fragmenting IPv4; one device the size of a frame, which the kernel will not run IPv6 on |
| Who configures the device | ipgated makes or opens it and sets its MTU.  Its IP addresses and routes are the operator's. | ipgated applying addresses and routes from its configuration; a device configured wholly beforehand |
| Systems | Linux, FreeBSD, OpenBSD, NetBSD, DragonFly BSD, illumos and macOS. | Linux alone |
| Name | `ipgated`, after LinBPQ's IP Gateway. | `tund`, `netattachd` |

## What the packet interface must offer

The interface is described in
[packet-api](/docs/packetd/design/packet-api.md), and its messages are
in `ax25.proto`, `netrom.proto`, `rose.proto`, `arngll.proto` and
`common.proto` under `api/packet/proto/packet/v1/`.  This section says
what ipgated needs from it and why.  The rule numbers are those of that
document and of the dispatch rules in
[architecture](/docs/packetd/design/ax25-netrom-architecture.md).

All of it follows from one idea.  A name may list the protocols that it
takes, and what arrives for an address goes first to the name that lists
its protocol, and only then to a name that lists none.  The protocol is
a PID on AX.25, a family on NET/ROM, the first octet of call user data
on ROSE, and a protocol number on ARNGLL.

### Names with PIDs

An AX.25 endpoint's name may list PIDs.  A name that lists none receives
UI frames under every PID that no other name on its address claims, and
its circuits are text circuits, under PID 0xF0.  A name that lists some
receives exactly those, in both UI frames and I frames.  A PID that
packetd keeps for itself (0x01, 0x08, 0xCF, and 0xCE if it does FlexNet)
cannot be listed.

A name is in use only if another client holds the same address on a
common port and either the two names list a common PID or both list
none.  The station daemon can therefore hold `KZ2X-7` with no PIDs while
ipgated holds `KZ2X-7` for 0xCC and 0xCD, but a second IP program that
asks for 0xCC there is refused.

packetd looks at the PID before the address.  A UI frame goes to the
endpoints that list its PID, and among them to the one with the most
specific address (AN8).  Only if none of them matches its destination
does it go to the most specific endpoint that lists none.  ARP and
datagram mode need nothing more than this.  `QST-0` is a name like any
other, so ipgated binds it for 0xCC and 0xCD, and everything else sent
to `QST` is left to other clients.

### Circuits by PID

Virtual circuit mode needs a link that is shared by PID, in the way that
packetd already shares one with its own layer 3 (DP5 to DP8).  The same
rules are applied to a client's PIDs, so no new kind of object is
needed.

**A circuit is one PID's use of a link.**  An I frame under a PID that
an endpoint lists goes to that PID's circuit on the link (DP5).  Text,
PID 0xF0, goes to the text circuit.  A frame under any other PID is
dropped and counted, as it is by the kernel.  It cannot be given to the
text circuit, because a circuit's stream does not say which PID a packet
came under, and the reader would take it for text.  A link carries at
most one text circuit and at most one circuit for each listed PID.  A
call names its PID with the circuit's `pid` option, which on such a
circuit cannot be changed once the call has been placed.

**The first frame rings.**  When an I frame arrives under a listed PID
on a link that has no circuit for that PID, it rings the endpoint that
lists it, as a call that rides the link (DP6).  `Answer` sends nothing
on the air, and the frame that rang is the first one that the circuit
delivers.  Further frames under that PID that arrive while the call is
ringing are kept, up to as many as a circuit holds, and the rest are
dropped and counted.

**Connecting joins.**  When an endpoint that lists PIDs makes a
`Connect` that names one of them, the circuit joins the existing link to
that station, or a link is made if there is none.  A text `Connect` to a
station that is already reached by such a link also joins it and sends
no SABM, and the far end learns of the text circuit from its first
frame.  A second text circuit, or a second circuit under one PID, fails
with `ALREADY_LINKED`.

**Peers.**  An endpoint that lists PIDs may name the stations from which
it expects links.  When one of them sends a SABM to the endpoint's
address, packetd answers UA and rings nobody, just as DP1 answers a
neighbor node.  The link is held for the endpoint, and what arrives on
it is dispatched by PID.  The first text frame on it rings the text
endpoint under DP6, so a person who calls from that station is greeted
once they have sent something.  A SABM from any other station is
dispatched by the other rules.  If an address is held only by endpoints
that list PIDs, it accepts calls only from their peers.  A SABM to it
from anyone else is ignored under DP4, as one to `QST-0` should be.

**Text on a link made for a PID.**  A link that this station places for
a listed PID has no text circuit.  Text that arrives on it while it has
none is not offered to anyone.  Nobody called the node, so such text is
the far end's connect text, which LinBPQ can be configured to send in
answer to every SABM.  If it were offered to the node here, the two
nodes' prompts would answer each other.  The same rule applies, for the
same reason, to a link that the router places for a neighbor.

**When the link ends.**  The link ends when it is no longer used by a
text circuit, by layer 3 or by a client's circuit (DP8).  A link that is
held for a peer and has no circuit yet counts as in use until five
minutes pass, the same time that the router uses, with no frame under a
listed PID in either direction.  In the meantime it belongs to packetd,
which OW1 allows for.  A DISC or DM from the far end ends the link and
every circuit on it.

**A slow reader loses frames.**  A circuit under a listed PID never
holds back the link's receive window.  If the client has no room for a
frame, the frame is acknowledged on the link and dropped, and the
circuit's stream reports how many were lost, as an endpoint's `Dropped`
does.  ST3 and ST4 make an exception for such a circuit.  For every
other reader the frames wait: text waits in the window until its reader
has room, and so do NET/ROM and ROSE frames while their taps are full.
The difference is justified because a client that names a PID speaks a
protocol that recovers from loss by itself, and holding the window for
it would stall the text circuit that shares the link ("PID Multiplexing
and Head-of-Line Blocking" in the architecture).

On such a circuit, segmentation is used where the two stations have
agreed to it with XID, or where the neighbor has the
`segment_unnegotiated` option, which is for the kernel, LinBPQ and
JNOS2, because they segment IP whatever the version.  On such a link a
packet longer than the link's N1 arrives whole, and the largest packet
that the circuit accepts is what 128 segments can carry.  On any other
link the largest packet is N1, and a segment that arrives is dropped.

### NET/ROM datagrams by family

A NET/ROM datagram is a frame whose opcode is zero.  packetd forwards
one toward another node as it does any other frame.

A NET/ROM endpoint's name may list families.  A family is the pair of
octets that a datagram carries where a circuit's frame carries its index
and id.  Such an endpoint receives datagrams and no calls.  Its name
must use the node address of the station's identity, because a datagram
is answered to the node it came from, and the node's own address is the
only one to which other nodes hold a route.  Each protocol has its own
names, so this does not conflict with anything the station daemon holds.

A client sends a datagram from the endpoint to a node and names the
family.  This differs from the unconnected packet of BN4 and BN5, which
is link-local and never routed.  A datagram names no port and no path,
because packetd routes it like a frame of its own.  packetd replies when
the frame has been handed to the link toward its first hop, or refuses
the datagram if there is no route to the node.  The two sequence octets
of the header are sent as zero and ignored on arrival, as in Linux and
LinBPQ.  A datagram holds 236 octets, whatever links it will cross,
which is the constant that the kernel and JNOS2 use.

A datagram addressed to this node is never passed to the circuits.  If
an endpoint lists its family, it is delivered there together with its
family and the node it came from.  Otherwise it is dropped and counted,
and nothing is sent in answer.

### ROSE calls by protocol identifier

A ROSE CALL REQUEST may carry call user data, and RFC 1356 uses its
first octet to say what the call carries.  A client gives call user data
when it dials, up to the sixteen octets that X.25 allows in a call
without fast select, and a call that rings shows the caller's.  A ROSE
endpoint's name may list identifiers.  A call whose user data begins
with a listed identifier rings the endpoint that lists it.  Any other
call, whether it has no user data or a different first octet, rings the
endpoint that lists none.

No other rule is needed, because a ROSE circuit has a channel and a
window of its own.  It shares nothing with a text call, and a slow
reader holds back only its own window.

In practice, ROSE stations do not use call user data.  When packetd
switches a call onward, it sends the user data intact, as the kernel
does.  What a RATS switch does with it is not known.

### Names with protocol numbers

ARNGLL has a single protocol number for the whole network, which it
announces in its beacon.  On a multi-protocol network (protocol 1), each
data frame instead begins with the number of the protocol that it
carries.

An ARNGLL endpoint's name may list protocol numbers, by the same rules
as PIDs, so that two endpoints of one client can hold one address for
different protocols.  A packet sent from such an endpoint names its
protocol, and a received packet says which protocol it came under.  On a
multi-protocol network packetd adds the leading number to a packet it
sends and removes it from one it receives.  On a network of one protocol
there is no leading number, and every data frame belongs to that
protocol.  A send under a protocol that the network does not carry is
refused.

A frame for one station goes to the endpoint that lists its protocol, or
if there is none, to the one that lists no protocols.  A frame to all
stations goes to every endpoint that lists its protocol, and a frame to
a group goes to those of them that named the group.  Both also go to
every endpoint that lists none, and such an endpoint sends and receives
payloads exactly as they are on the air.

IPv6 is sent differently under protocols 5 and 6, so a client must be
able to learn what the network carries.  For this reason what the
interface reports about a port includes its ARNGLL protocol number.

The groups that an IP interface listens to change while it runs, as the
kernel joins and leaves multicast groups.  A client must therefore be
able to replace the groups of an endpoint that it holds, without giving
up the endpoint.

## ipgated

ipgated is a client of packet.v1 over `urf::packet`, like kissemud.  It
depends on `urf` and on the generated messages in `api/packet`, but on
no other program, and does not need stationd.  Each interface it
presents is one task that owns its device, its neighbor table and its
endpoints, and the interfaces share nothing with each other.

### Configuration

```kdl
daemon {
    address unix "/run/packetd/client.sock"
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

An interface has the name that the kernel will give it, and one block
that describes its link layer.  An interface over AX.25 or ARNGLL is on
one of packetd's ports, which is named in that block.  NET/ROM and ROSE
are not tied to a port, so their blocks name none.  A port can have only
one AX.25 interface, since each binds `QST-0` there listing 0xCC and
0xCD.  `daemon.address` has the same meaning as in kissemud.  ipgated
always keeps its counts, and `daemon.telemetry #true` exports them over
OpenTelemetry, as `node.telemetry` does for packetd.

For AX.25, `id` is the address that the interface sends from and answers
at.  `mode` says how IP is sent to a neighbor that has no entry, and is
`datagram` by default.  Each `neighbor` corresponds to an entry of the
kernel's AX.25 route table.  It gives the digipeaters through which that
station is reached, in order, and the station's mode.  The longest of
these paths lowers the interface's MTU (see "The device").  The
interface's endpoint names every neighbor as a peer, whatever its mode,
because the mode only says how this station sends, and a neighbor may open
a link in either mode.  `arp` ties an IP address to a station, and ipgated
then never sends an ARP request for it.

For NET/ROM, `id` is the station's node address, which the interface
sends from and answers at.  packetd refuses a bind for any other.  Each
`host` says at which node an IP address is found.  For ROSE, `address`
is the X.121 address that the interface answers at, and each `host`
gives the X.121 address to call for an IP address.  Any number of IP
addresses may be at one X.121 address.  The callsign at both ends of
every call is `IP`, and is not configured.  Neither link layer has any
other way to find a host.

For ARNGLL, `address` is the interface's HAM-64 address and `family` is
`ipv4` or `ipv6`.  Two interfaces may share an address if they are of
different families.  The address of an `ipv6` interface must have an
ARNCE EUI-64 form, because the interface's link-local address is made
from it, and the configuration refuses an address without one.  Every
address of eleven characters or fewer has the form, but an address of
twelve has it only when it ends in `1` to `4`.

A `neighbor` names the relay through which a station is reached.
`encapsulation` says how IPv6 is sent on a multi-protocol network, and
is `6lowpan` by default, or `plain`.  On a network of one protocol the
protocol decides this, and the setting is not used.

Setting `tap #true` in an interface makes its device a TAP device.

### Modules

| Module | What it holds |
|---|---|
| `config` | The configuration above, parsed into types that cannot hold an invalid interface |
| `device` | The kernel device: opening or making it as a TUN or a TAP device, its MTU and carrier, and reading and writing packets or frames |
| `fib` | The next hop for a destination, and the device's own addresses, both learned from the kernel |
| `resolve` | Neighbor resolution without IO: ARP in the forms used on AX.25 and ARNGLL, IPv6 neighbor discovery, the neighbor table and the packets waiting on it |
| `hosts` | The host entries of NET/ROM and ROSE, and which hosts are unreachable, without IO |
| `circuits` | The circuits of AX.25's virtual circuit mode and of ROSE without IO: which to call, which carry packets, which are idle |
| `ethernet` | The TAP front end without IO: the Ethernet address of each station, assigned where it has no ARNCE form, and the rewriting of frames, ARP and neighbor discovery between Ethernet's form and the link's |
| `groups` | The multicast groups that the kernel has joined on an ARNGLL device, learned from its IGMP and MLD reports, which `ip::igmp` and `ip::mld` read |
| `ip`, `arp` | IPv6, neighbor discovery, IGMP and MLD, the ICMP errors that say a host is unreachable or a packet too long, and the cutting of an IPv4 packet into fragments; ARP as it is written over ARNGLL and over Ethernet.  The IPv4 header and ARP over AX.25 are read by `urf::ip` and `urf::arp`, because the monitor reads them too |
| `sixlowpan` | AR-6LoWPAN: header compression and fragmentation, without IO |
| `lines` | The circuits of `ax25` and `rose` as tasks: each carries packets both ways between one circuit and the interface, which sends on one circuit to a station and only reads any other |
| `ax25` | The AX.25 side: the endpoints, unconnected packets under 0xCC and 0xCD, the circuits of virtual circuit mode |
| `netrom` | The NET/ROM side: the endpoint and datagrams of family 0x0C |
| `rose` | The ROSE side: the endpoint and one circuit to each host |
| `arngll` | The ARNGLL side: the endpoint, packets under protocols 4, 5 and 6, groups |
| `interface` | One interface's task and its `Handle`: it reads the device and the endpoints and drives the rest.  Its part for each link layer takes IP packets from a TUN device and, through `ethernet`, frames from a TAP device |

`resolve`, `hosts`, `circuits`, `groups` and `sixlowpan` are the
functional core.  Each is given what has happened (a packet from the
device, a frame from the air, a call that connected or failed, the time)
and returns what to do (send this frame, place this call, write this
packet, wait this long).  None of them opens anything or reads a clock.
`device`, `fib`, `lines` and the modules for the four link layers are the
shell.

### The device

`device` presents one type to the rest of ipgated, with which it reads
and writes packets and sets the MTU and the carrier.  Underneath, the
systems provide:

| System | TUN | TAP | Routing table |
|---|---|---|---|
| Linux | `/dev/net/tun`, `IFF_TUN` | `IFF_TAP` | rtnetlink |
| FreeBSD | `/dev/tun` | `/dev/tap` | routing socket |
| OpenBSD | `/dev/tunN` | `/dev/tapN` | routing socket |
| NetBSD | `/dev/tunN` | `/dev/tapN` | routing socket |
| DragonFly BSD | `/dev/tunN` | `/dev/tapN` | routing socket |
| illumos | the `tun` driver | the `tap` driver | routing socket |
| macOS | `utun` | none of its own; a pair of `feth` interfaces | routing socket |

`device` uses the `tun-rs` crate, except on DragonFly BSD and for a TAP
device on illumos, and asks for no packet information header, so each read and
write is one bare packet or frame.  On Linux this is the kernel's
`IFF_NO_PI`.  On the BSDs and macOS the address family goes
ahead of each packet of a TUN device, and `tun-rs`, or `device` itself on
DragonFly BSD, removes it from what it reads and adds it to what it writes.

On Linux ipgated opens the device named in its configuration, or makes it
if it does not exist, and the device stays when ipgated ends, with its
addresses and routes.  On FreeBSD it always makes the device and gives it
the configured name, which may be any name that no other interface has.  The
device goes when ipgated ends, so its addresses and routes are set again
after each start.  Elsewhere the name has to be the system's own, such as
`tun0`, and on the other BSDs too the device goes when ipgated ends.
NetBSD's `/dev` has the units 0 to 3 of each, and `MAKEDEV` makes more.  On
DragonFly BSD a device that is already there, because the operator made it or
because ipgated was killed, is opened again unless another program has it.

FreeBSD and DragonFly BSD make a TUN device as a point-to-point interface.
Such an interface has one far end, and the kernel refuses an IPv4 route
through any other station on the link.  A packet radio port reaches many
stations, so ipgated puts the device in broadcast mode with `TUNSIFMODE`
before it brings the device up.  An address is then given with its subnet
alone, as on Linux, and any station of the subnet may be a gateway:

```
ifconfig ax0 inet 44.0.0.1/24
route add -net 44.1.0.0/16 44.0.0.9
```

On OpenBSD and NetBSD ipgated leaves a TUN device as the point-to-point
interface that the system makes.  The kernel there accepts any station as a
gateway once the subnet has a route on the device, which the operator adds
with the address:

```
ifconfig tun0 inet 44.0.0.1/24
route add -net 44.0.0.0/24 -iface 44.0.0.1
route add -net 44.1.0.0/16 44.0.0.9
```

ipgated then sets the device's MTU and brings it up once.  All of this
needs the privilege that the system requires for configuring an
interface (`CAP_NET_ADMIN` on Linux), so ipgated runs with it.

The MTU depends on the link layer:

- For AX.25 it is the port's paclen, the length to which the station cuts
  its own traffic there.  The port may carry a longer UI frame, but on an
  FX.25 port, for example, that frame may not fit a block and would then
  go without error correction.  The paclen is the figure for a frame with
  no digipeaters, and each digipeater's address takes seven octets of the
  frame.  A device has one MTU for all its neighbors, so the MTU is the
  paclen less seven octets for each digipeater of the longest path in the
  interface's `neighbor` entries: 225 where the paclen is 239 and the
  longest path has two.  Virtual circuit mode uses the same MTU, because
  a link that does not segment sends an IP packet whole.
- For NET/ROM it is 236, the most that a datagram holds.  The link toward
  a node's first hop may carry less, and only packetd knows how much, so
  packetd refuses a longer datagram (see "Failure").
- For ROSE it is 1500, the default of RFC 1356.  The length of the
  link's frames does not limit it, because a circuit carries a datagram
  as a packet sequence.
- For an ARNGLL interface of family `ipv4` it is the port's paclen, less
  one octet on a multi-protocol network, where that octet names the
  protocol.
- For an ARNGLL interface of family `ipv6` it is 1280.  Under protocol 5
  a packet goes whole, so the port's largest ARNGLL packet has to hold
  that much, whatever its largest AX.25 frame and its paclen.  Under
  protocol 6 it goes in fragments, and these are no longer than the
  paclen.

When packetd reports that the paclen of an AX.25 or ARNGLL port has
changed, ipgated changes the MTU to match.

NetBSD gives a TUN device no MTU below 576, which is more than most AX.25
ports and NET/ROM carry.  ipgated gives the device 576 there where the link
layer calls for less.  The kernel then hands it packets that are too long for
the link, and ipgated cuts them into fragments or refuses them, as it does any
packet that is too long for its next hop (see "Failure").  A TAP device on
NetBSD takes the smaller MTU.

IPv4 needs an MTU of at least 68.  A port's paclen can be less than that,
or the longest path of an AX.25 interface can leave less.  The device of
such an interface has no carrier, whatever its link layer, and ipgated
logs an error that names the interface, the size and the least that IPv4
needs.  For an AX.25 interface with a path, the log also says what the
port carries and what the path to which neighbor leaves of it.  ipgated
learns the paclen from packetd and not from its own configuration, so it
finds this when the interface attaches to packetd and not when it reads
the file.  It checks again at each change of the paclen, because a beacon
on the channel can lower the paclen for a while, and the carrier comes
back when the size is enough.

While ipgated does not hold its endpoints on packetd, it shows the
device as having no carrier, on a system that lets a program do so, as
Linux does with `TUNSETCARRIER`.  On the others, packets from the device
are dropped and counted.  ipgated never takes the device down, because
on Linux that would delete the operator's routes through it.

### Next hop

On a TUN device, the destination of a packet is its next hop only when
the destination is on the link.  Otherwise the next hop is a gateway,
and `fib` asks the kernel which one it chose, by a route lookup for the
destination on this interface, over rtnetlink on Linux and the routing
socket elsewhere.  It keeps the answers, and discards them all when the
kernel reports that a route has changed, or when it holds 1024 and needs
room for another.  The kernel's table, which the
operator sets with `ip route` or `route add`, is therefore the only
routing table, as it was for the kernel's AX.25 device.  `fib` also
keeps track of the addresses that the operator gives the device, since
ipgated answers for them.

On a TAP device the Ethernet destination names the next hop and the
kernel answers for its own addresses, so `fib` looks up no next hops.
It is still what sets the device's neighbor times and, on an IPv6
interface over ARNGLL, gives the device its link-local address and
learns the addresses from which the solicited-node groups are made.

### Resolution

`resolve` finds the station for a next hop, and holds the neighbor
table.  For each IP address the table has the station, when it was
learned, and whether it is fixed by configuration.  While an address is
being resolved, one packet for it waits, and a later packet replaces it,
which drops and counts the first; the kernel's ARP queue was also short.

If an address does not answer three requests five seconds apart, it is
treated as unreachable for a minute.  The packet that was waiting is
answered with ICMP host unreachable (ICMPv6 address unreachable), which
is written to the device.  The source of that message is the next hop
that did not answer, because the kernel drops a packet that arrives with
one of its own addresses as its source.  When an entry is used twenty
minutes or more after it was learned, ipgated asks for the address
again.  A reply or request received from a station refreshes its entry.

**NET/ROM and ROSE** have no way to ask for an address, so `hosts` takes
the place of `resolve` on them.  Its table consists of the `host` entries
in the configuration, and a next hop that is not among them is
unreachable at once.

**ARP over AX.25** is the same as the kernel's and LinBPQ's.  It uses
hardware type 3, protocol type 0x00CC and seven-octet addresses, in UI
frames under PID 0xCD.  Requests go to `QST-0`, and replies to the
station that asked.  `urf::arp` reads and writes it.  ipgated
answers requests only for the addresses that its device holds.

**ARP over ARNGLL** follows the ARNGLL specification.  It uses hardware
type 0x2201, protocol type 0x0800 and eight-octet HAM-64 addresses, in a
data frame under protocol 4, where it is distinguished from an IPv4
packet by the first nibble.  Requests go to all stations.

**IPv6 over ARNGLL** uses the neighbor discovery of RFC 4861.  ipgated
sends and answers the solicitations itself, since the kernel sends none
on a TUN device.  The link-layer address option carries the HAM-64
address in the sixteen-octet form that RFC 4944 gives an EUI-64.

A link-local address whose interface identifier is the ARNCE EUI-64 form
of a HAM-64 address does not need a solicitation, because the station
can be read from it.  Any other address, link-local or not, is
solicited.  An identifier is read as a station only when it is the one
encoding that ARNCE gives that station, so `N6DRC` is read from
`fe80::5c:acff:fe70:f800` and from no other address.  An identifier that
was made in some other way may still match the form by chance.  If a
station read from an identifier does not acknowledge, its address is
therefore solicited before it is treated as unreachable.

So that this station's own link-local address can be read in the same
way, ipgated makes one from the interface's HAM-64 address, gives it to
the device, and turns off the kernel's own.  This is the only address
that ipgated sets.  On Linux the steps have to be taken in this order:

1. ipgated sets the device's MTU to 1280.  Below that the kernel keeps
   no IPv6 state for the device and would refuse the next step.
2. It sets the device's address generation to none, removes any other
   link-local address, and adds its own with a prefix of 64.
3. Only then may the carrier come on.  If a device gains its carrier or
   its MTU while address generation is still on, the kernel gives it a
   link-local address of its own choosing.

Whenever the kernel reports that the device's addresses have changed,
ipgated adds the address again if it is gone.

Router solicitations and advertisements, and MLD, are handled by the
kernel, and pass through ipgated as multicast packets.

### The AX.25 side

ipgated binds two endpoints on the interface's port, both of which list
PIDs 0xCC and 0xCD.  One is at the interface's address and names its
neighbors as peers, and the other is at `QST-0` and names none.

In datagram mode, a packet for a neighbor is sent as one UI frame under
0xCC from the interface's address, through the neighbor's digipeaters.
A broadcast or multicast packet is sent in the same way to `QST-0`.  A
UI frame that arrives at either endpoint is written to the device if it
is under 0xCC, and passed to `resolve` if it is under 0xCD.  The kernel
sends IPv6 packets to the device without being asked, but AX.25 defines
no way to carry IPv6, so they are dropped and counted.

In virtual circuit mode, a packet for a neighbor is sent on the circuit
to that neighbor under PID 0xCC.  If there is no circuit, ipgated
connects one, and holds the packet until the circuit is up or the call
fails.  If the call fails, the neighbor is unreachable, just as when an
address does not resolve.  A call that rings under 0xCC is answered,
whoever is calling, and what it delivers is written to the device.  A
call that rings under 0xCD is rejected, since ARP is not sent on a link.
A circuit that has carried no packet in either direction for five
minutes is disconnected, and the link ends with it if nothing else is
using it.

The mode applies only to sending.  As the kernel did, ipgated accepts a
UI frame, or an I frame on a link that is up, from any station in either
mode.  It is stricter than the kernel about new links.  A SABM from a
neighbor is accepted and rings nobody.  A SABM from a station that is
not a neighbor rings the node like any other call, and IP can follow on
the link that results.

### The NET/ROM side

ipgated binds one NET/ROM endpoint, at the station's node address,
listing the family 0x0C, 0x0C.  A packet for a host is sent as one
datagram of that family to the host's node, and a datagram that arrives
is written to the device.  If packetd has no route to the node, the host
is unreachable, just as when an address does not resolve.  A NET/ROM
network has no broadcast, so broadcast and multicast packets from the
device are dropped and counted, and so are IPv6 packets.

### The ROSE side

ipgated binds one ROSE endpoint, at the interface's X.121 address and
the callsign `IP`, listing the identifier 0xCC.  A packet for a host is
sent on the circuit to that host's X.121 address.  Each packet is one
write, and therefore one packet sequence.  If there is no circuit,
ipgated calls that address, from `IP` to `IP`, with the one octet 0xCC
as call user data, and holds the packet until the call is answered.  If
the call is cleared instead, the host is unreachable.

A call that rings is answered, whoever is calling, and what it delivers
is written to the device.  If the caller's X.121 address is in a `host`
entry and ipgated has no circuit to it, the answered call becomes that
circuit, and serves every IP address there.  From a caller whose address
is in no entry, ipgated reads but never sends.  If the two ends call
each other at once there are two circuits, and each end sends on the one
it placed and reads both.  A circuit that has carried no packet in
either direction for five minutes is cleared.  Broadcast, multicast and
IPv6 packets from the device are dropped and counted.

### The ARNGLL side

ipgated binds one endpoint for the interface, at its address.  The
endpoint lists protocol 4 for family `ipv4`, or protocols 5 and 6 for
`ipv6`, and the groups of the multicast addresses that the device has
joined.  ipgated learns the groups from the IGMP and MLD reports that
the kernel sends on the device, and replaces the endpoint's groups as
they change.

For an IPv6 interface ipgated also adds the all-nodes group and the
solicited-node group of each of the device's addresses, and works them
out again whenever those addresses change.  A TUN device takes no part
in neighbor discovery, so the kernel joins no solicited-node group on it
and reports none.  Without these groups no solicitation would reach the
interface.

An interface binds its protocols even if the network does not carry
them.  packetd accepts the bind either way, and it reports a change to a
port only to an endpoint on that port, so the bind is needed to hear of
a change.  While the network carries none of the interface's protocols,
the device has no carrier and ipgated reports the interface.  It checks
again at each change that the endpoint is told about.

IPv4 and ARP are sent under protocol 4.  How IPv6 is sent depends on the
network:

- It is sent unchanged under protocol 5 if the network carries protocol
  5, or if it carries many and the interface's `encapsulation` is
  `plain`.
- It is sent under protocol 6, compressed and divided to fit the port's
  frame, if the network carries protocol 6, or if it carries many and
  `6lowpan` is chosen.

Both are accepted on arrival.  The fragments of a packet are handed to
packetd as one send, which transmits them in turn, stops at the first
one that is not acknowledged, and reports once for the whole packet.

Neighbor discovery received from the air goes to ipgated's own table and
is not written to the device, since the kernel would answer a
solicitation without the link-layer address that it needs.  The
solicitations and advertisements that the kernel writes are dropped, and
counted apart from the packets that fail.

Protocol 5 needs a port whose largest ARNGLL packet holds 1280 octets,
or 1281 on a multi-protocol network, where the protocol octet travels in
the frame.  For a port of packetd, `max_frame_size` in the port's
`arngll` block sets that, whatever framing the port uses for AX.25.  The
port's paclen does not matter there, because nothing under protocol 5
can cut a packet.  Protocol 6 needs a paclen that has room for a first
fragment with the longest header that compression without contexts
produces, which is fifty octets, or fifty-one on a multi-protocol
network.  On a smaller port the interface has no carrier.  packetd
reports the port's largest ARNGLL packet and its paclen, which may
change.  If an interface has to send under protocol 5 and the port
becomes too small, then for as long as it stays too small the interface
is treated as if the network did not carry its protocol.

A packet for one station is sent through the relay named in its
`neighbor` entry, if there is one, and asks for the MAC acknowledgment.
If a packet is never acknowledged, the neighbor is unreachable.  An ARP
reply or a neighbor advertisement to one station is sent in the same
way, but if it is not acknowledged it is only counted, since no packet
from the device was lost with it.  An IPv4 broadcast is sent to all
stations.  A multicast packet is sent to its group, which is made from
the last three octets of an IPv4 group or the last seven of an IPv6 one,
as ARNCE lays them out.

### AR-6LoWPAN

The ARNGLL specification says that protocol 6 is 6LoWPAN, with HAM-64
addresses in place of EUI-64 and ARNCE's twelve-bit temporary short
addresses in place of sixteen-bit ones.  It leaves the rest to be
written.  For the rest, ipgated follows the RFCs that the specification
cites.

**Compression** uses the IPHC of RFC 6282 and its UDP next-header
compression, with no shared contexts.  An address is elided if it lies
in fe80::/64 and its identifier is the one made from the ARNCE EUI-64
form of the frame's source or destination address, which is the same
identifier that resolution reads.  Otherwise the address is carried in
sixty-four bits, in sixteen, or whole.  If a station's address has no
ARNCE form, its IP addresses are always carried.  A received frame that
elides the address of such a station is refused, as is a frame that
names a context.

**Fragmentation** follows RFC 4944, and is used when a compressed packet
does not fit the port's data frame.  The first fragment carries the
whole compressed header.  Sizes and offsets are counted in the
uncompressed datagram, and every fragment but the last carries a
multiple of eight octets of it.

On arrival, fragments are gathered by link source, link destination,
size and tag, in any order.  A datagram that is not complete sixty
seconds after its first fragment is dropped, as the RFC says.  An exact
repeat of a fragment is ignored, since packetd retransmits a frame that
is not acknowledged.  A fragment that overlaps in any other way starts
its datagram afresh.  At most eight datagrams are gathered at once, with
a new one displacing the oldest, and none may be larger than 1280
octets.  A datagram that is dropped, displaced or started afresh is
counted as lost.  A datagram whose first fragment elides its UDP checksum is
refused, since the checksum cannot be computed until the datagram is
complete.

An uncompressed IPv6 packet under dispatch 0x41 is accepted as it is,
and any other dispatch is refused and counted.  Temporary short
addresses are never sent, since nothing leases them yet.  A frame from
or to one is refused when it arrives, which ARNCE requires of a link
layer that does not have them.  Mesh addressing and broadcast headers
are not sent, and a frame that carries one is dropped, because ARNGLL
does its relaying at its own layer.

### The TAP front end

With `tap #true` the device carries Ethernet frames.  The kernel then
runs ARP and neighbor discovery in Ethernet's form, and its own neighbor
table shows the stations.  ipgated converts between Ethernet's form and
the link's.

Every station therefore needs an Ethernet address.  If the station's
address has an ARNCE EUI-48 form, that form is its Ethernet address.
The form is computed from the address as it is written, so from `W1AW`
for an AX.25 SSID of zero.  It exists for every address of eight
characters or fewer, and for every address of nine that ends in `1` to
`4`.  Any other station is assigned an address by ipgated, which
remembers it for as long as it runs.  This includes every ROSE station,
since an X.121 address has no such form.  Assigned addresses count up
from `06:00:00:00:00:01`.  They are locally administered unicast
addresses in which the low three bits of the first octet are 110.  No
ARNCE form has those bits, so an assigned address is never mistaken for
a station's form.

ipgated sets the device's own hardware address in the same way.  If the
station's address has eight characters or fewer, the link-local address
that the kernel makes from the hardware address is the one a TUN
interface would be given.  If it is longer, the two differ, and peers
have to solicit for it.

When a frame is sent, the Ethernet destination names the station, a
broadcast or multicast destination is mapped as on a TUN device, and the
frame's type determines the PID or protocol.  ARP packets are rewritten
between Ethernet's form and the link's in both directions, and go where
the Ethernet destination says, so when the kernel probes a neighbor that
it already knows, the request goes to that station alone.  The same is
done with the link-layer address options of router solicitations and
advertisements, neighbor solicitations and advertisements, and
redirects, which are six octets for Ethernet and sixteen when they hold
a HAM-64 address.  Every other option, such as the nonce of duplicate
address detection, is kept, and the payload length and checksum are
corrected.  An option with an Ethernet address that belongs to no known
station is dropped.

A related problem arises on a TUN device, which has no link-layer
address.  Linux drops a router advertisement if the length of its option
is not what the device expects.  On a TUN device, the sixteen-octet
options of router solicitations, advertisements and redirects are
therefore removed from packets received from the air before they are
written.

In TAP mode `resolve` keeps no table of its own and `fib` looks up no
next hops.  The configuration's neighbor entries still give a station
its digipeaters, relay and mode.  If an address has an `arp` entry,
ipgated answers the kernel's ARP for it at once with the Ethernet
address of its station, and sends nothing on the air.  ipgated does not
write an ICMP error for an unreachable station in this mode, but it counts
the packets for which it would have written one on a TUN device.  When a
station does not acknowledge or a call fails, the kernel discovers it by its
own neighbor probing and reports the packets that it holds.  The kernel
cannot discover that a packet was too long for a station, so ipgated writes
that error in this mode too, in a frame from the station's address (see
"Failure").

To make the kernel's probing suitable for packet radio, ipgated sets the
TAP device's own neighbor times: five seconds between solicitations,
three of them unicast or multicast, and one packet held while an address
resolves.  It sets them for the one IP version that the interface
carries, before it binds to packetd.  For IPv6 it does so after the MTU
has been set to 1280, since Linux keeps no IPv6 settings for a device
with a smaller MTU.

On Linux all of these times belong to the device.  On the BSDs
and macOS the IPv4 neighbor times belong to the system and are shared by
every interface.  ipgated changes nothing except its own device, so it
leaves them alone.  Of the IPv6 times it sets those that the system
keeps for each device, which is the retransmit time on FreeBSD, NetBSD,
DragonFly BSD and illumos and nothing on OpenBSD or macOS.

On an ARNGLL interface in TAP mode the kernel does its own neighbor
discovery.  Its solicitations and advertisements are sent on the air
with their options rewritten.  Those received from the air are rewritten
and written to the device, instead of going to ipgated's table.  ipgated
still names the all-nodes group and the solicited-node groups of the
device's addresses, which `fib` keeps learning.  It also still gives the
device its ARNCE link-local address, with the kernel's own generation
turned off, so that a TAP interface has the same addresses as a TUN
interface would.  A frame to a group is sent to its ARNGLL group.  One
received for a group is written to the device with the group's Ethernet
address, which the kernel accepts.

On a NET/ROM or ROSE interface nothing is sent on the air to resolve an
address.  ipgated answers the kernel's ARP itself from the `host`
entries, with the Ethernet address of the host's station.  If an address
is in no `host` entry, ipgated drops and counts the request, and the
kernel gives up on it when its own ARP times out.  A TUN interface would have written
host unreachable at once.

### Failure

Nothing is resumed after a failure.  ipgated attaches to packetd as
kissemud does, retrying with a doubling backoff until packetd answers.
If packetd goes away, the device loses its carrier, and every circuit
and held packet is dropped, but the neighbor table is kept.  Each packet
dropped this way is counted.  `urf::packet` then registers again and
binds the endpoints anew, as it does for every client, and the carrier
returns when both are bound.  If the bind of an interface is refused
because another client holds its PIDs, ipgated reports the interface and
retries with a backoff, and the other interfaces are not affected.

A packet that cannot be sent is dropped and counted.  If the next hop is
unreachable, ipgated also writes the ICMP error for that to the device,
and it counts the packet whether or not IP allows an error for it.

A packet can be too long for its next hop.  The device's MTU does not
prevent such packets, because one next hop may carry less than another,
and a port's frames may become smaller while a packet is on its way.

The size comes from whatever refused the packet.  For a circuit it is
the circuit's largest packet.  For a UI frame, a NET/ROM datagram or an
ARNGLL frame it is the size in packetd's refusal, `TOO_LONG`.  For a
datagram and an ARNGLL frame that is what the client may give, so ipgated
takes nothing off it.  For a UI frame it is the port's figure, which counts
no digipeaters, so ipgated takes off it what it takes off the paclen for
the MTU.  Where IPv6 goes in fragments under protocol 6, the size is
1280, whatever a frame carries.  A fragment that packetd refuses there was
cut before the port's frames became smaller, so the packet is not too
long, and is counted as unsent.

An IPv4 packet whose header does not forbid it is then cut into
fragments that fit, as RFC 791 (3.2) describes, and they go the way the
packet would have gone.  This holds for a broadcast or a multicast too.
The packet may itself be a fragment, and its pieces then continue from
its own offset.  The first fragment has all of the packet's options, and
the later ones only those that are marked to be copied.  The station the
packet is addressed to puts the fragments together, and ipgated never
does.  The packet is counted as fragmented, which is not a loss.

If a fragment cannot be sent, the rest are not sent either, since the
receiver could make nothing of them, and the packet is counted once
more, for the reason the fragment failed.  A fragment may be too long in
its turn, if the size became smaller in between.  It is not cut again.
Over ARNGLL, a fragment that is not acknowledged is treated as if the
whole packet had not been.  Either the sender is told that the host is
unreachable, or the station is looked for again and, if it answers, the
whole packet is sent anew.

A packet that may not be fragmented is dropped and counted as too long,
and its sender is told the size that goes, so that it can send shorter
ones.  So is every IPv6 packet, since only the sender may fragment it.
An IPv4 packet that may be fragmented is also counted as too long, with
no answer, if the size has no room for its header and eight octets of
data, or if its header is malformed.

For IPv4 the answer is ICMP destination unreachable with the code
"fragmentation needed", with the size as the next hop's MTU (RFC 1191).
For IPv6 it is ICMPv6 "packet too big" (RFC 4443), unless the size is
below 1280, which RFC 8201 has a sender disregard.  The source of the
error is the next hop, as it is for an unreachable one.

Linux does not take a path MTU below `net.ipv4.route.min_pmtu`, which is
552 by default.  Told of a smaller one, it is expected to go on sending
packets as long as the device's MTU allows, but to let them be
fragmented, so that ipgated cuts them.  This has not been tested against
a kernel.

ipgated writes no ICMP error of either kind about a packet for which RFC
1122 (3.2.2) or RFC 4443 (2.4) forbids one: another ICMP error, a packet
to a broadcast or multicast address, one whose source is not a single
host, or, for IPv4, a fragment other than the first.  RFC 4443 makes an
exception of "packet too big" for a multicast packet.  ipgated does not
make it, and only counts the packet.

An interface carries only one version of IP.  A packet from the device
that is not of that version is dropped before any of the link layers'
modules sees it, and counted as not IPv4, or not IPv6.  A packet from
the air that cannot be parsed as what its PID or protocol says it is, is
dropped and counted, and so is one that the device does not take.
ipgated reports its counts through `urf::telemetry`.

## Examples

**A ping in datagram mode.**  The operator has given `ax0` the address
44.0.0.1/24.  `ping 44.0.0.2` puts an ICMP echo on the device.  `fib`
finds that 44.0.0.2 is on the link.  `resolve` has no entry for it, so
it holds the packet and returns an ARP request, which is sent as a UI
frame from `KZ2X-7` to `QST-0` under PID 0xCD.  W1AW-5 answers to
`KZ2X-7` under 0xCD.  Although stationd also holds `KZ2X-7`, packetd
gives the frame to ipgated's endpoint, because that endpoint lists 0xCD.
`resolve` records 44.0.0.2 as `W1AW-5` and releases the echo, which is
sent as a UI frame to `W1AW-5` under 0xCC.  The reply arrives under 0xCC
and is written to the device.

**The same in virtual circuit mode.**  `W1AW-5` has `mode="vc"`.  The
echo is held while ipgated connects from its endpoint to `W1AW-5` under
PID 0xCC.  At this moment a user at W1AW-5 is connected to the node
here, so there is already a link.  The circuit joins it, and no SABM is
sent.  The echo is sent in an I frame under 0xCC between the user's text
frames.  The reply comes back in the same way to ipgated's circuit,
while the text continues to go to stationd's.

When the user types `BYE`, the node closes its text circuit.  No DISC is
sent, and the link stays up for ipgated's circuit.  Once that circuit
has carried no packet for five minutes, ipgated disconnects, and packetd
sends DISC.  If the user's own station had sent DISC instead, the link
and both circuits would have ended with it.  For the next packet to
44.0.0.2 ipgated would then have connected again, this time with a SABM.

**A link opened from the far end.**  W1AW-5 runs LinBPQ and sends a SABM
to `KZ2X-7` to carry IP.  W1AW-5 is a peer of ipgated's endpoint, so
packetd answers UA and rings nobody, and the node here sends nothing.
The first I frame under 0xCC rings ipgated, which answers, and the
packet is written to the device.

**A host across NET/ROM.**  `nr0` has 44.0.1.1/24 and the entry `host
"44.0.1.9" "K1ABC-4"`.  `fib` finds that 44.0.1.9 is on the link, and
`hosts` finds it among the entries.  A packet for it is sent as a NET/ROM
datagram of family 0x0C, 0x0C from `KZ2X` to `K1ABC-4`, and packetd's
router sends that to whichever neighbor is its best route there.
K1ABC-4 runs LinBPQ.  Its reply comes back in the same way, and is
delivered to ipgated's endpoint because that endpoint lists the family.

**A gateway.**  The operator runs `ip route add 44.56.0.0/16 via
44.0.0.2`.  When a packet for 44.56.1.1 arrives on the device, `fib`
asks the kernel for the next hop and is told 44.0.0.2, and the rest is
as in the first example.  If the operator deletes the route, the kernel
reports the change, `fib` discards what it knew, and it asks again for
the next packet.

## Testing

`resolve`, `sixlowpan`, and the ARP and neighbor discovery codecs are
tested in the same way as the protocol crate.  There are worked examples
with the bytes written out, and properties, run for at least 1024 cases,
that what is written reads back and that no input causes a panic.  The
ARP examples are the bytes that Linux and LinBPQ send, taken from their
sources.  `resolve` takes the time as an argument, so its timeouts are
tested without waiting.

RFC 6282 gives no examples, so the compression examples are worked by
hand from its text.  They are also checked in both directions against
`smoltcp`'s 6LoWPAN, which is a development dependency held at 0.14.0.
This is possible because an ARNCE EUI-64 given to `smoltcp` as an IEEE
802.15.4 extended address yields the same identifier.  That release has
bugs that limit the comparison:

- It writes no traffic class or flow label, so its output is compared
  only for packets without a traffic class.
- It keeps only sixteen bits of a flow label that it reads, so its
  reading is compared only for packets with neither field or with a
  class alone.
- Its four-bit UDP port form is wrong in both directions, and in the
  form that carries eight bits of the destination port it reads that
  port from the wrong octet.  Its reading is therefore never compared
  for either form, and the four-bit form is tested by the worked
  examples alone.

`interface` is tested against an in-memory device and a packetd from
testkit.  A packet written to the device has to come out on the
simulated channel as the frame given in the examples, and a frame put on
the channel has to come out of the device.

The behavior of names with PIDs is covered by packetd's own tests.
Those cover two clients on one address, a UI frame delivered to each by
PID, a circuit under a listed PID that shares a link with a text
circuit, a text call that joins a link made for a PID, and a peer's SABM
that rings nobody.  They also cover connect text that is offered to no
one on a link placed for a PID, a slow reader that loses frames without
the link saying RNR, a NET/ROM datagram delivered by family and one
routed on, and a ROSE call rung by its call user data.

The live tests, under `tools/interop.sh`, run ipgated on a real device
in a user and network namespace.  They ping two other implementations,
over AX.25 in datagram and in virtual circuit mode and over NET/ROM:

* JNOS2, which has its own IP stack and answers there.  These tests run
  only if `JNOS2_BIN` is set, as packetd's JNOS2 tests do;
* LinBPQ's IP gateway, at the address given in its configuration.  These
  tests run only if LinBPQ's binary is available, as packetd's LinBPQ
  tests do.  Over NET/ROM its host is an ARP entry on port 0, and the
  pings are of 236 octets or fewer, since LinBPQ sends a longer packet
  in a form that no receiver can read (`Send_AX_Connected` to
  `SendNetFrame`).

Linux is not tested live for now, but the worked examples contain what
it sends and accepts.  No other program carries IP over ROSE or over
ARNGLL, so those tests run two ipgated instances on two packetds across
a simulated channel, each in its own namespace, and ping from one to the
other.  They do this over ROSE, and over ARNGLL in IPv4, IPv6 and
AR-6LoWPAN.

`device` and `fib` have tests of their own for each system, which run
when the tools are run there.  A device is made, a route is added, and
the next hop has to be the one named in the route.

## Where the specifications are silent

On these points no specification says what to do, so the choices are
this design's own.

* **IPv6 interface identifiers.**  The ARNGLL specification does not say
  how a HAM-64 address becomes an identifier.  This design uses ARNCE's
  EUI-64 form, made into an identifier in the way that RFC 4291 makes
  one from any EUI-64.  An address of twelve characters that does not
  end in `1` to `4` has no such form, and ipgated refuses an IPv6
  interface at such an address.  Any other identifier might be shared by
  two stations, and nothing would notice, since duplicate address
  detection does not run on a TUN device.
* **Neighbor discovery.**  For protocol 6 the specification cites RFC
  6775, whose registration needs border routers that ARNGLL does not yet
  define.  This design uses RFC 4861 for both protocol 5 and protocol 6,
  and reads link-local addresses from their identifiers as RFC 6775
  does.
* **The link-layer address option.**  This is sixteen octets, as RFC
  4944 has it for an EUI-64, and holds the HAM-64 address.
* **AR-6LoWPAN beyond its addresses**, as described in the section
  above.  The specification's "HAM-64 addresses in place of EUI-64" is
  taken to mean the ARNCE EUI-64 form of the HAM-64 address, so that
  compression and neighbor discovery derive the same identifier.  The
  beacon's IPv6-MTU parameter is not read.  ipgated sends at 1280, which
  that parameter may not go below, and refuses a datagram larger than
  1280, as Linux does.
* **IP over ROSE.**  All of this is this design's choice, since RFC 1356
  was written for X.25 and nothing applies it to ROSE.  The MTU of 1500
  and the one octet of call user data come from that RFC.  The callsign
  `IP` was chosen by analogy with FPAC's `WP` and `FPACRT`.  A datagram
  is a packet sequence because packetd divides a write at its paclen and
  sets the M bit.  A Linux station would not join the pieces, but no
  Linux station is at the far end of these calls.
* **ARP beside IPv4 under protocol 4.**  The ARNGLL specification
  distinguishes them by the first nibble, 0x4 for IPv4 and 0x0 for ARP.
  However, the ARP packet that it lays out begins with the hardware type
  0x2201, whose first nibble is 0x2.  ipgated takes 0x4 to mean IPv4,
  and parses anything else as ARP, which refuses it if it is not ARP
  over ARNGLL.
* **The times.**  These are three ARP or neighbor requests five seconds
  apart, a minute for which an address is unreachable, twenty minutes
  before an entry is asked for again, and five minutes before an idle
  circuit is disconnected.  The kernel's own times were tuned for
  Ethernet.

## What is settled and what is still to be confirmed

The notes here on the crates, the live rigs and LinBPQ record what the
work on Linux settled, and those on the other systems what running ipgated on
FreeBSD 15.2, OpenBSD 8.0, NetBSD 11.1, DragonFly BSD 6.4 and illumos (OmniOS
r151060) settled.  On each, as on Linux, two ipgated on one ARNGLL channel ping
each other in IPv4 and IPv6, with a TUN device and with a TAP device.  What
remains to be confirmed is how the device and the routing socket behave on
macOS, where ipgated has not yet run, and whether a RATS switch passes call user
data on.

* **The crates.**  `device` opens the device through `tun-rs` on Linux,
  OpenBSD, macOS and illumos.  On FreeBSD it opens `/dev/tun` or
  `/dev/tap` itself, because `tun-rs` takes only the names `tunN` and `tapN`
  and has no way to set the interface's mode, and then gives `tun-rs` the
  device.  `tun-rs` does not build for DragonFly BSD.  `device` makes the
  interface there with `SIOCIFCREATE`, opens its node, and reads and writes
  it through tokio.  On illumos `tun-rs` supports
  only TUN, so for TAP `device` opens the `tap` driver itself.  It takes
  the unit that the name asks for, joins an IP and an ARP stream for it
  beneath `/dev/udp`, and gives `tun-rs` only the stream that carries
  the frames to read and write.  The hardware address is set with
  `ifconfig` before the streams are joined, because ARP goes on using the
  address that the device had when its stream was joined.  The MTU is set
  with `ifconfig` too, and the streams are unlinked when ipgated ends.
  The interfaces there are named `tunN` and `tapN`.  `tun-rs` does not
  build for FreeBSD on 32-bit systems, so ipgated does not either.

  No crate looks up the next hop for a destination on every system.
  `fib` therefore uses `rtnetlink` on Linux, and on the others
  speaks to the routing socket itself, through `libc`.  It writes and
  reads the routing messages as octets, laid out as in each system's
  headers.  The size of the header, the offsets of its fields or its version
  differ on each.  The addresses after the header are padded to eight octets
  on the 64-bit BSDs and to four on macOS.  On illumos they are
  not padded, and carry no length, so their size is known from their
  family.  The device's link-local address and neighbor times are set
  with the systems' own ioctls, whose numbers are computed from the
  sizes of the structures they carry.

  On the BSDs and illumos the layouts and the ioctl numbers agree with each
  system's own headers, and the tests of `fib` pass.  For macOS the code has
  been checked to compile against the system's `libc`, but has not run.  Its
  layouts and numbers were written from what is known of the system's headers,
  without reading the headers themselves, so the first run has to confirm them.

  OpenBSD has many routing tables, and the request names one.  `fib` names
  the table that ipgated itself runs in.  The kernel puts a device that
  ipgated opens in that table's routing domain.

  IPv6, ICMPv6 and neighbor discovery are ipgated's own codecs, in its
  `ip` module beside `igmp`.  The reason is that `smoltcp`'s `wire`
  module writes the link-layer address option only in the forms for
  Ethernet and IEEE 802.15.4, and not as the sixteen octets that hold a
  HAM-64 address.
  Its 6LoWPAN is written for IEEE 802.15.4's addresses too.  An extended
  address can stand for a HAM-64 one through the ARNCE EUI-64 form, but
  ipgated compresses with its own code, next to resolution's addresses,
  and uses `smoltcp` only to check it.
* **Carrier.**  The BSDs and illumos have nothing in place of
  `TUNSETCARRIER`: the device has a carrier while a program has it open.  It
  is not known what macOS offers.  On all of them ipgated leaves the carrier alone,
  and drops and counts what it reads from the device while its endpoints are
  not held.
* **The next hop on a TUN device.**  `fib` relies on a lookup returning
  the gateway when a route goes through one on a point-to-point device.
  This has to be true on every system.  The tests of `fib`
  confirm it for Linux, the BSDs and illumos.

  Elsewhere `fib` writes an `RTM_GET` for the destination alone, and
  reads replies until it finds the one with its own process and sequence
  number.  If that reply reports an error, the lookup fails with that
  error.  The request has the `RTF_UP` flag, because without it NetBSD
  answers with a link-layer address in place of the gateway.  The gateway in
  the reply is the next hop only if the route's
  `RTF_GATEWAY` flag is set.  The flag matters because a route to the
  far end of a point-to-point device gives the device's own address as
  its gateway without that flag, and illumos gives the interface's
  address for every route on the link.  Without the flag, or if the
  gateway is a link-layer address, the destination is its own next hop.
  The BSDs and macOS embed the interface index in the second and third
  octets of a link-local address.  `fib` clears it in what it reads, and
  sets it in a link-local destination that it asks about.  illumos
  instead takes the index as the address's scope.

  Unlike the lookup on Linux, the request names no interface.  If the
  kernel routes a destination out of another interface, the answer is
  therefore that interface's gateway.  If there is no route to the
  destination, the lookup fails, and ipgated drops the packet and logs it,
  where Linux, which is told the interface, answers that the destination is
  on the link.  The first run on macOS has to confirm that the
  lookup answers as it does on the BSDs.

  The routing socket's change notices take the place of rtnetlink's
  groups.  When an address is added or deleted, `fib` discards the
  addresses it holds, and when a route is added, deleted or changed it
  discards both the routes and the addresses.  The addresses go too because
  NetBSD sends no notice when a TUN device is given an IPv4 address without a
  far end, and the operator's route to the subnet is then the first that
  `fib` hears of it.  If the socket overflowed and lost notices, `fib`
  discards everything.
* **The link-local address and neighbor times elsewhere.**  FreeBSD and
  NetBSD have a switch on each interface, `ND6_IFF_AUTO_LINKLOCAL`, for the kernel's
  own link-local address.  ipgated clears it, adds its address with a
  prefix of 64 and lifetimes that never end, and removes any other
  link-local address.  It sets the device's IPv6 retransmit time to five
  seconds through the same neighbor discovery request.

  DragonFly BSD has only a switch for the whole system, which ipgated leaves
  alone.  The kernel gives a TUN device a link-local address when it comes up,
  and ipgated replaces it.  The route to the other link-local addresses on the
  device belongs to the address it was made for, and DragonFly deletes it up to
  a second after that address is removed.  ipgated therefore removes the
  kernel's address first and adds its own once the route is gone, so that the
  kernel makes the route again for the address that stays.  The retransmit
  time is set as on FreeBSD.

  The first IPv6 packet to each new neighbor on a TAP device is lost there.
  The kernel holds it while it looks for the neighbor, and then sends it with
  14 octets ahead of its IPv6 header.  It does so on every Ethernet interface.
  ipgated drops the packet and counts it as unreadable.

  OpenBSD has no such switch, and macOS's public headers show none.
  OpenBSD makes its own link-local address when the first IPv6 address
  is added to an interface that has none.  On a TAP device that is the same
  address as ipgated's, because both are made from the hardware address, and
  the kernel then refuses to add it a second time and leaves the interface
  without a route for link-local addresses.  ipgated therefore attaches IPv6
  to the interface first, with `SIOCIFAFATTACH`, which makes the kernel's own
  address.  It then adds its own if the interface does not hold it, and
  removes any other, and does so again whenever the addresses change.  On
  macOS it does the same without the first step.  Neither system keeps an IPv6 retransmit time for
  each interface that a program may set, so a TAP interface there uses
  the system's.

  illumos has an interface of its own for IPv6 on each device, and keeps its
  link-local address on the zeroth logical interface.  ipgated plumbs IPv6 on
  the device if nothing has, with the MTU of the IPv4 interface, since it
  would otherwise have the driver's 1500.  It sets the interface's
  `IFF_NOLINKLOCAL` flag, gives the zeroth logical interface its own address
  with a prefix of 64, and removes any other link-local logical interface.  It
  unplumbs the IPv6 interface when it ends.  On a TAP device it sets the
  retransmit time to five seconds through `SIOCSLIFLNKINFO`.

  A point-to-point interface there comes up only when its address has a far
  end, and the kernel makes a route to that far end alone.  On a TUN device
  ipgated therefore gives its own address as the far end too, and adds the
  route to `fe80::/64` itself.  An operator who gives the device an address
  has to do the same: `ifconfig tun0 inet 44.0.0.1/24 44.0.0.1 up`, and then
  `route add -net 44.0.0.0/24 44.0.0.1 -interface`.  A route through a gateway
  stays in the table after the device is gone.

  On the BSDs and illumos these requests do what is said here, and the kernel
  makes no address of its own while ipgated's is held.  The first run on macOS
  has to confirm the same.
* **Call user data in transit.**  A CALL REQUEST with user data has to
  cross the switches between two stations.  packetd and the kernel
  forward it, but a RATS switch has not been tried.
* **The live rigs.**  The first runs settled these points.  LinBPQ's IP
  gateway does not run without an `ADAPTER`, an Ethernet interface that
  it opens through `pcap`.  It does not answer a ping itself.  It
  rewrites a packet for its own address to the adapter's, and passes it
  to the host through a TAP device.  Its rig therefore runs in a
  namespace of its own, with a TAP device as the adapter.  If LinBPQ has
  no route to an address, it learns that address's station from a frame
  that brings a packet from it.  JNOS2 answers only for an address that
  one of its interfaces holds.  To reach a host over NET/ROM it needs a
  host route on its `netrom` interface and an entry `arp add <address>
  netrom <node>`.
* **LinBPQ on 64-bit systems.**  When LinBPQ is built for a 64-bit
  system, every IP packet that it sends on a virtual circuit or over
  NET/ROM has four stray octets in front and lacks its last four.  The
  cause is that `SendNetFrame` (`IPCode.c`) counts its offsets from a
  four-octet pointer.  On a link, the first stray octet is where the PID
  should be.  No receiver can read these packets, and ipgated drops
  them.  LinBPQ's UI frames are correct, and it reads what ipgated sends
  in every mode.  So that the live tests prove both directions,
  `tools/interop.sh` corrects those offsets in the copy of LinBPQ that
  it builds.  An uncorrected LinBPQ on a 64-bit system can exchange IP
  with ipgated only in UI frames.
