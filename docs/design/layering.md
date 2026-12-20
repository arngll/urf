# Crate layering

## Problem (2026-10-06)

`sessiond` is meant to be the session daemon, a program.  It is also
the library that `ubbnode` (noded) and `ttylinkd` link: noded uses
nearly all of it, and the daemon itself uses about a sixth.  The
library's `apps/` module was the boundary of the session-daemon
split ("code that runs in noded"), not a layer, and it shows:

- Infrastructure that every program needs lives under `apps/`: the
  TTY, the TCP accept loop, TLS, authentication.
- The daemon runs code from `apps/` (`apps::auth`,
  `apps::terminals`), so `apps/` is the daemon's too.
- Lower layers import upward into it: `mail` uses `apps::bbs`,
  `chat` uses `apps::command`, `core::services::forward` uses
  `apps::forward`.
- `types` reaches up into `config`, `store`, `identity` and `mail`.
- The station configuration re-exports a type from `aprsd`, an
  application.

## Layers

From the bottom:

1. **`urf`** — the core library every urf program shares.  It
   knows nothing of any one program.  Modules:

   | Module | What it is | From |
   |---|---|---|
   | `urf::types` | Domain types: station identity, ports, NET/ROM, ROSE, ARNGLL and e-mail addresses, an AX.25 frame as the monitor shows it, IP and ARP over AX.25, BBS message words, hierarchical addresses, positions, APRS stations, clocks, what a circuit delivers (`circuit::Received`, `Close`; urf-6ku.78) | `sessiond::types` (less `keys`, `mheard`, `user`, `wp`, `fwd_history`), `mail::ha`, `aprsd::types::Position`; since step 11 `aprsd::types::{Symbol, CourseSpeed}` and `aprsd::station::Station` |
   | `urf::codec` | What stations send each other above the link layer, read from bytes and written as them: the address subfield, NET/ROM's headers, frames and NODES broadcasts, ROSE's packets and facilities, IP and ARP headers | packetd's `protocol` crate (urf-1nm.5.1.3) |
   | `urf::config` | The station configuration and its KDL parser | `sessiond::config`, `sessiond::types::config` |
   | `urf::circuit` | A circuit as a program holds it: the in-memory pair, `Sender`, `Reader` | `sessiond::protocol::transport`; `Received` and `Close` are `urf::types::circuit` (urf-6ku.78) |
   | `urf::transport` | The session interface's terms: `Address`, `Protocol`, `Endpoint`, the ports and the status types, at the plumbing level below `urf::packet` (urf-6ku.79) | `sessiond::core::transport` |
   | `urf::session` | Routing a circuit to a session: `Destinations`, `Established`, `Info`, `Router` (urf-6ku.79) | `sessiond::core::session`; the table of live sessions, `sessiond::core::sessions`, became stationd's (urf-6ku.21) |
   | `urf::packet` | The packet.v1 client: endpoints, dialed calls, circuits, unconnected packets, the monitor, and the identity, neighbors and routes a station configures packetd with | `sessiond::core::{engine, events}`; `core::backoff` gave way to `urf::retry` (steps 28 and 32); `urf::engine` renamed |
   | `urf::wire` | The parsed form of every packet.v1 message and the conversions both ways, shared by the client and packetd, with the statuses that name a refused field | urf-1nm.2.2 |
   | `urf::packetd` | The station's attachment to packetd over that client: `Protocol`, its listeners, and the identity it derives from the station configuration | `urf::packet::protocol` (urf-5l8.17) |
   | `urf::station` | The client of the station socket a program stationd spawns inherits on descriptor 3 ([session-manager](../stationd/design/session-manager.md) 4.4): `Tty`, `Conferences`, `Call`, `Forward` and `Sessions` | urf-5l8.3 |
   | `urf::mail`, `urf::chat`, `urf::convers`, `urf::aprs` | What stationd and ubbnode both use of mail: filters, delivery, the BBS and the forward task's handle, with the FBB, B1/B2, ABTP and DIDADIT protocols and the sessions that answer them; the chat and CONVERS wire formats; the APRS client | ubbnode (urf-5l8.2, urf-5l8.9); routing, R: lines, RFC 822, White Pages, connect scripts and the outbound forward sessions went to stationd (urf-6ku.1) |
   | `urf::monitor` | Showing and keeping monitored frames | `sessiond::core::monitor`, less its decoder (step 35) and the MHEARD updater |
   | `urf::tty` | The terminal line discipline | `sessiond::apps::tty` |
   | `urf::identity`, `urf::auth` | Who a caller is, and logging them in | `sessiond::identity`, `sessiond::apps::auth` |
   | `urf::store` | The SQLite actor that every store runs on, safe across processes, and the message, profile, WP, HADR and MHEARD stores | `sessiond::store::{actor, error, schema}`, `db_path`; the stores from ubbnode (urf-5l8.1, urf-5l8.2) |
   | `urf::serve`, `urf::tls` | The TCP accept loop and TLS for every server | `sessiond::apps::{serve, tls}` |
   | `urf::telemetry`, `urf::shutdown` | Tracing/OTLP setup and signal handling | `sessiond::{telemetry, shutdown}` |
   | `urf::test_util` | Fixtures for tests in any crate (feature `test-util`) | `sessiond::test_util` |

   Beside `urf`, at the same level, **`urf-protocol`**
   (`urf/protocol`): the packet-radio frame types more than one
   program holds, and nothing that reads or writes them: AX.25's
   control field, its modulus, sequence numbers, P/F bits, and PID.
   packetd's `protocol` crate holds the state machines, the NET/ROM
   routing table and INP3, and the link-layer codecs, AX.25's and
   ARNGLL's, which only packetd needs.  The codecs above the link layer
   are in `urf::codec`, because packetd is not alone in reading them:
   the packet interface delivers a monitored frame decoded as far as
   the link layer and leaves its information field to the client, so
   a program that shows NET/ROM or ROSE traffic reads it with the same
   code that packetd does.
   A tool that decodes frames for testing, as `timberwolf/testutil`'s
   `decode` checks a frame is well formed, may use `protocol`; a
   program may not.

