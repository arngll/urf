# A KISS mode for kissemud

**Status: approved by the owner on 2 January 2027, to be built as
written with the choices it proposes.  Not built yet.**  Issue
urf-knn.68.697.

## The problem

kissemud emulates a TNC on a pseudo-terminal in two modes: a TNC2 in
command mode, and a TNC in WA8DED host mode.  Both are for a program
that asks the TNC to run AX.25 for it.  A program that brings its own
AX.25 wants a TNC in KISS mode, which only passes frames, and kissemud
has none: its configuration refuses `mode "kiss"`.  APRS programs such
as Xastir are the first case, since APRS needs only unconnected frames
and most of them speak KISS.  The other route such a program has had,
AGWPE over TCP, is not offered and is not proposed.

The owner's experience with Xastir on Direwolf sets a requirement: when
Xastir attached, Direwolf stopped its own beacons and its IGate.  Here
a client that attaches must change nothing that packetd or aprsd does.

## What is there to build on

The packet interface already has both halves of a KISS TNC.  `Monitor`
gives every frame of a port with its octets, and `SendRaw` sends a whole
frame on a port; lsockemud's packet socket is built from the same two.
`urf::kiss` has KISS's escaping, and `kissemud/src/pty.rs` opens the
pseudo-terminal and the link that names it.  So the mode is a third
value of `mode` and a module beside `tnc2.rs` and `hostmode.rs`, with
no change to packetd.

## What it does

A port of kissemud with `mode "kiss"` is one KISS TNC on one
pseudo-terminal, attached to the one packetd port that `port` names:

```kdl
tnc_emu_port {
    pty_path "/run/kissemud/kiss0"
    port "vhf"
    mode "kiss"
}
```

Every frame that packetd receives on that port is written to the
pseudo-terminal as a KISS data frame, as a TNC in KISS mode does.  The
frames packetd itself transmits are not written, because a TNC does not
hand back what it sends.  Every data frame the program writes is sent
on the port with `SendRaw`, unchanged.

The port's `id` and `streams` keys mean nothing in this mode, since the
program has its own address and its own links, and the configuration
refuses them there.

The program shares the channel with packetd: its frames wait their turn
behind the same carrier sense and the same persistence as packetd's
own, because they leave through the same port.

## What it does not do

It gives the program no address of its own in packetd.  packetd goes on
answering for the addresses it is configured with and digipeating as it
is configured to.  A program that runs connected AX.25 through this
mode must use an address that packetd does not serve; if it uses one
that packetd does, both answer.  The document for the operator says so.

It does not stop, pause or reconfigure anything.  aprsd is a separate
client of packetd, and neither it nor packetd learns that a program has
opened the pseudo-terminal.

## The choices, as the owner decided them

On 2 January 2027 the owner took the first, second and fourth as
proposed, and the third and fifth stand as written.

1. **The KISS parameters.**  A program may send TXDELAY, persistence,
   slot time, TX tail, full duplex and SetHardware.  Here those belong
   to the port in packetd's configuration and to the modem.  Proposed:
   read them and ignore them, with one log line at debug level, so a
   program cannot retune the station's channel access.  The alternative
   is to apply them to the port, which the packet interface has no call
   for today.
2. **The port number in a KISS frame.**  Proposed: one pseudo-terminal
   is one port, frames from the program for KISS port 0 are sent and
   any other is dropped with a log line, and frames to the program
   carry port 0.  The alternative is one pseudo-terminal for several
   packetd ports, numbered in the order the configuration lists them,
   which is what a multi-port TNC does and what nothing has asked for.
3. **The command that leaves KISS mode** (`FEND 0xFF FEND`).  Proposed:
   ignored, since the mode is fixed by the configuration.
4. **TCP.**  Proposed: none.  Every mode of kissemud is a
   pseudo-terminal, and a program that needs KISS over TCP can be given
   one with `socat`.  Say so if a listener on a Unix-domain socket or a
   TCP port is wanted instead.
5. **Whether frames the program sends are shown to other monitors.**
   They are frames the port transmits, so packetd's monitor shows them
   as transmitted like any other.  Proposed: no special case.

## Tests

The unit tests state the framing: a received frame with `FEND` and
`FESC` octets in it is written escaped, a data frame from the program
is sent as the octets it carried, a parameter frame sends nothing, and
a frame split across two reads is one frame.

The live tests, in `interop`, use two packetd stations on one `ether`:
a program attached by KISS hears a UI frame the other station sends,
and a UI frame it writes is heard by the other station, octet for
octet.  One more states the requirement above: aprsd's beacon goes out
and its IGate gates while a program is attached through this mode
(urf-knn.68.695).  Xastir itself is not in the tests; whether to add it
as a peer is a separate question.
