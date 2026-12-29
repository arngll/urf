# The web terminal

A sysop can use the node from a browser.  The page at `/terminal/` has a
place for output, a line to type in, and a script that opens a WebSocket
to `/terminal/ws`.  Each WebSocket is a session of its own, with an
`ubbnode` process of its own, as a telnet or SSH connection is.  The
sysop therefore has the same commands and the same modes (the node, the
BBS, chat, a call to another node) as any other caller, and `webd` has no
command language.

## Who may use it

Both addresses ask for HTTP Basic authentication and admit a user who
holds the sysop role, as the other pages for the sysop do
([users](../../userd/design/users.md)).  A browser sends the credentials
again with the request that opens the WebSocket, so the session begins
with a caller whose callsign and role have been checked.  `ubbnode` is
told that the caller is authenticated and may transmit.

The WebSocket is opened in one of two ways.  On an HTTP/1 connection it is a
`GET` that asks for an upgrade, and the whole connection then belongs to the
WebSocket.  On an HTTP/2 connection it is a `CONNECT` with the protocol
`websocket` (RFC 8441), and the WebSocket is one stream beside the
browser's other requests.  `webd` says in its HTTP/2 settings that it accepts
this, and the browser chooses which way to use.  The route takes both
methods, and the session that follows is the same.

A reverse proxy in front of the station has to be configured to pass
WebSockets for `/terminal/ws`.

## How a session runs

`webd` starts the session with `stationd_session::session`, the module
with which `telnet` and `ssh` start theirs.  It opens the session
in `userd` with the browser's address, so that `USERS` lists it.  It
starts `ubbnode node` from the directory that `webd`'s own program is in,
with the environment that
[session-manager](../../stationd/design/session-manager.md) 4.6 lists;
`URF_PROTOCOL` is `http`.  And it serves the program's station socket
(4.4 there), so the terminal's modes are changed and services are found
as in any other session.  stationd has no part in it after it has passed
the connection to `webd`.

Between the WebSocket and the program is `urf-term`, the line
discipline ([tty](../../stationd/design/tty.md)).  It starts in cooked
mode and echoes characters as they are typed, and it ends a line with
LF, which is what the page shows as a new line.

`ws_bridge` (`webd/src/ws_io.rs`) carries the messages.  The text of a
text message is passed on as the client sent it, and if it ends in neither
CR nor LF a CR is added, which ends the line for the line discipline.  The
page sends each line without a line end, so every line typed there ends in
such a CR.  Another client may send line ends of its own.  If its next text
message begins with LF, the line discipline would take that LF for the
second half of a CR LF pair, which the client did not send, and an empty
line would be lost.  The LF is therefore passed on as CR, as is each LF
that comes straight after it, whether in the same message or in the next.
`telnet` has the same rule for an LF after a pair
([tty](../../stationd/design/tty.md), "Telnet Considerations").  A binary
message is passed on as it is, with nothing added, so it can carry a key that
is not part of a line.  The page sends Ctrl-C in this way.  Output goes to
the browser as binary messages, which have the octets that the session wrote,
because what a session shows may be mail in any character set
([octets](../../design/octets.md)).  Each
message is written to the connection before the next output is taken from the
session's circuit, so when the program's flush succeeds, its text has been
written to the browser's connection
([session-wiring](../../stationd/design/session-wiring.md),
"Flushing a circuit").  The two directions are carried separately, so output
still reaches a browser whose input the program is not reading.

The session ends when either side does.  When the browser closes the
WebSocket the program sees its input end, and is sent a signal if it has
not exited after five seconds.  When the program exits `webd` sends a Close
frame, and the page says that it is disconnected.

A browser may go while the program is not reading and the circuit is full of
what was typed.  `webd` watches the connection for this, and the program has a
minute to take what is left
([session-wiring](../../stationd/design/session-wiring.md), "Joining a circuit
to a connection").  Over HTTP/2 the browser can close the WebSocket and keep
the connection for its other requests, and the watch then sees nothing.  The
end of the WebSocket waits behind the text that `webd` has not read, but
output can no longer be written to it, so the minute begins at the program's
next output.  A program that neither reads nor writes keeps its session until
the browser closes the connection.

The page tells `webd` nothing about its size, and the program is
attached to a socket and not to a pseudo-terminal, so a session does not
know how wide or high the page is.

## The page

The page has a choice of the character set in which its script decodes the
output.  It offers UTF-8, with which it begins, and the character set of mail
from the air (`services.bbs.charset`), unless the browser cannot decode that
one.  A browser knows the names in the WHATWG Encoding Standard, which has
`koi8-r` and `ibm866`, for example, but not `ibm850`.  A change applies to the
output that follows it.  A character whose octets come in two messages is
shown when the second arrives.  A browser sends the text of a text message in
UTF-8, so what the user types is UTF-8 whatever the choice, and with another
character set chosen the echo of a letter that is not ASCII shows as the
characters its octets stand for there.

The page sends what the user types a line at a time, when Enter is pressed,
and Ctrl-C at once, as the octet 0x03.  The node gives up a call that it is
placing when it reads this octet, and sends it on to a station that the user
has called ([session-modes](../../ubbnode/design/session-modes.md), "Cooked and
raw mode").  What is on the input line has not been sent, and stays there.  If
text is selected on the page, Ctrl-C copies it as it does elsewhere in the
browser, and sends nothing.  The page has no key for Ctrl-D, Ctrl-Z or Ctrl-\.

The script keeps the last hundred commands for the arrow keys.  It
scrolls to new output unless the user has scrolled back, and it sends
pasted text one line at a time.
