# Linux's AX.25 sockets without the kernel: librax25 and lsockemud

## Problem

Linux carried AX.25, NET/ROM and ROSE in the kernel and offered them
to programs as sockets: `AF_AX25`, `AF_NETROM` and `AF_ROSE`.  A
generation of software was written to that interface: the ax25-apps
and ax25-tools suites, `ax25d` and the services it starts, nodes, BBSs
and APRS programs.  The kernel code was removed in spring 2026
(`dd8d4bc28ad7`, "net: remove ax25 and amateur radio (hamradio)
subsystem"), and those programs now fail at `socket()`.

packetd is a daemon that speaks the same protocols on a station's radio
ports.  A station that runs it has them, but only through its gRPC
interface, packet.v1, which none of those programs speak.

This document describes two pieces that together give unmodified
programs written for the kernel's interface the sockets they expect,
with packetd underneath: a library, `librax25`, and a daemon,
`lsockemud`.  They support AX.25, NET/ROM and ROSE in full, both for
programs that place calls and for programs that answer them.  The test
is that `call` and `listen` from ax25-apps, built from their last
release before the removal, connect to a station and show its traffic.
Both pieces are written in Rust, and the library links with a C program.

## Prior art

Thomas Osterried (DL9SAU) solved the same problem inside `libax25`
(github.com/unix-ax25-stack; `doc/AX25-WITHOUT-KERNEL-DEVELOPER.md` in
that repository describes it).  His library defines `socket`, `bind`,
`connect` and the rest itself, so that a program linked with it calls
the library's versions.  A call that concerns an AX.25 socket is
answered by talking to a node over a Unix-domain socket, and any other
call is passed to the C library.  The file descriptor the program
holds is a real one, a Unix-domain socket, so `poll`, `select`,
`read`, `write` and `close` work on it with no help from the library:
once a call is connected the library is not on the data path.

We take that technique and nothing else.  The protocol between his
library and a node is lines of text, and we do not speak it.  His node
side offers NET/ROM in part and ROSE not at all, connects only in
blocking mode, cannot carry `AX25_PIDINCL`, and keeps a table in each
process of what its descriptors are, which a program started by
`ax25d` does not inherit and must be told through an environment
variable.  The design below avoids each of those.

`libax25` is licensed under the LGPL and this workspace under ISC, so
none of its code may be copied here.  The section "Provenance" says
what each part of this work is written from.

## What a program expects

The kernel's behavior is the specification.  Its source at the commit
before the removal (`git show 'dd8d4bc28ad7^:net/ax25/af_ax25.c'` in a
kernel tree, and likewise `net/netrom` and `net/rose`) says what each
call does with each argument and which error it returns, and the three
headers under `include/uapi/linux`
(`ax25.h`, `netrom.h`, `rose.h`) define the structures and numbers.
Where this document does not say otherwise, lsockemud does what that
code did.

A program reaches the kernel's implementation in four ways, and
unmodified programs use all four.

**Sockets.**  `AF_AX25` has three types.  `SOCK_SEQPACKET` is a
connected link.  `bind` names the local address and, in the first
digipeater slot, the address of the port to use; `connect` names the far
end and its digipeaters; `listen` and `accept` receive calls.  Each
`write` sends one packet under the socket's PID, and each `read` returns
one.  `SOCK_DGRAM` sends and receives UI frames with `sendto` and
`recvfrom`.  `SOCK_RAW` receives copies of UI frames addressed to the
bound address.  `AF_NETROM` and `AF_ROSE` have `SOCK_SEQPACKET` only.
Options are set with `setsockopt` at `SOL_AX25`, `SOL_NETROM` and
`SOL_ROSE`.  Each family also has ioctls of its own: for a link's state
and timers (`SIOCAX25GETINFO`), for ROSE's cause and deferred accept
(`SIOCRSGCAUSE`, `SIOCRSACCEPT`), and for the routing tables
(`SIOCADDRT`, `SIOCDELRT`).  Linux refuses `SOCK_STREAM` in all three
families.  lsockemud adds it, as the section "Stream sockets" describes.

**Packet sockets.**  `listen`, `ax25rtd`, `mheardd` and APRS programs
watch the channel with `socket(AF_PACKET, SOCK_PACKET,
htons(ETH_P_AX25))`, or with `ETH_P_ALL` to see what is sent as well.
Each frame arrives with the name of the interface it was heard on, and
begins with one octet of zero, the KISS data command, before the AX.25
header.  Programs that digipeat send frames the same way.

**Interfaces.**  Each AX.25 port was a network interface of type
`ARPHRD_AX25` whose hardware address was the port's AX.25 address.
NET/ROM and ROSE each had interfaces of their own (`nr0`, `rose0`),
whose hardware address was the node's callsign or the ROSE address.  To
find a station's ports, `libax25` reads `/proc/net/dev` for the names of
the interfaces, and asks each for its type and address with
`SIOCGIFHWADDR` and whether it is up with `SIOCGIFFLAGS`, on a socket of
any family.  It then matches the addresses against `axports`, `nrports`
and `rsports`.  A program that cannot find its port this way stops
before it opens a socket.

**Files under `/proc/net`.**  `call` reads `/proc/net/nr_nodes` before
every NET/ROM call, to turn an alias into a callsign and to refuse a
node the file does not list.  Without the file it reports that the
kernel has no NET/ROM.  It compares a callsign given to it with the
file's as text, so the far node has to be named as the kernel wrote it,
with its SSID, `KZ2Y-0`.  `libax25`'s `procutils` and node programs read
`ax25`, `ax25_route`, `ax25_calls`, `nr`, `nr_neigh`, `nr_nodes`,
`rose`, `rose_neigh`, `rose_nodes` and `rose_routes` there, all with
`fopen`.  The kernel's own interface to those files is `open`, and a
program may as well use that.

## Decisions

1. **The library emulates the kernel underneath `libax25`.**
   What this document describes of librax25 is the C library's
   functions.  A program may keep the `libax25` it was built with, and
   because that library is itself a program written for the kernel's
   interface, it works unmodified on top of librax25.  A second
   implementation of `libax25`'s functions would not have been enough,
   since programs make these calls directly as well.  librax25 also
   gains such an implementation, so that a station does not need
   `libax25`; it is a separate part of the library, and
   [libax25-api](libax25-api.md) describes it.

2. **A socket is one end of a pair that lsockemud makes.**  Every
   socket a program holds, from `socket()` or from `accept()`, is a
   Unix-domain socket whose other end lsockemud holds.  It is a
   `SOCK_SEQPACKET` socket, which keeps the boundary of each write, as
   the kernel's sockets did and as protocols such as FBB's compressed
   forwarding require.  Only a program that asks for `SOCK_STREAM` holds
   a Unix-domain `SOCK_STREAM` socket.

3. **A socket says what it is.**  Before lsockemud hands the program its
   end, it binds that end to a name in the abstract namespace, such as
   `@rax25/ax25/seqpacket/1f`.  The name gives the family, the type and
   the socket's cookie, the number the kernel gives each socket and
   never gives another (`SO_COOKIE`), so no two sockets share a name,
   whichever lsockemud made them.  Any process that holds the descriptor
   can call `getsockname` on it to learn that it is one of ours, and of
   which family and type.  The name stays with the socket across `fork`,
   `exec`, `dup` and being passed to another process, so librax25 keeps
   no table and no state at all.  A program started by `ax25d` on an
   accepted socket finds out who called with `getpeername` like any
   other, with nothing in its environment.

4. **A request about a socket carries the socket.**  For each call that
   the kernel must answer, librax25 opens a connection to lsockemud,
   sends one request with the socket itself attached as ancillary data
   (`SCM_RIGHTS`), reads one reply and closes the connection.  lsockemud
   finds the socket by the cookie of the descriptor it received, which
   it reads from the kernel and not from the name.  A name or a number
   alone would let one user's process act on another's socket, because
   abstract names are visible to every local user, and any process can
   bind a name of the same form to a socket of its own.  A descriptor
   can be presented only by a process that holds it, and its cookie
   cannot be chosen.  A connection per request leaves nothing behind in
   the process for a `fork` to share, or for a program that closes every
   descriptor above 2 to close by accident, and these calls are rare.
   A program may make many of these calls in a signal handler, so a
   request allocates no memory and takes no lock.  The octets the
   program gives go to lsockemud from where they are, and the data in
   the reply is read into the program's own buffer: librax25 passes
   their addresses to `sendmsg` and `recvmsg`, with a buffer of its own
   only for the fixed fields in front of them.  An address the program
   may not use therefore fails with `EFAULT`, as in the kernel's calls.
   The one exception is a `sendmsg` with sixteen or more buffers.  Its
   payload is gathered first, in memory mapped for the call, since the
   array that names the buffers has to fit on the stack, which may be a
   small alternate signal stack.  librax25 asks the kernel for the
   reply's length before it reads it, which the kernel tells without
   giving up the message, and so knows the length of data that the
   program's buffer had no room for.

5. **Connected data is the program's bytes and nothing else.**  On a
   connected socket each message is one packet in each direction, with
   no header of ours, and on a stream socket there are only the octets.
   A program that does not link librax25 at all, such as a service
   `ax25d` starts on its standard input, therefore works: it reads and
   writes its end of the socket pair directly, and reads end of file
   when the circuit ends.  librax25 defines `read` and the other
   receiving functions for one reason.  A read on the pair returns
   nothing both for an empty packet, which AX.25 allows, and for the end
   of the stream, and only lsockemud can tell them apart, because it
   holds the socket's state and error as the kernel did.  When the real
   call returns nothing on a sequenced-packet or stream socket of ours,
   the library asks lsockemud what the kernel's `recvmsg` would return
   for the socket now, and returns that: 0 when lsockemud answers that
   nothing is wrong, and otherwise -1 with the `errno` it gives.  A zero
   therefore reaches a program that links librax25 only for an empty
   packet.  The library asks only then, so a read that returns data
   costs one comparison, and a read that returns nothing on a descriptor
   that is not ours costs one `getsockname`.

6. **A datagram's addresses are sent as an attached descriptor, not in
   the payload.**  A datagram or monitored frame that lsockemud delivers
   has a descriptor attached that holds its addresses.  librax25's
   `recvfrom` and `recvmsg` read the addresses from it and close it.  A
   plain `read` or `recv` gets the payload alone, and the kernel
   discards the attachment.  The usual alternative, a header before the
   payload, would need `read` intercepted in every program, on every
   descriptor, to strip it.  A call that waits on a listening socket is
   sent in the same way, with its caller's address in an attached
   descriptor.

7. **lsockemud holds all the behavior.**  librax25 forwards each call's
   arguments as the program gave them, a `sockaddr` as its bytes, and
   returns what lsockemud answers: a result or an `errno`.  lsockemud
   decides which address forms are valid, what `bind` means and which
   option maps to which packetd setting, and these decisions are tested
   there in Rust against literal bytes.  The library is small enough to
   read in one sitting, which matters for code that runs inside other
   people's programs.

8. **Real system calls are made with `syscall(2)`, or through glibc's
   second name for the function.**  librax25 cannot call the C library's
   `socket` to pass a call through, because it has replaced it, and
   `dlsym(RTLD_NEXT)` is unavailable in a statically linked program.
   Where glibc exports the same function under a second public name,
   `__read`, `__open`, `__open64` and `__connect`, librax25 passes the
   call through that name, so that it stays the cancellation point it
   was, as `fopen` passes through `_IO_fopen`.  `libc.a` defines each in
   the same object as the plain name, so a static link works too.
   librax25 makes every other real call, and every request to lsockemud,
   with the C library's `syscall`, which sets `errno` as the wrapper
   would have.

   glibc cancels a thread by unwinding its stack from inside the call it
   waits in, so the unwinding passes through librax25's functions on the
   way to the program's.  Rust aborts the program when an unwinding
   reaches an `extern "C"` function, and allows glibc's kind to cross
   other frames only while they hold no value with a destructor.  The
   declarations of these glibc functions, and the functions of
   librax25's that lead to them, `open`, `open64`, `__open_2`,
   `__open64_2`, `fopen`, `fopen64`, `read`, `__read_chk`, `connect`,
   `axio_getc`, `axio_gets` and `axio_getline`, are therefore
   `extern "C-unwind"`.  Each has dealt with everything
   that has a destructor, such as the variable arguments of `open` and a
   descriptor lsockemud sent, before it makes the call.  rustc knows
   `open` and `read` as functions the standard library calls, and its
   lint `invalid_runtime_symbol_definitions` asks for them to be
   `extern "C"`.  The two forms are called alike and differ only in
   whether an unwinding may leave the function, which it may in glibc's
   own, so both definitions set the lint aside.  All of this holds only
   while librax25 is built with `panic = "unwind"`, the default, since
   a build with `panic = "abort"` does not let an unwinding pass.

   A handler may leave a function by `longjmp` or `siglongjmp`, and Rust
   allows that too only over frames that hold no value with a
   destructor.  A signal can arrive at any point in a function, so none
   of the functions that POSIX lets a handler interrupt and then jump
   out of, those it calls async-signal-safe, holds such a value
   anywhere.  Their descriptors are closed, and the signal mask of a
   blocking `connect` restored, by a call and not by a destructor.  Only
   the functions of libax25 hold values with destructors, and they are
   not in POSIX's list.

   The signal calls of a blocking `connect` are the exception, and go
   through the C library's own functions: `pthread_sigmask`,
   `sigpending`, `sigaction` and `signalfd`, and the functions that make
   and read a signal set, `sigemptyset`, `sigfillset`, `sigaddset`,
   `sigdelset`, `sigismember` and the one behind `SIGRTMAX`.  The C
   library reserves some signals for itself: it leaves them out of
   `sigfillset` and will not let `pthread_sigmask` block them.  A mask
   set with the system call alone would block them too.

   librax25 depends on the `libc` crate for the types, the numbers and
   the declarations of those functions, and on nothing that might itself
   call an intercepted function.  The one exception to `libc` is the
   clock a receive reads, `CLOCK_MONOTONIC`, which the library reads
   through rustix.  rustix builds with its `linux_raw` backend on each
   supported target, since nothing in the build asks for its `libc` one,
   and that backend calls the vDSO's `clock_gettime` itself, so a
   reading makes no system call and calls nothing in the C library.  To
   find the vDSO, rustix reads the auxiliary vector once, with
   `prctl(PR_GET_AUXV)` or, on a kernel before 6.4, from
   `/proc/self/auxv`.  It does so through system calls of its own, so
   nothing it does reaches a function librax25 defines.  That first
   reading may allocate memory, on a kernel before 6.4 or with an
   auxiliary vector longer than 512 octets.  The library therefore makes
   it when it is loaded rather than in the first receive, which a
   program may make in a signal handler.

9. **Linux, 64-bit.**  The interface, the abstract namespace and the
   programs are all Linux's.  The supported targets are x86-64, AArch64
   and RISC-V 64 with glibc or musl.

## The pieces

| Crate | What it is |
|---|---|
| `librax25` (library `rax25`) | A library, `librax25.so` and `librax25.a`, that defines the C library functions a program calls, for programs linked with it or started with it preloaded |
| `librax25/wire` (`rax25-wire`) | The messages librax25 and lsockemud exchange and the socket names, read from bytes and written as them; the numbers of Linux's ioctls and the layouts of their arguments, which both programs read |
| `lsockemud` | The daemon. It is a client of packet.v1 through `urf::packet`, a module of the workspace's core library, as kissemud (a TNC emulator) and ipgated (IP over packet radio) are. It depends on `urf`, `urf-protocol`, `packet-api` and `rax25-wire` and on no other program |

`rax25-wire` is a crate of its own because lsockemud cannot depend on
librax25: a program that linked the library would have its own
`socket` replaced.

## The service socket

lsockemud listens on a Unix-domain `SOCK_SEQPACKET` socket in the file
system, `/run/lsockemud/lsockemud.sock` unless its configuration says
otherwise.  librax25 finds it at that path, or at the path in the
environment variable `RAX25_SOCKET`.  librax25 ignores the variable, as
glibc's `secure_getenv` would, in a process the kernel started with
`AT_SECURE` set: one that is setuid, setgid or has file capabilities.
Such a program may hold privileges its caller lacks, and whoever starts
it could otherwise point it at a daemon of their own, which would answer
for every socket it opens.

The file's owner, group and mode are the access control.  A process that
can connect can use every callsign lsockemud's configuration allows, as
a process on a machine with the kernel's implementation could.
lsockemud sets no mode on the socket itself.  The operator decides who
may connect with the umask, which lsockemud has from stationd, and the
owner, group and mode of the socket's directory.  lsockemud reads the
peer's user id from each connection (`SO_PEERCRED`) for the two
decisions below that depend on it.

Every connection carries one exchange: a request, then a reply.  Each is
one message, laid out as `rax25-wire` defines, and the socket's own
framing delimits them.  Behind the request of a blocking `connect`
librax25 may send one more message, the interruption, which says that a
signal has ended the program's wait.  It asks for no reply of its own,
so the connection still carries one reply.  After lsockemud has replied
it keeps the connection open until librax25 closes it.  An interruption
can be on its way as the reply is sent, and a Unix-domain socket closed
with a message unread resets the connection, which librax25 would find
before the reply.

librax25 concludes that lsockemud is not running when the path names no
socket, when nothing accepts on the one it names, or when the connection
is reset or closed before the reply comes, as it is when lsockemud stops
in the middle of an exchange.  `socket()` then fails with
`EAFNOSUPPORT`, which is what it returned when the kernel had no such
family.  Any other call about one of its sockets fails with `ENOTCONN`,
as does a request about a socket the running lsockemud does not know.

## The life of a socket

**`socket(AF_AX25, SOCK_SEQPACKET, 0)`.**  librax25 sends the family,
type and protocol.  lsockemud checks them the way the kernel did, makes
a socket pair, binds one end to its name, and returns that end attached
to the reply.  librax25 sets close-on-exec and non-blocking on it if the
type asked for them, and returns it.  A family that is not ours is
passed to the kernel untouched.

**`bind`, `setsockopt`, `getsockopt`, `getsockname`, `getpeername`,
`listen`, `ioctl`.**  librax25 asks `getsockname` whether the descriptor
is one of ours.  If it is not, the call goes to the kernel.  If it is,
librax25 sends the call's arguments to lsockemud with the socket
attached, and returns the result or `errno` in the reply.

The options of `SOL_SOCKET` are the exception.  The kernel's socket
layer handled them before the protocol saw them, and the socket pair's
end has a socket layer of its own.  `setsockopt` and `getsockopt` at
that level therefore stay with the real socket, so that buffer sizes and
timeouts act on the socket the program reads and writes.  Five that
`getsockopt` reads would describe the pair instead of the program's
socket, and those are forwarded: `SO_ERROR`, `SO_TYPE`, `SO_DOMAIN`,
`SO_PROTOCOL` and `SO_ACCEPTCONN`.

**`connect` on a blocking socket.**  The request is the same, and the
reply comes when the call has connected or failed, so the program waits
in `connect` as it did.  lsockemud keeps no copy of the socket that came
with the request once it has read its cookie.  If the program closes the
socket while it waits, or dies, the call therefore ends as it does on
any other close.

A signal ends the wait as it ended the kernel's, whose `connect`
returned when a handler ran.  For a handler installed without
`SA_RESTART` it returned `EINTR`.  For one installed with it, the kernel
made the call again, and the second `connect` found the socket still
connecting and returned `EINPROGRESS` on AX.25 and `EALREADY` on NET/ROM
and ROSE.

librax25 cannot learn either thing from the call it waits in, because
the kernel restarts a `recvmsg` by itself for a handler installed that
way, and tells no one that a handler ran.  librax25 therefore blocks
every signal while it sends the request and waits for the reply.  It
waits in `ppoll` on the connection and on a `signalfd` for every signal
the program had not blocked, which it never reads and uses only to learn
that one of them is pending.  `signalfd` is specific to Linux, and
librax25 makes it in one function that another system's equivalent can
replace.  It is made before the request is sent, so that if a program
has no descriptor to spare, `connect` reports it before lsockemud has
heard of the call.

When the reply comes first, librax25 restores the program's signal mask,
any handler whose signal arrived meanwhile then runs, and `connect`
returns the reply.

When a signal comes first, librax25 finds the pending signals with
`sigpending` and each one's handler with `sigaction`.  The lowest
numbered signal that has a handler decides what `connect` returns.  In
the kernel the first signal handled decided whether the call was
restarted, and that was not always the lowest numbered: the kernel takes
a signal such as `SIGSEGV` before others, and one sent to the thread
before one sent to the process.  `sigpending` does not tell these apart,
so the result can differ from the kernel's when two signals are pending
together and only one of the handlers asks for restarts.

librax25 then sends the interruption on the connection the request went
on, and reads the reply, which lsockemud now sends at once.  When the
reply is that the call has connected or failed, `connect` returns that
outcome, as the kernel's did when the call ended before it looked for a
signal.  Otherwise the reply asks librax25 to fill the socket with
filler messages and say how many it wrote, as for a non-blocking
`connect`, so that `poll` and `select` find it unwritable until the call
connects or fails, as the kernel's was.  `connect` then returns `EINTR`
for a handler installed without `SA_RESTART`, and for one installed with
it, the `errno` with which lsockemud answers the count.  librax25
restores the mask, which runs the handlers, only once it has that return
value and has closed the `signalfd`, so a handler finds no descriptor of
librax25's open.

A pending signal may have no handler, because it is ignored or left to
its default action.  librax25 unblocks such a signal alone, so that the
kernel discards it, stops the process or ends it, and then blocks it
again and goes on waiting.

While the signals are blocked, a lsockemud that has stopped answering
would leave the program deaf to every signal but `SIGKILL` and
`SIGSTOP`.  Only the wait for the call itself may last indefinitely,
since the kernel's had no limit either, and in that wait librax25
watches for signals.  lsockemud answers every other step at once, so
librax25 waits at most five seconds for each: for lsockemud to accept
the connection and a message, for the reply to an interruption, and for
the reply to the count of filler.  When the five seconds pass, librax25
restores the program's mask and `connect` fails with `ETIMEDOUT`.  The
limit on a connection and on a message is the socket's `SO_SNDTIMEO`,
because no call can poll for room in a Unix-domain listener's backlog,
and the limit on a reply is `ppoll`'s.

If the connection closes before the reply to a `connect` is sent,
lsockemud knows that the program has stopped waiting.  It then goes on
placing the call as it does for a non-blocking `connect`.  A second
`connect` returns what the kernel returned in each state: 0 once the
call has connected, and `ECONNREFUSED` once it has failed, with the
call's error left for `getsockopt(SO_ERROR)`.

After an interruption the program still waits for a reply, which has to
come at once.  The task that serves the connection reads the
interruption while the call is placed and passes it to the socket's
task, which replies to the `connect` with the request to fill the socket
and goes on placing the call.  The count of filler is then answered with
what the kernel's second `connect` returned on a socket still
connecting, `EINPROGRESS` on AX.25 and `EALREADY` on NET/ROM and ROSE.

The interruption travels on the connection of the `connect` it
interrupts because messages on one connection arrive in order.
lsockemud serves each connection in a task of its own, so an
interruption sent on a second connection could reach the socket before
the `connect` did.  It would then be answered for a socket that was not
yet connecting, while the `connect` behind it placed a call no one
waited for.  One connection also has one reply.  If the call connects or
fails before the interruption reaches the socket, the reply already sent
is the next message librax25 reads, so the program gets the call's
outcome, and lsockemud drops the interruption.

**`connect` on a non-blocking socket.**  The program expects
`EINPROGRESS`, then to find the socket writable when the call connects,
then to read the outcome with `SO_ERROR`.  A socket pair's end is
writable from the start, so librax25 has to make it unwritable:
lsockemud stops reading its end, and librax25 writes filler messages
until the socket accepts no more, and tells lsockemud how many it wrote.
When the call connects or fails, lsockemud reads and discards exactly
that many, the socket becomes writable, and `getsockopt(SO_ERROR)`,
which librax25 forwards, gives the outcome.

The call may connect before librax25 has said how many it wrote.  After
lsockemud replies asking librax25 to fill the socket, it stops reading
its end until it receives the count, even if the call has already
connected or failed.  Otherwise it could read a filler message as a
packet.  When the count arrives, lsockemud discards that many messages
and then starts reading.

Before it places a call, for either kind of `connect`, lsockemud
discards whatever the program had already written to the socket.  The
filler is then all that the socket holds, and the count is exact.

A signal does not end a non-blocking `connect`.  The kernel's never
waited, and so never returned `EINTR`, but librax25 waits twice for
lsockemud: for the reply that asks it to fill the socket, and for the
reply to the count.  These two requests are carried through signals.
If a signal interrupts connecting, sending or waiting
for the reply, librax25 repeats that step and no earlier one, whether or
not the handler asked for restarts, so no request is made twice.  Giving
up at either wait would leave the socket unwritable, since lsockemud
reads nothing from it until the count comes.  The filler itself is sent
with `MSG_DONTWAIT`, so the kernel answers a full socket with `EAGAIN`
and never waits.  A send that failed with `EINTR` would have sent
nothing, and is made again.  Signals are not blocked in a non-blocking
`connect`, so their handlers run while it waits, and its waits have no
limit.

**Data.**  Once connected, lsockemud moves packets between the circuit
and its end of the pair, and flow control passes through in both
directions.  When the program stops reading, the pair fills, lsockemud
stops reading the circuit, and packetd holds the far end off.  When the
far end stops acknowledging, packetd stops accepting packets, lsockemud
stops reading the pair, and the program's `write` blocks or returns
`EAGAIN`.

librax25 answers the queue requests on an AX.25, NET/ROM or ROSE socket
from the program's end of the pair, and lsockemud never sees them.  The
kernel's `TIOCINQ` gave the length of the next packet in the socket's
receive queue.  librax25 returns the length of the next message waiting,
which it learns by peeking at the end with `MSG_TRUNC`, or 0 when none
waits.  The kernel's `TIOCOUTQ` gave the send buffer less what is
charged for packets not yet sent.  librax25 reads the end's `SO_SNDBUF`
and its own `TIOCOUTQ`, which counts what the program has written and
lsockemud has not read, and returns the difference, or 0 when that is
negative.

**`listen`.**  An AX.25 sequenced-packet socket that is bound, and
neither connecting nor connected, begins to listen.  `listen` on any
other AX.25 socket fails with `EOPNOTSUPP`, the only error the kernel
gave here, and so does a second `listen`.  A NET/ROM or ROSE socket
answers as the section on its family says.  The backlog is the number
given, except that a number below zero or above 4096, the kernel's
limit, becomes 4096.

**`accept`.**  A listening socket is readable when a call waits, as the
program's `poll` expects.  lsockemud answers each call when it rings,
because the kernel completed a connection before `accept` saw it.  It
makes a pair for the call, and sends one message on the listening socket
with two descriptors attached: the new socket, and a memory file that
holds the caller's address.  The payload is one octet that means
nothing, there because a stream carries no descriptor without an octet.
If the program closes the listening socket with calls still queued, the
kernel closes the descriptors in the queue, lsockemud sees its ends
closed, and the calls are disconnected.

librax25's `accept4` refuses a flag other than `SOCK_NONBLOCK` and
`SOCK_CLOEXEC` with `EINVAL` before it looks at the socket, as the
kernel did, and `accept` is `accept4` without flags.  If the socket's
name says it is neither a sequenced-packet socket nor a stream socket,
`accept` fails with `EOPNOTSUPP`.  For one that is, it asks lsockemud
whether the socket listens, with the request that
`getsockopt(SO_ACCEPTCONN)` makes, because a `recvmsg` on a connected
socket would remove a packet.  If the socket does not listen, `accept`
fails with `EINVAL`, as the kernel's did.  Otherwise it receives one
message with the real `recvmsg`, so the wait, `EAGAIN` on a non-blocking
socket and `EINTR` are the kernel's own.  The first descriptor that comes
with the message is the new socket, received close-on-exec when
`SOCK_CLOEXEC` is asked and made non-blocking when `SOCK_NONBLOCK` is.
If a message comes without one, `accept` fails with `EPROTO`.  The
caller's address is read from the second, which is then closed, and
copied out by the rule `getsockname` follows for a short buffer, or not
at all when the program passes no address.  `accept` therefore needs
room for two descriptors in the program's table while it runs.  If there
is room for only one and the program asked for the address, `accept`
fails with `EMFILE` and the call is disconnected.

lsockemud knows how many calls wait to be accepted without being told of
each `accept`.  The kernel reports how much of what lsockemud sent on
its end has not yet been received (`SIOCOUTQ`).  These messages are all
of one octet, so the kernel counts the same number of bytes against each
of them, and dividing the `SIOCOUTQ` value by that number gives the
number of calls waiting.
lsockemud learns that amount once, when it starts, by sending one such
message on a pair of its own.  A call that rings while more calls than
the backlog are waiting is refused, which is the test the kernel made.
lsockemud keeps no copy of the new socket's end once the message carries
it.  If the listening socket cannot accept the message, because it is
full or the program has closed it, the call is therefore disconnected as
soon as it is answered.

**`sendto` and `recvfrom`.**  A datagram sent to an address is a request
like `bind`, with the payload in it, so that the program gets the errors
the kernel reported for a bad address or an unbound socket.  A received
datagram arrives on the socket with its addresses attached, as decision
6 says.

**`close`.**  librax25 does not see it.  lsockemud sees its end of the
pair report that the other has closed.  If the socket has a circuit,
lsockemud disconnects it in an orderly way, after the last packet the
program wrote, and waits for the circuit to end.  If a call is still
being placed, lsockemud abandons it.  If the socket is listening, it
stops.  The endpoint, the name lsockemud has bound at packetd for the
socket, is released when no other socket holds it.

Against a station that no longer answers, the wait for the circuit to
end lasts until packetd gives up.  In that time another program may open
a file in `/proc/net` or make `SIOCAX25CTLCON`, both of which ask every
socket.  The kernel listed a socket closed on a circuit in state 2 of
its family's numbering, awaiting release or, on ROSE, awaiting clear
confirmation, with the inode 0, since no file was open on it any more.
The socket's task therefore goes on answering those two requests until
the circuit has ended, and its line says the same.  If an AX.25 or
NET/ROM socket was closed while its call was being placed, the kernel
forgot it at once, so that socket has no line while its call is given
up.  A ROSE socket closed at that point was in state 2, and so is
lsockemud's.  Any other request about a closed socket fails with
`ENOTCONN`.

While a socket is not connected, lsockemud does not read its end, except
to discard what is waiting when a call is placed.  It detects the close
from the end's readiness alone, because the kernel reports the hang-up
even when messages are waiting unread.  Once connected, it reads, and a
read that returns nothing is either the close or an empty packet, which
AX.25 allows.  lsockemud tells the two apart by what is attached to
them: it asks for the sender's credentials on its end (`SO_PASSCRED`),
so every message a program writes arrives with them, and the end of the
socket arrives with none.

**A circuit that ends.**  When the far end, packetd or `SIOCAX25CTLCON`
ends a circuit, its socket stays until the program closes it, as in the
kernel, in a state of its own with no circuit, in all three families.
The socket's task records the time the circuit ended, on
`CLOCK_MONOTONIC`, and the error the kernel's disconnect would have left
pending on the socket.  It does both before it ends the stream on the
pair, so that a receive that reads the end of the stream can never be
told that nothing is wrong.  The pending error comes from the reason
packetd gives, as the kernel's `ax25_disconnect`, `nr_disconnect` and
`rose_disconnect` were given theirs:

| packetd's reason | Pending error |
|---|---|
| AX.25 or NET/ROM: the far end disconnected, or our own disconnect finished; ROSE: a clear | none |
| AX.25: any DM while connected, or an FRMR the link could not recover from; NET/ROM: the far end reset the circuit | `ECONNRESET` |
| AX.25: N2 polls unanswered; NET/ROM: timed out; either: our disconnect unanswered; packetd's own: unanswered | `ETIMEDOUT` |
| packetd's own: idle | none, as the kernel's idle timers left none |
| packetd's own: the port went down | `ENETUNREACH` |
| packetd's own: its owner gone, or packetd stopping; packetd lost | `ENETDOWN` |
| packetd's own: abandoned, endpoint closed, aborted | `ECONNABORTED` |
| `AX25_KILL` from `SIOCAX25CTLCON` | `ENETRESET` |

Once its circuit has ended, `getsockname` gives the socket's name as
before, and `getpeername` and `connect` fail with `ENOTCONN`.  A
`sendto` on an AX.25 socket fails with `EPIPE`, and `listen` is refused
as on a connected socket.  `SO_ERROR` gives the pending error once and
clears it.  `recvmmsg` can also set the pending error, on any socket, as
the section on librax25 says.  `ax25`, `nr` and `rose` under `/proc/net`
show the socket in state 0 with no far end.

After `AX25_KILL` packetd still has the circuit to disconnect, which
against a station that no longer answers takes until it gives up.  The
socket does not wait for that.  It is in this state, with `ENETRESET`
pending, before the ioctl is answered, and its task answers the
program's requests while the disconnect goes on.  However the circuit
then ends at packetd, the program is told nothing more.  If the program
closes the socket first, its line in `ax25` goes at once, and the task
lasts until the circuit has ended.

The kernel also shut the socket for sending, so that a `write` failed
with `EPIPE`.  A receive that entered after the end failed with
`ENOTCONN`.  One already waiting when the circuit ended was woken with
the pending error, which that cleared, or with `ENOTCONN` when none was
pending (`__skb_wait_for_more_packets`).

The program writes its end of the socket pair with the kernel's own
`write`, so lsockemud shuts its own end for reading, and each `write`
fails with `EPIPE`.  lsockemud then sends one empty message.  A read
that receives it returns nothing, so librax25 sends an empty read, a
request that carries the time the read entered, as the section on
librax25 says.  lsockemud answers as the kernel would have: with the
pending error, which it then clears, when the read entered before the
circuit ended and an error is pending, and with `ENOTCONN` otherwise.
When the read removed the message rather than peeking at it, lsockemud
first sends another, so that the next read returns at once.  A program
that does not link librax25 reads end of file once, and its next read
waits.

lsockemud no longer reads its own end, but still learns from it that the
program has closed the other.  The kernel reports a hang-up when an end
is shut both ways.  An end shut for reading alone therefore reports one
only when the other end closes, since the program's close shuts
lsockemud's end both ways.  lsockemud waits for that hang-up, after the
empty message is sent, and then forgets the socket.

## Stream sockets

`socket(AF_AX25, SOCK_STREAM, pid)`, and `socket()` for `AF_NETROM` or
`AF_ROSE` with `SOCK_STREAM` and protocol 0, open a socket whose circuit
is a stream circuit, which
[stream-circuits](../../packetd/design/stream-circuits.md) describes.
The kernel refused these calls with `ESOCKTNOSUPPORT`, so this is an
addition to its interface.  No program written for Linux depends on it,
and a program that uses it does not run on the kernel's own sockets.

A stream carries octets and keeps no boundaries.  packetd decides where
each frame is cut, so several short writes may leave in one frame and a
long one in many, and a read returns whatever has arrived, up to the
length asked for.  The next read has the rest.  The program's end of the
pair is a Unix-domain stream socket, named `@rax25/ax25/stream/1f` for
example, so partial reads, `MSG_PEEK`, `MSG_WAITALL`, `poll` and the
blocking of a full `write` are the kernel's own, and librax25 adds
nothing to them.  No call flushes the stream.  packetd sends what is
less than a frame once the program has paused, as the document on stream
circuits describes.

Everything this document says of a sequenced-packet socket holds for a
stream socket too, unless this section says otherwise.  `bind`,
`connect`, `listen`, the ioctls and the names are the same.  An AX.25
stream socket takes the same protocols, and refuses the same PIDs with
`ESOCKTNOSUPPORT`.  `SO_TYPE` reads `SOCK_STREAM`.  Both `connect` and
the answer to a call ask packetd for a stream circuit, and a socket
accepted from a listening stream socket is a stream socket.  The options
the program set go with the call as on a packet socket, so `AX25_PACLEN`
limits the length of the frames that packetd cuts for this circuit.

Some of what a packet socket offers describes packets, and has no
meaning or another one on a stream:

| On a stream socket | What happens |
|---|---|
| `AX25_PIDINCL`, `ROSE_QBITINCL` | `setsockopt`, with any value, and `getsockopt` fail with `ENOPROTOOPT`, which is what a socket answers for an option it does not have. The octet these options add belongs to a packet. A stream circuit is under one PID, and qualified data that arrives on ROSE is read as data, as it is on a packet socket without the option |
| `MSG_EOR` on a send | Accepted, with no effect: POSIX defines it for the sockets that keep records |
| `MSG_TRUNC` on a receive | No effect. A buffer that is too short loses nothing, because the rest stays for the next read, and the result is the number of octets given |
| `MSG_OOB` on a send | The last octet sent with it is lost, because the kernel sets it apart and lsockemud does not read it. A stream circuit has no out-of-band data |
| `TIOCINQ` | The number of octets waiting, which is the kernel's own answer for the program's end of the pair |
| `TIOCOUTQ` | The room left in the send buffer, as on a packet socket |
| `sendto` to the peer's address on AX.25 | Writes the octets to the stream. The interface's MTU is no limit, so `EMSGSIZE` comes only from the limit on a request to lsockemud, 65536 octets |

A write of no octets does nothing.  At either end of the pair, a read
that returns nothing is therefore always the end of the stream.
lsockemud takes it as the program's close, without looking for
credentials, and librax25 asks lsockemud about it as it does for a
packet socket.

When a circuit ends, the program reads the octets that arrived before
the end and then gets the same errors as on a packet socket.  The end
itself is made differently, because a stream has no empty message to
send.  lsockemud shuts its end of the pair both ways.  Every read then
returns nothing at once, however many there are, so a program that does
not link librax25 reads end of file each time.  `poll` reports `POLLHUP`
with `POLLIN`.  A `write` fails with `EPIPE` and raises `SIGPIPE`, as it
did on the kernel's sockets.

An end shut both ways reports a hang-up from then on, so lsockemud
cannot learn from the hang-up that the program has closed its end.  It
learns that from the name of the program's end, because the kernel
releases an abstract name when the last holder of the socket bound to it
closes it.  Once a second, lsockemud tries to bind a socket of its own
to the name, and when that succeeds the program's end is closed.  An
ended stream socket may therefore keep its line under `/proc/net` for up
to a second after the program closes it.

Each filler message of a non-blocking `connect` is one octet, so the
count that librax25 gives is also the number of octets that lsockemud
discards from a stream.

The message that carries a waiting call is sent on a listening stream
socket too.  A receive never reads past an attached descriptor, so it
takes one call at most, and a payload of one octet cannot be divided by
a short buffer.  A receive therefore fails with `ENOTCONN` and gives the
call back, as on a packet socket, whatever the length of its buffer.  A
receive that asks for no octets also takes the descriptors, but leaves
the octet in the stream.  `accept` has room for 64 octets, so it reads
past any left in this way to the next call.

## librax25

librax25 defines these functions.  For a descriptor or a path that is
not lsockemud's, each makes the real call.  For one of lsockemud's, most
forward the call and return the reply, and the table says what the
others do.

| Function | For one of our sockets |
|---|---|
| `socket` | Asks lsockemud for the socket |
| `bind`, `listen`, `getsockname`, `getpeername`, `shutdown` | Forwarded |
| `setsockopt`, `getsockopt` | Forwarded, except at `SOL_SOCKET`, where only the five options above are |
| `connect` | Forwarded. On a non-blocking socket, librax25 fills the socket when lsockemud asks and forwards the count. On a blocking one it blocks signals while it waits, and when a signal with a handler interrupts the call it tells lsockemud and then fills the socket in the same way |
| `accept`, `accept4` | Asks lsockemud whether the socket listens, then reads the next accepted socket from it with the real `recvmsg` |
| `sendto`, `sendmsg`, `sendmmsg` | Forwarded when they name an address; otherwise the real call |
| `read`, `__read_chk`, `readv` | The real call. When it reads nothing on a sequenced-packet or stream socket of ours, returns lsockemud's answer to an empty read |
| `recv`, `__recv_chk` | The real `recvmsg`. When it takes a call from a listening socket of ours, gives the call back to lsockemud and fails with `ENOTCONN`. When it reads nothing, as `read` |
| `recvfrom`, `__recvfrom_chk`, `recvmsg`, `recvmmsg` | The real call, then the addresses from what was attached to the data, or from lsockemud on a connected socket. A call taken from a listening socket is given back, as `recv` gives it. When it reads nothing, as `read` |
| `ioctl` | Forwarded for the requests in its table, which also says how many bytes each carries in each direction, and on a packet socket for none. `TIOCINQ` gives the length of the next message waiting, on a socket of any family, and on a stream socket is the real call; `TIOCOUTQ` on an AX.25, NET/ROM or ROSE socket gives the room left in the send buffer; any other request outside the table is the real call. When the kernel refuses an interface request with `ENODEV`, lsockemud is asked instead, on a socket of any family. The kernel refuses an unprivileged caller's request to change an interface with `EPERM` before it looks for the interface, so lsockemud is asked about such a request when `SIOCGIFINDEX` finds no interface of the kernel's by that name. `SIOCSIFADDR` is an interface request only on an `AF_INET` socket. On an AX.25, NET/ROM or ROSE socket it fails with `EINVAL`, as do the other requests about an interface's address or metric, and on any other socket it is the real call. `SIOCGIFCONF`, on a socket of any family, gives the kernel's list and then lsockemud's interfaces |
| `open`, `open64`, `openat`, `openat64`, `__open_2`, `__open64_2`, `__openat_2`, `__openat64_2` | For a file under `/proc/net` or `/proc/sys/net` that lsockemud serves, opened for reading, returns a descriptor from lsockemud; any other path is opened for real |
| `fopen`, `fopen64` | For a file under `/proc/net` or `/proc/sys/net` that lsockemud serves, opened for reading, opens lsockemud's descriptor as a stream; any other path goes to the C library's own `fopen` |
| `if_nametoindex`, `if_indextoname` | The kernel's answer, or lsockemud's for an interface the kernel does not know |

`write`, `send`, `close`, `poll`, `select`, `dup` and `fcntl` are not
defined, because they work on the descriptor as it is.

In a program built with `_FORTIFY_SOURCE`, as distributions build them,
calls to `recvfrom`, `read` and `recv` whose length is not a constant
become calls to `__recvfrom_chk`, `__read_chk` and `__recv_chk`.  A call
to `open`, `open64`, `openat` or `openat64` whose flags are not a
constant and that gives no mode becomes a call to `__open_2`,
`__open64_2`, `__openat_2` or `__openat64_2`, which have no mode
argument.  The C library's versions end the program when the flags would
create a file; librax25's pass the call on with a mode of 0.

The receiving functions make the real `recvmsg` with room of their own
for one descriptor in place of the caller's control buffer.  They
receive the descriptor close-on-exec, so that none of lsockemud's is
left open in the program.  When a descriptor comes with the message, it
holds the address, which is copied out by the rule `getsockname` follows
for a short buffer, and it is closed whether or not the caller asked for
the address.  With `MSG_PEEK` the kernel hands over a copy of the
descriptor and leaves the message, and the copy is closed in the same
way.  When no descriptor comes and the caller asked for an address, the
socket is a connected one and the address is its peer's, which librax25
asks lsockemud for as `getpeername` does.  A socket that has no peer
gives an address of length 0, which is what the kernel gave when a
protocol named no sender.

`recvmsg` and `recvmmsg` fail with `EINVAL` when `msg_name` is not null
and `msg_namelen` is negative.  They check this before they receive, so
the message stays in the queue.  `recvfrom` reads the length of the
address only when it copies the address out, as the kernel's does, so a
negative one costs the program the message.

The caller sees no control data.  `msg_controllen` is 0, and the flags
returned never include `MSG_CTRUNC`, and include `MSG_CMSG_CLOEXEC` only
when the caller asked for it, because both describe the library's own
room.  `recvmmsg` receives the messages one at a time in this way.
After the first it does not wait for another when the program gave
`MSG_WAITFORONE`, and it looks at the timeout only after each message,
as the kernel's did.

When a receive after the first fails, `recvmmsg` returns the number of
messages it has, and the error is for a later call to report.  The
kernel's made it the socket's pending error, unless it was `EAGAIN`,
which says only that no more messages were waiting.  librax25 does the
same with a request that carries the `errno`.  lsockemud stores it in
place of any error already pending, on a socket of any type, and refuses
a number that is no `errno` with `EINVAL`.  `SO_ERROR` then gives the
error once.  So does the next `recvmmsg` that finds no message.  When
its first receive fails with `EAGAIN` or `ENOTCONN`, librax25 asks for
`SO_ERROR` and returns the pending error in place of its own if there is
one.  The kernel's `recvmmsg` looked at the pending error before it
received anything.  librax25 looks afterwards, because it would
otherwise put a request in front of every `recvmmsg`.

`__recvfrom_chk` first compares the length with the size of the buffer,
as the C library's does, and ends the program through the C library's
`__chk_fail` when the length is greater.  It is defined only with glibc,
because only glibc has `__chk_fail` and only its headers make the call.
`__read_chk` and `__recv_chk` do the same.

A receive on a listening socket would remove the message that carries a
waiting call, where the kernel's `recvmsg` returned `ENOTCONN` and
removed nothing.  librax25 cannot ask lsockemud before each receive
whether the socket listens, since that would put a request in front of
every read of a connected socket.  It finds out from what it received
instead, and undoes the receive.  On a sequenced-packet or stream socket
lsockemud attaches descriptors to a message only when it queues a call,
and on a datagram, raw or packet socket the descriptor is the memory
file of decision 6.  If a descriptor comes with a message on a
sequenced-packet or stream socket of ours, it is therefore the socket of
a call that was waiting.  The caller's address is attached after that
socket, and the receive has room for one descriptor, so the kernel
discards the address.

librax25 gives that call back.  It sends lsockemud a request of its own
with two descriptors attached, the listening socket and the call's
socket, and closes its copy of the call's socket, and the receive fails
with `ENOTCONN`.  lsockemud finds both sockets by their cookies, asks
the call's socket for its peer, which is the caller's address, and
queues the call on the listening socket again.  The call stays up, and a
later `accept` returns it with the caller's address.  If the call's
circuit ended while it waited, it has no peer any more, and lsockemud
closes it rather than queue it again.  librax25 makes the request
through any signal, as it does the empty read, because the receive has
already removed the message, and a request lost to a signal would lose
the call.

With `MSG_PEEK` the message is still queued, so nothing is given back:
librax25 closes the copy of the descriptor the peek installed, and the
receive still fails with `ENOTCONN`.  `recvmmsg` gives back a call it
receives and returns the messages before it, or `ENOTCONN` when the
first message was a call.

`recv` makes the real `recvmsg` with the library's room for one
descriptor, since the real `recv` would have the kernel discard the
descriptor, which disconnects the call.  It asks whether the socket is
ours only when a descriptor came, so a `recv` that returns data costs
nothing more.  It closes a descriptor that came on any other socket,
which the kernel would have discarded.  The kernel installs as many
descriptors as fit in the room it is given, and a peer on an ordinary
Unix-domain socket may send several in one message.  The length the
library gives is therefore that of a control message with one
descriptor, `CMSG_LEN(sizeof(int))`, without the padding that follows
it, in which a second would fit.  The kernel discards the rest.  When
the program has set `SO_PASSPIDFD` on the socket, the kernel puts a
descriptor for the sending process in that room if the message carries
no other, and `recv` closes that one too.  `read` and `readv` cannot
receive a descriptor, so a call they remove from the queue is
disconnected, as the section on departures says.

A receiving function reads `CLOCK_MONOTONIC` before it makes the real
call.  When that call returns 0, the caller asked for at least one octet
and the socket's name says it is a sequenced-packet or stream socket of
ours, it sends lsockemud an empty read: a request of its own, with the
socket attached, that asks what the kernel's `recvmsg` would return for
this socket now.  The request says whether the call removed the message
or only looked at it (`MSG_PEEK`), and carries the time the call
entered.  The reply is either that nothing is wrong, and the call
returns 0, or an `errno`, which the call returns with -1.  Any other
result, and any result on a datagram, raw or packet socket, is returned
as the real call gave it, and lsockemud is not asked.

lsockemud answers that nothing is wrong for a socket that is connected,
because its message was an empty packet, and for one that holds a call
ringing under `ROSE_DEFER`, which the kernel counted as connected.  For
a socket whose circuit has ended it answers as "A circuit that ends"
says, with the pending error for a call that entered before the end and
`ENOTCONN` otherwise.  The time is the one fact it needs from the
program's process, because it shows whether the call was already
waiting.  For a socket that was never connected it answers `ENOTCONN`,
as the kernel's three `recvmsg` functions did for a sequenced-packet
socket not in its connected state, and it answers the same for a socket
it does not know.

librax25 decides no `errno` of its own for this and returns what
lsockemud answers.  If the request cannot reach lsockemud at all,
because it has stopped or its service socket is gone, the read fails
with `ENOTCONN`, as every request about one of its sockets does then.
An empty packet still unread when the circuit ends is answered as the
end is.  The kernel's `recvmsg` did the same, since it looked at the
state before the queue, and never delivered what was unread at a
disconnect.

The empty read is made through any signal, as is the request that
carries the filler's count.  The read has already removed its message,
and an answer lost to a signal would leave the socket with nothing more
to read.  `recvmmsg` asks about each empty message in turn and returns
the messages before the first that is an error, which it leaves pending,
or the error when that one is the first.  The library's own calls to
lsockemud read with the real `recvmsg`, as decision 8 says, and never
reach its `read`.

The sending functions forward a datagram only when the call names an
address: `sendto` with an address, and `sendmsg` and `sendmmsg` with a
`msg_name` of nonzero length, which is the test the kernel used.  The
payload, from all of the caller's buffers, goes in the request.  A
payload that would make the request longer than the 65536 octets
lsockemud reads as one message fails with `EMSGSIZE`.  Without an
address each is the real call.  Like the kernel, `sendmmsg` sends
message by message, and once one has been sent it returns how many were
sent rather than the error that stopped it.

`fopen` belongs to stdio and not to the kernel's interface.  librax25
defines it all the same, because the C library's `fopen` does not reach
the system call through its `open`: a library that defined `open` alone
would see nothing of `fopen("/proc/net/dev")`, which is how `libax25`
finds its ports.  Every other file goes to the C library's own `fopen`,
so that its mode extensions, such as glibc's `,ccs=`, work as they
always did.  glibc exports it as `_IO_fopen` from `libc.so.6`, and in
`libc.a` `fopen`, `fopen64` and `_IO_fopen` are weak aliases of one
function, so librax25 calls `_IO_fopen` from the shared library and the
archive alike.  musl has no such name, and with musl librax25 opens any
other file itself and makes it a stream with `fdopen`.

librax25 reads the mode itself to learn whether a file is only to be
read and whether its descriptor is close-on-exec.  With glibc it reads
as much of the mode as glibc does: the first letter and at most six
more, stopping at a comma.  An `e` or a `+` after that has no effect.
With another C library it reads the whole mode.

`ioctl`, `open`, `open64`, `openat` and `openat64` are variadic in C.
librax25 defines `ioctl` with its arguments fixed, which the supported
targets pass in the same registers as a variadic call's.  It defines the
four `open` functions as variadic, as C declares them, because Rust
refuses a fixed definition of `open`, a symbol its own standard library
calls.  They read the mode only when the flags create a file, as the C
library's `open` does.

The library is built as a shared object and as a static archive.  A
program uses it in one of three ways, with no change to its source:
linked with `-lrax25` ahead of the C library; started with
`LD_PRELOAD=librax25.so`; or linked statically with `librax25.a`.

## lsockemud

### Configuration

lsockemud is configured in the `lsockemud` stanza of the station's
configuration ([config](../../stationd/config.md)):

```kdl
lsockemud {
    socket "/run/lsockemud/lsockemud.sock"
    allow_routing_updates #true
    interface "ax0" {
        ax25 {
            port "vhf"
            id "KZ2X-1"
        }
    }
    interface "nr0" {
        netrom {
            id "KZ2X-2"
            alias "KZNODE"
        }
    }
    interface "rose0" {
        rose {
            address "3100123456"
        }
    }
    user 1000 "KZ2X"
    neighbor "KZ2Y-5" {
        options {
            drop_first_datagram_octet
        }
    }
}
```

stationd starts lsockemud because the stanza is there, and gives it the
stanza on standard input and a connection to stationd, as it does its
services ([supervision](../../stationd/design/supervision.md)).
lsockemud has no configuration file and does not run without stationd.
The stanza does not say where packetd is, because stationd knows that
from its own configuration.  lsockemud asks stationd for the socket where
packetd serves its clients, and stationd writes the path of packetd's
control socket into the stanza it passes on.  A program that adds or
removes a route or a neighbor through one of its sockets changes the
station, and lsockemud makes the change on the control socket.  An
operator who does not want programs to do that sets
`allow_routing_updates` to `#false`.  stationd still writes the control
socket's path, because where packetd is and whether lsockemud may
reconfigure it are separate facts, but lsockemud never connects there and
refuses the change.  The key is `#true` when it is left out.  `socket` is
the service socket's path, and may be left out too.

The stanza is read by `urf_config::lsockemud`, in stationd when it reads
the station's configuration and again in lsockemud.  The parser is in a
library, `urf-config`, because stationd needs the interfaces' addresses and one
program may not depend on another
([layering](../../design/layering.md)).

Each `interface` is one the kernel would have had, under the name
programs and `axports` know it by, with the address that was its
hardware address.  An AX.25 interface is one of packetd's ports, the
radio channels it is configured with.  A NET/ROM interface is an address
that NET/ROM sockets may bind, with the alias advertised for it while a
program listens there.  A ROSE interface is one of the station's X.121
addresses.  stationd adds the address of each NET/ROM and ROSE interface
to the station's identity before it starts lsockemud, so the address is
written only in the stanza.  The operator's `axports`, `nrports` and
`rsports` name the same addresses, as they had to name the addresses
`kissattach`, `nrattach` and `rsattach` were given.

The kernel took no route to an address that one of its own NET/ROM
interfaces had, whether or not a program was listening there.  packetd
does the same for the addresses in the station's configuration, and only
for those, so an interface at any other address would lose its calls to
whatever route a neighbor offered.  packetd also refuses to bind a
NET/ROM or ROSE endpoint at any other address, so no program could use
such an interface.  A station's configuration may instead leave the
identity to `packetctl`, and the operator then has to reserve each
interface's address in packetctl's file.  When its configuration gives
it a NET/ROM or a ROSE interface, lsockemud therefore reads the
station's configuration from packetd before it opens the service
socket.  If the address of an interface is not among the station's,
lsockemud refuses to run.  The error names the interface, its address,
and the line to add to the `reserve` block of the station's
configuration.  lsockemud adds no address itself and never sends
`Configure`.

While packetd cannot be reached lsockemud waits for it, but it refuses to
run if packetd does not have the addresses.  stationd starts it again
after a delay, as it does any program that ends, so it comes up once
packetctl has configured them.  It does not look at the station's
configuration again after that.  If an address is taken from the station
later, packetd refuses the next `bind` of it and the program gets
`EADDRNOTAVAIL`.

`user` associates a user id with an address, as `axparms --assoc` did; a
callsign alone is the address with SSID 0.  The kernel replaced the
address such a user bound with the associated one, and gave the
associated one to a ROSE socket the user connected without binding.
lsockemud does the same.

The configuration gives the associations lsockemud starts with, and
programs change them while it runs.  `SIOCAX25ADDUID` adds one, which is
how `axspawn` associates the user it logs in with the caller's callsign.
`SIOCAX25DELUID` removes one, whether a program added it or the
configuration gave it, and `SIOCAX25NOUID` sets the policy for users
with no association.  The policy starts as the kernel's default, which
lets such a user bind any callsign.  Once a program sets it to
`AX25_NOUID_BLOCK`, a user with neither an association nor the privilege
described below can bind no address: `bind` fails with `EACCES` on an
AX.25 or ROSE socket and with `EPERM` on a NET/ROM one, and so does a
`connect` on a NET/ROM socket that is not bound.  A change lasts until
lsockemud stops, as the kernel's lasted until the machine did, and
nothing is written to the configuration.

`neighbor` names a far station by its AX.25 address, which folds to
uppercase like every other address.  Its `options` block names the
errata of the kernel's that lsockemud reproduces for that station alone
("Options" in the [errata](../../design/linux-ax25-errata.md), which
lists the faults of Linux's implementation).  The one option is
`drop_first_datagram_octet`: a datagram socket reads each frame from the
station with one octet too few, as the kernel read every frame (errata
A1).  Without `AX25_PIDINCL` that is the information less its first
octet, and with it the information and no PID.  A neighbor without an `options` block has
no options.  lsockemud refuses a configuration that names the same
neighbor twice, or an option it does not have.

The kernel required a capability for some operations: `CAP_NET_ADMIN` to
change routes or associations or to end another's connection,
`CAP_NET_BIND_SERVICE` to name a NET/ROM user other than oneself, one or
the other to bind without an association when the policy blocks it, and
`CAP_NET_RAW` to make an AX.25 socket of type `SOCK_RAW` or a packet
socket of any type.  lsockemud allows them to the superuser and to the
user it runs as, and refuses anyone else with `EPERM`, or with the
policy's own error, as the kernel did.  The kernel checked the capability
first, so lsockemud refuses a routing request, a change to the
associations or `SIOCAX25CTLCON` from anyone else before it reads what
the request carries.  The exception is `socket()` for a raw AX.25 socket,
which fails with `EINVAL` for a protocol that is no PID, whoever asks.

### Names and dispatch

packetd gives a name to one client, and lsockemud is one client for
every program it serves, as the kernel was one implementation for every
process.  Two programs may therefore bind one address, one to place
calls and one to answer them, as they could with the kernel.

lsockemud holds one packet.v1 endpoint for each distinct name its
sockets have bound, shared by all the sockets bound to it.  It places
calls from the endpoint and answers them there, and decides itself, by
the kernel's rules, which socket gets what arrives.

A call goes to the listening socket bound to the address it was made to,
on the port it arrived on or on any port.  When several listen there it
goes to the one bound last, since the kernel's search found that one
first.  When none does, the call is refused, except that a ROSE call
goes on to the name of its address alone, as the ROSE section says.

A UI frame goes to every raw socket bound to its destination whose
protocol is the frame's PID.  A text frame then goes to the one datagram
socket bound to its destination and connected to its source, again the
one bound last when there are several.

An endpoint is bound when the first socket binds its name and released
when the last one closes.  packetd has closed the endpoint before
lsockemud answers another `bind`, so a program that closes a socket and
binds its name again finds the name free.  lsockemud's endpoints list no
PIDs, so each holds every PID that no other client of packetd lists at
that address, and lsockemud sorts frames by PID itself.

### AX.25

| The program | lsockemud |
|---|---|
| `bind` to an address, with a port's address in the first digipeater slot, or to a port's own address | Applies the user's association, finds the interface as the kernel did (`EADDRNOTAVAIL` when there is none), and binds the name on that port, or on every port when the slot holds the null address |
| `connect` to an address and digipeaters | Places a call from the endpoint by that path on the socket's port, with the options set so far. The circuit's PID is the socket's protocol, or with `AX25_PIDINCL` set the circuit carries every PID, as described below. With `AX25_IAMDIGI` set and a digipeater marked as repeated, the call goes through a digipeater endpoint instead, as described below |
| `listen`, `accept` | Listens on the endpoint, and answers each call as it rings, for a circuit that carries every PID if the listener has `AX25_PIDINCL` set. With `AX25_IAMDIGI` set, listens on the address as a digipeater instead, as described below |
| `write`, `read` | One packet each; with `AX25_PIDINCL` the first octet of each is the PID. On a stream socket, octets, as "Stream sockets" says |
| `connect` on a datagram or raw socket | Sets the socket's peer to the address and its digipeaters at once, placing no call |
| `sendto` on a datagram or raw socket, or `write` on a connected one | Sends one unconnected packet from the bound address on the socket's port to the address through its digipeaters, under the socket's protocol or, with `AX25_PIDINCL`, the first octet written. Under a PID that packetd keeps for its own protocols, sends a raw UI frame |
| A raw socket | Receives the UI frames for its address under its protocol: the PID and then the information, or with `AX25_PIDINCL` the control field, the PID and the information |
| A datagram socket | Receives the text frames that come from its peer: the whole information of each, or with `AX25_PIDINCL` the PID and then the information; either without its first octet when the peer is a neighbor with `drop_first_datagram_octet` |
| `sendto` on a sequenced-packet socket | Sends a packet on the circuit as a `write` does when the address is the peer's callsign, whatever digipeaters it names; with another address, fails with `EISCONN` |
| `AX25_WINDOW`, `AX25_T1`, `AX25_T2`, `AX25_T3`, `AX25_N2`, `AX25_IDLE`, `AX25_PACLEN`, `AX25_EXTSEQ` | The circuit's window, timers, retries, idle timeout, paclen and version, in the kernel's units: seconds from 1 for the timers, and minutes for the idle timeout, 0 for none. Any such value of a timer or the idle timeout is accepted and read back as the kernel's were. packetd is given each option set, with the call or the answer, and on a live circuit where it allows the change, but at most five minutes for T1 and T2, and a day for T3 and the idle timeout |
| `SO_BINDTODEVICE` | Sets the socket's port, by its interface's name |
| `AX25_IAMDIGI` | Kept on a socket of any type, set and read back at any time; 0 or 1, as the kernel kept it |
| `SIOCAX25GETINFO`, in the kernel's present form and its older, shorter one | T1, T2, T3, the idle timeout and N2 as the socket's options read. The window and paclen as the options read before a call connects, and once connected those in effect, with what waits unsent, the three sequence numbers, the time left on each timer and the count of retries, from `CircuitStat`, packet.v1's report on a circuit. The time left is in whole seconds, and in whole minutes for the idle timer, and is 0 for a timer that is not running. The state as the kernel numbered it: 0 not connected, 1 connecting, 3 connected |
| `SIOCAX25GETUID` | The user id associated with the address the `sockaddr_ax25` names, callsign and SSID, as the call's result, or `ENOENT` when there is none, on a socket of any type and in any state |
| `SIOCAX25ADDUID` | Associates the user id the `sockaddr_ax25` carries, in the place of its digipeater count, with its address. Fails with `EEXIST` when the user has an association already, and with `EINVAL` for user id 0 or -1. All three requests that change the associations fail with `EPERM` for a caller who is neither the superuser nor lsockemud's own user |
| `SIOCAX25DELUID` | Removes the association of the address, whatever user id the request carries, and the newest one when several users have the address. Fails with `ENOENT` when no user has it |
| `SIOCAX25NOUID` | Sets the policy for users with no association from the `long` it points to: 0 lets them bind any address, and 1, `AX25_NOUID_BLOCK`, refuses them. Any other value fails with `EINVAL` |
| `SIOCADDRT`, `SIOCDELRT` | Add, with its digipeaters, or remove a neighbor on the port whose interface has the address the route names; `EINVAL` for an address that is no AX.25 interface's |
| `SIOCAX25OPTRT` | The default IP mode is accepted and changes nothing; datagram and virtual-circuit modes fail with `EOPNOTSUPP`, and any other command or mode with `EINVAL` |
| `SIOCAX25CTLCON` | Ends, or changes an option of, the circuit a sequenced-packet socket of lsockemud's holds on the port, from the source to the destination through the digipeaters it names. Fails with `ENODEV` when no AX.25 interface has the port's address, and with `ENOTCONN` when no socket holds such a circuit. `AX25_KILL` ends the socket's circuit at once with the pending error `ENETRESET`, as "A circuit that ends" says, and packetd then disconnects the circuit as it does after the program's close. `AX25_WINDOW`, `AX25_T1`, `AX25_T2`, `AX25_T3`, `AX25_N2`, `AX25_IDLE` and `AX25_PACLEN` set the option as `setsockopt` does, within the same bounds, and fail with `EINVAL` outside them |

A sequenced-packet socket with `AX25_PIDINCL` set asks packetd for a
circuit that carries every PID ("Every PID" in packet.v1's document), in
the call that `connect` places or in the answer to a call that rings a
listener.  Each packet it reads has in front the PID that packetd gave
with it, and each packet it writes goes under the PID in front of it.  A
packet under text is divided when it is longer than the circuit's largest,
as any `write` is; one under another PID cannot be divided and is dropped.
A socket that clears the option once it is connected keeps the circuit but
has its protocol alone: it writes under that, and a packet that arrives
under another PID is dropped, since the program could not tell it from the
rest.

lsockemud checks the arguments of `sendto`, and of a datagram socket's
`connect`, in the kernel's order.  A flag other than `MSG_DONTWAIT` and
`MSG_EOR` fails with `EINVAL`.  A socket that is not bound then fails
with `EADDRNOTAVAIL`, and one bound on every port with `ENETUNREACH` for
`sendto` and `EHOSTUNREACH` for `connect`.  More than the interface's
MTU fails with `EMSGSIZE`, and an address of another family, length or
count of digipeaters with `EINVAL`.

A `connect` that is refused for its digipeaters leaves a datagram socket
with no peer, since the kernel forgot the old one first.  A `sendto` on
a sequenced-packet socket that is not connected fails with `EISCONN`, or
with `ENOTCONN` when the address is the one its call is being placed to.
The kernel compared the address with the one the socket was connecting
to before it found the socket unconnected.

A raw socket reads what the kernel queued for it.  The kernel queued a
frame for a raw socket with its control field in front, and `recvmsg`
removed one octet unless `AX25_PIDINCL` was set.  It queued a frame for
a datagram socket with the control field and PID already removed, and
`recvmsg` removed one more octet in the same way, so a datagram socket
without `AX25_PIDINCL` read the information without its first octet,
and one with `AX25_PIDINCL` read the information and no PID (errata A1).
lsockemud gives a datagram socket the whole information, and with
`AX25_PIDINCL` the PID in front of it.  The exception is a frame whose
source is a neighbor with the `drop_first_datagram_octet` option, which
loses the first octet of what the socket would read, as in the kernel.

The kernel gave a datagram socket only the frames addressed to the
address of the interface they arrived on, to a NET/ROM interface's
address or to `QST`, and lsockemud does the same.  The address attached
to each datagram is the frame's source and digipeaters in the 72 octets
of a full `sockaddr_ax25`.  Each address has the bits it had in the
frame's header: the source's command or response bit, the repeated bit
of each digipeater, and the extension bit on the last.  Each datagram is
written to the socket's pair with its address attached, as decision 6
says, and without waiting.  If the pair cannot accept it, it is dropped,
as the kernel dropped a frame for a socket whose receive queue was full.

A socket made for a call that arrived is bound to the address that was
called, on the port the call arrived on.  It is connected to the caller
by the path packetd reports, which is the caller's reversed.  It has the
listening socket's protocol and the options set on that socket, copied
as the kernel copied them, and lsockemud answers the call with those
options.  The window and the version are the exception: the kernel took
the window from the device and the version from the caller's SABM or
SABME, so those two are left to packetd.  The new socket holds the name
as any bound socket does, and the name therefore outlives the listening
socket for as long as a call accepted from it lasts.  When a socket
bound on every port is offered a call on a port that is no interface of
lsockemud's, the call is refused, since the socket made for it would
have no interface to name in `getsockname`.

A program sets `AX25_IAMDIGI` to stand in the path of other stations'
calls, as a ROSE switch's user access does.  packet.v1's digipeater
endpoint serves the same purpose.  A socket that listens with the option
set holds the address it is bound to as a digipeater, on its port or on
every port, in place of the station name it held from `bind`, and
listens there.  The kernel gave a listener with the option the calls
whose next digipeater not yet repeated was its address, and a listener
without it the calls whose path was complete.  packetd rings the two
names the same way, so a socket of each kind may listen at one address,
and each receives only its own calls.

The kernel read the option at each call.  Setting or clearing it on a
socket that already listens therefore makes the socket hold its address
under the other name and listen there, with the same backlog and the
same place among the sockets that listen; the calls already waiting to
be accepted stay.  lsockemud holds the new name before it releases the
old one, so if packetd refuses it, `setsockopt` returns the error, the
option keeps its value and the socket listens as it did.

The socket made for such a call is bound to the station called, which is
not the listener's address, and connected to the caller by the path
back.  That path is the digipeaters that followed the listener's address
in the request, nearest first, then the listener's address, then the
path back to the caller, with the first two marked as having repeated,
as the kernel's `ax25_digi_invert` marked them.  The socket keeps the
option, which the kernel copied too, and shares the listener's name.

When a `connect` with the option set, on a socket bound to an address S,
marks one or more digipeaters as repeated, the call is placed for S
through the last one marked.  lsockemud holds that digipeater as a
digipeater endpoint on the socket's port, in place of S, and places the
call from it with S as its source.  The digipeaters before it are given
as those the call has passed already, and those after it as its path.
The call carries the options set, and no PID, since packetd accepts none
on a call placed for another station.  A socket whose protocol is not
text therefore fails with `EINVAL`, unless it has `AX25_PIDINCL`, which
asks for every PID and names none.  The socket's own name stays S.
With no digipeater marked, or without the option, the call is the
ordinary one from S and the marks are ignored, as in the kernel.  In
every case, and on a datagram or raw socket too, `getpeername` returns
the address and each digipeater in the octets that `connect` was given,
marks included, as the kernel kept them.

One digipeater endpoint serves a listener and every call placed through
its address, because the module `names` shares a name among the sockets
that hold it, and a digipeater name is a different name from the station
name at the same address.  A program may listen or connect in this way
with any address that `bind` lets it bind.

`ax25` marks a socket with the option set with `*` after its address,
and each digipeater that has repeated with `*` after it, as the
kernel's lines did.

### NET/ROM

A NET/ROM socket is `SOCK_SEQPACKET` with protocol 0, the only kind the
kernel made, or `SOCK_STREAM` with protocol 0 ("Stream sockets").
`socket()` refuses any other type or protocol with `ESOCKTNOSUPPORT`, as
the kernel did.

| The program | lsockemud |
|---|---|
| `bind` to a NET/ROM interface's address, with or without a user in the first digipeater slot | Finds the interface by its address (`EADDRNOTAVAIL` when no NET/ROM interface has it). The user is the one the slot names, which only the superuser and lsockemud's own user may name (`EPERM`); without one, the caller's association; without that, the address itself. Holds no name at packetd |
| `connect` to a node's callsign | Places a call to that node for the socket's user, with the options set so far. Holds no name at packetd. A socket that is not bound is first bound as the kernel bound it: to the first NET/ROM interface (`ENETUNREACH` when there is none), for the caller's association or else the interface's address |
| `listen`, `accept` | Holds the interface's address as a NET/ROM name, with the interface's alias to advertise, and listens there; answers each call as it rings. A second `listen` fails with `EOPNOTSUPP`, and `listen` on a socket that is connecting or connected with `EINVAL`, as in the kernel |
| `write`, `read` | One packet each. packetd divides a long one and joins the pieces with NET/ROM's more-follows flag, as the kernel did |
| `getsockname` | The interface's address, in 16 octets |
| `getpeername` | The socket's user in `sax25_call` and the far node in the first digipeater slot, in 72 octets, as the kernel wrote them. The user is the caller's on a socket made for a call that arrived, and the socket's own on one that placed a call |
| `NETROM_T1`, `NETROM_N2`, `NETROM_T4`, `NETROM_IDLE` | The circuit's T1, N2, busy timer and idle timeout, in the kernel's units: seconds from 1 for the timers, and minutes for the idle timeout, 0 for none. Any such value of a timer or the idle timeout is accepted and read back as the kernel's were. packetd is given each option set, with the call or the answer, and on a live circuit where it allows the change, but at most an hour for T1 and the busy timer, and a day for the idle timeout |
| `NETROM_T2` | Accepted and read back |

The kernel's socket named two addresses at once: the interface's was the
node a call came from or was made to, and the user was a callsign beside
it.  packet.v1 keeps them apart in the same way.  The address of a
NET/ROM endpoint is a node's, and the user is given with each call.  The
node a call from a socket comes from is the station's NET/ROM node,
whatever interface the socket is bound to, where the kernel gave the
interface's address.

A call is therefore placed from an endpoint that names no address, made
for that call and closed when the call has been answered or has failed.
A call placed from an endpoint at the interface's address would come from
that address, but only one client of packetd may hold an address, and a
program's calls would then fail while another client held that one.  Only
a socket that listens holds a name, the interface's.  `bind` and
`connect` hold none, so they never fail with `EADDRINUSE`, as in the
kernel.  The exception, described below, is `bind` on a socket that
listens before it is bound.

If another client of packetd holds an interface's address, programs can
still place calls through lsockemud for any user, that address included.
When packetd refuses the name, because another of its clients holds it or
advertises the alias, `listen` fails with `EADDRINUSE`.

An interface's alias is advertised at the highest quality, 255, since
the address is at this station.  It is advertised only while a socket
listens at the interface's address.  Sockets that listen at one address
share one endpoint.  An interface that has the address of the station's
own node is configured without an alias, because packetd advertises the
node's.

A call to an interface's address is refused when no program listens
there, as the kernel refused it.  While no socket holds the address
packetd refuses the call itself, because the address is one of the
station's own and no endpoint is bound to it.  While a socket made for
an earlier call still holds the address, lsockemud rejects the call.

A socket made for a call that arrived has the interface's address for
its own, the caller's node for its peer and the caller's user for its
user, which is how the kernel made it, with the listening socket's
options.  It
holds the listening socket's name, as an AX.25 socket does.

`listen` on an unbound socket succeeds but receives no calls, as in
the kernel, because no call can match a socket without an address.
When such a socket is then bound, it listens at the
interface's address, as it did in the kernel: that `bind` holds the
address as `listen` does, and fails with `EADDRINUSE` when packetd
refuses it.

`SIOCADDRT` with `NETROM_NEIGH` adds a neighbor with a fixed NET/ROM
quality on the AX.25 interface the route names.  If packetd has already
configured that neighbor there, it sets the neighbor's quality and keeps
its digipeaters, as the kernel kept a known neighbor's.  `SIOCDELRT`
with `NETROM_NEIGH` removes the neighbor, and fails with `EINVAL`, as in
the kernel, when packetd does not have it.  A device that is no AX.25
interface of lsockemud's fails with `EINVAL`, and a route to a node with
`EOPNOTSUPP` (see the departures).  `SIOCNRDECOBS` succeeds and does
nothing.

### ROSE

A ROSE socket is `SOCK_SEQPACKET` with protocol 0, the only kind the
kernel made, or `SOCK_STREAM` with protocol 0 ("Stream sockets").
`socket()` refuses any other type or protocol with `ESOCKTNOSUPPORT`, as
the kernel did.  Its address is an X.121 address and a callsign, with
digipeaters, in `sockaddr_rose` or `full_sockaddr_rose`.

| The program | lsockemud |
|---|---|
| `bind` to a ROSE interface's X.121 address and a callsign | Finds the interface by its address (`EADDRNOTAVAIL` when no ROSE interface has it). The callsign is the caller's association when there is one, as the kernel replaced it, and otherwise the one given. Holds the address and callsign as a ROSE name; with the null callsign it holds nothing until the socket listens. A second `bind` fails with `EINVAL` |
| `connect` to an X.121 address and a callsign, through digipeaters | Places a call from the name to that address and callsign by those digipeaters, with the options set so far. The digipeaters the socket was bound with go with the call as the caller's own, in the order `bind` gave them, and with more than six on the two sides together `connect` fails with `EINVAL`, as in the kernel. A socket that is not bound is first bound as the kernel bound it: to the first ROSE interface (`ENETUNREACH` when there is none) with the caller's association for its callsign (`EINVAL` when the user has none). When packetd clears the call itself because the neighbor is out of order, `connect` fails with `ENETUNREACH` and `SIOCRSGCAUSE` still gives the cause it gave before, as when the kernel found no neighbor for the address |
| `listen`, `accept` | Listens at the name; answers each call as it rings, or with `ROSE_DEFER` leaves it ringing. A second `listen` fails with `EOPNOTSUPP`, and `listen` on a socket that is connecting or connected with `EINVAL`, as in the kernel |
| `write`, `read` | One packet each, as the next paragraph says, or octets on a stream socket. With `ROSE_QBITINCL` the first octet of each says whether it is qualified data, nonzero for qualified on a write and 1 or 0 on a read, and is not part of the data; without it qualified data is read as data |
| `getsockname`, `getpeername` | Always the full form: the socket's address, callsign and digipeaters, or the far end's |
| `ROSE_T1`, `ROSE_T2`, `ROSE_T3`, `ROSE_HOLDBACK`, `ROSE_IDLE` | The circuit's T1, T2, T3, hold-back and idle timeout, in the kernel's units: seconds from 1, and minutes for the idle timeout, 0 for none. Any such value is accepted and read back as the kernel's were. packetd is given the value with the call or the answer, and on a live circuit where it allows the change, but at most an hour, or a day for the idle timeout |
| `SIOCRSGCAUSE`, `SIOCRSSCAUSE` | Read and set the socket's cause and diagnostic: those its last refused call was cleared with, or those set, which its own clear carries |
| `SIOCRSGFACILITIES` | The facilities of the socket's call, placed or received, and once the call has been cleared the node where it failed; `EINVAL` on a socket that has had no call |
| `SIOCRSACCEPT` | Answers the call that a socket accepted under `ROSE_DEFER` still holds ringing; on any other socket returns 0 and does nothing |
| `SIOCRSGL2CALL` | The callsign of the station's ROSE node, which its links with ROSE neighbors use at this end, from packetd's identity, asked each time; seven octets of zero when the identity names no ROSE node, as the kernel's read before one was set |
| `SIOCRSSL2CALL` | Succeeds and changes nothing when the callsign is the one `SIOCRSGL2CALL` gives and the caller is the superuser or lsockemud's own user. Any other callsign, the null callsign, a station with no ROSE node or another caller fails with `EPERM`, the kernel's answer to a caller without `CAP_NET_ADMIN` |

Linux sent each write on a ROSE socket as one DATA packet with the M bit
clear, however long, and delivered each DATA packet it received as one
record, ignoring the M bit (errata R3 and R4).  packetd follows X.25
instead.  It divides a write longer than the paclen into DATA packets
marked with the M bit, and puts a sequence that arrives back together,
so a write reaches a program at the far end of the call as one record
when that end follows X.25 too.  lsockemud asks for no packet length of
its own: a ROSE call it places or answers carries the options the
program set and nothing else, and has the paclen packetd gives it.  A
write goes as one message when it is no longer than the largest packet
packetd reports for the circuit.

A Linux program at the far end would read each DATA packet of a sequence
as a record of its own.  For calls to such programs the operator gives
the `message_per_packet` option, in packetd's identity file, which
describes the station, to the neighbor they are routed through or, in a
`prefix` block, to calls whose far end's address begins with the digits
those programs' addresses share (errata, "Options").  A program cannot
change either: no routing ioctl carries an option, and one that clears
or adds routes leaves both as the operator wrote them.  With the option,
packetd sends each write on those calls as one DATA packet with the M
bit clear, and the circuit's largest packet is the most one DATA packet
carries on the link the call goes over.

The same Linux program sends each of its own writes as one DATA packet,
however long.  When a DATA packet is longer than the paclen of
packetd's `rose` block, packetd resets the call with the cause local procedure error and
diagnostic 39, which is what X.25 asks for.  The packet is not
delivered, and a program on lsockemud's socket is told nothing of the
reset: the call goes on, as it did in the kernel after a reset, and what
the far program wrote is missing.  With the `long_data_packets` option
on the same neighbor or prefix, packetd accepts a DATA packet of any
length on those calls, and the program reads it as one record.  A
station that talks to Linux programs over ROSE therefore usually wants
both options on the neighbor or the prefix.

With `ROSE_DEFER` set on a listening socket, lsockemud does not answer a
call when it rings.  It hands the socket to `accept` with the call still
ringing, and answers when the program asks with `SIOCRSACCEPT`.  If the
program closes the socket instead, lsockemud rejects the call, with the
cause `SIOCRSSCAUSE` set if any.  This is the kernel's deferred accept,
and the one case where packet.v1's behavior, holding the call until the
client answers it, is exactly what the program asked for.  Until its
call is answered such a socket reads and writes nothing: what the
program writes waits in the socket and is sent once the call is
answered.  `getpeername` names the caller from the start, as it did in
the kernel.  A call that ends before it is answered, because the caller
or packetd has cleared it, leaves its socket as "A circuit that ends"
describes, with the cause the caller gave, and the program learns of it
at once.  A `SIOCRSACCEPT` after that returns 0 and does nothing, as in
the kernel, whose `rose_disconnect` treated a call not yet accepted as
it did any other.  packetd tells of the end on the endpoint's `Listen`
stream, and the socket takes it from there also when the call ends
while packetd is answering it.

A socket made for a call that arrived has the address and callsign that
were called for its own name, with the digipeaters the call request
lists on the called side, and the caller's address and callsign, with
those it lists on the calling side, for its peer, as the kernel made it.
Both lists are in the call request's order.  packetd reports the calling
side's list as a reply path, so lsockemud reverses it.  The socket has
the listening socket's options, `ROSE_DEFER` and `ROSE_QBITINCL` among
them, as the kernel copied them, and a cause of its own.  It holds the
listening socket's name, as an AX.25 socket does.

The cause and diagnostic are one pair on the socket, as they were in the
kernel.  `SIOCRSGCAUSE` reads them and `SIOCRSSCAUSE` sets them, and a
call that is refused replaces them with the ones it was refused with.
The socket's own clear carries them, when it abandons a call it is
placing, disconnects its circuit or rejects a call it holds ringing.  A
socket that was never given any clears with cause 0, diagnostic 0.  A
call that fails with no clear, because there is no route or channel or
no answer comes in time, leaves them as they were, and so does a reset,
as in the kernel.  A `connect` that fails leaves the socket bound and
usable, so the cause of a refused call can always be read.

A socket whose ROSE circuit has ended, cleared by the far end or
ended by packetd, is in the state that "A circuit that ends" describes.
A clear replaces the socket's cause and diagnostic with its own, and
`SIOCRSGCAUSE` reads them; a circuit that packetd ended without a clear
leaves them as they were.

A socket bound with the null callsign that listens holds the interface's
address alone as its name.  In packet.v1 that is the endpoint for every
callsign at an address that no other endpoint names.  The socket is
offered each call to that address whose callsign no other name takes, as
the kernel's `rose_find_listener` gave such a call to a listener bound
with no callsign (rose-spec 7.3), whether or not that socket was bound
with digipeaters.  The ring says which callsign was called, and the
accepted socket's `getsockname` gives it, as in the kernel.  `connect`
on such a socket fails with `EADDRNOTAVAIL`, since packet.v1 places no
call from an address alone.  A caller with an association binds as the
association's callsign, as with any other callsign, so only a caller
without one holds this name.  Two sockets that listen with the null
callsign at one address share the one name, as two sockets bound to one
address and callsign do, and the one that began to listen last receives
each call.  The kernel let both listen too, and its search, which began
at the socket bound most recently, gave each call to that one.

A call to a callsign that some socket holds arrives at that name even
when no socket listens there, because packetd gives it to the endpoint
naming the callsign, which lsockemud holds open for the socket that
bound it.  The kernel's `rose_find_listener` looked only at listening
sockets, first for the address and the callsign called and then for the
address with the null callsign, so a socket bound to place a call never
received one.  lsockemud does the same.  When no socket listens at a
name of an address and a callsign, it offers the call to the sockets
listening at the name of the address alone, which receive it as they do
any call there, and refuses it only when none listens there either.
`names` does this, since it holds every name's endpoint, and packetd
sees nothing of it.  AX.25 and NET/ROM have no such second name to try,
as in the kernel.

`listen` on an unbound socket succeeds but receives no calls, as in
the kernel, and a `bind` after it holds the name and listens there, as
a NET/ROM socket's does.  A socket bound with digipeaters listens but
receives no calls, since the kernel's search for a listener
passed over such a socket; lsockemud does not offer it the calls that
arrive at its name.

The kernel's header defines `SIOCRSGFACILITIES` and the structure it
returns, `rose_facilities_struct`, but the kernel never answered the
request (errata R7).  lsockemud does.  The source fields of the
structure hold the X.121 address, callsign and digipeaters of the
socket's own end, as `getsockname` gives them, and the dest fields those
of the far end, as `getpeername` gives them while the call is up.  This
is how the kernel fills in the structure for a call it receives, where
the called station is the source, and lsockemud does the same for a call
the socket places.  `rand` is the random number that the CALL REQUEST
carried.  It is zero when the request carried none, and for a call the
socket is placing until packetd reports that the request has been made.
`fail_addr` and `fail_call` are zero until the call is cleared, and then
name the node where it failed if the clear named one.  The answer stays
after the call has failed or been cleared, until the socket places
another call or is closed.

`SIOCADDRT` adds a ROSE route: the address, the number of its digits
that must match, and the neighbor on the AX.25 interface the route
names.  When packetd has not configured that neighbor on the interface's
port, lsockemud adds it first, with the route's digipeaters, as the
kernel made a neighbor for a route that named a new one.  A neighbor
that is configured keeps its own digipeaters.  Adding a route packetd
already has changes nothing.  `SIOCDELRT` removes the route, and fails
with `EINVAL` when packetd does not have it.  `SIOCRSCLRRT` removes
every ROSE route that `RouteStat`, packet.v1's list of routes, gives,
and goes on when one of them has gone in the meantime.  A
device that is no AX.25 interface of lsockemud's, or a route to the
address of one of lsockemud's ROSE interfaces, fails with `EINVAL`, as
in the kernel.  FPAC's `fpad` clears the table when it starts and adds
its own routes, and none of these requests touches the options the
operator gave a neighbor or a far end.

### Packet sockets

A socket of family `AF_PACKET` is ours when its protocol is `ETH_P_AX25`
and its type is `SOCK_PACKET`, `SOCK_RAW` or `SOCK_DGRAM`, or when its
type is `SOCK_PACKET` and its protocol is `ETH_P_ALL`.  Any other goes
to the kernel, which still has packet sockets and refuses a type they
lack as it always did.  For ours lsockemud watches packetd's monitor,
its stream of the frames on its ports: frames received, and under
`ETH_P_ALL` frames sent as well, on the ports that are interfaces.  Each
frame is delivered as the kernel delivered it, the KISS data octet and
then the frame, with the interface it was heard on attached: its name
for a `SOCK_PACKET` socket, and its index and type for the others.  A
frame the program sends on such a socket goes out as a raw frame on the
interface it names.

Each packet socket opens a monitor of its own when it is made, asking
packetd for frames in both directions on every port.  It keeps those
heard on the ports of lsockemud's AX.25 interfaces, and closes the
monitor when the program closes the socket.  It does not name those
ports in the request, because packetd would refuse the whole request
while it lacked any one of them, and would never report on a port it
gained later, which a socket bound to its interface waits for.  One
monitor shared by every packet socket would save packetd a stream per
socket, but it would need a register of the sockets watching and a task
to pass each frame to all of them, and a socket whose program stopped
reading could hold the others up.  With a monitor each, nothing is
shared.  packetd paces each watcher separately and says how many events
it dropped, which lsockemud logs.  lsockemud never waits on a socket to
deliver.  When the pair cannot accept another frame, the frame is
dropped for that socket, as the kernel dropped a frame for a packet
socket whose receive buffer was full.

The kernel's AX.25 device received a frame with the KISS octet still in
front of it, and `ax25_type_trans` marked that octet as where both the
link header and the network header began, classing every frame
`PACKET_HOST` under `ETH_P_AX25`.  Nothing was removed from the front of
a received frame, so a `SOCK_DGRAM` socket received the same octets as a
`SOCK_RAW` or `SOCK_PACKET` one: the KISS data octet and the whole
frame.  packetd's monitor reports the octets of each frame as they were
on the air beside its decoded form, and lsockemud delivers those octets,
whether or not packetd could decode the frame.  It leaves out a frame
that packetd decoded as ARNGLL, because it is not AX.25.

The address is attached to the frame in a memory file holding exactly
the address's octets, as decision 6 says.  For a `SOCK_PACKET` socket it
is the kernel's `sockaddr_pkt` (`packet_rcv_spkt`): the interface's
type, `ARPHRD_AX25`, its name, and the protocol `ETH_P_AX25`.  For the
others it is a `sockaddr_ll` (`packet_rcv`): family `AF_PACKET`,
protocol `ETH_P_AX25`, the interface's index, its type, `PACKET_HOST`
for a frame received and `PACKET_OUTGOING` for one sent, and no hardware
address, since AX.25's header operations could not parse one.

`bind` narrows a socket to one interface.  A `SOCK_PACKET` socket names
it in a `struct sockaddr` of sixteen octets, by name.  The others give a
`sockaddr_ll`, by index, where index 0 is every interface.  Its
protocol, if not 0, becomes the socket's, so that a `SOCK_RAW` socket
bound with `ETH_P_ALL` sees frames sent as well.  An interface that is
not one of lsockemud's AX.25 interfaces fails with `ENODEV`, the
kernel's answer for a device it did not have.  `getsockname` gives the
same forms back: `AF_PACKET` and the interface's name, or a
`sockaddr_ll` of twelve octets and, once bound, the interface's type and
its AX.25 address as the hardware address.

A `SOCK_PACKET` socket had no options of its own, and lsockemud answers
`EOPNOTSUPP` at every level but `SOL_SOCKET`, like the kernel.  The
others accept `PACKET_ADD_MEMBERSHIP` and `PACKET_DROP_MEMBERSHIP` for
one of the interfaces and change nothing, since a monitor already sees
every frame and an AX.25 interface has no promiscuous mode or multicast
filter to set.  The checks are made in the kernel's order: a request too
short fails with `EINVAL`, then an index not one of the interfaces with
`ENODEV`, then an address no AX.25 interface could have with `EINVAL`.
At `SOL_SOCKET`, `SO_TYPE` and `SO_DOMAIN` are the socket's own.
`SO_PROTOCOL` reads 0, as it did from the kernel, whose `packet_create`
never set it.

A frame is sent with `sendto`, written as it would be received, the KISS
data octet and then the frame, to the interface the address names.  A
`SOCK_PACKET` socket names it in a `sockaddr` or `sockaddr_pkt`, by
name, and the others in a `sockaddr_ll`, by index, where an index not
lsockemud's fails with `ENXIO`, as `packet_snd` answered.  An address
shorter than its form fails with `EINVAL`, a frame longer than the
interface's MTU and the longest AX.25 header together with `EMSGSIZE`,
and an empty write or one that is no AX.25 frame with `EINVAL`.
lsockemud reads the frame and asks packetd to send it raw on the
interface's port.  If packetd refuses, for example because lsockemud
does not hold the source, its refusal gives the call's `errno`.

### Interfaces and files

lsockemud answers `SIOCGIFHWADDR`, `SIOCGIFFLAGS`, `SIOCGIFINDEX`,
`SIOCGIFNAME` and `SIOCGIFMTU` for its interfaces.  The type is
`ARPHRD_AX25`, `ARPHRD_NETROM` or `ARPHRD_ROSE`, the address is the one
in the configuration, and the interface is up while packetd is reachable
and the port exists.  An AX.25 or NET/ROM hardware address has the two
reserved bits of its SSID octet clear, because that is how `kissattach`
and `nrattach` wrote the address they gave the kernel, and a program
such as `ax25rtd` finds its port by comparing all seven octets with the
callsign in `axports` encoded the same way.  The addresses of sockets
have those bits set.  An interface's index is its place in the
configuration counted from 0x41580000, a number no interface of the
kernel's has.

librax25 asks the kernel about an interface first, and lsockemud only
when the kernel has none of that name, so that the kernel's own
interfaces keep working in a program linked with the library.  An
interface of the kernel's with a name that lsockemud's configuration
also gives, such as a `rose0` the out-of-tree modules made, would
silently hide lsockemud's.  lsockemud therefore asks the kernel for each
configured name when it starts, and refuses to run when the kernel has
one, naming the interface.  An interface the kernel gains later still
hides lsockemud's of the same name.

The kernel answers an interface request without waiting, so a program
does not expect one to fail because a signal arrived.  When librax25
asks lsockemud, it therefore carries the request through signals, as it
does the two requests of a non-blocking `connect`.

A program that looks for its ports by listing the interfaces, as
`ax25rtd` does, asks for the list with `SIOCGIFCONF`.  The kernel lists
only interfaces that have an IPv4 address, and lsockemud's have none, so
librax25 adds them.  It makes the real call, asks lsockemud for its
interfaces, and writes them after the kernel's, in the order of the
configuration.  Each is an `ifreq` with the interface's name and an
`AF_INET` address of 0.0.0.0, and an interface is listed whether or not
it is up.  The rules of netdevice(7) hold for the list as a whole.  As
many whole entries are written as fit in the length the program gives,
and `ifc_len` returns the length of what was written.  When the buffer is
null, `ifc_len` returns the length the whole list needs.  When lsockemud
cannot be reached, the kernel's list is returned alone.

`getifaddrs` and `if_nameindex` do not use `SIOCGIFCONF`.  The C library
asks the kernel over netlink, which librax25 does not intercept, so
their lists do not have lsockemud's interfaces.

The argument of an interface request is an `ifreq`, which begins with
the interface's name, and for every request but one that is so on a
socket of any family.  The exception is `SIOCSIFADDR`, whose argument
depends on the socket: on an `AF_INET6` socket it is an `in6_ifreq`,
which is shorter and begins with the address.  The programs that attach
an interface set its address through an `AF_INET` socket.  librax25
therefore asks the kernel for the socket's domain (`SO_DOMAIN`) when the
request is `SIOCSIFADDR`, and treats it as an interface request only
when the domain is `AF_INET`.  On any other socket of the kernel's it
makes the real call and reads nothing through the argument.

The kernel's AX.25, NET/ROM and ROSE sockets refused that request with
`EINVAL`, and with it every other request that reads or sets an
interface's IPv4 address, destination, broadcast address, netmask or
metric (`SIOCGIFADDR` through `SIOCSIFMETRIC`).  On a socket of these
families librax25 returns `EINVAL` for each of the ten and does not ask
lsockemud.

lsockemud serves `/proc/net/dev` as the kernel's own file with a line
for each of its interfaces after it.

Of the files under `/proc/sys/net`, lsockemud serves two, for reading
only, in the kernel's form, a decimal number and a newline.  They are
the two that the programs it serves use.  FPAC's node reads
`netrom/link_fails_count` for its NET/ROM listings, and it holds 2, the
kernel's `NR_DEFAULT_FAILS`.  `netromd` opens
`netrom/obsolescence_count_initialiser`, gives up without it, and reads
6, the kernel's `NR_DEFAULT_OBS`.  Both values are the kernel's
defaults, which is also where the options of a new socket start, and do
not follow packetd's settings.  packetd has an obsolescence count of its
own, by which it ages its table of nodes, but the packet interface does
not report it, so the file reads 6 on a station whose packetd is
configured with another.

The kernel had 36 files there, 14 for each device under `ax25/<device>`,
12 under `netrom` and 10 under `rose`, and lsockemud does not serve the
other 34.  An `open` of one of them is the real `open`, which fails with
`ENOENT` where the kernel lacks the protocol.  An open for writing, even
of the two served, never reaches lsockemud, since librax25 asks it only
about opens for reading, and a directory under `/proc/sys/net` cannot be
listed.  A script that sets the kernel's parameters or lists them
therefore finds none.

lsockemud's interfaces are fixed by its configuration, so the requests
that changed an interface change nothing.  `SIOCSIFHWADDR` succeeds when
it gives the interface's own type and address, and `SIOCSIFFLAGS` when
it gives the flags `SIOCGIFFLAGS` answers, as a program does that
attaches an interface already there.  Any other address, type or flags
fails with `EPERM`, the kernel's answer to a caller without
`CAP_NET_ADMIN`.  `SIOCSIFADDR`, on an `AF_INET` socket, fails with
`EPERM` whatever it gives.

The exception is the MTU: an interface keeps the one it was last given,
as the kernel's device did.  The kernel made a ROSE device with an MTU
of 249, `ROSE_MAX_PACKET_SIZE` less 2, and set no bounds on it, so
`dev_set_mtu` accepted any MTU of 0 or more: `rsattach` sets 128, `fpad`
sets 251, and each reads back what it set.  `SIOCSIFMTU` from the
superuser or lsockemud's own user sets the MTU that `SIOCGIFMTU` then
gives.  A negative MTU fails with `EINVAL`, as `dev_set_mtu` answered,
and any other caller gets `EPERM`.  Each interface starts with the MTU
the kernel gave a device of its kind, 256 for AX.25, 236 for NET/ROM and
249 for ROSE, and keeps what it is given for as long as lsockemud runs.

`serve` owns the interfaces and alone changes them, and publishes them
on a `watch` channel; a socket's task uses them as they are when a call
reaches it.  An AX.25 interface's MTU limits `sendto` on a socket bound
to it, a `write` on a connected datagram socket, and what a packet
socket sends to it.  packetd still decides about a packet within the
MTU, and refuses one longer than the largest frame of the port.  The MTU
of a NET/ROM or ROSE interface changes nothing a socket does: lsockemud
carries no IP over these interfaces, and the kernel's NET/ROM and ROSE
sockets did not limit what they sent by it.

lsockemud serves the files of `/proc/net` listed above in the kernel's
formats.  `ax25`, `nr` and `rose` come from its own sockets and
circuits, and `ax25_calls` from its table of associations.  The
others come from packetd's tables: `NeighborStat` for `ax25_route`,
`nr_neigh` and `rose_neigh`, `RouteStat` for `nr_nodes`, `rose_nodes`,
`rose_neigh` and the neighbors' numbers in `rose_routes`, and `Objects`
for the calls in `rose_routes`.
packetd is asked each time such a file is opened, and if it cannot be
asked, the open fails with `ENETDOWN`.  The files that come from
lsockemud itself are served whether packetd is reachable or not.  `ax25`
is one of these, though it ends with lines for packetd's own links, which
it takes from `Objects`: when packetd cannot be asked, the file has the
sockets' lines alone.

`ax25` has a line for each AX.25 socket that is bound, of any type, and
`nr` one for each NET/ROM socket that is bound, as the kernel listed a
socket from its `bind` on; a socket that listens unbound has none.  When
the file is opened, the table of sockets asks each socket for its line,
the socket made most recently first.  A connected socket then asks
packetd for its circuit's `CircuitStat`, and writes its line from what
it knows itself when packetd does not answer.

The first column of an AX.25 line, which the kernel filled with the
address of its control block, is the socket's cookie in sixteen
hexadecimal digits, the number in the name of the socket the program
holds.  The line then names the socket's interface, or `???` for a
socket bound on every port, and its address.  The far end and its
digipeaters are given while a call is placed or connected, and `*`
otherwise.  The state is the kernel's, 0 not connected, 1 connecting, 3
connected, as `SIOCAX25GETINFO` gives it.  T1, T2, T3, the idle timeout
and N2 are as the socket's options read.  The round trip is packetd's
measure in seconds once connected, and otherwise half of T1, the
kernel's first estimate.  The window and paclen are those in effect once
connected, and otherwise the options.  What waits unsent, the three
sequence numbers, the time left on each timer and the count of retries
come from `CircuitStat`, and are 0 for a socket that is not connected.
The time left on T1, T2 and T3 is written in whole seconds and that on the
idle timer in whole minutes, each before the option it belongs to, and is 0
while the timer is not running.  The count of retries, written before N2,
is one less than the tries `CircuitStat` gives, since the first try of a
frame is no retry.  The last column is the inode of the program's end of the
pair, which lsockemud reads with `fstat` when the pair is made.
`/proc/<pid>/fd` shows the same number for the program's descriptor, so
a tool can find the process that has the socket.

After the sockets come the links that packetd itself keeps to its NET/ROM
and ROSE neighbors, which no socket owns.  The kernel listed such a link
with `*` in place of each of Snd-Q, Rcv-Q and the inode, and so does
lsockemud.  The line names the interface, or `???` when the port is no
interface of lsockemud's, then the station the link is from, the neighbor
and the digipeaters between them.  The first column is 0, since there is
no socket to have a cookie.  The state is 1 while the link is being
placed and 3 once it is up, when the window, the paclen, the round trip
and the sequence numbers are the link's.  T1, T2, T3, the idle timeout and
N2 are the kernel's defaults, as a new socket has them, because packetd
does not report its own.  The time left on each timer and the count of
retries are the link's, in the units a socket's line has.  `Objects` gives
them with each link, while it is being placed as well as once it is up.

A NET/ROM line names the socket's user, or `*` for a socket that was set
listening while bound, since the kernel's `listen` cleared the user and
a later `bind` set it.  It then names the node the socket calls or is
connected to, or `*`, and the interface's address and name.  The state
is numbered as the kernel numbered it.  The socket's T1, T2, T4, idle
timeout and N2 follow, then the window, the circuit's once connected and
otherwise the kernel's default of 4, what waits unsent, and the inode.
The three sequence numbers, which precede the timers, are the circuit's
from `CircuitStat` once connected, and otherwise 0.  So are the time left
on T1, T2, T4 (the wait after a choke) and the idle timer and the count of
retries, each written before a slash and the option it belongs to, in the
units `ax25` has.

`rose` has a line for each ROSE socket that is bound, as `ax25` and `nr`
do, the socket made most recently first.  A ROSE line names the X.121
address and callsign the socket calls, is connected to or holds ringing,
or `*` for each when it has none, and then the socket's own address and
callsign, with `??????-?` for the null callsign, as the kernel wrote it.
An address of ten zeros, its own or the far one, is written as `*`, as
the kernel wrote it here and in `rose_nodes`.  The line names the ROSE
interface that has the socket's address, or `???`.  The circuit's
logical channel is in three hexadecimal digits, and is 0 for a socket
with no call.  The state is as the kernel numbered it: 0
ready, 1 placing a call, 2 clearing one, 3 connected or answered by
`SIOCRSACCEPT`, 4 waiting for a reset to be confirmed, and 5 holding a
call ringing under `ROSE_DEFER`.  Once the socket is connected,
`CircuitStat` gives the state of its call, the time left on the call's
timer, which is written in whole seconds, and the time left before the
call is cleared for being idle, which is written in whole minutes before
the idle timeout.  A socket the program has closed is in state 2 even
while packetd is still sending what the program wrote, and its timer is
0 until packetd has sent the clear and T3 runs.  While a call is being
placed, the timer is what is left of T1, which lsockemud counts down
itself.  It starts from the `ROSE_T1` the socket had at `connect`, when
packetd reports that it has asked a neighbor for the call, and starts
again when packetd reports that it has asked another.  T1, T2, T3, the
holdback and the idle timeout are as the socket's options read, the
three sequence numbers and what waits unsent come from `CircuitStat`,
and the inode is last.

The neighbor column gives the number under which `rose_neigh` lists the
neighbor the call runs through.  packetd names that neighbor by its
address and the port of the link it is heard on, and gives it together
with the logical channel: in `CircuitStat` for a connected socket, in
the arrived call for one held ringing, and for a call being placed in
the progress packetd reports each time it asks a neighbor for the call.
A socket closed while its call was being placed keeps the last of these
until packetd has given the call up.  The column is 0 for a socket with
no call, and when no route names that neighbor.  A socket does not keep
these numbers.  When `rose` is opened, the task that writes the files
numbers the neighbors of packetd's ROSE routes, as it does for the other
two ROSE files, and each socket receives the numbers along with the
request for its line.  When packetd cannot be asked for its routes, the
file is still served, with the numbers given so far.

`ax25_route` has a line for each neighbor `NeighborStat` lists, with the
interface whose port it is heard on, or `???`, and its digipeaters.  The
column of the kernel's IP mode is `*`, since lsockemud carries no IP.
`ax25_calls` gives the policy for users without an association, 0 or 1,
and then each association.  Those programs have added come first, the
newest before the others, as in the kernel's file, and those of the
configuration follow in its order.  A uid is written as a signed number,
so that one of 2^31 or more is negative, as it was in the kernel's file.

`nr_nodes` has a line for each node `RouteStat` names, with the first of
its aliases, or `*` when it has none, and at most three of its routes,
the kernel's limit, best first by quality; the route marked in use is
always the first.  packetd can hold two routes to a node through one
neighbor, one learned by INP3 and one from a NODES broadcast, where the
kernel held one, so of the two only the better is listed.  A locked
route's obsolescence is 0, as the kernel wrote it, and so is that of a
route packetd learned by INP3, which has no obsolescence count.

`nr_neigh` has a line for each neighbor to which `NeighborStat` gives a
NET/ROM quality.  The line gives the AX.25 interface whose port the
neighbor is heard on, or `???` when that port is no interface of
lsockemud's; its quality; whether it is locked, as a neighbor whose
quality is configured is; the number of the routes in `nr_nodes` that go
through it; and its digipeaters.  The kernel numbered each neighbor as
it learned it, and `nr_nodes` names a route's neighbor by that number.
lsockemud numbers a neighbor, by its port and address, from 1 in the
order either file first names it, and keeps the number while it runs, so
the two files agree whichever is read first.

`rose_nodes` has a line for each node of packetd's ROSE routes, as the
kernel kept them.  The routes whose prefixes agree in the number of
digits they match, and in those digits, are one node.  It is written
with the first route's prefix, that number of digits as the mask, and
the neighbors of at most three of its routes, the kernel's limit, in the
order packetd gives them.  The nodes that match more digits come first,
as the kernel ordered them so that the first match was the best.

`rose_neigh` has a line for each neighbor a ROSE route names, in the
order the routes first name it.  The line gives its number; its
callsign; the AX.25 interface whose port the route names, or `???`; the
count of the nodes in `rose_nodes` that list it; and, from
`NeighborStat`, the calls that hold a channel to it, whether packetd is
the `DTE` or the `DCE`, whether the restart has completed, the whole
seconds left before the restart is sent again (`t0`) and before the
neighbor is no longer out of order (`tf`), each 0 while that timer is
not running, and its digipeaters.  A neighbor for which packetd reports
no ROSE state is a `DTE` that has not restarted, with no calls.  The
count of nodes is 0 when each of its routes goes to a
node that already lists three other neighbors.  The kernel numbered ROSE
neighbors separately from NET/ROM ones, and so does lsockemud: from 1,
by port and address, in the order packetd's ROSE routes name them when
any of the three files is opened, each number kept while lsockemud runs.

`rose_routes` has a line for each call packetd switches from one neighbor
to another, the one switched last first.  The line gives the calling side
and then the called side, each as the logical channel in hexadecimal, the
ROSE address and callsign of the station at that end, and the number
`rose_neigh` gives the neighbor.  An address of ten zeros, or a callsign
the call does not give, is written `*`.  A neighbor no ROSE route names
has no number and is given as `00000`.  A side that is gone while the
other's clear is not yet confirmed has channel `000`, `*` for the address
and the callsign, and neighbor `00000`.

### Modules

| Module | What it holds |
|---|---|
| `config` | The configuration above, parsed into types that cannot hold an invalid interface or neighbor |
| `linux` | The kernel's side of the interface without IO: the `sockaddr` forms of each family read from bytes and written as them, the octets of a frame on a packet socket, the option and ioctl structures, the `errno` each failure becomes, the text of each `/proc/net` file |
| `associations` | The table of associations and the policy for users with none, which `bind`, the ioctls and `ax25_calls` share under one lock |
| `interfaces` | The interfaces, each with its MTU: by name, by index, by address; and which of them has a NET/ROM or ROSE address the station is not configured with |
| `socket` | One socket's state without IO, for each family and type: what each request does to it and what it answers |
| `names` | The endpoints lsockemud holds, each with the sockets bound to it, and which socket receives a call or a frame |
| `circuit` | The task of a socket that carries circuits, written once for AX.25, NET/ROM and ROSE: holding the name its use needs, placing a call, listening and answering, holding a call still ringing, and carrying packets, qualified data among them, between the pair and the circuit |
| `datagram` | The task of an AX.25 datagram or raw socket: holding its name, sending an unconnected packet for each `sendto` and each `write` once connected, and delivering the UI frames its name's task passes it |
| `monitor` | The task of a packet socket: packetd's monitor and raw frames |
| `pair` | A socket pair's end as a task uses it: messages with descriptors attached or a stream's octets, in both directions, the end of what the program reads, and the program's closing |
| `serve` | The service socket: accepting connections, reading a request, finding its socket, writing the reply |
| `files` | The files of `/proc/net` and `/proc/sys/net`: asking packetd, or the table of sockets, for what each holds, and the task that keeps the numbers of NET/ROM and ROSE neighbors, writes `nr_nodes`, `nr_neigh`, `rose_nodes` and `rose_neigh` with them, and gives them to the ROSE sockets for `rose` |
| `routes` | The changes the routing ioctls ask of packet.v1's Control service, on packetd's control socket, and how each is made: reading `NeighborStat` to keep what packetd has configured for a neighbor, then `NeighborAdd`, `NeighborRemove`, `RouteAdd` or `RouteRemove` |

`linux` and `socket` are the functional core, together with the
bookkeeping in `names` of who holds which name.  Each is given what
happened and returns what to do, and none opens anything.

For each circuit family, `names` runs one task that binds and releases
that family's names at packetd.  It also runs one task for each held
name.  That task owns the name's endpoint, places the calls made from
it, and receives what arrives there.  It keeps the sockets listening at
its name, each with the order in which it bound the name, and passes a
call to the one bound last that still listens.  It keeps the datagram
and raw sockets bound to its name the same way.  With each it keeps
which frames the socket accepts, which a datagram socket's `connect`
changes, and it passes each UI frame to the sockets chosen by the rules
under "Names and dispatch".

Each socket is one task that owns its state and its end of the pair.
Through its `Handle`, `serve` passes it requests and `files` asks it for
its line in `ax25`, `nr` or `rose`, which its state writes.  For
`SIOCAX25CTLCON` the table asks each AX.25 socket in turn whether it
holds the circuit named.  It asks from a task of its own, so that the
socket that asked is free to answer when the circuit is its own.  A
listening socket's task decides about each call it is passed, answers
it, and has the table make the new socket as it makes any other.

The three families that carry circuits differ in what a request means,
which name it needs held, what is dialed, how a call is answered and how
a packet read from the program becomes one on the circuit.  All of that
is decided in `socket`'s state for the family.  The task in `circuit`
does what was decided, with packet.v1's client types for the family, and
is the same code for each.

## Where lsockemud departs from the kernel

* The kernel refused `SOCK_STREAM` in all three families with
  `ESOCKTNOSUPPORT`, and lsockemud makes a stream socket.  What follows
  about a connected socket is about sequenced-packet sockets; "Stream
  sockets" says what differs on a stream.
* Once a circuit has ended, a receive first reads whatever had arrived
  before, and only then gets the error.  A kernel `recvmsg` that entered
  after the end returned `ENOTCONN` at once, and what was waiting was
  never read.  A receive of no octets returns 0, where the kernel's
  returned `ENOTCONN`.  A program that does not link librax25 reads end
  of file instead, and so does a stdio stream over the socket in one
  that does, since the C library's stdio reads without calling `read`.
  That end of file is one empty message, and a second read waits, or
  fails with `EAGAIN`.  A `write` then fails with `EPIPE`, as it did in
  the kernel, but raises no `SIGPIPE`, which the kernel raised, because
  the socket pair's end raises none for a `SOCK_SEQPACKET` socket.
* Whether a receive was already waiting when its circuit ended is
  determined from `CLOCK_MONOTONIC`, read by librax25 in the program and
  by lsockemud.  A Linux time namespace shifts `CLOCK_MONOTONIC`
  (time_namespaces(7)).  If a program runs in another time namespace
  than lsockemud's, its receive may therefore be treated as waiting when
  it was not, or the other way.  It then gets `ENOTCONN` where it should
  have had the circuit's pending error, or the error where it should
  have had `ENOTCONN`.
* An error that `recvmmsg` left pending on a connected socket does not
  stop the messages that follow it.  The kernel's next receive returned
  the error first.  librax25's returns the messages that are waiting, or
  waits for one on a blocking socket, and the error stays pending until
  `SO_ERROR` is read or a `recvmmsg` finds no message.
* A socket whose circuit has ended cannot be connected again: `connect`
  on it fails with `ENOTCONN`, where the kernel let a socket of any of
  the three families be connected again.  A `connect` that fails leaves
  the socket bound and usable, which the kernel did too.
* A `write` on a socket that has never been connected succeeds, since
  the socket pair accepts it, and a `read` waits, where the kernel
  returned `ENOTCONN` for both.  What was written is never sent:
  lsockemud does not read an unconnected socket, and discards what waits
  there when the socket connects.  A program that writes until the
  socket accepts no more blocks, or gets `EAGAIN`.
* An AX.25 `listen` on a socket that is not bound fails with
  `EOPNOTSUPP`, where the kernel let it listen at no address.  So does
  `listen` on a socket that is connecting or connected, which the kernel
  turned into a listening socket.
* A call to an address lsockemud holds is refused, and the caller hears
  DM, when no socket listens there or when more calls than the backlog
  are waiting.  The kernel ignored such a call and left the caller to
  try again, unless the address was an interface's own.  There it
  refused a call the backlog had no room for, and when no socket
  listened, it answered the call itself, to carry IP.
* A `read` or `readv` on a listening socket removes the message `accept`
  would have received, and the call is disconnected, since neither can
  receive the call's socket; the kernel returned `ENOTCONN`.  Any other
  receive gives the call back and fails with `ENOTCONN`.  A blocking
  one, however, waits until a call rings before it fails, as a receive
  on a socket that was never connected waits, and a non-blocking one
  with no call waiting fails with `EAGAIN`, where the kernel failed at
  once.  A call given back waits behind the calls that were already
  waiting, where the kernel's receive removed nothing and left the calls
  in their order.  A call whose circuit ended while it waited is not
  queued again, where the kernel's `accept` still returned it.
* `accept` on a connected AX.25 datagram or raw socket fails with
  `EOPNOTSUPP`, which librax25 decides from the socket's name alone,
  where the kernel first found the socket connected and returned
  `EINVAL`.
* `connect` on a listening socket fails with `EISCONN`, as it does on
  a listening TCP socket, where the kernel's `connect` stopped
  listening and placed the call.
* `SIOCAX25GETINFO` reports 0 for what waits to be read, which packet.v1
  does not report, and for the time left on T1 and the count of retries
  while a call is being placed.  The kernel's state 2, awaiting release,
  and state 4, timer recovery, are never reported.  For a connected socket
  lsockemud asks packetd for the circuit's status each time, and the
  call fails with the `errno` packetd's refusal maps to.
* A `write` longer than the interface's MTU is divided into packets no
  longer than the circuit's largest, where the kernel refused it with
  `EMSGSIZE`; one longer than 65536 octets ends the socket.
* `AX25_PIDINCL` makes a circuit carry every PID when it is set before
  the socket connects, or on the listener before the call arrives.
  Set on a socket that is already connected, it puts the PID in front of
  each packet, but the circuit keeps the one PID it was made with: a
  packet written under another is dropped, and every packet read has the
  circuit's.
* With `AX25_PIDINCL`, a packet written under a PID that packetd keeps
  for itself, 0x01, 0x08 and 0xCF, or only 0x08 on a call through a
  digipeater, is dropped.  One written under a PID that another client of
  packetd lists at the socket's address, or under 0xCE where packetd does
  FlexNet, ends the circuit, with the pending error `ENETDOWN`.  Frames
  that arrive under such PIDs go to packetd's own protocols or to that
  client, and the socket never reads them.
* An address in a `sockaddr_ax25` is a callsign and an SSID, and seven
  octets that are not one are refused with `EINVAL`, where the kernel
  accepted any seven octets as an address.  The null address in a
  digipeater slot is distinguished from an address, since `bind` gives
  it a meaning: alone in the first slot it binds every port.  In the
  path of a `connect` or a `sendto` it is refused with `EINVAL`, where
  the kernel would have called or sent through a digipeater of all
  spaces.  `bind` checks the count of digipeaters as `connect` did,
  where the kernel's `bind` looked only at whether it was 1.
* A `write` on a datagram or raw socket that is not connected, or one
  that cannot be sent, succeeds and is lost: the pair accepts it, and
  lsockemud reads it and sends nothing.  The kernel returned `ENOTCONN`,
  `EADDRNOTAVAIL`, `EMSGSIZE` or the error of its send.  A `sendto` is a
  request and gets the kernel's answer.
* A datagram socket reads the whole information of a frame, and with
  `AX25_PIDINCL` the PID in front of it, where the kernel removed the
  first octet of that.  A frame from a neighbor with the
  `drop_first_datagram_octet` option loses that octet once, when it is
  queued for the program.  Without `AX25_PIDINCL` the kernel removed an
  octet from the queued frame at every call that read it, so a frame
  looked at first with `MSG_PEEK` lost one octet to that call and
  another to the read.
* `AX25_PIDINCL` on a datagram or raw socket applies to the frames that
  arrive after it is set.  lsockemud puts a frame in the form the program
  reads when the frame arrives, where the kernel did so when the program
  read it.  A frame that was waiting when the program set the option is
  therefore read in the form it had without it.
* A datagram written with `AX25_PIDINCL` and no octets has no PID,
  and is refused with `EINVAL`, where the kernel sent a UI frame that
  ended at its control field.
* lsockemud encodes the address attached to a datagram again from what
  packetd decoded, so the reserved bits of each address are set, where
  the kernel copied the octets of the frame's header as they were heard.
* A raw socket bound on every port receives the frames for its address
  from every port.  The kernel compared the device of each raw socket
  with the one the frame arrived on, and a raw socket bound with the
  null address had no device to compare.
* A sequenced-packet socket whose call failed answers a `sendto` to
  the address it called with `EISCONN`, where the kernel, which kept
  that address, answered `ENOTCONN`.
* `SO_BINDTODEVICE` on a socket that is bound is refused with
  `EADDRNOTAVAIL`, the kernel's answer once a socket was connecting,
  where the kernel let a bound socket change its device.  lsockemud
  holds the bound name at packetd on its port, and the port does not
  change under it.
* packetd refuses two combinations of options: a T2 longer than T1, and
  a window above 7 with version 2.0.  The `connect` that carries either
  fails with `EINVAL`, where the kernel accepted them.  A listening
  socket with a T2 longer than T1 refuses each call that rings it, since
  lsockemud answers with the same options.  An option never set reads as
  the kernel's own default, where the kernel read the value its device
  was configured with, since the port's values are part of packetd's
  configuration.  So a socket that never set `AX25_IDLE` reads 0, no
  limit, while packetd disconnects its call once it has carried no data
  for the port's `kill_timeout`, 10 minutes unless the configuration
  says otherwise.  A program that sets `AX25_IDLE`, to 0 as well, has
  the limit it asked for.
* While the call of a blocking `connect` that a signal interrupted is
  still being placed, a `write` or `send` on the socket blocks until the
  call connects or fails, or fails with `EAGAIN` on a non-blocking
  socket or with `MSG_DONTWAIT`.  The kernel failed it with `ENOTCONN`.
  The socket is filled so that `poll` finds it unwritable, as the
  kernel's was, and librax25 does not interpose `write` or `send` to
  answer for it.
* In a program with more than one thread, a signal sent to the process
  while a thread waits in a blocking `connect` can end that wait even
  though another thread handles the signal, since `sigpending` reports
  what is pending for the process as well as for the thread.  The kernel
  gave such a signal to one thread and interrupted only that one, but it
  could have chosen the thread in `connect`, so `EINTR` is a result the
  program could always have had.
* A blocking `connect` fails with `ETIMEDOUT` when lsockemud is running
  but has stopped answering, after the five seconds described above.
  The kernel had no such daemon to wait for.  lsockemud may have
  received the request and gone on placing the call, so the socket can
  still connect after that.
* A handler that leaves by `longjmp` or `siglongjmp` while its signal
  interrupts a request to lsockemud leaves the request's connection
  open in the program, and the memory mapped for it when it was a
  `sendmsg` with sixteen or more buffers.  lsockemud may have carried
  the request out.  The kernel's call left nothing behind.  A jump out
  of `accept` or a receiving function that is waiting leaves nothing
  open, because they wait in the real `recvmsg` and not in a request.
  Nor does a jump out of a blocking `connect`, which runs the handler as
  the last thing it does.  By then it has closed the descriptor it
  watches signals with and both of its connections to lsockemud, and has
  restored the mask the program called it with, so the jump leaves
  blocked the same signals as a jump out of a handler after the kernel's
  `connect` did.  lsockemud goes on placing the call, as the kernel did.
* The timer options of all three protocols accept any number of seconds
  from 1, and `AX25_IDLE`, `NETROM_IDLE` and `ROSE_IDLE` any number of
  minutes, where the kernel's upper limit depended on the rate of its
  clock.  A timer longer than packetd allows runs as packetd's longest,
  and `getsockopt` still gives the value set.  The longest is five
  minutes for `AX25_T1` and `AX25_T2`, a day for `AX25_T3`, an hour for
  `NETROM_T1`, `NETROM_T4`, `ROSE_T1`, `ROSE_T2`, `ROSE_T3` and
  `ROSE_HOLDBACK`, and a day for each idle timeout.  A T2 is compared
  with T1, as described above, after both are shortened this way.
* `AX25_BACKOFF` is accepted and changes nothing; packetd chooses its
  own backoff.
* A `connect` with `AX25_IAMDIGI` set sends every digipeater up to the
  last one marked as repeated with the repeated mark, whether or not its
  own mark was set, where the kernel sent each with the mark it was
  given.  Setting or clearing the option on a socket that already
  listens can fail, with `EADDRINUSE` when another client of packetd
  holds the name it would then listen under, where the kernel's
  `setsockopt` could not.  A sequenced-packet socket of a protocol other
  than text that connects through a digipeater marked is refused with
  `EINVAL`, since a call placed for another station carries text; the
  kernel placed it under the socket's protocol.  A datagram or raw
  socket ignores the marks, where the kernel sent its frames with them.
* `SIOCAX25GETUID`, `SIOCAX25ADDUID` and `SIOCAX25DELUID` fail with
  `EINVAL` when the address is not a callsign.  The kernel compared and
  kept whatever octets the address had.
* A NET/ROM route to a node (`SIOCADDRT` or `SIOCDELRT` with
  `NETROM_NODE`) is refused with `EOPNOTSUPP`, since packetd learns
  nodes from broadcasts and accepts none from a client.  `SIOCNRDECOBS`
  succeeds and does nothing, since packetd ages its own table.
* Forwarding between ports (`SIOCAX25ADDFWD`, `SIOCAX25DELFWD`), device
  parameters (`SIOCAX25DEVCTL`) and everything under `/proc/sys/net`
  but `netrom/link_fails_count` and
  `netrom/obsolescence_count_initialiser` belong to packetd's own
  configuration and are not offered.  Those two files are served for
  reading, cannot be written, and hold the kernel's defaults whatever
  packetd's configuration says.
* The operator may forbid changes to routes and neighbors, with
  `allow_routing_updates #false` in the `lsockemud` stanza.  `SIOCADDRT`,
  `SIOCDELRT` and `SIOCRSCLRRT` then fail with `EPERM` for every caller,
  the superuser included.  The kernel refused only a caller without
  `CAP_NET_ADMIN`.
* packetd keeps one table of neighbors, where the kernel kept AX.25
  routes, NET/ROM neighbors and ROSE neighbors separately.  A neighbor
  added by one family's `SIOCADDRT` keeps what packetd has configured
  for it otherwise.  An AX.25 route changes the digipeaters and keeps
  the mode and NET/ROM settings, and a NET/ROM neighbor changes the
  quality and keeps the digipeaters, the mode and whether INP3 measures
  it.  An AX.25 or NET/ROM `SIOCDELRT` removes the neighbor for every
  family, and is refused with `EBUSY` when a ROSE route still names the
  neighbor.
* A NET/ROM neighbor's quality is 1 to 255, the range packet.v1 accepts;
  0 and anything above 255 fail with `EINVAL`, where the kernel accepted
  any number.
* `SIOCAX25OPTRT` sets nothing, since lsockemud carries no IP and
  packet.v1's neighbor has no IP mode: the default is accepted, and the
  datagram and virtual-circuit modes fail with `EOPNOTSUPP`.  It answers
  whether or not packetd has the neighbor, where the kernel answered 0
  without reading the command when it had no such route.
* A ROSE neighbor added for a route stays configured when the route is
  removed, by `SIOCDELRT` or `SIOCRSCLRRT`.  The kernel forgot a
  neighbor that no route named any more, and `SIOCRSCLRRT` forgot every
  neighbor.
* The device a NET/ROM or ROSE route names must be one of lsockemud's
  AX.25 interfaces, whether or not packetd has its port.  packetd then
  refuses a port it lacks, and the call fails with `EADDRNOTAVAIL`.  The
  kernel refused a device that was down with `EINVAL`.
* With glibc, `read`, and the pass-through of `open`, `open64` and
  `connect`, are cancellation points, as the C library's were, since
  they are made through `__read`, `__open`, `__open64` and `__connect`.
  The other calls librax25 defines are not: `readv`, `recv`, `recvfrom`,
  `recvmsg`, `recvmmsg`, `accept`, `accept4`, `sendto`, `sendmsg`,
  `sendmmsg`, `openat` and `openat64`, for which glibc exports no second
  public name (its `__recv` and `__sendmmsg` are private), and with musl
  every call.  A thread waiting in one of them is not cancelled by a
  deferred `pthread_cancel` until the call returns.  The requests
  librax25 makes of lsockemud are never cancellation points, on purpose,
  so that a cancelled thread cannot leave a connection to lsockemud, or
  a descriptor lsockemud sent, open.  A call that waits for lsockemud,
  such as a blocking `connect` on one of its sockets, is therefore not
  cancelled while it waits.
* `SIOCAX25CTLCON` finds only a circuit that is connected.  A call still
  being placed is not found, and the request fails with `ENOTCONN`,
  where the kernel disconnected or changed the link it was trying to
  make.  A command other than the eight it names fails with `EINVAL`
  before the circuit is looked for, where the kernel answered `ENOTCONN`
  first when no link matched.  After an `AX25_KILL`, a second request
  for the same circuit fails with `ENOTCONN`.  The kernel went on finding
  the link's control block until the program closed its socket, so it
  accepted a second `AX25_KILL`, sent another DISC and left `ENETRESET`
  pending again.
* `SIOCGSTAMP` on an AX.25, NET/ROM or ROSE socket fails with `ENOTTY`,
  because lsockemud keeps no time for the packets it delivers.  The
  kernel answered with the time the last packet was received, or
  `ENOENT` before the first.
* `TIOCINQ` on a listening socket is 1 when a call waits, or on a stream
  socket the number of calls waiting; the kernel's was the length of the
  frame that asked for the connection.
* A packet socket of lsockemud's knows only lsockemud's AX.25
  interfaces.  Under `ETH_P_ALL` it sees none of the kernel's
  interfaces, where the kernel's socket saw every one, and nothing of a
  NET/ROM or ROSE interface.  Binding to one of those, or sending to
  one, fails with `ENODEV`, or with `ENXIO` for a `sendto` by index.
* A frame sent on a packet socket must be one packet.v1 can carry and
  packetd will send.  The program's octets are read as an AX.25 frame
  whose command and response bits disagree and whose I and S frames are
  numbered modulo 8.  Any other octets fail with `EINVAL`, where the
  kernel checked no more than the addresses of a short frame.  A frame
  whose source, or whose digipeater marked as repeated, is not an
  address lsockemud holds at packetd is refused with `EADDRNOTAVAIL`,
  where the kernel sent any frame.  A KISS command other than data,
  which the kernel passed to the TNC to set its parameters, fails with
  `EOPNOTSUPP`, because the port's parameters are set in packetd's
  configuration.
* A `SOCK_DGRAM` packet socket sends only under `ETH_P_AX25`, writing
  the frame as a `SOCK_RAW` socket does, and any other protocol fails
  with `EPROTONOSUPPORT`; the kernel put a UI header from the
  interface's own address before an IP or ARP datagram.  `bind` to a
  protocol other than `ETH_P_AX25` or `ETH_P_ALL` fails with
  `EPROTONOSUPPORT` as well, where the kernel accepted it and delivered
  nothing an AX.25 interface heard.
* A `write`, or a `send` with no address, on a packet socket is never
  sent: the pair accepts it and lsockemud does not read it.  The kernel
  sent a `SOCK_RAW` or `SOCK_DGRAM` socket's frame on the interface it
  was bound to, and refused a `SOCK_PACKET` socket's with `ENOTCONN`.
* Under `ETH_P_ALL` a `SOCK_DGRAM` socket receives a frame sent whole,
  the KISS octet and the frame, where the kernel gave it what followed
  the header the sending protocol had marked.
* Of the packet sockets' own options, only membership of an interface is
  accepted.  Rings, versions, auxiliary data, statistics, fanout and the
  rest fail with `ENOPROTOOPT`, and no auxiliary data comes with a
  frame.  Dropping a membership never added succeeds, where the kernel
  answered `EADDRNOTAVAIL`.
* librax25 forwards no `ioctl` on a packet socket, and lsockemud answers
  `ENOTTY` to any that reaches it.  `TIOCINQ` is the length of the next
  frame waiting, as the kernel's answer was.  librax25 learns it by
  peeking at the program's end of the pair with `MSG_TRUNC`, since the
  end's own answer would be the length of every frame waiting together.
  Any other request is the real call on that end: `TIOCOUTQ` counts the
  memory charged for what the program has written and lsockemud has not
  read, and `SIOCGSTAMP`, which the kernel answered with the time the
  last frame was received, fails with `ENOTTY`.
* `bind` to an interface whose port packetd lacks succeeds on a packet
  socket, which then receives nothing until the port is there; the
  kernel left `ENETDOWN` for `SO_ERROR` when the device was down.
* A NET/ROM call comes from the station's NET/ROM node as packetd's
  identity names it.  The kernel sent the address of the interface the
  socket was bound to, so an interface with another address than the
  node's does not change where a call appears to come from.
* `NETROM_T2`, the delay before an acknowledgment, is accepted and read
  back and changes nothing, because packetd has no such setting for a
  circuit.
* A file lsockemud serves under `/proc/net` or `/proc/sys/net` holds the
  text it had when it was opened.  The kernel wrote the text as it was
  read, so a program that kept the descriptor and went back to the start
  read the file as it was then.  From lsockemud it reads the old text
  again, and must open the file again to see a change.
* `ax25_route`, `nr_nodes`, `nr_neigh`, `rose_nodes`, `rose_neigh` and
  `rose_routes` fail to open with `ENETDOWN` when packetd cannot be
  asked, where the kernel's files always opened.  A program that takes a
  missing file to mean a kernel without the protocol will report that.
* The device in `ax25_route`, `nr_neigh` and `rose_neigh` is `???` for a
  neighbor on a port of packetd's that is no interface of lsockemud's.
  In the kernel each of these had a device, and only `rose_neigh`'s
  `RSLOOP-0` was written with `???`, so a program that looks the device
  up finds none for such a neighbor.
* `ax25` has no line for a link that carries IP.  The kernel made such a
  link itself, and listed it as it did one to a NET/ROM or ROSE neighbor.
  Here ipgated makes it, as a client of packetd's, and neither lsockemud
  nor packetd's list of links to neighbors has it.
* Snd-Q in `ax25`, `nr` and `rose` counts the packets packetd has not
  sent on a connected circuit, and is 0 for any other socket.  The
  kernel's was the memory charged for what the socket had written, in
  octets with the overhead of each buffer.  Zero means in both that
  nothing waits to be sent, except that lsockemud does not count what
  the program has written and lsockemud has not read yet.  Any other
  number is of packets and not of octets.
* The T1 column of `ax25` is the socket's `AX25_T1` option.  The kernel
  wrote the T1 in use, which it recalculated from the round trip and the
  count of retries, so there the column fell on a fast link and rose
  while a frame was retransmitted, and here it does not change.
* The first column of `ax25` is the socket's cookie, where the kernel's
  was the address of its control block in a hashed form.  Either
  distinguishes one line from another, and neither can be used for
  anything else.
* In `ax25`, every digipeater up to the last one marked as repeated has a
  star, where the kernel starred only those whose own mark was set.  With
  the second of two digipeaters alone marked, the kernel wrote
  `A-0,B-0*` and lsockemud writes `A-0*,B-0*`.
* A socket closed on a circuit keeps its line in `ax25`, `nr` or `rose`,
  in state 2 with the inode 0, until packetd reports that the circuit
  has ended, as the kernel's kept it until the far end answered the
  disconnect or the attempts to send it ran out.  When the socket was
  closed, the kernel discarded what it had not yet sent.  lsockemud
  sends it before the disconnect, so the line can stay longer, with a
  Snd-Q that falls as the data is acknowledged.  `SIOCAX25CTLCON` finds
  such a circuit as the kernel's did.  An `AX25_KILL` removes its line
  at once, though packetd may still be disconnecting it.
* The T1 in `nr` of a socket made for an arrived call is the
  listening socket's `NETROM_T1`.  The kernel lowered it to the timeout
  the caller proposed, when the call proposed one of 5 seconds or more
  that was below the listener's.
* `nr_neigh` counts no failures for any neighbor, since packetd reports
  none, and the route `nr_nodes` marks in use is the best by quality,
  where the kernel marked the one it was using.
* The numbers that `nr_nodes` and `nr_neigh` share, and those that `rose`,
  `rose_nodes` and `rose_neigh` share, are given when one of the files is
  first opened with the neighbor in it, and kept while lsockemud runs.
  The kernel gave a neighbor its number when it learned it, and another
  if it forgot the neighbor and learned it again.  A greater number
  therefore does not mean a neighbor learned later, and the numbers start
  again when lsockemud does.
* `ax25_route` and `nr_neigh` list neighbors in packetd's order, port by
  port and by address within a port, and `nr_nodes` lists nodes by their
  callsigns.  The kernel put the newest first in each, so with lsockemud
  the first line is not the latest route, neighbor or node.
* `nr_neigh` has a line for a neighbor only while `NeighborStat` lists
  it, which it does for one that is configured and for a station heard
  within a day, up to 256 stations on a port.  `nr_nodes` can still give
  the number of a neighbor that is neither, and a program that looks
  that number up in `nr_neigh` finds no line; the kernel listed every
  neighbor a node's route went through.
* An obsolescence of 0 in `nr_nodes` meant in the kernel a route set by
  hand, which never aged.  lsockemud writes it for a locked route and
  also for one packetd learned by INP3.  Such a route has no
  obsolescence count, and is removed when the neighbor withdraws it or
  the link to the neighbor is lost, so a program that takes 0 to mean
  permanent is wrong about it.
* An alias with a space inside it is written so in `nr_nodes`, and a
  program that splits the line on white space then reads every later
  column one place off.  The kernel wrote the mnemonic `SIOCADDRT` gave,
  whose octets it did not check, but lsockemud's come from NODES
  broadcasts, and packetd accepts a space in one.
* `ax25` and `nr` report 0 for what waits to be read, and `nr` for both
  ends' circuit indices and ids, none of which packet.v1 reports.  They
  report 0 for the time left on T1 and the count of retries while a call
  is being placed.  The three sequence numbers, the time left on each
  timer and the count of retries are 0 for a circuit between two sockets
  of the station, the sequence numbers in `rose` as well, since packetd
  sends no frames for one and runs no timers.
  The kernel's state 4, timer recovery, is never reported.  The socket
  made most recently comes first in either file, where the kernel put
  first the socket bound most recently.  A socket whose call failed, or
  whose circuit has ended, names no far end, where the kernel kept the
  address it had called or was connected to.
* `rose` reports 0 for what waits to be read, which packet.v1 does not
  report.  It reports 0 for the neighbor of a circuit that runs through
  a neighbor no ROSE route names, which the kernel could not have.  A
  call being placed has 0 for its neighbor, its channel and its timer
  from `connect` until packetd reports that it has asked a neighbor for
  the call, where the kernel chose the neighbor inside `connect`.  The
  timer of a call between two sockets of the station is always 0, since
  packetd carries it with no X.25 call underneath.  The socket made most
  recently comes first, and a socket whose call failed, or whose circuit
  has ended, names no far end, where the kernel kept the address it had
  called or was connected to.
* A neighbor's digipeaters in `rose_neigh` are those `NeighborStat`
  gives it, where the kernel kept those of the route that first named
  it.  Neighbors are listed in the order packetd's routes first name
  them, and nodes of the same mask in the order packetd gives their
  routes, where the kernel put the one added most recently first.
* `rose_nodes` and `rose_neigh` have no loopback node and no `RSLOOP-0`
  neighbor.  The kernel made a node of each ROSE interface's address
  through a neighbor of its own, numbered first, for the calls it
  answered itself.  packetd answers the calls to the station's own
  addresses, and `RouteStat` reports no route for them.  For the same
  reason the kernel's `rose` gave a call between two sockets of the
  station the neighbor 00001, and lsockemud's gives it 00000.
* `ax25_route` lists every neighbor packetd lists, heard or
  configured, where the kernel listed the routes `SIOCADDRT` had added.
* `ax25_calls` has a line for uid 0 when the configuration gives it an
  association, where the kernel refused one with `EINVAL` and never had
  the line.  Each uid is written as the configuration gives it, where the
  kernel translated it to the reader's user namespace, so a program in
  another user namespace reads the uid the configuration means and not
  its own.
* `netromd` has nothing to do.  packetd keeps the NET/ROM routes and
  broadcasts NODES, and an interface's alias is advertised while a
  program listens there, not from `nrbroadcast`.  When it runs, the
  nodes it hears are refused as any NET/ROM route to a node is, and the
  broadcasts it sends go out as the UI frames they are, beside
  packetd's.
* Of two sockets listening with the null callsign at one address, the
  one that began to listen last receives a call, where the kernel gave
  it to the one bound last.
* `connect` from a ROSE socket bound with the null callsign fails with
  `EADDRNOTAVAIL`, where the kernel placed a call from the null
  callsign.
* An AX.25 route to the null callsign, which the kernel kept as the
  default route for its device, is refused with `EINVAL`, since every
  neighbor in packetd's table has an address.
* An X.121 address in a `sockaddr_rose` or a `rose_route_struct` is ten
  decimal digits, and a callsign is an address or the null callsign.
  Five or seven octets that are not are refused with `EINVAL`, where the
  kernel compared any octets with its interfaces and routes.  The
  callsigns and digipeaters of an AX.25 or NET/ROM route structure are
  read the same way.  The null callsign in the path of a `connect`,
  or among the digipeaters of the ROSE socket that connects, is refused
  with `EINVAL`.  A `connect` to the null callsign calls the
  address with no callsign named.
* A ROSE `write` longer than the call's paclen goes as a sequence of
  DATA packets joined with the M bit, and a sequence that arrives is
  read as one record of up to 32639 octets, the most packetd puts
  together.  packetd discards a longer sequence whole, and the program is
  told nothing: the loss appears only in lsockemud's log, at the debug
  level.  The kernel's code for sending a sequence was
  never compiled, and each write went as one DATA packet of up to 65535
  octets; the kernel read each DATA packet as a record, whatever its M
  bit.  When a `write` is longer than the circuit's largest packet,
  lsockemud divides it into writes of that length, each a record of its
  own at the far end.  Qualified data is not divided: a qualified
  `write` longer than the circuit's largest packet is dropped.  A call
  whose neighbor or far end has `message_per_packet` in packetd's
  identity file sends each write as one DATA packet, as the kernel did.
* `sendto` with an address on a ROSE socket is refused with
  `EOPNOTSUPP`, where the kernel sent the data when the address was
  the socket's peer's.
* A call left ringing under `ROSE_DEFER` is cleared by packetd when its
  answer time passes, 60 seconds, and its socket is then as a cleared
  circuit's, with `ETIMEDOUT` pending.  The kernel waited for
  `SIOCRSACCEPT` as long as the caller did.
* `SIOCRSGFACILITIES` on a ROSE socket gives the facilities of the
  socket's call, and once the call has been cleared the node where it
  failed.  The kernel refused the request on every socket.
* `SIOCGIFCONF` lists lsockemud's interfaces with the address 0.0.0.0.
  The kernel left out an AX.25, NET/ROM or ROSE interface that had no
  IPv4 address.
* `SIOCSIFHWADDR` and `SIOCSIFFLAGS` on one of lsockemud's interfaces
  succeed only when they restate its type and address or its flags, and
  change nothing.  Anything else they give, and `SIOCSIFADDR` on an
  `AF_INET` socket whatever it gives, fails with `EPERM`.  The kernel
  let a privileged caller change any of them.
* `SIOCRSSL2CALL` succeeds only when it names the callsign packetd's
  identity already gives the station's ROSE node, and then changes
  nothing; any other callsign is refused with `EPERM`.  The kernel let
  a privileged caller set any callsign, or clear it with the null one.

## Failure

When packetd is unreachable, `socket()` and every request that needs
packetd fail with `ENETDOWN`, and each interface reports that it is
down.  lsockemud
learns that packetd is unreachable by asking it: `socket()` asks for
packetd's ports before it makes the pair, and every other request that
needs packetd fails with what packetd's absence returns.

When packetd restarts, every circuit has ended.  Each connected socket
stays, as a socket whose circuit has ended does, with `ENETDOWN`
pending.  Listening and datagram sockets stay, and lsockemud binds their
names again when it reaches the new instance.

When lsockemud itself stops, every socket's other end closes.  A read on
a sequenced-packet or stream socket then returns nothing, and librax25,
finding no lsockemud to ask, fails it with `ENOTCONN`.  A socket left
from an earlier lsockemud is unknown to the new one, and a request about
it fails with `ENOTCONN`.

## Provenance

| Part | Written from |
|---|---|
| The structures, option numbers and ioctl numbers | The kernel's `include/uapi/linux/ax25.h`, `netrom.h` and `rose.h`, which carry the Linux syscall note, and glibc's `netax25/ax25.h`, `netrom/netrom.h` and `netrose/rose.h` |
| What each call does | The kernel's source before the removal, read for its behavior |
| The `/proc/net` formats | The same source |
| How programs use the interface | ax25-apps and ax25-tools, read as clients of it |
| The technique | Thomas Osterried's description of his own |

No code is taken from any of them.  librax25 and lsockemud were first
written without reading `libax25`'s source.  Since 21 December 2026 the
headers `libax25` installs have been read for the structures and
function signatures a program sees, and its source, with that of
ax25-apps, ax25-tools and FPAC, has been read for facts about how they
behave; `docs/design/linux-ax25-errata.md` records what that found.
`libax25` is built, unmodified, as the library the test programs link.

librax25's own versions of `libax25`'s functions are the exception.
They are written by someone who has not read `libax25`'s source, from
its installed headers, its manual pages and the behavior of the built
library alone.  [libax25-api](libax25-api.md) says how.

## Testing

`rax25-wire` has worked examples with the bytes written out, and
properties of at least 1024 cases that every message and every socket
name reads back as written and that no input panics.

`linux`, `socket` and `names` are tested without IO: a `sockaddr`
given as its bytes binds to the name written in the test, and each
failure is the `errno` the kernel's source gives for it.  The
`/proc/net` files are compared with text the kernel's format strings
produce.

lsockemud's tasks are tested against `urf::packet::double`, a stand-in
for packetd, with the test speaking `rax25-wire` on the service socket
as the library would.

librax25's decisions are tested without IO as well.  In each module that
replaces functions of the C library, functions over plain values read a
socket's name or a reply, and say who answers a request, which `errno`
to return, or what an empty read or a handler means.  Their tests give
literal values and expect literal results.  A submodule named `shell`
reads the caller's memory, makes the calls and carries out what was
decided.  The unit tests do not build it, because it defines the C
library's functions.

The library as a whole is tested by C programs, compiled when the tests
run and linked with it, against a lsockemud run on the double.  Each
makes the calls a real program makes and checks every result and
`errno`.  One of them is started with the socket on its standard input,
as `ax25d` starts a service, and is not linked with the library at all.

Signals in `connect` are tested in both halves and together.  Against a
lsockemud that the test scripts, C programs linked with the library,
preloaded with it and linked statically are sent signals during a
blocking `connect` and during each wait of a non-blocking one, and the
test checks the messages lsockemud receives as well as what the program
prints.  Among the cases are two signals pending at once, a reply that
waits beside a signal, and a lsockemud that stops answering.
lsockemud's own tests send the interruption before and after the call
connects or fails, on each family, and close the connection in its
place.  Then programs of each family interrupt a call that the real
lsockemud is placing on the double, and one is ended by a signal in
`connect`, after which lsockemud must give the call up.

Stream sockets have tests of their own at each of these levels: what
each family decides, a Unix-domain stream pair by itself, calls placed
and answered on the double, and a C program that opens a stream socket
of each family.

A socket closed on a circuit is tested on each family with the
disconnect held back in the double: its line must show state 2 and the
inode 0 until the circuit ends, and on AX.25 `SIOCAX25CTLCON` must
reach the circuit meanwhile.  A socket ended by `AX25_KILL` is tested
with the disconnect held back in the same way: its program must read
`ENETRESET` and have its other requests answered before the circuit ends.

The live tests, under `tools/interop.sh`, build `libax25`, ax25-apps
and ax25-tools from the `unix-ax25-stack` repositories, at the commits
that were the newest in each on 22 December 2026: `a98e2af`, `0ebb5a1`
and `5b4b17b`.  `libax25` is built in its default configuration, the one
that uses the kernel's sockets, and never with
`--enable-userspace-ax25`.  That option makes `libax25` define the
socket calls itself, for `AF_AX25` only, so it would compete with
librax25 for them.  The programs run unmodified.

Two faults in those commits stop a default build, and the script works
around each with the smallest change that lets the build finish.
`libax25`'s `axconfig.c` uses a variable, `axsock_debug`, that only the
userspace build defines, so the script adds the definition.
`kissparms` lists two source files for backends that need functions of
the userspace build, and `kissparms.c` calls nothing in either of them,
so the script builds `kissparms` from `kissparms.c` alone and installs
the one header of the userspace build that `kissparms.c` includes.
`ax25netctl`, in ax25-apps, needs the userspace build as well and is not
built.  The script names each directory it installs into after the
commits it was built from, so a build from other commits is never used
by mistake.

The script also builds ax25-apps, ax25-tools and FPAC, from the same
commits, against librax25 with no `libax25`.  It builds the workspace's
librax25, installs it with `librax25/install.sh` in a directory of its
own, and gives each package's `configure` the flags that
[libax25-api](libax25-api.md#building-a-program-from-source) describes.
`kissparms` is built from `kissparms.c` alone here too.  These builds
are named after librax25's headers as well as
the commit, so a change to the headers builds the packages again.  A
change to the library alone does not, because the programs load it from
the directory it is installed in.  A build that fails is reported as a
missing dependency.

The tests that run programs of these three packages run twice, in two
passes.  In the first pass each program is the one linked with
`libax25`, and librax25 is preloaded into it.  The preloaded library
comes first, so the program's calls to `libax25`'s functions reach
librax25's versions of them as well, and the pass shows that a binary
built for `libax25` works unmodified.  In the second pass each program
is the one built with librax25, and librax25 is not preloaded.  The
program was compiled with the structures, constants and macros of
librax25's own headers, and `libax25` is not in the process, so this
pass shows that librax25 can take `libax25`'s place when a program is
built from source.  Both passes run the same tests with the same
expected results.  A result that differs between them is a defect to
find, so no test asks which pass it is in before it checks one.

The script sets `PROGRAMS_BUILT_WITH` to `librax25` for the second pass,
and the tests' shared support module chooses the programs and the
preload from it.  Two of the tests' own tools stay the same in both
passes.  `cat`, which reads the files under `/proc/net`, is linked with
neither library and always has librax25 preloaded, and a small library
that catches what a daemon writes to `syslog` is preloaded into the
daemons.  `ttylinkd` has librax25 preloaded in both passes as well.  It
calls none of `libax25`'s functions, so ax25-tools' build links it with
the C library alone, and built from source it has the sockets only when
librax25 is preloaded
([libax25-api](libax25-api.md#building-a-program-from-source)).

The script chooses the second pass's tests by test binary: every one
that runs a program of the three packages.  `libax25`, `answer` and
`datagram`, which run only C programs of ours, are in the first pass
only, and so is `built_with_librax25`, whose one test always runs the
`call` built with librax25.  `netrom` and `rose` have tests of `call`
beside tests of C programs of ours, so those C programs run in both
passes, although nothing about them changes between the two.

From ax25-apps the programs are `call`, `listen`, `ax25mond`, `ax25rtd`
and `ax25rtctl`.  From ax25-tools they are those that open an AX.25,
NET/ROM, ROSE or packet socket or change an interface, and those `ax25d`
starts on a socket it accepted.  The programs that work on kernel
devices and line disciplines, such as `kissattach`, are left out.  A
program of ours, linked with that `libax25` and with librax25, lists the
ports `ax25_config_load_ports` loads from an `axports` the test writes.
`libax25` loads every entry, and it must give a device name only for
those whose interface lsockemud serves and whose port the live packetd
has.  `call` connects through lsockemud and packetd to another station,
over AX.25, NET/ROM and ROSE, and exchanges text with it, and `listen`
shows the frames of that exchange.  `call` also sends and receives a file
with YAPP, with our own `call` at the far end (call.md, "Files with
YAPP").  A program of ours that listens
answers a call placed by the other station through its own packetd, and
prints the caller's address that `accept` gave it.

`libax25`'s functions that reach the system are tested in groups.  For
each group a program of ours calls each function and prints what it
returns, one field to a line, and the test compares the whole output
with what `libax25` would have read from the kernel in the same state.
The first group is the three port loaders and every getter of each, with
a port in each file whose interface lsockemud lacks.  The second is each
`read_proc_*` reader, called while lsockemud holds the sockets,
circuits, neighbors and routes the file lists, and printed beside the
file's own text, with `find_link`, `find_neigh`, `find_node` and
`get_call`.  The third is a service that speaks through `libax25io` and
reads `ENOTCONN` once its caller disconnects.  The fourth is
`daemon_start`, after which the program makes and binds a socket in the
process that goes on.  `libax25`'s address functions use nothing of
ours, and a program shows that they work beside librax25.  Each of these
programs is linked with `libax25` ahead of librax25, so it calls
`libax25`'s functions where librax25 has the same ones.  Each is then
linked with librax25 alone and must print the same.  `libax25`'s serial
line functions act on a device and on lock files under `/var/lock`, and
have no test; [libax25-api](libax25-api.md) says how librax25's are
tested.

For NET/ROM both stations' packetds are nodes that broadcast NODES.
Each holds a listener at its node's callsign, since a node that nothing
answers at announces nothing; the far one advertises its alias there and
echoes what it hears.  `call` is given the port named in an `nrports`
the test writes and the far node by its alias and, in a second test, by
its callsign as `nr_nodes` writes it.  The listening program binds
`nr0`'s address, and the other station calls it there and by `nr0`'s
alias, which lsockemud advertises while the program listens.

For ROSE both packetds are ROSE nodes, each with its own X.121 address
and a route to the other's through the other as its neighbor.  lsockemud
has `rose0` at the near node's address and an association for the test's
user, since `call` connects a ROSE socket without binding it and the
kernel bound such a socket to the association's callsign.  `call` is
given the port named in an `rsports` the test writes, and the far
station's callsign and address, where a listener echoes what it hears.
`call` reads `nrports` before `rsports` and complains on its standard
error when there is none, so the test writes both.  The listening
program binds `rose0`'s address and the association's callsign, and the
other station calls it there.  While that call is up, `cat`, started
with librax25 preloaded, reads `rose_nodes`, `rose_neigh`, `rose_routes`
and `rose`, which show the near station's one route, its neighbor
numbered 1, and the call's socket naming that neighbor.

A program of ours writes 600 octets in one `write` on a ROSE socket, and
the far station reads one record of 600 octets, which reaches it in
three DATA packets of 253, 253 and 94 octets.  When the near packetd's
neighbor has `segment_unnegotiated` and `message_per_packet`, and the
far packetd's has `segment_unnegotiated` and `long_data_packets`, each
given before the route that names it, the same write is one DATA packet.
`call` cannot show either, since it writes a ROSE socket 128 octets at a
time.  After the far station clears its call with a cause, the same
program reads `ENOTCONN`, the cause and diagnostic from `SIOCRSGCAUSE`,
`ENOTCONN` from `getpeername` and `EPIPE` from a `write`.

A program of ours that sets `ROSE_DEFER` on its listening socket answers
two calls from another program of ours.  Each is linked with librax25
and served by an lsockemud of its own, and the two lsockemuds are
attached to the two packetds.  The program accepts the first call with
`SIOCRSACCEPT`, and each end reads a line from the other.  For the
second call it sets a cause and diagnostic with `SIOCRSSCAUSE`, writes a
line and closes the socket without accepting the call.  The caller's
`connect` fails with `ECONNREFUSED`, `SIOCRSGCAUSE` gives it that cause
and diagnostic, and neither program receives anything on the second
call.

With no association for the test's user, the listening program binds
`rose0`'s address and the null callsign, the far station calls a
callsign nothing else holds there, and the program prints that callsign
from the accepted socket's `getsockname`.  In a second test the program
also holds a socket bound to `rose0`'s address and `FPAD` without
listening on it, as `fpad` does, and the far station's call to `FPAD`
still reaches the listener with the null callsign.

`ax25d` answers such a call too, and starts the service its
configuration names for any caller on the near port.  The service is a
program of ours not linked with librax25, which greets the caller and
echoes a line, reading and writing the accepted socket as its standard
input and output.  `ax25d` sets the service's groups and user before it
starts it, which only root may, so the test runs it under `fakeroot`,
which makes those calls appear to succeed and interposes on no call that
touches a socket.

`ax25d` also runs `rsdwnlnk` from the same release for an entry `{* VIA
rose}`, as a ROSE node's user access does.  The far station places a
ROSE call to the near node's address for a callsign that no other name
there takes.  The call reaches `rsdwnlnk`, which places an AX.25 call on
the near port from the ROSE caller to the callsign called, through the
far node's address and the callsign its command line names.  That build
marks both digipeaters as repeated and never sets `AX25_IAMDIGI`,
without which the kernel ignored the marks, as lsockemud does.  A
monitor of the far station's packetd therefore hears the call's first
frame, packetd's XID, with neither digipeater marked, and the test
compares the whole frame.  `ax25d` starts a service with an empty
environment, so the entry starts `rsdwnlnk` through `env` with librax25
preloaded and the service socket named.  The same `ax25d` sets no
`AX25_IAMDIGI` on a listener either, so an entry such as `[KZ2X-9* VIA
vhf]` listens as an ordinary station, which the `ax25d` test already
shows.  The live test of `AX25_IAMDIGI` is `fpad`'s, described below.

Two sets of tests interrupt a blocking `connect` with `alarm` while the
live packetd calls a station that never answers.  In the first, a
program of ours does so on each family, once with a handler that
restarts system calls and once with one that does not.  Its output is
compared with what the same program printed on the kernel's own modules:
the result of `connect`, of a second and a third, of `poll`, of
`SO_ERROR` and of a `send`.  The one difference expected is the `send`,
which fails with `EAGAIN` and not with `ENOTCONN`.  In the second,
`ax25_call`, `netrom_call` and `rose_call` are started with librax25
preloaded and a timeout of 5 seconds (`-T 5`).  Each sets an alarm whose
handler writes "*** Connection timed out - aborting" and exits with
status 1 without returning to `connect`, and the test checks that the
program does exactly that when the alarm goes off.  packetd must still
be placing the call at that moment, so the station's configuration sets
the timers that decide it: a T1 of 3 seconds and an N2 of 30 on the
port, an N2 of 10 for NET/ROM and a T1 of 200 seconds for ROSE.

With the same timers a third test leaves `rsdwnlnk`, started by `ax25d`
for a ROSE caller, calling a station that never answers until its own
alarm of 60 seconds goes off.  Its handler returns, and it installed the
handler with `signal`, so `connect` fails with `EINPROGRESS` and
`rsdwnlnk` writes "ERROR: cannot connect to AX.25 callsign, Operation
now in progress" to the caller.  It set `ROSE_QBITINCL` on that socket,
so the first character is taken as the Q bit, and the test checks that
the ROSE caller receives the rest as qualified data when the alarm goes
off.

A program of ours, linked with librax25, sends a UI frame with `sendto`
on a datagram socket, which the other station receives through its own
packetd as an unconnected packet.  It also reads with `recvfrom` on a
raw socket the one the other station sends back, with its source
attached.  `beacon`, started with librax25 preloaded as `ax25d` is,
sends its text once and stays in the foreground (`-s` and `-f`, from its
manual page).  It sends from the address of the port it is given to
`IDENT`, which the manual page names as its destination, and the other
station receives it there.

The programs that set or list something each have a test that runs them
with librax25 preloaded and compares what they print, their exit status
and the text of the `/proc/net` file they change.  They are `axparms`,
`nrparms`, `rsparms`, `nrattach`, `rsattach` and `kissparms`, and the
same tests hold the refusals the departures give.  `axctl` changes and
then ends the connection a running `call` has open.

The daemons, `mheardd`, `ax25mond`, `rxecho`, `netromd` and `ax25rtd`,
are started as they start themselves, in the background, while the far
station sends what they listen for.  Their system log goes to a file of
the test's, through the library the `fpad` test uses.  `ax25mond` reads
its configuration from `/etc/ax25` alone, so its test gives it a mount
namespace of its own with a directory of the test's there.  `ax25rtd`
finds its ports with `SIOCGIFCONF`, learns a route from the far station's
frame, and is given another with `ax25rtctl`, which then lists both.

`ax25d` also starts `axwrapper`, `axgetput`, `axspawn` and `ttylinkd`,
and the far station compares what it is sent.  `bget` and `bput`
transfer a file with the far station on a terminal that `script` gives
them, since they refuse to run without one.  `axspawn` runs under
`fakeroot` and gets as far as `login`, which finds that it is not the
superuser.  No talk daemon answers `ttylinkd`, which waits 30 seconds
for each of two requests, so its test in each family takes a minute.

`fpad`, the daemon of FPAC's ROSE node, is built unmodified from FPAC's
release 4.2.2 against the same `libax25`, configured to keep its files
in `libax25`'s directory as FPAC's README asks.  The test sets up the
two ROSE nodes as for `call`.  Beside the `axports`, it writes a
`fpac.conf` that gives the node `rose0`'s address and packetd's ROSE
callsign, a `fpac.nodes` that names the far node as its neighbor and a
`fpac.routes` with a route to it, and starts `fpad` in the foreground
with librax25 preloaded.  lsockemud has no association for the test's
user here, as a node's superuser has none: the kernel would have given
every socket `fpad` binds the associated callsign, its listener for
every callsign at `rose0`'s address among them.

`fpad` logs to syslog, so the test preloads, beside librax25, a library
of its own that writes each `syslog` line to standard error with its
priority, for the plain calls and the fortified ones alike.  It also
starts `fpacwpd` in the foreground with a database in the test's
directory, since `fpad` keeps asking for its white pages until one
answers.  The far station then places a user's AX.25 call to a ROSE
listener at the far node through the node's `L2call` and the far node's
six-digit address, and hears `fpad`'s two progress lines and its own
line echoed.  `fpad` logs nothing above information, and writes to its
standard output only what it prints in the foreground.  In a second test
the user's circuit carries every PID, and its frame under PID 0xCC
reaches the listener as Qualified data of 0x7F, the PID and the frame's
data, and one comes back.  Another test has the user disconnect and
requires `fpad` to clear the ROSE call.

`fpad` starts FPAC's node program, `fpacnode`, by name, so the tests put
FPAC's `sbin` directory on its `PATH`, as an installed node has it.  The
far station's ROSE call to the node's `L2call` at the near address is
answered by `fpacnode`, whose command list, `Ports` and NET/ROM
neighbors are compared whole.  From `fpacnode` the far station places a
call outward to a ROSE listener at the far address, which hears the user
as its caller and its line echoed.  A ROSE call for a user's callsign at
the node comes out through `fpad` as an AX.25 call on the near port from
the ROSE caller, through the node's `L2call` and the far address, to an
AX.25 listener of the far station, with a line each way.
