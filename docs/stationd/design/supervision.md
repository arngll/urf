# The programs stationd keeps running, and how a program finds a service

[code-organization](../../design/code-organization.md) divides the work
of a station among programs.  Some of them keep running for as long as
the station does.  Others are started for one call or one connection;
those that serve an Internet connection are described in
[handlers](handlers.md).  This document describes what
stationd does to make those programs into one station: how it starts the
ones that keep running, restarts them and stops them, what it gives each
one, and how a program that it started finds the services it needs.

The programs that keep running are of two kinds.  The services belong to
stationd: they serve only programs of the station, take their
configuration from stationd, and cannot run without it.  They are
`userd` ([users](../../userd/design/users.md),
[sessions](../../userd/design/sessions.md)), `messagesd`
([messages](../../messagesd/design/messages.md)), `chatd`
([conferences](../../chatd/design/conferences.md)) and `webd`
([webd](../../webd/design/webd.md)), in that order.  `chatd` is run only
if the station's configuration has a chat or CONVERS conference, and
`webd` only if it has a `services.http` block.  `lsockemud`
([linux-sockets](../../lsockemud/design/linux-sockets.md)) is run if the
configuration has an `lsockemud` stanza.  It too takes its configuration
from stationd and does not run without it, but it serves programs that
know nothing of the station, on a socket that it binds itself, and it is
a client of packetd.

The other kind can run without stationd, and each has a configuration of
its own: the modem, `ipmodemd`, packetd, and the programs that are
clients of packetd, which are `aprsd`, `ipgated` and `kissemud`.
stationd starts those that the `programs` section of its configuration
names ([config](../config.md)), so starting stationd starts the whole
station.  One that the section does not name is not started, not watched
and not stopped.  A station whose packetd is run by something else
leaves packetd out of the section and names its sockets under `tnc` as
every station does.

## What a program with its own configuration is given

stationd starts such a program as an operator would, with the arguments
that the configuration gives.  It inherits no socket from stationd and
its standard input is empty.  Its standard output and standard error are
stationd's, so the whole station logs in one place, but its logging is
set by its own arguments and configuration and by the environment
stationd was started in, not by stationd's `telemetry` section.  These
programs were not made to read the station's file, because an operator
also runs them alone, as a digipeater runs packetd without stationd.
The cost is that the paths of packetd's sockets are written twice, in
packetd's configuration and under `tnc` in the station's.

## What a service is given

A service begins with everything it needs to serve, so that nothing
depends on which program happened to start first.

- **Descriptor 3 is a connection to stationd**, the station socket
  ([session-manager](session-manager.md) 4.4).  On it a service can ask
  for the address of another service (`Lookup`) and for when the station
  started (`Station`).
- **Descriptor 4 is the service's listening socket.**  The service
  accepts connections on it and does not bind an address for itself.
  `chatd` also publishes, on a second socket that it does bind.
