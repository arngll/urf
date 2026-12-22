# Errata in Linux's AX.25, NET/ROM and ROSE, and in the programs written for them

Linux's kernel implementation of AX.25, NET/ROM and ROSE is the one
most stations ran for thirty years, and for ROSE it is the reference in
practice: most ROSE nodes on the air run it, usually under FPAC.  The
programs written for it reach it through libax25 and are, for the most
part, those of ax25-tools and ax25-apps.  urf has to interoperate with
the kernel on the air, and lsockemud has to behave as the kernel did
for the programs written against its sockets.

This document collects, in one place, the points where that software
appears to be wrong: where the kernel departs from the standard it
implements, where libax25 misreads what the kernel writes, where a
program no longer does what its manual says, or where code cannot do
what it was written to do.  Each entry says where the code is, what
the standard or the documentation says if one applies, what the
software does, what follows from it, how to see it, and what urf does
about it.

It is written to be passed on: to the people who maintain that
software, and to anyone else who has to interoperate with it.  Nothing
in an entry depends on urf except its last paragraph.

A descriptive specification of ROSE, written from the implementations
and from captures, records what the kernel does.  It cannot say which
of those behaviors are defects unless someone marks them.  That is the
second purpose of this list.

The word "appears" is deliberate.  Every kernel entry comes from
reading the kernel source beside the standard, and the steps under "To
reproduce" were written from the source.  They have since been run
against the out-of-tree modules at the commit named under Sources, in a
virtual machine whose AX.25 port is linked to packetd over AXUDP, by
the tests in `packetd/tests/linux/errata.rs` (urf-ln5.19.13).  The
kernel did what R2, R3, R4, R6, R7, R8, R9, R10, R11, R12, R13 and A1
say, and each of those entries names the test that saw it.  R1 was written
wrongly from the source and is corrected here from what the kernel did:
Linux does not give up on the link, it sends the long frame for ever.
A1's steps left out the `connect` the kernel requires.  R5 concerns the
mainline source only and was not run.  The
libax25 entries were seen: urf's tests run the
unmodified library against files that lsockemud writes in the kernel's
format, and assert what the library returns.  Of the ax25-tools
entries, T1 and T2 were seen in a trace of the system calls the built
programs make.  T3 was measured on a running kernel: a test program
and the three `_call` programs themselves, in a virtual machine with
the out-of-tree modules loaded at the commit named under Sources.

The libax25 and ax25-tools entries describe the commits named under
Sources.  Their maintainers have since corrected L1 and, in the three
`_call` programs, T3.  Each of those entries ends with a paragraph,
"Since", that says where the newest source stands.

## What urf does about them

urf's rule is that its own behavior is the correct one: what the
standard says, or what the interface's documentation promises.  Where
the kernel does otherwise and a station has to match it to
interoperate, Linux's behavior is a setting that an operator turns on,
scoped as narrowly as it can be: a neighbor declared to be a Linux
node, a range of ROSE addresses that Linux nodes serve, a call, a
socket.  Nothing in packetd, sessiond or timberwolf
follows Linux for a station that has not asked for it.

lsockemud is a special case, because serving programs written for
Linux's sockets is its whole purpose.  It reproduces the kernel's
interface as the kernel's own documentation and headers describe it.
Where the kernel has a defect behind that interface, lsockemud does the
correct thing, and reproducing the defect is a setting.

A bug in a program or in libax25 is that software's to fix.  lsockemud
and librax25 do not work around it: they give the program what the
kernel would have given it.

### Options

A workaround for an erratum is an option that the operator names for
one neighbor or, where the erratum is in ROSE, for the addresses that
begin with one prefix.  No option is on unless the operator has written it, and an option changes
nothing for stations other than those it was written for.

packetd's options are for errata on the air, and they are of two kinds.
`long-info-fields` and `segment-unnegotiated` are for errata in AX.25,
which show on the link between packetd and its neighbor.  They describe
the neighbor, and only a neighbor can have them.  `long-data-packets`,
`message-per-packet`, `nointerrupts` and `resend-after-reset` are for
errata in ROSE, which show on a call.  They describe the station at the
far end of the call, which may be the neighbor or may be several nodes
past it, so they can be given to a neighbor or to a prefix of the far
end's address.

A neighbor's options go in an `options` block under its line in its
port's block of the identity file, and `packetctl neighbor add` takes
each as `--option NAME`:

```kdl
port "vhf" {
    neighbor "KZ2Y-8" {
        options {
            long-info-fields
            segment-unnegotiated
            long-data-packets
            message-per-packet
            nointerrupts
            resend-after-reset
        }
    }
}
```

The options of an address prefix go in a block of the same shape under
a `far-end` line in the `rose` block, which refuses the two AX.25
options.  The prefix is 1 to 10 digits, and `mask=`, as on a route,
counts fewer of them:

```kdl
rose {
    far-end "2080" {
        options {
            message-per-packet
            nointerrupts
        }
    }
}
```

| Option | Set on | Entry | With the option |
|---|---|---|---|
| `long-info-fields` | neighbor | R1 | packetd accepts information fields of up to 260 octets from the neighbor |
| `segment-unnegotiated` | neighbor | R2 | packetd segments layer 3 packets longer than N1 and reassembles segments, without having negotiated either |
| `long-data-packets` | neighbor or far end | R3 | packetd accepts a ROSE DATA packet of any length, on a call of its own clients or one it switches |
| `message-per-packet` | neighbor or far end | R3, R4 | packetd sends each message of a call as one DATA packet with the M bit clear |
| `nointerrupts` | neighbor or far end | R6 | packetd originates no INTERRUPT packet on a call: it refuses a client's interrupt |
| `resend-after-reset` | neighbor or far end | R13 | after a reset of a call, packetd sends again the DATA packets that were unacknowledged, unless the far end's reset refused the packet itself |

An operator whose neighbor is a Linux node sets the ROSE options on the
neighbor, and they apply to every call that goes through it.  A Linux
node further away is better named by its address.  A `far-end` prefix
gives a range of addresses, and its options apply to every call whose
far end is in that range, whichever neighbor the call goes through.  A
call has the options of its neighbor together with those of the longest
prefix that matches the far end's address.  The options of a shorter
prefix that also matches are not added.  A prefix with a mask of 0
matches every address, so its options apply to every call whose far end
no longer prefix matches.

These options are apart from the routes, because the routes are not
always the operator's.  A program that lsockemud serves may clear every
ROSE route and add its own, and Linux's route requests have no place for
an option.  Nothing done to a route changes a far end's options, and an
`options` block under a `route` line is refused.

For a call that packetd places, the far end's address is the called
address, and for one it answers it is the calling address.  A call that
packetd switches has two halves, and each has the options of the
neighbor and the address at its own end.  A call keeps
the options it began with when the operator later changes them.
`message-per-packet`, `nointerrupts` and `resend-after-reset` apply only
to the calls of packetd's own clients, and change nothing in what
packetd switches through for other stations.

lsockemud's options are for errata in the kernel's socket interface
that a program, or the station it talks to, has come to depend on.
They go in an `options` block under a `neighbor` in lsockemud's
configuration, which names the far station's address:

```kdl
neighbor "KZ2Y-5" {
    options {
        drop-first-datagram-octet
    }
}
```

| Option | Entry | With the option, for this neighbor only |
|---|---|---|
| `drop-first-datagram-octet` | A1 | a datagram socket without `AX25_PIDINCL` loses the first octet of each frame from the neighbor, as the kernel lost it from every station |

