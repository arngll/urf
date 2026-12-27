# CONVERS

## Problem

The station's own conference is `services.chat`, a room that is linked
to other BPQ nodes by LinBPQ's CHATLINK.  (Talk, from one keyboard to
another, is a separate service: see
[keyboard-to-keyboard](../../stationd/design/keyboard-to-keyboard.md).)

CONVERS is another conference network, which comes from NOS and JNOS.
Operators who are used to it expect numbered channels, slash commands,
and a host-to-host protocol that joins the conferences of many nodes
into one network.  CONVERS and chat do the same job with different
protocols, so a station that runs both reaches the operators on either
network.

## What is on the wire

This description was read from `convers.c` in JNOS 2.0q, because that is
the implementation operators run.

Everything is a line of text.  A line beginning with `/` is a command.
Any other line is what the user said, and goes to their channel.

### Host commands

A host-to-host command is a line beginning with `/` and then the two
bytes `0xFF 0x80`, followed by a four-letter verb and its fields.  No
terminal sends those two bytes, so they distinguish a host command from
a user typing `/who`.  They are written below as `/..` for readability.

| Line | Meaning |
| --- | --- |
| `/..HOST <name> <rev>` | The greeting, which identifies the peer.  Only the name is required.  If a host sends no name, or the far end declines it, the far end hangs up. |
| `/..USER <user> <host> <timestamp> <fromchan> <tochan> [text]` | A user appeared, moved channel, or left.  `fromchan` and `tochan` say which, with -1 for nowhere, so a join is from -1 to the channel and a leave is from the channel to -1.  A user announced again on the channel they are already on is ignored.  The whole conference learns of a user this way. |
| `/..CMSG <user> <channel> <text>` | What a user said, to everyone on a channel. |
| `/..UMSG <from> <to> <text>` | What a user said to one other user, wherever they are. |
| `/..UDAT <user> <host> <text>` | A user's personal data, so `/who` elsewhere can show it.  `@` alone in place of the text means that the user has none. |
| `/..INVI <from> <to> <channel>` | An invitation to a channel. |
| `/..TOPI <by> <host> <timestamp> <channel> <text>` | A channel's topic.  We ignore it. |
| `/..LOOP <host> <looped> <via>` | Loop detection.  `<host>` sends it when a user at the host `<looped>` arrives on this link while users there are already heard through the neighbor `<via>`.  Both ends then drop the link. |
| `/..PING` | Answered with `/..PONG -1`. |

Names, hosts and text are octets, which go to the members here and to the
other hosts as they arrived, whether or not they are UTF-8
(`docs/design/octets.md`).  Names and hosts are truncated to ten
characters, of which an octet that is not UTF-8 is one, and two of them
are the same if they differ only in the case of ASCII letters.  The
fields are separated by ASCII white space, so a name or a host cannot
contain any.  A line
that lacks a name it needs is ignored here, and so is a message or
invitation from a user nobody has announced on a link whose host has not
greeted us, because nothing says which host the user is at.

### User commands

A user's line beginning with `/` is one of these commands: `?`, `bye`,
`channel`, `exit`, `help`, `invite`, `msg`, `name`, `personal`, `quit`,
`version`, `who`, `write`.  A command may be shortened to a prefix,
which stands for the first command in this order that begins with it, as
in JNOS's `process_commands`.  So `/w` is `who`, and `/` alone is `?`.
`exit` and `quit` are the same as `bye`, and `write` is the same as
`msg`.  JNOS also has `links`, `sounds` and `verbose`, which we do not
have.  The commands are defined in
`ubbnode/src/session/mode/definitions/convers.kdl` and bound to
`ConversCommands`, as chat's are to `ChatCommands`.

Before a caller has given a name they may use only `name`, `help` and
`bye`, because the conference asks who you are before it will let you
speak.

A caller who enters from the node prompt is already known by callsign,
and is signed on under it on channel 0, in upper case and with the SSID,
so that two stations of one operator have different names.  JNOS too
signs a mailbox user on without asking for a name (`mbox_converse`).
The caller can change the name with `name`.  If someone at this host
already goes by that callsign, whether it is their own callsign or the
name they gave, the caller is not signed on under it and must choose
another name.  `name` takes the first word it is given, as JNOS does,
and keeps no more than ten characters of it, so that everyone here and
elsewhere knows the caller by the same name.  The answer says what the
name is.  `msg` and `invite` cut the name they are given to the same
length.  `name` refuses a name that someone else here goes by, for the
same reason: messages and invitations are addressed by name.  A circuit
that reaches the conference at the conference's own address is asked for
a name instead, unless its caller is one of the hosts in
`services.convers.link`, which gets a link and no prompt.

