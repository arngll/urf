# urf - Userspace RF protocols

This project contains implementations of packet radio protocols
that run in userspace on modern POSIX systems, for use over
amateur radio.

The overall system is architected as a set of layered components
encapsulated into their own programs.  These form a "stack" from
the lowest modulation/demodulation layer, through protocol
implementations, then sessions and a "terminal" layer, up to
applications.

* timberwolf: software modem
* axinetd: pseudo-modem implementing AXUDP and AXTCP
* packetd: the protocol implementation daemon
* sessiond: the session and "terminal" management daemon
* applications: using IPC endpoints provided by sessiond

Timberwolf, packetd, and sessiond communicate via gRPC, which
provides reliable, sequenced remote procedure calls with
well-typed arguments and return values.

Applications communicate with the session manager one of a set
of configured mechanisms: raw byte streams, a "terminal"-like
discipline that provides support for logical lines and simple
line editing, or POSIX pseudo-ttys.

The system is implemented in the Rust language.  Formal models
of protocols, layers, and so forth, and generally implemented in
the TLA+ modeling language.  We use Open Telemetry (OTel) for
monitoring, logging, and metrics tracking.  MQTT is used for a
configurable "monitor" facility.

We provide applications implementing a node/BBS/chat service,
World Wide CONVERS, mail/message forwarding, a TTY Link service,
and an APRS interface.  "Adapters" for KISS TNC emulation and
AGWPE services are also provided.

## Source Layout

The workspace's crates, from the bottom:

* `proto/modem`, `proto/packet`, `proto/terminal`, `proto/aprs`:
  the gRPC interfaces to a modem, to the packet protocol layer, to
  sessiond's telnet and SSH sessions, and to the APRS daemon.
* `urf`: what every urf program shares: the domain types, the
  station configuration, circuits, the session interface, the
  attachment to a packet engine, the monitor, the terminal line
  discipline (`urf::tty`), identity and authentication, the SQLite
  store actor, and the accept loop, TLS, telemetry and signal
  handling.
* `timberwolf`: the software modem, with its DSP, framing, audio
  and GPU crates beneath it.
* `packetd`: the packet protocol layer, over its sans-IO protocol
  crate `packetd/protocol`.
* `sessiond`: the session daemon: telnet and SSH, offered as
  sessions on the terminal interface (`proto/terminal`).
* `ubbnode`: the node, BBS, mail and chat application and the
  servers in front of its stores.
* `ttylinkd`, `aprsd`, `kissemud`: the TTY Link service, the APRS
  daemon, and the KISS TNC emulator.

A program depends on `urf` and the gRPC interfaces, never on another
program, and no crate's modules import one another in a cycle; see
[the crate layering](docs/design/layering.md).

## Software Modem

Timberwolf is a software modem that is named in homage to
WB2OSZ's Direwolf, and is generally competitive with it in
terms of ability to decode marginal frames.

At the lowest layer, it supports "standard" 1200 BAUD AFSK
(NRZI), 9600 BAUD G3RUH, and several experimental modulation
schemes.

It generally uses HDLC for framing.  At the protocol layer it
simultaneously recognizes and decodes standard AX.25, FX.25,
IL2P, and ARNGLL, and can encode all of these.

Frame-related RPCs are tagged with the modulation and encoding
types, so that a single instance can respond to all such
protocols on a single RF "channel" simultaneously.

## IP modem

`axinetd` is a server for the AXUDP and AXTCP protocols,
providing support for linking nodes by tunneling AX.25 over
Internet protocols, using both IPv4 and IPv6.

Note that AXIP is not supported: since AXIP merely defines
an Internet protocol type for AX.25 frames encapsulated in IP
datagrams, AXIP shares the downsides of IP (neither sequenced
nor reliable; no port-level abstraction for multiplexing) and
further, is obscure enough that it is often administratively
blocked at network boundaries, and confers no benefit over
AXUDP, aside from omitting 8 bytes for the UDP packet header
per frame; an insignificant savings.

We have no plans to add support for AXIP.  Please don't ask; use
AXUDP or AXTCP instead.

## packetd: The packet protocol layer