This is the design, and urf-ln5.24 is the work to build it.  packetd
reads every option from the identity file, `packetctl` and packet.v1,
and acts on `long-info-fields` (R1), `segment-unnegotiated` (R2),
`long-data-packets` (R3) and, for the calls of its own clients,
`message-per-packet` (R3, R4), `nointerrupts` (R6) and
`resend-after-reset` (R13).
lsockemud reads its options from its configuration and loses a datagram
socket's first octet only for a neighbor with
`drop-first-datagram-octet` (A1), and asks for no packet length of its
own on a ROSE socket (R3).  Each entry's last paragraph says what is
true today.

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
  (`docs/packetd/AX.25.2.2-Sep_2017-1-10Sep2017.pdf`), and version 2.0,
  October 1984 (`docs/packetd/AX25V20.pdf`), where an entry names it.
- **libax25**: `unix-ax25-stack/libax25` at commit `2355f52`
  (22 September 2025, 93 commits after the tag `libax25-0.0.11`).  Each
  entry was compared with that repository at commit `a98e2af`
  (5 November 2026) and says what has changed since.
- **ax25-tools**: `unix-ax25-stack/ax25-tools` at the tag
  `ax25-tools-0.0.10-rc5`, and that repository's history.  Each entry
  was compared with the repository at commit `5b4b17b`
  (3 November 2026) and says what has changed since.
- **The C library**: glibc, for what `signal` installs (T3).
- **ROSE**: there is no ROSE standard.  Its author described it in 1989
  as "based on the CCITT X.25 Network Layer, and the ARRL AX.25 Link
  Layer" (W2VY, "The ROSE X.25 Packet Switch", 8th ARRL Computer
  Networking Conference), so ROSE entries are measured against X.25 for
  the packet layer and AX.25 for the link.  Behavior of the RATS switch
  is taken from Bernard Pidoux's descriptive specification
  (`/home/cross/reference/rose-spec/rose-spec.md`), which also reports
  a 24-hour capture from a Linux FPAC node.

The kernel, libax25, ax25-tools and FPAC were read for facts.  They are
licensed under the GPL and the LGPL, and none of their code is
reproduced here.

## Summary

| # | What the kernel does | Measured against | What urf does |
|---|---|---|---|
| R1 | ROSE sends AX.25 information fields of up to 260 octets when N1 is 256 | AX.25 6.7.2.1, 4.3.3.7 | packetd accepts 260 from a neighbor with `long-info-fields` |
| R2 | AX.25 segments without negotiating, and for ROSE into pieces longer than N1 | AX.25 6.6, C6 | packetd segments and reassembles only where an XID exchange agreed to it, or toward a neighbor with `segment-unnegotiated` |
| R3 | ROSE sends each write as one DATA packet of any length and never sets the M bit | X.25 4.3.2, 4.3.4 | packetd resets a call, its own or one it switches, for a DATA packet longer than the paclen unless the neighbor it came from, or the address of the station that sent it, has `long-data-packets`, and sends each message as one packet on a call whose neighbor or far end has `message-per-packet` |
| R4 | ROSE ignores the M bit on packets it receives | X.25 4.3.4, 4.3.5 | As R3 |
| R5 | Mainline only: ROSE drops an out-of-sequence DATA packet without resetting | X.25 4.4.1.3 | Nothing needed |
| R6 | ROSE neither confirms nor sends INTERRUPT packets | X.25 4.3.7 | packetd confirms and delivers them, sends a client's one at a time, forwards switched ones, and with `nointerrupts` on a call's neighbor or far end sends none |
| R7 | IP over the `rose0` device cannot work | its own purpose | ipgated carries IP over ROSE by RFC 1356 |
| R8 | `SIOCRSGFACILITIES` is defined and not implemented | its own header | lsockemud does not answer it either |
| R9 | ROSE does not answer a CLEAR REQUEST or a CLEAR CONFIRMATION on a channel that has no call | X.25 table C.3 | packetd confirms the CLEAR REQUEST and clears the CLEAR CONFIRMATION with diagnostic 20 |
| R10 | A CALL REQUEST on a channel that has a call replaces the call | X.25 table C.3 | packetd discards the request and clears the call both ways, diagnostic 23 in data transfer |
| R11 | A ROSE reset never says why | X.25 table C.4 | packetd resets with local procedure error and diagnostic 1 or 2 |
| R12 | ROSE ignores a packet whose type it does not know on a call that ends at a socket and on channel 0, and never sends a DIAGNOSTIC packet | X.25 tables C.1 to C.4 | packetd resets or clears with diagnostic 33, and answers a short packet or a bad format identifier with a DIAGNOSTIC packet |
| R13 | After a reset ROSE sends again every DATA packet that was unacknowledged, whatever the reset's diagnostic | X.25 4.4.3 | packetd discards them; with `resend-after-reset` on the call's neighbor or far end it sends them again unless the far end's reset refused the packet |
| A1 | An AX.25 datagram socket loses the first octet of each frame's information | its own interface | lsockemud delivers the whole field, and loses the first octet of a frame from a neighbor with `drop-first-datagram-octet` |
| L1 | libax25 reads the timers in `/proc/net/ax25` and `/proc/net/nr` as hexadecimal (corrected upstream in September 2026) | the kernel's format | lsockemud writes the files as the kernel did |
| L2 | libax25's `read_proc_ax25_route` reads a count and a time that `/proc/net/ax25_route` does not have | the kernel's format | As L1 |
| L3 | libax25's `rs_config_get_paclen` answers 128 for any name | its own header | Nothing: it reaches nothing of lsockemud's |
| T1 | `ax25d` no longer listens as a digipeater for a callsign marked with an asterisk | ax25d.conf(5) | lsockemud gives a listener with `AX25_IAMDIGI` the calls sent through it; `ax25d` never sets the option |
| T2 | `rsdwnlnk` and `rsuplnk` are built without their `AX25_IAMDIGI` and `AX25_PIDINCL` calls | their own source | As T1 |
| T3 | The `connect` timeout of `ax25_call`, `netrom_call`, `rose_call`, `rsdwnlnk` and `rsuplnk` reports an error other than the one it tests for (the three `_call` programs were changed upstream in October 2026) | their own source | librax25 returns what the kernel returned, so the programs print what they print on Linux |

Four more behaviors are listed after the entries.  They are not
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

A Linux node that switches a call sends such a frame as well.
`rose_route_frame` forwards a DATA packet from one neighbor to the
other without looking at its length, so the long frame can come from a
node none of whose own programs wrote it.  Linux does not hold what it
receives to N1 either: `net/ax25/ax25_in.c` tests only for frames that
are too short.  Two Linux nodes therefore pass these frames between
them, and the departure shows only against another implementation.

**On the air.**  A receiver that enforces N1 drops the frame and does
not acknowledge it.  Linux's T1 runs out and it polls.  The receiver
answers the poll, and its answer still names the long frame as the next
one it expects.  Linux takes an answer to its poll as proof that the
link works: it sets its retry count back to zero and sends the frame
again (`ax25_std_state4_machine`, `net/ax25/ax25_std_in.c`).  The count
never reaches N2, so Linux never gives up on the link, and the same
frame goes out after every poll for as long as both stations are up.
Frames that Linux has queued for that neighbor behind the long one go
out again with it each time, as many as the window allows, but AX.25
delivers in order and the receiver cannot take them ahead of it.  Every
call routed through the neighbor stops in that direction, and no
program is told.  One long
write by one program stalls every call on the link.

