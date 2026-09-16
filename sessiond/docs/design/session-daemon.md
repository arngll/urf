# The Session Daemon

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
  piped stdio and env metadata (`AXCALL`, `NODE_ID`), touching no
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
* `util.rs` accept loops: telnet is the only listener among its
  users that goes to the daemon; six mail/info servers keep it in
  the application.
* Neither the telnet nor the SSH server touches the monitor;
  `monitor_log`/`monitor_tx` consumers are all in the application
  (node commands, HTTP pages, MQTT).
* Auth splits bimodally: the mail-protocol servers (SMTP, POP3,
  IMAP, NNTP, FTP) call exactly `AuthService::verify_password` and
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
| `apps/tty.rs` wholesale (incl. `TtyIo`) | `util.rs` accept loops, `TlsState` for mail servers |
| `apps/telnet/` (server, login flow, codec, IAC) | monitor distribution (node commands, HTTP, MQTT) |
| `apps/ssh/` server (SFTP forwards to the app) | APRS, ISP gateway |
| local session-creation interface (new) | chat engine (service task) |
| `apps/radio/`, `apps/session_router.rs` | `apps/http/terminal.rs` + `ws_io.rs` (connect to the daemon) |
| TNC emulators (connector-facing; revised 2026-09-02 with phase 2) | |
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

**Identity store splits.**  The daemon owns an identity store
(callsign → SRP salt/verifier, SSH keys, auth flags, password hash);
the application keeps the 32-column profile store.  Mail-protocol
servers verify passwords through a daemon call instead of holding
credentials — verifiers become unreachable from application code,
and usrv-y21's clobber hazard disappears structurally.  Sysop
authorization unifies in the daemon (usrv-1dn).  DECIDED
2026-09-16: `password_hash` lives daemon-side only; every check is
a call over the daemon's socket.  See
[authentication.md](authentication.md).

**SFTP moves to an application** (owner, review round 1) reached
over a Unix domain socket: the daemon's SSH server forwards the
`sftp` subsystem channel to the application process; the BBS-mailbox
SFTP view and the ftp path classifier go with it.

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
command, HTTP page, MQTT) stays application-side now.  When ukza's
interface reports heard-station/monitor events (ukza-7fy), the
daemon becomes the source and the application subscribes like any
consumer.  Done 2026-09-06: the attachment
(`core::engine::Attached`) subscribes to the interface's `Monitor`
for as long as the engine is there and broadcasts every frame on the
sender it is handed; the heard-stations store is fed from those
frames (`core::monitor::spawn_mheard_updater`), so MHEARD follows
from the monitor rather than from a link layer usrv no longer has.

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
   interface (`Connector`, still `Unattached`), the TNC emulators,
   and signal handling — it opens **no stores**.  The station runs
   as two processes; the config splits into `usrv.kdl` and
   `noded.kdl`; each binary rejects sections belonging to the other
   at parse time.  No user-visible behavior changes.  The naming
   rulings above land here.
   The original phase 2 (listeners plus still-linked modes in the
   daemon) required both processes to open the same SQLite files,
   which the store layer does not support.  The listeners cannot
   leave the store-owning process until the daemon can spawn modes
   in another process (phase 4) and check credentials itself
   (phase 3) — hence the reorder.
3. **Identity store split** (was phase 4).  The daemon owns the
   identity store (callsign → SRP salt/verifier, SSH keys, auth
   flags, password hash) and serves verification as its first
   interface; `noded`'s telnet/SSH/web login and mail-protocol
   password checks become daemon calls.  Verifiers become
   unreachable from application code — usrv-y21's clobber hazard
   disappears structurally; sysop authorization unifies in the
   daemon (usrv-1dn).  DONE 2026-09-16: `identity::Local` in the
   daemon, served on `daemon.address` as `usrv.identity.v1`;
   `identity::Remote` in noded; the sysop password moves to
   `usrv.kdl`; `password_hash` daemon-side only (decided).
4. **The application becomes a child; the listeners move** (was
   phase 3).  Per-service attachment lands (PTY or Unix domain
   socket, with or without the TTY layer); telnet and SSH move to
   the daemon, which by now can both check credentials (phase 3)
   and spawn `noded`.  The local session-creation interface serves
   the application's web terminal and `call(1)`-style use.
   Destination routing itself is already done — see below — so what
   remains here is where the program runs, not which one.
5. **ukza attaches.**  The daemon's `Connector` becomes the gRPC
   client (gated on ukza-7fy); radio sessions flow through the
   session router (`core::session::Router`) — destination routing
   for real.  DONE 2026-09-06, ahead of phases 3 and 4:
   `core::engine::Attached` is the client (see
   [session-interface.md](session-interface.md)), and `Unattached`
   stays as what a station with no engine configured runs on.  Until
   phase 4 moves the listeners, **noded holds the listening
   attachment** and the daemon's attachment only dials out
   (`Listeners::none()`): two attachments listening would answer the
   same callers twice, and the TNC emulators only dial.  Phase 4
   makes the daemon's attachment the listening one and noded's goes
   away.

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
and shuts down cleanly.  Phase 4 extends it: telnet/SSH probes move
to the daemon, and a scripted telnet session reaches the spawned
application and runs a node command end-to-end (the dke.5 user-flow
harness, usrv-9lw, is the natural vehicle).  Phase 5 reuses the
interop harness against a live ukza: `noded/tests/ukza.rs` puts two
or three ukza instances on `ether` channels, or two on `axudp`
modems peered over UDP, attaches noded to one, and places a call
from another with ukza's `call`, asserting the node prompt and a
refused command: over AX.25, over NET/ROM to the node and to the
chat by its advertised alias, over INP3 from two hops away, and
over ROSE by X.121 number; an ARNGLL datagram sent to the node's
station is acknowledged by its engine, which is the whole of ARNGLL
at this interface.  It runs when `UKZA_BIN` names the directory
holding `ukza`, `ether`, `axudp` and `call`, and says it is skipping
otherwise.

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