2. **Programs**, each depending on `urf` and `urf-protocol` and never
   on another program:
   - **`stationd`** — the station daemon and session manager
     ([session-manager](../stationd/design/session-manager.md)): it
     listens on packetd and on TCP, routes each caller by destination,
     and spawns one process per session; it hosts the chat and CONVERS
     components and publishes their events, forwarding and the station's other
     services, every Internet server, and the ttylink operator port.
   - **`ubbnode`** — the per-session program: the node, BBS, chat,
     CONVERS, ABTP and gateway modes, each run for one session on
     standard input and output, with the station socket on descriptor
     3.  Its modules are siblings: `session` (the session modes),
     `command`, `commands`, `definitions`, `node`, `bbs` and
     `wiring`.
   - **`aprsd`**, **`kissemud`** — unchanged in shape; `aprsd` takes
     what it shared with stationd from `urf`.
   - **`ipgated`** — kernel TUN and TAP devices carried over packet.v1,
     beside kissemud and in its shape: a client of packetd through
     `urf::packet`, depending on `urf` and `urf-protocol` and on no
     other program (docs/ipgated/design/ip-interface.md).
   - **`lsockemud`** — Linux's AX.25, NET/ROM and ROSE sockets for
     the programs written for the kernel's implementation, beside
     kissemud and ipgated and in their shape: a client of packetd
     through `urf::packet`, depending on `urf`, `urf-protocol` and
     `rax25-wire` and on no other program
     (docs/lsockemud/design/linux-sockets.md).  Its packet sockets
     carry an AX.25 frame's octets, so it reads and writes them itself
     until it and packetd share one codec (urf-ln5.5.4).

Within `urf` and within each program, a module depends only on
modules at or below its own level.  No module imports a program.

`urf`'s levels, from the bottom (`urf/src/lib.rs` declares its
modules in this order):