A receiver that asks for the link again when it gets such a frame, as
AX.25's state tables have it for error O, would fare no better, going
by the source: Linux answers the SABM, starts its numbers from zero and
queues the same frame again (`ax25_std_state3_machine`).  This was not
tried.

**packetd.**  packetd enforces N1 on reception.  On most links it
accepts the larger of 256 and the link's negotiated N1.  It drops
anything longer, reports error O, keeps the link, and answers each poll
with the sequence number it still expects.  Against a Linux neighbor
this produces exactly the stall above.

On a link to a neighbor with the `long-info-fields` option, packetd
accepts information fields of up to 260 octets.  Every other link keeps
the standard limit, so the departure from AX.25 is confined to the
neighbors that require it.  What packetd sends is unchanged: its I
fields are no longer than N1, and its XID still names N1 as the length
it receives.  The operator gives the option with `packetctl neighbor
add NEIGHBOR PORT --option long-info-fields`, or in the neighbor's
`options` block in the port's block of the identity file that packetctl
and stationd read.  A neighbor given the option while its link is up
has the larger limit from its next link.  When packetd refuses a field
for its length, it logs a warning with the field's length, the limit,
the neighbor and the port, which shows an operator who has not given a
Linux neighbor the option why its link carries nothing.

**To reproduce.**  On a Linux node with a ROSE neighbor, open a ROSE
socket, connect it to a station behind that neighbor, and `write` 257
octets in one call.  The packet length configured for the port does
not matter, since ROSE does not use it.  A
monitor on the channel (`listen -a`) shows one I frame with PID 0x01 and
an information field of 260 octets.
`r1_without_long_info_fields_packetd_refuses_the_260_octet_i_frame_and_linux_sends_it_for_ever`
saw the frame, packetd's refusal and Linux's poll, packetd's answer and
the same frame again, well past N2, with T1 set to 1 s and N2 to 3.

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

AX.25 version 2.0 has no segmenter and does not forbid one.  It says
nothing about a data unit longer than one frame.  What it does say is
that "the I field can be up to 256 octets long" (2.2.5), that "the
maximum number of octets allowed in the I field will be 256" (2.4.7.3),
and that a station answers a longer one with FRMR (2.3.4.3.3,
condition 2).  PID 0x08 is not assigned in version 2.0.  It is one of
the values "reserved at this time for future level 3 protocols", whose
assignment "is up to amateur agreement" (2.2.4).

**Linux.**  `ax25_output` (`net/ax25/ax25_out.c`) cuts up anything
longer than the packet length it is given.  Data whose PID is plain
text (0xF0) is cut into ordinary I frames.  Data with any other PID is
sent as segments under PID 0x08.  Linux does this on every link.  It
implements AX.25 version 2.0 and does not use XID, so nothing has been
negotiated.

The segment size is taken from the packet length, and ROSE passes 260
(R1).  A ROSE packet longer than 260 octets is therefore cut, with its
PID octet in front of it, into pieces of 258 octets, and each piece is
sent after a one-octet segment header.  The first segment carries the
PID 0x01 and 257 octets of the packet, each one after it 258 octets,
and the last whatever remains.  The information field of every segment
but the last is 259 octets, three more than the default N1.

The scheme itself is older than AX.25 version 2.2 and comes from KA9Q
NOS.  Measured against version 2.0, which is what Linux implements,
segmenting is an agreement among implementations about a reserved PID,
which that version allows, and each segment is an ordinary I frame.
Measured against version 2.2, a station may not segment toward a peer
that has not agreed to it.  The segment length is a departure under
either version, because both limit the information field to 256
octets.

**On the air.**  A station with no reassembler receives I frames under
a PID that it has no use for.  Version 2.0 does not say what a station
does with those, and one that discards them loses the packet without a
word to either end.  A station with a reassembler that enforces N1
rejects the segments, with the result described in R1.

**packetd.**  packetd segments and reassembles only on a link that has
agreed to it, one whose XID exchange was completed in either direction
(6.3.2, 6.6).  On a link made with SABM, or with SABME and no XID, text
goes in plain I frames, a client's write longer than N1 is refused, a
layer 3 packet longer than N1 is not sent, and an I frame with PID 0x08
is not reassembled but handled as one whose PID nothing takes.

With the `segment-unnegotiated` option on a neighbor, packetd segments
its own layer 3 traffic and a client's packets on that neighbor's links,
and reassembles segments from it, as Linux does, because the
alternative is to cut one ROSE or NET/ROM packet into several I frames
that the far end reads as several packets.  The segment length on
reception falls under the limit in R1.

**To reproduce.**  As for R1, but `write` 700 octets.  The monitor shows
three I frames with PID 0x08, the first two with information fields of
259 octets.  The test
`r2_r3_700_octets_go_as_three_segments_of_one_703_octet_packet_that_packetd_takes_with_the_options`
saw these three frames, the third of 189 octets.  The link under them
was one that packetd made with SABME after Linux had refused its XID
with DM, which the tests in `packetd/tests/linux/rose.rs` assert.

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
(table C.4; annex E lists the code).

A message longer than one packet is sent as a sequence of full packets
with the M bit set, ended by a packet with the M bit clear (4.3.4,
4.3.5).  X.25 does not oblige a sender to use the M bit: the clause is
for one that "wishes to indicate a sequence of more than one packet".
The departure in this entry is therefore the length of the packet, and
the missing M bit is what follows from never dividing a write.

ROSE has no facility in which two nodes negotiate a packet length, and
neither its author's paper nor the descriptive specification states a
limit.  This document takes the limit to be what fits one I frame: with
N1 at 256 and a three-octet header, 253 octets of user data.  That is
not one of X.25's lengths, but it is the length at which the kernel's
own uncompiled code divides a write (below).

**Linux.**  `rose_sendmsg` (`net/rose/af_rose.c`) accepts a write of up
to 65,535 octets and sends it as a single DATA packet with the M bit
clear.  That is sixteen times the largest packet X.25 allows.

The kernel does contain code that splits a write into packets of 253
octets (256 less the header) and sets the M bit on all but the last.
It sits under `#ifdef M_BIT`.  Nothing defines `M_BIT`; the header
defines the bit as `ROSE_M_BIT`.  That code is not compiled, and has
not been in any kernel since the history in git begins, in 2005.
The kernel also defines a "maximum packet size" of 251
(`ROSE_MAX_PACKET_SIZE`), but uses it only to set the MTU of the
`rose0` device.

**On the air.**  A 700-octet write becomes one 703-octet ROSE packet.
AX.25 carries it as three segments (R2).  A receiver that holds to
any agreed packet length must reset the call.  Bernard Pidoux's capture
shows why this is rarely seen: FPAC and the common applications write
at most 250 octets at a time.  FPAC's source agrees for its own
programs, which read and write at most 251 octets at a time
(`ROSE_MTU`), but not for a user's link: `fpad` writes each I frame it
reads from a user's AX.25 link to the ROSE call as one DATA packet, so
a user who sends 256 octets in a frame makes a 256-octet DATA packet,
and a frame whose PID is not text makes one two octets longer.

**packetd.**  On reception packetd holds a call of its own clients to
the call's paclen, which is the packet size in force since ROSE
negotiates none: a longer DATA packet resets the call with cause local
procedure error and diagnostic 39, and is not delivered.  On a call
whose neighbor or far end has the `long-data-packets` option, packetd
accepts a DATA packet of any length and delivers it whole.  A call
packetd switches between two neighbors is held to the `rose` block's
paclen once it has been accepted.  A longer DATA packet from either
side is not forwarded, and packetd resets both halves of the call with
diagnostic 39: the half it came from with local procedure error, the
other with remote procedure error.  Each half is judged by the station
at its own far end.  Where the neighbor on that half has the
`long-data-packets` option, or that station's address has it, a DATA packet of any length from that half is forwarded as it
came.

