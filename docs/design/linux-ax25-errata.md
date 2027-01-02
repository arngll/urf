# Errata in Linux's AX.25, NET/ROM and ROSE, and in the programs written for them

Linux's kernel implementation of AX.25, NET/ROM and ROSE is the one that
most stations ran for thirty years.  For ROSE it is the de facto
reference: most ROSE nodes on the air run it, usually under FPAC.  Most
of the programs written for it come from ax25-tools and ax25-apps, and
they reach the kernel through libax25.

urf is a separate implementation of these protocols that runs outside
the kernel.  Its daemon packetd speaks AX.25, NET/ROM and ROSE on the
air on behalf of client programs, and has to interoperate with the
kernel's implementation there.  A second daemon, lsockemud, provides
Linux's AX.25, NET/ROM and ROSE sockets on top of packetd, and the
library librax25 connects unmodified programs to it.  lsockemud
therefore has to behave as the kernel did toward the programs written
for those sockets.

This document collects, in one place, the points where the Linux
software appears to be wrong: where the kernel departs from the standard
it implements, where libax25 misreads what the kernel writes, where a
program no longer does what its manual says, or where code cannot do
what it was written to do.  Each entry says where the code is, what the
standard or the documentation says if one applies, what the software
does, what the consequences are, how to reproduce the problem, and what
urf does about it.

It is meant for the people who maintain that software, and for anyone
else who has to interoperate with it.  Apart from the paragraph on what
packetd or urf does, and the names of urf's tests, nothing in an entry
depends on urf.

A descriptive specification of ROSE, written from the implementations
and from captures, already records what the kernel does.  It cannot say
which of those behaviors are defects unless someone identifies them, and
doing so is the second purpose of this list.

The kernel entries were found by reading the kernel source alongside the
standards.  For each R entry except R15, R16, R17 and R18, and for A1, the steps under "To reproduce" were
then run on a kernel by the tests in
`interop/tests/linux/packetd/errata.rs`, which run the out-of-tree
modules, at the commit named under Sources, in a virtual machine.  Where
an entry needs the kernel's AX.25 port on the air, that port is linked
over AXUDP either to packetd or to the test itself, which then plays the
neighbor.  Each of those entries names its test and says what the test
saw.  Whatever else an entry says of the kernel comes from the source
alone.

The libax25 and ax25-tools entries were found by reading the source at
the commits named under Sources, which were the newest in each
repository on 22 December 2026.  T4, T5, T6 and T7 were found by urf's
live tests, which run the built programs, and were then read in the
source.
The libax25 entries were also confirmed by urf's tests, which run the
unmodified library against files that lsockemud writes in the kernel's
format, and assert what the library returns.  T1 and T2 were also
confirmed in a trace of the system calls that the built programs make.
The tests run builds at the commits under Sources.  The traces were
taken from a build of ax25-tools at the tag `ax25-tools-0.0.10-rc5`,
where the code that T1 and T2 name is the same as at the commit under
Sources.  For T3, a test program that makes the same calls as `rsdwnlnk`
and `rsuplnk` was run on a kernel with the same out-of-tree modules
loaded.  `rsdwnlnk` itself was run until its alarm went off only against
lsockemud, and `rsuplnk` was not.

## What urf does about them

