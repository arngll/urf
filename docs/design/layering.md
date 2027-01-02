# Crate layering

This document says what each crate of the workspace is, and what it may
depend on.  The layering is the one that
[code-organization](code-organization.md) designs, and the moves that
document describes have been made.  The last part, "Inside the crates
as they are", describes `urf` and ubbnode as they are in the tree
today.

The workspace is a set of programs that share common libraries.

The common libraries are the `urf` crate and a few crates beside it,
each with one subject.  A library may not depend on any program.

The programs communicate using gRPC interfaces.  Those interfaces
are defined by crates under `api/`.

A program may depend on the libraries and on those interfaces, but never
on another program.

Within `urf`, and within each program, `lib.rs` declares the modules in
the order of their levels.  A module mostly uses modules at or below its
own level.  The levels are not strict, and "Inside the crates as they
are" lists the places where a module uses one above it.

## Layers

From the bottom:

1. **The interfaces**, under `api/`:
   * `api/modem` -- Interface to a modem, e.g. `timberwolf`
   * `api/packet` -- Interface to `packetd`, the protocol provider
   * `api/station` -- Interface to `stationd`.  A program that
     stationd started asks where a service is, and a session's program
     controls the session's terminal; on a socket of its own stationd
     gives the heard list and the station's statistics
   * `api/aprs` -- Interface to `aprsd`, a standalone APRS daemon
   * `api/weather` --- Interface to a standalone weather server
   * One interface for each of the services `userd`, `messagesd` and
     `chatd`, made for what that service does
   Each crate is generated from its corresponding `.proto` file.
   packetd's control interface, on a socket of its own, is designed in
   [control-socket](../packetd/design/control-socket.md).

   Two things pass between programs outside gRPC, both as descriptors
   over a Unix-domain socket: the connections that stationd accepts for
   `webd`, and the connection that packetd makes for the handler of an RF
   call.

2. **`urf-protocol`** (`urf/protocol`): the packet-radio frame types
   that more than one program uses.  These are AX.25's control field,
   modulus, sequence numbers, P/F bits and PID, and NET/ROM's opcodes.
   The crate has no code that reads them from bytes or writes them.
   Programs that need to interact with frames should do so by using
   this crate.