On sending, packetd follows X.25 by default: it splits a message into
packets of the call's paclen, 253 octets unless the `rose` block or the
call says otherwise, with the M bit set on all but the last.  A Linux
program would read those as separate messages (R4).  On a call of
packetd's own clients whose neighbor or far end has the
`message-per-packet` option, packetd sends each message as one DATA
packet with the M bit clear, whatever its length, and the call reports
as its largest packet the most one DATA packet carries on the link, so
a longer write is refused.  A client can still raise the call's
`paclen` option to the same end on any call.  lsockemud sets no paclen
of its own on a ROSE socket, so a program it serves has its writes
divided at the call's paclen unless the call's neighbor or far end
has `message-per-packet`.

**To reproduce.**  As for R2.  Reassemble the three segments: they hold
one ROSE DATA packet of 703 octets whose M bit is clear.  The test
named under R2 reassembles them and finds that packet.

## R4. The M bit is ignored on reception

**Where.**  `net/rose/rose_subr.c:201`, `rose_decode`, and
`net/rose/rose_in.c:112`, `rose_state3_machine`.

**The standard.**  "When transmitted by a source DTE, a complete packet
sequence is always delivered to the destination DTE as a single
complete packet sequence" (4.3.5).  The M bit is what marks such a
sequence: set in a full DATA packet, "it indicates that more data is to
follow" (4.3.4).  X.25 specifies the network's side of the interface
and gives only "a minimum set of requirements" for a DTE, so it does
not say in so many words what a receiver hands to its user.  This
document reads the two clauses together: a receiver that gives its user
one packet at a time has not delivered the sequence as one.

**Linux.**  `rose_decode` (`net/rose/rose_subr.c`) reads the M bit from
each DATA packet and passes it to the state machine.
`rose_state3_machine` (`net/rose/rose_in.c`) takes it as a parameter
and never uses it.  Each DATA packet is queued on the socket as one
record.  A ROSE socket is `SOCK_SEQPACKET`, so each `read` returns one
packet.  Nothing that a program can read tells it the M bit, since
`rose_recvmsg` removes the packet's header and no socket option reports
the bit, so a program cannot put the message together itself.

Calls that Linux switches between two neighbors are not affected.  The
kernel forwards those packets unchanged, M bit included.

**On the air.**  A message that a conforming sender split into three
packets arrives at a Linux program as three messages.  A program that
treats the socket as a stream of bytes does not notice.  A program that
depends on record boundaries does.

**packetd.**  The accommodation is the one in R3: with the
`message-per-packet` option on the neighbor that a call goes through or
on a prefix of the far end's address, packetd sends each message as one
packet, for the Linux program at the far end.  packetd itself honors the
M bit on reception and delivers a complete packet sequence as one
message.

**To reproduce.**  From a station that follows X.25, send a Linux
program two DATA packets on one call: 253 octets with the M bit set,
then 10 octets with it clear.  The program's first `read` returns 253
octets and its second returns 10, where one message of 263 was sent.
The test
`r3_r4_without_message_per_packet_packetd_splits_263_octets_and_linux_reads_253_then_10`
saw this, with packetd as the station that follows X.25, and
`r3_r4_with_message_per_packet_on_the_far_end_alone_linux_reads_263_octets_whole`
saw the program read the whole message when the option is on a prefix of
its address alone.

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
call stuck.  Linux's no-activity timeout is off by default, so nothing
in ROSE ends the call unless the operator has set the
`no_activity_timeout` sysctl or the program has set `ROSE_IDLE`.
Otherwise the call stays until a program or a person clears it, or the
AX.25 link under it fails.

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
and does nothing else.  The line reads the same for every type that
`rose_decode` does not recognize, so the log does not say that an
INTERRUPT arrived.  Linux never originates an INTERRUPT.  A Linux node
that switches a call forwards both packet types like any other packet
(`rose_route_frame`), so this entry concerns a call that ends at a
Linux program.  The RATS switch handles both.

**On the air.**  A station that sends an INTERRUPT to a Linux program
never gets its confirmation, and so may never send another.

**packetd.**  packetd carries INTERRUPT as X.25 describes it.  When
one arrives for a call of its own in the data transfer state, packetd
confirms it at once and gives the data to the client.  It sends one
when a client asks, outside the window and the flow control of DATA
packets, and holds the client's next until the first is confirmed.  An
INTERRUPT CONFIRMATION that confirms nothing packetd sent resets the
call with cause local procedure error and diagnostic 43, as table C.4
says.  A reset discards the interrupt that is out and those waiting,
and while packetd's own reset awaits its confirmation it discards both
packet types.  Annex D gives the interrupt no time limit, so packetd
runs none.  When it is switching a call between two other stations,
it always forwards both packet types and leaves them to the stations
at the ends.

With the `nointerrupts` option on a call's neighbor or far end, packetd
originates no INTERRUPT on the call: it refuses the
client's interrupt, since no confirmation would come back.  The option
changes nothing else.  An INTERRUPT that arrives for one of packetd's
clients is confirmed and delivered with or without it, and a switched
one is forwarded.  lsockemud never asks for an interrupt, since Linux's
ROSE sockets have none, and drops one that packetd delivers to it.

**To reproduce.**  Send an INTERRUPT packet (type 0x23) on an
established call to a Linux program.  No INTERRUPT CONFIRMATION comes
back, and the kernel log gains a line reading "ROSE: unknown FD in state
3".  The test
`r6_linux_does_not_confirm_an_interrupt_and_packetd_confirms_it_and_gives_its_data_to_the_client`
saw this: the next packet back was the RR for a DATA packet sent after
the INTERRUPT, and the program read only that packet's data.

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
by one for each datagram, and nothing appears on the channel.  The test
`r7_three_pings_through_rose0_count_as_transmitted_and_none_reaches_the_channel`
saw the count rise by three for three pings to an address in the
prefix given to `rose0`, which the kernel routes there, and nothing
from the guest on the channel before a beacon sent after them.

**urf.**  ipgated carries IP over ROSE as RFC 1356 describes: a call
whose user data begins with 0xCC, and each datagram as a complete
packet sequence on that call.  It does not try to match the kernel,
since there is nothing working to match.

## R8. `SIOCRSGFACILITIES` is defined and not implemented

**Where.**  `include/uapi/linux/rose.h:33` defines the request.
`rose_ioctl` (`net/rose/af_rose.c:1578`) has no case for it.

**Linux.**  A program that issues the request gets the error the
kernel returns for any request it does not know.  FPAC issues it, in
`fpad` (`pad/fpad.c`) and in its node's gateway (`node/gateway.c`),
after a call has been cleared.  It wants the callsign and address of
the node where the call failed, `fail_call` and `fail_addr` of
`struct rose_facilities_struct`, which the kernel fills in when it
parses a facilities field (`net/rose/rose_subr.c:298`), and adds them
to the "Disconnected from" line it shows the user.  When the request
fails FPAC shows the line without them, so on Linux that line never
names the failing node.

**To reproduce.**  Call `ioctl(s, SIOCRSGFACILITIES, &facilities)` on
any ROSE socket.  It fails.  The test
`r8_siocrsgfacilities_fails_on_a_rose_socket` saw it fail with
`ENOTTY`.