A member here is one session.  Two sessions of the same address are two
members, each with a name and a channel of its own, and either can leave
without the other.  The other hosts know a member only by name, so a
caller who has not given one yet is not announced to them.  Giving the
first name announces the caller, on the channel they are on by then.

JNOS takes `name` only before a caller has one, and the wire has no
command for a rename.  Here `name` can be used again, and the change is
sent as the old name leaving the channel and the new one joining it.
Every other host learns of the new name that way.  The members of the
caller's channel here are shown `*** W1AW is now hiram.` instead.  They
are shown nothing when a member changes only their personal data, which
`/who` gives.

### Channels

A channel is a number.  `/channel` with no argument says which one you
are on.  With an argument it moves you, and the conference tells
everyone with a `USER` line naming the channel you left and the one you
joined.  The default is channel 0.

A name may be mapped onto a number in the configuration, and `/channel
<name>` is then accepted.  The argument is tried as a name first, and
then read as a number.  Names are a local convenience, and only the
number is sent between hosts.

## Model

A conference is a set of rooms and the users in them, and
`services.chat` keeps the same thing.  In CONVERS the rooms are shared
across the network: a user on another host is in a room here, and what
happens here is reported to the hosts we link to.

The two therefore share the code that keeps track of the callers here
and the rooms they are in, `chatd::hub::Hub`, but not the protocol
code.  Each conference keeps its own record of the users who are
elsewhere, chat in its `Server` and CONVERS in its `Conference`.

## Where it answers

Both conferences are reached by command from the node prompt.  The
address list of each may be empty in the configuration (`ChatConfig` and
`ConversConfig`), so neither needs an SSID of its own, and `-4` is free
for talk
([keyboard-to-keyboard](../../stationd/design/keyboard-to-keyboard.md)).

A CONVERS host link is a circuit to another host, whose address is in
the configuration like any other.

## How it is built

CONVERS has the same parts as `services.chat`.  Like chat, it is reached
from the node prompt as well as from the air, because the users of the
station that hosts the conference must be able to reach it too.

| Piece | Where |
| --- | --- |
| The conference: who is on which channel, here and elsewhere | `chatd/src/convers/conference.rs`, sans-IO |
| The wire | `chatd/src/convers/protocol.rs`, sans-IO |
| The task that owns the conference, and one task per link | `chatd/src/convers/task.rs`, which owns a `chatd::hub::Hub` |
| A caller's mode, which subscribes and asks through `chatd-client` | `ubbnode/src/session/mode/convers.rs` (`ubbnode convers`) |
| `CONVERS` at the node prompt | `ubbnode/src/node/definitions/convers.kdl`, `Enter` |
| A caller from the air | `Service::Convers` in stationd's destinations table; if the caller is a configured link, stationd passes the call to `chatd`, whose `convers::Handle::answer` takes the circuit |
| Its configuration | `services.convers` |

One task in `chatd` owns the conference and every link, so nothing is
shared and there are no locks.  Each caller has a `ubbnode convers`
process, which subscribes to `convers/`, asks `chatd` to join
`convers/<channel>` ([conferences](conferences.md)) and formats what it
hears.  The task hears everything its members
say and relays it on its links, and it publishes what the links say.
`Conference` returns the lines to be sent and the task sends them,
which keeps the conference itself free of IO.

A caller leaves with `/bye`.  The mode leaves the channel and returns
the caller to the node prompt, and the conference publishes `Departed`.
A caller who then enters CONVERS again rejoins the same channel under
the same name, and is shown the output of `/who`.

A link and a caller arrive in the same way, at the conference's address,
and stationd tells them apart by who is calling.  A caller whose address
is in `services.convers.link` is a host, and its call goes to `chatd` at
once.  Any other caller is a person and gets a `ubbnode
convers` process, so a host that is not configured here cannot link to
this one.  On a link, a line without the mark is ignored.  The members
of a host are recorded under the name in its greeting, and not under the callsign
it was called at, which the wire never uses.

