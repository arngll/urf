# Handlers: a program for each Internet connection

[code-organization](../../design/code-organization.md) gives each
Internet protocol a program of its own.  stationd listens, and when a
connection arrives it starts the program for that listener, which serves
that one connection and exits.  Such a program is called a handler.
This is what `inetd` did for a host and `ax25d` for the Linux AX.25
tools.

This document says what stationd gives a handler and what each side
does.  It is written so that a handler can be written from it alone, in
any language.  A handler in Rust can use `internet_utils::handler`,
which does the common part.  The handlers are `telnet`, `ssh`, `smtp`,
`pop3`, `nntp`, `imap`, `ftp`, `relay` and `finger`.  `finger` is the
shortest and the first to read, and "The handlers" below says what each
one needs.

## The problem

A protocol served inside stationd shares stationd's fate.  A fault in
one server can end every session of the station, a change to one means
restarting them all, and nobody can add a protocol without changing
stationd.  A program for each connection has none of these problems, and
the kernel cleans up after it.

What the separate program lacks is what stationd knows: who is calling,
on which address, how the station is configured, which certificate to
present, and where the station's services are.  All of it has to be given
to the handler when it starts, in a form that any program can read.

## What a handler is given

### Descriptors

Descriptor 0 is the connection, and descriptor 1 is the same connection.
It is a connected TCP socket in blocking mode, so a program that reads
its standard input and writes its standard output already speaks to the
client.  stationd has read nothing from it and written nothing to it.
It keeps no copy, so the connection closes when the handler closes it or
exits.

Descriptor 2 is stationd's standard error, and is where a handler writes
its log.  A log line on standard output would be sent to the client.

Descriptor 3 is a connection to stationd, as every program that stationd
starts has.  It is one end of a Unix-domain socket pair that speaks gRPC,
and its service `Lookup` gives the address of each of the station's
services ([supervision](supervision.md), "Finding a service").  A handler
that needs no service can ignore it.

### The environment

| Variable | Value | Set |
|---|---|---|
| `URF_PROTOCOL` | The protocol to speak, by the name its listener has in the configuration: `finger`, `ftp`, `imap`, `nntp`, `pop3`, `relay`, `smtp`, `ssh`, `telnet` or `ttylink` | always |
| `URF_STATION` | The station's identifier, `station.id` in the configuration: `N7LEM`, `N7LEM-1` | always |
| `URF_REMOTE_ADDRESS` | The client's IP address and TCP port: `192.0.2.7:4711`, `[2001:db8::7]:4711` | always |
| `URF_LOCAL_ADDRESS` | The IP address and TCP port that the client connected to, in the same form | always |
| `URF_CONFIG` | The absolute path of the station configuration that stationd read | always |
| `URF_STANZA` | The handler's own block of the configuration, as KDL text | always |
| `URF_TLS` | When the handler starts TLS: `immediately` or `on-request` | when the listener has TLS |
| `URF_TLS_CERT` | The path of the certificate chain to present, in PEM | with `URF_TLS` |
| `URF_TLS_KEY` | The path of its private key, in PEM | with `URF_TLS` |

`URF_PROTOCOL` and `URF_CONFIG` mean what they mean to a program that
serves a session ([session-manager](session-manager.md) 4.6).  The
other variables there describe a caller who has been identified and a
session that has been opened, so they are not set for a handler.
stationd removes every other variable whose name begins with `URF_`, so
what a handler finds is always about its own connection.  The same is
done for the program of a session, whether stationd or a handler starts
it, so the program finds only the variables set for its session.
The rest of stationd's environment is passed on, with `RUST_LOG` and
`OTEL_EXPORTER_OTLP_ENDPOINT` set from the station's `telemetry` block
unless stationd's environment has them already.

An address and its port are one variable because neither is of use
without the other, and because one text form then serves both IPv4 and
IPv6.  A client that reaches an IPv6 socket over IPv4 is given by its
IPv4 address and not by the IPv6 form that the kernel uses for it.

A path that the configuration writes as a relative one is given as it is
written.  It is relative to the handler's working directory, which is
stationd's.

### The stanza

stationd is the program that reads the configuration, and a handler's
settings are the block of its own protocol.  (`telnet` and `ssh` are
given a block made for the port, which "Telnet and SSH" below
describes.)  A service reads its block on standard input, but a
handler's standard input is the connection, so the block is in
`URF_STANZA`:

