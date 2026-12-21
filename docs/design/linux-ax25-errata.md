# Errata in Linux's AX.25 and ROSE

Linux's kernel implementation of AX.25, NET/ROM and ROSE is the one
most stations ran for thirty years, and for ROSE it is the reference in
practice: most ROSE nodes on the air run it, usually under FPAC.  urf
has to interoperate with it, and lsockemud has to behave as it did for
the programs written against its sockets.

This document collects, in one place, the points where that
implementation appears to be wrong: where it departs from the standard
it implements, or where its code cannot do what it was written to do.
Each entry says where the code is, what the standard says if one
applies, what the kernel does, what follows from it, how to see it,
and what urf does about it.

A descriptive specification of ROSE, written from the implementations
and from captures, records what the kernel does.  It cannot say which
of those behaviors are defects unless someone marks them.  That is the
second purpose of this list.

The word "appears" is deliberate.  Every entry comes from reading the
kernel source beside the standard.  None has been confirmed against a
running kernel, and the steps under "To reproduce" are written from
the source and have not been run (urf-ln5.19.13 is the task to run
them).

## Sources

- **Linux**: the out-of-tree modules in `linux-netdev/mod-orphan` at
  commit `c9a9f48` (5 December 2026).  File names and line numbers are
  from that commit unless an entry says "mainline", which means the
  kernel tree at `dd8d4bc28ad7^`, the last commit before "net: remove
  ax25 and amateur radio (hamradio) subsystem".
- **X.25**: ITU-T Recommendation X.25 (10/96).  Clause numbers are from
  that edition.  ROSE was designed against the 1984 edition, which this
  document was not checked against.
- **AX.25**: version 2.2, September 2017 revision
  (`docs/packetd/AX.25.2.2-Sep_2017-1-10Sep2017.pdf`).
- **ROSE**: there is no ROSE standard.  Its author described it in 1989
  as "based on the CCITT X.25 Network Layer, and the ARRL AX.25 Link
  Layer" (W2VY, "The ROSE X.25 Packet Switch", 8th ARRL Computer
  Networking Conference), so ROSE entries are measured against X.25 for
  the packet layer and AX.25 for the link.  Behavior of the RATS switch
  is taken from Bernard Pidoux's descriptive specification
  (`/home/cross/reference/rose-spec/rose-spec.md`), which also reports
  a 24-hour capture from a Linux FPAC node.

The kernel was read for facts.  It is licensed under the GPL, and none
of its code is reproduced here.

## Summary

| # | What the kernel does | Measured against | What urf does |
|---|---|---|---|
| R1 | ROSE sends AX.25 information fields of up to 260 octets when N1 is 256 | AX.25 6.7.2.1, 4.3.3.7 | packetd accepts 260 from a neighbor declared to be a Linux ROSE node (urf-ln5.19.1) |
| R2 | AX.25 segments without negotiating, and for ROSE into pieces longer than N1 | AX.25 6.6, C6 | packetd reassembles segments on any link |
| R3 | ROSE sends each write as one DATA packet of any length and never sets the M bit | X.25 4.3.2, 4.3.4 | packetd accepts a DATA packet of any length and can send one packet per message (urf-ln5.19.3) |
| R4 | ROSE ignores the M bit on packets it receives | X.25 4.3.4, 4.3.5 | As R3 |
| R5 | Mainline only: ROSE drops an out-of-sequence DATA packet without resetting | X.25 4.4.1.3 | Nothing needed |
| R6 | ROSE neither confirms nor sends INTERRUPT packets | X.25 4.3.7 | packetd sends none |
| R7 | IP over the `rose0` device cannot work | its own purpose | ipgated carries IP over ROSE by RFC 1356 |
| R8 | `SIOCRSGFACILITIES` is defined and not implemented | its own header | lsockemud does not answer it either |
| A1 | An AX.25 datagram socket loses the first octet of each frame's information | its own interface | lsockemud does the same, pending the owner's decision |

Three more behaviors are listed after the entries.  They are not
defects, but urf has to know about them.

## R1. Information fields longer than N1

**Where.**  `net/rose/rose_link.c:142`, in `rose_send_frame`.

**The standard.**  AX.25 limits the information field of an I frame to
N1 octets.  "The default maximum number of octets allowed in the I
field is 256.  This variable is negotiable between end stations"
(6.7.2.1).  A station announces what it will accept in the XID
parameter "I Field Length Receive", and "a transmitting TNC may not
exceed this size" (4.3.3.7).  A station that receives a longer field
has data-link error O, "I frame exceeded maximum allowed length"
(appendix C4).

