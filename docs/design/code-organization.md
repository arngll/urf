# The organization of the station's software

**Status: a design draft for the owner to edit.  Nothing in it has been
built.**  The design is the owner's, from the section written on
23 December 2026, the discussions that followed it, and the notes the
owner wrote into this document on 24 December.  The survey of the tree
that led to it is the appendix.  "Decisions" lists what the owner
settled in those notes.

## Summary

Today two programs, stationd and the `ubbnode` it starts, do everything
a station does above the packet layer, and the library `urf` carries
whatever the two must agree on.  The design divides that work among
more programs, each with one job and an interface of its own:

- `stationd` reads the station's one configuration file, starts the
  other services in order, listens for calls and connections, and starts
  a handler program for each.  It serves no user itself.
- `userd`, `messagesd` and `chatd` are the services that outlive a
  session: users and their sessions, the message store, and chat with
  CONVERS.  `webd` is a fourth.
- A handler program serves one call or one connection: `ubbnode`,
  `telnet`, `ssh`, `term`, and one program for each Internet protocol.
- packetd, the modem and `ipmodemd` are as they are, and still run
  without any of this.

Only a program that keeps running has a name that ends in `d`.  A
program started for one call or one connection is named for what it
serves.

## The problem

The crate graph is what [layering.md](layering.md) says it is.  No
program depends on another program, only packetd uses its `protocol`
crate, and `urf` depends only on the interfaces and `urf-protocol`.  The
trouble is in what the crates contain.

Too much is centralized in too few services.  stationd is the session
daemon, the BBS's rules, the Internet's ways into the message store, the
web pages, and the chat and conference servers; one sixth of it is the
session daemon its design describes.  Because stationd and `ubbnode` are
two programs that may not depend on each other, everything they share is
in `urf`: 77,000 lines, larger than any program, about half of it used
by those two alone.  A subsystem a user would name (CONVERS, chat, mail)
is therefore in three crates, a defect filed against one program is
fixed in another, and the documents are filed under the program that
used to own the code.

None of this was designed.  Having few services looked simple, because
there was less to start and coordinate, and so how the station starts
was never worked out.  The arrangement is policy that accumulated, and
the design below replaces it with one that is chosen.

## The design

### stationd coordinates the station

stationd is started first and reads one file, `urf.kdl`.  Its job is to
make a set of programs into one station:

- It creates the Unix-domain socket of every service it knows about
  before it starts any of them.
- It starts the services in an order such that each finds what it needs
  already there, and it restarts a service that exits.
- It answers lookups.  Every service and every handler starts with a
  connection to stationd, and a program that needs a service it has no
  connection to asks stationd for the address and then calls the service
  directly.
- It listens for whatever the station is configured to listen for, and
  starts a handler for each call or connection.
- It starts the station's periodic work.

In order, stationd starts the software modem (timberwolf here),
`ipmodemd`, and packetd, which it configures; then `userd`, `messagesd`
and `chatd`; then, each only if the station is configured with it,
`webd`, `aprsd`, `ipgated`, `kissemud` and `lsockemud`.  The order among
`userd`, `messagesd` and `chatd` does not matter.  What matters is that
everything is running before the station serves traffic.

The lower layer does not need stationd.  packetd, the modem and
`ipmodemd` work alone, with `packetctl` doing what stationd would do.  A
digipeater in a box on a hill runs those and nothing else.

### The services

**`userd`** knows the station's users and who is connected.  A program
that gives a user a session opens a connection to `userd`, authenticates
the user through it if that is needed, and creates a session entry.  The
connection stays open for as long as the session lasts.  A program that
ends a session should say so with an explicit hang-up; if the connection
closes without one, `userd` cleans up the sessions made through it.  A
session may change a state field as it goes (the user moves from reading
bulletins to CONVERS, for instance).  Other programs ask `userd` who is
connected and what is known about a user, which is where `finger` gets
its answers, and `userd` keeps the White Pages.  Users and
authentication are then in one place.

**`messagesd`** is the mail store, the queue and delivery, for every
kind of message: mail, bulletins and the rest.  Users' programs ask it
for their messages.  It asks `userd` about local recipients, and when a
message arrives for a user it tells `userd`, which passes the notice to
each session that the user has open.

**`chatd`** is the chat and CONVERS server.  It publishes what happens
in a conference on a ZeroMQ `PUB` socket, an `ipc://` endpoint that
stationd names in its stanza, and `ubbnode` subscribes to it.
It has no broker and no listener that stationd is configured with.

**`webd`** is the HTTP(S) server: the status and administration pages,
webmail, and the terminal that runs over a WebSocket.  It is a service
that keeps running, not a handler started for each connection, because
HTTP keeps connections alive, upgrades them to WebSockets and reuses TLS
sessions.  stationd has the listening socket, as it has every other,
and passes each connection it accepts to `webd` as a descriptor over a
Unix-domain socket.  `webd` does the rest.

Each service has an interface made for what it does, as packetd has.

### Listeners and handlers

stationd listens on everything the configuration names.  For the packet
protocols it asks packetd to listen on the configured endpoints: AX.25
addresses, NET/ROM aliases, ROSE addresses, on a modem's ports or those
`ipmodemd` carries.  For the Internet it listens on TCP and UDP sockets
itself.  When a call or a connection arrives, stationd gathers what is
known about it, starts the handler program configured for that
listener, and gives it that information, probably in its environment.
The handler takes over the call and serves it.  This is what `ax25d`
did for the Linux tools.