```
finger {
    address "tcp" "127.0.0.1" 79
}
```

The text is written from the configuration that stationd parsed.  It has
been checked, and a setting with a default is there even if the file
leaves it out.

A handler that needs a setting from another block reads the station's
configuration from the file that `URF_CONFIG` names, with the same parser
as stationd (`urf_config`).  The file is read when the connection
arrives, so a change to it is seen by the next connection, although the
stanza and the listeners stay as they were when stationd started.

What is not a setting comes from the station's services.  `finger` asks
`userd` who is connected and for a user's profile, and finds it through
the station socket.

## The handlers

| Program | Its stanza holds | It reads from `URF_CONFIG` | It calls |
|---|---|---|---|
| `telnet` | the node or the service that the port is for, whether SRP is offered, and whether a caller who proves nothing may transmit | what each service runs | `userd`, and TTY-Link |
| `ssh` | the path of the host key, and the node or service that the port is for or the operator who may log in | what each service runs | `userd`, and TTY-Link |
| `smtp` | the addresses | nothing | `userd`, `messagesd` |
| `pop3` | the addresses | the character set of mail from the air (`services.bbs.charset`) | `userd`, `messagesd` |
| `nntp` | the addresses | the character set of mail from the air (`services.bbs.charset`) | `userd`, `messagesd` |
| `imap` | the addresses | the character set of mail from the air (`services.bbs.charset`) | `userd`, `messagesd` |
| `ftp` | the addresses, and the range of passive ports | the character set of mail from the air (`services.bbs.charset`) | `userd`, `messagesd` |
| `relay` | the addresses | whether the station has a BBS, and the forwarding partners | `userd`, `messagesd` and packetd |
| `finger` | the addresses | nothing | `userd` |

`smtp` asks `messagesd` whether a recipient can be sent to, so it does not
need to know whether the station has a gateway for Internet mail.  `pop3`,
`nntp`, `imap` and `ftp` give a message as an email, whose header has to name
the character set of its text ([octets](../../design/octets.md)).  `relay` runs a
forwarding session with the client, and the settings of that session are
in the partner's `forward_remote` block.  `messagesd` knows the partners
too, and routes what `smtp` and `nntp` hand it without being told of them.
A station with no BBS has nothing to forward with, so there `relay` answers
the client's SID with `FQ` and hangs up.

`relay` attaches to packetd as a client of its own, as `ubbnode` does,
and places a call for a client that logs in to the PAT gateway.  When
that client leaves, `relay` waits until packetd has taken the last of the
data and the disconnect before it exits, because its attachment ends with
it.  It waits for a minute at most, so a called station that takes nothing
does not hold it
([session-wiring](../../urf/design/session-wiring.md), "Joining a circuit to a connection").
A station without packetd still has the relay, and a gateway login is
told that no packetd is attached.

### Telnet and SSH

`telnet` and `ssh` log a caller in and then run the program that the
caller came for, so each is the parent of a session as `webd` is for a web
terminal.  The program they start is `ubbnode` or the command of a `spawn`
block, and it is attached and told about its caller as
[session-manager](session-manager.md) 4.1.1 and 4.6 say.

One protocol serves several ports.  Telnet is spoken at the addresses of
the `telnet` block and at every TCP address in the block of a service
(the node, the BBS, chat, the CONVERS conference, a `spawn` or `gateway`
block, or TTY-Link).  SSH is spoken at the addresses of the `ssh` block
and at TTY-Link's operator port.  The block of the protocol does not say
which of these a connection reached, and the socket address cannot say it
either, because the configuration may ask for port 0.  stationd knows,
because it has a listener for each, and it writes the answer into the
stanza:

```
telnet {
    service "WX"
    srp #false
    unproved_may_transmit #true
}
```

`service` is the name that `urf_config::destinations::Destinations` has
for the service: that of a `spawn` or `gateway` block, or one built in, such as
`ttylink` or `chat`.  At the station's own telnet and SSH ports, and at
the TCP addresses of the `node` block, the stanza has `node` in place of
`service`.  The node is not given as a service with a name of its own,
because a `spawn` block could have the same name and would then get the
node's callers.  `srp` is the setting of the BBS.
`unproved_may_transmit` is what the `transmit` setting comes to at this
listener's address ([users](../../userd/design/users.md)).

