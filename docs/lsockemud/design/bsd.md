# librax25 and lsockemud on the BSDs

This is a proposal, and nothing in it is built.  It says how
[linux-sockets](linux-sockets.md) would be carried out on FreeBSD,
OpenBSD, NetBSD and DragonFly BSD, and where the result would differ
from Linux.  Every statement about one of these systems was checked with
a small C program on FreeBSD 15.2, OpenBSD 8.0, NetBSD 11.1 and
DragonFly BSD 6.4.

## What would run

On Linux, librax25 can be put under a program that is already built.
There are no such programs on the BSDs, whose C libraries have never had
`AF_AX25` or the headers that go with it.  What librax25 offers there is
that the source of a program written for Linux compiles and runs:
ax25-apps, ax25-tools, or a program of the operator's own.

The headers therefore come with the library.  Besides the `netax25`
headers that librax25 installs now, a program includes
`netax25/ax25.h`, `netrom/netrom.h`, `netrose/rose.h` and, to monitor,
`netpacket/packet.h`.  On Linux the C library supplies these.  On the
BSDs librax25 would install its own, generated from the Rust definitions
as its other headers are.

The numbers in them are Linux's wherever the system leaves them free.
`AF_AX25`, `AF_NETROM` and `AF_ROSE` are 3, 6 and 11, which the BSDs give
to protocols they no longer have: `socket` with any of the three fails on
all four systems.  `AF_PACKET` cannot be 17, because that is the BSDs'
`AF_ROUTE`.  It would be 117, above every family they define.

A `sockaddr` on a BSD begins with a length of one octet and a family of
one octet, where Linux has a family of two.  The structures in the
headers would begin as the system's do, which leaves every later field at
the offset it has on Linux.  librax25 would write the family as Linux
does before it sends an address to lsockemud, and back again in a reply,
so lsockemud reads one layout on every system.

## The socket pair

A Unix-domain `SOCK_SEQPACKET` pair exists on all four systems, and on
OpenBSD, NetBSD and DragonFly each `write` is one message, as on Linux.
Five things about it are different.

**FreeBSD joins messages.**  Its sequenced-packet sockets follow the
letter of POSIX: a record ends only where the sender gives `MSG_EOR`, and
two plain writes of 3 and 4 octets are read as 7.  A program cannot give
the flag to `write`.  On FreeBSD librax25 would therefore define
`write`, `writev` and `send` as well, and send with `MSG_EOR` on a socket
of ours.  Each write to any other descriptor would cost one
`getsockname` more.  lsockemud would give the flag on everything it
sends.

Two kinds of program do not reach librax25's `write`: one that writes
through stdio, which calls the C library's own, and one that does not
link librax25, such as a login program that `ax25d` starts.  Their writes
may be joined when they come faster than lsockemud reads them.  A
terminal session does not notice.  A protocol that gives the packet
boundaries a meaning would.

FreeBSD also keeps the rest of a message that was too long for the
reader's buffer, where Linux discards it.  For connected data that is
harmless.  For a datagram or a monitored frame, librax25 would read to
the end of the record and discard it, so that the next receive begins
with the next frame.

A datagram pair keeps boundaries on FreeBSD, but on all four systems it
has no flow control: a full one reports itself writable and `write` fails
with `ENOBUFS`.  It also gives no end of file.

**An empty message is not delivered.**  A `write` of no octets sends
nothing on any of the four.  With `MSG_EOR` three of them deliver it, but
`poll` does not report it, and FreeBSD discards it.  Packets without
data, which AX.25 allows, would therefore be passed in neither direction.

**The end of a circuit.**  On Linux lsockemud shuts its end for reading
and sends an empty message.  On the BSDs it would shut its end for
writing.  Every later read then returns nothing at once, and librax25
asks lsockemud what that means, as on Linux.  lsockemud goes on reading
its end, discards what the program still writes, and sees the end of file
when the program closes the socket.  Stream sockets would end in the same
way, without looking once a second whether a name is free.

A `write` after the end then succeeds and its data is lost, where the
kernel's failed with `EPIPE`.  Shutting the end for reading as well does
not help: OpenBSD, NetBSD and DragonFly let the program write to it all
the same.

**Credentials are not needed.**  lsockemud asks for them on Linux to tell
an empty packet from a close.  Here a read that returns nothing is always
a close.

