# The Session Daemon

> **Status (2026-10-16):** a record.  The design that governs is
> [session-manager.md](session-manager.md) (urf-5l8): the session
> daemon is `stationd`, which spawns a program for each session, and
> ubbnode is that program, as the definitions below say usrv and
> noded were meant to be.  What phases 2, 4 and 5 built instead, a
> long-running noded that held the stores and the listeners and took
> its sessions from ukza and from usrv, is gone: stationd listens on
> packetd and on TCP and hosts the stores' long-running users itself.
> The crate layout is [the crate layering](../../design/layering.md)'s.

DRAFT for owner review.  Design for usrv-h6i, governed by
[scope.md](scope.md).  Names the owner-decision points inline;
annotate them.

## Definitions

Three daemons, and the programs they run:

* **timberwolf** — an RF modem.  It communicates with ukza.
* **ukza** — implements the RF protocols (AX.25, NET/ROM, ROSE,
  INP3, ARNGLL) and manages connections at the circuit level, both
  incoming and outgoing.
* **usrv** — handles logical sessions for both RF and Internet
  protocols: it implements telnet and SSH, and it handles incoming
  RF sessions from ukza.  usrv is configured per service.  Sessions
  are implemented by programs that usrv simply spawns as user
  processes.
* **noded** — the node/BBS/mail application, the first such
  program.  convers and foreign programs follow the same path.

Supporting terms:

* **service** — one configured entry in usrv: an Internet listener
  (telnet, SSH) or an RF destination callsign, with the program to
  run and its attachment parameters.
* **attachment** — how a spawned program receives its session's
  input and output: a PTY (with or without signal handling), or a
  Unix domain socket for standard input, output, and error;
  in either case with or without usrv's TTY layer.
* **TTY layer** — the line discipline implemented inside usrv
  (`apps/tty.rs`): echo, line editing, cooked/raw switching.
* **session** — usrv's object for one user connection, whatever
  its origin: telnet, SSH, an AX.25 link, a NET/ROM circuit.
* **link / circuit** — a connected-mode AX.25 connection / a
  NET/ROM connection.  Both are ukza's business; usrv treats
  either as the origin of a session.
* **router** — the component in usrv that selects the service for
  an incoming RF session by its destination callsign (the ax25d
  model).
* **identity store** — the credential data (SRP salt and verifier,
  SSH keys, auth flags, password hash), owned by usrv from phase 3
  on.  The **profile store** is the remaining per-user application
  data, owned by noded.
* **session machinery** — the code in `apps/session/`: `Session`,
  `State`, `Cache`, the `Mode` trait, and the `Maker`.  Built into
  the daemon.  The application's mode implementations reach it only
  through the `AppModes` registry (phase 1).

## Problem

scope.md decides the topology; the definitions above name its
parts.  Today one binary does everything.  This document says what
is built into the daemon, what is built into the application, in
what order the split happens, and which interfaces connect the two.

## What the exploration established

* Telnet can be built into the daemon as-is: the only application
  type it touches is the opaque `mode::Maker` it forwards to
  `Session::new`.
* `src/apps/tty.rs` (1791 lines) moves wholesale — its only in-crate
  dependency is the `session::Io` bridge, which moves with it.  All
  four `NetworkHandle` impls (telnet, ssh, websocket, radio) belong
  to the session machinery.
* `src/apps/session/mode/spawn.rs` is already a fork/exec mode with
  piped stdio and env metadata (`CALLSIGN`, `NODE`, `ROLES`, …), touching no
  application code.
* A daemon-side `Maker` needs only `EngineHandles` (connector,
  sessions, monitor_tx).  `Next::{Node, Bbs, Chat}` collapse into
  `Next::Spawn`; `StoreHandles`, `ServiceHandles`, and
  `StationView.config` belong to the application child.
* `session::State` depends only on `core::sessions` and
  `types::{keys, station}` — the daemon can use it unchanged.
