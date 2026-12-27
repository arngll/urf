# userd: who is connected

`userd` keeps the station's users, whom [users](users.md) describes, and
the sessions of those who are connected, described here.

A station serves many callers at once, and several programs need to know
who they are.  The node's `USERS` command lists them, the finger server
and the web pages show them, and a sysop's `SEND` writes a line to one
of them.  Each caller is served by a process of its own, so none of
those programs can answer from its own memory.  `userd` is the one place
that knows.  It is a service that stationd starts
([supervision](../../stationd/design/supervision.md)).

## A session

`userd` keeps an entry for each session: who the caller is, how and from
where they arrived, which service they asked for, the process that
serves them, and when they arrived.  Three things change as the session
goes on.  The process is reported when it has started, because the
session's number has to be in that process's environment before the
process exists.  The program that serves the caller may say in a few
words what the caller is doing, and says with it whether the caller can
be shown a line while doing it.  A call that the caller places from the
station is recorded while it lasts.

A session has a number.  `userd` gives a new session a number one higher
than any it has seen, so a number that a sysop reads in a list never
comes to mean another caller while they are typing.  This holds across a
restart of `userd` too ("When userd restarts", below), and the numbers
stay small enough to type.

## A session lasts as long as its stream

A program that gives a user a session opens the session with a request
whose reply is a stream.  The first message on the stream is the
session's number, and the session exists until the stream ends.  The
program should end it with an explicit hang-up.  If the program dies, or
its connection is lost, the stream ends all the same and `userd` removes
the entry.

The alternative was one request to enter a session and another to remove
it.  An entry whose program had died would then stay in the list until
something noticed, and `userd` would need a rule for when an entry is
too old to believe.  The stream needs no such rule.  packetd's `Register`
and `Listen` work the same way for the same reason
([packet-api](../../packetd/design/packet-api.md), "Clients").

## Telling a session something

A line that another user tells a session is octets
([octets](../../design/octets.md)), and has to be written to the
terminal of the session's user, between the lines the user is typing.
Only the program that runs the terminal's line discipline can do that,
and that may be one of two programs.  For a session that arrived by
telnet it is `telnet`, which opened the session and holds its stream.
For a call that arrived by radio it is `ubbnode`, the program that
serves the caller, which knows the session only by the number stationd
gave it ([rf-calls](../../ubbnode/design/rf-calls.md)).  The program
that opens a session therefore says who has the terminal: itself, the
program that serves the session, or nobody, when the caller is a program
or is forwarding mail.

When the holder has the terminal, the lines are the later messages on
the stream that opened the session.  When the serving program has it,
that program asks `userd` to hear the session, naming its number, and
the reply is a stream of the same messages that lasts as long as the
session does.  The stream of the holder then carries no lines.  Lines
that are told before the program asks wait for it, because it takes some
time to start.  If the program asks again, its new stream replaces the
old one.

The alternative was for stationd to pass the lines on to `ubbnode`.
stationd would then need a service of its own for that, on the station
socket, and the lines would stop when stationd did.  `userd` already has
the line and knows the session, and `ubbnode` already has a connection
to `userd`.

`userd` accepts a line for a session only if the line can be shown.  It
refuses when there is no session of that number, when the session has no
terminal (the caller is a program, or is forwarding mail), and when the
session has not yet taken the last sixteen lines it was told.  It also
refuses when the program that was to show the lines has gone.  Each
refusal has its own status and a text that says which it is, so that
the sender learns that the line was not delivered.

A session that has a terminal cannot always be shown a line.  A caller
of the BBS becomes a forwarding partner when it sends its first line of
FBB, well after the session was opened, and a user who starts a DIDADIT
transfer has a terminal again when the transfer ends.  A line written
among the bytes of either would spoil the exchange.  Only the program
that serves the caller knows when this begins and ends, so it says so in
the request that says what the session is doing, and `userd` refuses
lines for the session, with a status of its own, until a later request
says that lines are shown again.  The program does not wait for `userd`
to answer before it goes on
([session-modes](../../ubbnode/design/session-modes.md)), so a line that
is told in the moment before the request arrives is still written.