Packet protocols, their associated state machines, and logical
"connection" maintenance, are implemented in `packetd`.  Packetd
sends and receives frames on configured modems, which can either
be Timberwolf or an AXUDP/AXTCP adapter, using a standardized
set of gRPCs.

Supported protocols include,

* AX.25
* NET/ROM
* INP3
* ROSE
* ARNGLL

For AX.25, we support both connected-mode AX.25 (with numbered
information frames) as well as unnumbered information frames.

## Session Support

A protocol implementation is useful, but cumbersome to program
against directly.  Thus, we provide a component that manages
logical "sessions" using a more convenient gRPC API modeled on
BSD sockets, and also provides a terminal abstraction modeled
on the Unix TTY layer.  The latter is configurable, and can
handle buffering, line accumulation and line ending translation,
simple editing, and so on.

The session manager also implements the TELNET and SSH protocols
for Internet or IP over RF connectivity, supporting both IPv4
and IPv6.

These are implemented in `sessiond`, and not in `packetd`,
because they are logically session-oriented, and not
lower-level.  To use a rough analogy to Unix-style TCP/IP
implementations, the protocols in `packetd`, would be
implemented as part of the operating system's network stack,
whereas telnetd and sshd are userspace applications that are
consumers of the sockets API.

An astute reader may observe that while this is true for network
protocols, the terminal layer implemented in `sessiond` is
analogous to the kernel TTY driver in Unix-style systems, so why
the seeming inconsistency?

The answer is a matter of programming convenience; both
`telnetd` and `sshd` interact with the TTY layer by accepting
a raw data stream from the kernel networking stack and then
pushing the user data _back through_ the kernel via the
TTY layer.  In this system, that more closely aligns with
keeping the terminal layer in the session manager, where
it can be called directly from underlying session-oriented
protocol handler.  Furthermore, applications may themselves
want to manipulate the state of the logical terminal, for
instance to disable processing while they effect a binary
transfer of data between two stations: a backchannel protocol
is provided for that, analogous to changing TTY state with
the POSIX `termios` interface.

## Applications

Additionally, we provide a suite of programs that use these
components, including a node application, a BBS, and
implementations of application-level protocols include BPQ-style
Chat, JNOS-style world-wide CONVERS, mail forwarding with
hierarchical addressing, and several experimental/new programs.

The BBS/Node/Chat application provides an FBB/BPQ-like interface
for interactive users, and also supports FBB-style batch
message transfer.  We support "DIDADIT" file transfers, and
both the FTP and SFTP protocols can be used to download
message, file, and bulletin data over the Internet.

The user interface for the node and BBS are both highly
configurable, and are inspired by the AS/400, OpenVMS, PRIMEOS,
Multics, and Unix command-line interfaces.  Taking from VMS,
commands are defined by a table that describes the command, its
parameters and qualifiers; taking from PRIMEOS, we provide an
abbreviation facility for the "usual" complement of FBB-style
commands; taking from the AS/400, commands are well-typed; from
Multics we borrow the idea of recursive evaluation of sub
commands, and from Unix we have simple a simple notion of a
REPL as a "shell" with a set of dynamically scoped "environment"
variables.

## Configuration

Each component system is parameterized by a well-defined
configuration specified in the KDL language.  Schemas define
the configuration, and can be used to validate a configuration
file.

## Monitoring, Telemetry, and Logging

We use OTel (Open Telemetry) for these functions, allowing
integration with a number of tools for assessing the overall
state of the system.  Logging is configurable, and can be
minimized (e.g., for standalone, isolated, systems).

## Development Practices

One of the main reasons we began this project, instead of
adopting an existing software suite, was to be aggressive about
the development best-practices.

Code is extensively unit tested (test code is close to, or
greater than, 50% of all code) and integration level test
testing during development and as a part of regular
maintenance.  Property-based testing is used to define the
behavior of some components.

Additionally, we make heavy use of formal methods, both in terms
of modeling protocols and complex state machines (for example in
the handling of receive and transmit windows for AX.25, or in the
session layer) as well as implementing "proofs" of correctness
directly in the code, using e.g. the loom framework, Kani, and
Verus, for example.

We use `git` for durable change management, though some folks
do their day-to-day development using Jujutsu as a layer over
`git`.
