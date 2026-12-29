# urf - Userspace RF protocols

This project contains implementations of packet radio protocols
that run in userspace on modern POSIX systems, for use over
amateur radio.

The overall system is architected as a set of layered components
encapsulated into their own programs.  These form a "stack" from
the lowest modulation/demodulation layer, through protocol
implementations, then sessions and a "terminal" layer, up to
applications.

* timberwolf: the software modem
* ipmodemd: the IP modem, which carries frames over UDP and TCP
  as timberwolf carries them over the air
* packetd: the packet protocol stack
* stationd: the station daemon: session management and every
  Internet listener.  It starts the programs above when its
  configuration names them
* applications: programs stationd runs, one process per session

Timberwolf, packetd, and stationd communicate via gRPC, which
provides reliable, sequenced remote procedure calls with
well-typed arguments and return values.  `packet.v1` is to packetd
what BSD sockets are to a kernel's network stack.  stationd
configures packetd and brings it up, on a control socket that is
separate from the one packetd's clients use, and on a station
without stationd, `packetctl` does.

stationd runs a program for each session, attached as the service's
configuration says: a socket pair with stationd's terminal line
discipline, which gives logical lines and simple line editing; a
raw socket pair; or a POSIX pseudo-tty.  The program inherits a
station socket on descriptor 3, `station.v1`, through which it
controls the line discipline, places outgoing calls, and reaches
the station's shared services.

The system is implemented in the Rust language.  Formal models
of protocols, layers, and so forth, and generally implemented in
the TLA+ modeling language.  We use Open Telemetry (OTel) for
monitoring, logging, and metrics tracking.  MQTT is used for a
configurable "monitor" facility.

We provide a node/BBS/chat application, World Wide CONVERS,
mail/message forwarding, a TTY Link operator port, and an APRS
daemon.  An adapter for KISS TNC emulation is also provided.

## Source Layout

The workspace's crates, from the bottom:

* `api/modem`, `api/packet`, `api/station`, `api/messages`,
  `api/aprs`, `api/weather`: the gRPC interfaces to a modem
  (`modem.v1`), to packetd (`packet.v1`), to stationd from the program
  it runs for a session (`station.v1`), to the message store
  (`messages.v1`), to the APRS daemon, and to a weather service.
* `urf`: what every urf program shares: the domain types, the
  station configuration, circuits, the attachment to packetd
  (`urf::packet`), the client of the station socket
  (`urf::stationd`), the monitor, identity and authentication, the
  other SQLite stores, mail routing and its protocols, telemetry and signal
  handling.  `urf/protocol` holds the packet-radio frame types the
  programs share, and `urf/term` the terminal line discipline.
* `internet-utils`: what the servers of the Internet's protocols share:
  the accept loop, TLS, RFC 822 messages, dot-stuffed text, and the
  message store as a tree of files.
* `imap`, `nntp`, `pop3`: the servers that give Internet mail clients
  and newsreaders the messages in the station's store, and `smtp`, the
  server that takes mail from them.  Each is a program that serves one
  connection, and stationd starts it when the connection arrives.
* `ftp`, `sftp`: the servers that give a client the message store as
  read-only files.  `ftp` is a program that stationd starts for each
  connection, and `ssh` starts `sftp` for a client that asks for it.
* `finger`: the program that serves one finger connection, started in the
  same way.
* `term`: the program that answers one call over the air for a program
  that reads and writes a terminal or a socket.  stationd starts it for
  a `spawn` service.
* `isp`: the gateway that exchanges the station's mail with an Internet
  provider by SMTP and POP3, which stationd runs too.
* `relay`: the FBB relay port, where a client forwards mail to the
  station or calls out through it.  It too is a program that stationd
  starts for each connection.
* `chatd`: the service that has the chat and CONVERS conferences: who is
  in each, their links to other nodes, and the hub that publishes what is
  said.  stationd starts it.  `chatd/client` is the library by which the
  other programs ask it.