```
ssh {
    host_key "/var/lib/urf/ssh_host_key"
    node
}
```

At the operator port the stanza has `operator`, with the operator's
callsign, in place of `node`.  Nobody else can log in there, and what a
caller opens is a slot and not a session.  The types of both stanzas, with
the code that writes them and the code that reads them back, are in
`urf_config::listener`.

What a service runs is decided by `stationd_session::session::Runs`, which
stationd's router and `webd` ask as well.  What `telnet` and `ssh` do
alike once they have a caller is in `stationd_session::answering`.  It
turns a barred caller away, starts the program or connects the caller to
TTY-Link, and ends the program when the handler is told to stop.

`ssh` serves every channel of its connection, and each shell is a session
of its own.  For a channel that asks for the SFTP subsystem it starts
`sftp`, which serves the message store as read-only files on descriptors 0
and 1.  `sftp` learns the user from `URF_REMOTE_USER` and finds
`messagesd` through its station socket, as the program of a session does.
It is not listed in `userd`, because it is no session at which a user can
be told something, and it exits when the channel closes.

TTY-Link is in stationd, because its slots join callers who arrive in
different processes ([session-manager](session-manager.md) 4.8).
`telnet` and `ssh` find its socket through `Lookup`, say who the party is,
and then carry bytes.

If the configuration that `telnet` or `ssh` needs cannot be read, or
stationd names no `userd`, there is nothing the caller could be offered, so
the handler logs the reason and closes the connection.

### The SSH host key

Every `ssh` process has to present the same key, so the key is a file and
stationd sees to it before it listens.  It is the file that
`services.ssh.host_key` names, and otherwise `ssh_host_key` in the
directory of the station's storage.  If it does not exist, stationd
generates an Ed25519 key there that only the station's user can read.  A
station that stores nothing has its key in the directory of the services'
sockets instead, and stationd replaces it each time it starts.  A key that
exists and cannot be opened keeps the station from starting.  A station
with neither an `ssh` nor a `ttylink` block gets no key.

### When a service is away

stationd holds the socket of each service open while the service is down
([supervision](supervision.md)), so connecting to one proves nothing.
`smtp`, `pop3`, `nntp`, `imap` and `ftp` therefore ask `userd` and
`messagesd` one small question each before they greet the client
(`internet_utils::services`).  If either fails to answer within five
seconds, the handler sends its protocol's reply for a service that is not
available, closes the connection, and logs the reason.  The replies are
`421` in SMTP and FTP, `-ERR` in POP3, `* BYE` in IMAP and `400` in NNTP.
The four that read the file that `URF_CONFIG` names, which are all but
`smtp`, do the same if they cannot read it.  `relay`, which has no such
reply, hangs up.

`relay` asks `userd` the question, and hangs up without a word if there
is no answer.  If `messagesd` is away it hangs up once the client has
logged in to forward mail.  A gateway login needs no messages and goes
on.

`userd` may also stop answering after the client was greeted.  A login
that it does not answer within five seconds (`userd_client::unless_answered`)
is answered with the same reply, and the connection is closed, so that a
mail program tries again later and does not tell its user that the
password is wrong.  The relay port has asked for the password by then,
and says that the service is not available before it hangs up.  The FTP
library can answer a failed login only as a wrong password, so `ftp`
writes the `421` to the connection itself and ends the library's session.
It cannot do that when the client has started TLS, because the library
holds the keys, and closes the connection without a reply.

`messagesd` may stop answering as well.  A POP3 client marks messages for
deletion during its session, and the server deletes them when the client
says `QUIT`.  `pop3` therefore has `messagesd` make the deletions before
it answers `QUIT`.  It answers `+OK` if they were made, and also if there
were none to make.  Otherwise it answers `-ERR Some deleted messages not
removed`, as RFC 1939 section 6 says, and logs the reason, so that the
client does not take messages for deleted that are still there.

At a login `pop3` reads each message, because the client is told its size.  A
message whose text cannot be read is listed with the size of its header alone,
and the reason is logged.  One damaged message would otherwise keep the user
from all the others, and the client learns of it when it asks for that message
and gets an error.

