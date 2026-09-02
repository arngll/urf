# Session Daemon — Carving the Session Layer out of usrv

DRAFT for owner review.  Design for usrv-h6i, governed by
[scope.md](scope.md).  Names the owner-decision points inline;
annotate them.

## Problem

scope.md decides the topology: one session daemon owns every session
regardless of source — radio sessions arriving from ukza over gRPC,
and IP-side entries (telnet, SSH, web terminal).  It owns session
semantics (endpoints, registry, auth) and invokes programs for
incoming sessions; usrv's node/BBS/mail becomes a spawned
application.  This document says how usrv splits, in what order, and
which seams carry the cut.

## What the exploration established

* Telnet crosses the boundary clean: its only application reach is
  the opaque `mode::Maker` it forwards to `Session::new`.
* `src/apps/tty.rs` (1791 lines) moves wholesale — its only in-crate
  dependency is the `session::Io` bridge, which moves with it.  All
  four `NetworkHandle` impls (telnet, ssh, websocket, radio) are
  session-machinery.
* `src/apps/session/mode/spawn.rs` is already a machinery-only
  fork/exec mode with piped stdio and env metadata (`AXCALL`,
  `NODE_ID`).
* A daemon-side `Maker` needs only `EngineHandles` (connector,
  sessions, monitor_tx).  `Next::{Node, Bbs, Chat}` collapse into
  `Next::Spawn`; `StoreHandles`, `ServiceHandles`, and
  `StationView.config` belong to the application child.
* `session::State` depends only on `core::sessions` and
  `types::{keys, station}` — already daemon-side.
* SSH drags SFTP: `ssh/sftp.rs` (420 lines) is pure application (a
  BBS-mailbox view over `ftp.rs`'s path classifier); the SSH server
  takes `message::Handle` only to feed it.
* HTTP is separable: `http/terminal.rs` + `ws_io.rs` use 3 of
  `HttpState`'s 7 fields; the other ~20 routes are pure application.
* `util.rs` accept loops: telnet is the only entry-side user; six
  mail/info servers keep it in usrv.
* No entry server touches the monitor; `monitor_log`/`monitor_tx`
  coupling is application-side (node commands, HTTP pages, MQTT).
* Auth splits bimodally: the mail-protocol servers (SMTP, POP3,
  IMAP, NNTP, FTP) call exactly `AuthService::verify_password` and
  nothing else; everything else on `AuthService` is login/identity.
* The profiles table mixes 32 application columns with 4 identity
  columns, and `put()` destroys the identity columns
  (usrv-y21); sysop authorization is five disconnected mechanisms
  (usrv-1dn).

## What moves, what stays

| Moves to the daemon | Stays in usrv (the application) |
|---|---|
| `core/sessions.rs` (registry) | node, bbs, chat UIs and parsers |
| `core/policy.rs` (destination routing) | mail engine, stores, forward, housekeeping |
| `core/transport.rs` (`Connector` → gRPC client to ukza) | SMTP/POP3/IMAP/NNTP/FTP/finger/relay servers |
| `protocol/transport.rs` (`Adapter`) | webmail, mail_admin, webconfig, HTTP pages |
| `apps/tty.rs` wholesale (incl. `TtyIo`) | `util.rs` accept loops, `TlsState` for mail servers |
| `apps/telnet/` (server, login flow, codec, IAC) | monitor distribution (node commands, HTTP, MQTT) |
| `apps/ssh/` server (SFTP forwards to the app) | APRS, ISP gateway, TNC emulators |
| local session-creation interface (new) | chat engine (service task) |
| `apps/radio/`, `apps/session_policy.rs` | `apps/http/terminal.rs` + `ws_io.rs` (connect to the daemon) |
| `apps/session/` lifecycle, `State`, `Cache`, `mode` machinery, `gateway.rs`, `spawn.rs` | `mode/node.rs`, `mode/bbs.rs` adapters (with their apps) |
| auth: login flows, SRP exchange, identity store (below) | auth: password verification via daemon call |
| `SpawnServiceConfig` consumption | `SpawnServiceConfig` parsing (config crate is shared) |

## Boundary decisions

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
authorization unifies in the daemon (usrv-1dn).  DECISION (owner):
does `password_hash` live daemon-side only (mail servers RPC for
every check), or is a cached/duplicated verifier acceptable?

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
interface carries heard-station/monitor events (ukza-7fy), the
daemon becomes the source and the application subscribes like any
consumer.

**TTY discipline is per-service attachment configuration** (owner,
review round 1).  Session creation for a service is parameterized:
the invoked or connected service gets a Unix domain socket with the
daemon's built-in TTY discipline, a Unix domain socket raw, or a
fresh PTY.  `tty.rs` is the daemon-side discipline implementation;
a PTY master or a socket is just another `NetworkHandle`.  The
attachment kind lives in the service's configuration alongside
`SpawnServiceConfig`'s program and addresses.

## Naming and placement

**The session daemon is `usrv`** (owner, review round 1).  The
programs that plug into it get their own names: the node/BBS/mail
application takes a descriptive name — DECISION (owner): pick it —
and e.g. convers is convers.  The usrv repository hosts the daemon;
the application lives as a second workspace member under its new
name (extraction to its own repository stays cheap if the seam
holds).

## Migration phases

Every phase lands gate-green with the station fully functional.

0. **This document approved**; the application's name decided.
1. **In-tree seam.**  Application mode factories move out of
   `mode/mod.rs` behind a registration surface the binary assembles;
   session machinery stops importing `apps::{node, bbs}`.  The
   compiler enforces the cut (the test for "the coupling is gone" is
   that the machinery modules compile without the applications).
2. **Two binaries, one repo.**  The `usrv` binary becomes the
   daemon: entry servers, registry, auth login, TTY, and —
   temporarily — the in-process application modes, still linked.
   The application binary (new name) keeps mail/web/services.  The
   station runs as two processes; config splits (daemon file,
   application file) along the services-config seam.
3. **The application becomes a child.**  Per-service attachment
   lands (UDS cooked/raw, PTY); the daemon drops its linked modes
   and spawns the application for Node/Bbs/Chat destinations;
   foreign programs work via the same path (`SpawnServiceConfig`
   consumed at last); the local session-creation interface serves
   the application's web terminal and `call(1)`-style use.
4. **Identity store split** + verification call for mail-protocol
   servers (can land any time after phase 2; fixes usrv-y21,
   usrv-1dn).
5. **ukza attaches.**  The daemon's `Connector` becomes the gRPC
   client (gated on ukza-7fy); `Unattached` retires; radio sessions
   flow through `session_policy` → destination routing for real.

## Testing

Phase 1 is compiler-enforced.  Phases 2–3 extend the boot test:
both binaries boot, telnet/SSH probes pass against the daemon,
HTTP and mail-protocol probes against the application, and a scripted
telnet session reaches the spawned application and runs a node
command end-to-end (the dke.5 user-flow harness, usrv-9lw, is the
natural vehicle).  Phase 5 reuses the interop harness against a live
ukza.
