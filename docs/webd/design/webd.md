# webd: the web server

`webd` is the station's HTTP server.  It serves the pages that show the
station's status, the pages with which a sysop administers the mail and
edits the configuration, webmail for the station's users, a page of
metrics for a Prometheus scraper, and the sysop's terminal
([http-terminal](http-terminal.md)).  It is a service that stationd
starts ([supervision](../../stationd/design/supervision.md)), if the
station's configuration has a `services.http` block.

## Why a service

stationd starts a program for each connection of most Internet protocols
([handlers](../../stationd/design/handlers.md)), and could do the same
for HTTP.  A browser, however, opens several connections for one page and
keeps them open for the next.  webmail remembers who has logged in from
one request to another, and the page that shows the monitor needs frames
that were heard before the page was asked for.  One process that keeps
running has all of this in memory.

It is a process apart from stationd because it reads what anyone on the
Internet sends it.  If it fails, the sessions, the forwarding and the
other servers go on, and stationd starts it again.

## What it is given

stationd gives `webd` what it gives every service, and two things more.

The first is the path of the station's configuration, in `URF_CONFIG`.
Other services are given their own block of the configuration on standard
input and need nothing else.  The web pages show the whole of it, and
one of them edits the file, so `webd` reads the file itself, with the
parser that every program uses.  Its block on standard input is empty.

The second is the socket on which stationd passes it connections.

It has a listening socket like every service, but offers nothing there:
a request on it is answered that there is no such service.

## How a connection arrives

stationd listens on each address of `services.http.address`, because it
has every Internet listener of the station.  It accepts a connection and
passes it to `webd` at once, with the number 1 if the address serves HTTP
and 2 if it serves HTTPS (`internet_utils::web::Scheme`).  It reads
nothing from the connection and has no part in TLS.  If `webd` is not
running, or has fallen so far behind that the socket is full, stationd
closes the connection and logs why.  A browser is then told at once
that the station does not answer, and can try again.

`webd` takes the connections in the order they were passed
(`webd::connections`).  It reads the local and the remote address from
the socket itself.  Each connection is then opened in a task of its own,
which for HTTPS means the TLS handshake.  A handshake may take ten
seconds, and one that fails or stalls holds up no other connection.
When the connection is ready, hyper serves HTTP on it and passes each
request to the pages, which are an axum router.

`webd` speaks HTTP/1 and HTTP/2, and the TLS handshake decides which one a
connection uses.  `webd` offers `h2` and `http/1.1`, in that order of
preference (`Certificates`).  A connection whose browser offers `h2` is
served HTTP/2 (`connections::serve_http2`).  Any other is served HTTP/1
(`connections::serve_http1`), including one whose client names no protocol
in the handshake.  The station's other servers offer no protocol.

A connection without TLS is always HTTP/1.  No browser uses HTTP/2 without
TLS, and `webd` does not look for the bytes with which such a client would
begin.  A reverse proxy must therefore speak HTTP/1 to an address of
`services.http` that has no TLS.

At most 1024 connections are served at once, and at most 32 of them come
from one address, so that one host cannot keep everybody else from the
pages.  One that arrives over either number is closed and logged.  A
connection counts from the moment `webd` takes it until it closes, so
handshakes in progress and open terminals are included.  The rule, with
what counts as one address, is the one for the clients of a handler
([handlers](../../stationd/design/handlers.md), "Starting"), and
`internet_utils::serve::Places` applies it in both.  A browser opens about
six connections to a host.  The browsers behind one NAT, or behind a
reverse proxy on another machine, share the 32.  Those behind a reverse
proxy on this machine do not, because a loopback address is held only to
the 1024.

`webd` counts five descriptors for each connection: the connection, the
watch that sees it hang up, and three for a terminal on it (the program's
socket, its station socket and its process).  When it starts it raises its
soft limit on open files to the hard limit, and if that leaves room for
fewer than 1024 connections it serves only as many and logs the number.
The rule is `internet_utils::serve::most_connections`
([handlers](../../stationd/design/handlers.md), "Starting").  A hard limit
of 5376 is enough for all 1024.  An HTTP/2 connection can carry several
terminals, and those beyond the first come out of the 256 descriptors that
are kept back.