By default urf follows the standard, or the documentation of the
interface where that is what applies.  Where the kernel does otherwise
and a station has to match it to interoperate, Linux's behavior is a
setting that an operator turns on.  Each setting is scoped as narrowly
as it can be: to one neighbor, to the ROSE addresses that begin with one
prefix, or, for R17, to the users the station serves as a ROSE switch.
Nothing in
packetd, in stationd (the daemon that runs the station's services) or in
timberwolf (the modem) follows Linux for a station that has not asked
for it.

lsockemud is a special case, because serving programs written for
Linux's sockets is its whole purpose.  It reproduces the kernel's
interface as the kernel's own documentation and headers describe it.
Where the kernel has a defect behind that interface, lsockemud does the
correct thing by default, and reproducing the defect is a setting.

Bugs in libax25, or in the programs themselves, should be fixed
upstream.  lsockemud and librax25 do not work around them: they give the
program what the kernel would have given it.

### Options

A workaround for an erratum is an option that the operator sets for one
neighbor or, if the erratum is in ROSE, for all addresses that begin
with a given prefix.  One option, `long_info_fields`, can also be set for
a port.  Every option is off by default, and setting one changes nothing
for any station other than those it was set for.  R17 is the exception:
its workaround concerns the users of the station's ROSE switch and not a
neighbor, and is `user_link_resets #false` in the `rose` block.

Two more settings are limits and not workarounds: `reset_limit` in the
`rose` block (R12) and `missing_frame_limit` in the `node` block (A2).
Each ends an exchange with a far end that repeats itself without end,
where the standards give the receiver no bound.  They apply to every
ROSE call and to every AX.25 link, and both are off by default.

packetd's options are for errata that show on the air, and they are of
two kinds.  `long_info_fields` and `segment_unnegotiated` are for errata
in AX.25.  These affect the link between packetd and its neighbor, so
the options are set on a neighbor.  `long_info_fields` can be set on a
port as well, and then applies to every station on it, for a Linux
station that calls in without being a neighbor in the identity file.
`long_data_packets`, `message_per_packet`, `nointerrupts`,
`resend_after_reset` and `confirms_collisions` are for errata in ROSE.
These affect a call, and depend on the station at the far end of it,
which may be the neighbor or may be several nodes beyond it.  The ROSE options can therefore be set
either on a neighbor or on a prefix of the far end's address.  The
exceptions are `nodiagnostics`, which is about the neighbor's own
handling of a packet that belongs to no call, and
`dce_when_restarts_cross`, which is about the two ends of the neighbor's
link.  These two can be set only on a neighbor.

`calls_survive_link_reset` is set on a neighbor in the same way, but is
for no erratum.  When the AX.25 link to a ROSE neighbor starts over,
packetd clears the calls through that neighbor and restarts the link, as
X.25 4.6 has it.  The option is for an operator who would rather keep
the calls, at the price of a neighbor that may be given a packet twice
([rose-x25-interfaces.md](/docs/packetd/design/rose-x25-interfaces.md),
"Restarts").

A neighbor's options go in an `options` block under the neighbor's line,
inside the block for its port in the identity file.  That file is read
by `packetctl`, the command that controls packetd, and by stationd.
`packetctl neighbor add` also takes each option as `--option NAME`:

```kdl
port "vhf" {
    neighbor "KZ2Y-8" {
        options {
            long_info_fields
            segment_unnegotiated
            long_data_packets
            message_per_packet
            nointerrupts
            resend_after_reset
            confirms_collisions
            nodiagnostics
            dce_when_restarts_cross
            calls_survive_link_reset
        }
    }
}
```

A port's option goes in an `options` block of the same form, inside the
port's block in packetd's own configuration file, which is where the
port's modem and link parameters are.  It takes effect when packetd
starts, and every other option is refused there:

```kdl
port "vhf" {
    modem "tw"
    channel "2m"
    modulation "AFSK1200"
    framing "HDLC"
    options {
        long_info_fields
    }
}
```

Options for a range of ROSE addresses go in a `prefix` block inside the
`rose` block.  They apply to every call whose far end has an address
that begins with the digits of the prefix.  The `options` block has the
same form as a neighbor's, but the two AX.25 options, `nodiagnostics`,
`dce_when_restarts_cross` and `calls_survive_link_reset` are refused in
it.
The prefix is 1 to 10 digits, and `mask=`, as on a route, limits the
comparison to that many leading digits:

```kdl
rose {
    prefix "2080" {
        options {
            message_per_packet
            nointerrupts
        }
    }
}
```

| Option | Set on | Entry | With the option |
|---|---|---|---|
| `long_info_fields` | neighbor or port | R1 | packetd accepts information fields of up to 260 octets from the neighbor, or from every station on the port |
| `segment_unnegotiated` | neighbor | R2 | packetd segments layer 3 packets longer than N1 and reassembles segments, although neither was negotiated |
| `long_data_packets` | neighbor or prefix | R3 | packetd accepts a ROSE DATA packet of any length, on calls of its own clients and on calls it switches |
| `message_per_packet` | neighbor or prefix | R3, R4 | packetd sends each message of a call as one DATA packet with the M bit clear, if the link carries one that long |
| `nointerrupts` | neighbor or prefix | R5 | packetd originates no INTERRUPT packet on a call, and refuses a client's request to send one |
| `resend_after_reset` | neighbor or prefix | R12 | after a call is reset, packetd retransmits the DATA packets that were unacknowledged, unless the far end reset the call because it refused the packet itself |
| `confirms_collisions` | neighbor or prefix | R15, R16 | packetd discards one CLEAR CONFIRMATION after a clear collision, and one RESET CONFIRMATION after a reset collision if it is the next packet to arrive |
| `nodiagnostics` | neighbor | R11 | packetd sends the neighbor no DIAGNOSTIC packet, and drops the packets it would answer with one |
| `dce_when_restarts_cross` | neighbor | R18 | after its RESTART REQUEST and the neighbor's cross, packetd is the DTE on the link whatever the two addresses: it numbers its channels from the top, and its call stands in a call collision |
| `calls_survive_link_reset` | neighbor | none | when the AX.25 link to the neighbor starts over, packetd sends again the ROSE packets that were unacknowledged and keeps the calls, and does not restart the link, unless the link had to be disconnected first |

If the neighbor is itself a Linux node, the operator sets the ROSE
options on the neighbor, and they apply to every call that goes through
it.  For a Linux node further away, a prefix block with that node's
address is better, because its options apply whichever neighbor the call
goes through.  A call gets the options of its neighbor together with
those of the longest prefix that matches the far end's address.  If
shorter prefixes also match, their options are not added.  A prefix with
a mask of 0 matches every address, so its options apply to every call
that matches no other prefix.

An operator who gives a Linux neighbor a `max_calls` has to allow for
the channels Linux picks, although nothing is wrong with how it picks
them.  `max_calls` is the range of channels agreed for the link, as X.25
has it, and it binds both ends.  Linux numbers the calls it places from
its sysctl `rose_maximum_vcs`, 50 by default, downward when it is the
DTE of the link, and from 1 upward when it is the DCE (`rose_new_lci`,
`net/rose/af_rose.c`), so its first call may arrive on channel 50.  If
`max_calls` is lower, packetd answers that CALL REQUEST with a
DIAGNOSTIC packet, diagnostic 36.  Linux does nothing about it, and its
caller waits until its own timer runs out.  `max_calls` for a Linux
neighbor must therefore be at least that system's `rose_maximum_vcs`.

The options are kept separate from the routes because the operator does
not always control the routes.  A program that lsockemud serves may
clear every ROSE route and add its own, and Linux's route requests have
no field for an option.  Changing a route therefore never changes a
prefix block, and an `options` block under a `route` line is refused.
An option listed twice in one block is refused too.

The far end's address is the called address for a call that packetd
places, and the calling address for a call that it answers.  A call that
packetd switches has two halves, and each half gets the options of the
neighbor and the address at its own end.  If the operator changes the
ROSE options, calls already in progress keep the ones they began with.
A change to either AX.25 option takes effect at once, on a link that is
already up as well as on later ones.
`nointerrupts` applies only to interrupts that packetd's own clients ask
for.  An INTERRUPT that passes through on a call that packetd switches is
sent on whatever the option.

lsockemud's options are for errata in the kernel's socket interface that
a program, or the station it talks to, has come to depend on.  They go
in an `options` block under a `neighbor` in lsockemud's configuration,
where `neighbor` gives the far station's address:

```kdl
neighbor "KZ2Y-5" {
    options {
        drop_first_datagram_octet
    }
}
```

| Option | Entry | With the option, for this neighbor only |
|---|---|---|
| `drop_first_datagram_octet` | A1 | a datagram socket reads each frame from the neighbor with one octet too few, as it did in the kernel for frames from every station: without `AX25_PIDINCL` the information less its first octet, and with it the information and no PID |

All of these options are implemented.  packetd takes its options from
the identity file, from `packetctl` and through packet.v1, its gRPC
interface.  lsockemud reads its options from its configuration.  The
packetd or urf paragraph of each entry describes the current behavior.

## Sources

- **Linux**: the out-of-tree modules in `linux-netdev/mod-orphan` at
  commit `c9a9f48` (5 December 2026).  File names and line numbers are
  from that commit, and "Linux" and "the kernel" in an entry mean those
  modules.  No other kernel tree was examined.
- **X.25**: ITU-T Recommendation X.25 (10/96).  Clause numbers are from
  that edition.  ROSE was designed against the 1984 edition, which this
  document was not checked against.
- **AX.25**: version 2.2, September 2017 revision
  (`docs/packetd/AX.25.2.2-Sep_2017-1-10Sep2017.pdf`), and version 2.0,
  October 1984 (`docs/packetd/AX25V20.pdf`), where an entry names it.
- **libax25**: `unix-ax25-stack/libax25` at commit `a98e2af`
  (5 November 2026).
- **ax25-tools**: `unix-ax25-stack/ax25-tools` at commit `5b4b17b`
  (3 November 2026), and that repository's history.
- **The C library**: glibc, for what `signal` installs (T3).
- **ROSE**: there is no ROSE standard.  Its author described it in 1989
  as "based on the CCITT X.25 Network Layer, and the ARRL AX.25 Link
  Layer" (W2VY, "The ROSE X.25 Packet Switch", 8th ARRL Computer
  Networking Conference), so ROSE entries are measured against X.25 for
  the packet layer and AX.25 for the link.  Behavior of the RATS switch
  is taken from Bernard Pidoux's descriptive specification
  (https://github.com/f6bvp/rose-spec), which also reports a 24-hour
  capture from a Linux FPAC node.

The source of the kernel, libax25, ax25-tools and FPAC was read to
establish facts.  It is licensed under the GPL and the LGPL, and none of
it is reproduced here.

## Summary

| # | What the kernel does | Measured against | What urf does |
|---|---|---|---|
| R1 | ROSE sends AX.25 information fields of up to 260 octets when N1 is 256 | AX.25 6.7.2.1, 4.3.3.7 | packetd accepts 260 from a neighbor, or from any station on a port, with `long_info_fields`; otherwise it establishes the link again |
| R2 | AX.25 segments without negotiating, and for ROSE into pieces longer than N1 | AX.25 6.6, C6 | packetd segments and reassembles only where an XID exchange agreed to it, or on links to a neighbor with `segment_unnegotiated` |
| R3 | ROSE sends each write as one DATA packet of any length and never sets the M bit | X.25 4.3.2, 4.3.4 | packetd resets a call, whether its own or one it switches, for a DATA packet longer than the paclen, unless `long_data_packets` is set for the neighbor it came from or for the address of the station that sent it; it sends each message as one packet if `message_per_packet` is set for the call's neighbor or far end |
| R4 | ROSE ignores the M bit on packets it receives | X.25 4.3.4, 4.3.5 | As R3 |
| R5 | ROSE neither confirms nor sends INTERRUPT packets | X.25 4.3.7 | packetd confirms and delivers those it receives, sends a client's one at a time, and passes on those on switched calls; it sends none for a client if `nointerrupts` is set for the call's neighbor or far end |
| R6 | IP over the `rose0` device cannot work | its own purpose | ipgated carries IP over ROSE by RFC 1356 |
| R7 | `SIOCRSGFACILITIES` is defined and not implemented | its own header | lsockemud answers it with the facilities of the socket's call and, once the call has been cleared, the node where it failed |
| R8 | ROSE does not answer a CLEAR REQUEST or a CLEAR CONFIRMATION on a channel that has no call | X.25 table C.3 | packetd confirms the CLEAR REQUEST, and answers the CLEAR CONFIRMATION with a clear, diagnostic 20 |
| R9 | A CALL REQUEST on a channel that has a call replaces the call | X.25 table C.3 | packetd discards the request and clears the call in both directions, with diagnostic 23 in data transfer |
| R10 | A ROSE reset never says why | X.25 table C.4 | packetd resets with local procedure error and diagnostic 1 or 2 |
| R11 | ROSE ignores a packet whose type it does not know on a call that ends at a socket and on channel 0, and never sends a DIAGNOSTIC packet | X.25 tables C.1 to C.4 | packetd resets or clears with diagnostic 33, and answers a short packet or a bad format identifier with a DIAGNOSTIC packet |
| R12 | After a reset ROSE retransmits every DATA packet that was unacknowledged, whatever the reset's diagnostic | X.25 4.4.3 | packetd discards them; if `resend_after_reset` is set for the call's neighbor or far end, it retransmits them unless the far end's reset refused the packet |
| R13 | Two refusals of a call do not give the reason: one for a call without its address facilities, and one for a call whose possible neighbors all have their links down | X.25 annex E; W2VY 1989 | packetd clears the first with cause 0x03 and diagnostic 76, and the second with cause 0x09 and diagnostic 0 |
| R14 | A CALL REQUEST with six digipeaters counts six in its facilities and holds five | the facility's own length octet | packetd refuses the block, and clears the call with cause 0x03 and diagnostic 76 |
| R15 | A socket that has sent a CLEAR REQUEST answers one that crosses it with a CLEAR CONFIRMATION | X.25 4.1.9 | packetd sends no confirmation after a clear collision, and answers one with a CLEAR REQUEST, diagnostic 20; if `confirms_collisions` is set, it discards the one that Linux sends |
| R16 | A socket that has sent a RESET REQUEST answers one that crosses it with a RESET CONFIRMATION | X.25 4.4.3.3 | packetd sends no confirmation after a reset collision, and answers one with a RESET REQUEST, diagnostic 27; if `confirms_collisions` is set, it discards one that arrives before anything else |
| R17 | ROSE does not tell a program that its call was reset | X.25 4.6.1 | packetd tells a client of each reset, and starts over the AX.25 link of a user whose call is reset; with `user_link_resets #false` it leaves the user's link alone |
| R18 | After two RESTART REQUESTs cross, both ends are the DCE and number their channels from 1 | X.25 4.1.2 note 3, 4.1.6, Annex A notes 5 and 6 | packetd makes the end whose address sorts lower the DTE; if `dce_when_restarts_cross` is set for the neighbor, packetd is the DTE |
| R19 | ROSE does not answer a CALL REQUEST whose address block it cannot read | X.25 table C.3 | packetd clears the call with cause 0x13 and diagnostic 38, 67 or 68, or as R13 where the facilities are missing |
| A1 | An AX.25 datagram socket loses the first octet of each frame's information | its own interface | lsockemud delivers the whole field, with the PID in front of it under `AX25_PIDINCL`, except that it drops the first octet of what a socket reads from a neighbor with `drop_first_datagram_octet` |
| A2 | AX.25 starts its retry count over at every answer to an enquiry, so a frame that never gets through is sent again without end | AX.25 figure C4.5 | packetd answers each poll; with `missing_frame_limit` set in its `node` block it gives the link up after that many polls with the same frame missing |
| L1 | libax25's `read_proc_ax25_route` reads a count and a time that `/proc/net/ax25_route` does not have | the kernel's format | lsockemud writes the file as the kernel did |
| L2 | libax25's `rs_config_get_paclen` returns 128 for any name | its own header | Nothing: the function uses nothing that lsockemud provides |
| T1 | `ax25d` no longer listens as a digipeater for a callsign marked with an asterisk | ax25d.conf(5) | lsockemud gives a listener with `AX25_IAMDIGI` the calls sent through it, but `ax25d` never sets the option |
| T2 | `rsdwnlnk` and `rsuplnk` are built without their `AX25_IAMDIGI` and `AX25_PIDINCL` calls | their own source | As T1 |
| T3 | When `connect` times out in `rsdwnlnk` or `rsuplnk`, it fails with a different error from the one the program tests for | their own source | librax25 returns what the kernel returned, so the programs print what they print on Linux |
| T4 | `axparms --assoc policy` passes an `int` to a request that reads a `long` | the kernel's interface | lsockemud reads a `long` as the kernel did, so the command fails as it does there |
| T5 | `axparms --forward` is never compiled in, and exits with status 0 | axparms(8) | Nothing: `axparms` makes no request |
| T6 | `ttylinkd` reads before the start of its table of reasons when no talk daemon answers | its own source | Nothing: the fault does not involve the sockets |
| T7 | `rsdwnlnk` writes its own messages to the ROSE caller without the octet for the Q bit, so each loses its first character and is sent as qualified data | the kernel's interface | lsockemud takes the first octet as the Q bit, as the kernel did, so the caller receives what it receives from Linux |

Four more behaviors are listed after the entries.  They are not defects,
but urf has to allow for them.

## R1. Information fields longer than N1

**Where.**  `net/rose/rose_link.c:142`, in `rose_send_frame`.

**The standard.**  AX.25 limits the information field of an I frame to
N1 octets.  "The default maximum number of octets allowed in the I field
is 256.  This variable is negotiable between end stations" (6.7.2.1).  A
station announces what it will accept in the XID parameter "I Field
Length Receive", and "a transmitting TNC may not exceed this size"
(4.3.3.7).  Receiving a longer field is data-link error O, "I frame
exceeded maximum allowed length" (appendix C4).

**Linux.**  ROSE hands each packet to AX.25 through `rose_send_frame`
(`net/rose/rose_link.c`), which calls `ax25_send_frame` with a constant
packet length of 260 rather than the device's configured packet length,
which is 256 by default (`AX25_DEF_PACLEN`).  As a result, `ax25_output`
sends a ROSE packet of up to 260 octets in a single I frame.  Linux's
AX.25 does not negotiate with XID, so the far end has never been told to
expect more than 256.

A ROSE DATA packet is a three-octet header followed by the user's data,
so a Linux program that writes between 254 and 257 octets in one call
produces an I frame whose information field is 257 to 260 octets.

A Linux node that switches a call can send such a frame as well.
`rose_route_frame` forwards a DATA packet from one neighbor to the other
without checking its length, so the long frame can come from a node on
which no local program wrote it.  Linux does not enforce N1 on reception
either: `net/ax25/ax25_in.c` tests only for frames that are too short.
Two Linux nodes therefore exchange these frames without trouble, and the
problem shows only against another implementation.

**On the air.**  AX.25's state tables have the receiver establish the
link again on error O.  Going by the source, Linux answers the SABM,
restarts its sequence numbers from zero and queues the same frame again
(`ax25_std_state3_machine`), so the same error follows on the new link.
This was not tried.

A receiver may instead drop the frame and not acknowledge it, leaving the
link up.  Linux's T1 expires and it polls.  The receiver
answers the poll, and its answer still gives the long frame's sequence
number as the next one it expects.  Linux takes an answer to its poll as
proof that the link works, so it resets its retry count to zero and
retransmits the frame (`ax25_std_state4_machine`,
`net/ax25/ax25_std_in.c`).  The count never reaches N2, so Linux never
gives up on the link, and it sends the same frame after every poll for
as long as both stations are up.  Frames queued for that neighbor behind
the long one are retransmitted with it each time, as many as the window
allows, but because AX.25 delivers in order the receiver cannot accept
them ahead of it.  Every call routed through the neighbor stalls in that
direction, and no program is told.  One long write by one program is
enough to cause this.

**packetd.**  packetd enforces N1 on reception.  On most links it
accepts information fields up to the larger of 256 octets and the link's
negotiated N1.  When a longer one arrives, it reports error O and
establishes the link again, as the state tables have it.  It sends SABM
or SABME if the neighbor has acknowledged an I frame on the link, and
otherwise DISC and then a new call.  Whoever uses the link is told that it
started over, as after an FRMR.  If the neighbor sends another
frame that is too long on the new link, before it has acknowledged
anything there, packetd disconnects it and does not ask for the link
again on that account.

On a link to a neighbor with the `long_info_fields` option, or to any
station on a port with it, packetd accepts information fields of up to
260 octets.  Every other link keeps the standard limit, so the departure
from AX.25 is confined to the neighbors and ports that require it.  The
option does not change what packetd sends: its I fields are no longer than N1, and its XID still gives N1 as
the length it accepts.  The operator sets the option with `packetctl
neighbor add NEIGHBOR PORT --option long_info_fields`, or in the
neighbor's `options` block in the identity file, or for a port in the
port's `options` block in packetd's configuration file.  If a neighbor is
given the option while its link is already up, the larger limit applies
from the next frame that arrives, so a frame that Linux sends again after
that gets through.  When a field is
too long, packetd logs a warning with the field's length, the limit, the
neighbor and the port.  An operator who has not set the option for a
Linux neighbor can see from the warning why the link keeps starting over.

**To reproduce.**  On a Linux node with a ROSE neighbor, open a ROSE
socket, connect it to a station behind that neighbor, and `write` 257
octets in one call.  The packet length configured for the port does not
matter, since ROSE does not use it.  A monitor on the channel (`listen
-a`) shows one I frame with PID 0x01 and an information field of 260
octets.  The test
`r1_without_long_info_fields_packetd_establishes_the_link_again_for_the_260_octet_i_frame`
expects packetd to answer the frame with SABME, and Linux to answer that
with UA.

## R2. Segmentation without negotiation, in pieces longer than N1

**Where.**  `net/ax25/ax25_out.c:138`, `ax25_output`; the segment length
is set at line 157.

**The standard.**  AX.25 version 2.2 defines a segmenter for data units
longer than N1.  "The segmenter/reassembler procedure is only enabled
if both stations on the link are using AX.25 version 2.2 or higher"
(6.6).  Stations agree to it with XID: receiving an XID response
"establishes that both stations are using AX.25 version 2.2 or higher
and enables the use of the segmenter/reassembler" (6.3.2), and the
XID's optional functions have a bit for it, which is clear by default
(4.3.3.7).  The segmenter "chops up the data into segments of length
N1-2 octets.  Each segment is prepended with a two octet header"
(appendix C6), so no segment's I frame exceeds N1.

AX.25 version 2.0 has no segmenter, but it does not forbid one, and it
says nothing about a data unit longer than one frame.  It does say that
"the I field can be up to 256 octets long" (2.2.5), that "the maximum
number of octets allowed in the I field will be 256" (2.4.7.3), and that
a station answers a longer one with FRMR (2.3.4.3.3, condition 2).  PID
0x08 is not assigned in version 2.0.  It is one of the values "reserved
at this time for future level 3 protocols", whose assignment "is up to
amateur agreement" (2.2.4).

**Linux.**  `ax25_output` (`net/ax25/ax25_out.c`) splits anything longer
than the packet length it is given.  Data whose PID is plain text (0xF0)
is split into ordinary I frames, and data with any other PID is sent as
segments under PID 0x08.  Linux does this on every link without
negotiating it, because it implements AX.25 version 2.0 and does not use
XID.

The segment size is derived from the packet length, and ROSE passes 260
(R1).  A ROSE packet longer than 260 octets is therefore split, with its
PID octet in front of it, into pieces of 258 octets, and each piece is
sent after a one-octet segment header.  The first segment carries the
PID 0x01 and 257 octets of the packet.  Each later segment carries 258
octets, except the last, which carries the remainder.  The information
field of every segment but the last is 259 octets, three more than the
default N1.

The scheme itself is older than AX.25 version 2.2 and comes from KA9Q
NOS.  Measured against version 2.0, which is what Linux implements,
segmentation is an agreement among implementations about the use of a
reserved PID, which that version allows, and each segment is an ordinary
I frame.  Measured against version 2.2, a station may not send segments
to a peer that has not agreed to them.  The segment length is a
departure under either version, because both limit the information field
to 256 octets.

**On the air.**  A station with no reassembler receives I frames with a
PID that it does not handle.  Version 2.0 does not say what a station
should do with those, and if it discards them the packet is lost without
either end being told.  A station that has a reassembler but enforces N1
rejects the segments, with the result described in R1.

**packetd.**  packetd segments and reassembles only on a link where the
two stations have agreed to it by completing an XID exchange, in either
direction (6.3.2, 6.6).  On a link established with SABM, or with SABME
and no XID, packetd sends text in plain I frames, refuses a client's
write longer than N1, and does not send a layer 3 packet longer than N1.
When an I frame with PID 0x08 arrives on such a link, packetd does not
reassemble it, but acknowledges and drops it, as it does any other frame
whose PID has no protocol or client to receive it, and logs a warning
that names the neighbor, the port and the option below.

With the `segment_unnegotiated` option set for a neighbor, packetd does
as Linux does on that neighbor's links: it segments its own layer 3
traffic and its clients' packets, except that text on a modulo-8 link
still goes in plain I frames, and it reassembles the segments it
receives.  The alternative would be to split one ROSE or NET/ROM packet
into several I frames, which the far end would read as several packets.
The segments that packetd accepts are still subject to the length limit
described in R1.  Setting or removing the option changes a link that is
already up from the next packet, and ROSE calls in progress on it cut
their messages to what the link then carries.

**To reproduce.**  As for R1, but `write` 700 octets.  The monitor shows
three I frames with PID 0x08, the first two with information fields of
259 octets.  The test
`r2_r3_700_octets_go_as_three_segments_of_one_703_octet_packet_that_packetd_takes_with_the_options`
saw these three frames, the third of 189 octets.  They were sent on a
link that packetd had established with SABME after Linux refused its XID
with DM, which the tests in `interop/tests/linux/packetd/rose.rs` assert.

## R3. One DATA packet per write, of any length, with no M bit

**Where.**  `net/rose/af_rose.c:1328`, `rose_sendmsg`: the length check
is at line 1385 and the uncompiled split at line 1439.
`include/net/rose.h:73` defines `ROSE_MAX_PACKET_SIZE`.

**The standard.**  X.25 limits the user data in a DATA packet.  "The
standard maximum user data field length is 128 octets" (4.3.2).  Other
maxima of 16 to 4096 octets may be agreed for an interface for a period
of time or negotiated for each call (6.9, 6.12).  "If the user data
field in a data packet exceeds the locally permitted maximum user data
field length, then the DCE will reset the virtual call or permanent
virtual circuit with the resetting cause 'Local procedure error'"
(4.3.2).  The diagnostic for that reset is 39, "Packet too long" (table
C.4; annex E lists the code).

A message longer than one packet is sent as a sequence of full packets
with the M bit set, ended by a packet with the M bit clear (4.3.4,
4.3.5).  X.25 does not oblige a sender to use the M bit: the clause
applies to one that "wishes to indicate a sequence of more than one
packet".  The departure in this entry is therefore the length of the
packet, and the missing M bit is a consequence of never splitting a
write.

ROSE has no facility for negotiating a packet length, and neither its
author's paper nor the descriptive specification states a limit.  This
document takes the limit to be what fits in one I frame, which is 253
octets of user data with N1 at 256 and a three-octet header.  That is
not one of X.25's lengths, but it is the length at which the kernel's
own code for splitting a write, described below, would divide it if that
code were compiled.

**Linux.**  `rose_sendmsg` (`net/rose/af_rose.c`) accepts a write of up
to 65,535 octets, sixteen times the largest packet X.25 allows, and
sends it as a single DATA packet with the M bit clear.

The kernel does contain code that splits a write into packets of 253
octets (256 less the header) and sets the M bit on all but the last.  It
is never compiled, because it sits under `#ifdef M_BIT` and nothing
defines `M_BIT`; the header defines the bit as `ROSE_M_BIT`.  It has not
been compiled in any kernel since the history in git begins, in 2005.
The kernel also defines a "maximum packet size" of 251
(`ROSE_MAX_PACKET_SIZE`), but uses it only to set the MTU of the `rose0`
device.

**On the air.**  A 700-octet write becomes one 703-octet ROSE packet,
which AX.25 carries as three segments (R2).  A receiver that enforces
any agreed packet length must reset the call.  Bernard Pidoux's capture
shows why this is rarely seen: FPAC and the common applications write at
most 250 octets at a time.  FPAC's source is consistent with that for
its own programs, which read and write at most 251 octets at a time
(`ROSE_MTU`), but not for a user's link.  `fpad` writes each I frame
that it reads from a user's AX.25 link to the ROSE call as one DATA
packet, so a user who sends 256 octets in a frame produces a 256-octet
DATA packet, and a frame whose PID is not text produces one that is two
octets longer.

**packetd.**  On reception, packetd limits a DATA packet on a call of
its own clients to the `rose` block's paclen, which is the packet size in
force because ROSE does not negotiate one.  A longer DATA packet is not
delivered, and packetd resets the call with cause local procedure error
and diagnostic 39.  A paclen that a client asks for applies to what the
call sends and does not change this limit.  If
the call's neighbor or far end has the `long_data_packets` option,
packetd accepts a DATA packet of any length and delivers it whole.

Each half of a call that packetd switches between two neighbors is
limited in the same way.  A longer DATA
packet from either side is not passed on, and packetd resets both halves
of the call with diagnostic 39.  The cause is local procedure error on
the half that the packet came from, and remote procedure error on the
other.  The option is applied to each half separately: if
`long_data_packets` is set for the neighbor on one half, or for the
address of the station at that half's far end, packetd accepts a DATA
packet of any length from that half.  The other half sends it as it
sends any data: in one packet if it has `message_per_packet` and its link
carries one that long, and otherwise in several with the M bit set on all
but the last.

When sending, packetd follows X.25 by default: it splits a message into
packets of the call's paclen, with the M bit set on all but the last.
The paclen is 253 octets unless the `rose` block gives another or the
client asks for a shorter one.  A Linux program would read those packets
as separate messages (R4).  If the neighbor or far end of a call has the
`message_per_packet` option, packetd sends each message as one DATA
packet with the M bit clear, up to the most that one can carry on the
link.  A client's call reports that as its largest packet, and packetd
refuses a longer message.  lsockemud divides a longer
write from a program that it serves into messages of that size.
Without the option, no packet of a call is longer than the `rose` block's
paclen, because a client's own `paclen` option can only shorten the
packets.  lsockemud does not set a paclen on a ROSE socket, so writes from
a program that it serves are split at the `rose` block's paclen unless the
call's neighbor or far end has `message_per_packet`.

**To reproduce.**  As for R2, but reassemble the three segments: they
hold one ROSE DATA packet of 703 octets whose M bit is clear.  The test
named under R2 reassembles them and finds that packet.

## R4. The M bit is ignored on reception

**Where.**  `net/rose/rose_subr.c:201`, `rose_decode`, and
`net/rose/rose_in.c:112`, `rose_state3_machine`.

**The standard.**  "When transmitted by a source DTE, a complete packet
sequence is always delivered to the destination DTE as a single complete
packet sequence" (4.3.5).  The M bit marks such a sequence: when set in
a full DATA packet, "it indicates that more data is to follow" (4.3.4).
X.25 specifies the network's side of the interface and gives only "a
minimum set of requirements" for a DTE, so it does not say explicitly
what a receiver must hand to its user.  This document reads the two
clauses together: a receiver that gives its user one packet at a time
has not delivered the sequence as one.

**Linux.**  `rose_decode` (`net/rose/rose_subr.c`) reads the M bit from
each DATA packet and passes it to the state machine.
`rose_state3_machine` (`net/rose/rose_in.c`) takes it as a parameter and
never uses it.  Each DATA packet is queued on the socket as one record,
and because a ROSE socket is `SOCK_SEQPACKET`, each `read` returns one
packet.  A program cannot put the message together itself, because it
has no way to learn the M bit: `rose_recvmsg` removes the packet's
header, and no socket option reports the bit.

Calls that Linux switches between two neighbors are not affected,
because the kernel forwards those packets unchanged, M bit included.

**On the air.**  A message that a conforming sender split into three
packets arrives at a Linux program as three messages.  A program that
treats the socket as a stream of bytes does not notice, but one that
depends on record boundaries does.

**packetd.**  The workaround is the one described in R3.  With the
`message_per_packet` option set for the neighbor that a call goes
through, or for a prefix of the far end's address, packetd sends each
message as one packet, so that the Linux program at the far end reads it
whole.  packetd itself honors the M bit on reception and delivers a
complete packet sequence as one message.

**To reproduce.**  From a station that follows X.25, send a Linux
program two DATA packets on one call: 253 octets with the M bit set,
then 10 octets with it clear.  The program's first `read` returns 253
octets and its second returns 10, although one message of 263 was sent.
The test
`r3_r4_without_message_per_packet_packetd_splits_263_octets_and_linux_reads_253_then_10`
saw this, with packetd as the station that follows X.25.  In
`r3_r4_with_message_per_packet_on_a_prefix_alone_linux_reads_263_octets_whole`
the option is set only on a prefix of the program's address, and the
program reads the whole message.

## R5. INTERRUPT packets are neither confirmed nor sent

**Where.**  `net/rose/rose_in.c`, the default case of
`rose_state3_machine`.

**The standard.**  "The DTE will confirm the receipt of the DCE
interrupt packet by transferring a DTE interrupt confirmation packet",
and a sender "should not transmit a second DTE interrupt packet until
the first one is confirmed" (4.3.7).

**Linux.**  The header defines the INTERRUPT and INTERRUPT CONFIRMATION
packet types, but nothing handles them.  `rose_decode` recognizes
neither and returns its "illegal" type, 0xFD.  In the data transfer
state that type reaches the default case, which logs a warning and does
nothing else.  The warning is the same for every type that `rose_decode`
does not recognize, so the log does not show that an INTERRUPT arrived.
Linux never originates an INTERRUPT.  A Linux node that switches a call
forwards both packet types like any other packet (`rose_route_frame`),
so this entry concerns only calls that end at a Linux program.  The RATS
switch handles both.

**On the air.**  A station that sends an INTERRUPT to a Linux program
never gets a confirmation, and so may never send another.

**packetd.**  packetd implements INTERRUPT as X.25 describes it.  When
one arrives for a call of its own in the data transfer state, packetd
gives the data to the client, and confirms the interrupt once the
client's circuit has taken it, which is at once unless the client has
stopped reading.  A second INTERRUPT that arrives before that
confirmation resets the call with cause local procedure error and
diagnostic 44.  When a client
asks to send one, packetd sends it outside the window and the flow
control of DATA packets, and holds the client's next interrupt until the
first is confirmed.  An INTERRUPT CONFIRMATION that does not match an
interrupt packetd sent resets the call with cause local procedure error
and diagnostic 43, as table C.4 specifies.  An INTERRUPT with no user
data resets it with diagnostic 38, and one with more than 32 octets with
39.  A reset discards the
outstanding interrupt and any that are waiting, and while packetd waits
for the confirmation of its own reset it discards both packet types.
Annex D sets no time limit for an interrupt, so packetd runs no timer
for one.  If a client disconnects while its interrupt is unconfirmed,
packetd holds the CLEAR REQUEST until the confirmation arrives, for up to
180 seconds.  A Linux program confirms none, so without `nointerrupts` a
disconnect after an INTERRUPT to one takes the whole 180 seconds.  A
client that aborts the call instead has it cleared at once.  On a call
that it switches between two other stations, packetd sends an INTERRUPT
on, and confirms it to the neighbor it came from when the next neighbor
has confirmed it.

With the `nointerrupts` option set for a call's neighbor or far end,
packetd originates no INTERRUPT on the call.  It refuses the client's
interrupt, since no confirmation would come back.  The option changes
nothing else: an INTERRUPT that arrives for one of packetd's clients is
still confirmed and delivered, and one on a switched call is still
sent on.  lsockemud never asks to send an interrupt, since Linux's
ROSE sockets have none, and drops one that packetd delivers to it.

**To reproduce.**  Send an INTERRUPT packet (type 0x23) on an
established call to a Linux program.  No INTERRUPT CONFIRMATION comes
back, and the kernel log gains a line reading "ROSE: unknown FD in state
3".  The test
`r5_linux_does_not_confirm_an_interrupt_and_packetd_confirms_it_and_gives_its_data_to_the_client`
saw this.  The next packet back was the RR for a DATA packet sent after
the INTERRUPT, and the program read only that packet's data.

Three more tests have a client of packetd ask for an interrupt on a call
to a Linux program and then write a line.  In
`r5_without_nointerrupts_packetd_sends_an_interrupt_that_linux_does_not_confirm`
the INTERRUPT went out, and all that came back was the RR for the line.
The client then aborted the call, so as not to wait for the
confirmation.
With the option set on the Linux neighbor
(`r5_with_nointerrupts_on_the_neighbor_packetd_refuses_an_interrupt_and_sends_none`),
or only on a prefix that covers the program's address
(`r5_with_nointerrupts_on_a_prefix_alone_packetd_refuses_an_interrupt_and_sends_none`),
packetd told the client that the interrupt was refused because of
`nointerrupts`.  The link carried the line and no INTERRUPT.

## R6. IP over the `rose0` device cannot work

**Where.**  `net/rose/rose_dev.c:35`, `rose_header`, and
`net/rose/rose_dev.c:97`, `rose_xmit`.

**What it was meant to do.**  `rose0` is a network device with an IP
header routine, so that IP datagrams routed to it would travel over
ROSE.

**Linux.**  `rose_header` puts five octets in front of the datagram: a
DATA packet header on logical channel 0 with the Q bit set, then 0x7F
and the IP PID 0xCC.  No call has been set up, and X.25 reserves channel
0 for restart and diagnostic packets.  The routine also copies the
five-octet destination address to a position seven octets from the start
of that header, which is two octets into the IP header that follows it.

`rose_xmit` then passes the frame to `rose_route_frame` with no
neighbor.  That function puts it on the loopback queue and reports
success, so the device counts the datagram as transmitted.  The loopback
timer (`net/rose/rose_loopback.c`) finds no socket for the frame's
channel, sees that it is not a CALL REQUEST, and frees it.  In any case,
nothing in the receive path hands a ROSE DATA packet to IP.

**Effect.**  An IP datagram routed to `rose0` is damaged and then
silently discarded.  Two Linux nodes have never exchanged IP this way.

**To reproduce.**  Give `rose0` an IP address, add a route through it
and `ping` the far address.  The transmit packet count of `rose0` rises
by one for each datagram, and nothing appears on the channel.  The test
`r6_three_pings_through_rose0_count_as_transmitted_and_none_reaches_the_channel`
sent three pings to an address in the prefix given to `rose0`, which the
kernel routes there.  The count rose by three, and nothing from the
Linux machine appeared on the channel before a beacon that it sent after
them.

**urf.**  ipgated, urf's daemon for IP over packet radio, carries IP
over ROSE as RFC 1356 describes: it uses a call whose user data begins
with 0xCC, and sends each datagram as a complete packet sequence on that
call.  It does not try to match the kernel, since the kernel has no
working behavior to match.

## R7. `SIOCRSGFACILITIES` is defined and not implemented

**Where.**  `include/uapi/linux/rose.h:33` defines the request.
`rose_ioctl` (`net/rose/af_rose.c:1578`) has no case for it.

**Linux.**  A program that issues the request gets the error the kernel
returns for any request it does not know.  FPAC issues it after a call
has been cleared, in `fpad` (`pad/fpad.c`) and in its node's gateway
(`node/gateway.c`), to learn the callsign and address of the node where
the call failed.  These are `fail_call` and `fail_addr` of `struct
rose_facilities_struct`, which the kernel fills in when it parses a
facilities field (`net/rose/rose_subr.c:298`).  FPAC adds them to the
"Disconnected from" line it shows the user.  When the request fails FPAC
shows the line without them, so on Linux that line never names the
failing node.

**To reproduce.**  Call `ioctl(s, SIOCRSGFACILITIES, &facilities)` on
any ROSE socket.  It fails.  The test
`r7_siocrsgfacilities_fails_on_a_rose_socket` saw it fail with
`ENOTTY`.

**urf.**  lsockemud answers the request, which is a deliberate
departure from the kernel.  It fills in the structure with the
facilities of the socket's call, whether the socket placed the call or
received it, and goes on doing so after the call has been cleared.
`fail_addr` and `fail_call` then name the node where the call failed, if
the clear named one, and are zero otherwise.  A socket that has had no
call is refused with `EINVAL`.  The design of lsockemud,
`docs/lsockemud/design/linux-sockets.md`, says what each field holds.

## R8. A clear for a channel with no call is not answered

**Where.**  `net/rose/rose_route.c:1011`, `rose_unknown_lci`.

**The standard.**  Table C.3 of X.25 says what a node does with each
packet in each state of a channel.  On a channel that is ready (state
p1), a CLEAR REQUEST is normal, and the node confirms it.  A CLEAR
CONFIRMATION there is an error, and the node answers with a CLEAR
INDICATION whose cause is "Local procedure error" and whose diagnostic
is 20, "packet type invalid for state p1".

**Linux.**  `rose_unknown_lci` handles a packet that arrives on a
channel that no socket and no switched call is using.  It drops a CLEAR
REQUEST or a CLEAR CONFIRMATION, and answers every other type with a
CLEAR REQUEST (local procedure error, diagnostic 36).

Linux ignores the CLEAR REQUEST deliberately.  The comment above
`rose_unknown_lci` says that X.25 would confirm it, and that the code
does not because a Linux neighbor without this code, and with
`routing_control` off, answers a CLEAR CONFIRMATION on a channel it does
not know with a CLEAR REQUEST, and the two nodes would then exchange
clears and confirmations endlessly.

**On the air.**  This affects a node that clears a call that Linux no
longer has, for example a call that Linux stopped clearing when its own
timer ran out.  The node gets no CLEAR
CONFIRMATION, so it holds the channel in the clearing state until its
timer runs out, 180 seconds with the usual T3.  Until then the channel
cannot take a new call.

**packetd.**  On a channel with no call packetd follows table C.3, state
p1, for every neighbor, and there is no option to change that.  It
confirms a CLEAR REQUEST.  It answers a CLEAR CONFIRMATION, or any other
packet of a type it knows except a CALL REQUEST, with a CLEAR REQUEST
whose cause is local procedure error and whose diagnostic is 20, and
holds the channel until that clear is confirmed or T3 runs out, 180
seconds unless the `rose` block's `t3` says otherwise.  R11 says what it
does with a packet of a type it does not know.

Against a Linux neighbor the only cost is that the clear packetd sends
for a stray confirmation is itself never confirmed, so the channel is
held for the whole of T3.  A neighbor of the
kind the kernel's comment describes would answer packetd's confirmation
of a stray CLEAR REQUEST with another CLEAR REQUEST.  packetd ends that
exchange by confirming at most two CLEAR REQUESTs in a row on a channel
with no call.  It drops the ones after them until another packet comes on
the channel or a call is placed on it.  packetd's unit tests check this
with a simulated neighbor; it was not tried with a kernel of that kind.

**To reproduce.**  Send a CLEAR REQUEST to a Linux node on a channel
that has no call.  Nothing comes back.  The test
`r8_linux_answers_no_clear_on_a_channel_with_no_call_and_packetd_answers_as_table_c3_has_it`
sent a CLEAR REQUEST and then a CLEAR CONFIRMATION, each on a channel
with no call, and saw no answer to either.  It then sent a DATA packet
on a third such channel, and Linux answered that with a CLEAR REQUEST
with local procedure error and diagnostic 36.

## R9. A CALL REQUEST on a channel that has a call replaces the call

**Where.**  `net/rose/rose_route.c:1094` for a call that ends at a
socket, and line 1165 for a call switched through.

**The standard.**  In table C.3 a CALL REQUEST on a channel in the data
transfer state (p4) is an error.  The node discards it and sends a CLEAR
INDICATION with the cause "Local procedure error" and diagnostic 23,
"packet type invalid for state p4".  That ends the call that was on the
channel, and both ends of the call are told.

**Linux.**  When a CALL REQUEST arrives on a channel whose call ends at
a socket, `rose_route_frame` (the block under the comment "Find an
existing socket") sets the socket's cause to "network congestion", closes
its call without sending anything, and then treats the request as a new
call.  It leaves the socket's error at zero.  A program that is still
waiting in `connect` on that socket (`net/rose/af_rose.c:1095`) is
therefore given 0, as if its call had been accepted, and its next write
fails with `EPIPE`.  When the channel carries a switched call, Linux
clears the other half of that call with the same cause and gives the
channel to the new call.

**On the air.**  This lets a neighbor that has lost track of its
channels place a call anyway, at the cost of a call that was working.  A
CALL REQUEST that reaches the wrong channel through a fault ends someone
else's call.

**packetd.**  packetd follows table C.3 for every neighbor.  It discards
a CALL REQUEST that arrives on a channel that has a call, and clears
that call.  Toward the neighbor that sent the request the cause is local
procedure error.  Toward the other end of the call, which is either a
client of packetd or the other half of a call it is switching, the cause
is remote procedure error.  The diagnostic is the table's for the state
the channel is in: 23 in data transfer, 21 while a call the neighbor
placed is not yet accepted, and 25 while the neighbor's own CLEAR
REQUEST awaits its confirmation.

There are two exceptions.  If packetd is already clearing the call on
the channel, it only discards the CALL REQUEST, as table C.3 specifies
for state p7.  If packetd's own CALL REQUEST on the channel is still
awaiting an answer, the result is a call collision (state p3, which the
table takes as normal).  If packetd is the DTE on the link, its call
keeps the channel and the CALL REQUEST is discarded, as 4.1.6 has it.
If it is the DCE, packetd takes the neighbor's call and places its own
again on another channel.  R18 says which end is which.  Linux always
gives up its own call for the one that arrives, and the program is not
told that its call was given up, as above: it finds out when it writes.
There is no option for this entry.  What keeps the two from colliding is
that they number their channels from opposite ends, and the option of
R18 is for that.

**To reproduce.**  With a call up between a Linux program and a station
behind a neighbor, send from that neighbor a CALL REQUEST on the call's
channel.  No CLEAR INDICATION comes back, and the program's call ends.
The test
`r9_a_call_request_on_a_channel_with_a_call_replaces_the_call_in_linux_and_clears_it_in_packetd`
did this with the second CALL REQUEST addressed to another listening
program.  The answer was CALL ACCEPTED on the same channel, the first
program's next `read` failed with `ENOTCONN`, and `SIOCRSGCAUSE` gave it
cause 0x05, network congestion, and diagnostic 0.

## R10. A reset never says why

**Where.**  `net/rose/rose_subr.c:169`, in `rose_write_internal`.

**The standard.**  When a P(S) or a P(R) is not valid, the node resets
the call with diagnostic 1 or 2 respectively (table C.4, item d).  The
diagnostic tells the other end, and anyone reading a trace, which number
was refused: 1 means that data did not arrive in sequence, and 2 that an
acknowledgment was for something not sent.  These rules are for the
network's side of the interface.  A DTE that resets a call sets the
cause to 0 and need not give a diagnostic (5.4.3.1, 5.4.3.2).  This
entry measures a Linux node as a node of the network, because that is
what it is to the stations whose calls it carries.

**Linux.**  Every RESET REQUEST that Linux originates has the cause "DTE
originated" and a diagnostic of 0, "no additional information", whatever
the reason was, because the two octets are constants in the code.  Linux
originates a reset only for a call that ends at a socket.  A RESET
REQUEST on a call that it switches between two neighbors is forwarded
with the cause and diagnostic it arrived with.  Linux does not read the
cause or the diagnostic of a reset that it receives.

**On the air.**  Nothing fails, but a reset that a Linux node originates
cannot be told from one that a program asked for.

**packetd.**  packetd gives the reason, as table C.4 specifies.  A reset
for a P(S) that is out of sequence or beyond the window has the cause
local procedure error and diagnostic 1, and one for a P(R) that
acknowledges something packetd has not sent has diagnostic 2.  A P(S)
that is the one expected but lies beyond the window is also refused.
The client of the call is told remote procedure error with the same
diagnostic.  There is no option, since Linux ignores both octets.

**To reproduce.**  Send a Linux program a DATA packet whose P(R)
acknowledges a packet that the program has not sent.  The RESET REQUEST
that comes back ends with the octets 00 00.  The test
`r10_for_a_p_r_that_acknowledges_nothing_linux_resets_with_diagnostic_0_and_packetd_with_2`
saw this.

## R11. On a program's call, a packet of a type Linux does not know is ignored

**Where.**  `net/rose/rose_subr.c:201`, `rose_decode`, and the default
case of each state's function in `net/rose/rose_in.c`.

**The standard.**  A packet whose type is undefined or not supported is
an error, except while the node is waiting for the confirmation of its
own clear, reset or restart, when it is discarded (states p7, d3 and r3;
tables C.3, C.4 and C.2).  During data transfer the node resets the call
with diagnostic 33, "unidentifiable packet" (table C.4), and in the
other call states it clears the call with the same diagnostic (table
C.3).  A packet of two octets, which names a channel and has no type, is
an error in the same states, with diagnostic 38.

Some packets are answered with a DIAGNOSTIC packet instead.  These are a
packet shorter than two octets or with an invalid general format
identifier, with diagnostic 38 or 40 (table C.1), and a packet of an
unknown type or of two octets on channel 0 (table C.2).  The DIAGNOSTIC
packet is for "networks which implement the diagnostic packet", so a
node that never sends one has not departed from X.25 by that alone.

**Linux.**  `rose_decode` returns its "illegal" type for anything it
does not recognize, and every state's function ignores that type.  The
case that matters most is INTERRUPT (R5).  Linux never sends a
DIAGNOSTIC packet.  It accepts one on channel 0, and logs it if it has
seven octets or more.

**On the air.**  A station that sends a type Linux does not implement,
on a channel whose call ends at a Linux program or on channel 0, gets no
answer of any kind, and can find out only from its own timers.  On a
channel with no call Linux answers with a CLEAR REQUEST (local procedure
error, diagnostic 36), as it does for any packet there but a clear (R8).
On a call that Linux switches, the packet is forwarded to the next node
whatever its type.

**packetd.**  packetd answers as the tables say.  A packet of a type it
does not know resets a call that is in data
transfer, with local procedure error and diagnostic 33.  In the other
states of such a call, and on a channel with no call, packetd sends a
clear with the same diagnostic.  A packet that names a channel and has
no type is handled in the same way, with diagnostic 38.  A DATA packet
with the D bit set resets a call in data transfer with the cause
incompatible destination and diagnostic 40 (table C.4, item g).

Each half of a call that packetd switches is handled in the same way, and
the other half is reset or cleared with the same diagnostic and the cause
remote procedure error, or, for the D bit, incompatible destination.  The
packet itself is not passed on.

packetd sends a DIAGNOSTIC packet, with diagnostic 38, 40 or 33, in
answer to a packet too short to name a channel, one with an invalid
general format identifier, or one on channel zero that is of an unknown
type or has none.  With diagnostic 36 it answers a packet on channel zero
that belongs to a call, and a packet on a channel above the neighbor's
`max_calls`.  Its explanation field is the first three octets
received.  A DIAGNOSTIC packet that arrives is logged with its code and
explanation and not answered.

A Linux neighbor needs no option for this.  It logs a DIAGNOSTIC packet
of seven octets or more, ignores a shorter one, and answers neither.  For
a neighbor that has no DIAGNOSTIC packet there is the `nodiagnostics`
option, with which packetd sends that neighbor none.

**To reproduce.**  As for R5, with any undefined packet type.  The test
`r11_linux_ignores_a_packet_of_an_undefined_type_and_packetd_resets_the_call_with_diagnostic_33`
saw this for type 0x03, with the same line in the kernel log as for R5.

## R12. After a reset, unacknowledged DATA packets are retransmitted

**Where.**  `net/rose/rose_in.c:131`, in the RESET REQUEST case of
`rose_state3_machine`, and `net/rose/rose_in.c:292`, in the reset cases
of `rose_state4_machine`.  Both call `rose_requeue_frames`
(`net/rose/rose_subr.c:60`).

**The standard.**  "The reset procedure is used to reinitialize the
virtual call or permanent virtual circuit and in so doing removes in
each direction all data and interrupt packets which may be in the
network" (4.4.3).  Numbering starts again from zero in each direction.
Recovering data lost to a reset is left to the layer above, which learns
what happened from the cause and diagnostic of the reset indication.

**Linux.**  When a reset completes, whichever end began it,
`rose_requeue_frames` moves every DATA packet the far end has not
acknowledged from the acknowledgment queue back to the front of the
write queue, and `rose_kick` sends them again from P(S) 0.  It does so
whatever the reset's cause and diagnostic, because Linux does not read
the diagnostic of a reset it receives (R10).  If the far end reset the
call because of one of those very packets, as too long (diagnostic 39),
too short (38) or of an unknown type (33), Linux answers by sending the
packet again.  The RATS switch also retransmits unacknowledged data
after a reset (section 7.7 of the descriptive specification), so this is
the practice of ROSE and not of Linux alone.

**On the air.**  If the far end refuses a packet for its length or its
type, sending it again can never succeed.  The two ends exchange DATA
and RESET REQUEST endlessly, as fast as the link carries them.  A
600-octet DATA packet sent to a station that limits DATA packets to 253
octets of data was seen to go out about once a millisecond until the far
station cleared the call.  A packet that the far end had accepted before
the reset, but had not yet acknowledged, is delivered twice.

**packetd.**  packetd follows X.25.  After a reset, whichever end began
it, packetd discards the DATA packets that were sent and not
acknowledged.  If the rest of a partly sent message was still waiting,
it discards that too.  It tells the client of the reset, with its cause
and diagnostic, and sends nothing again.

With the `resend_after_reset` option set for the call's neighbor or far
end, packetd sends the unacknowledged DATA packets again from P(S) 0 as
Linux does.  The exception is a reset from the far end with diagnostic
39, 38 or 33, which means that the packet itself was refused; Linux
makes no such exception.  On a call that packetd switches, the option
also keeps what a half holds and has not yet sent when the call is
reset.

When packetd is the end that refuses the packet, it resets the call each
time the packet comes again, as X.25 directs, and the exchange lasts
until the Linux program ends the call.  X.25 puts no limit on it.  An
operator can, with `reset_limit N` in packetd's `rose` block: after N
such resets with no DATA packet accepted in between, packetd clears the
call, with cause 0x13, local procedure error, and the diagnostic of the
packet it refused.  It applies to every call, and has no effect on one
whose packets are in order.  It is off unless set.  Where the refused
packets are only too long, the `long_data_packets` option (R3) is the
better choice, since it takes them.

**To reproduce.**  Hold a call with a Linux program.  While the program
has one DATA packet unacknowledged, send it a DATA packet that
acknowledges more than it has sent, so that it resets the call.  After
the RESET CONFIRMATION the program's packet comes again with P(S) 0.
The test
`r12_after_a_reset_linux_sends_again_the_data_packet_that_was_not_acknowledged`
saw this for a 10-octet packet that the program had written.

## R13. Two refusals of a call do not give the reason

**Where.**  `net/rose/af_rose.c:1242`, in `rose_rx_call_request`, and
`net/rose/rose_route.c:815`, in `rose_get_neigh`.

**The standard.**  The cause and diagnostic of a CLEAR REQUEST tell the
caller why its call failed.  When a facility is missing, X.25 has
diagnostic 76, "Facility not provided when expected" (annex E), which
goes with cause 0x03, "Invalid facility request".  A ROSE CALL REQUEST
always has its two address facilities (section 5.4.2 of the descriptive
specification), because the called station is found by the callsign in
one of them.

When a switch cannot reach any of the neighbors a route names, W2VY's
paper says what the caller is told.  A neighbor with which no network
level communications can be established is marked out of order and passed
over, and a switch that "runs out of alternatives" clears the call "with
a cause of 'Out of Order'", which is cause 0x09.

**Linux.**  `rose_parse_facilities` accepts a facilities field that has
no address facilities, and leaves the addresses and callsigns zero.
When the call is for the Linux node's own address, `rose_find_listener`
then finds no listener for the zero address, and the call is cleared
with cause 0x05, network congestion, and diagnostic 120, exactly as if
nobody were listening.  A call that Linux only switches is forwarded
without its address facilities, since the route is chosen by the address
block of the CALL REQUEST.

When Linux has to switch a call and no neighbor of a matching route has
its link up, `rose_get_neigh` gives cause 0x0D, not obtainable, and
diagnostic 0.  It gives the same pair when no route matches.  It tells
the two cases apart only for a call placed by one of the node's own
programs.

**On the air.**  The call fails in either case, but the caller, or
anyone reading a trace, is misled.  In the first case the network
appears to be congested when the CALL REQUEST was at fault, and in the
second the address appears not to exist when a link is down.

**packetd.**  packetd clears a call without its address facilities with
cause 0x03 and diagnostic 76, both for its own address and for a call it
would switch.  It clears a call whose possible neighbors all have their
links down with cause 0x09 and diagnostic 0.  There is no option, since
a Linux node only passes the two octets to the caller.

**To reproduce.**  Send a Linux node a CALL REQUEST for its own ROSE
address whose facilities hold only the routing tag, `05 00 00 7F C0 02`.
The test
`r13_linux_clears_a_call_without_address_facilities_with_05_120_and_packetd_with_03_76`
did this on channel 1, and the CLEAR REQUEST that came back was
`10 01 13 05 78`: cause 0x05 and diagnostic 120.  Then give the node a
route through a neighbor that is not on the air, and send it a CALL
REQUEST for an address on that route.  In the test
`r13_linux_clears_a_call_toward_a_neighbor_off_the_air_with_0d_0_and_packetd_with_09_0`
the answer was `10 01 13 0D 00`: cause 0x0D and diagnostic 0.

## R14. A call with six digipeaters has a facilities field that does not add up

**Where.**  `net/rose/rose_subr.c:438`, in `rose_create_facilities`.

**Linux.**  The facilities of a CALL REQUEST list the call's
digipeaters under code 0xEF, as a length octet and then seven octets for
each digipeater, first those on the calling side and then those on the
called side.  A program names the calling side's digipeaters in `bind`
and the called side's in `connect`, and the kernel accepts six in all
(`ROSE_MAX_DIGIS`).  `rose_create_facilities` computes the length octet
from the number that the program gave, but the loops that write the
addresses stop when their count reaches six, before the sixth address is
written.  With six digipeaters the length octet therefore says 42, and
only 35 octets of addresses follow it.

**On the air.**  A switch that trusts the length octet takes the next
seven octets as the sixth address.  Those octets belong to the older
facility for a single digipeater, which comes after the list, so the
switch then goes on reading from the middle of that facility.  The
called and the calling station come later in the same field, and whether
the switch still finds them depends on the letters of a digipeater's
callsign.  The sixth digipeater is lost in every case.  Calls with five
digipeaters or fewer are not affected.

**packetd.**  packetd refuses such a facilities field, because the
octets where the sixth address should be are not an address.  It clears
the call with cause 0x03, invalid facility request, and diagnostic 76.
packetd's own CALL REQUESTs hold as many addresses as they count.

**To reproduce.**  Give a ROSE socket six digipeaters between `bind` and
`connect`, using a `full_sockaddr_rose` for each, and look at the CALL
REQUEST in a trace.  The octet after EF is 2A, and the next facility
begins 35 octets after it instead of 42.  The next facility is EB 07 if
`bind` named a digipeater, and E9 07 if all six were given to `connect`.
The test
`r14_linux_counts_two_calling_and_four_called_digipeaters_and_writes_five_and_packetd_refuses`
saw the first, and
`r14_linux_counts_six_called_digipeaters_and_writes_five_and_packetd_refuses`
the second.  packetd cleared both calls, and `connect` failed with
`ECONNREFUSED`.  With two digipeaters in `bind` and three in `connect`,
the octet after EF is 23, 35 octets of addresses follow it, and packetd
offers the call to its listener, as
`r14_with_five_digipeaters_the_count_and_the_addresses_agree_and_packetd_offers_the_call`
shows.

## R15. A clear that crosses Linux's own is confirmed

**Where.**  `net/rose/rose_in.c`, `rose_state2_machine`.

**The standard.**  When the two ends of a channel each send a CLEAR
REQUEST before they receive the other's, there is a clear collision.
Each end takes the other's request as the end of the call, the channel
is ready at once, and neither end sends a CLEAR CONFIRMATION (4.1.9).

**Linux.**  `rose_state2_machine` handles what a socket receives while it
waits for a CLEAR CONFIRMATION.  It answers a CLEAR REQUEST with a CLEAR
CONFIRMATION and ends the call.

**On the air.**  The confirmation reaches a neighbor for which the
channel is already ready.  In that state table C.3 makes it an error,
which the neighbor answers with a CLEAR REQUEST, diagnostic 20.  If the
neighbor has placed another call on the channel by then, the
confirmation arrives in that call and clears it.

**packetd.**  After a clear collision packetd sends nothing, and the
channel is ready at once, as the standard specifies.  A CLEAR
CONFIRMATION that arrives then is answered as table C.3 has it.

With the `confirms_collisions` option set for the neighbor or far end,
packetd discards one CLEAR CONFIRMATION on the channel after a clear
collision.  It places no call of its own there until that confirmation
arrives, the neighbor places a call on the channel, or T3 runs out.  A
channel on which packetd refused a call has the neighbor's options and
not a prefix's.  With a neighbor that follows the standard and sends no
confirmation, the option costs one channel that packetd does not use for
up to T3, 180 seconds by default.

**To reproduce.**  With a call up to a Linux program, close the
program's socket, and when its CLEAR REQUEST arrives answer it with a
CLEAR REQUEST instead of a CLEAR CONFIRMATION.  The behavior was read in
the source, and this was not run.

## R16. A reset that crosses Linux's own is confirmed

**Where.**  `net/rose/rose_in.c`, `rose_state4_machine` and
`rose_state3_machine`.

**The standard.**  When the two ends of a call each send a RESET REQUEST
before they receive the other's, there is a reset collision.  The reset
is complete at both ends, and neither sends a RESET CONFIRMATION
(4.4.3.3).  A RESET CONFIRMATION received in data transfer is an error,
answered with a reset, diagnostic 27 (table C.4).

**Linux.**  `rose_state4_machine` handles what a socket receives while it
waits for a RESET CONFIRMATION.  It answers a RESET REQUEST with a RESET
CONFIRMATION and returns the socket to data transfer (state 3).
`rose_state3_machine` has no case for a RESET CONFIRMATION and ignores
one, so two Linux nodes do not notice the extra packet.

**On the air.**  A neighbor that follows table C.4 has returned to data
transfer when the confirmation arrives, and resets the call a second
time.  Data sent since the first reset can be lost.

**packetd.**  After a reset collision packetd sends nothing, as the
standard specifies, and answers a RESET CONFIRMATION that arrives then
with a RESET REQUEST, diagnostic 27.

With the `confirms_collisions` option set for the call's neighbor or far
end, packetd discards a RESET CONFIRMATION that is the next packet on the
channel after a reset collision.  Any other packet shows that no
confirmation is coming, because a link delivers in order, and a RESET
CONFIRMATION after that is answered with diagnostic 27.

**To reproduce.**  With a call up to a Linux program, send a DATA packet
whose P(S) is out of sequence, and when the RESET REQUEST arrives answer
it with a RESET REQUEST.  The behavior was read in the source, and this
was not run.

## R17. A program is not told that its call was reset

**Where.**  `net/rose/rose_in.c`, `rose_state3_machine`: the
`ROSE_RESET_REQUEST` case, lines 122 to 132, and the places where the
kernel resets a call itself, lines 144 to 152, 166 to 175 and 198.

**The standard.**  A reset discards the DATA and INTERRUPT packets in
transit in both directions (4.4.3), and X.25 leaves it to the layer
above to recover what was lost.  That layer therefore has to be told
whenever an error recovery at the packet layer may have lost data
(4.6.1).

**Linux.**  When a RESET REQUEST arrives, `rose_state3_machine` confirms
it, sets the sequence variables to 0 and requeues the frames that were
unacknowledged (R12).  It sets no error on the socket and does not wake
the program.  The same is so where the kernel resets the call itself,
for a P(R) that acknowledges nothing it sent or for a DATA packet with
an unexpected P(S).

**Effect.**  A program on a ROSE socket reads on across a reset and
cannot know that data may be missing at that point.  A node program that
joins a user's AX.25 link to a ROSE call cannot pass the reset on, so the
user is not told either.

**packetd.**  A client of packetd is told of every reset of its call,
with its cause and diagnostic.  Where packetd is itself the ROSE switch
for a user on an AX.25 link, a reset of the call starts the user's link
over, which is the only way AX.25 has to say that data was lost.

With `user_link_resets #false` in the `rose` block of its configuration,
packetd leaves the user's link as it is when the call is reset, and the
user is told nothing, as with Linux:

```kdl
rose {
    user_link_resets #false
}
```

The setting is for all the users the station serves as a switch, since a
user is any station that connects through it and has no entry in the
configuration.  A user's link that starts over resets the call with or
without it.

**To reproduce.**  With a call up to a Linux program that is blocked in
`read`, send a RESET REQUEST.  The kernel answers it with a RESET
CONFIRMATION, and `read` does not return until the next DATA packet.  The
behavior was read in the source, and this was not run.

## R18. After two RESTART REQUESTs cross, both ends number their channels from 1

**Where.**  `net/rose/rose_link.c:190`, in the routine that receives
packets on channel 0, and `net/rose/af_rose.c:385`, `rose_new_lci`.

**The standard.**  One end of a link is the DTE and the other the DCE.
For a new call the DCE takes the lowest free channel (Annex A, note 5),
and the DTE is to take the highest (4.1.2, note 3; Annex A, note 6), so
that the two do not choose the same channel at the same moment.  If
they do, the DTE's call stands and the DCE cancels its own (4.1.6).
X.25 gives the two roles in advance.  ROSE joins two equal switches and
takes the roles from the restart: the end that sent the RESTART REQUEST
is the DTE, and the end that received it is the DCE.

**Linux.**  Each time a RESTART REQUEST arrives with the cause "DTE
originated", which every request that Linux sends has, Linux makes
itself the DCE on that link.  It does so also when its own RESTART
REQUEST is still unanswered.  When two nodes ask at the same time, each
receives the other's request and becomes the DCE, and `rose_new_lci`
has both search upward from channel 1.

**On the air.**  After such a restart, two calls placed at nearly the
same moment, one from each end, both take the lowest free channel.
Each CALL REQUEST arrives on a channel where the other end's call is
waiting, and R9 is what Linux does with it.

**packetd.**  packetd settles the roles so that the two ends of a link
always differ.  The end that asked and was answered is the DTE, and the
end that answered is the DCE.  When the two requests cross, the end
whose address on the link sorts lower is the DTE.  packetd takes the
requests to have crossed when the neighbor's RESTART CONFIRMATION of its
own request arrives after the neighbor's request, and not before: a
neighbor that never took packetd's request, as Linux does not from a
station that none of its routes names, asked and was answered and is
the DTE.  In a call collision the DTE's call keeps the channel, as 4.1.6
has it, and the DCE takes the DTE's call and places its own again on
another channel.

With the `dce_when_restarts_cross` option set for a neighbor, packetd is
the DTE after a crossing whatever the two addresses, because that
neighbor has made itself the DCE.  The two then number from opposite
ends, and calls placed at once collide only when every channel between
them is in use, or when both had waited for the restart and chose their
channels before it.
Without the option, packetd beside a Linux neighbor whose address sorts
lower is also the DCE after a crossing, and the two number from the same
end as two Linux nodes do.

**To reproduce.**  Bring up the link between two Linux nodes so that
each sends its RESTART REQUEST before the other's arrives, and read
`/proc/net/rose_neigh` on both: each shows the other as a neighbor in
DCE mode.  The behavior was read in the source, and this was not run.

## R19. A CALL REQUEST whose addresses cannot be read gets no answer

**Where.**  `net/rose/rose_route.c:1051`, in `rose_route_frame`.

**The standard.**  X.25 answers a faulty CALL REQUEST by clearing the
call, with the diagnostic of the fault: 38, "Packet too short", 67,
"Invalid called DTE address", or 68, "Invalid calling DTE address" (table
C.3, annex E).

**Linux.**  A ROSE CALL REQUEST has an octet that gives the lengths of
its two addresses, always 0xAA for two addresses of ten digits.  If that
octet has any other value, or the packet is 14 octets long or shorter,
Linux drops the packet and sends nothing.

**On the air.**  The caller learns nothing until its own timer runs out,
which is after 200 seconds for a ROSE caller with the default T1.  We
know of no ROSE program that sends such a packet, so it takes a faulty
implementation or an X.25 caller with addresses of another length.

**packetd.**  packetd clears the call at once, with cause 0x13, local
procedure error, and one of the three diagnostics.  A request of exactly
14 octets has both addresses and no facilities, and packetd clears it as
R13 says, with cause 0x03 and diagnostic 76.  There is no option,
since nothing in packetd has to change for a Linux neighbor: a call that
packetd places has two addresses of ten digits.

**To reproduce.**  Send a Linux node a CALL REQUEST on channel 1 whose
fourth octet is 0xBB, one on channel 2 that ends after its addresses, and
one on channel 3 that has the fault of R13.  In the test
`r19_linux_ignores_a_call_request_it_cannot_read_and_packetd_clears_the_call`
the first thing heard was the CLEAR REQUEST for channel 3.

## A1. An AX.25 datagram socket loses the first octet of each frame

**Where.**  `net/ax25/ax25_in.c:312`, where a UI frame is queued for a
datagram socket, and `net/ax25/af_ax25.c:1893`, in `ax25_recvmsg`.

**Linux.**  When a UI frame arrives for a `SOCK_DGRAM` socket, the
receive path removes the control and PID octets before queueing it.
`ax25_recvmsg` then removes one more octet, as "the PID", unless the
socket has `AX25_PIDINCL` set.  For a datagram socket the PID is already
gone, so the octet it removes is the first octet of the information
field.

**Effect.**  A program that reads UI frames from a datagram socket
without `AX25_PIDINCL` never sees the first octet of any frame.  With
`AX25_PIDINCL` it sees the whole information field and no PID.

A datagram socket receives a UI frame only under the following
conditions (`ax25_rcv`, `ax25_listen_mine`, `ax25_get_socket`).  The
frame must have PID 0xF0, and every digipeater in its path must have
repeated it.  It must be addressed to the port's own callsign, to the
callsign of a NET/ROM device that is up, to the ROSE link callsign set
with `SIOCRSSL2CALL`, or to the port's broadcast address.  The socket
must be bound to that address and connected to the frame's sender.  A
datagram socket that is not connected receives nothing.

**To reproduce.**  Bind a `SOCK_DGRAM` AX.25 socket to the port's
callsign, `connect` it to another station, send the port's callsign a UI
frame with PID 0xF0 containing "HELLO" from that station, and `recvfrom`
it.  The program reads "ELLO"; with `AX25_PIDINCL` set it reads "HELLO".
The test
`a1_only_a_datagram_socket_connected_to_the_sender_gets_the_ui_frame_and_without_pidincl_loses_an_octet`
saw both.  It also saw that a socket bound to the port's callsign but
not connected received nothing, either from a frame sent before the
connected socket was made or from the one that the connected socket
read.

**urf.**  lsockemud gives a datagram socket the whole information field,
and with `AX25_PIDINCL` the PID and then the information field.  If a
program was written to expect what the kernel gave it, the operator can
name the station that the program hears from as a `neighbor` in
lsockemud's configuration, with the `drop_first_datagram_octet` option.
A datagram socket then reads each frame from that station as the kernel
gave it: without `AX25_PIDINCL` the information field less its first
octet, and with `AX25_PIDINCL` the information field and no PID.

## A2. A frame that never gets through is sent again without end

**Where.**  `net/ax25/ax25_std_in.c:370` and `:399`, in the RR, RNR and
REJ cases of `ax25_std_state4_machine`.

**The standard.**  The count of retries, RC, bounds recovery: at N2 the
link is given up.  Once recovery has begun, figure C4.5 sets RC back to
zero only when an answer acknowledges everything that was sent, which is
when the link returns to the Connected state.

**Linux.**  In state 4, timer recovery, a response with the F bit set
stops T1 and sets the count to zero whether or not it acknowledges
anything.  If frames are still unacknowledged, Linux stays in state 4 and
sends them again.

**On the air.**  Suppose that one I frame never reaches the other
station, because something on the path drops it, while the frames before
and after it get through.  The receiver answers each poll, and its N(R)
names the missing frame each time.  Linux takes the answer, sets its
count to zero and sends the same frames again.  Neither station is at
fault by its own rules, no timer runs out N2 times, and the exchange goes
on as fast as the path carries it.  This was seen on an AXUDP link
between two stations, at about four rounds a second; the operators think
that a gateway on the path dropped the packet each time.  R1 describes
another way to reach the same state, in which the receiver itself
discards the frame.

**packetd.**  As the sender, packetd counts as the figures do, or with
`n2_restarts_on_progress` starts its count over only at an answer that
acknowledges something new.  In both cases a frame that never gets
through ends the link at N2.

As the receiver, packetd answers every poll, as the standard requires,
and the standard gives a receiver no count of its own.  An operator can
set one with `missing_frame_limit N` in packetd's `node` block.  After N
polls in a row with the same I frame missing, packetd answers the last
with DM and ends the link, and its users are told that the link timed
out.  The frame's arrival starts the count over, and polls that arrive
while packetd is itself busy do not count.  packetd does not ask for the
link again, since Linux would send the same frame on the new one.  A
value of 20 is twice the usual N2.

**To reproduce.**  Hold a link with a Linux program, and have the path
drop every I frame that has one N(S) while it carries the rest.  The
description above is from the source and from a capture of that link; no
test here drops a Linux station's frames in this way.

## L1. `read_proc_ax25_route` reads columns the file does not have

**Where.**  libax25 `procutils.c`, `read_proc_ax25_route`.  The kernel's
side is `ax25_rt_seq_show` in `net/ax25/ax25_route.c`, whose heading is
at line 294.

**What the kernel writes.**  The file has a heading, then a line for
each route with its callsign, its device, its mode (`vc`, `dg` or `*`)
and its digipeaters.

**libax25.**  `struct proc_ax25_route` has a callsign, a device, a count
`cnt` and a time `t`.  `read_proc_ax25_route` reads the third and fourth
words of each line as those two numbers, and returns the list sorted by
`t`, largest first.  In the file, however, the third word is the mode
and the fourth is the first digipeater.  As a result `cnt` is always 0,
and `t` is 0 unless that digipeater's callsign begins with a digit, in
which case it is the number formed by the leading digits.  The mode and
the digipeaters are not returned at all.

**Effect.**  A program cannot learn a route's mode or path through
libax25, and the order of the list is meaningless.

**To reproduce.**  Add a route with `axparms --route add` through a
digipeater whose callsign begins with a digit, such as 9A1AAA, call
`read_proc_ax25_route` and print `t`.  It prints 9.

**urf.**  lsockemud writes the file as the kernel did, and a test
asserts what the library returns.

## L2. `rs_config_get_paclen` returns 128 for any name

**Where.**  libax25 `rsconfig.c`, `rs_config_get_paclen`; it is
documented in `netax25/rsconfig.h`.

**The documentation.**  The header says that the function takes a port
name and returns that port's maximum packet length, and returns 0 on
error.  `rsports` has no packet length column.

**libax25.**  The function returns 128 whatever it is given, including
a name that is not a port and a null pointer.

**Effect.**  A caller cannot use the result to tell whether a ROSE port
exists, as it can with the AX.25 and NET/ROM functions of the same
name.

**To reproduce.**  Call `rs_config_get_paclen("nosuchport")` without
loading any ports.  It returns 128.

**urf.**  There is nothing to do, because the function uses nothing that
lsockemud provides.

## T1. `ax25d` no longer listens as a digipeater

**Where.**  ax25-tools `ax25/ax25d.c`, `ReadConfig`.  The call was
removed in commit `514dd67` (7 June 2015).  The kernel's side is
`ax25_find_listener` in `net/ax25/af_ax25.c`.

**The documentation.**  ax25d.conf(5) describes the interface line
`[Callsign VIA AX.25 Port Name]` and says: "If the callsign has an
asterisk appended to it then the system will be listening on the port
with the callsign, but as a pseudo-digipeater instead of being the
normal destination callsign."  This is how a ROSE node is given its
user access: a user connects to a distant station through the node's
callsign as a digipeater, and `ax25d` starts `rsuplnk` for the call.

**The kernel.**  When a connection request arrives whose next unrepeated
digipeater is one of the station's addresses, the kernel gives it to a
listening socket bound to that address only if the socket has the option
`AX25_IAMDIGI` set.  A listener without the option receives only calls
addressed to it as the destination.  If no listener has the option, the
request is dropped without an answer.  The option is declared in glibc's
`<netax25/ax25.h>` and is still in the kernel's code.

**ax25d.**  In the first version in the repository's history, the call
in `ax25d` that set `AX25_IAMDIGI` on the listening socket of an entry
with an asterisk was already commented out, with a note that the option
was gone.  Commit `514dd67` removed the comment and the variable that
recorded the asterisk, describing them as "dead code setting the no-op
socket option AX25_IAMDIGI".  Since then the asterisk has been stripped
from the callsign and has had no other effect, so the entry listens for
calls addressed to the callsign as their destination.

**Effect.**  A user's call through the node's callsign finds no
listener, so the kernel drops it and `rsuplnk` is never started.  The
user access that rsuplnk(8) describes therefore cannot be configured
with ax25-tools as built.  FPAC is not affected, because it listens for
these calls itself and sets the option.

**To reproduce.**  Put `[KZ2X-9* VIA vhf]` in `ax25d.conf` with an entry
that runs any program, start `ax25d` under `strace -f -e trace=network`,
and check that no `setsockopt` at level `SOL_AX25` (257) follows the
socket's creation.  Then connect from another station to any callsign
`via KZ2X-9`: the program is not started.

**urf.**  lsockemud implements the option as the kernel did, and a
listener that sets it receives the calls sent through its callsign.
`ax25d` never sets it, so it behaves under lsockemud as it does on a
kernel.  The fix, restoring the call in `ax25d`, belongs in ax25-tools.

## T2. `rsdwnlnk` and `rsuplnk` are built without their socket options

**Where.**  ax25-tools `rose/rsdwnlnk.c` and `rose/rsuplnk.c`, and
`configure.ac`.

**The source.**  `rsdwnlnk` takes a ROSE call from `ax25d` and places
an AX.25 call to the user on its behalf.  Its source sets
`AX25_IAMDIGI` on the AX.25 socket, so that the call goes out with the
ROSE addresses in its path already marked as repeated, and
`AX25_PIDINCL`, so that it can pass the protocol identifier through.
`rsuplnk` sets `AX25_PIDINCL` on the socket it is given.  Each call is
compiled only when a macro, `HAVE_AX25_IAMDIGI` or `HAVE_AX25_PIDINCL`,
is defined.

**The build.**  The `configure.in` of version 0.0.1 defined each macro
when `<netax25/ax25.h>` named the option.  The check is absent from
version 0.0.3 onward and nothing else defines the macros, so every build
since then has left the calls out.

**The kernel.**  Without `AX25_IAMDIGI`, `ax25_connect` clears the
repeated mark of every digipeater in the address it is given.

**Effect.**  The connection request that `rsdwnlnk` sends has no
digipeater marked as repeated, so it is addressed to the first
digipeater in the path rather than to the user.  That digipeater is the
distant ROSE address written as a callsign, so no station answers, and
the call times out.

**To reproduce.**  Build ax25-tools and look for `HAVE_AX25_IAMDIGI` in
`config.h`: it is not there.  Run `rsdwnlnk` from `ax25d` for an
incoming ROSE call with a monitor on the channel: the SABM it sends
has no digipeater marked.

**urf.**  lsockemud treats the address it is given as the kernel did,
both with `AX25_IAMDIGI` and without it.  A test asserts the frame the
unmodified `rsdwnlnk` sends
(`interop/tests/libax25/lsockemud/user_access.rs`).

## T3. A `connect` timed out with `alarm` reports the wrong error

**Where.**  ax25-tools `rose/rsdwnlnk.c` and `rose/rsuplnk.c`.  The
kernel's side is the start of `ax25_connect` and `rose_connect`.

**The source.**  `rsdwnlnk` sets an alarm of 60 seconds and `rsuplnk`
one of 300.  Each installs an empty handler for `SIGALRM` with `signal`
and calls a blocking `connect`, `rsdwnlnk` on an AX.25 socket and
`rsuplnk` on a ROSE socket.  Each tests the result for `EINTR`.  For it
`rsdwnlnk` writes "Connection timed out" to the caller, and `rsuplnk`,
when it was started as verbose, writes "Disconnected - 3900 - Ship
Absent".

**The C library and the kernel.**  glibc's `signal` installs a handler
that restarts system calls.  When the alarm goes off, the kernel's
`connect`, which was waiting for the far station, is therefore restarted
instead of failing.  The restarted call finds the socket already
connecting and returns at once, with `EINPROGRESS` from an AX.25 socket
or `EALREADY` from a NET/ROM or a ROSE socket.  A test program that
makes the same calls got exactly those results from the out-of-tree
modules, and `EINTR` from all three when it installed its handler with
`sigaction` and no `SA_RESTART`.

**Effect.**  The program still gives up when the alarm goes off, but it
never sees `EINTR`, so it takes the default case of its `switch`.
`rsdwnlnk` reports "cannot connect to AX.25 callsign" with the text of
`EINPROGRESS` instead of the intended "Connection timed out", and
`rsuplnk` reports the number and text of `EALREADY` instead of "Ship
Absent".  Installing the handler with `sigaction` and no `SA_RESTART`
gives the behavior the source expects.  The three `_call` programs in
`user_call` do not depend on what `connect` returns: their handler ends
the attempt itself.

**To reproduce.**  Have `ax25d` start `rsdwnlnk` for a ROSE call to a
user whose station does not answer, on an AX.25 port whose T1 and N2
make the link take longer than 60 seconds to fail.  After 60 seconds
`rsdwnlnk` writes "ERROR: cannot connect to AX.25 callsign, Operation
now in progress" to the caller, who receives it without its first
character (T7).  `rsdwnlnk` was run this way against lsockemud, by the
test
`rsdwnlnk_at_its_alarm_reports_einprogress_as_qualified_data_less_its_first_letter`
in `interop/tests/libax25/lsockemud/user_access.rs`.  On a kernel only
the test program was run.

**urf.**  librax25 returns what the kernel returned.  While it waits for
lsockemud's answer to a blocking `connect`, it keeps every signal
blocked and watches for one to become pending.  When a signal with a
handler arrives, librax25 tells lsockemud that the wait is over, on the
connection that carried the request.  If the handler was installed
without `SA_RESTART`, `connect` returns `EINTR`.  If it was installed
with it, `connect` returns what a second `connect` on the socket would
get, which lsockemud supplies: `EINPROGRESS` on an AX.25 socket,
`EALREADY` on a NET/ROM or a ROSE socket.  The call continues to be
placed, as it did in the kernel.

There is one difference while the call is still being placed.  A `write`
or `send` on the socket blocks, or fails with `EAGAIN` when the socket
is non-blocking, where the kernel fails it with `ENOTCONN`.  `poll` and
`select` agree with the kernel: the socket is not writable until the
call connects or fails.

## T4. `axparms --assoc policy` passes an `int` where the kernel reads a `long`

**Where.**  ax25-tools `ax25/axparms.c`, `associate`.  The kernel's side
is the `SIOCAX25NOUID` case of `ax25_ioctl` in `net/ax25/af_ax25.c`.

**The documentation.**  axparms(8) gives the command as `axparms --assoc
policy [default|deny]`, and says that it "permits the superuser to have
all other uid's either default to the actual port name, or to block
traffic."

**The kernel.**  `SIOCAX25NOUID` reads a `long` from the address it is
given.  It fails with `EINVAL` unless the value is 0
(`AX25_NOUID_DEFAULT`) or 1 (`AX25_NOUID_BLOCK`).

**axparms.**  `associate` keeps the policy in an `int` and passes the
address of that `int`.  Where a `long` is eight octets, the kernel
therefore reads the four octets of the `int` and the four that follow it
in the stack frame of `associate`.

**Effect.**  On a 64-bit system the request succeeds only when the four
octets after the `int` happen to be zero, which depends on the compiler
and its options.  In the build that urf's tests run (x86-64, GCC, `-O2`)
they are not zero: `axparms --assoc policy deny` fails with "axparms:
SIOCAX25NOUID: Invalid argument" and the policy stays as it was.  On a
32-bit system an `int` and a `long` are the same size, and the command
works.

**To reproduce.**  On a 64-bit system run `axparms --assoc policy deny`
as the superuser, and read the first line of `/proc/net/ax25_calls`.
This was not run on a kernel.  It was run against lsockemud, which reads
the argument as the kernel does.

**urf.**  lsockemud reads a `long`, so `axparms` gets the result from it
that the same build would get from a kernel.  The test is
`axparms_passes_an_int_for_the_association_policy_where_a_long_is_read_and_is_answered_einval`
in `interop/tests/libax25/lsockemud/axparms.rs`.  The fix, a `long` in
`associate`, belongs in ax25-tools.

## T5. `axparms --forward` is never compiled in

**Where.**  ax25-tools `configure.ac`, and `forward` in
`ax25/axparms.c`.  The kernel's side is `ax25_fwd_ioctl` in
`net/ax25/ax25_dev.c`.

**The documentation.**  axparms(8), under "--forward Argument", gives
`axparms --forward <portfrom> <portto>` and says: "Any packets to be
transmitted on port portfrom will be transmitted on port portto."

**The kernel.**  The requests that the command would make,
`SIOCAX25ADDFWD` and `SIOCAX25DELFWD`, are implemented.  They take a
`struct ax25_fwd_struct`, which glibc's `<netax25/ax25.h>` declares.

**ax25-tools.**  `configure.ac` checks for the structure with
`AC_CHECK_TYPES`, which defines the macro `HAVE_STRUCT_AX25_FWD_STRUCT`
when it finds it, and it has done so since commit `a833433` (21 June
2009).  The body of `forward` is compiled only under `#ifdef
HAVE_AX25_FWD_STRUCT`, a name that nothing defines.  What is compiled
instead prints "axparms: Not compiled in with forwarding option." and
returns 0.

**Effect.**  `axparms --forward` makes no request in any build.  Because
it exits with status 0, a script that runs it cannot tell that nothing
was done.

**To reproduce.**  Run `axparms --forward <port> <port>; echo $?` with
two port names.  It prints the message and 0.

**urf.**  Nothing reaches lsockemud.  The test
`axparms_built_without_forwarding_says_so_and_asks_nothing_of_lsockemud`
in `interop/tests/libax25/lsockemud/axparms.rs` asserts what the program
prints and its status.  lsockemud does not offer the two requests in any
case, because forwarding between ports belongs to packetd's
configuration.

## T6. `ttylinkd` reads before its table of reasons when no talk daemon answers

**Where.**  ax25-tools `tcpip/ttylinkd.c`, `send_control` and its caller
in `main`.

**The source.**  `send_control` sends a request to the talk daemon and
waits `RING_WAIT` seconds, which is 30, for the reply.  When none comes
it prints "Talk server not responding after 30 seconds, aborting." and
returns -1.  The caller treats every result other than `SUCCESS` as a
refusal by the talk daemon.  It prints a result greater than
`BADCTLADDR` as a number, and uses any other as an index into
`Responses`, an array of nine strings.  The value -1 is not greater than
`BADCTLADDR`, so the caller prints `Responses[-1]`.

**Effect.**  On a machine with no talk daemon, the caller is sent
"Cannot talk to sysop, reason: " followed by whatever string the word of
memory before the array points to, if it points to one.  The behavior is
undefined, and the program may crash instead.

**To reproduce.**  Have `ax25d` start `ttylinkd` for a caller on a
machine where no talk daemon is running.  `ttylinkd` makes two requests,
so after a minute the caller receives the two "not responding" lines and
then the line above.

**urf.**  There is nothing to do, because the fault does not involve the
sockets that lsockemud provides.  The three tests in
`interop/tests/libax25/lsockemud/ttylinkd.rs`, one for each protocol,
assert the text up to "reason: " and that a line follows it.

## T7. `rsdwnlnk` writes its own messages without the octet for the Q bit

**Where.**  ax25-tools `rose/rsdwnlnk.c`.  The kernel's side is
`rose_sendmsg` in `net/rose/af_rose.c`.

**The kernel.**  When `ROSE_QBITINCL` is set on a ROSE socket,
`rose_sendmsg` takes the first octet of each message written to it as
the value of the Q bit and removes it from the data.  The packet is sent
with the Q bit set when that octet is not zero.

**rsdwnlnk.**  `rsdwnlnk` sets `ROSE_QBITINCL` on its standard input,
which is the ROSE socket that `ax25d` accepted, and its standard output
is the same socket.  Where it relays data from the AX.25 station it
writes an octet for the Q bit before the data, as the option requires.
It writes its own messages to the same socket without one: "***
Connected", "*** Connection refused", "*** No known route", "***
Connection timed out" and "ERROR: cannot connect to AX.25 callsign"
with the error's text.

**Effect.**  The kernel takes the first character of each message as the
Q bit.  That character is never zero, so the caller receives the message
without it, in a packet with the Q bit set: "** Connected" for "***
Connected".  Going by its source, an `rsuplnk` at the caller's end takes
a packet with the Q bit set to begin with the octet 0x7F and removes
that as well, so its user is sent "* Connected".

**To reproduce.**  As for T3.  The caller receives "RROR: cannot connect
to AX.25 callsign, Operation now in progress" as qualified data.  This
was not run on a kernel.  It was run against lsockemud, which treats the
first octet as the kernel does.

**urf.**  lsockemud takes the first octet of a write as the Q bit when
the option is set, so the caller receives from it what the same build
sends through a kernel.  The test is
`rsdwnlnk_at_its_alarm_reports_einprogress_as_qualified_data_less_its_first_letter`
in `interop/tests/libax25/lsockemud/user_access.rs`.  The fix, a zero
octet before each message, belongs in ax25-tools.

## Behaviors that are not defects

**A ROSE neighbor's link stays up.**  A Linux node treats a disconnected
link to a ROSE neighbor as a failed one.  It marks the neighbor as not
restarted, starts a 120-second failure timer, and refuses to switch
calls toward that neighbor until the link is up and restarted again.  It
does not bring the link up itself in order to switch a call.

This is what X.25 asks for.  X.25 says there is an out of order
condition when "the DCE has received or transmitted a DISC command"
(4.6.2), and that every call is then cleared with the cause "Out of
order" (4.6.3).  It has no provision for taking a link down while it is
idle and bringing it up again for the next call.  A node that
disconnects an idle link to save channel time is therefore outside what
the standard describes, though no clause forbids it.

packetd follows X.25 here for every ROSE neighbor, with no option.  A
ROSE neighbor is a station on a port that a ROSE route names.  packetd
establishes and restarts the link to it as soon as ROSE starts or a
route first names the neighbor, without waiting for a call, and never
disconnects that link for being idle, whatever the port's
`kill_timeout`.  When the link is lost, packetd establishes it again
once the neighbor's out-of-order period has passed (120 seconds unless
the `rose` block's `out_of_order` says otherwise), so a neighbor that
cannot be reached is not called continuously.  When the last route
naming the neighbor is removed, packetd stops trying to re-establish the
link.

**Linux's window is 7 and is not negotiated.**  X.25's default window is
2, and other values must be agreed for the interface or negotiated for
each call (4.4.1.2, 6.10, 6.12).  ROSE negotiates nothing, so the window
depends on each node's configuration.  The RATS switch takes a value
from 1 to 7 and the 1989 paper's example uses 4.  Linux uses 7
(`sysctl_rose_window_size`).  A node whose window is smaller than its
Linux neighbor's will see P(S) values outside its window and reset the
call, which is why packetd's `rose` block has a `window` setting.

**NET/ROM in practice has two additions that are not in its manual.**
NET/ROM has no standard, and the protocol chapter of its manual
(`docs/packetd/netrom1.pdf`) is the reference.  The connect request it
describes carries, after the transport header, the proposed window size
and the callsigns of the originating user and node, 15 octets in all.
Linux adds two more octets to every connect request it sends, containing
its T1 in seconds with the low octet first (`net/netrom/nr_subr.c:129`).
When it receives a request with them, it lowers its own T1 to that value
(`net/netrom/af_netrom.c:1117`).  This first addition is G8BPQ's, and
LinBPQ sends it too.

The second addition is a Reset message, opcode 7, which a node sends in
answer to a frame for a circuit that it does not know.  Xrouter and
LinBPQ send it.  Linux sends it only when `netrom_reset_circuit` is set,
which it is not by default.  Linux has code to act on a Reset, but the
code runs only for a frame whose first two transport octets are the
index and ID of one of Linux's own circuits (`nr_find_socket`).  A Reset
from Linux has zeros there, and one from LinBPQ repeats the numbers of
the frame it answers, which identify the circuit at LinBPQ's end, so in
practice neither reaches a socket.

Both additions are current practice in NET/ROM and are newer than the
manual, so neither is counted here as a defect.  packetd sends the two
octets on every connect request, takes the far end's T1 from them, and
sends and accepts Reset.  No implementation is known to refuse either,
though neither was tested against NET/ROM or TheNET firmware.

**libax25 returns two of its lists in the reverse of the file's order.**
`read_proc_ax25` and `read_proc_nr_neigh` put each line they read at the
head of the list, so the first entry returned is the last line of the
file.  `read_proc_nr_nodes` sorts its list by alias and adds an entry
for each NET/ROM port in `nrports`, with a route count of 0, a quality
of 255 and an obsolescence of 6; it needs `nr_config_load_ports` to have
been called.  None of this is wrong, but a program that compares the
library's result with the file has to allow for it.

## What was not checked

This is not a full conformance review.  The ROSE entries cover data
transfer, the link below it, and the packets a node receives in a state
that does not expect them.  Call setup facilities and the restart
procedure were not compared with the standard clause by clause.  For
NET/ROM, only the layout of the network header and of the connect
request was compared with the NET/ROM manual; its routing was not.

For libax25, only the functions that read the kernel's files and the
port files were exercised.  For ax25-tools and ax25-apps, only the
system calls and library calls that each program makes were read;
`listen`'s decoders, `ax25rtd`, `ax25mond`, `axgetput`, `axwrapper` and
`mheard` were not, and of `ttylinkd` only the code that T6 names was.
For FPAC, only the source that bears on the entries above was read:
which socket requests and options `fpad` and its node use, and how much
they read and write at a time.  FPAC's routing daemon and its other
tools were not read.  The list will grow as lsockemud's live tests and
FPAC turn up more.
