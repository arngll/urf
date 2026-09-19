# Keyboard to keyboard

## Problem

The oldest use of AX.25 is two operators typing at each other.  The
Linux stack answers it with `ttylinkd`: a daemon that takes a
connection on the ttylink address and writes to whatever terminal the
operator is sitting at.  It is thin.  It has no idea whether anyone
is there, so a caller who reaches an empty shack waits at a circuit
that will never answer; it says nothing useful when it refuses; it
holds one conversation; and it has nothing to do with placing a call
the other way.

This station has no equivalent at all.  A caller reaching the node
gets a command prompt.  The only conversation between people is
`services.chat`, which is a room.

The station is meant to replace that daemon suite
([scope](scope.md)), so this is a gap rather than a new feature, and
the on-air surface should follow ham convention rather than invent
one.

## The missing half is answering

Placing the call already works.  `C KZ2X-4` at the node prompt is an
outbound call: `Next::Call(Endpoint)` into `GatewayMode`, which is a
bidirectional line relay between the session's IO and a circuit.  A
station that answers keyboard-to-keyboard on some SSID is reachable
from here today, and the operator typing at this end sees exactly
what a keyboard-to-keyboard conversation looks like.

What is missing is the other direction: a caller reaching *this*
station finds nothing that will put a person on the far end.  The
whole of the work is answering.

## Talk is not chat

`services.chat` is a room: users join and part, everyone present
sees what anyone says, and `ChatLinkConfig` joins this room to rooms
on other nodes.  The engine is about a thousand lines and most of it
is that: user lists, join and part notices, link tasks, reconnection.

A keyboard-to-keyboard conversation is two parties on one circuit.
Modelling it as a chat room of size two means suppressing the room --
no join notices, no links, no user list -- rather than using it.  The
two are separate services, and as the next section says, talk does
not belong inside the node at all.

## A service like any other, and a client of its own

LinBPQ answers this over NET/ROM alone.  Its service number rides
`L4CREQX`, handled in the NET/ROM transport layer, so an AX.25
connect never reaches it: on AX.25 an application is reached by its
callsign instead.  A keyboard-to-keyboard call is not a NET/ROM idea
and should not need one — it is a caller reaching an address, by
whatever protocol they got here on.

The session interface already says it that way.  A listener is
registered by address — `Ax25Listen`, `NetromListen`, `RoseListen`
— and a circuit is a circuit once it is taken.  A talk service
listening there answers on any of them without knowing which.

So talk is not a mode inside noded.  It is a client of the session
interface in its own right, the way noded is: it registers a
listener for the talk address, and `Accept` gives it a stream in
each direction — what arrived from the network comes to it, what it
sends goes to the far end.  That is the shape of our own `ttylinkd`,
and it puts the operator's terminal where the Unix daemon always had
it: in the daemon, not in the node.

This keeps the node out of it.  noded does not gain a `Service`
variant, a `Next` variant, or a mode; a station that wants talk runs
the client, and a station that does not, does not.

Answering has three outcomes, and the design lives in the difference
between them:

1. **Someone can answer.**  The client offers the call to an
   operator it has a terminal for.  On accept it relays: what
   `Accept` hands it goes to the terminal, what the terminal types
   goes back on the stream.
2. **Nobody can answer.**  Either nobody is logged in who may, or
   the one who may is in the middle of something.  The caller is
   told which -- the operator is busy, or nobody is home -- and told
   to leave mail.  This is the case `ttylinkd` handles worst and the
   one a caller meets most often.
3. **The service is not configured.**  No client registered that
   listener, so nothing answers at the address and the engine
   refuses the call as it does any unclaimed one.
4. **The service is full.**  A station says how many conversations
   it will hold at once, and past that a caller is refused rather
   than queued: the listener's backlog bounds what waits, and the
   client bounds what it takes.

### Who can answer

The operators are named in the client's own configuration, not the
sysop role and not everyone the identity database knows.

Whether one of them *can* answer right now is the client's question
too: it knows which terminals it holds and which are already in a
conversation.  A caller who arrives when they are all busy is told
so, which is a different answer from nobody being there, and the
caller should be able to tell them apart.

### Being asked

How an operator is told a call is waiting is the client's business,
and a client whose operators sit at its own terminals has no more to
answer than that.

A client that instead wants to reach an operator already logged in
to the node meets the harder version: the offer has to arrive at a
session that is blocked reading a line.  The TTY provides for it --
`TtyWriter` is cloneable while `TtyReader` is uniquely owned,
precisely so output can reach a session while a read is pending
([tty](tty.md)) -- so the offer can be written without disturbing
the read, and the answer is the next line typed.