`TellAll` tells every session one line.  `userd` passes over the sessions
that cannot be told, for any of the reasons above, and the reply says
how many were told.  The sender does not list the sessions and tell them
one by one, because the list would be out of date by the time it was
read.

`TellUser` tells one line to every session of one user, whom the request
names by callsign, and is otherwise the same.  The SSID a caller arrived
with does not matter, because the sessions of KZ2X and of KZ2X-7 are one
user's.  A user who is not connected has no sessions, and the reply then
says that none was told; that is an answer and not an error.
`messagesd` uses it when mail arrives for a user
([messages](../../messagesd/design/messages.md), "Telling the
addressee").

`userd` does not decide who may tell a session something.  A client is
any program that can open `userd`'s socket, and the directory of that
socket is open to the station's own user alone.  The node offers `SEND`
only to a sysop who has proved who they are.

## When the station shuts down

stationd asks `userd` to `Drain` when the station is shutting down
([supervision](../../stationd/design/supervision.md)).  From then on
`userd` opens no session, and refuses with a text that says the station
is shutting down.  The program that asked tells its caller so and ends.
The sessions that exist go on as before, and can be told things and say
what they are doing.

The reply is a stream.  Its first message says how many sessions there
are, and its second and last is sent when there are none, so that
stationd does not have to ask again and again whether the last caller
has left.  A station without sessions gets both at once.  A drain is not
undone: it lasts until `userd` ends, whether or not the stream does, and
one that is asked for again is reported again.

A `userd` that dies and is started again in the meantime knows nothing
of the drain.  It lets the programs that hold sessions open them again,
and stationd, whose stream has ended, waits for the whole of the period
it gives the sessions.

## When userd restarts

The table is in memory.  When `userd` dies the streams end, and the
programs that hold sessions open them again.  Such a program asks for
the number the session had before, because the process that serves the
caller has that number in its environment and cannot be given another.
The new `userd` grants it.

A new caller may arrive before a former holder has asked.  If that caller
were given the holder's number, the holder would be refused it, and what
its program reports would be taken for the new session.  `userd`
therefore keeps in its store a bound that every number it has given is
below.  It takes numbers from the store 64 at a time: it first writes the
bound raised by 64, and only then gives the numbers below the new bound.
The first number that a new `userd` gives is the bound it finds, so it is
above every number given before, and a restart skips at most 64 numbers.
Writing the bound once for each block saves a write for most sessions.
A holder's number is normally below the bound already.  If it is not, the
bound is raised above it before it is granted.

If the bound cannot be written, the session is refused with the store's
error, because a number that is not recorded could be given twice.  A
holder whose number is below the bound still gets it.  When the station
keeps its stores in memory the bound lasts only as long as the process.

The bound could have been taken from the clock instead, which needs no
store.  Such numbers are sixteen digits long, and a clock that is set
back would repeat them.

What a session was doing, whether it refuses lines, and a call that it
had placed, are not restored.  They return the next time the program
reports them.  `ubbnode`
sends what its session is doing until `userd` has accepted it, so a
change made while `userd` was away is not lost.  A program that hears its
session asks for that again too, and keeps asking until the session has
been opened again.  The callers are served as before in any case.

Keeping the table in a file was not done, and the bound is all that is
kept of the sessions.  The entries describe processes and connections,
and a file would describe those that existed when it was written.  The
programs that hold the sessions know which still exist.

## The client

`userd-client` (`userd/client`) is the library that other programs use.
`sessions::Sessions` opens, lists, tells and drains sessions, and a
`Seat` is one session of a known number.  It is a crate of its own so that a program such as
`ubbnode` does not compile the server.  Its types are parsed when a
reply arrives, so a caller of the library never sees a malformed one.
`userd` uses the same types for its table, and the same conversions, so
there is one definition of what a session is.