The handlers:

- **`ubbnode`** is the node and the BBS, with its modes, as today.  All
  of the BBS's commands are in it.  It calls `userd`, `messagesd` and
  `chatd` for what they keep, and it places its own outgoing calls by
  attaching to packetd directly.
- **`telnet`** and **`ssh`** each serve one connection of their
  protocol and run whatever the station configured for that port,
  `ubbnode` or something else.
- **`term`** serves an RF call for a listener configured to run a
  program that knows nothing of packetd.  It runs that program and
  carries the bytes between it and the call.
- **One program for each Internet protocol**, mostly not interactive,
  and named for its protocol: `smtp`, `nntp`, `imap`, `pop3`, `finger`,
  `ftp`, `sftp`, and whatever is added later of that kind.
  IMAP and NNTP call `userd` to authenticate and `messagesd` for
  messages and bulletins; SMTP calls `messagesd` to deliver.

TTY-Link is not one of these programs.  It stays in stationd, which
keeps the operator's slots and joins a caller to an operator who is
connected.  The operator is there only while connected, so nothing has
to run between calls, and a program of its own would have nothing to do
but hold the slots that stationd already holds.

A program that serves RF calls speaks the session interface itself.
That interface says things a byte stream cannot, and a relay in between
would have to carry them or invent them again.  `term` is the one relay,
and it exists for programs that cannot be changed.

### How a handler takes over an RF call

A TCP connection is a descriptor, and the handler inherits it.  An RF
call is not: it is a stream inside stationd's connection to packetd.
stationd must not stay in the path of the call, so the call has to
reach the handler on a connection of the handler's own.

