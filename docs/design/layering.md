# Crate layering

This document says what each crate of the workspace is, and what it may
depend on.

The workspace is a set of programs that share a library.  The library is
`urf`, and it knows nothing of any one program.  The programs talk to
each other over gRPC interfaces, which are crates of their own under
`proto/`.  A program may therefore depend on `urf` and on those
interfaces, but never on another program.  Within `urf`, and within each
program, a module depends only on modules at or below its own level, so
no crate's modules form a cycle.

## Layers

From the bottom:

1. **The interfaces**, under `proto/`: `proto/modem`, `proto/packet`,
   `proto/station`, `proto/aprs` and `proto/weather`.  Each holds only
   the code generated from its `.proto` file.  They are the interfaces
   to a modem, to packetd, to stationd from a program it spawned, to
   aprsd, and to a weather server.

2. **`urf-protocol`** (`urf/protocol`): the packet-radio frame types
   that more than one program uses.  These are AX.25's control field,
   modulus, sequence numbers, P/F bits and PID, and NET/ROM's opcodes.
   The crate has no code that reads them from bytes or writes them.

3. **`urf`**: the core library that every urf program shares.  Its
   modules are:

   | Module | What it is |
   |---|---|
   | `urf::types` | Domain types: station identity, ports, NET/ROM, ROSE, ARNGLL and e-mail addresses, an AX.25 frame as the monitor shows it, IP and ARP over AX.25, BBS message words, hierarchical addresses, positions, APRS stations, clocks, and what a circuit delivers (`circuit::Received`, `Close`) |
   | `urf::codec` | Reading and writing what stations send each other: AX.25's frames and address subfield, NET/ROM's headers, frames and NODES broadcasts, ROSE's packets and facilities, IP and ARP headers |
   | `urf::config` | The station configuration and its KDL parser |
   | `urf::circuit` | A circuit as a program holds it: the in-memory pair, `Sender`, `Reader` |
   | `urf::transport` | The terms of the session interface (`Address`, `Protocol`, `Endpoint`, the ports and the status types), at the plumbing level below `urf::packet` |
   | `urf::session` | Routing a circuit to a session: `Destinations`, `Established`, `Info`, `Router` |
   | `urf::packet` | The packet.v1 client: endpoints, dialed calls, circuits, unconnected packets, the monitor, and the identity, neighbors and routes that a station gives packetd as its configuration |
   | `urf::wire` | The parsed form of every packet.v1 message and the conversions both ways, shared by the client and packetd, with the statuses that name a refused field |
   | `urf::packetd` | The station's attachment to packetd over that client: `Protocol`, its listeners, and the identity it derives from the station configuration |
   | `urf::station` | The client of the station socket, which a program that stationd spawns inherits on descriptor 3 ([session-manager](../stationd/design/session-manager.md) 4.4): `Tty`, `Conferences`, `Call`, `Forward` and `Sessions` |
   | `urf::mail`, `urf::chat`, `urf::convers`, `urf::aprs` | The parts of mail that stationd and ubbnode both use (filters, delivery, the BBS and the forward task's handle, with the FBB, B1/B2, ABTP and DIDADIT protocols and the sessions that answer them); the chat and CONVERS wire formats; the APRS client |
   | `urf::monitor` | Showing and keeping monitored frames |
   | `urf::tty` | The terminal line discipline |
   | `urf::identity`, `urf::auth` | Who a caller is, and logging them in |
   | `urf::store` | The SQLite actor that every store runs on, which is safe across processes, and the message, profile, WP, HADR and MHEARD stores |
   | `urf::serve`, `urf::tls` | The TCP accept loop and TLS for every server |
   | `urf::telemetry`, `urf::shutdown` | Tracing/OTLP setup and signal handling |
   | `urf::test_util` | Fixtures for tests in any crate (feature `test-util`) |

4. **Programs**, which depend on `urf`, `urf-protocol` and the
   interfaces, and never on another program:

   - **`packetd`** is the packet protocol stack.  Its crate
     `packetd/protocol` holds the state machines, the NET/ROM routing
     table and INP3, and ARNGLL's link-layer codec.
   - **`timberwolf`** is the modem, with its crates `timberwolf/modem`,
     `timberwolf/l2`, `timberwolf/audio` and `timberwolf/gpu`.
   - **`stationd`** is the station daemon and session manager
     ([session-manager](../stationd/design/session-manager.md)).  It
     listens on packetd and on TCP, routes each caller by destination,
     and spawns one process per session.  It also hosts the chat and
     CONVERS components and publishes their events, and runs forwarding
     and the station's other services, every Internet server, and the
     ttylink operator port.
   - **`ubbnode`** is the per-session program.  It has node, BBS, chat,
     CONVERS, ABTP and gateway modes.  Each run serves one session, on
     standard input and output, with the station socket on descriptor 3.
     The name by which other stations know ubbnode depends on the mode:
     the FBB SID (`[ubb-…]`), the R: line and the SMTP EHLO name say
     `ubb`, and the chat link version says `unode`.
   - **`aprsd`** is the APRS daemon (docs/aprsd/design/positions.md says
     how it reads a position), and **`kissemud`** the TNC emulator.
   - **`ipgated`** carries kernel TUN and TAP devices over packet.v1.
     Like kissemud, it is a client of packetd through `urf::packet`
     (docs/ipgated/design/ip-interface.md).
   - **`lsockemud`** provides Linux's AX.25, NET/ROM and ROSE sockets
     for programs written for the kernel's implementation
     (docs/lsockemud/design/linux-sockets.md).  It too is a client of
     packetd through `urf::packet`, and it also depends on `rax25-wire`,
     described below.  Its configuration is a stanza of the station's,
     which stationd reads too, for the addresses of the interfaces, so
     the parser is in the library, as `urf::config::lsockemud`.  Its
     packet sockets carry the octets of an AX.25 frame, which it reads
     and writes with `urf::codec::ax25`.

The codecs are split between two crates according to who needs them.
`urf::codec` holds those that other programs need as well as packetd.
The packet interface decodes a monitored frame only as far as the link
layer and leaves its information field to the client, so a program that
shows NET/ROM or ROSE traffic has to read that field itself, and it does
so with the same code that packetd uses.  The AX.25 frame codec is in
`urf::codec` too, as `urf::codec::ax25`, because AX.25 frames are also
read outside packetd: lsockemud's packet sockets carry them, and
`timberwolf/testutil`'s `decode` checks that a frame is well formed.
The parameters that an XID carries are read there as well, in
`urf::codec::ax25::xid`; what two stations settle by exchanging them is
packetd's to work out, in `protocol`.
Only packetd reads and writes ARNGLL's frames, so their codec is in its
`protocol` crate, with the state machines of the link layer.  A program
other than packetd may not use `protocol`.

### urf's features

Not every crate needs all of `urf`, so its modules are behind features
and a crate builds only the part it uses.  With no features, `urf`
contains most of the domain types and the codecs, which is all that
packetd's sans-IO `protocol` crate needs.  `full`, the default, contains
everything, and stationd, ubbnode, aprsd and lsockemud use it.  packetd,
timberwolf, kissemud and ipgated select from the features in between:
`telemetry`, `shutdown`, `dial` (a gRPC channel to an `http://` or
`unix:` address), `listen`, `packet-api`, `port-file`, `kdl` (the
configuration helpers and the duration grammar), `retry` and `circuit`.
`retry` is built on the `backon` crate, because the `backoff` crate is
flagged as unmaintained (RUSTSEC-2025-0012).

packetd handles signals itself, without `urf::shutdown`, because its
port threads are synchronous and watch a flag.  timberwolf has its own
X.25 FCS, in `timberwolf/l2`, apart from the one in packetd's
`protocol`.

### Levels within urf

`urf/src/lib.rs` declares the modules in this order, each level as one
group of declarations.  From the bottom:

1. `types`: the domain's types, which import nothing else from urf.
2. `codec`, `dial`, `kdl`, `listen`, `packet`, `port_file`, `retry`,
   `shutdown`, `sync`, `telemetry`, `transport`, `wire`: the codecs,
   the plumbing, the session interface's terms and the packet.v1 client.
   The client is below the station configuration because the
   configuration reads the client's identity blocks.  Within the level,
   `kdl` reads a `dial::Address` and a `listen::Listen`, and `packet` places a call to a
   `transport::Endpoint`.
3. `config`: the station configuration's types and its KDL parser.  It
   uses two types from the level below: the address on which a station
   serves its sessions is a `listen::Listen`, and its telemetry settings
   are a `telemetry::TelemetryConfig`.
4. `store`, `identity`, `auth`, `tls`, `serve`: the SQLite actor and the
   stores, who a caller is and logging them in, and the TCP accept loop
   and TLS.
5. `circuit`, `session`, `monitor`, `tty`: circuits, routing a circuit
   to a session, monitored frames and the terminal.
6. `chat`, `convers`, `aprs`, `mail`, `packetd`: the chat and CONVERS
   wire formats, the APRS client, mail, and the station's attachment to
   packetd.
7. `station`: the client of the station socket, whose `Forward` carries
   mail's types.

`test_util`, for tests, is above them all, and above it is `fuzz`, the
fuzz targets' entry points (feature `fuzz`).

### Levels within ubbnode

`ubbnode/src/lib.rs` declares its modules in the same way.  From the
bottom:

1. `definitions`, `sync`: the command definitions and their reader, and
   the atomics that loom replaces.  `definitions` renders a message
   listing itself.
2. `command`, `commands`, `session`: the command language, the node
   shell's commands, and the session and its modes.  `session::mode`
   holds what a mode is given: `StationView`, `Handles` and
   `ServiceHandles`.
3. `bbs`, `node`: the applications.
4. `program`, `wiring`: the program that stationd runs, and the registry
   of application modes built from the stores and services.

`test_util` is above them all, for tests.

ubbnode reaches packetd in two ways.  For the monitor and the routing
tables it uses `urf::packetd`'s `packetd::Protocol`, which places calls
on packetd directly and knows nothing of the station socket.  A program
run for a session places its calls through the station socket's `Call`
instead ([session-manager](../stationd/design/session-manager.md) 4.5),
and for those ubbnode holds a `station::call::Calls`.

### Crates beside the programs

`testkit` is a test-only crate.  It holds what the live tests of
packetd, stationd, ubbnode, aprsd, kissemud, ipgated and lsockemud
share: guarded processes, ports, logs, a telnet client and packetd
fixtures.  No program depends on it outside its tests.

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
lsockemud exchange and the names of lsockemud's sockets, and both depend
on it.  It is a separate crate because lsockemud cannot depend on
librax25: a program that links the library has its own `socket` and the
other functions replaced, and lsockemud has to make those calls for
real.