**Linux.**  ROSE hands each packet to AX.25 through `rose_send_frame`
(`net/rose/rose_link.c`), which calls `ax25_send_frame` with a packet
length of 260.  The number is a constant.  It does not come from the
device's configured packet length, which is 256 by default
(`AX25_DEF_PACLEN`).  `ax25_output` then sends a ROSE packet of up to
260 octets in a single I frame.  Linux's AX.25 does not negotiate with
XID, so the far end has never been told to expect more than 256.

A ROSE DATA packet is three octets of header and then the user's data.
So a Linux program that writes between 254 and 257 octets in one call
produces an I frame whose information field is 257 to 260 octets.

**On the air.**  A receiver that enforces N1 rejects the frame and does
not acknowledge it.  Linux sends it again until it has tried N2 times
(10 by default), then gives up on the link.  `rose_link_failed` then
clears every call routed through that neighbor.  One long write by one
program takes down every call on the link.

**packetd.**  packetd enforces N1 on reception.  On most links it
accepts the larger of 256 and the link's negotiated N1, and answers
anything longer with error O.  Against a Linux neighbor this produces
exactly the failure above.

On a link to a neighbor that the operator has declared to be a Linux
ROSE node, packetd accepts information fields of up to 260 octets
(urf-ln5.19.1).  Every other link keeps the standard limit, so the
departure from AX.25 is confined to the neighbors that require it.
What packetd sends is unchanged: its I fields are no longer than N1,
and its XID still names N1 as the length it receives.  The operator
declares the neighbor with `packetctl neighbor add NEIGHBOR PORT
--linux-rose`, or with `linux-rose=#true` on the neighbor's line in
the port's block of the identity file that packetctl and stationd
read.  A neighbor declared while its link is up has the larger limit
from its next link.  When packetd refuses a field for its length, it
logs a warning with the field's length, the limit, the neighbor and the
port, which shows an operator who has not declared a Linux neighbor why
its link fails.

**To reproduce.**  On a Linux node with a ROSE neighbor reached through
a port whose packet length is 256, open a ROSE socket, connect it to a
station behind that neighbor, and `write` 257 octets in one call.  A
monitor on the channel (`listen -a`) shows one I frame with PID 0x01 and
an information field of 260 octets.

## R2. Segmentation without negotiation, in pieces longer than N1

**Where.**  `net/ax25/ax25_out.c:138`, `ax25_output`; the segment length
is set at line 157.

**The standard.**  AX.25 version 2.2 defines a segmenter for data units
longer than N1.  "The segmenter/reassembler procedure is only enabled
if both stations on the link are using AX.25 version 2.2 or higher"
(6.6), and stations agree to it with XID.  The segmenter "chops up the
data into segments of length N1-2 octets.  Each segment is prepended
with a two octet header" (appendix C6), so no segment's I frame exceeds
N1.

**Linux.**  `ax25_output` (`net/ax25/ax25_out.c`) cuts up anything
longer than the packet length it is given.  Data whose PID is plain
text (0xF0) is cut into ordinary I frames.  Data with any other PID is
sent as segments under PID 0x08.  Linux does this on every link.  It
implements AX.25 version 2.0 and does not use XID, so nothing has been
negotiated.

The segment size is taken from the packet length, and ROSE passes 260
(R1).  A ROSE packet longer than 260 octets is therefore sent as
segments that each carry 258 octets of the packet after the one-octet
segment header.  Each information field is 259 octets, three more than
the default N1.

The scheme itself is older than AX.25 version 2.2 and comes from KA9Q
NOS, so on the first point Linux departs from the letter of a standard
that was written after the practice.  The segment length is a real
departure whichever version is taken as the reference.

**On the air.**  A version 2.0 station with no reassembler would
deliver each segment to its layer 3 as a separate, garbled packet.  A
station with a reassembler that enforces N1 rejects the segments, with
the result described in R1.

**packetd.**  packetd reassembles PID 0x08 segments on links of either
version.  It also segments its own layer 3 traffic on version 2.0
links, as Linux does, because the alternative is to cut one ROSE or
NET/ROM packet into several I frames that the far end reads as several
packets.  The segment length on reception falls under the limit in
R1.

**To reproduce.**  As for R1, but `write` 700 octets.  The monitor shows
three I frames with PID 0x08, the first two with information fields of
259 octets.

