# Services: how stationd starts them and how a program finds them

[code-organization](../../design/code-organization.md) divides the work
of a station among programs.  Some of them keep running for as long as
the station does and are called services.  Others are started for one
call or one connection.  This document describes what stationd does to
make those programs into one station: how a program that stationd
started finds the services it needs.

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