**urf.**  lsockemud refuses it as well.  A program reads the far end's
address and digipeaters with `getpeername` and the near end's with
`getsockname`.

## R9. A clear for a channel with no call is not answered

**Where.**  `net/rose/rose_route.c:1011`, `rose_unknown_lci`.  In
mainline, `net/rose/rose_route.c:1019`.

**The standard.**  Table C.3 of X.25 says what a node does with each
packet in each state of a channel.  On a channel that is ready (state
p1), a CLEAR REQUEST is normal: the node confirms it.  A CLEAR
CONFIRMATION there is an error, and the node answers with a CLEAR
INDICATION whose cause is "Local procedure error" and whose diagnostic
is 20, "packet type invalid for state p1".

**Linux.**  `rose_unknown_lci` handles a packet that arrives on a
channel that no socket and no switched call is using.  It answers every
type with a CLEAR REQUEST (local procedure error, diagnostic 36) except
the two clears, which it drops.  Mainline, as it is configured by
default, drops every packet on such a channel, whatever its type, and
answers none.  Mainline with the `routing_control` sysctl set to 0 does
the opposite: it answers every packet on such a channel with a CLEAR
REQUEST whose cause is "not obtainable", a CLEAR REQUEST and a CLEAR
CONFIRMATION included.

The silence of the maintained tree toward a CLEAR REQUEST is
deliberate.  That tree confirmed such a request from 20 November 2026
(commit `7d6fb7e`) until 2 December (commit `841cdb9`).  It stopped
because a mainline neighbor with `routing_control` at 0 answered each
confirmation with another CLEAR REQUEST, and the two nodes exchanged
clears and confirmations without end, as fast as the link carried
them.  The comment above `rose_unknown_lci` says that X.25 would
confirm, and why the code does not.

**On the air.**  A node clears a call that Linux no longer has, for
example the half of a switched call that mainline removed without
sending anything (R10), or a call that Linux stopped clearing when its
own timer ran out.  The node gets no CLEAR CONFIRMATION, so it holds
the channel in the clearing state until its timer runs out, 180 seconds
with the usual T3.  A channel held this way cannot take a new call.

**packetd.**  On a channel with no call packetd follows table C.3,
state p1, for every neighbor.  It confirms a CLEAR REQUEST, and answers
a CLEAR CONFIRMATION, or any other packet but a CALL REQUEST, with a
CLEAR REQUEST whose cause is local procedure error and whose diagnostic
is 20, holding the channel until that clear is confirmed.  There is no
option.  Against a neighbor that runs the maintained tree, or mainline
as it is configured by default, the only cost is that the clear packetd
sends for a stray confirmation is itself never confirmed.  A mainline
neighbor with `routing_control` at 0 would answer packetd's
confirmation of a stray CLEAR REQUEST with another CLEAR REQUEST, and
the exchange that made the maintained tree stop confirming would then
run between that neighbor and packetd.  This was not tried, and
urf-ln5.24.18 records it.

**To reproduce.**  Send a CLEAR REQUEST to a Linux node on a channel
that has no call.  Nothing comes back.  The test
`r9_linux_answers_no_clear_on_a_channel_with_no_call_and_packetd_answers_as_table_c3_has_it`
saw nothing come back for a CLEAR REQUEST and then a CLEAR CONFIRMATION,
each on a channel with no call, and a CLEAR REQUEST with local procedure
error and diagnostic 36 for the DATA packet that followed them on a
third.

## R10. A CALL REQUEST on a channel that has a call replaces the call

**Where.**  `net/rose/rose_route.c:1094` for a call that ends at a
socket, and line 1165 for a call switched through.

**The standard.**  In table C.3 a CALL REQUEST on a channel in the data
transfer state (p4) is an error.  The node discards it and sends a
CLEAR INDICATION with the cause "Local procedure error" and diagnostic
23, "packet type invalid for state p4".  That ends the call that was on
the channel, and tells both ends of it.

**Linux.**  When a CALL REQUEST arrives on a channel whose call ends at
a socket, `rose_route_frame` closes the socket's call without sending
anything and then treats the request as a new call.  The program's call
ends, and the cause recorded for it is "network congestion".  When the
channel carries a switched call, Linux clears the other half of that
call with the same cause and gives the channel to the new call.
Mainline removes the switched call's route without clearing the other
half, so the station at the far end of it is not told.

**On the air.**  This lets a neighbor that has lost track of its
channels place a call anyway, at the cost of a call that was working.
A CALL REQUEST that reaches the wrong channel through a fault ends
someone else's call, and in mainline leaves the other half of that call
open.  The station at the far end is not told, and what it sends on
that channel afterward is dropped without an answer.  No timer ends
the call: X.25 has none for the data transfer state, and Linux's
no-activity timeout is off by default.  The call stays until the
program there closes it, whose CLEAR REQUEST goes unanswered so that T3
frees the call 180 seconds later, or until the link fails or the
channel is used for another call.

**packetd.**  packetd follows table C.3 for every neighbor.  It
discards a CALL REQUEST that arrives on a channel that has a call, and
clears that call: toward the neighbor that sent the request with the
cause local procedure error, and toward the other end of the call, a
client of packetd's or the other half of a call it is switching, with
the cause remote procedure error.  The diagnostic is the table's for
the state the channel is in: 23 in data transfer, 21 while a call the
neighbor placed is not yet accepted, and 25 while the neighbor's own
CLEAR REQUEST awaits its confirmation.  A CALL REQUEST on a channel
whose call packetd is clearing is discarded, as table C.3 has it in
state p7.  One on a channel where packetd's own CALL REQUEST awaits an
answer is a call collision (state p3, which the table takes as normal),
and packetd gives up its own call there and takes the neighbor's, as it
did before.  There is no option, because a Linux program whose call is
cleared calls again, and by then the channel is free.

**To reproduce.**  With a call up between a Linux program and a station
behind a neighbor, send from that neighbor a CALL REQUEST on the call's
channel.  No CLEAR INDICATION comes back, and the program's call ends.
The test
`r10_a_call_request_on_a_channel_with_a_call_replaces_the_call_in_linux_and_clears_it_in_packetd`
saw this with the second CALL REQUEST addressed to another listening
program: the answer was CALL ACCEPTED on the same channel, the first
program's next `read` failed with `ENOTCONN`, and `SIOCRSGCAUSE` gave it
cause 0x05, network congestion, and diagnostic 0.

## R11. A reset never says why

**Where.**  `net/rose/rose_subr.c:169`, in `rose_write_internal`.

**The standard.**  When a P(S) or a P(R) is not valid, the node resets
the call with diagnostic 1 or 2 respectively (table C.4, item d).  The
diagnostic is how the other end, and anyone reading a trace, learns
which number was refused: 1 says that data did not arrive in sequence,
and 2 that an acknowledgment was for something not sent.  These are
the actions of the network's side of the interface.  A DTE that resets
a call sets the cause to 0 and need not give a diagnostic (5.4.3.1,
5.4.3.2); this entry measures a Linux node as a node of the network,
which is what it is to the stations whose calls it carries.

**Linux.**  Every RESET REQUEST that Linux originates has the cause
"DTE originated" and a diagnostic of 0, "no additional information",
whatever the reason was.  The two octets are constants.  Linux
originates a reset only for a call that ends at a socket; a RESET
REQUEST on a call that it switches between two neighbors is forwarded
with the cause and diagnostic it arrived with.  Linux does not read
the cause or the diagnostic of a reset that it receives.