## R3. One DATA packet per write, of any length, with no M bit

**Where.**  `net/rose/af_rose.c:1328`, `rose_sendmsg`: the length check
is at line 1385 and the uncompiled split at line 1439.
`include/net/rose.h:73` defines `ROSE_MAX_PACKET_SIZE`.

**The standard.**  X.25 bounds the user data in a DATA packet.  "The
standard maximum user data field length is 128 octets" (4.3.2).  Other
maxima of 16 to 4096 octets may be agreed for an interface for a period
of time or negotiated for each call (6.9, 6.12).  "If the user data
field in a data packet exceeds the locally permitted maximum user data
field length, then the DCE will reset the virtual call or permanent
virtual circuit with the resetting cause 'Local procedure error'"
(4.3.2).  The diagnostic for that reset is 39, "Packet too long"
(annex E).

A message longer than one packet is sent as a sequence of full packets
with the M bit set, ended by a packet with the M bit clear (4.3.4,
4.3.5).

ROSE has no facility in which two nodes negotiate a packet length, so
the limit is whatever fits the link.  With N1 at 256 and a three-octet
header, that is 253 octets of user data.

**Linux.**  `rose_sendmsg` (`net/rose/af_rose.c`) accepts a write of up
to 65,535 octets and sends it as a single DATA packet with the M bit
clear.  That is sixteen times the largest packet X.25 allows.

The kernel does contain code that splits a write into packets of 253
octets (256 less the header) and sets the M bit on all but the last.
It sits under `#ifdef M_BIT`.  Nothing defines `M_BIT`; the header
defines the bit as `ROSE_M_BIT`.  That code has never been compiled.
The kernel also defines a "maximum packet size" of 251
(`ROSE_MAX_PACKET_SIZE`), but uses it only to set the MTU of the
`rose0` device.

**On the air.**  A 700-octet write becomes one 703-octet ROSE packet.
AX.25 carries it as three segments (R2).  A receiver that holds to
any agreed packet length must reset the call.  Bernard Pidoux's capture
shows why this is rarely seen: FPAC and the common applications write
at most 250 octets at a time.

**packetd.**  On reception packetd accepts a DATA packet of any length
and delivers it whole.  It does not reset the call.

On sending, packetd follows X.25 by default: it splits a message into
packets of 253 octets with the M bit set on all but the last.  A Linux
program would read those as separate messages (R4).  A client of
packetd can therefore raise the call's `paclen` option so that each
message goes out as one packet, and the `rose` configuration block can
set a default for the node (urf-ln5.19.3).  lsockemud will set it on
every ROSE socket, since the programs it serves expect Linux's behavior
(urf-ln5.7.6).

**To reproduce.**  As for R2.  Reassemble the three segments: they hold
one ROSE DATA packet of 703 octets whose M bit is clear.

## R4. The M bit is ignored on reception

**Where.**  `net/rose/rose_subr.c:201`, `rose_decode`, and
`net/rose/rose_in.c:112`, `rose_state3_machine`.

**The standard.**  "When transmitted by a source DTE, a complete packet
sequence is always delivered to the destination DTE as a single
complete packet sequence" (4.3.5).  The receiver uses the M bit to find
where a message ends.

**Linux.**  `rose_decode` (`net/rose/rose_subr.c`) reads the M bit from
each DATA packet and passes it to the state machine.
`rose_state3_machine` (`net/rose/rose_in.c`) takes it as a parameter
and never uses it.  Each DATA packet is queued on the socket as one
record.  A ROSE socket is `SOCK_SEQPACKET`, so each `read` returns one
packet.

Calls that Linux switches between two neighbors are not affected.  The
kernel forwards those packets unchanged, M bit included.

**On the air.**  A message that a conforming sender split into three
packets arrives at a Linux program as three messages.  A program that
treats the socket as a stream of bytes does not notice.  A program that
depends on record boundaries does.

**packetd.**  The accommodation is the one in R3: send each
message as one packet when the far end is a Linux program.  packetd
itself honors the M bit on reception and delivers a complete packet
sequence as one message.

**To reproduce.**  From a station that follows X.25, send a Linux
program two DATA packets on one call: 253 octets with the M bit set,
then 10 octets with it clear.  The program's first `read` returns 253
octets and its second returns 10, where one message of 263 was sent.

## R5. An out-of-sequence DATA packet is dropped without a reset (mainline)