* SSH drags SFTP: `ssh/sftp.rs` (420 lines) is pure application (a
  BBS-mailbox view over `ftp.rs`'s path classifier); the SSH server
  takes `message::Handle` only to feed it.
* HTTP is separable: `http/terminal.rs` + `ws_io.rs` use 3 of
  `HttpState`'s 7 fields; the other ~20 routes are pure application.
* `serve.rs` accept loops: telnet is the only listener among its
  users that goes to the daemon; six mail/info servers keep it in
  the application.
* Neither the telnet nor the SSH server touches the monitor;
  `monitor_log`/`monitor_tx` consumers are all in the application
  (node commands, HTTP pages).
* Auth splits bimodally: the mail-protocol servers (SMTP, POP3,
  IMAP, NNTP, FTP) call exactly `AuthService::log_in` and
  nothing else; everything else on `AuthService` is login/identity.
* The profiles table mixes 32 application columns with 4 identity
  columns, and `put()` destroys the identity columns
  (usrv-y21); sysop authorization is five disconnected mechanisms
  (usrv-1dn).

## What moves, what stays

| Moves to the daemon | Stays in `noded` (the application) |
|---|---|
| `core/sessions.rs` (registry) | node, bbs, chat UIs and parsers |
| `core/session.rs` (`Router` — destination routing; naming rulings below) | mail engine, stores, forward, housekeeping |
| `core/transport.rs` (`Connector` → gRPC client to ukza) | SMTP/POP3/IMAP/NNTP/FTP/finger/relay servers |
| `protocol/transport.rs` (`Adapter`) | webmail, mail_admin, webconfig, HTTP pages |
| `apps/tty.rs` wholesale (incl. `TtyIo`) | `serve.rs` accept loops, `TlsState` for mail servers |
| `apps/telnet/` (server, login flow, codec, IAC) | monitor distribution (node commands, HTTP) |
| `apps/ssh/` server (SFTP forwards to the app) | APRS, ISP gateway |
| local session-creation interface (new) | chat engine (service task) |
| `apps/radio/`, `apps/session_router.rs` | `apps/http/terminal.rs` + `ws_io.rs` (connect to the daemon) |
| TNC emulators (connector-facing; revised 2026-09-02 with phase 2; moved to utncemud 2026-09-22) | |
| `apps/session/` lifecycle, `State`, `Cache`, `mode` machinery, `gateway.rs`, `spawn.rs` | `apps/node/mode.rs`, `apps/bbs/mode.rs` adapters (moved in phase 1) |
| auth: login flows, SRP exchange, identity store (below) | auth: password verification via daemon call |
| `SpawnServiceConfig` consumption (done: the router) | `SpawnServiceConfig` parsing (config crate is shared) |

## Decisions

**Naming rulings** (owner, 2026-09-03).  The incoming-session
routing hook is a **router**, not a policy: the
`core::policy::SessionPolicy` trait becomes `core::session::Router`
(file `core/session.rs`; `core/policy.rs` retires), its argument
struct sheds the `IncomingSessionInfo` name for
`core::session::Info`, and that struct's endpoints are `local` and
`remote` (logical endpoints — no mixing with src/dst).
`SessionKind` becomes `core::session::Kind`.  The router is
config-driven: each service's `address` entries claim the callsigns
it answers to (implemented 2026-09-04 — see below).  Separately,
`session::mode::SessionPolicy`
is not a policy but an initial mode: it becomes
`session::mode::Initial`.  The renames land with phase 2.

**Maker collapses.**  The daemon's mode factory keeps `Gateway`,
`L2Connect`, `Spawn`, and (eventually) nothing else; `Node`, `Bbs`,
`Chat` become spawn targets resolved by destination routing.  The
existing `Cache`/`Mode`/`Next` machinery survives; the application
sub-structs (`StoreHandles`, `ServiceHandles`) leave `Maker`.

**Identity is a database, not a daemon** (owner, 2026-09-16).  The
authentication data is `identity.db`, a SQLite file with a `users`
table and a `roles` table, which every program that needs it opens
with the SQLite library and changes in transactions; sysop is a
role.  The verifiers leave the profile store (usrv-y21's clobber
hazard disappears structurally) and sysop authorization is one
question, the role (usrv-1dn).  An identity service over a socket
was built first and taken out on that ruling.  See
[authentication.md](authentication.md).

**SFTP moves to an application** (owner, review round 1): the
daemon's SSH server hands the `sftp` subsystem channel to the
application, and the BBS-mailbox SFTP view and the ftp path
classifier stay there.  DONE 2026-09-17 as a `PROTOCOL_SFTP` circuit
on the session interface (phase 4 below), not a separate socket.

**HTTP: one web listener, in the application** (owner, review round
1).  The application serves HTTP/HTTPS — status pages, webmail,
admin, and the terminal — and creates sessions by connecting to the
session daemon, which then invokes the node or whatever the
destination resolves to.  The daemon therefore exposes a local
session-creation interface; it is not HTTP-specific — it is how any
local program originates a session (the `call(1)` analog), and the
same door the web terminal uses.

**Monitor stays put, then moves source** (owner: right, lower
priority).  Distribution (`monitor_tx`, ring buffer, node MONITOR
command, HTTP page) stays application-side now; the MQTT publisher
left for ukza on 2026-09-22 ([service-daemons](service-daemons.md)).  When ukza's
interface reports heard-station/monitor events (ukza-7fy), the
daemon becomes the source and the application subscribes like any
consumer.  Done 2026-09-06: the attachment
(`core::engine::Attached`) subscribes to the interface's `Monitor`
for as long as the engine is there and broadcasts every frame on the
sender it is handed; the heard-stations store is fed from those
frames (`core::monitor::spawn_mheard_updater`), so MHEARD follows
from the monitor rather than from a link layer usrv no longer has.
Since urf-6ku.36 (2026-10-17) the store is fed from the interface's
`Heard` events on that sender (`stationd::services::mheard`).

**TTY discipline is per-service attachment configuration** (owner,
review rounds 1 and 3).  Session creation for a service is
parameterized on two axes: the transport — a PTY (with or without
signal handling) or a Unix domain socket for standard input,
output, and error — and whether usrv's TTY layer sits in front of
it.  `tty.rs` implements that layer; a PTY master or a socket is
just another `NetworkHandle`.  The attachment parameters live in
the service's configuration alongside `SpawnServiceConfig`'s
program and addresses.

## Naming and placement

**The session daemon is `usrv`** (owner, review round 1).  The
programs that plug into it get their own names: **the node/BBS/mail
application is `noded`** (owner, 2026-09-02) — and e.g. convers is
convers.  The usrv repository hosts the daemon; `noded` lives as a
second workspace member, so extraction to its own repository stays
cheap.

## Migration phases

Every phase lands gate-green with the station fully functional.

0. **This document approved**; the application's name decided:
   `noded` (owner, 2026-09-02).  DONE.
1. **Module split.**  Application mode factories move out of
   `mode/mod.rs` behind the `AppModes` registry the binary
   assembles; the session machinery no longer imports
   `apps::{node, bbs}`, and the compiler enforces that.  DONE
   (landed @ e72e91a8).
2. **Two binaries, one repo** (REVISED 2026-09-02, see the
   store-layer findings below; DECISION (owner): approve the
   revision).  `noded` takes over today's full application
   assembly: every store-backed server and service, including —
   temporarily — the telnet, SSH, and web-terminal listeners and
   their login flows.  The `usrv` binary becomes the daemon
   skeleton: its own config file, telemetry, the protocol-engine
   interface (`Connector`, still `Unattached`), and signal
   handling — it opens **no stores**.  The station runs
   as two processes; the config splits into `sessiond.kdl` and
   `ubbnode.kdl`; each binary rejects sections belonging to the other
   at parse time.  No user-visible behavior changes.  The naming
   rulings above land here.
   The original phase 2 (listeners plus still-linked modes in the
   daemon) required both processes to open the same SQLite files,
   which the store layer does not support.  The listeners cannot
   leave the store-owning process until the daemon can spawn modes
   in another process (phase 4) and check credentials itself
   (phase 3) — hence the reorder.
3. **Identity store split** (was phase 4).  DONE 2026-09-16, as
   ruled: `identity.db` (`users`, `roles`) beside the other stores,
   opened directly by whichever program needs it; `identity::Local`
   answers the `Identity` interface over it; the profile store holds
   no credentials; sysop is a role, granted to the station callsign
   by a configured sysop password and to anyone else by a row.  The
   daemon serves nothing for it.
4. **Terminal protocols are session protocols, served by usrv**
   (RULED and DONE 2026-09-17, replacing "the application becomes a child;
   the listeners move").  Dan: "treat telnet et al like any other
   session-level protocol; keep it in usrv, bytes arriving are given
   as messages to noded (or whatever is spawned by configuration, if
   it's a spawn port).  Same way ax.25, netrom, etc, all talk to
   noded."  So usrv serves the session interface
   (then the session interface, since retired) for telnet and
   SSH the way ukza serves it for the radio protocols, and noded is
   a client of both:
   * noded names what it answers, as it names callsigns to ukza:
     `services.telnet` and `services.ssh` bindings, and a spawn
     service's `address tcp`, become `TelnetListen` and `SshListen`
     requests on the daemon named by ubbnode.kdl's `daemon` section.
   * usrv binds the address when asked, speaks telnet or SSH there,
     and authenticates the caller against `identity.db`, which it
     opens directly (phase 3).  A caller who has logged in is offered
     to the listener as a circuit: `PROTOCOL_TELNET` or
     `PROTOCOL_SSH`, its remote and local sockets, and its callsign
     as the user.  An SSH connection's SFTP subsystem is a
     `PROTOCOL_SFTP` circuit whose data is the subsystem's bytes.
   * noded's router runs a session over a terminal circuit as it
     does over a radio one: the node, or the program a spawn port
     names.  The session's sysop authority is the callsign's role.
     An SFTP circuit runs the BBS mailbox's SFTP server.
   * noded's own telnet and SSH servers are gone; its HTTP server,
     web terminal included, stays in noded (one web listener, in the
     application).
   * The daemon holds no application configuration: usrv.kdl says
     where usrv serves (`sessions { address unix … }`) and where its
     storage is, and nothing about which ports noded wants.
   * Not built, and not asked for by the ruling: the application as
     a supervised child of usrv, a per-session `noded`, and a local
     session-creation interface of the daemon's own.  A local program
     that wants a session is a session-interface client like noded.
   * From urf-e5u.21 (2026-10-16) the terminal protocols had an
     interface of their own, `terminal.v1`, in place of the session
     interface: `TelnetListen` and `SshListen` were its requests, and
     its sessions went to noded's router through
     `urf::terminal::Handle`.  urf-5l8.4 deleted it the same day:
     stationd routes telnet and SSH callers itself and spawns a
     program per session ([session-manager.md](session-manager.md)).
5. **ukza attaches.**  The daemon's `Connector` becomes the gRPC
   client (gated on ukza-7fy); radio sessions flow through the
   session router (`core::session::Router`) — destination routing
   for real.  DONE 2026-09-06, ahead of phases 3 and 4:
   `core::engine::Attached` is the client (see
   [packet-api.md](/docs/packetd/design/packet-api.md)), and `Unattached`
   stays as what a station with no engine configured runs on.  noded
   holds the listening attachment to ukza and the daemon's attachment
   only dials out (`Listeners::none()`): two attachments listening
   would answer the same callers twice.  The TNC emulators are
   utncemud's ([service-daemons](/docs/stationd/design/service-daemons.md)),
   each with an attachment of its own that listens at its MYCALL.
   Phase 4 as ruled leaves this so: radio circuits reach noded from
   ukza, terminal circuits reach it from usrv.

## Store-layer findings (2026-09-02)

Why the phase reorder: the store layer is single-process by
construction, and making it multi-process-safe would be a redesign
in service of a configuration phase 4 abolishes.

* Every store is one `rusqlite::Connection` on a dedicated actor
  thread (`store/actor.rs`); WAL and `busy_timeout` are set, but
  the message store's transactions are `BEGIN DEFERRED` with
  read-then-write bodies — cross-process, the snapshot upgrade
  fails with `SQLITE_BUSY_SNAPSHOT`, which the busy handler does
  not cover, and no retry exists anywhere (`StoreError::Database`
  flattens the error code to a string).
* profile/wp/hadr/mheard use no transactions at all: get-or-create,
  WP update, HADR EWMA, and MHeard eviction are bare
  read-modify-write sequences — silent lost updates or constraint
  errors under a second writer process.
* `seed_sysop_credentials` regenerates the SRP salt every boot and
  writes flags via a three-call RMW; two seeding processes corrupt
  each other (filed usrv-g9s).  The BID dedup check was TOCTOU even
  single-process (usrv-79p, since fixed: the BID row is inserted
  inside the create transaction and its primary key refuses a
  duplicate).  `profiles.put()` already wipes
  identity columns (usrv-y21) — cross-process sharing would extend
  that blast radius to the login path.

Single-process bugs surfaced by this audit are filed regardless:
usrv-79p, usrv-g9s, usrv-9be.

## Testing

Phase 1 is compiler-enforced.  Phase 2 lands the two-process boot
test: an integration test spawns both compiled binaries with split
configs and in-temp-dir storage, probes telnet/SSH/HTTP and one
mail protocol against `noded`, and asserts the `usrv` daemon boots
and shuts down cleanly.  Phase 4 extends it: telnet and SSH are
reached through usrv, and `noded/tests/terminal.rs` boots both, logs
in over telnet and over SSH, runs a node command, and reaches a spawn
port's program; the user-flow harness (`noded/tests/interop.rs`,
usrv-9lw) and the identity scenario run through usrv too.  Phase 5 reuses the
interop harness against a live ukza: `noded/tests/ukza.rs` puts two
or three ukza instances on `ether` channels, or two on `axinetd`
modems peered over UDP, attaches noded to one, and places a call
from another with ukza's `call`, asserting the node prompt and a
refused command: over AX.25, over NET/ROM to the node and to the
chat by its advertised alias, over INP3 from two hops away, and
over ROSE by X.121 number; an ARNGLL datagram sent to the node's
station is acknowledged by its engine, which is the whole of ARNGLL
at this interface.  These tests are `#[ignore]`d, and
`tools/interop.sh` is what runs them: it builds ukza, points
`UKZA_BIN` at the directory holding `ukza`, `ether` and `call`, and
runs the ignored tests in the `ukza` and `talk` test binaries, the
ones that stand a live ukza up; any other ignored test in the
workspace it lists under `not_run` rather than running.
`verify-build.sh` reports the ignored tests under `not_run` too, so a
clean report names what it does not cover (usrv-861).

## Destination routing (done, 2026-09-04)

A caller reaching a service's callsign lands in that service.  This
was the unfinished half of the config: the BBS and chat callsigns,
aliases and qualities sat in `identity` where nothing read them, and
`SpawnServiceConfig.address` was parsed and never consumed, so every
incoming session went to the node prompt.

Every service now declares where it answers, uniformly — `mail`,
`chat` and `spawn` all have `address` lines.  The eight
`identity.bbs_*`/`chat_*` fields are gone, as is the legacy
`application` block that wrote them.  `core::session::Destinations`
reads the services into a table of who answers where, and
`ServiceRouter` starts each incoming session in that service's mode.
See [services-config](services-config.md) for the matching rules and
the advertisement data.

`Connector` gained the missing half of that path: `listen`, by which
the engine hands incoming sessions to a router.  `Unattached`
implements it as a no-op, since no session can arrive without an
engine — but `noded` wires the router at startup, so sessions flow
the moment ukza attaches, with nothing left to remember to connect.
