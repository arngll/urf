# The monitor

usrv-dy2.2.  The monitor shows what a port hears and what it sends.
Its text was a port of LinBPQ's, string for string; this document says
what ubbnode prints instead, and why it is shaped this way.

## A line

One frame is one line, and what the frame says follows indented under
it:

```
14:32:07 rx 1  N7LEM>NJ7P via RELAY*  I s3 r5 pid=F0 len=12
    Hello, world
```

The first line holds, in order: the time of day, `rx` or `tx`, the
port, the path, and what the control field says.  The path is the
source, `>`, the destination, and `via` and the digipeaters in order
when there are any, each marked `*` if it has repeated the frame.

The control field reads as its name and its numbers: `I s3 r5` for an
information frame with N(S) 3 and N(R) 5, `RR r5` for a supervisory
frame, `SABM`, `UA`, `DISC`, `DM`, `UI`, `FRMR`, `XID` or `TEST` for an
unnumbered one.  A command with the poll bit set ends `p`; a response
with the final bit set ends `f`.  A frame with information says its
protocol identifier and the length of the information: `pid=F0
len=12`.

A link set up by `SABME` numbers its information and supervisory frames
modulo 128, in two control octets, and a link set up by `SABM` modulo
8, in one.  So each reader of the monitor, the monitor page's log,
the heard list, the capture to file and each session's `LISTEN`, keeps
a decoder that remembers, for each port and pair of stations, which
the link was last set up with, and reads that link's I and S frames
accordingly.  A link it has not seen set up is read modulo 8.  A
`LISTEN` begun after a modulo-128 link came up reads that link's
frames modulo 8 until it is set up again (usrv-6so.212).

Text is printed under the line, indented four spaces, one line per line
of the text.  Anything not printable is shown as a dot, so the display
stays a display.

## What the information says

A protocol the monitor knows is read and printed under the frame in the
same indent.

**NET/ROM** (`pid=CF`) prints the network header and then the transport
operation:

```
14:32:08 rx 1  VK2DOT>NJ7P  UI pid=CF len=41
    NET/ROM G8BPQ>W1AW ttl 7
    connect request window 4 circuit 01:02 for KF7HVM at N7LEM
```

The operations are `connect request`, `connect ack`, `disconnect
request`, `disconnect ack`, `info` and `info ack`, each with the
numbers it names: a circuit as `circuit <index>:<id>`, sequence numbers
as `s3 r5`, a window as `window 4`.  A refused connection says `busy`.
The flags a transport frame may set print as the words `choke`, `nak`
and `more`.

A **NODES broadcast** prints the sender's alias and one line for each
destination:

```
14:32:09 rx 1  N7LEM>NODES  UI pid=CF len=90
    NODES from #SEA
    VK2DOT VK2NOD via G8BPQ quality 180 obsolescence 5
```

**IP** (`pid=CC`) and **ARP** (`pid=CD`) print one line each: the
addresses, the protocol above IP where it is known, and the length.

**XID** prints the parameters the frame negotiates as words, such as
`modulo 128 window 7 paclen 256`.

Anything else prints as its length alone: `41 octets`.

## Why this shape

Every packet monitor since the 1980s prints a path as `call>call` with
digipeaters after `via`, and sequence numbers as `s` and `r`, so an
operator reads this without being taught.  The rest is ours: the times
are ISO-ish and local, the direction is a word rather than a letter,
the numbers are labeled rather than positional, and what the frame
says is indented under it rather than run together on one line, which
matters when a text frame holds several lines.

The decoder parses into typed values and the display renders them, so
the two can be tested apart: what a frame is, and how it reads.
