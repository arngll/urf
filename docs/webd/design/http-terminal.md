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

A reverse proxy in front of the station has to be configured to pass
WebSockets for `/terminal/ws`.

## How a session runs

`webd` starts the session with `internet_utils::session`, the module
with which stationd starts one for telnet and SSH.  It opens the session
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

`ws_bridge` (`webd/src/ws_io.rs`) carries the messages.  A text message
is a line: each LF in it becomes CR, which is what the line discipline
reads as the end of a line, and a CR is added if the message does not
end with one.  A binary message is sent as it is.  Output goes to the
browser as text messages, with any octets that are not UTF-8 replaced.

The session ends when either side does.  When the browser closes the
WebSocket the program sees its input end, and is sent a signal if it has
not exited after five seconds.  When the program exits the WebSocket is
closed and the page says that it is disconnected.

The page tells `webd` nothing about its size, and the program is
attached to a socket and not to a pseudo-terminal, so a session does not
know how wide or high the page is.

## The page

The script keeps the last hundred commands for the arrow keys.  It
scrolls to new output unless the user has scrolled back, and it sends
pasted text one line at a time.
