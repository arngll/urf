# The Session Manager

stationd is the station daemon.  It listens for callers on packetd and
on the host's IP stack, and spawns a program for each session.  ubbnode
is the program it spawns for the node, the BBS and the conferences.
This document describes the two programs and the interface between them.

## 1. Problem

Callers reach a station over packet radio and over the Internet, and
each wants one of several services.  The work of answering them is
divided as follows:

- stationd manages sessions and has every Internet protocol listener:
  telnet, SSH, HTTP, SMTP, POP3, IMAP, NNTP, FTP, finger and the rest.
  It serves none of them itself.  It passes each HTTP connection to
  `webd`, which serves the pages and runs the web terminal
  ([webd](../../webd/design/webd.md)).  For every other protocol it starts
  a program for each connection ([handlers](handlers.md)).  Its
  configuration is the station's.
- stationd treats packetd and the host's IP stack as two parallel
  implementations of protocols.  packet.v1 is to packetd what BSD
  sockets are to the kernel.  stationd listens and accepts on each the
  same way, and configures packetd's policy (`Control.Configure`,
  `Route*`) from the station configuration, as a host's boot configures
  its interfaces and routes.
- Each established session runs its own process.  stationd invokes it for
  a call over the air, as ax25d would, `telnet` or `ssh` for a caller who
  logged in there, and `webd` for a web terminal.  ubbnode is such a
  program and nothing more, and it listens for nothing.
- packetd does not depend on stationd.  A pure digipeater is packetd and
  packetctl.

## 2. The spawn model

The spawn model is ax25d's.  stationd routes an incoming session by its
destination to a registered service and invokes that service's program
with plain fork/exec.  Children inherit their descriptors, so
stationd passes none to them over a socket ([scope.md](scope.md)).

A caller from the Internet reaches a service by the port they connect to.
stationd starts `telnet` or `ssh` for the connection and says which
service the port is for ([handlers](handlers.md)), and that program logs
the caller in and starts the service's program.  Which program a service
runs is decided in one place for every caller, however they arrive
(`stationd_session::session::Runs`).

## 3. SQLite and several processes