The protocol as read from JNOS leaves nine things unsaid that a running
station depends on:

* **A host line ends with CR.**  CR is what ends a line on the air, and
  it is what we send.  A conference host reaches a station the way a
  person does, and one that takes only CR for the end of a line would
  never read a greeting that ended in LF.  The task itself accepts CR,
  LF or both from the far end.
* **Each end greets the other.**  A link greets the far end as it comes
  up, and a host that is greeted answers with its own name, once.
  Without the answer, only one of the two learns who it is talking to,
  and the other cannot tell that host's members from anyone else's when
  the link drops.
* **Two stations that each link to the other are linked twice.**
  Everything said would cross both circuits and arrive twice.  One of
  the two is therefore a spare, on which nothing is said: the one that
  the host with the higher name opened.  Each end can work that out from
  the two greetings alone, so both choose the same circuit without
  asking each other.  The spare is kept open, because if it were closed,
  the station that opened it would only open it again.  Which host
  opened a link is recorded separately from whether our greeting has
  gone out on it.  We also greet a host that called us, in answer to its
  greeting.  If having sent a greeting made that link count as one we
  opened, the two ends would choose different spares whenever the far
  end's greeting arrived first.
* **A host is told who is here when it greets.**  As in JNOS
  (`convers.c`, the `HOST` command), the answer to a greeting includes a
  `USER` line from -1 for every member here and every member heard
  through another link, and a `UDAT` line after it for each one who has
  personal data.  This is the only way a host learns who is in the
  conference when its link comes back after a drop.
* **Personal data is sent when it is set and when its owner appears.**
  Every host is sent a `UDAT` line when a member here sets or clears
  their data with `/personal`.  A member who joins with data already set,
  as one does who left with `/bye` and came back, is announced with a
  `USER` line and then a `UDAT` line.  So is a member who changes name,
  because the other hosts take the new name for a new user.  A move to
  another channel changes nothing about the data, and no `UDAT` is sent
  for it.
* **Nobody is lost when a link goes down and its spare is still up.**
  The spare is used from then on, and everyone who was heard through the
  link is recorded as heard through the spare.  A link also counts as
  going down when a host that called us hangs up, just as when a link we
  opened ends.
* **A link is not subject to the idle timeout.**  A link's circuit is
  held by `chatd` and not by a session, so it is never timed out as
  an idle caller is.  Hosts send nothing when nobody talks, so the
  timeout would drop every quiet link after five minutes.
* **What one host sends is relayed to the others.**  This covers a
  member's arrival, move or leave, what they say on a channel, a message
  or invitation to someone elsewhere, and their personal data.  All of
  it is relayed to every other host, and never back down the link it
  came on, as JNOS's `h_user_command` does through
  `send_user_change_msg`.  Without this, a chain of hosts would not be
  one conference.  Each member elsewhere is recorded with the link they
  were heard through.  When a link goes down, everyone heard through it
  is removed, whatever host they are at, and the other hosts are told
  they left.  An arrival that is already known here is not relayed,
  which stops a repeated `USER` line from going round.  A channel line
  has nothing in it that would let a host recognize a repeat, so a cycle
  of hosts would pass it round forever.  The next point is what prevents
  that.
* **A cycle of links is found and broken, as JNOS does.**  JNOS's
  `h_user_command` calls it a loop when a member at a host arrives
  through one neighbor while someone at that host is already heard
  through another.  It then answers
  `/..LOOP <us> <host> <other neighbor>` down the link the arrival came
  on and closes that link, and we do the same and log it.  A host that
  receives `LOOP` closes the link it came on.  Hearing our own name from
  another host is also treated as a loop.  Hearing the same member on
  two links to one neighbor is not, because those are a link and its
  spare, and both carry the member list until the greetings have settled
  which is the spare.  When a link we opened is closed as a loop, we do
  not open it again at once.  We wait a minute, then twice as long each
  further time, up to ten minutes, and the wait starts over once a link
  stays up ten minutes.  A triangle configured on purpose therefore
  settles with one of its links down and quiet.  A circuit that called
  us and is closed as a loop is hung up, and is not left at the node
  prompt.

## What this is not

* CONVERS does not replace `services.chat`, because CHATLINK is what
  reaches BPQ neighbors.
* CONVERS is not a gateway between the two conference networks.  Whether
  a message should cross from one to the other is a separate question,
  and it should not be settled by accident.