**On the air.**  Nothing fails.  A reset that a Linux node originates
cannot be told from one that a program asked for.

**packetd.**  packetd says why.  A reset for a P(S) that is out of
sequence or beyond the window has the cause local procedure error and
diagnostic 1, and one for a P(R) that acknowledges nothing it sent has
diagnostic 2, as table C.4 has them; a P(S) that is the one expected
but beyond the window is refused, where packetd took it before.  The
client of the call is told remote procedure error with the same
diagnostic.  There is no option, since Linux ignores both octets.

**To reproduce.**  Send a Linux program a DATA packet whose P(R)
acknowledges a packet that the program has not sent.  The RESET REQUEST
that comes back ends with the octets 00 00.  The test
`r11_for_a_p_r_that_acknowledges_nothing_linux_resets_with_diagnostic_0_and_packetd_with_2`
saw this.

## R12. On a program's call, a packet of a type Linux does not know is ignored

**Where.**  `net/rose/rose_subr.c:201`, `rose_decode`, and the default
case of each state's function in `net/rose/rose_in.c`.

**The standard.**  A packet whose type is undefined or not supported
is an error except where the node is waiting for the confirmation of
its own clear, reset or restart, where it is discarded (states p7, d3
and r3; tables C.3, C.4 and C.2).  During data transfer the node
resets the call with diagnostic 33, "unidentifiable packet" (table
C.4), and in the other call states it clears the call with the same
diagnostic (table C.3).  A packet of two octets, which names a channel
and has no type, is an error in the same states, with diagnostic 38.
A packet shorter than two octets, or one with an invalid general format
identifier, is answered with a DIAGNOSTIC packet, with diagnostic 38 or
40 (table C.1), and so is a packet of an unknown type or of two octets
on channel 0 (table C.2).  The DIAGNOSTIC packet is for "networks which
implement the diagnostic packet", so a node that never sends one has
not departed from X.25 by that alone.

**Linux.**  `rose_decode` returns its "illegal" type for anything it
does not recognize, and every state's function ignores that type.  R6
is the case of this that matters most.  Linux never sends a DIAGNOSTIC
packet.  It accepts one on channel 0 and logs it.

**On the air.**  A station that sends a type Linux does not implement
on a channel whose call ends at a Linux program, or on channel 0, gets
no answer of any kind, and has only its own timers to tell it so.  On a
channel with no call Linux answers with a CLEAR REQUEST, local
procedure error, diagnostic 36, as it does for any packet there but a
clear (R9); mainline answers nothing by default.  On a call that Linux
switches, the packet is forwarded to the next node whatever its type.

**packetd.**  packetd answers as the tables say.  A packet of a type it
does not know resets a call of its own in data transfer with local
procedure error and diagnostic 33, and clears a call in the other call
states, a switched call not yet accepted, or a channel with no call,
with the same diagnostic; a packet that names a channel and has no
type is handled alike with diagnostic 38.  A packet too short to name a
channel, one with an invalid general format identifier, and a packet
of an unknown type or without one on channel zero are answered with a
DIAGNOSTIC packet with diagnostic 38, 40 or 33, its explanation the
first three octets received.  A DATA packet with the D bit set resets
a call in data transfer with the cause incompatible destination and
diagnostic 40 (table C.4, item g).  A DIAGNOSTIC packet that arrives is
logged with its code and explanation and not answered.  On a switched
call that has been accepted, a packet of an unknown type, one without a
type and a DATA packet with the D bit each reset both halves of the
call with the same diagnostics.  There is no option, since Linux
sends no packet type that packetd would then reject and takes a
DIAGNOSTIC packet without harm.

**To reproduce.**  As for R6, with any undefined packet type.  The test
`r12_linux_ignores_a_packet_of_an_undefined_type_and_packetd_resets_the_call_with_diagnostic_33`
saw this for type 0x03, with the same line in the kernel log.

## R13. A reset sends again what was unacknowledged

**Where.**  Mainline `net/rose/rose_in.c:117`, the RESET REQUEST case
of `rose_state3_machine`, and `net/rose/rose_in.c:230`, the reset
cases of `rose_state4_machine`; both call `rose_requeue_frames`
(`net/rose/rose_subr.c:60`).

**The standard.**  "The reset procedure is used to reinitialize the
virtual call or permanent virtual circuit and in so doing removes in
each direction all data and interrupt packets which may be in the
network" (4.4.3).  Numbering starts again from zero in each direction.
Data lost to a reset is the business of the layer above, which the
reset indication's cause and diagnostic tell what happened.

**Linux.**  When a reset completes, whichever end began it,
`rose_requeue_frames` moves every DATA packet the far end has not
acknowledged from the acknowledgment queue back to the front of the
write queue, and `rose_kick` sends them again from P(S) 0.  It does so
whatever the reset's cause and diagnostic.  Linux does not read the
diagnostic of a reset it receives (R11), so a reset that a far end
sent because of that very packet, as too long (diagnostic 39), too
short (38) or of an unknown type (33), is answered by sending the
packet again.  The RATS switch also sends unacknowledged data again
after a reset (section 7.7 of the descriptive specification), so this
is the practice of ROSE and not of Linux alone.

**On the air.**  A packet the far end refuses for what it is can never
be taken.  The two ends exchange DATA and RESET REQUEST without end,
as fast as the link carries them: a 600-octet DATA packet sent to a
station that holds calls to 253 octets of data was seen to go about
once a millisecond until the far station cleared the call.  A packet
the far end did take before the reset, but had not yet acknowledged,
is delivered twice.

**packetd.**  packetd follows X.25.  A reset, whichever end began it,
discards the DATA packets that were sent and not acknowledged, and
the rest of a message whose piece it discarded, and tells the client
of the reset with its cause and diagnostic; nothing is sent again.
With the `resend-after-reset` option on its neighbor or far end, a call
sends the unacknowledged DATA packets again from P(S) 0 as
Linux does, except after a reset from the far end whose diagnostic is
39, 38 or 33, which refuses the packet itself; Linux has no such
exception.  A call packetd only switches holds no DATA of its own,
and the option changes nothing there.

**To reproduce.**  Hold a call with a Linux program and send it a DATA
packet that acknowledges more than it has sent, so that it resets the
call, while it has one DATA packet unacknowledged.  After the RESET
CONFIRMATION the program's packet comes again with P(S) 0.  The test
`r13_after_a_reset_linux_sends_again_the_data_packet_that_was_not_acknowledged`
saw this for a 10-octet packet that the program had written.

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

The kernel gives a UI frame to a datagram socket only when the frame
has PID 0xF0, every digipeater in its path has repeated it, and it is
addressed to the port's own callsign, to the callsign of a NET/ROM
device that is up, to the ROSE link callsign set with `SIOCRSSL2CALL`,
or to the port's broadcast address, and only to a socket that is bound
to that address and connected to the frame's sender (`ax25_rcv`,
`ax25_listen_mine`, `ax25_get_socket`).  A datagram socket that is not
connected receives nothing.

**To reproduce.**  Bind a `SOCK_DGRAM` AX.25 socket to the port's
callsign, `connect` it to another station, send the port's callsign a
UI frame with PID 0xF0 containing "HELLO" from that station, and
`recvfrom` it.  The program reads "ELLO"; with `AX25_PIDINCL` set it
reads "HELLO".
`a1_only_a_datagram_socket_connected_to_the_sender_gets_the_ui_frame_and_without_pidincl_loses_an_octet`
saw both, and saw a socket that was bound to the port's callsign and
not connected receive nothing, from a frame sent before the connected
socket was made and from the one that socket read.

