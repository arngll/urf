# Keyboard to keyboard

ttylink is the station's operator port, described in
[session-manager.md](session-manager.md) 4.8.  The operator logs in over
SSH, each SSH channel is a slot, and stationd relays a call to a free
slot.  The programs `ssh` and `telnet` serve the operator's connection
and a caller's from the Internet, and join them to stationd's slots.  It
is configured by the `ttylink` block of the station configuration, which
4.8 also describes.  This document explains where the design comes from
and the choices behind it.  If the two differ, 4.8 governs.

## Problem

The oldest use of AX.25 is two operators typing at each other.  The
reference implementation is KA9Q NOS, and through it JNOS: a `TTYLINK`
server that answers a call on its own address and puts the caller in
front of whoever is at the station's console.

Without such a server, a caller who reaches the node gets a command
prompt, and the only way for people to talk to each other is
`services.chat`, which is a room.

The station is meant to replace the Linux daemon suite
([scope](scope.md)), so it needs this service.  What callers see on the
air should follow ham convention, and the convention here is NOS's.

## Placing a call and answering one

Placing a call needs nothing beyond the node.  `C KZ2X-4` at the node
prompt is an outbound call: `Next::Call(Called)` into `GatewayMode`,
which is a bidirectional line relay between the session's IO and a
circuit.  Any station that answers keyboard-to-keyboard on some SSID can
be reached from here this way, and the operator typing at this end sees
an ordinary keyboard-to-keyboard conversation.

Answering a call needs something that connects a caller who reaches
*this* station to a person.  That is all the talk service does.

## What JNOS does

`ttylink.c` is 212 lines and the whole service is in one function.
Its own comment is the design statement:

> This function handles all incoming "chat" sessions, be they TCP,
> NET/ROM or AX.25

`ttylhandle(s, type, p)` is given an accepted socket and a session type,
and works the same whichever of the three the call came in on.  Each of
the three listeners calls it:

* **TCP**: `ttylstart` listens on `IPPORT_TTYLINK`, 87
  (`socket.h:46`), and `ttylink_tcp` calls `ttylhandle` with type
  `TELNET`.
* **AX.25**: the receiver matches the frame's destination against
  the station's configured addresses (`ax25.c:840-880`): the
  interface call, the NET/ROM call, the alias, `Bbscall`, `Ccall`
  for the conference, and `Ttycall`.  A match on `Ttycall` sets
  `TTY_LINK`, and `ax25mail.c` spawns `ttylhandle` for it rather
  than the mailbox.
* **NET/ROM**: `nr4mail.c:51` spawns `ttylhandle` on an accepted
  NET/ROM circuit.

`Ttycall` is an ordinary AX.25 address, set with `ax25 ttycall <call>`
and unset by default (`ax25.c:91`).  The same dispatch compares it along
with `Bbscall` and `Ccall`.  In JNOS a caller chooses a service by *the
address they call*, whatever the transport.

With `TTYCALL_CONNECT`, an outbound AX.25 ttylink call uses `Ttycall` as
its *source* address (`socket.c:709-715`), so the far end sees the call
arrive from a ttylink SSID.  The SSID therefore identifies the service
at both ends of the circuit.

### Attended

One station-wide flag decides whether a call is answered.  `Attended`
defaults to true (`main.c:153`), the sysop sets it with `attended
on|off`, and `status` prints "The station is currently Attended."  There
is no list of operators, and the sysop does not accept each call.  An
unattended station refuses every call, and an attended one answers.

A refused caller is sent `SysopBusy`:

> The sysop is unavailable just now. Try again later.

Unless `TTYLINK_NO_INTERRUPTIONS` is set, the console gets `"\nWhile you
were busy %s called on %s"` with the peer and the time, plus
`log(s,"TTYLINK while unattended")`.  Both the caller and the sysop
therefore learn of a missed call.

`waitmsgtx` then waits up to twenty half-seconds for `socklen(s,1)` to
drain before closing, so the refusal reaches the caller ahead of the
disconnect.  Here packetd does this, because it sends the data still
queued on a session before it disconnects.

The mailbox has a second flag of its own, `MAttended` (`mboxcmd.c`),
so a sysop can be available to BBS users and not to raw ttylink
calls, or the reverse.

### Answering is a session, not an accept

An attended station allocates a console session immediately, with
`newsession(NULLCHAR, type, split)`, and the caller is connected whether
or not anyone is looking at it.  The operator is *told*, not asked:

```
\007Incoming %s session %u from %s on %s
```

