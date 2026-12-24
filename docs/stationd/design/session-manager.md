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
  telnet, SSH and SFTP, HTTP and the web terminal, SMTP, POP3, IMAP,
  NNTP, FTP, finger and the rest.  It serves them itself, except for
  finger, for which it starts a program for each connection
  ([handlers](handlers.md)).  Its configuration is the station's.
- stationd treats packetd and the host's IP stack as two parallel
  implementations of protocols.  packet.v1 is to packetd what BSD
  sockets are to the kernel.  stationd listens and accepts on each the
  same way, and configures packetd's policy (`Control.Configure`,
  `Route*`) from the station configuration, as a host's boot configures
  its interfaces and routes.
- Each established session runs its own process, invoked by stationd as
  ax25d would.  ubbnode is such a program and nothing more, and it
  listens for nothing.
- packetd does not depend on stationd.  A pure digipeater is packetd and
  packetctl.

## 2. The spawn model

The spawn model is ax25d's.  stationd routes an incoming session by its
destination to a registered service and invokes that service's program
with plain fork/exec.  Children inherit their descriptors, so
stationd passes none to them over a socket ([scope.md](scope.md)).
Telnet and SSH are treated like any other session-level protocol, so
their callers are routed the same way.

## 3. SQLite and several processes

stationd and every ubbnode have the same SQLite databases open at the
same time: the identities, the profiles with the White Pages, and the
heard list.  The messages and the forwarding history are not among them,
since only `messagesd` opens those
([messages](../../messagesd/design/messages.md)).  SQLite is built for
this:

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
read-modify-write runs inside one, as do schema creation and migration
when a store is opened.  Each process has one connection per database,
on the `DbActor` thread.

`urf/src/store/actor.rs` opens every store.  It first installs a busy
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