3. **`urf`**: the core library, with what every urf program uses.  It
   is divided by subject, and there is no `urf::types`: a type is in the
   module of its subject.  It should have nothing that belongs to one
   service.  A failed call to a service is an error of that service's
   client (`userd_client::Error`, `messagesd_client::Error`), made from
   `urf::calls::Error`; `urf_store::StoreError` is only the error of a
   program's own store.

   | Module | What it is |
   |---|---|
   | `urf::station`, `urf::port`, `urf::time` | The types every program names: `Callsign`, `Ssid`, `Id` and `Pattern`; a port's `Name` and `Num`; the injected `Clock` and the timestamp formats |
   | `urf::ax25`, `urf::netrom`, `urf::rose`, `urf::flexnet`, `urf::arngll` | One module for each protocol, with its types, the code that reads and writes what stations send each other, and its packet.v1 forms |
   | `urf::ip`, `urf::arp`, `urf::interface`, `urf::geo`, `urf::duration` | IP and ARP over AX.25, with their codecs; a network interface's name; positions on the Earth; and how a length of time is shown |
   | `urf::codec` | The input and error types of every wire parser, here and in packetd's `protocol` |
   | `urf::packet`, `urf::transport`, `urf::handover`, `urf::port_file` | The packet.v1 client: endpoints, dialed calls, circuits, unconnected packets and the monitor; the terms in which a program places a call, and the destination read from the words an operator types for one; passing a connection to another program as a descriptor; and the file in which a program says which addresses it listens on |
   | `urf::circuit` | A circuit as a program holds it (the in-memory pair, `Sender`, `Reader`), what it delivers (`Received`, `Close`), and what joins one to a connection (`relay`, `Queued`) |
   | `urf::monitor` | The monitored frame, and showing and keeping monitored frames |
   | `urf::kdl`, `urf::dial`, `urf::listen`, `urf::retry`, `urf::telemetry`, `urf::shutdown`, `urf::kiss`, `urf::silence`, `urf::hangup`, `urf::tcp` | KDL helpers, gRPC channels and listeners, retrying, tracing setup, signal handling, KISS framing, the limit on how long a peer may send nothing, noticing that the peer of a socket has hung up, and the limits after which TCP ends a connection whose peer is gone or does not read |
   | `urf::yapp` | YAPP, by which a file passes between two stations over a call that is already up, without I/O: its packets, and the steps of the station that sends and of the one that receives |
   | `urf::calls` | The calls a service's client makes, each with a time limit |
   | `urf::session`, `urf::packetd` | Routing a circuit to a session, and the station's attachment to packetd |
   | `urf::stationd`, `urf::service` | The client of the station socket, by which a program that stationd started asks where a service is, with the clients of stationd's heard list and of its statistics; and what every service that stationd runs does the same way |
   | `urf::packet::double`, and a `testing` module beside each shared type | What the tests of several crates share: a packetd for tests to attach to, fixed values, and the proptest `Arbitrary` implementations (feature `test-util`) |

   What `urf` had for one subject leaves it with that subject.  Users
   and login are in `userd` and its client, chat and CONVERS in `chatd`
   and its client, the terminal discipline in `urf-term`, and the TCP
   accept loop and TLS in `internet-utils`.  The station configuration
   is the crate `urf-config` (`config`): its types, its KDL parser and
   schema, the service at each address (`destinations`), and the
   listeners and identity that the configuration gives packetd
   (`packetd`).  It depends on `urf`, and `urf` does not depend on it; a
   program that reads the station's configuration depends on both.
   Mail's types are the crate `urf-mail` (`mail`): a message and its
   header, e-mail addresses, a delivery and its attachments,
   hierarchical addresses, the names of the files that messages are
   served as, and ABTP's keys and passwords.  It depends on `urf`;
   `urf-config`, `userd-client`, `urf-forward` and `messagesd-client`
   depend on it.  A user's profile and a White Pages record are in
   userd's client, and the forwarding history is in messagesd's.

   The client of the station socket, `urf::stationd`, stays in `urf`,
   because every program that stationd starts uses it.  The design does
   not place `urf::transport`, `urf::session` or `urf::packetd` by name,
   and they are in `urf`.  The heard list is stationd's alone: stationd
   keeps it and serves it on a socket of its own, with the time at which
   the station started.  webd and ubbnode look that socket up and ask
   stationd through `urf::stationd::heard` and `urf::stationd::station`.

4. **The libraries beside `urf`**, each with one subject.  They may
   depend on `urf`, `urf-protocol`, the interfaces and one another, and
   never on a program:

   - **`urf-term`** is the terminal discipline.  It has nothing of the
     station in it and depends on nothing of urf's, so that any program
     can link it and behave toward a packet terminal as `ubbnode` does.
   - **`urf-config`** and **`urf-mail`** are described above.
     `urf-config` depends on `urf-mail`, and on chatd's client for the
     name of a CONVERS host.
   - **`urf-store`** (`store`) is the SQLite actor that every store
     runs on, which is safe across processes, with the check of a
     schema's version and the error a store returns.  The programs that
     keep a database depend on it: messagesd, userd and stationd, for
     the heard list.
   - **`internet-utils`** has what the Internet protocol programs
     share: message headers, the line reader and writer, TLS and
     serving.  It depends on `urf-config`, `urf-mail` and the clients of
     userd and messagesd.
   - **`stationd-session`** (`stationd/session`) runs the program of a
     session: which program a service runs, starting it, attaching it
     to the caller's circuit with the terminal discipline, serving its
     station socket, and ending it.  stationd, `telnet`, `ssh`, `webd`
     and `term` start such programs with it, messagesd starts `rfmsgsfwd`
     with it, and `ubbnode` takes from it the control of its own
     terminal.  It depends on `urf`,
     `urf-config`, `urf-term` and userd's client, and on no program.
   - **The forwarding protocols**, `urf-forward` (`forward`): FBB, ABTP
     and the forward session's state machine.  The programs that call a
     partner or answer one use it (`ubbnode`, `rfmsgsfwd` and `relay`),
     and so do messagesd and its client.  It depends on
     `urf-config`, `urf-mail` and userd's client.
   - **A client for each service's interface.**  messagesd's client
     depends on `urf-config`, `urf-mail`, `urf-forward` and userd's
     client; userd's depends on `urf-mail`.  A service's client may
     name another service's types where the programs that use it use
     both: messagesd's client names userd's roles.