**Where.**  Mainline `net/rose/rose_in.c:163`, the test of P(S) against
the expected value in `rose_state3_machine`.  In the maintained tree
the same test is at line 178, and the branch that follows it holds the
correction.

**The standard.**  "A received data packet containing a P(S) that is
out of sequence [i.e. there is a duplicate or a gap in the P(S)
numbering], outside the window, or not equal to 0 for the first data
packet after entering the flow control ready state (d1) is considered
by the DCE as a local procedure error.  The DCE will reset the virtual
call or permanent virtual circuit" (4.4.1.3).

**Linux.**  In the mainline tree, `rose_state3_machine` accepts a DATA
packet only when its P(S) is the one expected.  Any other packet is
discarded, and the function goes on to acknowledge with its unchanged
P(R).  It does not reset the call.  The sender's window stays full,
because ROSE never retransmits a DATA packet on its own, and the call
hangs.

The maintained tree fixes this.  It acknowledges what arrived in
sequence and then sends a RESET REQUEST.

**On the air.**  AX.25 delivers in order and without loss, so a gap can
only come from a switch that dropped a packet or a link that was reset
underneath the call.  When it does happen, a mainline node leaves the
call stuck until an idle timeout or a person ends it.

**packetd.**  Nothing is needed.  packetd resets on an invalid P(S) and
answers a reset from the far end.

**To reproduce.**  Against a mainline node, send DATA packets with P(S)
0 and then 2 on an established call.  The node answers RR with P(R) 1
and sends no RESET REQUEST.

## R6. INTERRUPT packets are neither confirmed nor sent

**Where.**  `net/rose/rose_in.c`, the default case of
`rose_state3_machine`.

**The standard.**  "The DTE will confirm the receipt of the DCE
interrupt packet by transferring a DTE interrupt confirmation packet",
and a sender "should not transmit a second DTE interrupt packet until
the first one is confirmed" (4.3.7).

**Linux.**  The header defines the INTERRUPT and INTERRUPT CONFIRMATION
packet types, but nothing handles them.  `rose_decode` does not
recognize either and returns its "illegal" type, 0xFD.  In the data
transfer state that falls to the default case, which logs a warning
and does nothing else.  Linux never sends an INTERRUPT.  The RATS
switch handles both.

**On the air.**  A station that sends an INTERRUPT to a Linux program
never gets its confirmation, and so may never send another.

**packetd.**  packetd sends no INTERRUPT packets.

**To reproduce.**  Send an INTERRUPT packet (type 0x23) on an
established call to a Linux program.  No INTERRUPT CONFIRMATION comes
back, and the kernel log gains a line reading "ROSE: unknown FD in state
3".

## R7. IP over the `rose0` device cannot work

**Where.**  `net/rose/rose_dev.c:35`, `rose_header`, and
`net/rose/rose_dev.c:97`, `rose_xmit`.

**What it was meant to do.**  `rose0` is a network device, and the
kernel gives it an IP header routine, so that IP datagrams routed to
it would travel over ROSE.

**Linux.**  `rose_header` puts five octets in front of the datagram: a
DATA packet header on logical channel 0 with the Q bit set, then 0x7F
and the IP PID 0xCC.  No call has been set up, and X.25 reserves
channel 0 for restart and diagnostic packets.  The routine also copies
the five-octet destination address to a position seven octets from the
start of that header, which is two octets inside the IP header that
follows it.

`rose_xmit` then gives the frame to `rose_route_frame` with no
neighbor, which puts it on the loopback queue and reports success, so
the device counts the datagram as transmitted.  The loopback timer
(`net/rose/rose_loopback.c`) finds no socket for the frame's channel,
sees that it is not a CALL REQUEST, and frees it.  Nothing in the
receive path hands a ROSE DATA packet to IP in any case.

**Effect.**  An IP datagram routed to `rose0` is damaged and then
silently discarded.  Two Linux nodes have never exchanged IP this way.

**To reproduce.**  Give `rose0` an IP address, add a route through it
and `ping` the far address.  The transmit packet count of `rose0` rises
by one for each datagram, and nothing appears on the channel.

**urf.**  ipgated carries IP over ROSE as RFC 1356 describes: a call
whose user data begins with 0xCC, and each datagram as a complete
packet sequence on that call.  It does not try to match the kernel,
since there is nothing working to match.

## R8. `SIOCRSGFACILITIES` is defined and not implemented

**Where.**  `include/uapi/linux/rose.h:33` defines the request.
`rose_ioctl` (`net/rose/af_rose.c:1578`) has no case for it.