`telnet` and `ssh` have nothing to ask before they greet a caller, since
logging in asks `userd` itself.  `telnet` waits up to five seconds each
time it asks, and if there is no answer it tells the caller that the
station cannot check who they are right now and to call again later, and
hangs up.  `ssh` waits as long for the check of a password or a key, and
then refuses it as it refuses a wrong one
([users](../../userd/design/users.md), "When userd does not answer").

A connection gets ten tries at a login, and waits longer for the answer
to each one after the third
([users](../../userd/design/users.md), "Failed logins").  The tenth failure
closes the connection, and each protocol has its own way to say so.  POP3
lets a server close the connection after it refuses a login, so `pop3`
sends the same `-ERR` as before and closes.  `imap` answers the command
with `NO` and then sends `* BYE Too many failed logins`.  The others have a
reply that says the server is closing the connection, and send it in place
of the refusal: `421` in SMTP and FTP, and `400` in NNTP.  `ftp` writes the
`421` in the way described above, so a client that uses TLS sees only that
the connection closes.  The FTP library starts a check for each `PASS`
without waiting for the one before, so `ftp` makes the checks take turns,
and a client that sends several at once gains nothing.

`telnet` answers the tenth failure as it answers the others and hangs up.
A wrong SRP-6a proof counts as a wrong password does.  A caller has five
minutes in all to log in, which is also what login(1) allows, because the
waits alone come to 105 seconds.

`ssh` counts refused passwords and not refused keys.  An SSH client offers
the keys it has one after another, and a user with several would be made
to wait although nobody guesses keys.  The SSH library (russh) waits a
fixed time before it sends a refusal, which is one second here, and `ssh`
waits for the growing time before it gives the library its answer.  The
library can also close a connection after a number of refusals, but it
counts the keys, and the request without credentials with which a client
asks what it may use.  So `ssh` counts for itself, and after the tenth
password the client is refused and then disconnected with the reason `Too
many failed logins.`  The library's own limit is set to 20 refusals of any
kind, which leaves room for the ten passwords and still bounds the rest.

Each refusal carries a list of the ways in which the client may still log
in, and a client such as OpenSSH gives up when the list has nothing left
that it can do.  Left to itself, russh takes the password off the list as
soon as one is refused, and the caller would have to connect again after a
single mistake.  `ssh` therefore sends the same list every time, a key and
a password, which are the two ways it has.

Once a caller has logged in and is about to be connected, `telnet` and
`ssh` ask whether the caller is barred, with the same code as stationd's
router
([session-manager](session-manager.md), 4.1.2), and so wait up to five
seconds for the answer.  If there is none, the caller is told that the
station cannot check who they are right now and to call again later, and
is disconnected.  A barred caller is told that they are not allowed here.
In both cases an SFTP client is disconnected without a word, because it
expects only its own protocol, and so is a TTY-Link operator who logs in
over SSH.  A station that cannot ask who is barred admits nobody.

### When a client falls silent

A client can vanish without closing its connection, as a laptop does when
it is suspended, and a scanner may connect and never send anything.  A
handler that waited for such a client would run until stationd stopped, so
each of them ends its conversation when the client has sent nothing for a
time.  The time starts again with each command, and with each line of a
message that the client is sending.

| Program | Limit | Where it comes from |
|---|---|---|
| `imap` | 30 minutes | RFC 3501 section 5.4, the least it allows |
| `pop3` | 10 minutes | RFC 1939 section 3, the least it allows |
| `smtp` | 5 minutes | RFC 5321 section 4.5.3.2.7, the least it recommends |
| `nntp` | 3 minutes | RFC 3977 section 3.1, the least it allows |
| `finger` | 1 minute | ours: RFC 1288 names no time, and a client has only one line to send |
| `relay` | 15 minutes | the idle time of a forwarding session ([forward-session](../../messagesd/design/forward-session.md)) |

What the client is told depends on the protocol.  POP3 and NNTP have the
server close the connection without a word, and `pop3` forgets the
deletions of a session that ends in this way, because the client never
said `QUIT`.  `imap` sends `* BYE`, `smtp` sends `421`, and `finger` and
`relay` just hang up.

The limit of `relay` applies while the client logs in and while it
forwards mail.  The wait for the client's SID has its own limit, the
partner's `con_timeout`.  A gateway login has no limit once the call is
made, because its client may have nothing to send for a long time while a
slow radio link carries a message.