1. `types` — the domain's types, which import nothing else of urf.
2. `codec`, `kdl`, `listen`, `dial`, `transport`, `packet`, `retry`,
   `telemetry`, `shutdown`, `sync` — the codecs above the link layer,
   the plumbing, the session interface's terms and the packet.v1
   client, whose identity blocks the station configuration reads;
   `kdl` reads a `dial::Address`, `packet` places a
   `transport::Endpoint` (urf-6ku.79).
3. `config` — the station configuration's types and its KDL parser:
   a station's sessions address is a `listen::Listen`, its telemetry
   a `telemetry::TelemetryConfig`.
4. `store`, `identity`, `auth`, `tls`, `serve` — the SQLite actor,
   who a caller is and logging them in, and the TCP accept loop and
   TLS.
5. `circuit`, `session`, `monitor`, `tty` — circuits, routing a
   circuit to a session, monitored frames and the terminal.
6. `chat`, `convers`, `aprs`, `mail`, `packetd` — the chat and
   CONVERS wire formats, the APRS client, mail, and the station's
   attachment to packetd.
7. `station` — the client of the station socket, whose `Forward`
   carries mail's types.

`test_util` is above them all, for tests, and `fuzz` above it, the
fuzz targets' entry points (feature `fuzz`).  `lib.rs` declares each
level as one group of declarations.

`ubbnode`'s levels, from the bottom (`ubbnode/src/lib.rs` declares
them in the same way):

1. `definitions`, `sync` — the command definitions and their reader,
   and the atomics loom replaces; `definitions` renders a message
   listing itself.
2. `command`, `commands`, `session` — the command language, the node
   shell's commands, and the session and its modes; `session::mode`
   holds what a mode is given: `StationView`, `Handles` and
   `ServiceHandles`.
3. `bbs`, `node` — the applications.
4. `program`, `wiring` — the program stationd runs, and the registry
   of application modes built from the stores and services.

`test_util` is above them all, for tests.

`packetd` places calls on packetd and knows nothing of the station
socket.  A program run for a session places its calls through the
socket's `Call` ([session-manager](../stationd/design/session-manager.md)
4.5): ubbnode holds `station::call::Calls` beside `packetd::Protocol`,
which it uses for the monitor and the routing tables (urf-5l8.17).

`testkit` is a test-only crate beside the programs: the live tests of
packetd, stationd, ubbnode, aprsd, kissemud and lsockemud share its
guarded processes, ports, logs, telnet client and packetd fixtures,
and no program depends on it outside its tests (urf-knn.5).

`librax25` (library `rax25`) is beside the programs too, and no crate
of the workspace depends on it.  It is the C library that programs
written for the kernel's sockets, outside the workspace, link or are
started with preloaded: it defines the C library's `socket`, `bind`,
`open` and the other functions that reached the kernel's
implementation, and asks lsockemud about each call on one of its
sockets.  Since it runs inside other people's programs, the library
depends on the `libc` crate and on `rax25-wire` alone, and nothing it
links may itself call one of the functions it replaces; its tests use
urf's test double and lsockemud.
`rax25-wire` (`librax25/wire`) holds the messages librax25 and
lsockemud exchange and the names of lsockemud's sockets, and both
depend on it.  It is a crate of its own because lsockemud cannot
depend on librax25: a program that linked the library would have its
own `socket` and the rest replaced, and lsockemud makes those calls
for real.

## What this does not do

- **Unify `urf::types` with `packetd/protocol`'s station types.**
  That needs decisions about case folding and the NET/ROM alias
  alphabet, and it changes packetd; it comes after this.  When it
  does, `urf`'s heavier modules go behind features so that the
  sans-IO protocol crate can take `urf::types` alone.  Steps 8 and
  9 have since done it (2026-10-07).
- **Split the station configuration by program.**  One KDL schema
  configures every daemon today (`config::schema::Owner` says whose
  each node is), so it stays one module in `urf`, carrying the mail
  and BBS settings it already holds.
- **Change behavior.**  Every step moves code and rewrites paths;
  the tests that pass before a step pass after it.