**Linux.**  A program that issues the request gets the error the
kernel returns for any request it does not know.  A reviewer of FPAC's
source reports that FPAC issues it.

**To reproduce.**  Call `ioctl(s, SIOCRSGFACILITIES, &facilities)` on
any ROSE socket.  It fails.

**urf.**  lsockemud refuses it as well.  A program reads a call's
addresses and digipeaters with `getpeername`.

## A1. An AX.25 datagram socket loses the first octet of each frame

**Where.**  `net/ax25/ax25_in.c:312`, where a UI frame is queued for a
datagram socket, and `net/ax25/af_ax25.c:1893`, in `ax25_recvmsg`.

**Linux.**  When a UI frame arrives for a `SOCK_DGRAM` socket, the
receive path removes the control and PID octets before queueing it.
`ax25_recvmsg` then removes one more octet, as "the PID", unless the
socket has `AX25_PIDINCL` set.  For a datagram socket the PID is
already gone, so the octet removed is the first octet of the
information.

**Effect.**  A program that reads UI frames from a datagram socket
without `AX25_PIDINCL` never sees the first octet of any frame.  With
`AX25_PIDINCL` it sees the whole information field and no PID.

**To reproduce.**  Bind a `SOCK_DGRAM` AX.25 socket to a callsign, send
that callsign a UI frame containing "HELLO" from another station, and
`recvfrom` it.  The program reads "ELLO".

**urf.**  lsockemud reproduces this today, because a program written
around the defect may depend on it.  Whether to keep it or deliver the
whole information field is the owner's decision and is still open.

## Behaviors that are not defects

**Linux treats a disconnected link as a failed one.**  By default
packetd disconnects the AX.25 link to a ROSE neighbor when no call has
used it for five minutes.  A Linux node responds by marking the
neighbor as not restarted, starting a 120-second failure timer, and
refusing to switch calls toward that neighbor until the link is up and
restarted again.  It does not bring the link up itself for a call it is
switching.

Here Linux follows X.25 and packetd does not.  X.25 says there is an
out of order condition when "the DCE has received or transmitted a
DISC command" (4.6.2), and that every call is then cleared with the
cause "Out of order" (4.6.3).  X.25 expects the link under the packet
layer to stay up.  packetd lets a quiet link go because it shares a
radio channel with other traffic.

packetd keeps that as the default, and keeps the link up for a neighbor
the operator has declared to be a Linux ROSE node (urf-ln5.19.2).
packetd places and restarts the link to such a neighbor without waiting
for a call, as soon as ROSE starts or the neighbor is declared.  It
never disconnects that link for being quiet, and when the link is lost
it places it again once the neighbor's out-of-order period has passed
(120 seconds unless the `rose` block's `out-of-order` says otherwise),
so a neighbor that cannot be reached is not called continuously.  The
operator declares the neighbor with `packetctl neighbor add NEIGHBOR
PORT --linux-rose`, or with `linux-rose=#true` on the neighbor's line
in the port's block of the identity file that packetctl and stationd
read.  This is the same declaration as in R1.

**Linux's window is 7 and is not negotiated.**  X.25's default window
is 2, and other values must be agreed for the interface or negotiated
for each call (4.4.1.2, 6.10, 6.12).  ROSE negotiates nothing, so the
window is a matter of each node's configuration.  The RATS switch
takes a value from 1 to 7 and the 1989 paper's example uses 4.  Linux
uses 7 (`sysctl_rose_window_size`).  A node whose window is smaller
than its Linux neighbor's will see P(S) values outside its window and
reset the call.  packetd's `rose` block has a `window` setting for this
reason.

**Both implementations send unacknowledged data again after a reset.**
X.25 says that data sent before a reset "will either be delivered to
the remote DTE ... or be discarded by the network" (4.5), and leaves
recovery to the layers above.  Linux and the RATS switch both resend
whatever was unacknowledged when the reset happened, which can deliver
a packet twice.  This is the practice of ROSE as a whole, not of Linux
alone, and it is recorded in section 7.7 of the descriptive
specification.

## What was not checked

This is not a full conformance review.  The ROSE entries cover data
transfer and the link below it, because those are where packetd met
trouble.  Call setup facilities, the clearing and restart
procedures, the handling of the general format identifier and of
packets too short for their type were not compared with the standard
clause by clause.  NET/ROM was not reviewed
at all.  The list will grow as lsockemud's live tests and FPAC find
more.
