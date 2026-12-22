# Keyboard to keyboard

ttylink is stationd's operator port, described in
[session-manager.md](session-manager.md) 4.8.  The operator logs in to
stationd over SSH, each SSH channel is a slot, and stationd relays a
call to a free slot itself.  The configuration is 4.8's `ttylink` block
in the station configuration.  This document explains where the design
comes from and the choices behind it.  If the two differ, 4.8 governs.

## Problem

The oldest use of AX.25 is two operators typing at each other.  The
reference implementation is KA9Q NOS, and through it JNOS: a `TTYLINK`
server that answers a call on its own address and puts the caller in
front of whoever is at the station's console.

Without such a server, a station has no equivalent at all.  A caller
reaching the node gets a command prompt, and the only conversation
between people is `services.chat`, which is a room.

The station is meant to replace the Linux daemon suite
([scope](scope.md)), so this is a gap rather than a new feature.  The
on-air surface should therefore follow ham convention rather than invent
one, and the convention here is NOS's.

## Placing a call and answering one

The node already places the call.  `C KZ2X-4` at the node prompt is an
outbound call: `Next::Call(Endpoint)` into `GatewayMode`, which is a
bidirectional line relay between the session's IO and a circuit.  A
station that answers keyboard-to-keyboard on some SSID is reachable from
here this way, and the operator typing at this end sees exactly what a
keyboard-to-keyboard conversation looks like.

The other direction needs something that will put a person on the far
end when a caller reaches *this* station.  The whole of the talk service
is answering.

## What JNOS does

`ttylink.c` is 212 lines and the whole service is in one function.
Its own comment is the design statement:

> This function handles all incoming "chat" sessions, be they TCP,
> NET/ROM or AX.25

`ttylhandle(s, type, p)` takes an accepted socket and a session type
and does not care which of the three brought it.  The three
listeners hand it the same thing:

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

`Ttycall` is an ordinary AX.25 address, set with `ax25 ttycall
<call>` and unset by default (`ax25.c:91`).  It sits beside
`Bbscall` and `Ccall` in the same dispatch.  In JNOS a service is
reached by *being called at its address*, and the transport is not
part of the question.

With `TTYCALL_CONNECT`, an outbound AX.25 ttylink call uses
`Ttycall` as its *source* address (`socket.c:709-715`), so the far
end sees the call arrive from a ttylink SSID.  The SSID names the
service at both ends of the circuit.

### Attended

One station-wide flag decides whether a call is answered.  `Attended`
defaults to true (`main.c:153`), the sysop sets it with `attended
on|off`, and `status` prints "The station is currently Attended."  There
is no roster of operators and no per-call accept: an unattended station
refuses, and an attended one answers.

A refused caller is sent `SysopBusy`:

> The sysop is unavailable just now. Try again later.

Unless `TTYLINK_NO_INTERRUPTIONS` is set, the console gets
`"\nWhile you were busy %s called on %s"` with the peer and the time,
plus `log(s,"TTYLINK while unattended")`.  A missed call is therefore
not silent at either end.

`waitmsgtx` then waits up to twenty half-seconds for `socklen(s,1)`
to drain before closing, so the refusal reaches the caller ahead of
the disconnect.  packetd already does this for us, because a session's
goodbye waits.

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

This is a bell, the session number, the peer and the time.  Under UNIX
or `TTYLINK_AUTOSWAP` the third argument is 1 and the console switches
to the new session.  Otherwise it is 3, which is `MASK_SPLIT` plus
`MASK_NOSWAP`: the screen is split, but the sysop stays where they are.
Either way the conversation is a separate session, so it never has to
reach a console that is in the middle of something.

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

A keyboard-to-keyboard conversation is two parties on one circuit.
Modeling it as a chat room of size two means suppressing the room (no
join notices, no links, no user list) rather than using it.  The two are
separate services, and as the next section says, talk does not belong
inside the node at all.