**The buffers are smaller.**  NetBSD refuses a message of 16384 octets
and OpenBSD one of 65536 until both buffers are enlarged.  lsockemud
would set them when it makes the pair.  With 200000 octets each, all four
pass 65536.

## The name and identity of a socket

The BSDs have no abstract names and no `SO_COOKIE`.

lsockemud would bind the program's end to a path in the directory of its
service socket, such as `/var/run/lsockemud/rax25.ax25.seqpacket.1f`, and
unlink it at once.  `getsockname` and `getpeername` go on returning the
path, in a child process too, and nothing is left in the directory.

A process can bind a socket of its own to a path that looks the same, so
lsockemud does not trust the name, as it does not on Linux.  It would
know the socket by the inode number that `fstat` reports for the
descriptor it receives.  The kernel assigns it, a program cannot choose
it, binding the socket does not change it, and no two of 600 open sockets
shared one on any of the systems.

## The library's own calls

librax25 replaces `socket` and must still reach the real one.  Linux's
`syscall` is not enough: OpenBSD's C library has no such function, and
its kernel accepts system calls only from the C library.  Each system has
another way:

| System | The real `socket` |
|---|---|
| FreeBSD, DragonFly | `_socket`, a second name that the C library exports for each function |
| OpenBSD | `_thread_sys_socket`, the same |
| NetBSD | `syscall`, as on Linux |

A `socket` defined in this way was called, and reached the real one, in a
program started with `LD_PRELOAD`, in one linked with the shared library
and in one linked statically, on all four.

`kernel.rs` is the only module that makes the calls librax25 replaces.
It would keep its functions and get one implementation for each row of
the table, in a module of its own.

## The other mechanisms

| On Linux | On the BSDs |
|---|---|
| A memory file holds a datagram's address | A file made in lsockemud's directory and unlinked before it is used.  OpenBSD and DragonFly have no `memfd_create` |
| `signalfd` tells a waiting `connect` that a signal is pending | `kqueue` with `EVFILT_SIGNAL`, which reports a blocked signal.  It does not report one that was pending before, so librax25 asks `sigpending` after it makes the queue |
| `SIOCOUTQ` tells how many calls wait to be accepted | The room that `kqueue` reports for lsockemud's end, which falls by a constant for each call |
| `SO_PEERCRED` gives the peer's user | `getpeereid` |
| `AT_SECURE` says that the program is privileged | `issetugid` |
| `TIOCINQ` gives the length of the next packet | `FIONREAD`, which gives the octets of all the packets waiting |
| `TIOCOUTQ` gives the room in the send buffer | The room that `kqueue` reports |
| The `__read_chk` family | Not defined, since no BSD has it |
| `sendmmsg`, `recvmmsg` | Defined except on DragonFly, which has neither |

Two of these are weaker on DragonFly.  Its `kqueue` does not report a
signal sent to one thread, so there librax25 would also ask `sigpending`
once a second.  The room it reports does not change as calls are queued,
so `listen`'s backlog would have no effect and the limit would be the
queue's own, 512 calls.

The requests of `ioctl` that the BSDs have, such as `SIOCGIFCONF` and
`SIOCGIFFLAGS`, would have the system's numbers and layouts.  Those they
lack, such as `SIOCGIFHWADDR`, and all of AX.25's, NET/ROM's and ROSE's
own, would have Linux's, in librax25's headers.

Paths under `/proc/net` are answered by librax25 before the kernel sees
them, so they work on a system that has no `/proc`.

## What would differ from Linux

- A packet without data is neither sent nor delivered.
- A `write` after the circuit has ended succeeds.
- On FreeBSD, writes made through stdio or without librax25 may be joined.
- `TIOCINQ` counts every packet that waits.
- On DragonFly the backlog has no effect, and a signal sent to one thread
  interrupts `connect` up to a second late.
- Canceling a thread does not end a call it waits in, as with musl.

## What is not known yet

lsockemud does not build on these systems today for another reason: it
reads its configuration with `urf-config`, which links ZeroMQ through
chatd's client.  [conferences](../../chatd/design/conferences.md)
proposes how that ends.

The sources of ax25-apps and ax25-tools include headers under `linux/`
that no BSD has.  Which of those programs compile with librax25's headers
alone has not been tried.

## Questions for the owner

1. Is it enough that programs compile from source against librax25's
   headers?
2. May `AF_PACKET` have a number of its own, 117, on the BSDs?
3. Are the differences listed above acceptable?  The one that reaches
   furthest is that librax25 defines `write` on FreeBSD.