This is a bell, the session type and number, the peer and the time.
Under UNIX or `TTYLINK_AUTOSWAP` the third argument is 1 and the console
switches to the new session.  Otherwise it is 3, which is `MASK_SPLIT`
plus `MASK_NOSWAP`: the screen is split, but the console stays on the
session the sysop was using.  Either way the conversation is a separate
session, so it does not interrupt whatever that session was doing.

The caller is sent a banner and the message of the day:

```
Welcome to TTY-Link at %s
```

and then the two type.  There is no prompt and no command set.

When the session table is full the caller gets `TooManySessions` and
the same drain-then-close.  That limit is the station's session
table, not a per-service one.

### The split screen is the interface

`ttylink <address> [port]` is the outbound command (`config.c:777`).  It
is `dotelnet` with `split = 1`: the port defaults to 87 and the session
is split.  `SPLITSCREEN` is described in the configuration headers as
"Needed for split, netrom split, and ttylink cmds".

The split is needed because both ends type at once.  What the far end
sends and what the operator is typing need separate parts of the screen,
or they interleave mid-line.  JNOS gives the session `crnl`, `edit` and
`echo` all on (`session.c:410`): a line at a time, locally edited and
echoed, in the bottom two rows, with the far end's text scrolling above.

### The BBS reaches it

A user already in the mailbox types `O` (`{ "operator", dochat }`,
`mailbox.c:1635`).  If `MAttended`, `dochat` runs the mailbox's own
telnet client against `Hostname` port 87 with the start message
`*** MBOX Chat with <name>`; otherwise it prints `SysopBusy`.  The
BBS reaches the talk service as a client, over the loopback, rather
than implementing a second copy of it.

## Talk is not chat

`services.chat` is a room: users join and part, everyone present
sees what anyone says, and `ChatLinkConfig` joins this room to rooms
on other nodes.  Its implementation is about a thousand lines, most of
it for user lists, join and part notices, link tasks and reconnection.

A keyboard-to-keyboard conversation is two parties on one circuit.  To
model it as a chat room of size two, we would have to turn off nearly
everything that makes it a room: the join notices, the links and the
user list.  The two are therefore separate services, and as the next
section says, talk does not belong inside the node at all.

JNOS separates them too: `Ccall` and `Ttycall` are different addresses
dispatched to different servers, and the conference is `convers.c`,
which shares nothing with `ttylink.c`.

## A service reached by address, outside the node

The session interface works as JNOS's dispatch does.  A listener is
registered by address, and an accepted circuit is the same whatever
transport it came over.  A talk service listening there answers over
AX.25, NET/ROM or ROSE without knowing which, which is `ttylhandle`'s
"be they TCP, NET/ROM or AX.25" with the `#ifdef`s removed.

Talk is therefore an operator port whose slots are in stationd, and
ubbnode has no `Next` variant or mode for it.  This keeps the operator's
terminal outside the node, where NOS has always had it.  A station that
wants talk writes a `ttylink` block, and one that does not leaves it
out.

A call has one of four outcomes:

1. **Someone can answer.**  stationd gives the call to a free slot of
   the operator's and relays: what the caller sends goes to the
   operator's terminal, and what the operator types goes back on the
   circuit.
2. **Nobody can answer.**  If the operator is not attached, the caller
   is told that the operator is away.  If every slot has a call, the
   caller is told that the operator is busy.  In both cases they are
   told to leave mail.  JNOS has one text for both, `SysopBusy`, because
   it has one flag.  stationd can tell the two cases apart, so it does.
3. **The service is not configured.**  Nothing registered that listener,
   so nothing answers at the address and packetd refuses the call as it
   does any unclaimed one.  This is JNOS with no `ax25 ttycall` set.
4. **The service is full.**  The configuration sets how many
   conversations the station will hold at once, and past that a caller
   is refused, not queued.  JNOS's equivalent is the console session
   table running out, which is a station-wide resource.  `slots` is a
   deliberate difference: it is a setting of this service alone.

### Who can answer

The operator is named in the service's own configuration.  Having the
sysop role, or an entry in the identity database, does not make someone
the operator.

JNOS does not need to name one.  `Attended` is one boolean for the whole
station, and the operator is whoever is sitting at its one console.  A
station whose operator connects over the network has to say who may do
so, and the `ttylink` block does.  The operator logs in under that name,
with the password or SSH key held in the identity database.

stationd also decides whether the operator *can* answer right now,
because it knows which slots are open and which are already in a
conversation.  Having no operator attached corresponds to turning
`Attended` off in JNOS.

### Being asked

An operator at the operator port is told of a call on the channel that
takes it.  JNOS rings a bell and prints one line naming the peer and the
time, and the operator switches to the session, or the console switches
for them.  stationd sends the same bell and line.