JNOS separates them too: `Ccall` and `Ttycall` are different addresses
dispatched to different servers, and the conference is `convers.c`,
which shares nothing with `ttylink.c`.

## A service reached by address, outside the node

The session interface works as JNOS's dispatch does.  A listener is
registered by address, and once a circuit is taken it is the same
whatever brought it.  A talk service listening there answers over AX.25,
NET/ROM or ROSE without knowing which, which is `ttylhandle`'s "be they
TCP, NET/ROM or AX.25" with the `#ifdef`s removed.

So talk is not a mode inside ubbnode.  It is stationd's operator port,
which keeps the operator's terminal in the daemon rather than in the
node.  NOS has always had it there.  ubbnode therefore does not gain a
`Next` variant or a mode.  A station that wants talk writes a `ttylink`
block, and one that does not leaves it out.

Answering has four outcomes, and the design is in the difference between
them:

1. **Someone can answer.**  stationd gives the call to a free slot of
   the operator's and relays: what the caller sends goes to the
   operator's terminal, and what the operator types goes back on the
   circuit.
2. **Nobody can answer.**  Either the operator is not attached, or
   every slot has a call.  The caller is told which, that the operator
   is away or is busy, and told to leave mail.  JNOS has one text for
   both, `SysopBusy`, because it has one flag.  We distinguish them
   because we know more.
3. **The service is not configured.**  Nothing registered that listener,
   so nothing answers at the address and packetd refuses the call as it
   does any unclaimed one.  This is JNOS with no `ax25 ttycall` set.
4. **The service is full.**  A station says how many conversations it
   will hold at once, and past that a caller is refused rather than
   queued.  JNOS's equivalent is the console session table running out,
   which is a station-wide resource rather than a setting.  `slots` is a
   deliberate difference.

### Who can answer

The operator is named in the service's own configuration.  It is not the
sysop role, and not everyone the identity database knows.

This is more than JNOS has.  `Attended` is one boolean for the whole
station, and the operator is whoever is sitting at the console.  Because
there is one console, the question of which operator does not arise.  A
station that answers over the network has to name who may, and the
service's own block does it.  An operator connecting logs in under that
name, with the password or SSH key the identity database holds.

Whether the operator *can* answer right now is stationd's question too,
because it knows which slots are open and which are already in a
conversation.  A caller who arrives when they are all busy is told so,
which is a different answer from nobody being there, and the caller
should be able to tell them apart.  Nobody attached is our `Attended`
off.

### Being asked

An operator at the operator port is told of a call on the channel that
takes it.  JNOS rings a bell and prints one line naming the peer and the
time, and the operator switches to the session, or the console switches
for them.  stationd sends the same bell and line.

Reaching an operator already logged in to the node would be harder, in a
way JNOS does not meet.  In JNOS the console session and the ttylink
session are separate, so a notice never has to reach a session that is
blocked reading a line.  Ours would.  The TTY provides for it:
`TtyWriter` is cloneable while `TtyReader` is uniquely owned, precisely
so output can reach a session while a read is pending ([tty](tty.md)).
The offer can be written without disturbing the read, and the answer is
the next line typed.  Every session uses that split.

## Line discipline

ttylink works a line at a time, as the node already does and as JNOS's
session defaults do.  Over AX.25 at PACLEN 236 with multi-second round
trips, character-at-a-time is the wrong trade, and nothing in the path
is built for it.

On radio, echo is the job of the caller's own terminal, and on telnet
and SSH it is the TTY's, which [tty](tty.md) settles.  A talk mode adds
nothing.  Lines from the far end interleave with the local operator's
typing.

The split screen is the part of NOS's answer that does not belong here.
It is a property of the terminal the operator types at, not of the
station.  What crosses the circuit is the interleaved stream, and a
terminal program that wants two panes can make them.  JNOS could put it
in the session manager because the session manager was the operator's
terminal.  Ours is across a socket, so the operator's client owns the
panes and the daemon owns the stream.

## The SSID is already spoken for