* `messagesd`: the service that keeps the station's messages and its
  forwarding history, applies the BBS's rules about messages and decides
  what each forwarding partner is sent.  stationd starts it.
  `messagesd/client` is the library by which the other programs ask it,
  with the BBS's operations on the messages.
* `rfmsgsfwd`: the program that calls one forwarding partner and exchanges
  messages with it.  stationd starts one for each call.  `forward` is the
  library of the FBB, DIDADIT and ABTP protocols that it shares with the
  programs that answer a partner.
* `telnet`, `ssh`: the programs that serve one telnet or SSH connection.
  Each logs the caller in and runs the program of the service that the
  caller reached.  stationd starts one for each connection.
* `timberwolf`: the software modem, with its DSP, framing, audio
  and GPU crates beneath it (`timberwolf/modem`, `timberwolf/l2`,
  `timberwolf/audio`, `timberwolf/gpu`) and `timberwolf/testutil`.
* `packetd`: the packet protocol stack, over its sans-IO protocol
  crate `packetd/protocol`.  Its binaries are `packetd`, `packetctl`,
  `ipmodemd`, `call` (places a call through packetd) and `ether` (a
  modem with no radio, for tests).  `testkit` is what the
  live tests share.
* `interop`: the tests that start other programs, with a test binary for
  each peer.  `tools/interop.sh` runs them.
* `stationd`: the station daemon: it listens on packetd and on TCP,
  routes each session by destination, runs a program for it, starts the
  modem, `ipmodemd`, packetd and the services, calls the forwarding
  partners, starts a program for each connection from the Internet, and
  hosts the beacons and the slots of the ttylink operator port.
  `stationd/session` is the library that runs the program of a session,
  which stationd shares with the other programs that start one.
* `webd`: the web server: the status and administration pages, webmail
  and the web terminal.  stationd starts it and passes it each HTTP
  connection.
* `ubbnode`: the node, BBS, chat and CONVERS program, which stationd runs
  once per session.
* `aprsd`, `kissemud`: the APRS daemon and the KISS TNC emulator.
  `aprsd/client` is the library by which the other programs ask aprsd.
* `ipgated`: IP over AX.25, NET/ROM, ROSE and ARNGLL on a TUN or TAP
  device.
* `lsockemud` and `librax25`: Linux's AX.25, NET/ROM and ROSE sockets
  without the kernel.  `librax25` is the C library that gives an
  unmodified program those sockets by asking `lsockemud`, which serves
  them through packetd.  It is also gaining the functions of the
  `libax25` library, so that a program does not need that library too.
  `librax25/wire` holds the messages the two exchange.

One configuration, `station.kdl`, describes the station to stationd
and ubbnode.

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

## AX.25 over IP

`ipmodemd` is an IP modem.  Its channels carry packetd's frames to
other stations over UDP (AXUDP) or over TCP, using both IPv4 and
IPv6, as timberwolf's carry them over the air.  Its configuration
file names the stations on each channel and says where each one is.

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
be Timberwolf or ipmodemd, using a standardized set of gRPCs.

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
against directly.  packetd therefore offers `packet.v1`, a gRPC
interface modeled on BSD sockets, and stationd uses it as a host's
programs use sockets: it listens and accepts on packetd for every
address a service names, and on the host's IP stack for telnet,
SSH, HTTP and the Internet mail and information protocols, both
IPv4 and IPv6.  It routes each session by the address called, and
runs the service's program for it, one process per session, in the
manner of ax25d.

stationd also provides a terminal abstraction modeled on the Unix
TTY layer.  It is configurable, and handles buffering, line
accumulation and line ending translation, simple editing, and so
on.

The session-level protocols are implemented in `stationd`, and not
in `packetd`, because they are logically session-oriented, and not
lower-level.  To use a rough analogy to Unix-style TCP/IP
implementations, the protocols in `packetd` would be implemented as
part of the operating system's network stack, whereas telnetd and
sshd are userspace applications that are consumers of the sockets
API.