- **Descriptor 5 is a socket on which stationd passes it connections**,
  if the service is one that takes them ("Passing a connection to a
  running service", below).  `chatd` is, for the calls of the nodes it
  is linked to, and so is `webd`, for every connection to an address of
  `services.http`.
- **Standard input is the service's own block of the station's
  configuration**, as KDL text, and then end of file.  A service that
  needs no more than its block does not open the configuration file, so
  it cannot read a different version of it than stationd did.
- **Standard output and standard error are stationd's**, so a service
  logs where stationd does.  Logging is set up before a service has any
  configuration, so its settings are in the environment, in the variables
  that `urf::telemetry` reads.
- **`URF_CONFIG` is the path of the station's configuration**, for a
  service whose work needs all of it and not one block, which is
  `webd`.  Its `ServiceProgram` says so.  For any other service the
  variable is not set.

A variable whose name begins with `URF_` says something about the one
program it was set for.  If stationd was itself started with such a
variable, it does not pass it on to a service, to lsockemud, to a
program with its own configuration or to a handler.
`stationd_session::command` makes the command for all of them, and for the
`rfmsgsfwd` that `messagesd` starts.  Nor is it passed
on to the program of a session, which `stationd_session::session` starts.
Both begin with `stationd_session::programs::command`, which removes these
variables.

lsockemud is given descriptor 3, its block and its logging, and no other
descriptor.  Its service socket is of a kind that carries messages, at a
path that programs outside the station know, so it binds that socket
itself.  It asks `Lookup` for packetd's client socket, as `ubbnode` does.
stationd writes the path of packetd's control socket, from `tnc`, into
the block as `control`, as it writes the station's address into
`chatd`'s.  `Lookup` does not give that path, because a program that
connects there can reconfigure packetd.

Every service does the same things with these, and `urf::service` does
them.  `Service::started` takes the first two descriptors, reads the
block and sets up logging and the signal handlers.  `Service::passed`
takes the third.  `Service::serve` serves a tonic router on the
listening socket until the service is told to stop.  A service's `main`
is these calls and whatever is particular to the service in between.
`Program::started` and `Program::told_to_stop` are the same for
lsockemud, which has no listening socket from stationd.
`urf::service::Until` is the part of both that takes the station socket and
waits until the program is to stop.  `rfmsgsfwd` uses it directly, because
its block is in its environment, its standard input is empty, and its log
goes to standard error.  All three
descriptors are closed in any program that the service starts, as `webd`
starts `ubbnode` for a terminal.  The module is in `urf` and not in a
crate of its own because it consists of parts of `urf` (the station
socket, KDL, telemetry, signals and listening) and knows nothing of any
service.

A service stops for either of two reasons.  The first is SIGTERM, which
is how stationd asks.  The second is that its connection to stationd has
closed, which happens when stationd dies without asking.  Without the
second a service would outlive the stationd that started it, and the
next stationd would start another beside it.  An `rfmsgsfwd` stops for the
same two reasons, and the other end of its station socket is
`messagesd`'s.  When a service stops, for either reason, the requests
in progress have one second to finish.  A request that lasts as long as
a session, as `userd`'s do, is cut off when that second is over.
A service may have something to finish before that second begins, for which
it goes on serving (`Service::serve_and_finish`).  `messagesd` ends the
programs that forward.

## The services' sockets

Each service answers on a Unix-domain socket.  stationd binds and listens
on all of them before it starts any service, so a service that needs
another always finds a socket to connect to, whichever of the two starts
first.  A connection made before the other service accepts waits in the
socket's queue.

stationd keeps its own copy of each listening socket open for as long as
it will start the service again.  When a service dies its socket
therefore stays, and a program that connects while the service is being
restarted waits a little and is answered by the new process.  If each
service bound its own socket, the same program would be refused, and
every client would need to try again.  Once the station is stopping, a
service that ends is not started again, so stationd closes its copy too.
The requests that were waiting in the socket's queue then fail, and
later ones are refused at once, because no process will ever answer them.

The sockets are in one directory, which the configuration has to name
with `station.sockets`.  There is no default.  The one place that stationd
could work out for itself is the directory of the configuration file, and
on an installed station that usually belongs to root while stationd runs
as another user, who cannot make a socket in it.  stationd makes the
directory of the sockets for its own user alone, which is what
keeps other users of the host from calling a service.  The certificate
that stationd generates for a station with no certificate of its own is
written there too, before any service starts, and `chatd` binds the
socket on which it publishes in the same directory.  A socket file that an
earlier run left is replaced.  The databases' directory was not used,
because `station.storage` may be `":memory:"`, which names no directory.

Two configuration files may name the same directory, and a second
stationd that replaced the first's socket files would leave both
stations using one set of services.  stationd therefore locks the
directory before it replaces any file there or starts any program, and
holds the lock for as long as it runs.  A stationd that finds the
directory locked changes nothing in it and exits, saying that another
stationd is serving that directory.  The lock is an advisory lock on the
file `stationd.lock` in the directory.  The kernel releases it when
stationd ends, even if stationd is killed, so the file that stays behind
means nothing and need not be removed.  The programs that stationd starts
do not inherit the lock.  `stationd --check` starts nothing and does not
take it.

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

stationd's end is `supervisor::Passer`, which `Services::passer` gives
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

One supervisor, `stationd::supervisor`, runs both kinds, because what
it does with a program that has ended does not depend on what the
program was given.  It starts the programs in order and gives each a
task that waits for it to end.  Every program here is a daemon, and
stationd looks for a daemon beside its own program.  That is so for the
services, for `lsockemud`, and for a program that the configuration names
by a relative path.  The programs started for a connection, a session or a
call are found by another rule ([install-layout](install-layout.md)), so
stationd writes the helper directory into `messagesd`'s block as `libexec`,
and `messagesd` starts `rfmsgsfwd` from it.

A program starts after those it depends on.  The modem is first, then
`ipmodemd`, then packetd, which connects to both.  stationd then
configures packetd over its control socket and tells it to serve
clients.  The services come next, and after them the clients of packetd,
in the order listed above and with `lsockemud` last.  packetd has the
station's identity by then, and the address of each of lsockemud's
interfaces is in it.

stationd waits for packetd before it starts the services, but only for
five seconds.  A station whose packetd does not answer still has its
Internet side to serve, so stationd logs that there is no packet radio
yet, starts everything else, and keeps trying packetd.  The clients of
packetd are different, since they can do nothing without it: they are
started when packetd first serves clients, however long that takes, and
not at all if the station is stopped before then.

When a program ends, stationd logs its exit status and starts it again
after a delay.  The first delay is one second, and each failure doubles
it until it reaches a minute.  A program that has been up for a minute
has recovered, and the next delay is one second again.  A program that
cannot be started at all is treated as one that ended at once.  stationd
goes on without the program in the meantime, because most of what a
station does needs only some of its programs.

How a program ended does not change what happens next.  It has no
reason to exit while the station runs, so an exit with status 0 is as
much a failure as a crash.  The decision depends on two things: how long
the program was up, and whether the station is stopping.
`Restarts::after` is that decision, and it reads no clock and touches no
process.

A program that keeps failing is never given up on.  A limit on the
number of attempts would leave a station without it until someone
noticed, and one attempt a minute costs little.

Each program is in a process group of its own.  An interrupt typed at
the terminal that stationd runs in is then sent to stationd alone, and
the programs still stop in the order below.

A packetd that has just started knows nothing of the station: it has no
identity, no listeners and no started ports.  stationd's registration
with packetd ends when packetd does, and that, not the exit of a
process, is what makes stationd bring packetd up again.
`urf::packetd::Protocol` then takes the same steps as the first time:
it applies the identity, tells packetd to serve clients, registers, opens
every listener and starts the ports.  This works in the same way for a
packetd that stationd does not run.  The clients of packetd lose their
connections too.  One that exits because of it is started again like any
other program that ended.

## Stopping

People are connected to a station when it is stopped, some of them by
radio, where a far end that is not told goes on calling a station that
has gone.  SIGTERM and an interrupt therefore begin a shutdown in which
the callers are told, are given time to finish, and are then
disconnected, before any program is stopped.

From that moment stationd starts no program again.  One that ends during
the shutdown stays down, and so does one that had ended before the signal
and was waiting to be started again.  The clients of packetd are not
started if packetd has not served clients yet.

First stationd asks `userd` to tell every session one line, which says
that the station is shutting down and how long there is.  This is a
single request, and `userd` skips the sessions that have no terminal to
write to ([sessions](../../userd/design/sessions.md)).  stationd gives the
same line to the two ends of every TTY-Link conversation, which it relays
itself and which `userd` knows nothing of
([session-manager](session-manager.md), 4.8).  A caller of N7LEM reads, for
example, `*** N7LEM: the station is shutting down in 1m`.

Then the station takes nobody new.  stationd closes its Internet
listeners, among them the one whose connections it passes to `webd`, and
stops listening on packetd, so a call over the air is
refused as it is at an address where nobody listens.  It asks `userd` to
open no more sessions.  A caller who was already on the way in is told
`The station is shutting down.` and disconnected, and no program is
started for them.  TTY-Link answers a call the same way.  stationd asks
`messagesd` to call no more partners
([messages](../../messagesd/design/messages.md)), and stops its own
timers for forwarding and beacons.  The sessions that are open go on as before, and so do an
`rfmsgsfwd` that is running and the connections that `webd` already has.

stationd then waits until the last session and the last TTY-Link
conversation have ended, but no longer than the station's
`shutdown_grace` ([config](../config.md)), which is a minute unless the
configuration says otherwise and is counted from the moment of the signal.  `userd` says when the last session has gone, so
stationd does not ask repeatedly.  With a `shutdown_grace` of zero, or
with no session and no conversation open, there is no wait.

Last, stationd ends what is left, from the callers inward:

1. It sends SIGTERM to the programs it started for callers and to the
   handlers ([handlers](handlers.md)), and kills those that are still
   there after five seconds.  A handler has twelve,
   because `telnet` and `ssh` have to end the caller's program before
   they close the connection.  It stops `webd` at the same time, ahead
   of the other services, because the web terminals are callers too and
   the programs they run belong to `webd`.
2. It has `messagesd` end every `rfmsgsfwd` that still runs
   ([rfmsgsfwd](../../rfmsgsfwd/design/rfmsgsfwd.md)), finish the requests
   it is serving and take no more, so that the message store is at rest before its process is
   told to stop.
3. It has packetd disconnect every circuit and link in the ordinary way
   ([control-socket](../../packetd/design/control-socket.md)), so that
   each far end hears that the connection is over.  How long that may
   take is packetd's own configuration, and packetd tells stationd.
   stationd stops bringing packetd up first, so it does not take the end
   of its registration for a packetd that has restarted.  A packetd that
   something else runs is not asked to do this, because it would take no
   more calls until it was restarted, and it may have other clients.
   stationd's own circuits on it end with stationd's registration.
4. It stops the programs it started, in the reverse of the order they
   started in, so that a program outlives those that depend on it: the
   clients of packetd, the services that are left, packetd, `ipmodemd`
   and the modem.
   It sends SIGTERM to one, waits up to five seconds for it to exit,
   kills it if it has not, and then goes on to the one before.  packetd
   has disconnected its links by now, so the five seconds do not cut
   that short.  `messagesd` has ten seconds (`MESSAGESD_STOP`), because it
   may first have to end programs that have five.  A modem has 25 seconds (`MODEM_STOP` in
   `stationd/src/supervisor.rs`).  packetd has only handed the last
   frames to it, among them the disconnects that the far stations are
   waiting for, and the modem still has to wait for a clear channel and
   transmit them.  timberwolf exits within 20 seconds of the signal
   ([channel-access](../../timberwolf/design/channel-access.md)), and
   within a fraction of a second if it has nothing to send, so the longer
   limit delays the station only when there is something to wait for.  A
   modem that is killed while it transmits cuts its frame off, and one
   that keys the radio with a GPIO line may leave it keyed, depending on
   what the GPIO chip does with a line that nothing holds.

No step can keep the station from stopping.  Each request has a limit on
how long its answer may take, and a program that is not running, or does
not answer in time, is passed over with a line in the log.  A service
that is not running does not use up that limit: stationd has closed its
socket ("The services' sockets", above), so the request fails at once.
If `userd` does not answer there is no way to learn when the sessions
end, so stationd waits for the TTY-Link conversations alone.  A second
signal, before the grace period is over, ends it at once: stationd goes on to end what is
left, and that is done in full.

A signal that arrives while stationd is still starting is acted on at
once.  There are no callers yet, so stationd only has the packetd that it
started disconnect its links and then stops the programs that it has
started.  It does the same if starting fails.

`stationd::shutdown` does all of this.  `Step::after` decides which step
comes next from the last one, what came of it, and the time that is left.
It reads no clock and makes no request.  `Shutdown::run` makes the
requests, and is told how to end the callers' programs by the part of
stationd that runs them.

An outgoing forwarding session and a connection to one of the mail or
file protocols are not told of the shutdown, because a program is at the
other end.  The station does not wait for them, though they go on for as
long as it waits for others.

A stationd that is killed cannot do this.  The services and lsockemud
see their connection to stationd close and stop by themselves.  The
other programs have no such connection and keep running, so whatever
runs stationd has to stop them before it starts stationd again.  systemd
does so for the processes of a unit.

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
and in Rust (`urf::stationd::lookup::Service`): `userd`, `messagesd`,
`chatd`, `webd`, packetd's socket for its clients, and the sockets on
which stationd serves the heard list ([session-manager](session-manager.md)
4.3) and TTY-Link (4.8).  A misspelled name is therefore a compile error and not a failure
at run time.  When the station does not run the service that is asked
for, stationd refuses the request and the refusal says so.  A program
can tell that apart from a service that is running and does not answer.

A program asks through `urf::stationd::Socket::lookup`.  stationd's side
is `stationd_session::station_socket::Directory`, which is filled in once,
before any program is started, because a service's address does not
change while stationd runs.  A program that needs several services, or
serves station sockets of its own, asks for all of them with
`Directory::found_by`.
stationd's side of a service's station socket is
`stationd::station_socket`.

The alternative was to give each program the address of every service in
its environment.  Each program would then carry a list of everything any
program might need, and each new service would add a variable to all of
them.