SSID 4 is the ttylink SSID by convention.  A station that answers
keyboard-to-keyboard answers there, and an operator calling one knows to
try it without being told.

The reference configuration, `docs/stationd/stations/kz2x/station.kdl`,
answers there: its `ttylink` block has `KZ2X-4`.  This is not the node's
chat, which is a room several callers share.  That station runs no
`services.chat` at all, and the example in [config](../config.md) puts
chat on `-2`.  [scope](scope.md) says to bias toward convention on the
on-air surface, and the reference already does.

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

The addresses are the same kinds every listener takes, so talk is
reachable over AX.25 and NET/ROM alike: `ax25 ttycall` and the NET/ROM
listener are in one list.  `slots` is how many conversations it will
hold, and past that a caller is refused rather than queued.  `busy` and
`away` are `SysopBusy` split in two.

## The conference next door

Talk is two people; a conference is many.  JNOS provides the conference
with `convers.c` at `Ccall`, dispatched exactly as `Ttycall` is.  That
is the conference packet operators expect: channels joined by name or
number, slash commands, and an inter-host protocol that makes a
conference a *network* rather than one node's room
([convers](../../ubbnode/design/convers.md)).  The station's other
answer is `services.chat`, a BPQ-style room with bespoke links between
nodes. It follows LinBPQ's CHATLINK, which is BPQ's alternative to
CONVERS.

CONVERS does not displace the chat that is here.  CHATLINK reaches BPQ
neighbors and works, and the two are separate conference networks that
happen to do the same job.  A station can run both and reach operators
on either.

It matters here only for the address.  Both conferences are reached by
command from the node prompt, and `ChatConfig` already allows an empty
address list for exactly that.  A conference therefore does not need an
SSID of its own, and `-4` can go to the service the convention names.

## What this is not

* Not chat, and not a conference, and not built on either.
* Not a split-screen client: the station relays a stream, and the
  panes belong to the terminal the operator types at.
* Not a terminal multiplexer: one conversation per circuit, with as
  many circuits as the station's limits allow.
* Not a replacement for mail.  A caller who finds nobody home is
  told to leave mail, which the BBS already takes.

## What was ruled

Owner, 2026-09-19:

1. **Who may answer.**  The operators are configured with the
   service.  Not the sysop role, and not everyone the identity
   database knows: the block names them.
2. **What a missed call leaves.**  Mail.  The BBS already takes it,
   and the operator already reads it.
3. **Interruptibility.**  No.  A session in the middle of something
   is not asked; the caller is told the operator is busy.  So the
   answer a session gives about itself is one a caller sees, which
   makes the refusal text part of the service rather than a log line.
4. **Naming.**  `ttylink`.
5. **Where chat goes.**  It does not much matter, since only the
   playground put chat on `-4`; `-6` or another SSID that is not the
   ttylink one.

Owner, 2026-09-19, on the reference: JNOS, not LinBPQ.

## What LinBPQ does

LinBPQ places the call and does not answer it, and it uses NOS's number
for it.  Its NET/ROM service table reserves 87 as `NTTY`, "Netrom TTY -
Keyboard to keyboard chat", 87 being `IPPORT_TTYLINK`, so an operator
types `C NTTY <node>`.  Nothing in the source answers service 87, which
sits among the other reserved-for entries.

A connect naming a service is not a NET/ROM connect request.  LinBPQ
sends `L4CREQX`, opcode 8, "Paula's extension", with the service number
in the sequence bytes a plain request leaves zero.  Our `Opcode` knows
0x00 through 0x06, so if a LinBPQ operator types `C NTTY` at this
station, the stack refuses the request before any service is reached,
whatever answers at `-4`.

This is an interop question about one neighbor's private extension, not
a question about what ttylink is.  packetd does not speak the extension
LinBPQ invented.  A caller reaches talk by its SSID and its alias, the
way JNOS and every other station does, and `NTTY` stays unanswered
between the two stacks.
