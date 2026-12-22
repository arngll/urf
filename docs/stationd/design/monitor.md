# The monitor

The monitor shows what a port hears and what it sends.  This document
describes the text that ubbnode prints for each frame, and why.

## A line

Each frame is printed on one line, with what it says indented under it:

```
14:32:07 rx 1  N7LEM>NJ7P via RELAY*  I s3 r5 pid=F0 len=12
    Hello, world
```

The first line holds, in order: the time of day, `rx` or `tx`, the
port, the path, and what the control field says.  The path is the
source, `>` and the destination.  If there are digipeaters, `via` and
their addresses follow in order, each marked `*` if it has repeated the
frame.

The control field is printed as its name and its numbers: `I s3 r5` for
an information frame with N(S) 3 and N(R) 5, `RR r5` for a supervisory
frame, `SABM`, `UA`, `DISC`, `DM`, `UI`, `FRMR`, `XID` or `TEST` for an
unnumbered one.  A command with the poll bit set ends in `p`, and a
response with the final bit set ends in `f`.  If the frame carries
information, its protocol identifier and length follow: `pid=F0 len=12`.

A link set up by `SABME` numbers its information and supervisory frames
modulo 128, in two control octets, while a link set up by `SABM` numbers
them modulo 8, in one.  Each reader of the monitor (the monitor page's
log, the heard list, the capture to file and each session's `LISTEN`)
therefore keeps a decoder that remembers, for each port and pair of
stations, which of the two last set up the link, and reads that link's I
and S frames accordingly.  Frames of a link it has not seen set up are
read modulo 8, so a `LISTEN` begun after a modulo-128 link came up reads
that link's frames modulo 8 until it is set up again.

Text is printed under the line, indented four spaces, one line per line
of the text.  Any character that is not printable is shown as a dot.

## What the information says

If the monitor knows the protocol a frame carries, it prints the decoded
information under the frame with the same indent.

**NET/ROM** (`pid=CF`) prints the network header and then the transport
operation:

```
14:32:08 rx 1  VK2DOT>NJ7P  UI pid=CF len=41
    NET/ROM G8BPQ>W1AW ttl 7
    connect request window 4 circuit 01:02 for KF7HVM at N7LEM
```

The operations are `connect request`, `connect ack`, `disconnect
request`, `disconnect ack`, `info` and `info ack`, each with the
numbers it carries: a circuit as `circuit <index>:<id>`, sequence
numbers as `s3 r5`, a window as `window 4`.  A refused connection says
`busy`.  The flags of a transport frame are printed as the words
`choke`, `nak` and `more`.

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

For any other protocol only the length is printed: `41 octets`.

## Why this shape

Every packet monitor since the 1980s prints a path as `call>call` with
digipeaters after `via`, and sequence numbers as `s` and `r`, so an
operator can read this without being taught.  The rest is ours: the
times are ISO-ish and local, the direction is a word rather than a
letter, and the numbers are labeled rather than positional.  What the
frame says is indented under it rather than run together with it on one
line, which matters when a text frame holds several lines.

The decoder parses a frame into typed values and the display renders
them, so what a frame is and how it reads can be tested separately.