A client like that, or a caller whose `telnet` or `ssh` session has no
limit of its own, is watched by TCP.  `Handler::started` turns on
keepalive for the connection of every handler.  After five minutes without
traffic the kernel asks the client's host whether the connection still
exists.  A host that is there answers by itself, however long its user is
silent.  If none answers, the kernel ends the connection about fifteen
minutes after it last heard from that host.  `webd`
([webd](../../webd/design/webd.md)) is not a handler, but it treats the
connections that stationd passes it in the same way.  Both call
`urf::tcp::end_if_gone_or_unread` with the times in
`internet_utils::serve::CLIENT_LIMITS`.

The wait is `urf::silence::unless_silent`, which `Lines` applies to each
line it reads.  `telnet` and `ssh` give a caller five minutes to log in,
and after that a session is ended by the program that serves it.

### When a client does not read

A client can also be there and send commands, but not read the answers.
TCP then holds back what the handler writes, and because the client's host
still answers the probes, keepalive does not end the connection.  A
handler would wait to write its next line for as long as the client liked.

`urf::tcp::end_if_unread` sets the time that TCP allows for this, which
for a client is 15 minutes (the `TCP_USER_TIMEOUT` option of Linux).  When
the client's host has accepted nothing for that long, although there is
something to send, the kernel ends the connection and the handler's write
fails.  A client that reads slowly is kept, because the time starts again
whenever it makes room for more.  The client is told nothing, because it
would not read that either.

`Handler::started` sets the limit on the connection of every handler, and
`webd` on each connection it is passed, in the same call that turns on
keepalive.  The limit is a property of the connection and not of a stream
wrapped around it, because the IMAP and FTP libraries take the connection
itself and do their own writing.  `ftp` sets it on its passive ports as
well, and the connections that carry files and listings inherit it from
them.  Fifteen minutes is about as long as Linux goes on sending to a host
that has vanished.  It is also longer than the five minutes after which
the node ends an idle session, unless the station or the user sets another
time, so a user who stops the output of a terminal for a while is seldom
cut off by it.

### When a client sends too much

A client of IMAP can send a literal, a string whose length it gives first
as `{65536}`, and it can do so before it has logged in.  `imap` takes at
most 64 KiB in one literal and 128 KiB in one command, because its
commands need only names, passwords and search text.  A longer literal is
refused with `BAD` and the limit before the client sends it, and the
connection goes on.  That is also the answer to an `APPEND` of a larger
message.  A smaller one is read and then answered with `NO`, since clients
cannot add messages to a mailbox.  The answer to the longer literal is
`BAD` and not `NO` because the IMAP library (`imap-next`) gives it, and
lets a server choose only its text.

A client can also send a literal without waiting for the server's consent
(`{65536+}`), although `imap` does not offer this.  If the literal is too
long, `imap` reads to the end of the command, keeps no more than 128 KiB of
it, and answers `BAD`.  It cannot answer sooner, because the client may
already be sending the literal, and lines of the literal would then be read
as commands.

A command that `imap` cannot read is answered with `BAD` as well, and the
connection goes on with the next one.  Such a command is unknown or
malformed, is over the 128 KiB, or has a line that ends without a CR.  The
answer has the tag of the command, or `*` in its place if the line does not
begin with a tag and a space.  There is no limit on how many such commands a
client may send, because they hold a connection no longer than `NOOP` does.

The other programs that take something long from a client are `smtp` and
`nntp`, which take a message up to a final `.`.  Both read it into an
`internet_utils::wire::IncomingMessage`, which has the size of the largest
message that `messagesd` takes.  When the message passes that size, what was
read of it is dropped, and so is the rest as it arrives.  After the final
`.`, `smtp` answers `552`
([email-address](../../mail/design/email-address.md), "The SMTP server") and `nntp` answers
`441`, and the connection goes on.

### FTP's passive ports

A client in passive mode opens a second connection for each file or
listing, to a port that the server names.  The range these ports come from
is `passive_ports` in the `ftp` block.  A range whose first port is above
its last is refused when the configuration is read, and so is one with
port 0, because a server that binds port 0 is given a port of the
kernel's choosing, which may be outside the range that the operator
opened in a firewall.  Every client has an `ftp` process of its own, and
all of them share the range without knowing of each other.

