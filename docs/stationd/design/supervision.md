# Services: how stationd starts them and how a program finds them

[code-organization](../../design/code-organization.md) divides the work
of a station among programs.  Some of them keep running for as long as
the station does and are called services.  Others are started for one
call or one connection; those that serve an Internet connection are
described in [handlers](handlers.md).  This document describes what
stationd does to make those programs into one station: how it starts its
services, keeps them running and stops them, what it gives each one, and
how a program that it started finds the services it needs.  The services
it runs are `userd` ([users](../../userd/design/users.md),
[sessions](../../userd/design/sessions.md)), `messagesd`
([messages](../../messagesd/design/messages.md)) and `chatd`
([conferences](../../chatd/design/conferences.md)), in that order.
`chatd` is run only if the station's configuration has a chat or CONVERS
conference.

## What a service is given

A service begins with everything it needs to serve, so that nothing
depends on which program happened to start first.

- **Descriptor 3 is a connection to stationd**, the same station socket
  that a program serving a caller has
  ([session-manager](session-manager.md) 4.4).
- **Descriptor 4 is the service's listening socket.**  The service
  accepts connections on it and does not bind an address for itself.
  `chatd` also publishes, on a second socket that it does bind.
- **Descriptor 5 is a socket on which stationd passes it connections**,
  if the service is one that takes them ("Passing a connection to a
  running service", below).  `chatd` is, for the calls of the nodes it
  is linked to.
- **Standard input is the service's own block of the station's
  configuration**, as KDL text, and then end of file.  There is one
  configuration file and stationd is the only program that opens it for
  a service, so a service cannot read a different version of it than
  stationd did.
- **Standard output and standard error are stationd's**, so a service
  logs where stationd does.  Logging is set up before a service has any
  configuration, so its settings are in the environment, in the variables
  that `urf::telemetry` reads.

Every service does the same things with these, and `urf::service` does
them.  `Service::started` takes the first two descriptors, reads the
block and sets up logging and the signal handlers.  `Service::passed`
takes the third.  `Service::serve` serves a
tonic router on the listening socket until the service is told to stop.
A service's `main` is these calls and whatever is particular to the
service in between.  The module is in `urf` and not in a crate of its
own because it consists of parts of `urf` (the station socket, KDL,
telemetry, signals and listening) and knows nothing of any service.

A service stops for either of two reasons.  The first is SIGTERM, which
is how stationd asks.  The second is that its connection to stationd has
closed, which happens when stationd dies without asking.  Without the
second a service would outlive the stationd that started it, and the
next stationd would start another beside it.  In both cases the requests
in progress have one second to finish.  A request that lasts as long as
a session, as `userd`'s do, is cut off when that second is over.

## The services' sockets

Each service answers on a Unix-domain socket.  stationd binds and listens
on all of them before it starts any service, so a service that needs
another always finds a socket to connect to, whichever of the two starts
first.  A connection made before the other service accepts waits in the
socket's queue.

stationd keeps its own copy of each listening socket open for as long as
it runs.  When a service dies its socket therefore stays, and a program
that connects while the service is being restarted waits a little and is
answered by the new process.  If each service bound its own socket, the
same program would be refused, and every client would need to try again.

The sockets are in one directory, named by `station.sockets` in the
configuration.  Its default is `sockets` beside the configuration file.
stationd makes the directory for its own user alone, which is what keeps
other users of the host from calling a service.  A socket file that an
earlier run left is replaced.  The databases' directory was not used,
because `station.storage` may be `":memory:"`, which names no directory.

## Passing a connection to a running service

stationd listens for the station, so some connections reach stationd
that a service is to serve.  A program that is started for one
connection inherits it.  A service is already running when the
connection arrives, so the open descriptor has to be sent to it, which
is what `SCM_RIGHTS` on a Unix-domain socket does.

A service that takes descriptors is therefore started with one more
socket, on descriptor 5, and stationd keeps the other end.  For each
connection stationd writes a record of eight bytes, which is a number,
and the descriptor goes with it.  The number says what the connection is
for, and what each number means is between stationd and that service.
Everything else that the service needs to know it learns from the
connection.  The record is the one that packetd and its clients use to
pass a connection (`urf::handover`).  Nothing is sent back.

`urf::service::passing` has the two ends.  The service's end,
`Passed::next`, waits for the next record and its descriptor.  A record
that comes with no descriptor is logged and skipped, since there is
nothing to serve, and the record after it is read as usual.

stationd's end is `supervisor::Passer`, which `Supervisor::passer` gives
for a service that takes descriptors.  It stays good when the service is
restarted, because the supervisor makes a new pair of sockets each time
it starts the program and the `Passer` uses the newest.  While the
program is not running there is no socket and passing fails at once.
Connections are not kept for the next process, as they are in the
listening socket's queue, because a caller whose call is ringing should
be turned away and not left to wait for a service that may not come
back.  Passing also fails if the service has stopped reading and the
socket is full, so stationd never waits for a service here.

Once a record has been written, stationd has no more to do with the
connection.  If the service dies before it reads the record, the kernel
closes the descriptor with the socket, and the far end sees its
connection close.

## Starting and restarting

`stationd::supervisor` starts the services in order and gives each a task
that waits for it to end.  stationd looks for a service's program beside
its own, as it does for `ubbnode`.

When a service ends, stationd logs its exit status and starts it again
after a delay.  The first delay is one second, and each failure doubles
it until it reaches a minute.  A service that has been up for a minute
has recovered, and the next delay is one second again.  A program that
cannot be started at all is treated as one that ended at once.  stationd
goes on without the service in the meantime, because most of what a
station does needs only some of its services.

How a service ended does not change what happens next.  A service has no
reason to exit while the station runs, so an exit with status 0 is as
much a failure as a crash.  The decision depends on two things: how long
the service was up, and whether the station is stopping.
`Restarts::after` is that decision, and it reads no clock and touches no
process.

A service that keeps failing is never given up on.  A limit on the
number of attempts would leave a station without a service until someone
noticed, and one attempt a minute costs little.

A service is in a process group of its own.  An interrupt typed at the
terminal that stationd runs in is then sent to stationd alone, and the
services still stop in the order below.

## Stopping

When stationd has stopped everything else it stops the services, in the
reverse of the order they started in, so that a service outlives those
that call it.  It sends SIGTERM to one, waits up to five seconds for it
to exit, kills it if it has not, and then goes on to the one before.

## Finding a service

A program that serves a caller needs some of the services and does not
know in advance which.  `ubbnode` asks who is connected only when the
caller types `USERS`.  Such a program has to learn where each service's
socket is.

Every program that stationd starts inherits a connection to stationd,
the station socket, on descriptor 3
([session-manager](session-manager.md) 4.4).  The station socket has a
service named `Lookup` with one request, `Find`.  The request names a
service, and the reply is the address of that service's socket.  The
program then connects to that address and calls the service directly, so
stationd carries none of the traffic between them.

The services that can be asked for are an enumeration, in the interface
and in Rust (`urf::station::lookup::Service`): `userd`, `messagesd`,
`chatd` and packetd's socket for its clients.  A misspelled name is
therefore a compile error and not a failure at run time.  When the
station does not run the service that is asked for, stationd refuses the
request and the refusal says so.  A program can tell that apart from a
service that is running and does not answer.

A program asks through `urf::station::Socket::lookup`.  stationd's side
is `stationd::lookup::Directory`, which is filled in once, before any
program is started, because a service's address does not change while
stationd runs.

The alternative was to give each program the address of every service in
its environment.  Each program would then carry a list of everything any
program might need, and each new service would add a variable to all of
them.
