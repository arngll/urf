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
words what the caller is doing.  A call that the caller places from the
station is recorded while it lasts.

A session has a number.  `userd` gives a new session a number one higher
than any it has seen, so a number that a sysop reads in a list never
comes to mean another caller while they are typing.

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

A line that another user tells a session has to be written to the
terminal of the session's user, between the lines the user is typing.
Only the program that runs the terminal's line discipline can do that,
and that may be one of two programs.  For a session that arrived by
telnet it is stationd, which opened the session and holds its stream.
For a call that arrived by radio it is `ubbnode`, the program that serves
the caller, which knows the session only by the number stationd gave it
([rf-calls](../../ubbnode/design/rf-calls.md)).  The program that opens a
session therefore says who has the terminal: itself, the program that
serves the session, or nobody, when the caller is a program or is
forwarding mail.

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

`userd` does not decide who may tell a session something.  A client is
any program that can open `userd`'s socket, and the directory of that
socket is open to the station's own user alone.  The node offers `SEND`
only to a sysop who has proved who they are.

## When userd restarts

The table is in memory.  When `userd` dies the streams end, and the
programs that hold sessions open them again.  Such a program asks for
the number the session had before, because the process that serves the
caller has that number in its environment and cannot be given another.
The new `userd` grants it unless another session has taken it, and
numbers the sessions that come later above it.

What a session was doing, and a call that it had placed, are not
restored.  They return the next time the program reports them.  A
program that hears its session asks for that again too, and keeps asking
until the session has been opened again.  Another
session can take a number in the short time before its former holder has
asked for it.  The former holder keeps asking and is listed again when
the other session ends, and until then what its program reports is taken
for the other session.  This is unlikely, because the programs ask as
soon as their streams end and a new caller arrives later.  The callers
are served as before in any case.

Keeping the table in a file was not done.  The entries describe
processes and connections, and a file would describe those that existed
when it was written.  The programs that hold the sessions know which
still exist.

## The client

`userd-client` (`userd/client`) is the library that other programs use.
`sessions::Sessions` opens, lists and tells sessions, and a `Seat` is
one session of a known number.  It is a crate of its own so that a program such as
`ubbnode` does not compile the server.  Its types are parsed when a
reply arrives, so a caller of the library never sees a malformed one.
`userd` uses the same types for its table, and the same conversions, so
there is one definition of what a session is.