An astute reader may observe that while this is true for network
protocols, the terminal layer implemented in `stationd` is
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
transfer of data between two stations: the station socket's
`Tty` service is provided for that, analogous to changing TTY
state with the POSIX `termios` interface.

## Applications

Additionally, we provide a suite of programs that use these
components, including a node application, a BBS, and
implementations of application-level protocols include BPQ-style
Chat, JNOS-style world-wide CONVERS, mail forwarding with
hierarchical addressing, and several experimental/new programs.

The BBS/Node/Chat application provides an FBB/BPQ-like interface
for interactive users, and also supports FBB-style batch
message transfer.  We support "DIDADIT" file transfers, and
the station's FTP and SFTP servers can be used to download
message, file, and bulletin data over the Internet.

A caller at the station's TTY Link address talks keyboard to
keyboard with the operator, who takes calls on the station's SSH
operator port, one SSH channel per call.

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

## Building and Installing

The build needs Rust 1.95 or later, the Protocol Buffers compiler
(`protoc`), `cmake`, `pkg-config` and a C compiler.  On Linux it
also needs the ALSA development files, which are timberwolf's.
The TLS library, ZeroMQ and SQLite are compiled in, so nothing
else has to be installed for them.

A station runs the programs of these packages:

```sh
cargo build --release \
    -p stationd -p ubbnode -p packetd -p timberwolf \
    -p userd -p messagesd -p chatd -p webd \
    -p urf-telnet -p urf-ssh -p urf-sftp -p urf-rf-term \
    -p urf-finger -p urf-smtp -p urf-pop3 -p urf-imap -p urf-nntp \
    -p urf-ftp -p urf-relay -p rfmsgsfwd
```

A package named `urf-foo` builds the program `foo`, and `packetd`
builds `ipmodemd`, `call` and `packetctl` as well as itself.  A
plain `cargo build --release` builds these and everything else
in the workspace.  `aprsd`, `ipgated`, `kissemud` and `lsockemud`
are built the same way by a station that wants them.

The programs go in three directories.  The daemons go in `sbin`,
the programs a person runs at a shell go in `bin`, and the
programs that another program starts for one connection, session
or call go in `libexec/urf`:

```sh
sudo install -d /usr/local/sbin /usr/local/bin /usr/local/libexec/urf
cd target/release
sudo install -m 755 \
    stationd packetd ipmodemd timberwolf userd messagesd chatd webd \
    /usr/local/sbin/
sudo install -m 755 call packetctl /usr/local/bin/
sudo install -m 755 \
    ubbnode telnet ssh sftp term finger smtp pop3 imap nntp ftp \
    relay rfmsgsfwd \
    /usr/local/libexec/urf/
```

`aprsd`, `ipgated`, `kissemud` and `lsockemud` are daemons too and
go in `sbin`.  stationd finds the daemons it starts in the
directory of its own program.  The others are found in the
directory that the station's configuration file names as
`libexec`:

```kdl
station {
    libexec "/usr/local/libexec/urf"
}
```

A station without that line has all of its programs in one
directory.  `libexec/urf` holds programs named `ssh`, `telnet` and
`ftp`, which are the station's servers, so it stays out of `PATH`.
`docs/stationd/design/install-layout.md` says why the programs are
divided this way.

Nothing else has a fixed place.  stationd is given the path of
the station's configuration file, and that file names the
directory for the station's sockets, the directory for its
state, and the configuration file of each program stationd
starts.  `docs/stationd/stations/kz2x` is a complete station to
start from: its five configuration files, what each holds, and
a systemd unit that runs it as an unprivileged user, with its
state in systemd's state directory and its sockets in systemd's
runtime directory.
`docs/stationd/config.md` describes the station's file.

Each program checks its own file and says what it read:

```sh
stationd --check station.kdl
packetd --check packetd.kdl
ipmodemd --check ipmodemd.kdl
timberwolf --check timberwolf.kdl
```

`stationd --check` also prints the path of every program the
station would start, and fails if one is missing or cannot be
executed.

A new station has no sysop until `userd add-sysop CALL
station.kdl` names one.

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