For each transfer the process picks a port of the range at random, binds
it and listens on it.  If another process has the port, the kernel refuses
it, and the next port up is tried, from the end of the range to its
beginning, until one is free or all have been tried.  The process listens
as part of the attempt because on Linux two sockets with `SO_REUSEADDR`
may both bind one port, and only the second to listen is refused.  Without
`SO_REUSEADDR` a port would be of no use for a minute after each transfer,
while its last connection is in the TIME-WAIT state.

A client may say `QUIT` while a file is still being sent.  `ftp` stays
until the transfer is complete.  It stays for up to five minutes if the
client opened a data connection and gave no command to use it.

## TLS

The handler does the TLS handshake.  If stationd did it, the encryption
would have to stay in stationd for as long as the connection lasts,
because the keys and counters of a TLS session are in the memory of the
process that made it.  stationd would then copy every byte of the
connection, and a handler could not offer STARTTLS, which begins a
handshake in the middle of a conversation that only the handler follows.

A listener whose address has a `tls` block gives its handler the three
`URF_TLS` variables.  `immediately` means that the client begins the
handshake as soon as it has connected, and the handler does the same
before it says anything.  `on-request` means that the conversation begins
in the clear, and the handler starts TLS when the client asks with the
protocol's own command.  FTP does the second, with `AUTH TLS`, and every
other protocol the first.  Without `URF_TLS` the handler has no
certificate and offers no TLS.

The certificate is the listener's own if its `tls` block names one, and
otherwise the station's.  When the station's certificate is a self-signed
one that stationd generates (`tls.auto_cert`), stationd writes it and its
key to `tls-cert.pem` and `tls-key.pem` in the directory of the services'
sockets, readable by the station's user alone, and replaces them each
time it starts.  Every listener then presents the same certificate,
whichever process serves it.  stationd loads each certificate once before
it listens, so a missing or damaged one is reported when the station
starts and not when the first client connects.

## Starting

stationd looks for a handler's program in the station's helper
directory, under the name of the protocol.  The helper directory is the
one that `station.libexec` names, or the directory of stationd's own
program if the station names none ([install-layout](install-layout.md)).
`stationd::handlers::listeners` makes the list of listeners from the
configuration: for each, its name, address, program, stanza and
certificate.  The name is the one under which stationd publishes the
port ([config](../config.md)): the protocol's, the service's,
`ttylink.operator`, or `spawn.` or `gateway.` followed by the name of
the block.  With the prefix, a block may be named `telnet` and still be
told from the station's own telnet port.  The listeners of services are
the TCP addresses in `Destinations`, the table by which `telnet` finds
the service again, so no address in the table is left without a
listener.  Making the list is a pure function, and so is the step from a
listener and the two addresses of a connection to the environment.

If the program cannot be started, stationd logs the reason and the
connection closes.  The listener stays, so a program that is installed
later is found by the next connection.

A listener has at most 1024 handlers running, and at most 32 of them serve
clients at one IP address.  An IPv6 address is counted by its first 64
bits, because a host is usually given a whole /64 and could otherwise
connect from as many addresses as it liked.  An IPv4 address mapped into
IPv6 is counted as the IPv4 address.  A connection beyond either number is
closed at once and logged.  Without the second bound, one host could open 1024
connections, keep each by sending a command now and then, and so shut
everybody else out of the protocol without knowing a password.  A limit on
the time to log in would not prevent this, because the host would only
connect again, and `nntp` serves readers who never log in.  Clients behind
one NAT, or behind a proxy on another machine, share the 32.

A client at a loopback address counts toward the 1024 and is not held to
the 32.  It is a program on this machine, usually a reverse proxy, and
every client of the proxy arrives from that one address.  A proxy on this
machine must limit its own clients, because the station cannot tell them
apart.

`internet_utils::serve::Places` applies both bounds.  `run_handlers` has one
for every listener that has handlers, and a place is free again when its
handler has ended.  The listeners for HTTP have no handlers.  stationd is
done with one of their connections as soon as it has passed it to `webd`, so
`webd` has a `Places` of its own for the connections that it serves
([webd](../../webd/design/webd.md)).

Each running handler takes two of stationd's own descriptors: its end of
the handler's station socket, and the one by which it learns that the
process has ended.  Many programs are started with a soft limit of 1024
open files (`RLIMIT_NOFILE`), which a single full listener would exceed.
stationd would then fail to accept connections, and also to start sessions
over the air and to reach packetd.  `serve::most_connections` therefore
raises the soft limit to the hard limit, which needs no privilege, and
works out how many connections the result has room for after 256
descriptors are kept back for everything else the program does.  stationd
divides that room equally among its listeners.  If it comes to fewer than
1024 for each, that smaller number is the bound, and stationd logs it when
it starts.  With `n` listeners, a hard limit of 256 + 2048 × `n` gives
each its 1024.