5. **Programs**, which depend on the libraries and the interfaces, and
   never on another program:

   - **`packetd`** is the packet protocol stack.  Its crate
     `packetd/protocol` holds the state machines, the NET/ROM routing
     table and INP3, FlexNet's link, its routes and its search for a
     destination, the packet switch's tables and its spanning tree, the
     size of a stream's frames, and ARNGLL's link-layer codec.
     `ipmodemd`, `ether` and `packetctl` are built with it.
   - **`call`** is the terminal program with which a person at a shell
     places a call.  It is a client of packetd and needs `urf` alone.
   - **`timberwolf`** is the modem, with its crates `timberwolf/modem`,
     `timberwolf/l2`, `timberwolf/audio` and `timberwolf/gpu`.
   - **`stationd`** coordinates the station.  It reads the station's
     configuration file, starts the other services in order and restarts
     them, answers lookups, listens for calls and connections, starts a
     handler program for each, and starts the periodic work.  It serves
     no user itself, with two exceptions that run inside it: TTY-Link,
     in which a caller talks with the operator, and `urf-isp` (`isp`),
     the gateway to an Internet mail provider.  packetd, the modem and
     `ipmodemd` run without it.  packetd, `ipmodemd`, the modem, aprsd,
     ipgated and kissemud each read a configuration file of their own.
   - **`userd`**, **`messagesd`** and **`chatd`** are the services that
     outlive a session: users, their sessions and the White Pages; the
     message store, its queue and delivery; and chat with CONVERS.
     **`webd`** is the HTTP(S) server.
   - **The handlers** each serve one call or one connection.
     **`ubbnode`** is the node and the BBS, with its modes; it speaks
     the session interface on an RF call, calls `userd`, `messagesd` and
     `chatd` for what they keep, and places its own calls by attaching
     to packetd.  **`telnet`** and **`ssh`** serve one connection of
     their protocol and run what the station configured for the port.
     **`term`** serves an RF call for a program that knows nothing of
     packetd.  There is one program for each Internet protocol, named
     for it (`smtp`, `nntp`, `imap`, `pop3`, `finger`, `ftp`, and
     `relay` for the FBB relay port); `ssh` starts `sftp` for an SFTP
     channel; and **`rfmsgsfwd`**, which messagesd starts, forwards to one partner.  The name by which other
     stations know ubbnode depends on the mode: the FBB SID
     (`[ubb-…]`), the R: line and the SMTP EHLO name say `ubb`, and the
     chat link version says `unode`.
   - **`aprsd`** is the APRS daemon (docs/aprsd/design/positions.md says
     how it reads a position).  `aprsd/client` is the library by which
     webd and ubbnode ask it, and it has the types of an APRS packet,
     which aprsd and kissemud use too.  **`kissemud`** is the TNC
     emulator.
   - **`ipgated`** carries kernel TUN and TAP devices over packet.v1.
     Like kissemud, it is a client of packetd through `urf::packet`
     (docs/ipgated/design/ip-interface.md).
   - **`lsockemud`** provides Linux's AX.25, NET/ROM and ROSE sockets
     for programs written for the kernel's implementation
     (docs/lsockemud/design/linux-sockets.md).  It too is a client of
     packetd through `urf::packet`, and it also depends on `rax25-wire`,
     described below.  Its configuration is a stanza of the station's,
     which stationd reads too, for the addresses of the interfaces, so
     the parser is in `urf-config`, as `urf_config::lsockemud`.  Its
     packet sockets carry the octets of an AX.25 frame, which it reads
     and writes with `urf::ax25`'s codec.