**urf.**  lsockemud gives a datagram socket the whole information
field.  For a program written around the loss, the operator names the
station the program hears from as a `neighbor` in lsockemud's
configuration, with the `drop-first-datagram-octet` option, and a
datagram socket without `AX25_PIDINCL` then reads each frame from that
station without its first octet.

## L1. libax25 reads the kernel's timers as hexadecimal

**Where.**  libax25 `procutils.c`, `read_proc_ax25` and `read_proc_nr`.
The kernel's side is `ax25_info_show` (mainline
`net/ax25/af_ax25.c:1950`) and `nr_info_show` (mainline
`net/netrom/af_netrom.c:1283`).

**What the kernel writes.**  Each line of `/proc/net/ax25` gives, for
T1, T2, T3 and the idle timer, the time left and the configured value,
then the retry count and its limit, the round trip time, the window,
the packet length, the two queue lengths and the socket's inode
number.  All of them are written in decimal: seconds for T1, T2, T3 and
the round trip time, minutes for the idle timer.  `/proc/net/nr` writes
T1, T2, T4 and the idle timer the same way, as pairs separated by a
slash.

**libax25.**  `read_proc_ax25` converts the eight timer fields, the
round trip time and the inode number with a base of 16, and
`read_proc_nr` does the same with its eight timer fields and the inode
number.  The counts, the window and the queue lengths are read in
decimal.

**Effect.**  A value below 10 is read correctly.  Any other is read as
the hexadecimal number with the same digits: a T1 of 10 seconds is
returned as 16, a T1 of 120 as 288, and a T3 of 300 as 768.  A program
that shows or compares these fields of `struct proc_ax25` or `struct
proc_nr` is wrong for every timer of ten seconds or more, which
includes the kernel's default T1 and T3.  The inode number cannot be
matched against what `fstat` gives for the socket.

**To reproduce.**  With an AX.25 connection up whose T3 is the default
300 seconds, call `read_proc_ax25` and print the entry's `t3`.  It
prints 768.

**Since.**  `unix-ax25-stack/libax25` corrected this in commit
`c2761fa` (24 September 2026), which reads those fields in decimal.
The entry stands for every libax25 before that commit, which includes
every release.

**urf.**  lsockemud writes both files as the kernel did.  A test runs
the unmodified library, as it was before the correction, over them and
asserts the values above (`lsockemud/tests/libax25.rs`).

## L2. `read_proc_ax25_route` reads columns the file does not have

**Where.**  libax25 `procutils.c`, `read_proc_ax25_route`.  The kernel's
side is `ax25_rt_seq_show` in mainline `net/ax25/ax25_route.c`, whose
heading is at line 294.

**What the kernel writes.**  A heading, then for each route its
callsign, its device, its mode (`vc`, `dg` or `*`) and its digipeaters.

**libax25.**  `struct proc_ax25_route` has a callsign, a device, a
count `cnt` and a time `t`.  `read_proc_ax25_route` reads the third and
fourth words of each line as those two numbers, and returns the list
ordered by `t`, largest first.  The third word is the mode and the
fourth is the first digipeater, so `cnt` is always 0, and `t` is 0
unless that digipeater's callsign begins with a digit, in which case it
is the number those digits spell.  The mode and the digipeaters are
not returned at all.

**Effect.**  A program cannot learn a route's mode or path through
libax25, and the order of the list means nothing.

**To reproduce.**  Add a route with `axparms --route add` through a
digipeater whose callsign begins with a digit, such as 9A1AAA, call
`read_proc_ax25_route` and print `t`.  It prints 9.

**Since.**  Unchanged at `a98e2af`.

**urf.**  lsockemud writes the file as the kernel did, and a test
asserts what the library returns.

## L3. `rs_config_get_paclen` answers 128 for any name

**Where.**  libax25 `rsconfig.c`, `rs_config_get_paclen`; the promise is
in `netax25/rsconfig.h`.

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

**Since.**  Unchanged at `a98e2af`.

**urf.**  Nothing to do: the function reaches nothing that lsockemud
serves.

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

**The kernel.**  A connection request whose next unrepeated digipeater
is one of the station's addresses is given to a listening socket bound
to that address only if the socket has the option `AX25_IAMDIGI` set.
A listener without the option hears only calls addressed to it as the
destination, and a request sent through the address with no such
listener is dropped without an answer.  The option is declared in
glibc's `<netax25/ax25.h>` and is still in the kernel's code.

**ax25d.**  In the first version in the repository's history, `ax25d`
set `AX25_IAMDIGI` on the listening socket of an entry whose callsign
carried the asterisk, but the call was already inside a comment, with
a note that the option was gone.  Commit `514dd67` removed the comment
and the variable that recorded the asterisk, describing them as "dead
code setting the no-op socket option AX25_IAMDIGI".  Since then the
asterisk is removed from the callsign and has no other effect: the
entry listens for calls addressed to the callsign as their
destination.

**Effect.**  A user's call through the node's callsign finds no
listener.  The kernel drops it, and `rsuplnk` is never started.  The
user access that rsuplnk(8) describes cannot be configured with
ax25-tools as built.  FPAC is not affected: it listens
for these calls itself and sets the option.

**To reproduce.**  Put `[KZ2X-9* VIA vhf]` in `ax25d.conf` with an
entry that runs any program, start `ax25d` under `strace -f -e
trace=network`, and see that no `setsockopt` at level `SOL_AX25` (257)
follows the socket's creation.  From another station connect to any
callsign `via KZ2X-9`: the program is not started.

**Since.**  Unchanged at `5b4b17b`.

**urf.**  lsockemud implements the option as the kernel did, and a
listener that sets it receives the calls sent through its callsign.
`ax25d` never sets it, so under lsockemud it behaves as it does on a
kernel.  Restoring the call in `ax25d` is a change for ax25-tools.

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
version 0.0.3 onward, and nothing else defines the macros, so every
build since has left the calls out.

**The kernel.**  Without `AX25_IAMDIGI`, `ax25_connect` clears the
repeated mark of every digipeater in the address it is given.

**Effect.**  The connection request `rsdwnlnk` sends has no digipeater
marked as repeated, so it is addressed to the first digipeater in the
path, which is the distant ROSE address written as a callsign, and not
to the user.  No station answers it, and the call times out.

**To reproduce.**  Build ax25-tools and look for `HAVE_AX25_IAMDIGI` in
`config.h`: it is not there.  Run `rsdwnlnk` from `ax25d` for an
incoming ROSE call with a monitor on the channel: the SABM it sends
has no digipeater marked.

**Since.**  Unchanged at `5b4b17b`.

**urf.**  lsockemud does what the kernel did with the address it is
given, in both cases.  A test asserts the frame the unmodified
`rsdwnlnk` sends (`lsockemud/tests/user_access.rs`).

## T3. A `connect` timed out with `alarm` reports the wrong error

**Where.**  ax25-tools `user_call/ax25_call.c`, `netrom_call.c` and
`rose_call.c`, and `rose/rsdwnlnk.c` and `rose/rsuplnk.c`.  The
kernel's side is the start of `ax25_connect`, `nr_connect` and
`rose_connect`.

**The source.**  Each program sets an alarm of 30, 60 or 300 seconds,
installs an empty handler for `SIGALRM` with `signal`, and calls a
blocking `connect`.  It tests the result for `EINTR` and prints
"Connection timed out" for it.