A call is not offered to an operator who is logged in to the node.  That
would be harder, because the notice would have to reach a session that
is blocked reading a line.  In JNOS this does not arise, because the
console session and the ttylink session are separate.  The TTY does
allow for it: `TtyWriter` is cloneable while `TtyReader` is uniquely
owned, so output can reach a session while a read is pending
([tty](../../urf/design/tty.md)).  The offer could be written without disturbing the
read, and the answer would be the next line typed.

## Line discipline

ttylink works a line at a time, as the node does and as JNOS's session
defaults do.  Over AX.25 at PACLEN 236, where a round trip takes several
seconds, sending each character as it is typed would cost too much, and
nothing in the path is built for it.

On radio, the caller's own terminal echoes what they type.  On telnet
and SSH, the TTY does ([tty](../../urf/design/tty.md)).  Talk adds nothing to this.
Lines from the far end interleave with the local operator's typing.

NOS's split screen does not belong here, because it is a property of the
terminal the operator types at.  JNOS could put it in the session
manager because the session manager was the operator's terminal.  Our
operator's terminal is at the other end of a socket.  stationd sends it
the interleaved stream, and a terminal program that wants two panes can
make them.

## The SSID is already spoken for

SSID 4 is the ttylink SSID by convention.  A station that answers
keyboard-to-keyboard answers there, and an operator calling one knows to
try it without being told.

The reference configuration, `docs/stationd/stations/kz2x/station.kdl`,
follows the convention: its `ttylink` block has `KZ2X-4`.  A chat room
should therefore not use that SSID.  The reference station runs no
`services.chat` at all, and the example in [config](../config.md) puts
chat on `-2`.

## Configuration

In the station configuration, as
[session-manager.md](session-manager.md) 4.8 gives it:

```kdl
ttylink {
    address ax25 "KZ2X-4"
    address netrom "KZTALK" quality=200
    address tcp "*" 87
    operator {
        address tcp "*" 9030
        callsign "KZ2X"
        slots 2
        busy "The operator is busy.  Leave mail for KZ2X at KZ2X."
        away "The operator is away.  Leave mail for KZ2X at KZ2X."
    }
}
```

The addresses are the same kinds as for every listener, so one list
covers what JNOS sets with `ax25 ttycall` and with its NET/ROM listener.
`slots` is the number of conversations it will hold at once.  `busy` and
`away` are the two texts that take the place of `SysopBusy`.

## The conference next door

Talk is two people; a conference is many.  JNOS provides the conference
with `convers.c` at `Ccall`, dispatched exactly as `Ttycall` is.  That
is the conference packet operators expect: channels joined by name or
number, slash commands, and an inter-host protocol that joins the
conferences of many nodes into a *network*
([convers](../../chatd/design/convers.md)).  The station also has
`services.chat`, a BPQ-style room with links of its own kind between
nodes.  It follows LinBPQ's CHATLINK, which is BPQ's alternative to
CONVERS.  The two are separate networks that do the same job, and a
station can run both and reach operators on either.

The conferences matter to talk only because of the address.  Both are
reached by command from the node prompt, and `ChatConfig` allows an
empty address list for that reason.  A conference therefore does not
need an SSID of its own, and `-4` can go to talk, as the convention has
it.

## What this is not

* Not chat, and not a conference, and not built on either.
* Not a split-screen client: the station relays a stream, and the
  panes belong to the terminal the operator types at.
* Not a terminal multiplexer: one conversation per circuit, with as
  many circuits as the station's limits allow.
* Not a replacement for mail.  A caller who finds nobody home is told to
  leave mail, which the BBS accepts and the operator reads.

## What LinBPQ does

The reference for this service is JNOS and not LinBPQ.  LinBPQ places
such a call but does not answer one.  It uses NOS's number for it.  Its
NET/ROM service table reserves 87 as `NTTY`, "Netrom TTY - Keyboard to
keyboard chat", 87 being `IPPORT_TTYLINK`, so an operator types
`C NTTY <node>`.  Nothing in the source answers service 87, which is
listed with the other reserved entries.

A connect that names a service is not a standard NET/ROM connect
request.  LinBPQ sends `L4CREQX`, opcode 8, "Paula's extension", with
the service number in the sequence bytes, which are zero in a plain
request.  Our `Opcode` knows 0x00 through 0x06, so if a LinBPQ operator
types `C NTTY` at this station, the stack refuses the request before any
service is reached, whatever answers at `-4`.

packetd does not implement this extension, which is private to LinBPQ.
A caller reaches talk by its SSID or its alias, as at a JNOS station,
and `NTTY` is not answered.