The codecs are split between two crates according to who needs them.
`urf`'s protocol modules hold those that other programs need as well as
packetd.  The packet interface decodes a monitored frame only as far as
the link layer and leaves its information field to the client, so a
program that shows NET/ROM or ROSE traffic has to read that field
itself, and it does so with the same code that packetd uses.  The AX.25
frame codec is in `urf` too, because AX.25 frames are also read outside
packetd: lsockemud's packet sockets carry them, and
`timberwolf/testutil`'s `decode` checks that a frame is well formed.
The parameters that an XID carries are read there as well; what two
stations settle by exchanging them is packetd's to work out, in
`protocol`.
Only packetd reads and writes ARNGLL's frames, so their codec is in its
`protocol` crate, with the state machines of the link layer.  A program
other than packetd may not use `protocol`.

## Inside the crates as they are

The three sections that follow describe `urf` and ubbnode as they are in
the tree.  `lib.rs` declares a crate's modules in the order of their
levels.  A module mostly uses modules at or below its own, and each
section lists where one does not.

### urf's features

Not every crate needs all of `urf`, so its modules are behind features
and a crate builds only the part it uses.  With no features, `urf`
contains most of the domain types and the codecs, which is all that
packetd's sans-IO `protocol` crate needs.  `full`, the default, contains
everything, and every program uses it but four.  packetd, timberwolf,
kissemud and ipgated select from the features in between:
`telemetry`, `shutdown`, `dial` (a gRPC channel to an `http://` or
`unix:` address), `listen`, `packet-api`, `port-file`, `kdl` (the
configuration helpers and the duration grammar), `retry`, `circuit` and
`tcp` (the limits on a TCP connection, which ipmodemd sets).
`retry` is built on the `backon` crate, because the `backoff` crate is
flagged as unmaintained (RUSTSEC-2025-0012).

packetd handles signals itself, without `urf::shutdown`, because its
port threads are synchronous and watch a flag.  timberwolf has its own
X.25 FCS, in `timberwolf/l2`, apart from the one in packetd's
`protocol`.

### Levels within urf

`urf/src/lib.rs` declares the modules in this order, each level as one
group of declarations.  From the bottom:

1. `station`, `port`, `interface`, `ax25`, `netrom`, `rose`, `flexnet`,
   `arngll`, `ip`, `arp`, `time`, `duration`, `geo`: the domain's
   types, each in the module of its subject, with each protocol's codec.
2. `codec`, `dial`, `handover`, `hangup`, `kdl`, `kiss`, `listen`,
   `packet`, `port_file`, `retry`, `shutdown`, `silence`, `sync`, `tcp`,
   `telemetry`, `transport`, `yapp`: what the codecs share, the plumbing,
   KISS framing, the limit on a peer's silence, the limits on a TCP
   connection, noticing that the peer of a socket has hung up, passing a
   connection to another program as a descriptor, the session
   interface's terms, the packet.v1 client and the YAPP file transfer.  Within the level,
   `kdl` reads a `dial::Address` and a `listen::Listen`, and `packet`
   places a call to a `transport::Endpoint`.
3. `calls`: the calls a service's client makes, each with a time
   limit.
4. `circuit`, `monitor`, `session`: circuits, monitored frames and
   routing a circuit to a session.
5. `packetd`: the station's attachment to packetd.
6. `stationd`, `service`: the client of the station socket that stationd
   gives each program it starts, and what every service that stationd
   runs does the same way.

Four uses go upward.  The protocol modules of level 1 use `codec` and
`packet` of level 2 for their parsers and their packet.v1 forms, and
`packet` uses them in turn.  `ax25` and `packet` use `monitor` of level
4 for the monitored frame.  `session` uses `packetd`, for the error of
a station that is not attached.  `packetd` uses `stationd`, to ask where
packetd is.