**The C library and the kernel.**  glibc's `signal` installs a handler
that restarts system calls.  When the alarm goes off the kernel's
`connect`, which was waiting for the far station, is restarted and not
failed.  The restarted call finds the socket already connecting and
returns at once: `EINPROGRESS` from an AX.25 socket, `EALREADY` from a
NET/ROM or a ROSE socket.  A test program that does what these programs
do got exactly those results from the out-of-tree modules, and `EINTR`
from all three when it installed its handler with `sigaction` and no
`SA_RESTART`.

**Effect.**  The program still gives up when the alarm goes off, but it
never sees `EINTR`.  It reports "cannot connect" with the text of
`EINPROGRESS` or `EALREADY`, where "Connection timed out" was meant.
Installing the handler with `sigaction` and no `SA_RESTART` gives the
behavior the source expects.

**To reproduce.**  Run `ax25_call` toward a callsign that no station
answers, with T1 and N2 set so that the link takes longer than 30
seconds to fail.  After 30 seconds it prints "ERROR: cannot connect to
AX.25 callsign, Operation now in progress" and exits with status 1.
`netrom_call` and `rose_call` toward a node that does not answer print
"cannot connect to NET/ROM node, Operation already in progress" and
"cannot connect to Rose address, Operation already in progress".  These
are what the three programs printed on the kernel named above.

**Since.**  `unix-ax25-stack/ax25-tools` changed the three `_call`
programs on 13 October 2026 (commits `bd90707`, `bdf9133` and
`f604e9a`).  They set no alarm unless the new option `-T` gives a
number of seconds, and the handler now prints "Connection timed out"
and exits by itself, so the message no longer depends on what `connect`
returns.  `rsdwnlnk` and `rsuplnk` are unchanged at `5b4b17b`, and the
entry still describes them.

**urf.**  librax25 returns what the kernel returned.  While it waits
for lsockemud's answer to a blocking `connect` it keeps every signal
blocked and watches for one to become pending.  When a signal with a
handler arrives, it tells lsockemud, on the connection the request went
on, that the wait is over, and returns `EINTR` for a handler installed
without `SA_RESTART`, and for one installed with it what a second
`connect` on the socket would find, which lsockemud answers:
`EINPROGRESS` on an AX.25 socket, `EALREADY` on a NET/ROM or a ROSE
socket.  The call goes on being placed, as the kernel's did.  urf's
live tests run the three `_call` programs through librax25 toward a
station that never answers, and assert the text quoted above, the exit
status and the 30 seconds.

One thing differs while the call is still being placed.  A `write` or
`send` on the socket blocks, or fails with `EAGAIN` when the socket is
non-blocking, where the kernel fails it with `ENOTCONN`.  `poll` and
`select` agree with the kernel: the socket is not writable until the
call connects or fails.

## Behaviors that are not defects

**A ROSE neighbor's link stays up.**  A Linux node treats a
disconnected link to a ROSE neighbor as a failed one.  It marks the
neighbor as not restarted, starts a 120-second failure timer, and
refuses to switch calls toward that neighbor until the link is up and
restarted again.  It does not bring the link up itself for a call it is
switching.

This is what X.25 asks for.  X.25 says there is an out of order
condition when "the DCE has received or transmitted a DISC command"
(4.6.2), and that every call is then cleared with the cause "Out of
order" (4.6.3).  X.25 has no provision for a link that is taken down
while it is quiet and brought up again for the next call.  A node that
disconnects a quiet link to save channel time is therefore outside what
the standard describes, though no clause forbids it.

packetd follows X.25 here, for every ROSE neighbor and with no option.
A ROSE neighbor is a station on a port that a ROSE route names.
packetd places and restarts the link to it without waiting for a call,
as soon as ROSE starts or a route first names the neighbor.  It never
disconnects that link for being quiet, whatever the port's
`kill-timeout`, and when the link is lost it places it again once the
neighbor's out-of-order period has passed (120 seconds unless the `rose`
block's `out-of-order` says otherwise), so a neighbor that cannot be
reached is not called continuously.  When the last route naming the
neighbor goes, packetd stops placing the link again.

**Linux's window is 7 and is not negotiated.**  X.25's default window
is 2, and other values must be agreed for the interface or negotiated
for each call (4.4.1.2, 6.10, 6.12).  ROSE negotiates nothing, so the
window is a matter of each node's configuration.  The RATS switch
takes a value from 1 to 7 and the 1989 paper's example uses 4.  Linux
uses 7 (`sysctl_rose_window_size`).  A node whose window is smaller
than its Linux neighbor's will see P(S) values outside its window and
reset the call.  packetd's `rose` block has a `window` setting for this
reason.

**NET/ROM as it is spoken has two additions that its manual does not.**
NET/ROM has no standard, and the protocol chapter of its manual
(`docs/packetd/netrom1.pdf`) is the reference.  Its connect request
carries, after the transport header, the proposed window size and the
callsigns of the originating user and node: 15 octets.  Linux adds two
more to every connect request it sends, its T1 in seconds with the low
octet first (`net/netrom/nr_subr.c:129`), and when it receives a
request with them it lowers its own T1 to that value
(`net/netrom/af_netrom.c:1117`).  The addition is G8BPQ's, and LinBPQ
sends it too.  The second addition is a Reset message, opcode 7, which
a node sends in answer to a frame for a circuit that it does not know.
Xrouter and LinBPQ send it.  Linux sends it only when
`netrom_reset_circuit` is set, which it is not by default.  Linux has
code to act on a Reset, but it runs only for a frame whose first two
transport octets are the index and ID of one of Linux's own circuits
(`nr_find_socket`).  A Reset as Linux sends it has zeros there, and one
as LinBPQ sends it repeats the numbers of the frame it answers, which
name the circuit at LinBPQ's end, so in practice neither reaches a
socket.  Both are
the present practice of NET/ROM, which the manual predates, and neither
is counted here as a defect.  packetd sends the two octets on every
connect request, takes the far end's T1 from them, and sends and
accepts Reset.  No implementation is known to refuse either, though
neither was tested against NET/ROM or TheNET firmware.

**libax25 returns two of its lists in the reverse of the file's
order.**  `read_proc_ax25` and `read_proc_nr_neigh` put each line they
read at the head of the list, so the first entry returned is the last
line of the file.  `read_proc_nr_nodes` orders its list by alias and
adds an entry for each NET/ROM port in `nrports`, with a route count of
0, a quality of 255 and an obsolescence of 6; it needs
`nr_config_load_ports` to have been called.  None of this is wrong, but
a program that compares the library's result with the file has to know
it.

## What was not checked

This is not a full conformance review.  The ROSE entries cover data
transfer, the link below it, and the packets a node receives in a state
that does not expect them.  Call setup facilities and the restart
procedure were not compared with the standard clause by clause.  Of
NET/ROM, only the layout of the network header and of the connect
request was compared with the NET/ROM manual; its routing was not.  Of
libax25, only the functions that read the kernel's files and the port
files were exercised, and of ax25-tools and ax25-apps only the calls
each program makes were read; `listen`'s decoders, `ax25rtd`,
`ax25mond`, `axgetput`, `axwrapper`, `ttylinkd` and `mheard` were not.
Of FPAC's source only what bears on the entries above was read: which
socket requests and options `fpad` and its node use, and how much they
read and write at a time.  FPAC's routing daemon and its other tools
were not.  The list will grow as lsockemud's live tests and FPAC find
more.