`synchronous = NORMAL` is set after the change to WAL.  The change is a
write in rollback mode, where SQLite says NORMAL can leave the database
corrupt after a power failure at the wrong moment, and only WAL is safe
with NORMAL (<https://www.sqlite.org/pragma.html#pragma_synchronous>).

Every statement a store prepares goes through the connection's statement
cache (`prepare_cached`), which holds more statements than the message
store has.  The schema and migrations at open run as batches.

## 4. Architecture

### 4.1 stationd

stationd is the station.  It reads the station configuration and:

1. **Configures packetd** at boot, on packetd's control socket, with
   `Control.Configure` and `Route*`.  The identity comes from the
   station configuration: the NET/ROM node is `netrom.id` with
   `netrom.alias`, and the `rose`, `arngll` and `port` blocks give the
   rest, in the grammar `packetctl.kdl` shares.  The `route` lines of
   the `netrom` and `rose` blocks are the static routes, and packetd's
   locked routes are made to match them exactly.  stationd then sends
   `ServeClients`, connects to the client socket, opens its listeners,
   and sends `StartPorts`, so the first call finds the station ready.
   When its registration ends because packetd restarted, it goes
   through the same steps again (`urf::packetd::Protocol::bring_up`).
   If a configuration names none of `netrom`,
   `rose`, `arngll` or `port`, packetd's identity is left to
   `packetctl`.
2. **Listens on both protocol stacks.**  On packetd, it binds a
   packet.v1 endpoint (`urf::packet`) to every address a service names:
   callsigns per port, NET/ROM callsigns with their aliases, ROSE
   addresses.  On the host's IP stack, it listens for telnet, SSH, HTTP,
   SMTP, POP3, IMAP, NNTP, FTP, finger and the relay.
3. **Routes each session** by destination.  For packet radio this is the
   called address and, for AX.25, the port
   (`urf::session::Destinations`); for TCP it is the listening socket.
   Before routing it refuses a barred caller, records a layer 3 caller
   in MHEARD, and decides what the caller has proved.
4. **Spawns the service's program** with fork/exec, one process per
   session.  A call over the air for a service that ubbnode runs is
   handed to ubbnode while it still rings (4.1.2).  Any other session is
   attached as the service's configuration says (4.1.1), and
   stationd copies bytes between the session (circuit, telnet, SSH
   channel, WebSocket) and the child.  When packet.v1's flow control
   holds output back, the child sees a full socket.  The session ends
   when either side ends.  When the child exits, stationd disconnects
   the circuit.  When the circuit ends, it closes the child's descriptor
   and, after a grace period, signals the child.  stationd reaps every
   child.
   stationd opens the session in `userd`
   ([sessions](../../userd/design/sessions.md)) before it spawns the
   program, and holds it open until the session ends.  When stationd
   runs the session's line discipline, it writes the lines that others
   tell the session to the user's terminal.  If `userd` restarts,
   stationd opens the session there again under the same number.  If
   `userd` does not answer within five seconds the session runs all the
   same and is not listed.
5. **Passes the caller in the environment** (4.6).
6. **Hosts the shared state and the station services** (4.3).
7. **Serves the station socket** (4.4) to the processes it spawned.

### 4.1.1 Attachment and the line discipline

stationd runs `urf-term` on the interactive sessions that it relays:
telnet, SSH, the web terminal, and calls over the air to a `spawn`
service attached `tty`.  The program it invokes controls that discipline
through an explicit interface to stationd, the analogue of termios.  In
such a session ubbnode reads lines in cooked mode and bytes in raw mode
from stationd's discipline, and changes modes through `Tty`.  In a call
that was handed to it, ubbnode runs `urf-term` itself (4.1.2).

**Attachment kinds**, one per service:

| Kind | The child's stdin, stdout and stderr | Line discipline |
|---|---|---|
| `tty` | a Unix domain socket pair | stationd's `urf-term`, controlled by the child through `Tty` (below) |
| `socket` | a Unix domain socket pair | none: bytes as they arrive |
| `pty` | the slave side of a fresh PTY, with or without signal handling (`ISIG`) | the kernel's, set by the child with `tcsetattr(3)`; none from stationd |

stationd provides no discipline for a program on `socket` or `pty`,
which does its own editing and echo or leaves them to the kernel's PTY.

Each `spawn` service in the station configuration names its attachment
beside its `command` and `address` lines
(`urf::config::services::SpawnServiceConfig`):

```kdl
spawn "WX" {
    command "/usr/local/bin/wx" "--raw"
    address ax25 "N7LEM-4" ports="vhf"
    address tcp "*" 8023
    attach "tty"
}
spawn "TIP" {
    command "/usr/local/bin/tip-gateway"
    address ax25 "N7LEM-5"
    attach "pty" signals=#false
}
```

The node, BBS and chat services are not `spawn` blocks.  They have
blocks of their own, and stationd runs ubbnode for them (below, "Which
program"), attached `tty` unless the call is handed over.

**What the discipline does where.**  stationd sets each session's
initial terminal from its origin:

| Origin | Echo | Line ending |
|---|---|---|
| telnet, SSH | `Character` | `CrLf` |
| web terminal | `Character` | `Lf` |
| AX.25, NET/ROM, ROSE | none (the caller's terminal echoes) | `Cr` |

A telnet caller whose client says at the start that it echoes its own
typing gets no echo instead of `Character`.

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
`Mode`, `EchoPolicy`, `LineEnding` and `Charset`:

| Operation | termios analogue | Effect |
|---|---|---|
| `Get` | `tcgetattr` | the mode, echo, line ending and character set in force, and the input and output offsets (below) |
| `SetMode(Cooked \| Raw)` | `ICANON` on or off | cooked: line editing, echo as set, output line-ending conversion; raw: bytes pass both ways untouched, with no echo |
| `SetEcho(None \| Character \| Line)` | `ECHO` | `None` while a password is typed |
| `SetCharset(Ascii \| Utf8)` | `IUTF8` | how erase counts a character |
| `Drain` | `tcdrain` | returns when every byte the child has written has been handed to the session's transport |

The line ending is fixed by the origin, and `Get` reports it.

**Ordering.**  A mode change must take effect at an exact point in the
data, but the request travels on a different socket and is not ordered
with the data.  Every `Set` therefore names the output offset: the
number of bytes the child has written to its stdout so far.  stationd
applies the change after it has read exactly that many bytes from the
child, as `tcsetattr(TCSADRAIN)` does.  It answers with the input
offset: the number of bytes it had delivered to the child's stdin when
the change took effect.  Bytes before that offset were processed under
the old settings, and bytes after it under the new.

If cooked mode holds a partial line when raw is set, that line is
delivered as raw bytes at that point, as clearing `ICANON` makes pending
input readable.  A BBS that writes its "go binary" line and sets raw
therefore knows that its prompt went out cooked and that the first byte
of the transfer is read raw.

**What the child reads.**  In cooked mode each line reaches the child's
standard input ended by one LF, as `ICRNL` would deliver it, and the
input offset counts that byte.  In raw mode the child reads the bytes as
they arrived.  Line endings in what the child writes are converted to
the origin's in cooked mode and left alone in raw.

**Which program.**  The node, BBS, chat, CONVERS and ABTP services have
their own blocks in the station configuration.  For them stationd runs
the ubbnode found beside its own program, as `ubbnode node`, `ubbnode
bbs`, `ubbnode chat`, `ubbnode convers` or `ubbnode abtp`.  A gateway is `ubbnode gateway NAME`.  A `spawn` block names any
other program.  stationd reads the whole station configuration.

**Lifetime.**  `Tty` exists from the spawn to the end of the session.
On a `socket` or `pty` session every `Tty` call is
`FAILED_PRECONDITION`.  When the session ends, stationd closes the
station socket with it.

### 4.1.2 Calls over the air

A call over AX.25, NET/ROM or ROSE rings at packetd before anyone
answers it, and packetd lets the program that hears the ring give the
call to another process (`Packet.Hand`,
[packet-api](../../packetd/design/packet-api.md)).  stationd uses this
for every call that ubbnode serves.  It decides who serves the call,
gives the call away unanswered, and carries none of its data.

**The problem** is that a session relayed through stationd depends on
stationd.  Every byte crosses it, and every caller is disconnected when
it restarts.  A call that ubbnode holds itself does neither.  How
ubbnode serves such a call is in
[rf-calls](../../ubbnode/design/rf-calls.md).

**The decision.**  The router (`stationd/src/router.rs`) sees a call
while it rings, as a `urf::session::Ringing`, which it can answer, hand
over, or drop.  A dropped call is rejected.  The router first works out
who serves the call, which needs only who is calling and what they
called.  The answer is a value, `Serving`, and the code that answers or
hands over the call acts on it:

| Who calls, and what | Served by | The call is |
|---|---|---|
| a barred caller | stationd, which tells them so and disconnects | answered |
| a configured chat or CONVERS link partner, at that service's address | the component, in stationd's process | answered |
| anyone else, at the node, BBS, chat, CONVERS, ABTP or a gateway | ubbnode | handed over |
| anyone else, at the ttylink address | the operator's port (4.8) | answered |
| anyone else, at a `spawn` service | its program, on a socket pair or PTY | answered |

A caller whose callsign nobody has given, such as a ROSE caller known
only by number, cannot be served, and the call is rejected.  Sessions
that arrive over the Internet are decided by the same function, but have
no ring to hand over and are never taken for a link.

The alternative was to answer every call first, as stationd must for the
others, and to pass on the connected circuit.  packetd hands over only
calls that are ringing, because an answered circuit has data and
settings that belong to the client that answered it.

**Handing over.**  packetd passes a descriptor on a socket of its own,
`tnc.descriptors` in the station configuration.  stationd connects to it
after each registration, because the socket serves one registration.  A
station at which ubbnode can be called needs that socket, so its absence
is a configuration error, which `stationd --check` reports as well.  The
alternative was to relay such calls when the socket is missing, and then
a mistake in the configuration would show only as sessions lost at the
next restart.

If packetd refuses to hand the call over, stationd logs why, the call is
rejected and no program is started.

**Starting the program.**  Once stationd has the new connection it opens
the session in `userd`, saying that the program has the terminal, and
starts ubbnode with:

- the connection as standard input;
- stationd's own standard output and standard error;
- the station socket on descriptor 3, as for any session (4.4);
- the environment of 4.6, with `URF_HANDED=true`.

stationd's copy of the connection closes as soon as the program has
started.  If the program cannot be started, that closes the only copy,
and packetd rejects the call.

**Afterwards** stationd keeps the session listed in `userd`, serves its
station socket, and waits for the process.  It never ends a handed
session, and when it exits it leaves the process running.  (A service
manager may still end it.  systemd by default stops every process of a
unit, which `KillMode=process` changes.)  A session
whose stationd has gone continues at the node and the BBS, which need
only packetd and the stores.  It cannot take part in the conferences or
reach the forwarding schedule, both of which are in stationd, and it is
no longer in `userd`'s list, because stationd held its entry.  A new
stationd does not take the old sessions over.

### 4.2 ubbnode, the per-session program

ubbnode is started by stationd with its station socket on descriptor 3
and the caller in the environment (4.6).  Its session is a call handed
to it on standard input (4.1.2), or is relayed on standard input and
output (4.1.1).  It:

- opens `identity.db` and the profile, WP and MHEARD stores directly,
  which SQLite allows many processes to do at once (section 3);
- finds `messagesd` through `Lookup` (4.4) and asks it for the messages
  and the forwarding history;
- runs one `Session` over its terminal, whose line discipline is its
  own for a call it was handed and stationd's otherwise;
- places outgoing calls with its own packetd client (4.5);
- takes part in chat and CONVERS through `Conferences` (4.4.1), and
  reaches forwarding through the station socket;
- finds `userd` and packetd through `Lookup` (4.4), and calls `userd` to
  list the sessions
  for USERS, INFO, STATS, DUMP and LINKED, to tell a session something
  for SEND, and to say what its own session is doing as it enters each
  mode;
- subscribes to packetd's `Monitor` for the MONITOR command, and reads
  NODES, ROUTES, LINKS and PORTS from packetd, through `urf::packetd`;
- asks aprsd directly for the APRS commands;
- exits when the session ends.

It listens for nothing and serves nothing.

### 4.3 Where shared state and station services live

Chat and CONVERS talk to remote systems, so stationd handles their
links.  The users taking part interactively are each served by a
separate process, ubbnode in its chat or CONVERS mode.  stationd's chat
and CONVERS components reach those processes by publish/subscribe
(4.4.1), not by a per-session call.  `userd` knows who is connected,
and `messagesd` keeps the messages.
All other shared state and station services are in stationd too.

| What | Where | Reached by a session through |
|---|---|---|
| who is connected | `userd` | `userd-client`, at the address `Lookup` gives |
| the chat rooms and CONVERS channels | stationd | station socket, `Conferences`, and the `PUB` socket |
| chat links to other nodes: RTL handshake, keepalives, gossip relay, duplicate suppression | stationd's chat component | — |
| CONVERS host links | stationd's CONVERS component | — |
| forwarding schedule, outbound forward sessions, connect scripts, housekeeping | stationd | station socket, `Forward` |
| outgoing calls for a session | the session's ubbnode (4.5) | — |
| beacons, mail beacons, MHEARD updater, heard trimming, WP housekeeping, ISP gateway | stationd | — |
| HTTP (pages, webmail, admin, webconfig, logs, APRS pages, metrics, web terminal), SMTP, POP3, IMAP, NNTP, FTP, relay, SFTP | stationd | — |
| finger | `finger`, one process per connection ([handlers](handlers.md)) | — |
| the ttylink operator port | stationd (4.8) | — |
| messages, the forwarding queue and history | `messagesd` | `messagesd-client`, at the address `Lookup` gives |
| identities, profiles, White Pages, the heard list | SQLite files | opened directly by every process |
| monitor and routing tables | packetd | packet.v1, read directly |

One address carries two kinds of caller.  A configured link partner
calling the chat or CONVERS address is a node-to-node link, and a person
calling it is a user.  stationd's `Router` tells them apart by caller: a
link goes to the component in-process, and a user gets a spawned ubbnode
in chat or CONVERS mode.  Outbound links are the components' own
packet.v1 circuits.

The code is divided the same way.  The link protocols, the gossip relay
and duplicate suppression are in stationd's components.  The user's
side, reading slash commands and formatting what is heard, is in
ubbnode's chat and CONVERS modes.  The component keeps track of who is
in which room or channel (4.4.1).

What both stationd and ubbnode use is in `urf`, because programs never
depend on programs ([layering](../../design/layering.md)).  That is the
stores that both open (`urf::store::{profile, wp, mheard}`), and the
types of a message and its parts (`urf::types`); mail filters and
delivery, the FBB, B1/B2, ABTP and DIDADIT protocols and the sessions
that answer them (`urf::mail`); and the chat and CONVERS wire formats
and the conference events.  What only stationd uses is in stationd: the
components, the forwarding schedule (`stationd::mail::forwarding`), mail
routing, R: lines, RFC 822 mail, White Pages, connect scripts, the
outbound forward sessions (`stationd::forward::{session, abtp}`) and
every server.  The BBS's operations and rules, which the web mail uses as
`ubbnode` does, are in `messagesd-client`.  The node, the BBS, the command language and the session
modes are in ubbnode.

### 4.4 The station socket

Each spawned process gets a station socket of its own.  This is one end
of a Unix domain socket pair that stationd creates for the session, and
the child inherits it across exec as descriptor 3, as it inherits its
standard input and output.  stationd serves gRPC on the other end,
`api/station` (package `station.v1`).  Because the socket belongs to
one session, it needs no name, path or credential check, and a child can
act only for its own session's caller.  stationd closes it when the
session ends.  The services:

- **`Tty`**: the line discipline's control (4.1.1).
- **`Conferences`**: chat and CONVERS (4.4.1).
- **`Call`**: an outgoing call for this session (4.5).
- **`Forward`**: the requests that need the schedule: `ReceiveMessage`,
  `Dispositions`, `Reached`, `SessionEnded`, `ForwardNow`,
  `RoutePending`, `RunHousekeeping`, `Partners`, `Partner`, `TxQueue`,
  `Offer`, `ConfirmSent`, `QueueFor`, `Reroute`, `IsPartner`.  An inbound forward session in ubbnode (one the BBS starts
  when it receives a SID, or an ABTP one) speaks the protocol itself and
  asks through `Forward` for whatever the schedule decides.
- **`Lookup`**: the address of a service that the station runs
  ([supervision](supervision.md), "Finding a service").

#### 4.4.1 Conferences

Chat and CONVERS use publish/subscribe, over ZeroMQ.  A participant
subscribes to its conference's events and makes its requests by RPC to
stationd.  stationd's chat or CONVERS component owns the rooms or
channels, their members, the links and the history.  It publishes the
events that result from each request, and each participant filters what
it receives.  A private line goes only to its addressee, and everything
else is published.  Peer nodes are not participants: a component speaks
to them directly on its links.

**Topics.**  A topic is a name: `chat/<room>` for a chat room and
`convers/<channel>` for a CONVERS channel, its number in decimal.  A
topic exists while anyone is joined to it.  A station has one more,
`to/<CALLSIGN>/`, which carries the private lines and the invitations
meant only for that callsign.

**A member** is a callsign, where it is, and its attributes: the name
and QTH from the profile store for chat, and the personal text for
CONVERS.  A member at another node is there under the name of the node a
link reported it from.  A member here is a session, and is known by its
seat, a number that the component gives a session when it first asks
for something and does not give again while stationd runs.  Two sessions
of one address have the same callsign and different seats.  Someone who
posts from the web without being in the conference is here with no seat.

**Events.**  stationd binds one ZeroMQ `PUB` socket, an `ipc://`
endpoint in the station's data directory.  Each event is two frames:
the topic, then a `station.v1.Down`.  A participant subscribes, with
`urf::station::conference::Subscription`, to its conference's prefix
(`chat/` or `convers/`) and to its own `to/<CALLSIGN>/`, and keeps
what concerns the topic it is on.

| Event | Meaning |
|---|---|
| `Arrived{topic, member}` | someone joined |
| `Departed{topic, member}` | someone left, or their session or link ended |
| `Said{topic, from, kind, text, to}` | a line, to the topic, or to one member under `to/` |
| `Changed{topic, member}` | someone's attributes or name changed |
| `Invited{topic, from, to}` | CONVERS: an invitation, under `to/` |
| `TopicSet{topic, by, text}` | CONVERS: a channel's topic |

Every event also carries:

- `at`: when stationd heard it, or the time a link reported for it;
- `origin`: said here, or heard over a link, naming that link's node;
- `sequence`: its position in the order of the topic's events.

`kind` distinguishes a line said, a line acted (an action), and a notice
the component itself publishes.

**Requests.**  `Conferences` on the station socket:

| RPC | Meaning |
|---|---|
| `Endpoint` | the `PUB` socket's endpoint, to subscribe to |
| `Join{topic, attributes}` → `JoinReply` | join the topic as this session's caller; the reply is the session's seat and who is on the topic.  A join while on another topic of the conference is a move |
| `Leave{topic}` | leave it |
| `Say{topic, kind, text, to}` | say a line to the topic, or to one member of the conference when `to` is set |
| `Update{topic, attributes}` | change one's attributes |
| `Rename{name}` | CONVERS: take another name (`/name`) |
| `Invite{to, topic}` | CONVERS: invite a member to a channel |
| `SetTopic{topic, text}` | CONVERS: set a channel's topic |
| `Members{topic}` → `Joined` | who is on the topic now |
| `History{topic}` → `HistoryReply` | the room's or channel's past lines |
| `Topics{conference}` → `TopicList` | every topic of the conference and who is on each (chat's `/T` alone) |
| `Nodes` → `NodeList` | chat: this node and every node known over the links (`/K`, BPQ's `show_nodes`) |
| `Links` → `LinkList` | chat: each configured link and its state (`/P`, BPQ's `show_circuits`) |
| `Relink` | chat: wake every link waiting to dial again (`/F`, BPQ's `makelinks`) |

`to`, in `Say` and `Said`, names a member of the conference (chat or
CONVERS), not of one topic, as CONVERS `UMSG` and BPQ's private
messages reach a user wherever they are.

stationd stamps `from` and the member in `Join` with the session's
caller, so a participant cannot speak as anyone else.  When a
session's station socket closes, the component publishes `Departed`
for each topic its caller was on.

What is published carries what was said and who said it, not how it is
shown.  Each UI is a ubbnode mode (`ubbnode chat`, `ubbnode convers`),
which formats what it hears as its conference does: BPQ's `KZ2X:` style,
CONVERS's `<kz2x>:`, bells and join notices.  A mode keeps only its
display state (verbose, sounds).  The component holds whatever other
stations can see of a member.

**A subscriber that falls behind** loses events.  Each subscriber has a
queue of 1000 messages, and when it is full the `PUB` socket drops what
does not fit without telling anyone.  A subscriber also misses whatever
is published before its connection is up, which is a moment after it
subscribes.  `Join` returns the members for that reason.

**History.**  The chat component keeps each room's recent lines, both
those said here and those heard over its links, and the CONVERS
component does the same for each channel.  `History` returns them with
their original `at`, `origin` and `sequence`.  Private lines are not
kept.  Each component keeps the last 1440 lines of each room or channel.

**Two conferences.**  Chat and CONVERS are two components with two
topic spaces and no bridge, so a chat member and a CONVERS member never
see each other.

**The components.**  Each component's task owns a `chatd::hub::Hub`,
which holds its members, rooms or channels, sequences and history.  It
is a pure state machine that answers each request and returns what to
publish.  `hub::Publisher` owns the `PUB` socket on a thread of its own.
A private `Said` is published under the `to/` topic of every member of
the conference whose callsign or name is `to`, and under the speaker's,
once under each.  Every session of an address hears what is published
there, so a mode shows a private line only when `to` is its caller's
callsign or name and the line is not its own.
`Rename` changes the member's name on every CONVERS channel it is on.

On its links, a component sends a member's move from one topic to
another as a single move (BPQ's topic frame, CONVERS's channel change).
It does not relay a `Notice`, and it sends an action as an ordinary
line.  If the callsign of a caller at the chat or CONVERS address is one
of that component's configured links, the caller is a link and is handed
to the component.  Anyone else gets `ubbnode chat` or `ubbnode convers`.
A member at another CONVERS host is published under its conference name.
A member here is told to the other hosts once it has a name.

### 4.5 Outgoing calls

A program run for a user never connects out as the station's callsign.

A session's `CONNECT` names an endpoint in one of the forms that
`ubbnode/src/node/connect.rs` reads: a NET/ROM callsign, a port and
callsign with digipeaters, or a ROSE address.  ubbnode places the
circuit with its own packetd client, from the source address described
in session-wiring.md: the caller's callsign with the SSID flipped,
whether the caller arrived over the air or by telnet, SSH or the web.
It relays the circuit to its terminal
(`ubbnode/src/session/mode/gateway.rs`) until the user leaves.

ubbnode refuses the call when that source is any of the station's own
callsigns: the station callsign, the node's AX.25 callsign, `netrom.id`,
or any address a service answers at.  It refuses a caller who has not
proved they may transmit in the same way.  stationd tells it whether the
caller has, in `URF_MAY_TRANSMIT` (4.6), because that depends on how the
caller logged in.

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
- **Internet callers log in at stationd**: telnet (callsign and
  password, or SRP-6a), SSH (password or key), the web terminal (HTTP
  login), against `identity.db`.
- **RF callers are identified by packetd**, as the operator it names
  behind the circuit or, if it names none, by the caller's address.
- **Sysop at the node prompt**: the PASSWORD challenge runs in
  ubbnode against `identity.db`, and lasts for that process.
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
| `URF_MAY_TRANSMIT` | `true` when the caller has proved they may transmit, so a program may place a call for them (4.5) | only when true |
| `URF_HANDED` | `true` when standard input is a call handed over (4.1.2) | only when true |
| `URF_CONFIG` | the path of the station configuration stationd read, so the child finds the stores and its definitions | always |
| `URF_SESSION` | the number of this session in `userd`, a positive decimal integer | when the session is open in `userd` |

The environment does not carry the node, which is in the configuration,
or the caller's roles, which are in `identity.db`.  It does not carry
the paclen, remote address or port either.  stationd uses the last two
to open the session in `userd`.

### 4.7 Where each piece is

| Piece | Where |
|---|---|
| the telnet and SSH protocols and login | `telnet/`, `stationd/src/internet/{telnet,ssh}.rs` |
| routing and its rules | stationd's router (`stationd/src/router.rs`); ubbnode has none |
| `urf-term` | in stationd, one per `tty` session, controlled by `Tty`; in ubbnode, for a call handed to it |
| the Internet servers, `http/`, `isp/` | stationd, which runs `imap/`, `nntp/`, `pop3/`, `smtp/`, `ftp/`, `isp/` and `relay/` in its own process |
| finger (`finger/`) | a program that stationd starts for each connection; stationd's side is `stationd/src/handlers.rs` |
| the web terminal (`http/terminal.rs`, `ws_io.rs`) | stationd's HTTP; each WebSocket is a session that spawns ubbnode |
| SFTP (`sftp/`) | stationd's SSH, in-process, with the messages from `messagesd` |
| chat and CONVERS | link side in the components in `chatd/`, which stationd runs in its own process; user side in ubbnode's modes; wire formats in `urf` |
| who is connected | `userd` (`userd/`); stationd's side is `stationd/src/session/listing.rs` |
| the message store | `messagesd` (`messagesd/`), and its client `messagesd/client` |
| `urf::packet`, `urf::packetd` | stationd's attachment, and ubbnode's: the calls it is handed, the calls it places, and its reads of the monitor and routing tables |
| aprsd | a packet.v1 client of its own that watches and sends UI frames, with no sessions |
| `sim_tests` | in stationd, with the forwarding code; it drives the forwarding schedule and the answering side's protocol in one process over simulated circuits, and process boundaries are tested by the live tests |

### 4.8 The ttylink operator port

stationd listens on a ttylink operator port that speaks SSH and has some
number of slots.  The operator connects and authenticates to stationd
directly, and each slot is an SSH channel.  The operator's client
multiplexes between the active slots.

**Slots.**  The operator's client opens a session channel for each
slot it wants, up to the port's `slots`.  A channel with no call on
it is a free slot.  stationd answers the channel's shell request only
once the slot is open, so a call placed after the reply finds the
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

**Unanswered.**  If the operator is away, the call is sent the port's
`away` text, and if the operator is busy, its `busy` text.  A missed
call leaves mail, so both texts tell the caller to leave mail.  The
defaults are `The operator is away.  Leave mail for <operator> at
<bbs>.` and `The operator is busy.  Leave mail for <operator> at
<bbs>.`.  stationd disconnects once the text is delivered.  No call
waits for a slot.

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

**In stationd.**  stationd's operator-port component
(`stationd/src/ttylink/`) does the talk handling itself rather than
spawning a program per call and bridging it to a slot.  The talk is a
relay between two sessions stationd already holds, the call and the SSH
channel, plus a banner and two refusal texts.  Whatever a spawned
program did, stationd would still have to relay both sides of it.