A browser can vanish without closing its connection, or stop reading what
it is sent, and its connection must not keep a place for good.  `webd`
therefore has TCP watch each connection as a handler does
([handlers](../../stationd/design/handlers.md), "When a client falls
silent" and "When a client does not read").  The kernel ends the
connection about fifteen minutes after it last heard from the browser's
host, or when the browser has accepted nothing for fifteen minutes
although there is something to send.  `webd` sets this when it takes the
connection, before the TLS handshake, and stationd does not set it when it
accepts the connection.  A handler does it at the same point, so the
program that serves a connection decides how long to keep it.

A browser whose host still answers can also hold a connection without
asking for anything, or send only part of a request.  TCP does not end
such a connection, so `webd` does.  The whole head of a request, which is
the request line and the headers, has to arrive within a minute
(`connections::HEAD_TIMEOUT`), or the connection is closed without an
answer.  The minute starts when the connection is ready, and again when an
answer has been sent and the connection is kept for the next request.  A
browser whose kept connection was closed opens another when it next needs
one.

Over HTTP/2 many requests share a connection, and `webd` gives up the
connection when it is waiting for the browser and for nothing else, and
nothing has moved for a stated time (`connections::in_flight`).  Something
moves when the whole head of a request arrives, when a page produces more of
an answer, and when part of an answer is written to the connection.

The time depends on what the browser has left undone.  If it has been sent
every answer and asks for nothing more, it has a minute, as over HTTP/1.  A
client that sends part of a head and stops has asked for nothing, and is
treated as one that sends nothing.  If an answer is ready that the browser
does not take, it has fifteen minutes (`internet_utils::serve::MOST_UNREAD`).
This is the time that TCP allows, but TCP cannot apply it here.  HTTP/2 lets a
browser refuse more of one answer while it accepts everything else on the
connection, and TCP then sees nothing unread.  A browser that reads slowly is
kept, because the time starts again whenever it takes more.

When the time has passed, `webd` tells the browser that the connection is
going away (GOAWAY), as HTTP/2 provides, and closes it when the browser
acknowledges this and has read its answers.  A request that crosses the
message on its way is still answered.  `webd` closes the connection itself
once a minute has passed in which it waited for the browser and nothing
moved.  That happens if the client does not acknowledge the message, if it
never began to speak HTTP/2 at all, or if it still does not read.  A browser
that does not read an answer therefore loses its connection after sixteen
minutes.  The same minute applies when `webd` is stopping, so such a browser
does not hold it up for longer.

hyper can also send an HTTP/2 client a ping at intervals and close the
connection if no answer comes.  `webd` does not use it.  A client that asks
for nothing still answers pings, so the limits above are needed in any case,
and TCP already finds the browser whose host is gone.  The answer to a ping
also waits behind everything that is queued for the browser, so on a slow
link a ping would end a connection on which a long answer is still arriving.

A browser can also send the whole head and then stop partway through the
body.  While a page reads the body of a request, no more than a minute may
pass without another piece of it (`connections::BODY_TIMEOUT`).  The limit
is on each wait and not on the whole body, so a large upload over a slow
link finishes as long as it keeps moving.  When the minute passes, the page
is told that the body could not be read, and answers the browser with that
error.  Over HTTP/1 hyper then closes the connection, because the rest of
the body never came.  If a page answers without reading the body, hyper
closes the connection in the same way, without waiting for what is missing.
Over HTTP/2 it ends only the stream of that request, and the other requests
on the connection go on.

None of these limits applies to the time that a page takes to answer.  Nor do
they apply to a WebSocket, so a sysop may leave the terminal open without
typing.  Over HTTP/1 the connection is then no longer HTTP.  Over HTTP/2 the
WebSocket is one stream of the connection, and counts as work that `webd` has
in hand until it is closed.  While a terminal is open, or a page is still
working on its answer, the connection is kept even if the browser does not
read another answer on it.

## TLS

The certificate for a connection is the one that the configuration names
for the address it came to: the address's own, or the station's.  `webd`
finds the address by the connection's local address.  An exact address
is preferred to a wildcard, and an exact port to port 0, which stands for
whichever port the system chose.  If two addresses with port 0 are the
same host address and name different certificates, the first is used for
both, because nothing in the connection tells them apart.

If the station's certificate is self-signed, stationd generates it each
time it starts and writes it in the directory of the services' sockets,
which only the station's user can read.  It does this before it starts
any service, so `webd` finds the certificate that the other servers
present.  `webd` reads the certificates when it starts, and stops if one
cannot be read.

Webmail marks its session cookie `Secure` when the login came over
HTTPS.

## A webmail session

A user logs in to webmail with a callsign and a password.  `webd` then
makes a session, which is a random key and the callsign it stands for,
and gives the browser the key in a cookie.  The sessions are kept in
memory only, so everyone has to log in again after `webd` restarts.

The session says who the user is and not what they may do.  For each
request `webd` asks `userd` for the user's flags and roles, and the
request has the rights that `userd` gives at that moment.  A sysop who
loses the role thus stops seeing other people's mail with the next page,
and does not keep it for as long as the session lasts.  If the user has
been disabled, the session ends.  If `userd` does not answer within five
seconds, the request is answered 503 and the session goes on, because
nothing is known against the user.

A session also ends when the user logs out, or when thirty minutes have
passed since the user's last request.  A page that lists messages reloads
itself every five minutes to show new mail, and a page left open would keep
its session alive for good if those reloads counted.  The page's script
therefore adds `reload` to the query of the address it loads, and `webd` does
not count a request with that mark as the user's.  When the time has run out,
the next reload shows the login page in place of the list.  A browser without
JavaScript does not reload the page.

A session does not end when the user's password is changed.  An operator who
wants to shut out someone who has learned a password disables the user, which
ends every session the user has when it is next used.

## The text of mail

A page is in UTF-8, and a message from the air can be in any character set
([octets](../../design/octets.md)).  `webd` shows each subject, body,
address, area and name of a file in the character set that the Internet's
servers would label it with (`internet_utils::rfc822::decoded`): as UTF-8 if
it is that, and otherwise as `services.bbs.charset` decodes it.  A message
that is shown or downloaded as plain text is written in the same way, and so
is the name under which a browser saves a file.

What a form sends is stored as the octets the browser sent, which are UTF-8.
A reply therefore quotes in UTF-8 what may have arrived in another character
set.

The link to a message has the name of its area in it.  An octet of the name
that is not printing ASCII, and a percent sign, is `%XX` there, as in the name
of a directory over FTP, and the percent sign is then written `%25` as any is
in an address.  The link to message 3 in the area `M\xDCLLER` ends in
`M%25DCLLER/3`.

## Who may see what

Anyone who can reach the web server sees the pages about the station:
who is connected, what has been heard, the chat rooms and the White
Pages.  The mail page is one of them, and it lists the newest bulletins
and nothing else.  Even the header of a personal message says who wrote
to whom and about what, so personal mail is shown only in webmail, to
the users it concerns, and in the sysop's mail pages.

The page of users' profiles needs the sysop's login, as the list of
users in the mail administration pages does, because both show what
users have told the BBS about themselves.  The public pages link to it
all the same, and the browser asks for the login when the link is
followed.

## The sysop's page about a user

The mail administration pages have one page for each user, on which the
sysop changes the profile, the roles, the SSH keys and the password.  The
list of users links to the page of everyone who has a profile.  A profile
is made when someone enters the BBS, logs in to webmail or has a field of
the profile set, so a callsign that has done none of these is not in the
list.  The sysop may still have to give it a password, because a caller
over the air who has proved nothing cannot set one
([bbs-controller](../../design/bbs-controller.md)), and a partner that
forwards by ABTP never enters the BBS at all.

The page therefore opens for any callsign.  For one that has no profile it
shows the fields as a new profile would have them, and the form makes the
user when it is sent.  Opening the page makes nothing.  The list has a
field in which the sysop types a callsign, and `webd` sends the browser on
to that callsign's page.  Text that is not a callsign is answered with 400.

A home BBS that is left empty clears the one in the profile.  If the text
in that field is not a BBS, `webd` saves nothing and shows the page again
with the reason and with what the sysop filled in.  Only the password has
to be typed again.

Saving the form takes several requests of `userd`, one after another: the
profile, each role, the password if one was typed, the flags and the SSH
keys.  If `userd` does not answer one of them within the client's 30 seconds,
or its connection ends before the answer, that change may still be made
([users](../../userd/design/users.md), "When userd does not answer").
`webd` then asks for nothing more, and answers 503 with a page that names
the fields whose change went unanswered and the fields that were changed
before it, so that the sysop knows what to check.

## Editing the configuration

The sysop edits one file on the web, the station's configuration.  A station
whose configuration was cut short does not start, so a save must never leave
half a file behind.  `webd` writes the new text to another file in the same
directory, syncs it to the disk and renames it over the old one
(`webd::file::replace`).  If the disk is full, or `webd` is killed before the
rename, the old file is still there, whole.  The new file has the mode of the
one it replaces.  Because the file is replaced and not written to, the
station's user needs permission to write to the directory, and a file that
another user owned belongs to the station's user after a save.

Before it saves the configuration, `webd` reads the text with the parser that
every program uses.  Text that the parser refuses is not saved.  The page then
shows the parser's message, and the text is still in the form to be corrected.
The parser does not find every mistake: a file that the configuration names,
such as a certificate, may still be missing when the station starts.

## Requests that another site sends

A browser that has logged in to the sysop's pages sends the credentials
with every later request to the station, whichever page caused the
request.  A form on another site could therefore be addressed to the
station, and a sysop who was led to send it would change a user, the
configuration or a message without knowing it.  Webmail's cookie is
marked `SameSite=Strict`, so a browser that knows the attribute does not
send it from another site.  That does not protect the login form, which
needs no cookie: another site could log a browser in as a user of its
own choosing.

`webd` refuses such a request with 403 before any page sees it
(`webd::origin`).  The check is made on the whole site, so a page that
is added later has it too.  It applies to every method but `GET`, `HEAD`
and `OPTIONS`, with which the forms change nothing.  For this reason
webmail's pages log out with a form that is posted.  With a link, an
image on another site that named the same address could log the user
out.  A `GET` of the logout path is answered with 405.

The check also applies to the request that opens a WebSocket, which is how
the web terminal starts.  It is a `GET` over HTTP/1 and a `CONNECT` over
HTTP/2.  The check is needed because a browser does not keep one site's
page from opening a WebSocket to another, and may send the credentials it
has stored for the station with it.  Without the check a page elsewhere
could open a terminal as the user who is logged in.

Current browsers say in `Sec-Fetch-Site` where a request came from, and
`webd` admits `same-origin`, which is one of the station's own pages, and
`none`, which is the user.  A page on another host of the same domain is
refused, because it is not the station's.  Browsers send the header only
over HTTPS and to the local machine.  Without it `webd` compares the
`Origin` header, which browsers send with every form that is posted and
every WebSocket that is opened, with the host that the request names: the
host and the port have to be equal.  Over HTTP/1 the request names it in
the `Host` header, so a reverse proxy in front of a station that is used
over plain HTTP must pass `Host` on unchanged.  Over HTTP/2 a browser sends
no `Host` header and names the host in the request's `:authority` field.
If a request has both, `webd` uses `:authority`.

A request with neither header is admitted.  It comes from a program such
as `curl`, which sends credentials only if its user gave them to it, and
no web page can make it do so.

## What it asks of which service

`webd` is a client of the other services, as `ubbnode` is.  It learns
their addresses from stationd when it starts (`Lookup`) and calls each
directly.

| What | From |
|---|---|
| who is connected; users, profiles and the White Pages; whether a password is right | `userd` |
| messages, for webmail and the mail administration pages; the report on the traffic queue; the forwarding partners and their queues; and that a message sent from webmail be routed | `messagesd` |
| the chat rooms, and saying a line in one | `chatd` |
| packetd's status, and the frames that the monitor page shows | packetd, to which `webd` attaches itself |
| the APRS stations | `aprsd`, at `services.aprs.address` |
| the heard list | stationd, at the address that `Lookup` gives (`Heard`) |
| when the station started | stationd, on the station socket (`Station`) |

The time that the station started is asked for once.  It cannot change
while `webd` runs, because `webd` stops when stationd does.

When a service does not answer, only the pages that need it fail.  They
answer 503, and the log says which service was asked and what went
wrong.  The home, users, streams and statistics pages say how many are
connected or who they are, so they need `userd`; what packetd is doing is
text in a page, which says that packetd is out of reach.  A login needs
`userd` too.  If it does not answer within five seconds
(`userd_client::unless_answered`), the pages that ask for a login answer
503 instead of asking the browser for the password again, and webmail's
login page says that nobody can log in now.  A request of a webmail session
asks for the user's account under the same limit, and the sysop's page about
a user asks for the account and the keys.  The clients
connect again by themselves, so the pages work again when the service
does.

## Stopping

`webd` stops when stationd asks it to or is gone, as every service does.
It ends the programs that its terminals run and finishes the requests in
progress, and has a second for both.

When the station shuts down, stationd passes `webd` no more connections.
The ones it has go on while the station waits for its sessions to end,
so a page still loads over a connection that the browser has kept open.
A terminal is a session in `userd` like any other: it is told of the
shutdown, the station waits for it, and a new one is refused.  stationd
then stops `webd` along with the other callers, before it stops the
services that `webd` uses
([supervision](../../stationd/design/supervision.md)).