Each database has one owner: stationd for the heard list, `userd` for the
identities, the profiles and the White Pages
([users](../../userd/design/users.md)), and `messagesd` for the messages
and the forwarding history
([messages](../../messagesd/design/messages.md)).  Even so, `userd` may
be running when the operator adds a sysop with `userd add-sysop` or gives
a user a TOTP secret with `userd set-totp`, and those commands open the
identities themselves.  SQLite is built for this:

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
- A busy handler (<https://www.sqlite.org/c3ref/busy_handler.html>) is
  called when another connection holds the lock, and SQLite tries again
  for as long as the handler asks it to, instead of failing with
  `SQLITE_BUSY` at once.
- Transactions (<https://www.sqlite.org/lang_transaction.html>):
  `BEGIN DEFERRED` starts no write; a later write must upgrade the
  read, and if another connection has written meanwhile the upgrade
  fails with `SQLITE_BUSY` (in WAL, `SQLITE_BUSY_SNAPSHOT`,
  <https://www.sqlite.org/rescode.html#busy_snapshot>), which no busy
  handler can cure, because the reads it made are stale.
  `BEGIN IMMEDIATE` takes the write lock first, so it waits under the
  busy handler and then sees the latest data.

Every transaction that writes is therefore `BEGIN IMMEDIATE`, and every
read-modify-write runs inside one, as does the creation of the schema
when a store is opened.  Each process has one connection per database,
on the `DbActor` thread.

`store/src/actor.rs` opens every store.  It first installs a busy
handler that sleeps 10 ms and asks SQLite to try again, with no limit on
the number of tries.  The lock is held by another of the station's
programs for the length of one transaction, and the kernel releases it
if that program dies, so the wait ends.  How long it takes depends on
how busy the machine is, and a time limit would lose a write on a loaded
machine that a moment later could have been made.  A wait of about five
seconds is logged once as a warning, which names the database.

The store then changes the database to WAL.  Changing a database that is
not yet in WAL is itself a read and then a write: SQLite reads the
header and then upgrades to write it.  If another connection holds the
write lock, as happens when several processes open a new database
together, the upgrade fails with `SQLITE_BUSY` at once, without the busy
handler.  When `PRAGMA journal_mode = WAL` returns `SQLITE_BUSY`, the
open therefore waits for the other writer with `BEGIN IMMEDIATE;
COMMIT;`, which does use the busy handler, and sets WAL again.  The
other writer may have been changing the database to WAL, in which case
nothing is left to write, or it may only have been waiting in the same
way, so the open repeats the two steps until the change succeeds.

Every store but one then sets `synchronous = FULL`.  In WAL mode a power
failure cannot corrupt the database under either NORMAL or FULL, but the
two differ in what they keep
(<https://www.sqlite.org/pragma.html#pragma_synchronous>).  Under NORMAL
the WAL reaches the disk at the next checkpoint, so a power failure can
undo the commits made since the last one.  Under FULL SQLite also syncs
the WAL after each commit, and a commit that has returned stays.  The
station acts on its commits: it tells a forwarding partner or an SMTP
client that a message was accepted, deletes mail from the provider's
POP3 server once it is stored, and tells a user that a password has
changed.  Such a commit must not be undone.  The cost is one sync of the
disk for each transaction that writes, some milliseconds on a solid-state
disk and some tens of milliseconds on a memory card or a hard disk, while
the store's other callers wait.  Mail and changes to a user come far
less often than that.

The heard list is the exception, and uses NORMAL.  It is written once
for each frame heard, which on a busy station would sync the disk many
times a second, and nobody is told that an entry was kept.  After a power
failure it may lack the stations heard last.  The setting is made after
the change to WAL, because that change is a write in rollback mode, where
SQLite says that NORMAL can leave the database corrupt after a power
failure at the wrong moment.

Every statement a store prepares goes through the connection's statement
cache (`prepare_cached`), which holds more statements than the message
store has.

Every store records the version of its schema in the database, in
SQLite's `user_version`.  Each names its version beside its schema, and
`DbActor::open`, the only way to open a store, does the rest.  A database
with nothing in it gets the schema and its version in one transaction.
A database that has any other version is refused, and the error names the
file, the version found and the version wanted.  One that has tables but
no recorded version is refused in the same way, and the error gives the
version found as 0, which is what SQLite returns when none was set.
Without the check, a program would open a database whose tables are not
the ones it was written for, and would fail later at some statement or
misread what is there.

Nothing changes a database from one schema to another, so the version
goes up with every change to the schema.  The operator removes a database
that is refused, or moves it elsewhere, and the program makes a new one
when it next starts.  What the old one held is not carried over.

A program that cannot open one of its stores exits with the error.
`userd` and `messagesd` are then started again after a delay, as any
program that ends is ([supervision](supervision.md)), and come up once
the file is gone.  stationd itself does not start if it cannot open the
heard list.

## 4. Architecture

### 4.1 stationd

stationd is the station.  It reads the station configuration, starts the
modem, `ipmodemd`, packetd and the station's other programs that the
configuration names, and keeps them and its services running
([supervision](supervision.md)).  It also:

1. **Configures packetd** at boot, on packetd's control socket, with
   `Control.Configure` and `Route*`.  The identity comes from the
   station configuration: the NET/ROM node is `netrom.id` with the alias
   that the `node` service's `address netrom` line gives, and the
   `rose`, `flexnet`, `arngll` and `port` blocks give the rest, in the grammar
   `packetctl.kdl` shares.  The `route` lines of the `netrom` and
   `rose` blocks are the static routes, and
   packetd's locked routes are made to match them exactly.  packetd's
   named ROSE nodes are made to match the `node` lines of the `rose`
   block in the same way.  stationd then
   sends `ServeClients`, connects to the client socket, opens its
   listeners, and sends `StartPorts`, so the first call finds the station
   ready.  When its registration ends because packetd restarted, it goes
   through the same steps again (`urf::packetd::Protocol::bring_up`).  If
   a configuration names none of `netrom`, `rose`, `flexnet`, `arngll` or
   `port`, packetd's identity is left to `packetctl`.
2. **Listens on both protocol stacks.**  On packetd, it binds a
   packet.v1 endpoint (`urf::packet`) to every address a service names:
   callsigns per port, NET/ROM callsigns with their aliases, ROSE
   addresses.  On the host's IP stack, it listens for telnet, SSH, HTTP,
   SMTP, POP3, IMAP, NNTP, FTP, finger and the relay.
3. **Routes each session** by destination.  For packet radio this is the
   called address and, for AX.25, the port
   (`urf_config::destinations::Destinations`); for TCP it is the listening socket,
   whose service stationd names to the program that serves the
   connection.  A barred caller is refused before anything is started for
   them, by stationd's router or by `telnet` or `ssh`.  The router also
   records a layer 3 caller in MHEARD.
4. **Spawns the service's program** with fork/exec, one process per
   session.  A call over the air that a program serves is handed over
   while it still rings (4.1.2), and stationd copies none of its bytes.
   A session from the Internet is spawned by `telnet`, `ssh` or `webd`,
   with the same code (`stationd_session::session`).  It is attached as the
   service's configuration says (4.1.1), and the program that spawned it
   copies bytes between the caller and the child.  When the caller's
   connection holds output back, the child sees a full socket.  The
   session ends when either side ends.  When the child exits, its parent
   disconnects the circuit.  When the circuit ends, the parent closes the
   child's descriptor and, after a grace period, signals the child.  Each
   parent reaps its children.

   The parent opens the session in `userd`
   ([sessions](../../userd/design/sessions.md)) before it spawns the
   program, and holds it open until the session ends.  If it runs the
   session's line discipline, it writes the lines that others tell the
   session to the user's terminal.  If `userd` restarts, the parent opens
   the session there again under the same number.  If `userd` does not
   answer within five seconds the session runs all the same and is not
   listed.  If `userd` refuses the session because the station is shutting
   down ([supervision](supervision.md)), the parent says so to the caller
   and disconnects, and starts no program.  A call over the air is then
   not taken from packetd, which refuses it.
5. **Passes the caller in the environment** (4.6).
6. **Hosts the shared state and the station services** (4.3).
7. **Serves the station socket** (4.4) to the processes it spawned, as
   `telnet`, `ssh` and `webd` do for the programs they spawn.

### 4.1.1 Attachment and the line discipline

An interactive session from the Internet is relayed by `telnet`, `ssh` or
`webd`, and this section calls whichever it is the relaying program.  It
runs `urf-term` on the session, with the same code in all three
(`stationd_session::session`).  The program it started for the session
controls that discipline through an explicit interface, the analogue of
termios.  In such a session ubbnode reads lines in cooked mode and bytes
in raw mode from the relaying program's discipline, and changes modes
through `Tty`.  In a call that was handed to it, ubbnode runs `urf-term`
itself (4.1.2).

**Attachment kinds**, one per service:

| Kind | The child's stdin, stdout and stderr | Line discipline |
|---|---|---|
| `tty` | a Unix domain socket pair | the relaying program's `urf-term`, controlled by the child through `Tty` (below) |
| `socket` | a Unix domain socket pair | none: bytes as they arrive |
| `pty` | the slave side of a fresh PTY, with or without signal handling (`ISIG`) | the kernel's, set by the child with `tcsetattr(3)`; none from the relaying program |

A program on `socket` or `pty` does its own editing and echo or leaves
them to the kernel's PTY.  The PTY has the size of the caller's window,
which an SSH client gives when it asks for a terminal and a telnet client
when it is asked (RFC 1073).  Each time the caller changes the window, the
PTY is given the new size and the kernel sends the program SIGWINCH.  A
telnet client answers after the program has started, so the program may
first see a size of zero, which means that it is not known.

The table describes a session from the Internet.  A call over the air is
handed over (4.1.2), and there the attachment says to whom.  `socket` and
`pty` are the same to the program, with `term` as the relaying program
([term](../../term/design/term.md)).  The one difference is that `term`'s
PTY does not echo, because the caller's own terminal does.  `tty` means
that the program controls a line discipline itself, so it is handed the
call as ubbnode is.  Such a program must be written for it: standard
input is a connection to packetd, and nothing it writes to standard
output reaches the caller.  An ordinary program with an address on the
air therefore needs `pty` or `socket`.

`attach` has no default.  No kind suits every program, and one attached
the wrong way starts and then fails its callers.  A `spawn` block that
does not say how its program is attached is an error in the
configuration, which `stationd --check` reports.

Each `spawn` service in the station configuration names its attachment
beside its `command` and `address` lines
(`urf_config::services::SpawnServiceConfig`):

```kdl
spawn "WX" {
    command "/usr/local/bin/wx" "--raw"
    address ax25 "N7LEM-4" ports="vhf"
    address tcp "*" 8023
    attach "socket"
}
spawn "TIP" {
    command "/usr/local/bin/tip-gateway"
    address ax25 "N7LEM-5"
    attach "pty" signals=#false
}
```

The node, BBS and chat services are not `spawn` blocks.  They have
blocks of their own, and ubbnode is run for them (below, "Which
program"), attached `tty` unless the call is handed over.

**What the discipline does where.**  Each session's initial terminal is
set from its origin:

| Origin | Echo | Line ending |
|---|---|---|
| telnet, SSH | `Character` | `CrLf` |
| web terminal | `Character` | `Lf` |
| AX.25, NET/ROM, ROSE, at the ttylink port (4.8) | none (the caller's terminal echoes) | `Cr` |

A telnet caller whose client says at the start that it echoes its own
typing gets no echo instead of `Character`.  The same is true at the
ttylink port, where `telnet` tells stationd so.

The mode starts `Cooked`, except for the ABTP service, which starts
`Raw`.  The character set starts `Ascii`, and the program may change it
with `SetCharset`.

Backspace and DEL, word kill (^W) and line kill (^U) matter on
full-duplex telnet and SSH, where the station receives what the caller
types a character at a time.  On half-duplex RF a line arrives whole, so
they seldom occur, but if they do they edit the line in the same way.
The discipline therefore needs no separate behavior for RF.

**The `Tty` service** is on the session's station socket (4.4), so it
lasts exactly as long as the session.  Its operations take `urf-term`'s
`Mode`, `EchoPolicy`, `LineEnding`, `Charset` and `Keys`:

| Operation | termios analogue | Effect |
|---|---|---|
| `Get` | `tcgetattr` | the mode, echo, line ending and character set in force, and the input and output offsets (below) |
| `SetMode(Cooked \| Raw)` | `ICANON` on or off | cooked: line editing, echo as set, output line-ending conversion; raw: bytes pass both ways untouched, with no echo |
| `SetEcho(None \| Character \| Line)` | `ECHO` | `None` while a password is typed |
| `SetCharset(Ascii \| Utf8)` | `IUTF8` | how erase counts a character |
| `SetKeys(None \| Unix)` | `VEOL` | `Unix`: Ctrl-C, Ctrl-D, Ctrl-Z and Ctrl-\ end a cooked read at once ([tty](../../urf/design/tty.md), "Keys That End a Read") |
| `Drain` | `tcdrain` | returns when every byte the child has written has been written to the caller's connection, and fails when that connection ends first |

The line ending is fixed by the origin, and `Get` reports it.

`Drain` waits as long as the caller's connection takes no more.  The wait
ends when the caller reads, or when the connection ends, which TCP brings
about in time if the caller's machine has gone.  A program that cannot wait
so long must set a limit of its own.  ubbnode goes by its idle time, also
for its last flush.  Once the program has exited, the
relaying program likewise waits no longer than its grace period for the
caller to take what is left, and then counts the session as ended.  The
text stays queued for as long as the connection is up, and the caller is
disconnected after it.

**Ordering.**  A mode change must take effect at an exact point in the
data, but the request travels on a different socket and is not ordered
with the data.  Every `Set` therefore names the output offset: the
number of bytes the child has written to its stdout so far.  The
relaying program applies the change after it has read exactly that many
bytes from the child, as `tcsetattr(TCSADRAIN)` does.  It answers with
the input offset: the number of bytes it had delivered to the child's
stdin when the change took effect.  Bytes before that offset were
processed under the old settings, and bytes after it under the new.  The
answer also gives the length of the partial line that cooked mode held at
that point.

If cooked mode holds a partial line when raw is set, that line is
delivered as raw bytes at that point, as clearing `ICANON` makes pending
input readable.  The child knows from the length in the answer that those
bytes have been edited, and echoed if character echo is on.

A BBS that writes its "go binary" line and sets raw therefore knows that
its prompt went out cooked and that the first byte of the transfer is
read raw.

**What the child reads.**  In cooked mode each line reaches the child's
standard input ended by one LF, as `ICRNL` would deliver it, and the
input offset counts that byte.  If one of the keys the child asked for ended
the read, the key stands where the LF would, and is counted in the same
way.  In raw mode the child reads the bytes as
they arrived.  Line endings in what the child writes are converted to
the origin's in cooked mode and left alone in raw.

**Which program.**  The node, BBS, chat, CONVERS and ABTP services have
their own blocks in the station configuration.  They run the ubbnode in
the station's helper directory ([install-layout](install-layout.md)), as
`ubbnode node`, `ubbnode bbs`, `ubbnode chat`, `ubbnode convers` or
`ubbnode abtp`.  A gateway is `ubbnode gateway NAME`.  A `spawn` block names any other program.
`stationd_session::session::Runs` makes this choice for stationd's router,
`telnet`, `ssh` and `webd`.

**Lifetime.**  `Tty` exists from the spawn to the end of the session.
On a `socket` or `pty` session every `Tty` call is
`FAILED_PRECONDITION`.  When the session ends, the relaying program closes
the station socket with it.

### 4.1.2 Calls over the air

A call over AX.25, NET/ROM or ROSE rings at packetd before anyone
answers it, and packetd lets the program that hears the ring give the
call to another process (`Packet.Hand`,
[packet-api](../../packetd/design/packet-api.md)).  stationd uses this
for every call that a program serves.  It decides who serves the call,
gives the call away unanswered, and carries none of its data.

**The problem** is that a session relayed through stationd depends on
stationd.  Every byte crosses it, and every caller is disconnected when
it restarts.  A call that ubbnode holds itself does neither.  How
ubbnode serves such a call is in
[rf-calls](../../ubbnode/design/rf-calls.md).  A program that knows
nothing of packetd cannot hold a call, so `term` holds it for the
program ([term](../../term/design/term.md)).

**The decision.**  The router (`stationd/src/router.rs`) sees a call
while it rings, as a `urf::session::Ringing`, which it can answer, hand
over, or drop.  A dropped call is rejected.  The router first asks
`userd`, once for each call, whether the caller is barred, and turns away
a caller who is.  It then works out who serves the call, which needs only
who is calling and what they called.  A link partner's call goes to
`chatd`.  For any other call the answer is a value, `Serving`, and the
code that answers or hands over the call acts on it:

| Who calls, and what | Served by | The call is |
|---|---|---|
| a barred caller | stationd, which tells them so and disconnects | answered |
| any caller, if `userd` cannot say whether they are barred | stationd, which tells them to call again later and disconnects | answered |
| a chat or CONVERS link partner, at that service's address | `chatd` | handed over, to `chatd` |
| anyone else, at the node, BBS, chat, CONVERS, ABTP or a gateway | ubbnode | handed over |
| anyone else, at the ttylink address | the operator's port (4.8) | answered |
| anyone else, at a `spawn` service attached `pty` or `socket` | `term`, which runs the service's program | handed over |
| anyone else, at a `spawn` service attached `tty` | the service's program | handed over |

The caller waits while the router asks `userd`, so the router allows it
five seconds (`USERD_ANSWERS`) and not the 30 seconds that the client
library allows every request.  `userd` runs on the same machine and reads
its answer from a database there, so it answers in far less unless the
disk is slow and busy, or `userd` is being started again, which takes a
second or more.  A caller over the air is used to waits of a few seconds,
and a shorter limit would turn away people who may use the station.  If
the request fails or the five seconds pass, the router turns the caller
away, because the station cannot tell who may use it.  The caller is told
that the station cannot check who they are right now and to call again
later, and not that they are not allowed, which nobody has said.  The log
has one warning, with the caller and the reason.

`telnet` and `ssh` ask the same question before they connect a caller.
The question is therefore in `stationd_session::session::Refusal`, beside
the code that starts programs for both.  A login has questions of its own,
which differ between the two protocols and are in the code of each:
`telnet` asks whether the callsign has to be proved, and `ssh` which keys
the user has.  The limit, the wording and the warning are the same for all
of them and are in `userd_client::unless_answered`, so a caller waits as
long and is told the same whichever question goes unanswered.

A caller whose callsign nobody has given, such as a ROSE caller known
only by number, cannot be served, and the call is rejected.  The router
sees only calls over the air.  A caller from the Internet, whom `telnet`
or `ssh` serves, is never taken for a link.

How stationd knows a link partner, and how the call reaches `chatd`, is
in [conferences](../../chatd/design/conferences.md), "The links".  If
`chatd` is not running the call is rejected.

The alternative was to answer every call first, as stationd must for the
others, and to pass on the connected circuit.  packetd hands over only
calls that are ringing, because an answered circuit has data and
settings that belong to the client that answered it.

**Handing over.**  packetd passes a descriptor on a socket of its own,
`tnc.descriptors` in the station configuration.  stationd connects to it
after each registration, because the socket serves one registration.  A
station at which a program can be called needs that socket, so its absence
is a configuration error, which `stationd --check` reports as well.  The
alternative was to relay such calls when the socket is missing, and then
a mistake in the configuration would show only as sessions lost at the
next restart.

If packetd refuses to hand the call over, stationd logs why, the call is
rejected and no program is started.

**Starting the program.**  The program is ubbnode, `term`, or the
service's own.  stationd finds ubbnode and `term` in the helper directory,
and gives `term` the service's attachment and command as arguments.  Once
stationd has the new connection it opens the session in `userd` and starts
the program with:

- the connection as standard input;
- stationd's own standard output and standard error;
- the station socket on descriptor 3, as for any session (4.4);
- the environment of 4.6, with `URF_HANDED=true`.

ubbnode and a program attached `tty` control the terminal, so stationd
tells `userd` that lines for the session go to the program.  `term` sends
the caller the program's output and nothing else, so a session it serves
can be told nothing, as is true of any session on a socket or PTY.

stationd's copy of the connection closes as soon as the program has
started.  If the program cannot be started, that closes the only copy,
and packetd rejects the call.

**Afterwards** stationd keeps the session listed in `userd`, serves its
station socket, and waits for the process.  It ends a handed session
only when the station shuts down and the session has not ended in the
time it was given ([supervision](supervision.md)).  A stationd that dies
leaves the process running.  (A service
manager may still end it.  systemd by default stops every process of a
unit, which `KillMode=process` changes.  That setting is for a station
whose packetd has a unit of its own.  When stationd starts packetd, the
whole unit has to stop with stationd, because the next stationd starts
another packetd.)  A session
whose stationd has gone in that way continues at the node, which needs
only packetd, and in a program that `term` runs, which
needs only packetd.  It cannot reach the messages, forwarding or the
conferences, because `messagesd` and `chatd` stop with stationd,
and it is no longer in `userd`'s list, because stationd held its entry.
Nor can it ask for the heard list, which stationd has: `MHEARD` and its
variants answer `The heard list is not available.`, `DUMP` shows the
number of stations heard as `not available`, and the reason is in
ubbnode's log.  A new
stationd does not take the old sessions over, but it serves the heard
list at the same address, so `MHEARD` works in them again.  `STATS` in
such a session still counts the uptime from when the old stationd
started, because ubbnode asked for that only once.

### 4.2 ubbnode, the per-session program

ubbnode is started by stationd, `telnet`, `ssh` or `webd` with its
station socket on descriptor 3 and the caller in the environment (4.6).
Its session is a call handed to it on standard input (4.1.2), or is
relayed on standard input and output (4.1.1).  It:

- asks stationd for the heard list, on one port or on all of them, at the
  address of stationd's own socket, which `Lookup` gives (4.3);
- asks stationd once, as it starts, when the station started, at the same
  address.  STATS shows the time since then on its first line, as in
  `Uptime: 3d 4h`, and then the session's age, the number of sessions and
  the state of the attachment to packetd.  If stationd did not answer, the
  line is `Uptime: unknown`;
- finds `messagesd` through `Lookup` (4.4) and asks it for the
  messages, the forwarding history, and whatever a forwarding session
  needs;
- runs one `Session` over its terminal, whose line discipline is its
  own for a call it was handed and the relaying program's otherwise;
- places outgoing calls with its own packetd client (4.5);
- finds `chatd` through `Lookup` (4.4) when the station has a
  conference, and takes part in chat and CONVERS through it;
- finds `userd` and packetd through `Lookup` (4.4), and calls `userd`
  for identities, profiles and the White Pages, to list the sessions for
  USERS, INFO, STATS, DUMP and LINKED, to tell a session something for
  SEND, and to say what its own session is doing as it enters each mode;
- subscribes to packetd's `Monitor` for the MONITOR command, and reads
  NODES, ROUTES, LINKS and PORTS from packetd, through `urf::packetd`;
- asks aprsd directly for the APRS commands;
- exits when the session ends.

It listens for nothing and serves nothing.

### 4.3 Where shared state and station services live

`userd` knows the station's users and who is connected, `messagesd`
keeps the messages, and `chatd` has the chat and CONVERS conferences
with their links to other nodes.  `webd` serves the web pages and the web
terminal.  All other shared state and station services are in stationd.

| What | Where | Reached by a session through |
|---|---|---|
| who is connected | `userd` | `userd-client`, at the address `Lookup` gives |
| the chat rooms and CONVERS channels | `chatd` | `chatd-client`, at the address `Lookup` gives, and the `PUB` socket |
| chat links to other nodes, and CONVERS host links | `chatd` | — |
| partners' timers | stationd | — |
| outbound forward sessions, connect scripts | `rfmsgsfwd`, one process per call ([rfmsgsfwd](../../rfmsgsfwd/design/rfmsgsfwd.md)) | `messagesd`, which starts it |
| outgoing calls for a session | the session's ubbnode (4.5) | — |
| beacons, mail beacons, MHEARD updater, heard trimming, WP housekeeping, ISP gateway | stationd | — |
| HTTP (pages, webmail, admin, webconfig, logs, APRS pages, metrics, web terminal) | `webd` ([webd](../../webd/design/webd.md)) | — |
| SMTP, POP3, IMAP, NNTP, FTP, relay, finger | `smtp`, `pop3`, `imap`, `nntp`, `ftp`, `relay` and `finger`, one process per connection ([handlers](handlers.md)) | — |
| telnet, SSH and its operator port, SFTP | `telnet` and `ssh`, one process per connection, and `sftp`, one per SFTP channel ([handlers](handlers.md)) | — |
| the ttylink slots | stationd (4.8) | — |
| messages, mail filters and routing, the forwarding queue and history, housekeeping | `messagesd` | `messagesd-client`, at the address `Lookup` gives |
| identities, profiles, White Pages | `userd` | `userd-client`, at the address `Lookup` gives |
| the heard list | stationd | `urf::stationd::heard`, at the address `Lookup` gives |
| when the station started | stationd | `urf::stationd::station`, at the same address |
| monitor and routing tables | packetd | packet.v1, read directly |

One address carries two kinds of caller.  Another node calling the chat
or CONVERS address is a link, and a person calling it is a user.  The
link goes to `chatd`, and the user gets a ubbnode in chat or CONVERS mode
([conferences](../../chatd/design/conferences.md)).  Reading slash
commands and formatting what is heard is in those modes.

stationd is the only program that opens the heard list, which is in
`mheard.db` and records the version of its schema as every store does
(section 3).  stationd records each station heard, trims the list, and
answers for it on a socket of its own, `stationd.sock`, in the directory
of the services' sockets.  The interface is the service `Heard` of
`api/station`, whose one request asks for the newest entries on one port
or on every port, up to the number that the configuration says to keep.
The same socket has the service `Station`, whose one request, `Stats`,
asks for figures about the station as a whole.  The reply says when
stationd started, which is when the station did, and a further figure
would be another field of it.

Neither is on the station socket (4.4), because the parent that serves a
session's station socket may be `telnet`, `ssh` or `webd`, which do not
have the list and would have to ask for the figures to pass them on.
`Lookup` gives the address of stationd's own socket, as it does for
TTY-Link's (4.8), and ubbnode and `webd` ask stationd directly.

What both stationd and ubbnode use is in `urf`, because programs never
depend on programs ([layering](../../design/layering.md)).  That
includes an entry of the heard list and the client that asks for the
list, which `webd` uses too (`urf::stationd::heard`).  The code that
runs the program of a session is in a library in stationd's directory,
`stationd-session` (`stationd/session`), because `telnet`, `ssh`, `webd`
and `term` start such programs too.  ubbnode takes from it the terminal
of a call that is handed over and the client of `Tty`.  The
types of a message and its parts are in a library of their own,
`urf-mail`, and the FBB, B1/B2, ABTP and DIDADIT protocols are in
another, `urf-forward`.  What only stationd uses is in stationd: the partners'
timers (`stationd/src/forward/`),
the slots of TTY-Link (`stationd/src/ttylink/`), and the database of the
heard list (`stationd/src/mheard.rs`).  The rules about messages are in `messagesd`:
filters, routing, R: lines, expiry, the White Pages messages and the
forwarding queue ([messages](../../messagesd/design/messages.md)), and so
is the starting of `rfmsgsfwd` (`messagesd/src/calls.rs`).  The
requests that the BBS and the web mail make of it are in
`messagesd-client`, and so is the session that answers a partner in FBB.
The node, the BBS, the command language and the session modes are in
ubbnode, and so are the sessions that answer in DIDADIT and ABTP; the
last logs its caller in through `userd-client`.

### 4.4 The station socket

Each spawned process gets a station socket of its own.  This is one end
of a Unix domain socket pair that the program starting the session
creates for it, and the child inherits it across exec as descriptor 3,
as it inherits its standard input and output.  The parent serves gRPC on
the other end, `api/station` (package `station.v1`).  Because the socket
belongs to one session, it needs no name, path or credential check, and
a child can act only for its own session's caller.  The parent closes it
when the session ends.  `telnet`, `ssh` and `webd` learn the addresses
that their `Lookup` gives from their own station sockets.  The services:

- **`Tty`**: the line discipline's control (4.1.1).
- **`Lookup`**: the address of a service that the station runs
  ([supervision](supervision.md), "Finding a service").

The station socket of a service, of a program that serves one connection
and of `rfmsgsfwd` has only `Lookup`, because none of them has a session
whose terminal `Tty` could control.  What stationd itself knows, the
heard list and when the station started, is on stationd's own socket
(4.3), whose address `Lookup` gives.

### 4.5 Outgoing calls

A program run for a user never connects out as the station's callsign.

A session's `CONNECT` names an endpoint in one of the forms that
`ubbnode/src/node/connect.rs` reads: a NET/ROM callsign, a port and
callsign with digipeaters, or a ROSE address.  `AC`, `NC` and `RC` name
one in the form of one protocol
([connect-commands](../../ubbnode/design/connect-commands.md)).  ubbnode
places the circuit with its own packetd client, from the source address
described in session-wiring.md: the caller's callsign with the SSID
flipped, or with another SSID if that address is not free.  The rule is
the same whether the caller arrived over the air or by telnet, SSH or the
web.  ubbnode relays the circuit to its terminal
(`ubbnode/src/session/mode/gateway.rs`) until the user leaves.

ubbnode never places the call from any of the station's own addresses:
the station's, the node's on AX.25, `netrom.id`, or any address a
service answers at.  When the flipped SSID gives one of these, or an
address in use, ubbnode takes the highest SSID of the caller's callsign
that is free, and it refuses the call only if none is.  It also refuses
a caller who has not proved they may transmit.  The program that started
ubbnode tells it whether the caller has, in `URF_MAY_TRANSMIT` (4.6),
because that depends on how the caller logged in.

packetd cannot make these checks, because packet.v1 lets any client use
any callsign (packet-api.md, BN2).  They are not a security boundary,
because ubbnode runs as stationd's user and can reach packetd's socket
(4.6).  Why ubbnode places the calls, and not stationd, is in
[rf-calls](../../ubbnode/design/rf-calls.md).

### 4.6 Identity and authentication

- stationd is unprivileged and never runs as root.  Its children run
  as the same user.  There is no per-service user or group.
  Protecting data is the administrator's job, with ordinary file
  permissions.
- **Internet callers log in where their connection is served**: at
  `telnet` (callsign and password, or SRP-6a), at `ssh` (password or
  key), and at `webd` for the web terminal (HTTP login).  All three ask
  `userd` ([users](../../userd/design/users.md)).
- **RF callers are identified by packetd**, as the operator it names
  behind the circuit or, if it names none, by the caller's address.
- **Sysop at the node prompt**: the PASSWORD challenge runs in
  ubbnode, which asks `userd`, and lasts for that process.  The child
  also asks `userd` for an authenticated caller's roles.
- The mail servers check passwords by asking `userd`.

The child learns who the caller is from the environment that the program
starting it sets at spawn.  This is stationd for a call over the air, and
otherwise `telnet`, `ssh` or `webd`.  `sftp` is given the same variables
by `ssh`.  The whole set:

| Variable | Value | Set |
|---|---|---|
| `URF_REMOTE_USER` | the caller's callsign, uppercase ASCII, with `-SSID` when the SSID is not 0: `KZ2X`, `KZ2X-7`.  A telnet, SSH or web login names an operator, with no SSID. | always |
| `URF_PROTOCOL` | how the caller reached the station: `AX.25`, `NET/ROM`, `ROSE`, `telnet`, `ssh`, `sftp` or `http` (the web terminal).  A NET/ROM circuit routed by INP3 is `NET/ROM`. | always |
| `URF_AUTHENTICATED` | `true` when the caller authenticated to the program that started this one.  Unset or any other value means not authenticated. | only when true |
| `URF_MAY_TRANSMIT` | `true` when the caller has proved they may transmit, so a program may place a call for them (4.5) | only when true |
| `URF_HANDED` | `true` when standard input is a call handed over (4.1.2) | only when true; `term` removes it for the program it runs |
| `URF_CONFIG` | the path of the station configuration stationd read, so the child finds the stores, its definitions and the station's idle limit | always |
| `URF_SESSION` | the number of this session in `userd`, a positive decimal integer | when the session is open in `userd` |

Any other variable whose name begins with `URF_` is removed.  One that
stationd, a handler or `webd` was itself started with is about that
program, and the program of a session does not see it.

The environment does not carry the node, which is in the configuration,
or the caller's roles, which `userd` knows.  It does not carry the
remote address or port either.  They are used to open the session in
`userd`.  A program on a PTY in a call over the air also has
`URF_TERMINAL`, in which `term` says how the caller's end of the
terminal behaves ([term](../../term/design/term.md)).

The names in the table are written in `urf::stationd::variables`, which
every program of the station that sets or reads them uses.

### 4.7 Where each piece is

| Piece | Where |
|---|---|
| the telnet and SSH protocols and login | `telnet` (`telnet/`) and `ssh` (`ssh/`), which stationd starts for each connection |
| what a caller who logged in there is connected to | `stationd_session::answering`; which program a service runs is `stationd_session::session::Runs`, which the router and `webd` ask too |
| routing of calls over the air | stationd's router (`stationd/src/router.rs`); ubbnode has none |
| starting a session's program: the attachment, the environment, the station socket and the listing in `userd` | `stationd_session::session` |
| `urf-term` | in `telnet`, `ssh` and `webd`, one per `tty` session, controlled by `Tty`; in ubbnode, for a call handed to it; in stationd, for each party on TTY-Link |
| a call over the air for an ordinary program | `term` (`term/`), started by stationd for each call |
| attaching a program to a socket or PTY | `stationd_session::{program, pty}`, which `stationd_session::session` and `term` share |
| the Internet mail gateway (`isp/`) | stationd, in-process |
| SMTP, POP3, IMAP, NNTP, FTP, the relay port and finger (`smtp/`, `pop3/`, `imap/`, `nntp/`, `ftp/`, `relay/`, `finger/`) | programs that stationd starts for each connection; stationd's side is `stationd/src/handlers.rs` |
| the web server (`webd/`) | a service; stationd's side, which passes it each connection, is `stationd/src/web.rs` |
| the web terminal (`webd/src/terminal.rs`, `ws_io.rs`) | `webd`; each WebSocket is a session that spawns ubbnode ([http-terminal](../../webd/design/http-terminal.md)) |
| SFTP (`sftp/`) | a program that `ssh` starts for each SFTP channel, with the messages from `messagesd` |
| chat and CONVERS | the conferences, their links and wire formats in `chatd` (`chatd/`); its client `chatd/client`; the user's side in ubbnode's modes |
| identities, profiles and White Pages | `userd` (`userd/`), and its client `userd/client`; the White Pages messages are in `messagesd/src/wp/` |
| who is connected | `userd`; the side of the program that runs a session is `stationd/session/src/session/listing.rs` |
| the message store, routing, filters, housekeeping and the forwarding queue | `messagesd` (`messagesd/`), and its client `messagesd/client` |
| `urf::packet`, `urf::packetd` | stationd's attachment, and ubbnode's: the calls it is handed, the calls it places, and its reads of the monitor and routing tables |
| aprsd | a packet.v1 client of its own that watches and sends UI frames, with no sessions |
| `sim_tests` | in stationd and in ubbnode, over the simulated circuits of `testkit::simulation`; stationd's drives `rfmsgsfwd`'s library, `messagesd`'s forward task, stationd's timers and the answering side's FBB in one process, and ubbnode's drives `rfmsgsfwd`'s library, the forward task and ubbnode's answering of ABTP; process boundaries are tested by the live tests |

### 4.8 The ttylink operator port

stationd listens on a ttylink operator port that speaks SSH and has some
number of slots.  The operator logs in to the `ssh` that stationd starts
for the connection, and each slot is an SSH channel.  The operator's
client multiplexes between the active slots.

**Slots.**  The operator's client opens a session channel for each
slot it wants, up to the port's `slots`.  A channel with no call on
it is a free slot.  `ssh` answers the channel's shell request only once
stationd has opened the slot, so a call placed after the reply finds the
operator available.  The operator is:

- **available**: connected, with a free slot;
- **busy**: connected, with no free slot;
- **away**: nothing connected.

**A call** to a ttylink address (`address ax25 "KZ2X-4"`, a NET/ROM
alias, TCP port 87) is given a free slot if the operator is available.
The caller is sent `Welcome to TTY-Link at <station>`.  The operator's
channel is sent one line naming the caller, how they came, and the time,
with a bell, as JNOS does.  Then each line one types goes to the other.
stationd runs `urf-term` on both ends in cooked mode, as on any session
of their protocols.  When the caller disconnects, `*** <caller>
disconnected` is sent on the channel and the slot is free again.  When
the operator ends the channel, the call ends and the caller is told the
operator has left.

A party may stay connected and read nothing.  Once the queues toward them
are full, a line for them waits until they read or leave, and stationd
reads no more from whoever typed it.  If the one who typed the line hangs
up meanwhile, the conversation ends, and the line is dropped with anything
they typed after it.  A line that does not have to wait is still relayed
after its sender has hung up, so a `73` sent just before disconnecting is
read.

The slot does not wait for the party who reads nothing.  When the operator
leaves, the slot is closed and the operator can open another, although the
caller has not yet read that the operator has left.  The caller is
disconnected once they have read it.  When the caller leaves, the slot is
free for the next call, although the operator has not yet read
`*** <caller> disconnected`.  That line is put in the queue toward the
operator before the slot is freed, so it comes ahead of the notice of the
next call.  A caller who leaves before the notice of their own call could
be written is still reported: the operator is sent the notice and the
disconnection together.

**Unanswered.**  If the operator is away, the call is sent the port's
`away` text, and if the operator is busy, its `busy` text.  A missed
call leaves mail, so both texts tell the caller to leave mail.  The
defaults are `The operator is away.  Leave mail for <operator> at
<bbs>.` and `The operator is busy.  Leave mail for <operator> at
<bbs>.`.  stationd disconnects once the text is delivered.  No call
waits for a slot.

**When the station shuts down**, both ends of a conversation are sent the
line that every session is sent, and the station waits for the
conversation as it does for a session ([supervision](supervision.md),
"Stopping").  One that goes on when the time is up is disconnected with
the other callers.  A call that comes after the line was sent is told
`The station is shutting down.` and disconnected.  An operator with no
call is told nothing.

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

`callsign` names who may log in to the operator port, with the password
or SSH key that `userd` has for them.  `slots` is required and at
least 1.

**In stationd.**  A talk joins two parties who arrive in different
processes: the operator in an `ssh`, and the caller in a `telnet` or as a
call that stationd answers.  Whether a slot is free has to be known in one
place, so stationd keeps the slots and relays the lines
(`stationd/src/ttylink/`).  It needs no program for a call, because a talk
is a relay with a banner and two refusal texts.

**The socket.**  stationd serves the slots to `telnet` and `ssh` on
`ttylink.sock`, in the directory of the services' sockets, and `Lookup`
gives its address.  The interface is the service `TtyLink` of
`api/station`.  Its one request is a stream in each direction that lasts
as long as the party stays.  The first message says who the party is:
the operator, with their callsign, or a caller, with their ID, how they
came, and whether they echo their own typing.  stationd replies once it
has the party, which for the operator is when the slot is open or has
been refused, and from then on both streams carry only bytes.  The line
discipline toward each party is in stationd, so what `telnet` and `ssh`
carry is what the terminal sends and what it shows.  Either side ends the
talk by ending its stream.  The two programs use
`stationd_session::ttylink`, and stationd's side is
`stationd/src/ttylink/socket.rs`.

The end of a party's stream comes after everything the party typed, and
stationd stops reading the stream while a line waits for a party who reads
nothing and the queues behind that line are full.  It then cannot see that
the party who typed has hung up.  The program at the other end of the
socket can, because it has the party's connection.  When the party hangs
up, the program ends its stream and goes on taking what stationd sends,
which nobody reads any more, so that stationd has time to read what the
party typed last.  If stationd has not ended the talk a minute later, the
program drops the call.  Each party has a connection of its own to the
socket, and dropping the call closes it.  Dropping the reply stream alone
would not be enough: while a request message waits for room in the HTTP/2
window, hyper keeps the stream open and sends no reset, and an `ssh` that
still serves another channel does not exit.  stationd therefore learns of
the end at once, however much of the party's typing is still unread.  It
allows the terminal another minute to take what is queued, as it does when a
caller over the air hangs up, and then ends the conversation.  The slot is
free about two minutes after the party hangs up.

Once the stream to stationd, which holds about a megabyte, and the program's
own queue are full, the program reads no more from the party either.  It
still sees the party hang up, and gives stationd a minute to make room for
the rest of the typing before it ends its stream
([session-wiring](../../urf/design/session-wiring.md), "Joining a circuit to a connection").
The slot is then free about three minutes after the hangup.

Whoever can open the socket is believed about who the party is.  The
directory admits only the station's user, as for the other services
([supervision](supervision.md)).