`src/apps/tty.rs` is built and holds that split, and nothing outside
it uses either type: every session still runs on `session::Io`.  A
good abstraction going unadopted is its own problem (`usrv-y69`),
and it is what this second path waits on.

## Line discipline

A line at a time, as the node already is.  Over AX.25 at PACLEN 236
with multi-second round trips, character-at-a-time is the wrong
trade, and nothing in the path is built for it.

Echo is the caller's own terminal's job on radio and the TTY's on
telnet and SSH, which [tty](tty.md) settles; a talk mode adds
nothing.  Lines from the far end interleave with the local
operator's typing.  A split-screen display belongs to whatever the
operator is typing at, not to the station: what crosses the circuit
is the interleaved stream, and a terminal program that wants two
panes can make them.

## The SSID is already spoken for

SSID 4 is the ttylink SSID by convention: a station that answers
keyboard-to-keyboard answers there, and an operator calling one
knows to try it without being told.

The reference configuration already reserves it.
`docs/stations/kz2x/noded.kdl` spawns `ttylinkd` at `KZ2X-4` and
says why in a comment: the BSD ntalk chat request, one conversation
per call, "not the node's chat, which is a room several callers
share".  That station runs no `services.chat` at all, and the
example in [config](../config.md) puts chat on `-2`.  So the address
a talk service wants is the address the station already means by it,
and the work here is to answer at `-4` with a daemon of our own
rather than spawn the Linux one per call.

What has drifted is the running playground, which put
`services.chat` on `KZ2X-4` — that is the repurposing, and it should
follow the reference rather than the other way about.
[scope](scope.md) says to bias toward convention on the on-air
surface, and the reference already does.

## Configuration

Its own file, as usrv and noded have their own, naming the session
interface it is a client of and the addresses it answers at:

```kdl
daemon {
    address unix "/run/ukza/sessions.sock"
}

talk {
    address ax25 "KZ2X-4"
    address netrom "KZTALK" quality=200
    at-once 2
}
```

The addresses are the same kinds every listener takes, which is what
makes talk reachable over AX.25 and NET/ROM alike.  `at-once` is how
many conversations it will hold; past that a caller is refused
rather than queued.  The operators who may answer, the texts a
caller sees while a call is offered and when it is refused, and how
long it is offered before it is refused belong here too.

## The conference next door

Talk is two people; a conference is many.  The station's answer to
the second is `services.chat`, a BPQ-style room with bespoke links
between nodes.  The conference packet operators actually expect is
CONVERS, of the NOS and JNOS lineage: channels joined by name or
number, slash commands, and an inter-host protocol that makes a
conference a *network* rather than one node's room.  LinBPQ's own
CHATLINK, which the current chat follows, is BPQ's alternative to
it.

CONVERS does not displace the chat that is here: CHATLINK reaches
BPQ neighbours and works, and the two are separate conference
networks that happen to do the same job.  A station can run both and
reach operators on either.  That is its own epic and not this one.

It matters here only for the address.  Both conferences are reached
by command from the node prompt — `ChatConfig` already allows an
empty address list for exactly that — so a conference does not need
an SSID of its own, and `-4` can go back to the service the
convention names.

## What this is not

* Not chat, and not a conference, and not built on either.
* Not a split-screen or full-screen client.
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
4. **Naming.**  `ttylink`.  LinBPQ calls it NTTY, but only over
   NET/ROM and only to place the call.
5. **Where chat goes.**  It does not much matter, since only the
   playground put chat on `-4`; `-6` or another SSID that is not the
   ttylink one.

The TTY is a prerequisite: `usrv-y69`, which puts sessions on
`TtyReader`/`TtyWriter` instead of `session::Io`.  `src/apps/tty.rs`
is built and nothing uses it yet, and an offer cannot reach a
blocked reader until something does.

## Does LinBPQ do this?

It places the call and does not answer it.  Its NET/ROM service
table reserves 87 as `NTTY`, "Netrom TTY - Keyboard to keyboard
chat", so an operator types `C NTTY <node>`; nothing in the source
answers service 87, which sits among the other reserved-for entries.

How it asks matters to us.  A connect naming a service is not a
NET/ROM connect request: LinBPQ sends `L4CREQX`, opcode 8, "Paula's
extension", with the service number in the sequence bytes a plain
request leaves zero.  Our `Opcode` knows 0x00 through 0x06, so a
LinBPQ operator typing `C NTTY` at this station is refused by the
stack before any service is reached, whatever answers at `-4`.
`usrv-vpx.5` holds that question: whether to speak an extension
LinBPQ invented, or to let a caller reach talk by its SSID and its
alias and leave `NTTY` unanswered between the two stacks.