## Steps

Each step is one change that builds and passes the workspace's tests
and the live interop tests.

1. **Write this document.**
2. **Make `urf` and move the shared layer into it.**  `sessiond`
   keeps working by re-exporting each moved module at its old path,
   so nothing else changes yet.  Items the other crates use become
   `pub`; nothing else's visibility widens.  `aprsd::types::Position`
   moves to `urf::types`, and `aprsd` re-exports it.
3. **Move noded's code into `ubbnode`.**  Everything of sessiond's
   that only noded runs moves to the `ubbnode` library: the
   applications, the servers, mail, chat, CONVERS, the remaining
   stores, the services and the MHEARD updater.  `ubbnode` and
   `ttylinkd` stop depending on `sessiond`.
4. **Make `sessiond` a program.**  It loses its library: what remains
   is the daemon's `main`, `terminals` and `telnet`.  The re-exports
   from step 2 go.
5. **Flatten noded.**  `apps/` dissolves into sibling modules, and the
   upward imports (`mail`→`bbs`, `chat`→`command`,
   `services::forward`→`forward`) are resolved by moving what they
   import to the level that both sides use.
6. **Update the documents** that describe the old layout (README,
   `session-daemon.md`, module doc comments).

## Status

All six steps are done (2026-10-06).  After each, the workspace
built without warnings and its tests passed: 4590 tests, 18 doctests
and the 11 live interop tests.  The crates `urf`, `ubbnode` and
`sessiond` have no module cycles.

Where the work went past the plan:

- **noded is `ubbnode`.**  The package, library and binary take the
  directory's name.  Text that names a program by its old name,
  `noded`, `usrv`, `ukza`, `uaprsd` or `utncemud`, names it
  `ubbnode`, `sessiond`, `packetd`, `aprsd` or `kissemud`: the
  default configuration files (`ubbnode.kdl`, `sessiond.kdl`), the
  telemetry service and metric names, error and log messages, and
  the NNTP greeting (urf-knn.30, the owner's decision of
  2026-10-13).  What other stations see names ubbnode by its mode:
  the FBB SID (`[ubb-…]`), the R: line and the SMTP EHLO name say
  `ubb`, the chat link version `unode` (urf-bb2).
- **Step 5 broke cycles, not only upward imports.**  Nineteen of
  noded's modules imported one another in a loop, and urf had two
  small ones.  Each item that closed a loop moved to the level that
  both sides use; the table below lists them.
- **noded's mail filters are traits** (`mail::filters::{Rule,
  Filter}`), since the configuration they filter by is urf's.  Once
  the filters moved into `urf` beside that configuration, the traits
  went and the rules are inherent methods of `FbbFilterConfig` and
  `MailFilterConfig` (urf-6ku.6).

Done since (2026-10-07):

- The tool scripts are one `tools/` for the workspace
  ([tools](tools.md)).
- Links from code and documents to the designs name where the
  designs now are; the design documents' own text keeps the paths
  it was written with, and the table below says where each now is.

## Next: one copy of what the engines share (urf-1go, urf-u9s)

The engines -- packetd, timberwolf -- and kissemud never took
anything from urf, and each grew its own copy of what urf has.  They
take it from urf now, through features, so an engine pulls in only
the part it uses:

| Feature | Modules | For |
|---|---|---|
| none | `urf::types`' station identity: callsign, SSID, station ID, NET/ROM alias and quality, X.121 and ARNGLL addresses; an IPv4 header and an ARP packet over AX.25 (`ip`, `arp`), which `protocol` decodes and the monitor shows | packetd's sans-IO `protocol` crate |
| `full` (default) | everything else | the programs |

and, as the steps below need them, `telemetry` (`urf::telemetry`),
`shutdown` (`urf::shutdown`), `dial` (a gRPC channel to an
`http://` or `unix:` address), `kdl` (the config helpers and one
duration grammar) and `crc` (CRC-16/X.25), each a slice of `full`.

