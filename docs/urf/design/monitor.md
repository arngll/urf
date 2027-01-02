# The monitor

The monitor shows what a port hears and what it sends.  This document
describes the text for each frame, and why.  The node's `LISTEN` command,
webd's monitor page and `packetctl monitor`
([packetctl.md](../../packetd/packetctl.md)) all show the same text.

## A line

Each frame is printed on one line, with what it says indented under it:

```
14:32:07 rx vhf0  N7LEM>NJ7P via RELAY*,WIDE2-2  I s3 r5 pid=F0 len=12
    Hello, world
```

The first line holds, in order: the time of day in UTC, `rx` or `tx`,
the port by the name packetd gives it, the path, and what the control
field says.  The path is the source, `>` and the destination.  If there
are digipeaters, `via` and their addresses follow in order, separated by
commas, each marked `*` if it has repeated the frame.

The control field is printed as its name and its numbers: `I s3 r5` for
an information frame with N(S) 3 and N(R) 5, `RR r5` for a supervisory
frame, `SABM`, `UA`, `DISC`, `DM`, `UI`, `FRMR`, `XID` or `TEST` for an
unnumbered one.  A command with the poll bit set ends in `p`, and a
response with the final bit set ends in `f`.  If the frame carries
information, its protocol identifier and length follow: `pid=F0 len=12`.

A link set up by `SABME` numbers its information and supervisory frames
modulo 128, in two control octets, while a link set up by `SABM` numbers
them modulo 8, in one.  The standard gives an information or supervisory
frame nothing that says which.  packetd remembers it for each link, and
decodes the frame before it sends it to those watching, so the monitor
page's log, the heard list and each session's `LISTEN` keep no state of
their own, and a `LISTEN` begun in the middle of a link reads it
correctly.  Of a link between two other stations packetd does not know
the modulus, but Linux clears one of the reserved bits of its source
address in every frame of a modulo-128 link, and packetd reads a frame
so marked modulo 128.  It reads any other frame of such a link modulo 8
and marks it so (`modulus_known`).  The numbers of such a frame are then
a guess, and the first line ends by saying so: `RR r5 modulo 8 assumed`.

Text is printed under the line, indented four spaces, one line per line
of the text.  Any character that is not printable is shown as a dot.

A frame that packetd could not decode has no path and no control field
to print.  Its line says so and gives its length, and its first 32
octets follow in hexadecimal, 16 to a line:

```
14:32:09 rx vhf0  unreadable, 20 octets
    FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF
    FF FF FF FF
```

The address field of a frame with two digipeaters is 28 octets, so 32
octets hold the addresses, the control field and the protocol
identifier, which is the part of the frame that decoding reads.  The
length says how much more there was.

## What the information says

If the monitor knows the protocol a frame carries, it prints the decoded
information under the frame with the same indent.

**NET/ROM** (`pid=CF`) prints the network header and then the transport
operation:

```
14:32:08 rx vhf0  VK2DOT>NJ7P  UI pid=CF len=41
    NET/ROM G8BPQ>W1AW ttl 7
    connect request window 4 circuit 01:02 for KF7HVM at N7LEM
```

The operations are `connect request`, `connect ack`, `disconnect
request`, `disconnect ack`, `info`, `info ack`, `reset` and `datagram`,
each with the numbers it carries: a circuit as `circuit <index>:<id>`,
in hexadecimal, sequence numbers as `s3 r5`, a window as `window 4`.  A
`connect ack` also gives the caller's own circuit, as `yours 03:09`.  A
refused connection is `connect refused` and says `busy`.  The flags of a
transport frame are printed as the words `choke`, `nak` and `more`.

A **NODES broadcast** prints the sender's alias and one line for each
destination:

```
14:32:09 rx vhf0  N7LEM>NODES  UI pid=CF len=90
    NODES from #SEA
    VK2DOT VK2NOD via G8BPQ quality 180
```

**ROSE** (`pid=01`) prints one line: the logical channel, the kind of
packet and what matters in that kind.  A call request names the two
ends, with their callsigns if the facilities give them.  A clear, reset
or restart request gives its cause and diagnostic in decimal, and data
and interrupts give their length:

```
ROSE lci 5 call request from 3100123456 W1AW to 3100654321 N7LEM
ROSE lci 5 clear request cause 1 diagnostic 66
ROSE lci 5 data len 2
```

**IP** (`pid=CC`) and **ARP** (`pid=CD`) print one line each.  An IP
line has the addresses, the protocol above IP, the length and, for a
protocol that has them, the ports.  An ARP line has the operation, the
sender's addresses and the address asked for.  If the packet cannot be
decoded, the line says so and gives its length:

```
IP 44.88.1.1>44.88.2.2 TCP len 40 port 23>1234
ARP request 44.88.1.1 is W1AW, asking for 44.88.2.2
IP unreadable, 19 octets
```

For any other protocol identifier only the length is printed: `41
octets`.  A frame with no protocol identifier that still carries
information, such as a `TEST`, prints it as text.

An **XID** prints one line with the parameters its station offers or
agrees to: the modulus, the largest window and the longest information
field it receives, how it asks for a lost frame, its T1, its N2, and
`compression` if it can compress:

```
14:32:11 rx vhf0  N7LEM>W1AW  XID p
    modulo 128 window 32 paclen 256 reject REJ/SREJ/multi-SREJ T1 3000 ms N2 10
```

A command may offer more than one modulus or way of rejecting, and those
it offers are separated by `/`; `multi-SREJ` is an SREJ that can name
several frames, and `none` means that the XID offers none of them.  A
parameter that the XID leaves out is printed at the value AX.25 2.2 gives
it then (6.3.2), which is what the station that receives the XID goes by.
If the information cannot be decoded, the line is `XID unreadable` and
its length.

## ARNGLL frames

An ARNGLL frame has no control field and no protocol identifier.  After
the path its first line says `ARNGLL`, the length of what it carries,
and `ack requested` if it asks for an acknowledgment:

```
14:32:10 rx vhf0  N7LEM>W1AW via NJ7P (toward relay)  ARNGLL len=9 ack requested
    Hi there!
```

The destination is an address, `all` for every station, or `group` and
the group's number.  If the frame goes through a relay, `via` names it,
and the direction follows in parentheses, `toward relay` or `from
relay`, when it is known.  What the frame carries is printed as text.

## Why this shape

Every packet monitor since the 1980s prints a path as `call>call` with
digipeaters after `via`, and sequence numbers as `s` and `r`, so an
operator can read this without being taught.  The rest is ours: the
times are ISO-ish and in UTC, the direction is a word rather than a
letter, and the numbers are labeled rather than positional.  What the
frame says is indented under it rather than run together with it on one
line, which matters when a text frame holds several lines.

The decoder parses a frame into typed values and the display renders
them, so what a frame is and how it reads can be tested separately.