Above them all is `fuzz`, the fuzz targets' entry points (feature
`fuzz`).  What tests share is not a module of its own: each shared type
has a `testing` module beside it (feature `test-util`).

### Levels within ubbnode

`ubbnode/src/lib.rs` declares its modules in the same way.  From the
bottom:

1. `definitions`, `sync`: the command definitions and their reader, and
   the mutex and atomics that loom replaces.  `definitions` renders a message
   listing itself.
2. `command`, `commands`, `session`: the command language, the node
   shell's commands, and the session and its modes.  `session::mode`
   holds what a mode is given: `StationView`, `Handles` and
   `ServiceHandles`.
3. `bbs`, `calls`, `capture`, `node`, `terminal`: the applications, the
   calls a session places for its user, the capture of the monitor to a
   file, and the session's terminal.
4. `program`, `wiring`: the program that stationd runs, and the registry
   of application modes built from the stores and services.

`test_util` is above them all, for tests.  One use goes upward:
`session` uses `bbs`, `calls` and `capture` of level 3, for a message
being composed, for the calls a mode places and for the capture that a
mode is given.

ubbnode reaches packetd through `urf::packetd`'s `packetd::Protocol`,
for the monitor, the routing tables and the calls it places (`calls`).
It asks on the station socket where packetd, userd, messagesd, chatd
and stationd's own socket are, and has the heard list and the time the
station started from the last
([session-manager](../stationd/design/session-manager.md)).

## Crates beside the programs

`interop` is the package of every test that starts another program:
LinBPQ, JNOS2, Direwolf, OpenTNC, rax25, the Linux guest, a libax25 program,
FPAC, FluxNet or a daemon of ours.  It is an ordinary member of the workspace, so an ordinary
build compiles it.  The default nextest profile leaves its tests out,
and `tools/interop.sh` runs them with a profile of their own.

`testkit` is a test-only crate.  It holds what the tests of packetd,
stationd, ubbnode, webd, ipgated, lsockemud, the programs that serve one
connection and `interop` share: guarded processes, ports, logs, a telnet
client and packetd fixtures.  The live tests of aprsd and kissemud are
in `interop`.  With its feature `services` it also runs messagesd and userd
inside a test, starts a server's program as stationd does, and has the
mail simulation that the tests of stationd and ubbnode run, with the FBB
half in stationd's tests and the ABTP half in ubbnode's.  testkit
may depend on programs because only tests use it; no library and no
program depends on another program, not even for a feature.  No program
depends on testkit outside its tests.

`testkit-cargo` (`testkit/cargo`) runs `cargo build` for a test that
starts another package's program or links a C program with librax25, and
says which directory the result is in.  It is separate from `testkit`
because librax25's tests use it and depend on nothing of urf's.

`librax25` (library `rax25`) is a C library for programs outside the
workspace that were written for the kernel's sockets, and no crate of
the workspace depends on it.  Such a program is linked with the library
or started with it preloaded.  The library defines `socket`, `bind`,
`open` and the other C library functions through which such a program
would reach the kernel's implementation, and it asks lsockemud about
each call on one of its sockets.  Because it runs inside other people's
programs, it depends only on the `libc`, `rustix` and `flate2` crates
and on `rax25-wire`, and nothing it links may itself call one of the functions
it replaces.  Its tests run C programs built with the library and play
lsockemud's side of the service socket themselves.  The tests that start
a real lsockemud, against urf's test double of packetd, are lsockemud's.

`rax25-testkit` (`librax25/testkit`) is a test-only crate for the tests
of both.  It compiles a C program and links it with librax25, starts the
program and reads what it prints, answers librax25's requests from a
test's script, and sends and receives messages that carry descriptors.
Like librax25, it depends on nothing of urf's.

`rax25-wire` (`librax25/wire`) holds the messages that librax25 and
lsockemud exchange, the names of lsockemud's sockets, and the numbers
and argument layouts of Linux's ioctls and socket options, and both
depend on it.  It is a separate crate because lsockemud cannot depend on
librax25: a program that links the library has its own `socket` and the
other functions replaced, and lsockemud has to make those calls for
real.