The rule is in `internet_utils::serve` because `webd` needs it too.  What a
connection costs is known only to the program that serves it, so each
program states that itself.

The raised limit is only for the program that raised it.  A program that
uses `select()` cannot use a descriptor above 1023, and it relies on the
soft limit never to be given one.  `urf::stationd::open_files` therefore
remembers the limit that it found before the raise, and
`stationd_session::programs::command`, from which `stationd` and `webd`
build every program that they start, sets it back in the child between
`fork` and `exec`.  Each program starts with the soft limit that `stationd`
was started with, and may raise it for itself, as `webd` does.

## Stopping

A handler exits when its conversation is over.  An exit status other than
0 is logged as a warning, so a client that hangs up or sends nonsense is
not a reason for one.

When stationd stops, it first stops accepting.  The handlers that are
running go on while the station waits for its sessions to end
([supervision](supervision.md)).  After that wait stationd sends SIGTERM
to each handler that is still there, waits up to twelve seconds for it
to exit, and kills it if it has not.  A `telnet` or `ssh` that is told
to stop first ends the program that it started.  It sends the program
SIGTERM, kills it if it is still there after five seconds, and gives its
last output up to five seconds more to reach the caller.  The rest of
the twelve is for closing the connection.  stationd does this for all of
them at once, and before it stops the services, so a handler can still
reach the services while it finishes.  A handler is in a process group
of its own, so an interrupt typed at stationd's terminal reaches
stationd alone and the order holds.

A handler whose stationd has died goes on until its conversation is over.
It is bound to its connection and not to stationd, and unlike a service
it leaves nothing behind that the next stationd would run into.

## The library

`internet_utils::handler` is the handler's side.  `Handler::started`
takes the connection from descriptor 0, reads the environment into typed
values (`Given`) and the stanza into its settings, loads the certificate,
connects to stationd, and sets up logging on standard error.  It also
turns on TCP keepalive, limits how long the client may leave what it is
sent unread, and keeps urgent data in line, so that every octet the client
sends is read in the order it was sent.  A variable that is missing or
malformed is an error that names it.  It points descriptors 0 and 1 at
`/dev/null` once it has the connection, so that closing the connection
closes it and nothing printed by accident reaches the client.

`Handler::serve` runs the conversation until it ends or SIGTERM arrives.
The conversation receives the connection as `Opened`: either `Secured`,
with the handshake done, or `Plain`, with the certificate to upgrade with
if TLS is on request.  A protocol without a command to start TLS turns
either into one stream with `Opened::into_connection`.

`Handler::serve` drops the conversation when SIGTERM arrives.  `telnet`
and `ssh` have a program to end first, so they use
`Handler::serve_until_stopped`, which cancels a token and waits for the
conversation to finish by itself.

The names of the variables are written in this one module.  stationd
makes the environment from the same `Given` that the handler reads back.

The module is in `internet-utils` and not beside `urf::service`, because
it needs the TLS that is there and `urf` depends on none of its users.

## What was not done

**The settings in a file, or on a descriptor of their own.**  A file
would have to be removed when the handler has read it.  A descriptor
would have to be written by stationd while the handler reads.  The
environment needs neither, a shell script can read it, and the block of a
protocol is far smaller than the 128 KiB that Linux allows one variable.

**The peer's addresses from the socket alone.**  A handler can ask the
kernel with `getpeername` and `getsockname`, and gets the same answer
apart from the form of an IPv4 address on an IPv6 socket.  A shell script
cannot, and a script is a fair way to write a small handler.

**The certificate and key as text in the environment.**  Other programs
of the same user can read a process's environment, and it is copied to
every program the handler starts.  A path gives away nothing.

**A process that serves many connections.**  It would save starting a
program for each, which matters for a protocol like HTTP whose clients
open many connections.  HTTP is therefore served by a service, `webd`,
to which stationd passes its connections
([webd](../../webd/design/webd.md)).  The protocols served by handlers
have few, long conversations or, like finger, are seldom used.