gRPC has no way to move a connection, or one call on it, to another
process.  A channel is an HTTP/2 connection, and the state of that
connection (its header tables, its stream numbers, its flow-control
windows) is in the library of each process, not in the kernel.  A
descriptor can be passed to another process and that state cannot.  The
gRPC documentation does not describe a transfer, and the nearest thing a
search found is a question on the grpc-io list about passing a channel's
socket with `SCM_RIGHTS` across a restart
(<https://groups.google.com/g/grpc-io/c/MQyaDSH3Qgo>).  Servers that
restart without dropping their clients, Envoy and HAProxy among them,
pass their listening sockets to the new process and let the old one
finish its connections.

What gRPC does have is a way to begin on a descriptor that something
else connected.  The C core makes a channel from a connected descriptor
(`CreateInsecureChannelFromFd` in C++) and adds one to a server
(`grpc_server_add_insecure_channel_from_fd`,
<https://grpc.io/grpc/cpp/grpc__posix_8h.html>).  tonic does the same
with `Endpoint::connect_with_connector`, whose connector returns the
stream it was given, and `Server::serve_with_incoming`, whose stream of
connections packetd can feed.  So the transfer is not of the connection
the call arrived on.  It is a new connection, on which nothing has been
sent, that packetd has tied to the one call.  The handler speaks the
session interface on it from the first byte and finds exactly that call
there, and the call ends when that connection closes.

The handler is handed that connection as a descriptor, as it is handed
a TCP connection.  packetd makes a socket pair, serves the session
interface on one end, tied to the call, and sends the other end to
stationd as a descriptor.  The handler inherits it from stationd.  A
gRPC message cannot carry a descriptor, so packetd and stationd have a
Unix-domain socket beside the gRPC one for this, which is the same
mechanism by which stationd passes connections to `webd`.  The handler
then starts from a descriptor in both the Internet and the RF case, and
the call has one owner at a time with no window between them.  The
mechanism is described in
[packet-api](../packetd/design/packet-api.md), under "Handing a Call to
Another Program".

Two other ways were looked at and not taken.  The handler could dial
packetd itself and claim the call with a ticket that stationd's accept
returned.  It would then start from an address and a secret where a TCP
handler starts from a descriptor, and until the ticket was presented the
call would live on stationd's connection, so the call would have two
owners in turn and a time between them.  Or stationd could make the new
connection to packetd's client socket, tell packetd on its own
connection which call it is for, and let the handler inherit it.
Nothing but gRPC would pass between packetd and stationd, but packetd
would have to identify a connection by the address its socket is bound
to.

### The terminal discipline

What a front end (`telnet`, `ssh`, `webd`, `term`) does about the
terminal depends only on what it runs:

1. *The program runs on a pseudo-terminal.*  The kernel's discipline
   does the work.  The front end has the master side and translates its
   own protocol: the window size from telnet's NAWS or SSH's window
   change becomes the pseudo-terminal's size, and bytes pass through.
   Nothing else is needed.
2. *The program talks over a byte stream.*  There is no discipline.
3. *The program is `ubbnode`.*  It runs its own discipline, because it
   changes modes during a session, for a mail transfer for example.
   Given a pseudo-terminal, it puts it in raw mode first, as a screen
   editor does, and learns the window size from it.

No fourth case was found.  What looked like others are one of these.
`term` running an arbitrary program for an RF caller is the first or
the second, with the pseudo-terminal set for a far end that echoes its
own typing and ends lines with a carriage return.  The ttylink service
and a binary transfer (FBB's compressed forwarding, YAPP, DIDADIT) are
the third: a program that runs the discipline itself and turns it off
when it needs the bytes untouched.

The third case is not special to `ubbnode`.  The discipline is a
library of its own, `urf-term`, with nothing of the station in it, so
that any program, a third party's included, can link it and behave
toward a packet terminal as `ubbnode` does.  It has no C interface for
now.  A program that is not written in Rust is run by `term` or on a
pseudo-terminal.

A program that runs the discipline has to know what the far end is:
whether it sends a line at a time and echoes its own typing (an RF
caller, a telnet client in line mode) or a character at a time with the
near end echoing; how wide and tall it is; whether the path carries all
eight bits; on RF, the packet length.  On an RF call the session
interface says these.  On a pseudo-terminal the size comes from the
terminal, and the rest from an environment variable that the front end
sets when it starts the program.  One thing goes the other way: when the program wants the
bytes untouched, a telnet front end has to make telnet transparent.  It
has the master side and can read the terminal's settings through it, so
it can see the program enter and leave raw mode, and no interface
between the two processes is needed for it.

### Sessions

The program that authenticates the user creates the session in `userd`
and keeps that connection open; `ssh` authenticates inside its own
protocol.  The front end passes a session identifier in the environment
of the program it runs, and `ubbnode` attaches to that session to update
its state and to hear of new messages.  An RF call works the same way.

### Forwarding and periodic work

An incoming forward is a session like any other, so FBB runs in the
handler that took the call, and that handler calls `messagesd`.  An
outgoing forward is a program too, `rfmsgsfwd`: when the queue is to be
run, `messagesd` starts it for each partner.  The protocol stays
out of the store's process, and both directions share one library.

stationd's periodic work is therefore its own `cron`.  The
configuration says what runs and when, and stationd starts programs or
sends a service a request: "run your queue" to `messagesd`, a beacon
through packetd, a program that works off outgoing SMTP.

### Configuration and lookup

There is one configuration file and one parser of it.  stationd passes
each service its listening socket and its own stanza of `urf.kdl` when
it starts it, so nothing races at startup.  A handler finds a service by
asking stationd.  Giving every handler the address of everything it
might ever need would be the alternative, and a name service is better.

### Starting, restarting and stopping

Services start in order, are restarted when they exit, and stop in the
reverse order.  When a service restarts, the sessions that were using it
ask stationd for its address again and reconnect.

Shutdown goes in steps:

1. Announce the coming shutdown to the connected sessions.
2. Stop serving new sessions through `userd` and `messagesd`, and stop
   listening for incoming Internet connections.
3. Wait for a grace period that the configuration sets.  If every
   session has left before it ends, go on at once.
4. Disconnect whatever is left, quiesce `messagesd`, quiesce packetd
   (which disconnects every RF session), close the Internet connections
   still open, and stop everything.

### Libraries

What the programs share is in libraries, each with one subject:

- `urf` has what every program uses: station identifiers and addresses,
  the client of the session interface, circuits, KDL.
- `urf-config` has the station's configuration: its types, its parser
  and its schema, and what follows from it for other parts of the
  station, such as which service each address reaches and the identity
  that stationd gives packetd.  It depends on `urf`, on `urf-mail` for
  the types of mail and on `chatd-client` for the name of a CONVERS
  host, and none of them depends on it.
- `urf-mail` has what the programs that handle mail share: the types of
  a message, e-mail addresses, a delivery and its attachments,
  hierarchical addresses, the names of the files that messages are
  served as, and ABTP's keys and passwords.  It depends on `urf`, and
  nothing in `urf` names a message.
- `urf-store`, at `store`, has what the services that keep a SQLite
  database share: the thread that owns the connection, the check of a
  schema's version, and the error a store returns.  messagesd, `userd`
  and stationd, for the heard list, depend on it, so that `urf` and the
  programs that keep no database do not build SQLite.
- `urf-term`, the terminal discipline, as above.
- What the Internet protocol programs share (message headers, the line
  reader and writer, TLS and serving), in a crate called
  `internet-utils` or something like it.
- `stationd-session`, at `stationd/session`, has the code that runs the
  program of a session: which program a service runs, starting it,
  attaching it to the caller's circuit, and serving its station socket.
  stationd, `telnet`, `ssh`, `webd` and `term` start such programs, and
  no program may depend on another, so the code is in a library in
  stationd's directory.
- The forwarding protocols (FBB, ABTP, the forward session's state
  machine), shared by `ubbnode` and `rfmsgsfwd`.
- A client for each service's interface.

## Where today's code goes

This is Claude's reading of the design, for the owner to correct.  Lines
are those of the appendix's tables, tests included.

| Today | Lines | In the design |
|---|---|---|
| stationd's session daemon: `session`, `router`, `services`, `internet`, `table`, `servers`, `main` | about 5,000 | stationd: the listeners, the choice of handler for a call, the supervisor, the name service and the periodic work.  The relaying of bytes and the discipline it runs today leave; the table of sessions goes to `userd` |
| stationd `telnet`, `ttylink`, `internet/ssh` | 1,160 and SSH | The programs `telnet` and `ssh`; `ttylink` stays in stationd |
| Nothing | | `term` |
| stationd `mail`, `forward`, `relay`, `isp`, `rfc822`, `bid` | 10,500 | `messagesd` for routing, expiry, the queue and R: lines; `rfmsgsfwd` for outgoing sessions; the White Pages to `userd` |
| stationd `imap`, `nntp`, `smtp`, `pop3`, `ftp`, `sftp`, `finger`, `files`, `wire` | 8,700 | One program each, with what they share in the Internet library |
| stationd `http` | 8,500 with the next row | `webd` |
| stationd `rhp`, `upnp` | | Removed, with the configuration that turns them on.  Either can be brought back later if it is wanted |
| stationd `chat`, `convers`, `hub`, `backlog` | 6,300 | `chatd` |
| `urf::mail`, `urf::store` | 23,000 | `messagesd` for the stores and the BBS's rules; what every store is built on in `urf-store`, at `store`; the forwarding protocols in their library; what the mail programs share in `urf-mail`, at `mail`; profiles and White Pages to `userd` |
| `urf::identity`, `urf::auth` | | `userd`, with a client library for the programs that log a user in |
| `urf::tty` | 2,850 | `urf-term` |
| `urf::serve`, `urf::tls` | | The Internet library; stationd alone uses them today |
| `urf::config` | 8,600 | `urf-config`, a crate of its own at `config`, which every program that reads `urf.kdl` uses |
| `urf::chat`, `urf::convers` | 1,490 | With `chatd` and its interface |
| `ubbnode` | 17,300 | As today, speaking the session interface on RF calls and calling `userd`, `messagesd` and `chatd` in place of the station socket and the shared stores |

The station socket goes away.  What it carries today (the conference,
the stores, forwarding, the terminal) is divided among the interfaces of
`userd`, `messagesd` and `chatd`.  So does the arrangement by which
stationd and every `ubbnode` have the same SQLite files open, since each
store then has one process that owns it.

## The order of work

The control interface is a design of its own, approved on its own
([control-socket](../packetd/design/control-socket.md)), and it is the
first step of "stationd configures packetd".

The moves are not made a crate at a time with a build after each.  Once
the work now in flight has landed and the tree is quiet, everything that
can move is moved in one pass.  The workspace is then made to compile,
then to pass its tests, and then to work in the live tests.  Changes are
gathered into batches before a build or a test run, so that the cost of
those long runs is spread over many changes (the owner, 24 December).

"Move" means the files move and the imports change.  The behavior does
not change, and stationd depends on the new crate and runs the code in
its own process as it does today.  Each such crate gets its `main` when
the service or handler around it is built.  What can move this way is
what does not refer to the parts of stationd the design changes.  These
are the references between stationd's modules today, with lines counted
without tests:

| Module | Lines | Refers to these modules of stationd | Moves as it is to |
|---|---|---|---|
| `telnet` | 590 | none | The crate `telnet` |
| `rfc822`, `wire`, `bid` | 370, 55, 13 | none | The Internet library |
| `imap`, `nntp`, `pop3`, `smtp` | 2,860, 2,800, 990, 1,400 | `rfc822`, `wire`, `bid` | The crates `imap`, `nntp`, `pop3` and `smtp`, on the Internet library |
| `files`, `ftp`, `sftp` | 360, 450, 420 | `files` refers to `rfc822` | The crates `ftp` and `sftp`, with `files` shared in the Internet library |
| `finger` | 280 | `table` | Its crate, once `table` has an owner |
| `isp`, `relay` | 2,150, 720 | none | Crates of their own |
| `hub`, `backlog`, `chat`, `convers` | 610, 180, 1,890, 1,070 | `chat` and `convers` refer to `hub` and `backlog` | `chatd`, with `urf::chat` and `urf::convers` |
| `urf::tty` | 1,180 | no other module of `urf` | `urf-term` |
| `urf::serve`, `urf::tls` | 300, 290 | `tls` refers to `urf::config` | The Internet library |

`rhp` (and the route to it in `http`) and `upnp` are deleted in the same
pass.

What does not move as it is, because it is what the design changes:
`session`, `router`, `internet` and `ttylink` (the session daemon and
its relay); `http`, which refers to `session` and `chat`; `mail`,
`forward` and `services`, which refer to each other; and `urf::mail`,
`urf::store` and `urf::identity`, which refer to one another and are
divided among `userd` and `messagesd`.  They refer to `urf::config` too,
which becomes a crate of its own.

## Other changes to the tree

These came out of the survey and do not depend on the division above.
The owner settled each of them on 24 December.

**The documents stay in `docs/`.**  Nothing moves out of it.  Each
program has its directory there, with `design/` and `formal/` beneath
it, as the others have now.  When the code of a subject moves to its
service, the documents about it move to that service's directory under
`docs/`: `docs/chatd/`, `docs/messagesd/`, `docs/userd/`.  So the
documents under `docs/ubbnode` and `docs/stationd` that describe mail,
chat, CONVERS and the terminal follow the code, and "where is CONVERS"
has one answer.  The records of past decisions and the finished plans,
which name programs that no longer exist, go to `docs/Archive/`.

**Defects are filed by subject in the tracker.**  A parent or a label
for each service sends work to the right files.

**The tests that start other programs go in a package of their own, as
Omicron's do.**  One package, `interop`, has every test that starts
LinBPQ, JNOS2, Direwolf, the Linux guest, a libax25 program or a daemon
of ours as a child process, with a module for each peer.

Omicron has two such packages, `omicron-live-tests` and
`end-to-end-tests`.  Both are ordinary members of its workspace.  Its
`.config/nextest.toml` keeps them out of an ordinary run with the
default profile's `default-filter`, which is
`all() - package(omicron-live-tests) - package(end-to-end-tests)`.  A
second profile, `live-tests`, has a `default-filter` that selects the
one package, and puts its tests in a group that runs them one at a time.

Here the default profile's filter leaves out `package(interop)`, a
profile named `interop` selects it, and `tools/interop.sh` runs nextest
with that profile.  The tests are no longer marked `#[ignore]`, which is
then left for a test that needs a GPU or is known to fail.  What remains
in a crate's own tests is fast by construction.  The filter chooses what
runs and not what is built, so a `cargo nextest run` over the whole
workspace still compiles the package.  That is wanted: a change that
breaks a live test's build is found by an ordinary run, without waiting
for the live tests (the owner, 24 December).  A run that names its
crates with `-p`, as the checks before a commit do, does not compile
it.  The cost is moving
about 200 tests and their helpers, most of which are in `testkit`
already, and re-keying the nextest groups in `.config/nextest.toml`.

**`urf` is divided by subject.**  Each definition is in the module of
its subject, and what `urf` has for a protocol is one module.
`urf::netrom` has the alias, with the codec for NET/ROM's headers and
NODES broadcasts in its submodule `codec` and the packet.v1 forms in
`wire`.  The two are not joined with the types into one namespace,
because each has names, such as `Frame` and `Error`, that another has
too.  The modules that belong to mail, APRS and login leave `urf` with
those subjects.  The client of aprsd and the types of an APRS packet are
in `aprsd-client`, at `aprsd/client`.  A position stays in `urf`, as
`urf::geo`, because the station's configuration has one.

A station's address is `urf::station::Id`, and a type that every program
names, such as `Callsign`, may be exported from the top of the crate as
`urf::Callsign`.  The client of the station socket is `urf::stationd`,
as the attachment to packetd is `urf::packetd`.

**Each helper that tests share is beside the code it stands in for.**
This is about what other crates' tests build on, and not about `urf`'s
own tests, which stay beside the code they test.  A shared type or
interface in `urf` has a module `testing` beside it, behind the feature
`test-util`: `station` has the values that tests start from, `circuit`
has a circuit that reads what the test sends it, `packetd` has an
attachment that answers as the test chooses, and `stationd` serves a
station socket in the test.  The
`testing` modules of the types also hold their `Arbitrary`
implementations, which could not be in another crate, because proptest
owns the trait and only the crate that owns `station::Id` may implement
it.  `urf-config` has a module `testing` in the same way, with the
station configurations that tests start from, and `message` in
`urf-mail` has one with messages.  `packet::double`, which four crates'
tests attach to, stands in for packetd itself.  A service's own test
helpers are in the service's crate, and what only live tests need, such
as running a test in a network namespace of its own, is in `testkit`.

A helper that runs a program's code in the test is in `testkit` too when
the crate it would stand beside is not that program's.  A server's test
needs the real messagesd and userd, and starts the server's program as
stationd would.  Were that helper in `internet-utils`, a library would
depend on two programs, even if only for a feature, and so would every
program that uses the library.  `testkit` may depend on programs because
only tests use it.  These helpers are behind its feature `services`, so
that packetd's tests, which use only the rest of `testkit`, do not build
the services.  A crate's own unit tests can use such a helper only where
none of that crate's types are in its interface, because cargo builds the
crate a second time as `testkit`'s dependency and the two copies' types
differ.  A test that needs more than that is an integration test, in the
crate's `tests/`.

**The baselines are cleared for the move.**  The check scripts name code
by path, so every move has to be repeated in their manifests, and for
the baselines that would be a rebaseline each time.  The metrics,
coverage, complexity and mutation baselines are therefore cleared before
the pass.  Code is moved and cleaned up as far as it can be without
regard to them, and they are taken again once the tree builds, passes
its tests and works in the live tests.  The manifests that name a
property, a model or a harness (`tools/proptests.json` and those of
loom, Kani and fuzzing) are not baselines, and are edited to follow each
move.

## Decisions

The owner answered the nine points this document left open, and the
proposals under "Other changes to the tree", in notes written into it on
24 December.  The answers are in the text above, and none of the points
is still open.

| Point | Decision |
|---|---|
| How the connection for an RF call reaches the handler | It is handed to the handler as a descriptor ("How a handler takes over an RF call") |
| The discipline library | `urf-term`.  No C interface for now; such a program uses `term` or a pseudo-terminal.  A front end tells the program it starts about the far end in an environment variable |
| The forward program | `rfmsgsfwd` |
| RHP and UPnP | Both are removed, and can be brought back later |
| Records and finished plans among the documents | `docs/Archive/` |
| Tests that start other programs | A package of their own, kept out of the default run as Omicron does it; the tests that start our own daemons go with them |
| The shared types' names | As they are now, moved to where they belong: `urf::station::Id`, `urf::Callsign` |
| The helpers that tests share | Each is in a `testing` module beside the code it stands in for; a service's own are in its crate, and what only live tests need is in `testkit`.  So are the helpers that run messagesd and userd for another crate's tests (the owner, 25 December) |
| The station's configuration | One crate, `urf-config`, and all of it leaves `urf` (the owner, 25 December) |
| The types of mail | All of `urf::mail` leaves `urf` (the owner, 25 December) |
| The order of the moves | Once the tree is quiet, move everything that can move in one pass; then make it compile, pass its tests, and work in the live tests |
| Documents | Stay in `docs/` |
| Defects by subject in the tracker | Approved |
| Baselines | Cleared before the moves and taken again when the tree works |

## Appendix: the tree as it is

A survey of `main` at `4d225210` (2026-12-23), set against
[layering.md](layering.md).

### The workspace as it is

Lines are of Rust under `src/`, tests included, with the lines under
`tests/` after the plus sign.

| Crate | Path | Lines | What is in it |
|---|---|---|---|
| `urf` | `urf` | 77,200 | The shared library; see below |
| `urf-protocol` | `urf/protocol` | 560 | AX.25 and NET/ROM frame terms with no codec |
| `packet-api`, `station-api`, `modem-api`, `aprs-api`, `weather-api` | `api/*` | 44 + 613 | The generated gRPC interfaces |
| `packetd` | `packetd` | 58,300 + 9,500 | The packet daemon, and the programs `ipmodemd`, `ether` and `packetctl` |
| `urf-call` | `call` | 3,900 | The terminal program that places a call for a person |
| `protocol` | `packetd/protocol` | 40,200 | The state machines, NET/ROM routing, and the ARNGLL link codec |
| `stationd` | `stationd` | 37,800 + 3,300 | The station daemon |
| `ubbnode` | `ubbnode` | 17,300 + 300 | The per-session program |
| `lsockemud` | `lsockemud` | 27,900 + 4,000 | Linux's sockets served through packetd |
| `librax25`, `rax25-wire` | `librax25`, `librax25/wire` | 6,500 + 4,600 | The C library and its messages |
| `ipgated` | `ipgated` | 11,400 + 900 | IP over packet.v1 |
| `aprsd` | `aprsd` | 6,400 + 200 | APRS |
| `kissemud` | `kissemud` | 3,100 + 400 | The TNC emulator |
| `timberwolf`, `twmodem`, `twl2`, `twaudio`, `twgpu` | `timberwolf/*` | 27,900 + 2,300 | The modem |
| `testutil` | `timberwolf/testutil` | 3,000 + 1,700 | The modem's test and measurement programs |
| `testkit` | `testkit` | 2,100 | What the live tests share |

The whole is about 350,000 lines.

### Where one subsystem's code is

Each row is one thing a user of the station would name.  The numbers are
lines.

| Subsystem | In `urf` | In stationd | In ubbnode | Elsewhere |
|---|---|---|---|---|
| CONVERS | `convers` 500 (wire format) | `convers` 1,450 (the conference) | `session/mode/convers` 600 (the session's side) | |
| Chat | `chat` 990 (wire format) | `chat` 3,450, `hub` 800, `backlog` 180 | `session/mode/chat` 690 | |
| Mail, BBS and forwarding | `mail` 15,800 (FBB, B1/B2, ABTP, DIDADIT, filters, delivery, the BBS), `store` 7,200 | `mail` 4,800, `forward` 2,300, `isp` 1,800, SMTP, POP3, IMAP, NNTP 5,100 | `bbs` 2,900 | |
| White Pages | `store/wp` 440 | within `mail` | within `bbs` | |
| APRS | `aprs` 560 (the client), `types/aprs` 370 | | `node/service_commands` 490 (the command) | `aprsd` 6,400 |
| The terminal | `tty` 2,850 | `session` 2,050, `telnet` 590, `ttylink` 570 | | |
| The monitor | `monitor` 990 | | | `packetd/src/monitor` 400, `lsockemud/src/monitor.rs` 140 |
| Configuration | `config` 8,600 (the station's), `kdl` 1,070 | `services` 370 | | `packetd/src/config` 3,300, and one module each in aprsd, kissemud and ipgated |

Part of this spread is the design, not an accident.  stationd has what
every session shares (the conference, the chat links, the stores), ubbnode
is the one session's side of it, and what both must agree on is in `urf`
because neither program may depend on the other
([session-manager](../stationd/design/session-manager.md)).  A three-way
split of CONVERS is therefore right in itself.  What is wrong is that
nothing says so in one place: the code has no shared name across the
three crates, the documents are under one of them, and the issue tracker
files the defects by program.

### What stationd does

These are lines of Rust under `stationd/src` at `e75cd48e`, tests
included, grouped by the job they do.

| Job | Modules | Lines | Share |
|---|---|---|---|
| The session daemon: it attaches to packetd, takes each incoming call, picks the service by the address called, starts ubbnode on a TTY, serves telnet and talk, and serves the station socket that its children call back on | `session`, `hub`, `router`, `services`, `internet`, `telnet`, `ttylink`, `table`, `backlog`, `servers`, `main` | 6,900 | 17% |
| BBS mail: which partner a message goes to, when a message expires, the forward timer and the task that owns the queue, outgoing forward sessions, R: lines, white pages, beacons, the Winlink relay, the ISP gateway | `mail`, `forward`, `relay`, `isp`, `rfc822`, `bid` | 10,500 | 26% |
| The Internet's ways into the message store | `imap`, `nntp`, `smtp`, `pop3`, `ftp`, `sftp`, `finger`, `files`, `wire` | 8,700 | 21% |
| The web pages (status, administration, webmail), RHP and UPnP | `http`, `rhp`, `upnp` | 8,500 | 21% |
| The chat and CONVERS servers and their link tasks | `chat`, `convers` | 5,350 | 13% |

One sixth of stationd is the session daemon that
[session-daemon](../Archive/session-daemon.md) describes.  The
rest is the BBS, the Internet's ways into it, the web pages, and the chat
and conference servers.

### Where the BBS is

The BBS is in four places.

| Place | Lines | What is there |
|---|---|---|
| `ubbnode/src/bbs` | 2,900 | The interactive commands |
| `urf::mail` | 15,900 | FBB, ABTP, DIDADIT, the forward session's state machine, filters, the BBS controller that ubbnode's commands and stationd's webmail both call, and the `Handle` to the forward task |
| `urf::store` | 7,300 | The stores, nearly all of them mail's: messages, hierarchical addresses, white pages and profiles.  The heard list and the 600 lines that every store is built on are the rest |
| `stationd/src/mail`, `stationd/src/forward` | 7,300 | Routing, expiry, scheduling, R: lines, white-page messages, and the forward task |

stationd has routing and expiry because it is the only process that
outlives a session; ubbnode is one process for one session.  That
settles which process owns the forward queue and its timer.  It does not
settle where the BBS's rules are written, and today they are written in
the daemon: which partner a message goes to (`mail/routing`), when a
message expires (`mail/housekeeping`), what an R: line says
(`mail/r_line`).  The plainest sign is `mail::forward::Handle`.  The
interface is in the library, and the task that answers it is in stationd.

Three of the library's modules have one user and are not shared at all.
`serve` and `tls` are named by stationd alone, in 14 and 6 files, and
DIDADIT by ubbnode alone.

### What is in `urf`

layering.md says `urf` "knows nothing of any one program".  That is true
to the letter, because each module below is used by two programs.  In effect
it does not: these modules are the station, and the two programs are
stationd and the program it runs.

| Used by | Modules of `urf` | Lines |
|---|---|---|
| stationd and ubbnode only | `mail`, `config`, `store`, `tty`, `station`, `chat`, `convers`, `identity`, `auth`, `packetd` (the station's attachment), `serve`, `tls` | about 40,000 |
| stationd, ubbnode and aprsd | `aprs` | 560 |
| Every program | `types`, `codec`, `wire`, `packet`, `transport`, `circuit`, `session`, `monitor`, `kdl`, `dial`, `listen`, `retry`, `telemetry`, `shutdown`, `port_file` | about 35,000 |

The other programs keep the station's part out of their builds with
`urf`'s features.  The features do the work that a crate boundary would
do, and nothing but convention keeps a station module from being used by
packetd.

`urf::config` is the plainest case.  It is "the station configuration",
8,600 lines, and it is in the library that packetd, ipgated and kissemud
also build against, each of which has a configuration of its own
elsewhere.

### What is in `urf::types`

`urf` is divided first by kind of code: `types` for the definitions,
`codec` for reading and writing them, `wire` for their packet.v1 forms.
NET/ROM is therefore `urf::types::netrom`, `urf::codec::netrom` and
`urf::wire::netrom`, and the same is true of AX.25, ROSE and ARNGLL.
`types` itself is what was left when nothing else claimed a definition.
Lines include tests.

| Module of `urf::types` | Lines | What it defines | Who uses it | Where it belongs |
|---|---|---|---|---|
| `station`, `port` | 909, 563 | `Callsign`, `Ssid`, `Id`, `Pattern`; a port's `Name` and `Num` | Every program | Shared, under a name that says what they are.  `urf::station` is today the client of the station socket |
| `netrom`, `rose`, `arngll` | 483, 552, 1,483 | The alias and route quality; the X.121 address; the ARNGLL address and protocols | packetd, lsockemud, ipgated, stationd, ubbnode | One module for each protocol, with its codec and its packet.v1 forms |
| `ip`, `arp` | 24, 52 | IP and ARP over AX.25 | ipgated, `urf::codec`, the monitor | With their codec |
| `ax25` | 123 | The monitored `Frame` and its `Hop` | packetd, lsockemud, kissemud, `urf::wire`, the monitor | `urf::monitor` |
| `circuit` | 136 | `Received`, `Close`, `Reason`, `Reset`, `Loss` | stationd, ubbnode, `urf::circuit`, `urf::packetd`, `urf::mail` | `urf::circuit` |
| `message`, `ha`, `wp`, `user`, `fwd_history`, `abtp`, `email` | 1,339, 420, 258, 178, 85, 112, 90 | BBS messages, hierarchical addresses, White Pages entries, user profiles, forwarding history, ABTP keys, e-mail addresses | stationd, ubbnode, `urf::mail`, `urf::store`, `urf::config` | `urf::mail` |
| `mheard` | 115 | Entries of the heard list | stationd, ubbnode, `urf::store` | `urf::stationd::heard`, with the request for the list; the store that keeps it is stationd's |
| `aprs`, `geo` | 693, 60 | APRS stations and their wire text; positions | aprsd, stationd, `urf::aprs` | `aprsd-client`, and a position in `urf::geo` |
| `crypto` | 327 | SRP | `urf::identity`, `urf::mail`, stationd, ubbnode | `urf::auth` |
| `time`, `duration` | 105, 54 | The injected `Clock` and the timestamp formats; elapsed time as text | stationd, ubbnode, aprsd, `urf::wire` | Shared, under a name that says what they are |

`circuit` shows how a definition came to be here.  When it was written
the packet client and the in-memory circuit delivered the same
`Received`, and kissemud and ipgated build `urf` with the packet client
but without the `circuit` feature, so the type was put where both could
reach it.  The packet client has had a `Received` of its own since the
session interface was redesigned.  Every user of `types::circuit` today
also builds `urf::circuit`, and nothing keeps the type out of it.

One of these moves meets a feature.  `urf::monitor` is built only with
`full`, and packetd and kissemud, which use the monitored frame, build
without it.  The frame type would have to be built
unconditionally and the rest of the module stay behind the feature, or
the feature go.

### Where test support is

Three things in `urf` exist for tests, all behind the feature
`test-util`:

- `urf::test_util` (870 lines): a test station's configuration, a seeded
  identity, stored messages, a station socket served in the test, and
  fakes of the conference and of calls.  40 files of stationd use it, 22
  of ubbnode, and 31 of `urf`'s own unit tests, in `mail`, `store` and
  `identity`.
- `urf::packet::double` (1,720 lines): a packetd for tests to attach to,
  used by `urf`, ipgated, lsockemud and stationd.
- A `testing` module beside each of `types::station`, `netrom`, `rose`
  and `ax25`, with fixed values (`id("N7LEM-1")`) and the proptest
  `Arbitrary` implementations.

`testkit` is a crate already.  It starts and watches other programs for
the live tests and depends on `urf` only for the port file.

### Where the documents are

A design document should be found in the directory under `docs/` of the
program that has the code it governs.  Today:

| Directory | Its documents are about code that is in |
|---|---|
| `docs/chatd/design` (5), `docs/chatd/formal` (17) | **chatd:** `conferences.md`, `convers.md`, `chat-link-model.md`, `chat-link-tasks.md`, `chat-link-told.md` and the `chat_links` models |
| `docs/messagesd/design` (6) | **messagesd:** `messages.md`, `mail-routing.md`, `mail-filters.md`, `r-lines.md`, `sequences.md`, `forward-session.md` |
| `docs/userd/design` (3) | **userd:** `users.md`, `sessions.md`, `white-pages.md` |
| `docs/webd/design` (2) | **webd:** `webd.md`, `http-terminal.md` |
| `docs/ubbnode/design` (6) | **ubbnode:** `bbs-mvc.md`, `command-definitions.md`, `composable-commands.md`, `connect-commands.md`, `rf-calls.md`, `session-modes.md` |
| `docs/forward/design` (2), `docs/forward/formal` (14) | **`urf-forward` and the programs that use it:** `fbb-forward-model.md`, `abtp-wiring.md` and the `fbb_forward` models |
| `docs/stationd/design` (6) | **stationd:** `session-manager.md`, `handlers.md`, `supervision.md`, `install-layout.md`, `keyboard-to-keyboard.md`, `scope.md` |
| `docs/urf/design` (3) | **`urf` and `urf-term`:** `tty.md`, `monitor.md`, `session-wiring.md` |
| `docs/config/design` (3) | **`urf-config`:** `config-schema.md`, `config-isomorphism.md`, `services-config.md` |
| `docs/mail/design` (1) | **`urf-mail`:** `email-address.md` |
| `docs/timberwolf/design` (15) | Four of them describe scripts in `tools/` as they apply to the modem (`metrics-check.md`, `decode-check.md`, `coverage-check.md`, `fuzz-check.md`) |
| `docs/design` (8) | `layering.md`, `code-organization.md`, `bbs-controller.md`, `message-areas.md`, `tools.md`, `quality-gates.md`, `quality-sweeps.md`, `linux-ax25-errata.md` |
| `docs/lsockemud/design` (2) | lsockemud and librax25 together |
| `docs/aprsd/design`, `docs/ipgated/design`, `docs/rfmsgsfwd/design`, `docs/term/design` (1 each) | The program each is named for |
| none | kissemud and testkit have no design directory |

Seven documents that were under `docs/stationd/design` are records, and
they name programs and projects that no longer exist, against the rule
that documents describe what exists now: `extraction.md` and
`salvage-audit.md` (the move out of an earlier project),
`aprs-placement.md`, `tnc-emu-placement.md` and `service-daemons.md`
(where APRS and the TNC emulator should live, with the daemons' old
names), `session-daemon.md` (which says of itself that it is a record),
and `onair-audit.md`.  `maker-decomposition.md`, from
`docs/ubbnode/design`, is a finished plan, and `docs/timberwolf/design`
had two more (`audio-crate.md`, a design that was not built, and
`dcd-streaming-plan.md`).  All ten are now in `docs/Archive/`, with
`reserved-addresses.md`, the record of how the station came to hold
addresses for other programs.

### Things that disagree with the tree

- **The check scripts name code by path.**  `tools/proptests.json`, the
  coverage, metrics and mutation baselines, and the loom, Kani and fuzz
  manifests are keyed by file or by function within a file.  Renaming or
  moving anything means editing them, and for the baselines that is a
  rebaseline, which only the owner approves.  An agent fixing timberwolf
  today had to edit `tools/proptests.json` for that reason.

### Where the tests are

Counted on `main` at `285ecdba`.  A test that starts another program is
an ordinary `#[test]` in the `tests/` directory of the crate it
exercises, marked `#[ignore]` with a reason that refers to
`tools/interop.sh`.  That script is the only thing that runs them, with
nextest's `--run-ignored only`.

| Directory | Tests | Ignored | What the ignored ones start |
|---|---|---|---|
| `packetd/tests` | 117 | 79 | LinBPQ, JNOS2, Direwolf, the Linux guest, several packetd |
| `lsockemud/tests` | 82 | 80 | libax25, ax25-tools, ax25-apps and FPAC programs, built on the spot |
| `stationd/tests` | 51 | 22 | packetd, LinBPQ |
| `ipgated/tests` | 21 | 21 | LinBPQ, JNOS2, TUN devices in a network namespace |

Three things follow.  Every ordinary test run compiles and links these
test programs although it runs none of their ignored tests.  `#[ignore]`
means three different things in the tree (needs another program, needs a
GPU, known to fail), and `interop.sh` keeps lists to tell them apart.
And the tests in those directories that are not ignored still run by
default, some of them starting daemons of ours as child processes; the
nextest configuration limits how many run at once because they contend
for ports.
