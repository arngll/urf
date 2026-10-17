# The Session Manager

DRAFT for owner review, 2026-10-16; revised to the owner's answers
of the same day (section 6).  Governs the restoration of the
per-session design: stationd spawns a program for each session, and
ubbnode is that program.  Supersedes the parts of
[session-daemon.md](../../stationd/design/session-daemon.md) and
terminal-interface.md, now deleted, that made ubbnode a long-running
daemon.  Paths below are as the tree was when it was written:
`stationd/` is the crate renamed from `sessiond`.

**Status (2026-10-16).**  The plan in section 5 has landed, one bead
each under urf-5l8: the stores across processes (urf-5l8.1), shared
code in `urf` (.2), `proto/station` (.3), the session manager (.4),
packetd's configuration (.5), `Call` (.6), the bus and the chat and
CONVERS components (.7), the station's services (.8), the Internet
servers (.9), ubbnode as a per-session program (.10), the live tests
(.11), the ttylink operator port (.12) and these documents (.13).

## 1. Problem

The design was that the session daemon manages sessions and spawns a
program for each one.  The node/BBS program is one such program, run
once per session; it listens for nothing.  What was built instead is
a long-running ubbnode that listens on packetd and on stationd, holds
every session in one process, and serves every Internet protocol
itself.  The owner ruled (2026-10-16) that this is wrong and that the
system returns to the original direction, with these decisions:

- `sessiond` is renamed `stationd`, the station daemon.  Its
  configuration is the station's.  It manages sessions and serves
  every Internet protocol listener: telnet, SSH and SFTP, HTTP and
  the web terminal, SMTP, POP3, IMAP, NNTP, FTP, finger and the rest.
- stationd treats packetd and the host's IP stack as two parallel
  implementations of protocols.  packet.v1 is to packetd what BSD
  sockets are to the kernel.  stationd listens and accepts on each
  the same way, and configures packetd's policy (`Station.Configure`,
  `Route*`) from the station configuration, as a host's boot
  configures its interfaces and routes.
- Each established session runs its own process, invoked by
  stationd, ax25d-style.  ubbnode is such a program and nothing
  more.
- packetd, packet.v1, `Configure`, `Route*` and packetctl stay as
  they are.  packetctl serves the station with no stationd: a pure
  digipeater is packetd and packetctl.

There are no users.  Nothing here is migrated or kept compatible:
what goes is deleted and what is new is written.

## 2. The intended model, and where it was abandoned

### 2.1 What the record says

scope.md, first version (36eb8ee8, 2026-09-02), the layer table:

> | Session | session daemon | … Muxes radio sessions from ukza and
> IP-side entries (SSH, telnet, web terminal); owns the actual session
> and its semantics — endpoints, registry, auth; invokes programs for
> incoming sessions. |
> | Application | usrv | The node/BBS/mail application, spawned by
> the session daemon like any other program. |

and, unchanged to this day:

> The spawn model is ax25d's: the session daemon routes an incoming
> session by destination callsign to a registered service and invokes
> the program with plain fork/exec — children inherit their
> descriptors, no fd passing between processes is needed.

session-daemon.md, first version (58adf943, 2026-09-02), phase 3:

> **The application becomes a child.**  Per-service attachment lands
> (UDS cooked/raw, PTY); the daemon drops its linked modes and spawns
> the application for Node/Bbs/Chat destinations; foreign programs
> work via the same path (`SpawnServiceConfig` consumed at last)

and its definitions (b838c842): "Sessions are implemented by programs
that usrv simply spawns as user processes", and an **attachment** is
"a PTY (with or without signal handling), or a Unix domain socket for
standard input, output, and error; in either case with or without
usrv's TTY layer".  The epic, usrv-h6i, says the same: "invokes
programs for incoming sessions via fork/exec; usrv (node/BBS/mail)
becomes a spawned application".

One tension was there from the start: scope.md also had the spawned
application serve "the station's HTTP/HTTPS".  The owner's ruling
resolves it: the Internet listeners are stationd's.

### 2.2 Where it was abandoned

1. **2026-09-02, b838c842 (usrv-h6i.3).**  Phase 2 was reordered so
   that the listeners and every store stayed in noded.  The stated
   reason, still in session-daemon.md: the original phase 2 "required
   both processes to open the same SQLite files, which the store
   layer does not support", and "the store layer is single-process by
   construction, and making it multi-process-safe would be a redesign
   in service of a configuration phase 4 abolishes."
2. **2026-09-06, 84a15a60 (usrv-h6i.6.9).**  "The daemon attaches
   outbound-only; noded keeps the listeners": noded, not the daemon,
   held the listening attachment to packetd.
3. **2026-09-16, comment on usrv-h6i.4.**  The same claim, stronger:
   "noded's stores are single-process SQLite … so a per-session noded
   cannot open them.  The shape that fits both is: noded stays one
   long-running process and the daemon attaches each session to it".
4. **2026-09-17, 85327ebe and 29b8f021 (usrv-h6i.4.1, .4.2).**  The
   owner's ruling, "treat telnet et al like any other session-level
   protocol; keep it in usrv, bytes arriving are given as messages to
   noded (or whatever is spawned by configuration, if it's a spawn
   port)", was built as noded being a long-running client of both
   daemons.  The phase's text records the departure itself: "Not
   built, and not asked for by the ruling: the application as a
   supervised child of usrv, a per-session `noded`".  scope.md was
   never amended to match; it still says noded is "spawned by the
   daemon like any other program".
5. **2026-10-16, 71a3f11e (urf-e5u.21).**  `proto/terminal` and
   `urf::terminal`: sessiond became a telnet and SSH front end that
   hands sessions to a long-running ubbnode.

### 2.3 The SQLite claim is false

SQLite is built for many processes on one database:

- The FAQ (<https://www.sqlite.org/faq.html>, question 5): "Multiple
  processes can have the same database open at the same time.
  Multiple processes can be doing a SELECT at the same time.  But
  only one process can be making changes to the database at any
  moment in time, however."
- File locking (<https://www.sqlite.org/lockingv3.html>) describes
  the SHARED, RESERVED, PENDING and EXCLUSIVE locks by which separate
  processes coordinate on one file.
- WAL (<https://www.sqlite.org/wal.html>): readers do not block the
  writer and the writer does not block readers; there is one writer
  at a time; every process must be on the same host, since WAL does
  not work over a network filesystem.
- `busy_timeout` (<https://www.sqlite.org/c3ref/busy_timeout.html>)
  installs a busy handler that sleeps and retries for up to the given
  time when another connection holds the lock, instead of failing
  with `SQLITE_BUSY` at once.
- Transactions (<https://www.sqlite.org/lang_transaction.html>):
  `BEGIN DEFERRED` starts no write; a later write must upgrade the
  read, and if another connection has written meanwhile the upgrade
  fails with `SQLITE_BUSY` (in WAL, `SQLITE_BUSY_SNAPSHOT`,
  <https://www.sqlite.org/rescode.html#busy_snapshot>), which no busy
  handler can cure, because the reads it made are stale.
  `BEGIN IMMEDIATE` takes the write lock first, so it waits under the
  busy handler and then sees the latest data.

What the 2026-09-02 findings found were defects in this code, not a
limit of SQLite, and they are cured by using SQLite as documented.
The code today:

- `urf/src/store/actor.rs` opens every store with
  `PRAGMA busy_timeout = 5000; PRAGMA journal_mode = WAL;
  PRAGMA synchronous = NORMAL; PRAGMA foreign_keys = ON;`.  WAL and
  busy_timeout are set.  (The brief for this document said they were
  not; they are, and were in September too.)
- Every write transaction is `unchecked_transaction()`, which is
  `BEGIN DEFERRED`, with read-then-write bodies:
  `ubbnode/src/store/message/handle.rs` (eight sites),
  `urf/src/identity/store.rs` (`update`).
- `ubbnode/src/store/{profile,wp,hadr,mheard}.rs` use no
  transactions: get-or-create, WP update, the HADR average and MHEARD
  eviction are bare read-modify-write sequences.
- Schema creation and migration run at open, outside a write lock
  (`hadr.rs`, `message/handle.rs`), so two processes opening a fresh
  database race.

And the proof that multi-process SQLite works here is already in the
tree: `identity.db` is opened by stationd (`stationd/src/main.rs`)
and by ubbnode (`ubbnode/src/main.rs`) at the same time, by the
owner's ruling of 2026-09-16.

The cure (section 5, task 1): every transaction that writes is
`BEGIN IMMEDIATE`; every read-modify-write runs inside one; schema
creation and migration run inside one at open.  WAL and
`busy_timeout` stay as they are, with `busy_timeout` set first.
Turning a database that is not yet in WAL to WAL is itself a read
then a write: SQLite reads the header and then upgrades to write it,
and the upgrade fails with `SQLITE_BUSY` at once, without the busy
handler, when another connection holds the write lock, as it does
when several processes open a new database together.  An open that
gets `SQLITE_BUSY` from `PRAGMA journal_mode = WAL` waits for that
writer with `BEGIN IMMEDIATE; COMMIT;`, under the busy handler, and
sets WAL once more; the database is then in WAL and nothing is left
to write.  A second `SQLITE_BUSY` fails the open.  A store connection
is one per process per database, on the `DbActor` thread, as now.
`synchronous = NORMAL` comes after the conversion, not before it: the
conversion is a write in rollback mode, where SQLite says NORMAL can
leave the database corrupt after a power failure at the wrong
moment, and only WAL is safe with NORMAL
(<https://www.sqlite.org/pragma.html#pragma_synchronous>).  Every
statement a store prepares goes through the connection's statement
cache (`prepare_cached`), which holds more statements than the
message store has; the schema and migrations at open run as batches.

## 3. What ubbnode does today

Classes:

- **(a) per session** — the node prompt, the BBS, the commands and
  one user's session state;
- **(b) shared, long-lived state** many sessions use;
- **(c) station services** independent of any session.

All paths are under `ubbnode/src/`.

| Module | What it is | Class |
|---|---|---|
| `session/mod.rs`, `session/mode/mod.rs` | `State`, `Session`, the `Mode` machinery, `Cache`, `Maker`, `AppModes` | a |
| `session/mode/gateway.rs` | outbound call relay (`CONNECT`) | a |
| `session/mode/chat.rs`, `session/mode/convers.rs` | one user's view of chat and CONVERS | a |
| `session/mode/fbb_relay.rs`, `session/mode/abtp.rs`, `session/mode/didadit.rs` | inbound forwarding and file transfer on a session | a |
| `session/mode/spawn.rs` | running a spawn service's program inside ubbnode | goes (stationd spawns) |
| `node/` (`mode.rs`, `text_ui.rs`, `connect.rs`, `node_commands.rs`, `service_commands.rs`, `station_commands.rs`, `sysop_commands.rs`) | the node prompt and its commands | a |
| `bbs/` (`controller.rs`, `commands.rs`, `format.rs`, `mode.rs`, `sysop.rs`) | the BBS | a |
| `command/`, `commands.rs`, `definitions/` | the command language and its definitions | a |
| `radio/` (`mod.rs`, `io.rs`) | bridge from a circuit to a `Tty` | a (becomes stdio to `Tty`) |
| `router.rs` | `ServiceRouter`: destination routing, barred callers, SFTP, chat-link diversion, MHEARD for layer 3 callers, what the caller has proved | goes to stationd |
| `wiring.rs` | `AppModes` assembly | a |
| `store/` (`message/`, `profile.rs`, `wp.rs`, `hadr.rs`, `mheard.rs`) | the SQLite stores | b |
| `types/` (`user.rs`, `wp.rs`, `mheard.rs`, `fwd_history.rs`) | store record types | b |
| `chat/` (`engine.rs`, `message.rs`, `protocol.rs`, `roster.rs`, `types.rs`), `services/chat.rs` | the chat room, its users, and links to other nodes | b (room) and c (links) |
| `convers/` (`engine.rs`, `protocol.rs`, `types.rs`), `services/convers.rs` | the CONVERS conference and its host links | b (conference) and c (links) |
| `mail/` (`filters.rs`, `delivery.rs`, `file.rs`, `bbs_config.rs`, `sysop.rs`) | mail filters, delivery, notices to the sysop | b (used by sessions and by services) |
| `mail/fbb/`, `mail/session.rs`, `mail/abtp.rs`, `protocol/abtp/`, `protocol/didadit/` | FBB/B1/B2, ABTP and DIDADIT protocols, sans-IO | b (used by sessions and by services) |
| `forward/` (`task.rs`, `service.rs`, `session.rs`, `abtp.rs`), `mail/` (`engine.rs`, `routing.rs`, `r_line.rs`, `rfc822.rs`, `wire.rs`, `wp/`, `script/`, `housekeeping.rs`) | the forwarding schedule, mail routing, R: lines, RFC 822 mail, White Pages, outbound forward sessions, connect scripts, expiry | c |
| `services/beacon.rs`, `mail/ui_beacon.rs` | UI beacons, FBB mail beacons | c |
| `services/mheard.rs`, `services/heard.rs` | MHEARD from packetd's monitor; trimming | c |
| `services/mail_timer.rs` | White Pages housekeeping | c |
| `isp/` (`gateway.rs`, `smtp_client.rs`, `pop3_client.rs`) | ISP mail gateway | c |
| `upnp.rs` | UPnP port mappings | c |
| `http/` (`pages.rs`, `routes.rs`, `webmail/`, `mail_admin/`, `webconfig/`, `logviewer.rs`, `aprs_pages.rs`, `metrics.rs`, `editor.rs`, `auth.rs`, `layout.rs`, `style.rs`) | the web UI | c |
| `http/terminal.rs`, `http/ws_io.rs` | the web terminal (WebSocket) | c (listener); its sessions are a |
| `rhp/` | RHP over WebSocket for WhatsPac; its calls go through `Calls` as a session's do (urf-6ku.22) | c |
| `smtp.rs`, `smtp/`, `pop3.rs`, `pop3/`, `imap/`, `nntp/`, `ftp.rs`, `finger.rs`, `relay.rs`, `ssh/sftp.rs` | the Internet mail and information servers, the PAT/Winlink relay, SFTP | c |
| `aprs/` (`client.rs`, `geo.rs`, `symbol.rs`) | client of aprsd, for node commands and web pages | a (commands) and c (pages) |
| `main.rs` | assembles all of the above in one process | goes |
| `sim_tests.rs`, `sim_tests/` | deterministic two-node forwarding simulation | test of c |

In-memory state ubbnode shares across sessions today, beyond the
stores: `urf::sessions::Sessions` (USERS, finger, the web pages), the
monitor ring and broadcast (`urf::monitor`), the chat room, the
CONVERS conference, and the forwarding schedule (`Forwarding`'s
partners, timers and when each was last reached).

## 4. Target architecture

### 4.1 stationd

stationd is the station.  It reads the station configuration and:

1. **Configures packetd** at boot and on reload, with
   `Station.Configure` and `Route*` as they stand.  The identity is the
   station configuration's: the NET/ROM node is `netrom.id` with
   `netrom.alias`, and the `rose`, `arngll`
   and `port` blocks name the rest, in the grammar `packetctl.kdl`
   shares; the
   `netrom` and `rose` blocks' `route` lines are the static routes,
   which become exactly packetd's locked ones.  stationd applies them
   once its attachment registers and again whenever it registers anew
   after packetd restarts.  A configuration that names none of
   `netrom`, `rose`, `arngll` or `port` leaves packetd's identity to
   `packetctl`.
2. **Listens on both protocol stacks.**  On packetd, with packet.v1
   `Listen`, `Calls` and `Accept` (`urf::packet`), for every address
   a service names: callsigns per port, NET/ROM callsigns with their
   aliases, ROSE addresses.  On the host's IP stack, for telnet, SSH,
   HTTP, SMTP, POP3, IMAP, NNTP, FTP, finger and the relay.
3. **Routes each session** by destination: the called address and,
   for AX.25, the port (`urf::session::Destinations`, which moves
   here with `router.rs`'s rules); for TCP, the listening socket.
   Before routing it refuses a barred caller, records a layer 3
   caller in MHEARD, and decides what the caller has proved.
4. **Spawns the service's program** with fork/exec, one process per
   session, attached as the service's configuration says (4.1.1).
   stationd copies bytes between the session (circuit, telnet, SSH
   channel, WebSocket) and the child, with packet.v1's flow control
   reaching the child as a full socket.  The session ends when either
   side ends: the child's exit disconnects the circuit; the circuit's
   end closes the child's descriptor and, after a grace period,
   signals it.  stationd reaps every child.
5. **Passes the caller in the environment** (4.6): `URF_REMOTE_USER`,
   `URF_PROTOCOL`, `URF_AUTHENTICATED`, `URF_CONFIG`.
6. **Hosts the shared state and the station services** (4.3).
7. **Serves the station socket** (4.4) to the processes it spawned.

### 4.1.1 Attachment and the line discipline

The owner's ruling (2026-10-16): stationd runs `urf::tty` on
interactive sessions (telnet, SSH, the web terminal, and RF sessions
that invoke ubbnode), and the program it invokes controls that
discipline through an explicit interface to stationd, the analogue of
termios.  ubbnode does not run `urf::tty` itself: it reads lines in
cooked mode and bytes in raw mode from stationd's discipline, and
changes modes through `Tty`.

**Attachment kinds**, one per service:

| Kind | The child's stdin, stdout and stderr | Line discipline |
|---|---|---|
| `tty` | a Unix domain socket pair | stationd's `urf::tty`, controlled by the child through `Tty` (below) |
| `socket` | a Unix domain socket pair | none: bytes as they arrive |
| `pty` | the slave side of a fresh PTY, with or without signal handling (`ISIG`) | the kernel's, set by the child with `tcsetattr(3)`; none from stationd |

A program on `socket` or `pty` gets no discipline from stationd and
does its own editing and echo, or leaves them to the kernel's PTY.

Each `spawn` service in the station configuration names its
attachment beside its `program`, `args` and `address` lines
(`urf::config::services::SpawnServiceConfig` gains the field):

```kdl
spawn "NODE" {
    program "/usr/libexec/urf/ubbnode"
    address ax25 "N7LEM" port="vhf"
    address tcp "[::]:23"
    attach "tty"
}
spawn "TIP" {
    program "/usr/local/bin/tip-gateway"
    address ax25 "N7LEM-5"
    attach "pty" signals=#false
}
```

The node, BBS and chat services are spawn services for ubbnode with
`attach "tty"`; ubbnode's arguments say which it starts in.

**What the discipline does where.**  stationd sets each session's
initial terminal from its origin:

| Origin | Echo | Line ending |
|---|---|---|
| telnet, SSH | `Character` | `CrLf` |
| web terminal | `Character` | `Lf` |
| AX.25, NET/ROM, ROSE | none (the caller's terminal echoes) | `Cr` |

The mode starts `Cooked`, and the character set is the service's.
Backspace and DEL, word kill (^W) and line kill (^U) matter on
full-duplex telnet and SSH, where the caller types into the station a
character at a time.  On half-duplex RF a line arrives whole, so they
seldom occur, and where they do they edit the line as typed.  The
discipline therefore runs the same on both.

**The `Tty` service** is on the session's station socket (4.4), so
it lives exactly as long as the session.  Its operations take
`urf::tty`'s `Mode`, `EchoPolicy`, `LineEnding` and `Charset`:

| Operation | termios analogue | Effect |
|---|---|---|
| `Get` | `tcgetattr` | the mode, echo, line ending and character set in force, and the input and output offsets (below) |
| `SetMode(Cooked \| Raw)` | `ICANON` on or off | cooked: line editing, echo as set, output line-ending conversion; raw: bytes pass both ways untouched, with no echo |
| `SetEcho(None \| Character \| Line)` | `ECHO` | `None` while a password is typed |
| `SetCharset(Ascii \| Utf8)` | `IUTF8` | how erase counts a character |
| `Drain` | `tcdrain` | returns when every byte the child has written has been handed to the session's transport |

The line ending is fixed by the origin, and `Get` reports it.

**Ordering.**  A mode change must take effect at an exact point in
the data, which a channel beside the data does not give by itself.
Every `Set` therefore names the output offset: the number of bytes
the child has written to its stdout so far.  stationd applies the
change after it has read exactly that many bytes from the child, as
`tcsetattr(TCSADRAIN)` does, and answers with the input offset: the
number of bytes it had delivered to the child's stdin when the
change took effect.  Bytes before that offset were processed under
the old settings, and bytes after it under the new.  A partial line
held in cooked mode when raw is set is delivered as raw bytes at that
point, as clearing `ICANON` makes pending input readable.  A BBS that
writes its "go binary" line and sets raw therefore knows that its
prompt went out cooked and that the first byte of the transfer is
read raw.

**What the child reads.**  In cooked mode each line reaches the
child's standard input ended by one LF, as `ICRNL` would deliver it,
and the input offset counts that byte; in raw mode it reads the bytes
as they came.  What the child writes is converted to the origin's
line ending in cooked mode and passes untouched in raw.

**Which program.**  The node, BBS, chat, CONVERS and ABTP services
keep their own blocks in the station configuration, and stationd
runs ubbnode for them, found beside stationd's own program, as
`ubbnode node`, `ubbnode bbs`, `ubbnode chat`, `ubbnode convers` or
`ubbnode abtp`, attached `tty`; a gateway is `ubbnode gateway NAME`.
A `spawn` block names any other program.  stationd reads the whole
station configuration.

**Lifetime.**  `Tty` exists from the spawn to the end of the session.
On a `socket` or `pty` session every `Tty` call is
`FAILED_PRECONDITION`.  When the session ends, stationd closes the
station socket with it.

### 4.2 ubbnode, the per-session program

ubbnode is started by stationd with the session on standard input and
output, its station socket on descriptor 3, and the caller in the
environment (4.6).  It:

- opens the stores it needs directly (`identity.db`, the message,
  profile, WP, HADR and MHEARD stores), as SQLite is meant to be used
  by many processes (2.3);
- runs one `Session` over its standard input and output, reading
  lines in cooked mode and bytes in raw mode from stationd's
  discipline, and setting mode and echo through `Tty` (4.1.1);
- places outgoing calls through the station socket (4.5);
- takes part in chat and CONVERS on the bus (4.4.1), and reaches
  forwarding and the session table through the station socket;
- subscribes to packetd's `Monitor` for the MONITOR command, and reads
  NODES, ROUTES, LINKS and PORTS from packetd, through `urf::packetd`;
  it places no call there;
- asks aprsd directly for the APRS commands, as now;
- exits when the session ends.

It listens for nothing and serves nothing.  `main.rs`, `router.rs`,
`radio/`, `http/`, `rhp/`, the servers, `services/`, `isp/`,
`upnp.rs` and `forward/task.rs` leave it.

### 4.3 Where shared state and station services live

Decided (owner, 2026-10-16): chat and CONVERS talk to remote systems,
so their link side is stationd's.  The users taking part
interactively run programs separate from stationd: ubbnode in its
chat or CONVERS mode.  stationd's chat and CONVERS components reach
those programs over a local publish/subscribe bus (4.4.1), not by a
per-session call.  Everything else in classes (b) and (c) is
stationd's.

| What | Where | Reached by a session through |
|---|---|---|
| session table | stationd | station socket, `Sessions` |
| the bus, and on it the chat rooms and CONVERS channels | stationd | station socket, `Bus` |
| chat links to other nodes: RTL handshake, keepalives, gossip relay, duplicate suppression | stationd's chat component, a bus client | — |
| CONVERS host links | stationd's CONVERS component, a bus client | — |
| forwarding schedule, outbound forward sessions, connect scripts, housekeeping | stationd | station socket, `Forward` |
| outgoing calls for a session | stationd | station socket, `Call` |
| beacons, mail beacons, MHEARD updater, heard trimming, WP housekeeping, ISP gateway, UPnP | stationd | — |
| HTTP (pages, webmail, admin, webconfig, logs, APRS pages, metrics, RHP, web terminal), SMTP, POP3, IMAP, NNTP, FTP, finger, relay, SFTP | stationd | — |
| the ttylink operator port | stationd (4.8) | — |
| the stores | SQLite files | opened directly by every process |
| monitor and routing tables | packetd | packet.v1, read directly |

One address carries two kinds of caller.  A configured link partner
calling the chat or CONVERS address is a node-to-node link, and a
person calling it is a user.  stationd's router tells them apart as
`ServiceRouter::answer_chat_link` does today, by caller: a link goes
to the component in-process, and a user gets a spawned ubbnode in
chat or CONVERS mode.  Outbound links are the components' own
packet.v1 circuits.

`chat/engine.rs` and `convers/engine.rs` split along that line.  The
link protocols, the gossip relay and duplicate suppression go to
stationd's components.  The user's side, reading slash commands and
formatting what is heard, goes to ubbnode's chat and CONVERS modes.
Who is in which room or channel is the bus's presence (4.4.1).

Code placement (decided, owner, 2026-10-16): what both stationd and
ubbnode use is in `urf`, since programs never depend on programs
([layering](../../design/layering.md)).  That is the stores and their
record types (`urf::store::{message, profile, wp, hadr, mheard}`);
mail filters and delivery, the FBB, B1/B2, ABTP and DIDADIT
protocols and the sessions that answer them (`urf::mail`); and the
chat and CONVERS wire formats the bus messages carry.  What only
stationd uses moves to stationd: the components, the forwarding
schedule (`stationd::mail::forwarding`), mail routing, R: lines,
RFC 822 mail, White Pages, connect scripts, the outbound forward
sessions (`stationd::forward::{session, abtp}`) and every server.
The node, the BBS, the command language and the session modes stay
in ubbnode.

### 4.4 The station socket

Decided (owner, 2026-10-16), as proposed.  Each spawned process gets
a station socket of its own: one end of a Unix domain socket pair
that stationd creates for the session and the child inherits across
exec as descriptor 3, as it inherits its standard input and output
(scope.md: "children inherit their descriptors").  stationd serves
gRPC on the other end, `proto/station` (package `station.v1`).  The
socket is the session: it needs no name, path or credential check, a
child speaks only as its own session's caller, and stationd closes it
when the session ends.  The services:

- **`Tty`**: the line discipline's control (4.1.1).
- **`Bus`**: chat and CONVERS (4.4.1).
- **`Call`**: an outgoing call for this session (4.5).
- **`Forward`**: the requests of `forward/service.rs`'s
  `ForwardCommand` that need the schedule: `ReceiveMessage`,
  `Dispositions`, `Reached`, `SessionEnded`, `ForwardNow`,
  `RoutePending`, `RunHousekeeping`, `Partners`, `Partner`,
  `TxQueue`, `Offer`.  An inbound forward session in ubbnode (the BBS
  hearing a SID, ABTP) speaks the protocol itself and goes through
  `Forward` for what the schedule decides.
- **`Sessions`**: the session table, for USERS, STATS, DUMP, LINKED
  and SEND; each entry names its caller, how it arrived (protocol,
  remote address, port), service and child's pid, what the session
  says it is doing (`Doing`, which the child sends as it enters each
  mode) and the call stationd placed for it and has not seen end.
  `Tell` says a line to another session through its line discipline,
  outside the child's own output; only a sysop's session may.  There
  is no other table: `urf::sessions` is gone (urf-6ku.21, urf-6ku.22).

#### 4.4.1 The bus

The bus is a task in stationd.  Its clients are the processes stationd
spawned, each through `Bus` on its own station socket, and stationd's
chat and CONVERS components in-process.  It has no socket of its own:
every participant is a session stationd spawned, so the station
socket already says who is speaking, which a shared socket among
processes of one user could not.

**Topics.**  A topic is a name: `chat/<room>` for a chat room and
`convers/<channel>` for a CONVERS channel, its number in decimal.  The
chat component subscribes to every `chat/` topic and the CONVERS
component to every `convers/` topic.  A topic exists while anyone is
joined to it.

**A member** is a callsign, the node it is on (this station, or the
remote node a link reported it from), and its attributes: the name
and QTH from the profile store for chat, and the personal text for
CONVERS.

**Messages.**  `Bus` is one bidirectional stream per process.  Up,
from a participant:

| Message | Meaning |
|---|---|
| `Join{topic, attributes}` | join the topic as this session's caller |
| `Leave{topic}` | leave it |
| `Say{topic, kind, text, to}` | say a line to the topic, or to one member of the conference when `to` is set |
| `Update{topic, attributes}` | change one's attributes |
| `Rename{name}` | CONVERS: take another name (`/name`) |
| `Invite{to, topic}` | CONVERS: invite a member to a channel |
| `SetTopic{topic, text}` | CONVERS: set a channel's topic |
| `Members{topic}` | ask for the topic's members again |
| `History{topic}` | chat: ask for the room's past lines |
| `Topics{conference}` | chat: ask for every topic and who is on each (`/T` alone) |

Down, to every member of the topic, in one order per topic:

| Message | Meaning |
|---|---|
| `Joined{topic, members}` | to the joiner only, and in answer to `Members`: who is on the topic now |
| `Arrived{topic, member}` | someone joined |
| `Departed{topic, member}` | someone left, or their session or link ended |
| `Said{topic, from, kind, text, to}` | a line, to the topic or to one member |
| `Changed{topic, member}` | someone's attributes or name changed |
| `Invited{topic, from, to}` | CONVERS: an invitation |
| `TopicSet{topic, by, text}` | CONVERS: a channel's topic |
| `TopicList{conference, topics}` | to the asker only, in answer to `Topics`: each topic with its members, as `Joined` carries them; it belongs to no topic and its sequence is 0 |

Every message down also carries:

- `at`: when stationd heard it, or the time a link reported for it;
- `origin`: said here, or heard over a link, naming that link's node;
- `sequence`: its place in the topic's one order, so a participant
  sees a gap and orders replayed history against what it hears live.

`kind` tells a line said from a line acted (an action) and from a
notice the component itself publishes.

`to`, in `Say` and `Said`, names a member of the conference (chat or
CONVERS), not of one topic, as CONVERS `UMSG` and BPQ's private
messages reach a user wherever they are.

stationd stamps `from` and the member in `Join` with the session's
caller, so a participant cannot speak as anyone else.  The
components publish for remote members with the remote node named,
and hear everything said locally, which they relay on their links.

The bus carries what was said and who said it, not how it is shown.
Each UI is a ubbnode mode (`ubbnode chat`, `ubbnode convers`), which
formats what it hears as its conference does: BPQ's `KZ2X:` style,
CONVERS's `<kz2x>:`, bells and join notices.  A mode keeps only its
display state (verbose, sounds); what other stations see of a
member is the component's.

**Joining, leaving, saying, hearing.**  A participant joins with
`Join` and learns the topic's members from `Joined`; it says with
`Say` and hears every `Said`, `Arrived`, `Departed` and `Changed` on
its topics, its own `Said` included, so every member sees one order.
Changing chat topic or CONVERS channel is `Leave` then `Join`.  When
a participant's stream or session ends, the bus publishes `Departed`
for each topic it was on.

**A reader that falls behind.**  The bus drops nothing.  Each
reader's queue has a limit; while a reader's queue stays at or over
its limit for longer than a configured period, or reaches a hard
cap, the bus ends that reader's `Bus` stream with
`RESOURCE_EXHAUSTED` and publishes `Departed` for it on every topic,
so a slow RF user cannot hold up a room and no reader ever sees a
gap.  The rule is the same for every reader, the chat and CONVERS
components' links included.  The mode tells its caller it was
disconnected for falling behind.  A caller who enters the mode again
is attached anew: the mode, which keeps its room or channel, its
attributes and its display state, opens a new `Bus` stream, joins
again and lists who is there (urf-5l8.19).

**History.**  The bus keeps none.  The chat component keeps each
room's recent lines, those said here and those heard over its links,
and the CONVERS component each channel's; a joiner who asks
(`History`) gets them as `Said` messages to that member only, with
their original `at`, `origin` and `sequence`.  Both components keep
it the same way: the component's own end of the bus
(`bus::Component`, owned by the component's task) remembers each
line it publishes or hears, up to the number the component sets, and
answers `History` itself.

**Two conferences.**  Chat and CONVERS are two components with two
topic spaces and no bridge: a chat member and a CONVERS member never
see each other.

**As built** (urf-5l8.7).  `Arrived` goes to every member of the
topic but the joiner, who has `Joined` instead; `Joined`, whether
for a join or in answer to `Members`, carries the sequence of the
topic's latest message.  `Departed` goes to the members who remain.
A private `Said` goes to every member of the conference whose
callsign or name is `to`, and to the speaker.  `Rename` changes the
member's name on every CONVERS channel it is on.  A reader's limit
is 64 messages, its hard cap 1024, and the period 60 seconds, for
the bus's readers and the components' links alike; these are
stationd's constants, not yet the station configuration's.  Each
component keeps the last 1440 lines of each room or channel.  A
component takes a member's `Leave` followed at once by its `Join` as
one move on its links (BPQ's topic frame, CONVERS's channel change).
On the links, a `Notice` is not relayed and an action goes as a
line.  A caller at the chat or CONVERS address whose callsign is one
of that component's configured links is a link, handed to the
component; anyone else gets `ubbnode chat` or `ubbnode convers`.  A
member at another CONVERS host goes on the bus under its conference
name; a member here who gives no name is known to the other hosts
by its callsign in lower case.

### 4.5 Outgoing calls

Decided (owner, 2026-10-16): a program run for a user never connects
out as the station's callsign.

A session's `CONNECT` is a `Call` on its station socket: a
bidirectional stream whose first message names the endpoint
(`node/connect.rs`'s forms: a NET/ROM callsign, a port and callsign
with digipeaters, a ROSE address).  stationd places the circuit on its
own packetd attachment, with the source session-wiring.md gives: the
caller's callsign with the SSID flipped, whether the caller arrived
over the air or by telnet, SSH or the web.  The stream then
carries the circuit's bytes both ways and ends with the circuit's
close reason.  The child relays its standard input and output to it
(`session/mode/gateway.rs`) until the user leaves.

stationd refuses the call, `PERMISSION_DENIED`, when that source is
any of the station's own callsigns: the station callsign,
`station.ax25_callsign`, `station.netrom_callsign`, or any address a
service answers at.  It refuses a caller who has not proved they may
transmit (`router.rs`'s `may_transmit_unproved`) the same way.  The
station socket is where this is enforced because packetd cannot be
the place: packet.v1 lets any client use any callsign (packet-api.md
6.9), stationd and its children are packet.v1 clients alike, and
packet.v1 stays as it is.  Since stationd places every call, the
earlier `IN_USE` problem (a child calling from an address stationd's
listener holds) does not arise.  Children run as stationd's user and
can reach packetd's socket; that is not a security boundary (4.6).

### 4.6 Identity and authentication

Decided (owner, 2026-10-16):

- stationd is unprivileged and never runs as root.  Its children run
  as the same user.  There is no per-service user or group.
  Protecting data is the administrator's job, with ordinary file
  permissions.
- **Internet callers log in at stationd**: telnet (callsign and
  password, or SRP-6a), SSH (password or key), the web terminal (HTTP
  login), against `identity.db`.
- **RF callers are who packetd says**: the operator packetd names
  behind the circuit, else the caller's address.
- **Sysop at the node prompt**: the PASSWORD challenge runs in
  ubbnode against `identity.db`, as now, and lasts for that process.
  An authenticated caller's roles are read from `identity.db` by the
  child.
- The mail servers check passwords in stationd through `urf::auth`.

The child learns who the caller is from the environment stationd sets
at spawn.  The whole set:

| Variable | Value | Set |
|---|---|---|
| `URF_REMOTE_USER` | the caller's callsign, uppercase ASCII, with `-SSID` when the SSID is not 0: `KZ2X`, `KZ2X-7`.  A telnet, SSH or web login names an operator, with no SSID. | always |
| `URF_PROTOCOL` | how the caller reached the station: `AX.25`, `NET/ROM`, `ROSE`, `telnet`, `ssh` or `http` (the web terminal).  A NET/ROM circuit routed by INP3 is `NET/ROM`. | always |
| `URF_AUTHENTICATED` | `true` when the caller authenticated to stationd.  Unset or any other value means not authenticated. | only when true |
| `URF_CONFIG` | the path of the station configuration stationd read, so the child finds the stores and its definitions | always |

The old names go: `CALLSIGN` and `AUTHENTICATED` become
`URF_REMOTE_USER` and `URF_AUTHENTICATED`; `PROTOCOL` becomes
`URF_PROTOCOL`.  `NODE` is in the configuration; `ROLES` is in
`identity.db`; `PACLEN`, `REMOTE` and `PORT` are stationd's, which
holds the circuit, places the calls and keeps the session table.

### 4.7 What becomes of each piece

| Piece | Becomes |
|---|---|
| `proto/terminal`, `urf::terminal`, `stationd/src/terminals/` (the `terminal.v1` server and descriptors) | deleted; stationd's telnet and SSH sessions go to its own router |
| `stationd/src/telnet/`, `stationd/src/terminals/{telnet,ssh}.rs` (the protocols and login) | kept in stationd |
| `ubbnode/src/router.rs` | its rules move to stationd's router; the file is deleted |
| `ubbnode/src/radio/` | deleted; stationd bridges a circuit to its `urf::tty` |
| `urf::tty` | runs in stationd only, one per `tty` session, controlled by `Tty`; ubbnode's `Session` reads its standard input instead |
| ubbnode's Internet servers, `http/`, `rhp/`, `isp/`, `upnp.rs` | move to stationd |
| the web terminal (`http/terminal.rs`, `ws_io.rs`) | stationd's HTTP; each WebSocket is a session that spawns ubbnode |
| `ssh/sftp.rs` | stationd's SSH, in-process over the message store |
| `chat/`, `convers/`, `services/{chat,convers}.rs` | link side to stationd's components; user side to ubbnode's modes; wire formats to `urf` |
| `urf::transport::Router`, `Answered` | stationd's router; ubbnode has none |
| `urf::sessions` | stationd's session table |
| `urf::packet`, `urf::packetd` | kept; stationd's attachment, and children's reads of the monitor and routing tables |
| `session/mode/spawn.rs`, `Next::Spawn` | deleted; stationd spawns |
| ttylinkd | deleted; stationd's operator port (4.8) |
| aprsd | unchanged: a packet.v1 datagram client, no sessions; later priority |
| kissemud, agwemud | unchanged; last |
| `sim_tests` | kept, moved with the forwarding code to stationd; it drives the forwarding schedule and the answering side's protocol in one process over simulated circuits, which is what it tests; process boundaries are tested by the live tests below |
| session-daemon.md, scope.md, layering.md, terminal-interface.md, http-terminal.md, keyboard-to-keyboard.md | updated to this design; terminal-interface.md deleted |

### 4.8 The ttylink operator port

Decided (owner, 2026-10-16): stationd listens on a ttylink operator
port that speaks SSH and has some number of slots.  The operator
connects and authenticates to stationd directly, and each slot is an
SSH channel; the operator's client multiplexes between the active
slots.

**Slots.**  The operator's client opens a session channel for each
slot it wants, up to the port's `slots`.  A channel with no call on
it is a free slot.  stationd answers the channel's shell request only
once the slot is open, so a call placed after the reply finds the
operator available.  The operator is:

- **available**: connected, with a free slot;
- **busy**: connected, with no free slot;
- **away**: nothing connected.

**A call** to a ttylink address (`address ax25 "KZ2X-4"`, a NET/ROM
alias, TCP port 87) while the operator is available is given a free
slot.  The caller is sent `Welcome to TTY-Link at <station>` and the
operator's channel is sent one line naming the caller, how they
came, and the time, rung with a bell, as JNOS does.  Then each line
one types goes to the other.  stationd runs `urf::tty` on both ends
in cooked mode, as on any session of their protocols.  The caller's
disconnect sends `*** <caller> disconnected` on the channel and frees
the slot; the operator ending the channel ends the call, and the
caller is told the operator has left.

**Unanswered.**  A call while the operator is away is sent the
port's `away` text, and while busy its `busy` text, after the owner's
2026-09-19 ruling that a missed call leaves mail: both texts tell the
caller to leave mail, and the defaults are `The operator is away.
Leave mail for <operator> at <bbs>.` and `The operator is busy.
Leave mail for <operator> at <bbs>.`.  stationd then disconnects once
the text is delivered.  No call waits for a slot.

**Configuration**, in the station configuration:

```kdl
ttylink {
    address ax25 "KZ2X-4"
    address netrom "KZTALK" quality=200
    address tcp "*" 87
    operator {
        address tcp "*" 9030
        callsign "KZ2X"
        slots 2
        busy "The operator is busy.  Leave mail for KZ2X at KZ2X."
        away "The operator is away.  Leave mail for KZ2X at KZ2X."
    }
}
```

`callsign` names who may log in to the operator port, against
`identity.db` by password or SSH key.  `slots` is required and at
least 1.

**ttylinkd goes** (owner, 2026-10-16).  stationd's operator-port
component does the talk handling itself rather than spawning a
ttylinkd per call and bridging it to a slot.  The talk is a relay
between two sessions stationd already holds, the call and the SSH
channel, plus a banner and two refusal texts; a spawned ttylinkd
would have nothing to do that stationd would not have to do for it
again on each side.  `operators.rs`'s available, busy and away logic
moves into the component.

## 5. Plan

Each task is one bead under urf-5l8, in this order; the criterion is
what is true when it closes.

1. **The stores are safe across processes.**  Every write is a
   `BEGIN IMMEDIATE` transaction; every read-modify-write runs inside
   one; schema creation and migration run inside one at open.
   Criterion: a test runs two processes on one set of files that each
   make 1000 interleaved get-or-create, WP, HADR, MHEARD and
   message-create writes; it asserts the exact final row counts and
   values and that no call returned `SQLITE_BUSY`.
2. **Shared code moves to `urf`**: the stores and their record types,
   mail routing, filters and delivery, the FBB, B1/B2, ABTP and
   DIDADIT protocols, and the chat and CONVERS wire formats.
   Criterion: ubbnode and stationd build against them in `urf`, and
   their tests pass there.
3. **`proto/station`**: `station.v1` with `Tty`, `Bus`, `Call`,
   `Forward` and `Sessions`, and a client handle in `urf` over an
   inherited descriptor 3.  Criterion: the proto round-trip tests
   pass.
4. **stationd's session manager.**  It listens on packetd and on TCP
   for the configured services, routes by destination, refuses barred
   callers, spawns with each attachment (`tty`, `socket`, `pty`),
   runs `urf::tty` on `tty` sessions with the initial terminal 4.1.1
   gives each origin, serves `Tty` on descriptor 3 with the offset
   ordering, sets the 4.6 environment, and ends sessions from either
   side.  `proto/terminal`, `urf::terminal` and the `terminal.v1`
   server are deleted.  Criterion: a fixture program that prints its
   environment and echoes is reached by a telnet caller and by an
   AX.25 caller through a live packetd; each sees the exact expected
   lines, and the two pids differ.  A second test sets raw after
   writing a prompt and asserts the exact bytes: the prompt with the
   origin's line ending, then the input after the returned offset
   unedited and unechoed, a ^U among it; and every `Tty` call on a
   `socket` session is `FAILED_PRECONDITION`.
5. **stationd configures packetd** with `Configure` and `Route*` from
   the station configuration.  Criterion: after boot, packetd's
   `Configuration` and `RouteStat` equal what the configuration
   names.
6. **`Call`.**  stationd places a session's outgoing call with the
   source session-wiring.md gives and refuses the station's own
   callsigns and unproved callers.  Criterion: tests assert the exact
   source callsign for an RF, a telnet and an SSH caller, and
   `PERMISSION_DENIED` for a caller logged in as the station callsign
   and for one who has not proved they may transmit.
7. **The bus and the chat and CONVERS components.**  The bus as 4.4.1
   says; the components hold the links and relay to and from the
   bus.  Criterion: tests with two `Bus` clients assert the exact
   `Joined`, `Arrived`, `Said` and `Departed` sequences, that a reader
   held at its limit past the period is disconnected and departs,
   that `from` is the session's caller whatever the client sends, and
   that a line said locally is relayed on a chat link and a CONVERS
   link to a simulated peer, and a line from the peer is heard.
8. **stationd hosts the other services**: the forwarding schedule and
   outbound forwarding, `Forward` and `Sessions`, beacons, mail
   beacons, MHEARD, heard trimming, WP housekeeping, the ISP gateway
   and UPnP.  `sim_tests` moves with forwarding.  Criterion: their
   tests pass in stationd, and `sim.sh` passes.
9. **stationd serves the Internet protocols**: HTTP with every page,
   webmail, admin, webconfig, RHP and the web terminal, SMTP, POP3,
   IMAP, NNTP, FTP, finger, the relay and SFTP.  Criterion: their
   tests pass in stationd, and the boot test probes each against
   stationd.
10. **ubbnode is a per-session program.**  It takes the session on
    standard input and output and the caller from the 4.6
    environment, opens the stores, runs one `Session` with no
    `urf::tty` of its own, sets raw, cooked and echo through `Tty`
    (BBS binary transfer, DIDADIT, ABTP, password entry), places
    `CONNECT` through `Call`, and uses `Bus`, `Forward` and
    `Sessions`.  Everything 4.2 lists as leaving it is deleted.
    Criterion: ubbnode's unit tests pass, and a test runs the binary
    over a socket pair with a fixed environment and a test `station.v1`
    server on descriptor 3, and asserts the exact node prompt and the
    reply to one command.
11. **Live tests**, each an exact transcript:
    - a telnet caller and an AX.25 caller reach the node prompt at
      once, and `Sessions` shows two ubbnode processes with different
      pids;
    - a telnet user and an AX.25 user join CHAT, in two processes,
      and a line one types reaches the other exactly;
    - the same for CONVERS;
    - a node `CONNECT` from a spawned ubbnode reaches LinBPQ's prompt
      from the caller's SSID-flipped callsign;
    - `tools/interop.sh` passes: LinBPQ and JNOS2 calling the node,
      the BBS and chat; BBS forwarding both ways with LinBPQ; the
      LinBPQ chat link.
12. **The ttylink operator port**, and ttylinkd deleted.  Criterion:
    tests assert the exact texts an AX.25 caller sees when the
    operator is away, busy, and available, the operator channel's
    notice line, a line each way, and that a slot is freed when the
    caller disconnects.
13. **The documents follow** (4.7).

aprsd, kissemud and agwemud follow, in that order.

## 6. Decisions

The owner's answers to this document's open questions, 2026-10-16:

1. **Shared state and services.**  The link side of chat and CONVERS
   is stationd's; the users run separate programs that reach
   stationd's components over a local publish/subscribe bus;
   everything else in (b) and (c) is stationd's (4.3, 4.4.1).
2. **The station's own callsign.**  Forbidden: a program run for a
   user never connects out as the station's callsign.  Enforced at
   the station socket's `Call` (4.5).  The `IN_USE` workaround is
   dropped.
3. **Shared code** is in `urf` (4.3).
4. **Users and identity.**  stationd is unprivileged and never runs as
   root; its children run as the same user; no per-service user or
   group; protecting data is the administrator's.  The caller is in
   `URF_` variables (4.6).
5. **The station socket** is descriptor 3, gRPC `station.v1`, and
   `Tty` with byte offsets (4.4, 4.1.1).
6. **ttylink** is an SSH operator port in stationd with slots (4.8).

The owner's answers to what section 7 left open, 2026-10-16:

7. **ttylink talk handling** is done by stationd's operator-port
   component, and ttylinkd is deleted (4.8).
8. **History.**  The chat component keeps each room's history, lines
   heard over links included, and the CONVERS component keeps each
   channel's; each answers a joiner's request with `Said` messages to
   that member only; the bus keeps none (4.4.1).
9. **`Call` through stationd** is accepted (4.5).
10. **The bus's metadata.**  Every message down carries `at`,
    `origin`, `sequence` and `kind`; a private line's `to` names a
    member of the conference; CONVERS's rename, invite and channel
    topic and the `Members`, `History` and `Topics` requests are bus messages;
    each UI is a ubbnode mode that formats what the bus carries
    (4.4.1).
11. **No bridge.**  Chat and CONVERS are two components in stationd
    with separate topic spaces and no bridge between them (4.4.1).
12. **A reader that falls behind** is disconnected once its queue
    stays at its limit past a configured period; the bus never drops
    a message (4.4.1).

## 7. Still open

Nothing.