7. **urf builds without `full`** to the station-identity types alone
   (done, 2026-10-07).
8. **packetd's `protocol` takes urf's station types.**  Its wire
   encodings stay its own, as functions over urf's types; callsigns
   and aliases fold to uppercase ASCII; the NET/ROM alias alphabet is
   the wire's (0x20-0x7A).  urf's callsign becomes the fixed six bytes
   protocol's is, so both stay `Copy` and Kani-provable.
9. **One copy of the plumbing.**  Tracing setup, signal handling
   (with timberwolf's SIGHUP reload and packetd's flag for its port
   threads as `urf::shutdown`'s), gRPC dialing, the KDL helpers and
   duration grammar, CRC-16/X.25, the gRPC connection id, and the
   station/`packet_api::Station` conversions move to urf; each copy
   goes.

Steps 8 and 9 are done (2026-10-07).  Where they went past the plan:
X.121 and HAM-64 joined the station types (one BCD address with a
strict parse for configuration and a lenient one for the wire's text,
shown bare with `hyphenated()` for packetd; one packed ARNCE address
that urf's `arngll::Address` shows as text); the features are
`telemetry`, `shutdown`, `dial`, `listen`, `packet-api` and `kdl`.
What stays apart, and why: packetd's signal flag for its synchronous
port threads; timberwolf's config reader, whose messages and
duration grammar are its operators'; the two X.25 FCS, one of them in
the modem.  packetd's config reader has since taken urf::kdl's
readers, error shape and duration grammar (urf-6ku.12).

## Next: what the factoring left out of place (urf-knn)

The merge that gathered the interfaces under `proto/` (2026-10-05)
and the steps above left pieces behind.  Each is a step here:

10. **Delete `packetd/_proto/modem.proto`**, a stale copy of
    `proto/modem`'s that nothing built (urf-a87).
11. **The APRS interface is `proto/aprs`** (urf-c53), a crate like
    `proto/weather`: the generated code alone.  aprsd's server takes
    it from there, and ubbnode, which had depended on the aprsd
    program for its client, no longer does.  The station both sides
    hold (`Station`, `Symbol`, `CourseSpeed`) moves to
    `urf::types::aprs`, beside `Position`, with its conversions to and
    from the wire's record, as the station identity's to
    `packet_api::Station` are urf's.  What only noded used moves to
    `ubbnode::aprs`: the client (`aprsd::client`), range and grid
    (`aprsd::geo`) and symbol names (`aprsd::symbol`, now tables).

12. **aprsd's re-exports of urf's types go** (urf-knn.7):
    `aprsd::types::Position` and `aprsd::config::{Position, Symbol}`,
    left by step 2; aprsd imports them from urf.

13. **packetd's wrappers over urf go** (urf-knn.9): `packetd::dial`,
    `packetd::listen` and `packetd::wire_station`; packetd calls
    `urf::dial`, `urf::listen` and `packet_api::Station::from`, and the
    conversion's tests are urf's.

14. **kissemud takes urf's station conversion** (urf-knn.10) in
    place of formatting a `packet_api::Station` as text and parsing
    it.

15. **packetd's prost is a dev-dependency** (urf-knn.6): only its
    tests use it, since the modem interface's code is `proto/modem`'s.

16. **packetd's loom cfg is `packetd_loom`** (urf-knn.27), as urf's
    and ubbnode's are `urf_loom` and `ubbnode_loom`.

17. **Links from code to the designs name where they are**
    (urf-knn.35): seventy files in packetd, timberwolf and ubbnode
    still linked `docs/design/…` paths the merge had moved under
    `docs/packetd/`, `docs/timberwolf/` and `docs/sessiond/`.

18. **One `.gitignore`** (urf-knn.24): the five the crates brought
    from their repositories repeated the root's or named paths that
    moved; what they still kept out (timberwolf's test audio, SQLite's
    `-shm` and `-wal` files) is in the root's.

19. **packetd's fuzz crate is `packetd-fuzz`** (urf-knn.26), not
    `ukza-fuzz`; ubbnode's fuzz lock lost `aprsd` with step 11.

20. **packetd's `protocol` names urf's station types by urf's
    paths** (urf-knn.8).  Its re-exports at step 8's old paths go
    (`station::{Id, Ssid, ParseError}`, `Callsign`, `hamaddr`,
    `rose::address`, `netrom::routing::{Alias, Quality,
    InvalidAlias}`), and every import names `urf::types`.  Its own
    `callsign::Error` goes with them: the one callsign error the wire
    decoder can meet is a subfield of spaces, which is
    `station::DecodeError::EmptyCallsign`.

21. **`urf::telemetry` builds the OTLP meter provider** (urf-knn.13):
    `meter_provider` makes the exporter, reader and provider that
    packetd and timberwolf each built, and their copies go.  Each
    keeps its own instruments.

22. **timberwolf binds through `urf::listen`** (urf-knn.14), taking the
    `listen` feature, in place of binding its Unix socket by hand.
    `urf::listen` needed nothing more: timberwolf resolves a named
    port to an address before binding, as its config reader is its
    own, and tonic applies the router's TLS to the connections a bound
    listener accepts, TCP or Unix, as it did before.

23. **One parser for a service's address** (urf-knn.12):
    `urf::kdl::service_address` reads `unix "/path"` or
    `url "http://host:port"` as the text `urf::dial` dials, for aprsd
    and kissemud, whose copies go; kissemud takes the `kdl` feature.
    Since urf-6ku.11 it reads them into one typed `urf::dial::Address`
    (`http`, `https` or `unix:`, refusing an empty path and any other
    scheme), and `urf::dial::dial` takes that type: the station
    configuration, packetd's modems, aprsd, kissemud, packetctl's file
    (`packetd { address ... }`) and the `--sessions` and `--packetd`
    flags all read it.  `config::tnc::Address` and packetd's
    `ModemAddress` are gone.

24. **A station off the wire is shown through `Id`** (urf-knn.11):
    packetd's `call` and aprsd read each `packet_api::Station` of a
    heard datagram with `Id::try_from` and show it with `Id`'s
    `Display`, in place of writing out its callsign and SSID; one that
    is not a station, or is missing, is an error.  kissemud already
    took urf's conversion (step 14).

25. **kissemud and aprsd have no module cycles** (urf-knn.18).  Each
    loop broke toward the lower level: kissemud's `Paclen`, which the
    engine takes with a call, moves from `tnc` to `engine`, below the
    TNC front ends; aprsd's `SmartBeaconConfig`, read from the
    configuration, moves from `beacon` to `config`, which `beacon`
    reads.

26. **A message's file name is mail's** (urf-knn.17): the name FTP,
    SFTP and a DIDADIT download give a message, and the message a
    name stands for, move from `ftp`, a server, to `mail::file`, which
    `bbs` and the servers both sit above.

27. **urf has a written level order** (urf-knn.19), above and in
    `urf/src/lib.rs`, and `types` no longer reaches up into `listen`,
    `telemetry` and `identity`: the station configuration's types
    (`types::config`, and `types::station::Config`, now
    `config::Config`) move into `config`, which sits above the
    plumbing they name; `config` reads a password hash's parameters
    as `argon2::Params` rather than through `identity`; and the
    aliases `types::config::sessions::Address` and
    `types::config::TelemetryConfig` go for `listen::Listen` and
    `telemetry::TelemetryConfig`.

28. **One backoff: the `backoff` crate** (urf-knn.15).  `urf::backoff`
    goes; urf's engine attachment, aprsd's feed of what it hears and
    its wait for the engine's ports, and ubbnode's chat links retry
    on the crate's `ExponentialBackoff`, as packetd's modem adapter
    and aprsd's APRS-IS client already did.  Theirs doubles without
    jitter, from a first wait to a longest, and starts over on reset,
    as `urf::backoff` did; `urf::retry::doubling` makes it, so the
    policy has one copy.

29. **ubbnode's chat engine reads its users' commands from a level
    below it** (urf-knn.16).  The command language's definitions,
    its reader and what a set of operations binds (`Bound`,
    `Signature`, `Reads`) move from `command` to `definitions`, at
    the bottom level beside `types`, which the chat engine and
    `command` both use; what evaluates a command against a session
    (`eval`'s `Control`, `Evaluated`, `Commands`, the stack, macros)
    stays in `command`.

30. **The frame types programs share are `urf-protocol`'s**
    (urf-knn.3).  AX.25's `ControlField`, `SupervisoryKind`,
    `UnnumberedKind`, `Modulus`, `Poll`, `Final`, `PollFinal` and `Pid`,
    and `Seq` with its `Modulo`, move from packetd's `protocol` to
    `urf/protocol`.  What reads and writes them stays: the control
    field's codec is `protocol`'s `decode_control_mod8`,
    `decode_control_mod128` and `encode_control`, and the P/F bit of a
    frame by its command/response bits `poll_final`.

31. **kissemud no longer depends on packetd's `protocol`**
    (urf-knn.3).  A monitored frame on the packet interface carries
    what packetd read of it: the control field (`Ax25Control`), the
    PID, the information and which digipeaters repeated it, beside
    the bytes.  `urf::types::ax25::Frame` is that frame as a program
    holds it, beside the other domain types, and `urf::wire` converts
    it to and from the interface's `ax25.Frame`; `urf-protocol` stays free of the interface.  An I or
    S frame under no modulus is malformed.  kissemud's monitor takes
    that frame, and its tests build one, where it had parsed the
    bytes.  `timberwolf/testutil`, a test tool, keeps
    `protocol` for `decode`'s `well_formed` (urf-knn.4).

32. **`urf::retry` waits on `backon`** (urf-knn.49).  RUSTSEC-2025-0012
    flags the `backoff` crate unmaintained, so step 28's choice goes
    the other way: `urf::retry::Backoff` (feature `retry`) is built on
    `backon`'s exponential backoff, `doubling` for urf's engine
    attachment, aprsd's feed and wait for the engine's ports and
    ubbnode's chat links, and `spread`, with jitter, for packetd's
    modem adapter and aprsd's APRS-IS client and GPS feed, which had
    taken `backoff` directly.  A wait is a whole number of
    milliseconds, as tokio's timer is: `backon` doubles in `f32`.

33. **aprsd's `heard` and `task` have no module cycle** (urf-knn.45).
    What both use, the task's `Command`, `Handle` and `Gone`, moves
    from `task` to `handle`, below them both; `task` spawns `heard`,
    and `heard`, `gps_feed` and `serve` feed the task through
    `handle`.

34. **APRS's symbol, course and position ambiguity are bounded**
    (urf-knn.48).  `urf::types::aprs::Symbol` is a table, `/`, `\`
    or an overlay `0`-`9` or `A`-`Z`, and a printable code;
    `aprs::Course` is 0, unknown, to 360, north, as APRS 1.01 has
    it, and a bearing's north is 360; `geo::Ambiguity` is 0 to 4
    digits.  Each is read with `TryFrom` where it comes in: aprsd's
    parsers, its configuration and the `aprs` interface.  A
    compressed position's overlay `a`-`j` is `0`-`9`.  A compressed
    course byte c is (c−33)×4 degrees, as LinBPQ and Direwolf read
    it, so `!`, 0, is a known course, north, and decodes as 360
    (urf-knn.52, Dan, 2026-10-15).

35. **The monitor shows what packetd decoded** (urf-6ku.36).
    `urf::wire::monitor::Observed` is what the interface's `Observed`
    says: the port, the moment, how the frame was received or sent,
    and the link-layer frame, AX.25 or ARNGLL, or its bytes where it
    has no such form.  packetd's decoding stops at the frame, and
    `urf::codec` reads the NET/ROM, ROSE, IP and ARP in an AX.25
    frame's information field (urf-1nm.5.2.2).  `Heard` is the
    station and its path, and `Event` one of those or a count of
    frames lost; `urf::packetd` broadcasts them.  `urf::monitor` only
    shows an observation (`DecodedFrame::read`); its own AX.25 and
    NET/ROM decoder, its modulus table and `urf::events` are gone, and
    an ARP line names its addresses, not the hardware callsign.
    stationd's MHEARD updater takes `Heard`.

Steps 10 to 35 are done (2026-10-17).

## The per-session design (urf-5l8, 2026-10-16)

stationd became the session manager and ubbnode the program it spawns
for each session, as [session-manager](../stationd/design/session-manager.md)
says.  `proto/terminal`, `urf::terminal` and ttylinkd were deleted;
the stores, mail, forwarding's drivers, the chat and CONVERS wire
formats and the APRS client moved from ubbnode to `urf`; the servers,
forwarding's schedule and the station's services moved from ubbnode
to stationd.  What only stationd used of `urf::mail` then moved to
stationd as well (urf-6ku.1): mail routing, R: lines, RFC 822, dot
stuffing, White Pages, connect scripts and the outbound FBB and
ABTP sessions.  The table below is the layout of 2026-10-06; its
`ubbnode::` rows name where those modules were before this.

## Where things went

| Was (sessiond, before) | Is |
|---|---|
| `types::{abtp, arngll, crypto, duration, email, keys, message, netrom, port, rose, station, time}` | `urf::types::…` |
| `types::config`, `types::station::Config` | `urf::config`, whose `Config` the station's is; `types::config::sessions::Address` is `urf::listen::Listen` |
| `types::{fwd_history, mheard, user, wp}` | `ubbnode::types::…` |
| `mail::ha` | `urf::types::ha` |
| `aprsd::types::Position` | `urf::types::geo::Position` |
| `config`, `identity`, `telemetry`, `shutdown`, `test_util` | `urf::…` (`test_util` under the `test-util` feature) |
| `protocol::transport` | `urf::circuit` |
| `protocol::{abtp, didadit}` | `ubbnode::protocol::…` |
| `core::transport`; `core::session::{Info, Answered, Router}` | `urf::transport`; `Established`, `Info`, `Answered` and `Router` are `urf::session` (urf-6ku.79) |
| `core::session` (the rest: `Destinations`, `Service`) | `urf::session` |
| `core::sessions`; `core::transport::spawn_event_shim` | `urf::sessions`, since deleted: the table is stationd's (urf-6ku.21), and RHP reads `urf::circuit::Received` (urf-6ku.22) |
| `core::{engine, events}` | `urf::packetd`; a frame's direction is `urf::wire::monitor::Direction` (step 35) |
| `core::backoff` | `urf::retry::Backoff`, on `backon` |
| `core::monitor` | `urf::monitor`, but `spawn_mheard_updater` is `stationd::services::mheard`, fed by packetd's `Heard` events (step 35) |
| `core::services` | `ubbnode::services`, but `services::forward` is `ubbnode::forward::service` |
| `store::{actor, error, schema}`, `store::db_path` | `urf::store` |
| `store` (the rest) | `ubbnode::store` |
| `mail::wp::logic` | `ubbnode::store::wp::logic` |
| `mail`, `chat`, `convers` (the rest) | `ubbnode::…` |
| `apps::{tty, auth, serve, tls}` | `urf::…` |
| `apps::{terminals, telnet}` | `stationd` (a program) |
| `apps` (`StoreHandles`, `ServiceHandles`, `app_modes`) | `ubbnode::store::StoreHandles`, `ubbnode::services::ServiceHandles`, `ubbnode::wiring` |
| `apps::session_router` | `ubbnode::router` |
| `apps::{webmail, webconfig, mail_admin}` | `ubbnode::http::…` |
| `apps::format` | `ubbnode::command::format` |
| `apps::node::{command, definitions_parser}` | `ubbnode::command::{stack, definitions_parser}` |
| `apps::session::mode::line` | `ubbnode::command::line` |
| `apps::…` (the rest) | `ubbnode::…` |
| `noded` (usrv's binary crate) | `ubbnode` |
