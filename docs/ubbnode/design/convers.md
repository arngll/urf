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
| `/..TOPI <channel> <host> <timestamp> <by> <text>` | A channel's topic. |
| `/..LOOP <host>` | Loop detection.  A host that sees its own name has found a cycle and drops the link. |
| `/..PING` | Answered with `/..PONG -1`. |

Names and hosts are truncated to ten characters.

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

`name` is the only command a caller may use before they have given a
name, because the conference asks who you are before it will let you
speak.

A caller who enters from the node prompt is already known by callsign,
and is signed on under it, in lower case and without the SSID, on
channel 0.  JNOS signs on a mailbox user in the same way
(`mbox_converse`).  The caller can change the name with `name`.  If
someone at this host already goes by that callsign, whether it is their
own callsign or the name they gave, the caller is not signed on under it
and must choose another name.  `name` refuses a name that someone else
here goes by, for the same reason: messages and invitations are
addressed by name.  A circuit that reaches the conference at the conference's
own address is asked for a name instead, because another host arrives
that way too, and it is treated as a person until it sends the two bytes
that mark a host.

JNOS takes `name` only before a caller has one, and the wire has no
command for a rename.  Here `name` can be used again, and the change is
sent as the old name leaving the channel and the new one joining it.
The caller's channel and every other host learn of the new name that
way.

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
and the rooms they are in, `stationd::hub::Hub`, but not the protocol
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
| The conference: who is on which channel, here and elsewhere | `stationd/src/convers/conference.rs`, sans-IO |
| The wire | `urf/src/convers/protocol.rs`, sans-IO |
| The component that owns the conference, and one task per link | `stationd/src/convers/task.rs`, which owns a `stationd::hub::Hub` |
| A caller's mode, which subscribes and asks through `Conferences` on the station socket | `ubbnode/src/session/mode/convers.rs` (`ubbnode convers`) |
| `CONVERS` at the node prompt | `ubbnode/src/node/definitions/convers.kdl`, `Enter` |
| A caller from the air | `Service::Convers` in stationd's destinations table |
| Its configuration | `services.convers` |

The component in stationd owns the conference and every link, so nothing
is shared and there are no locks.  Each caller has a `ubbnode convers`
process, which subscribes to `convers/`, joins `convers/<channel>`
through `Conferences`
([session-manager.md](../../stationd/design/session-manager.md) 4.4.1)
and formats what it hears.  The component hears everything its members
say and relays it on its links, and it publishes what the links say.
`Conference` returns the lines to be sent and the component sends them,
which keeps the conference itself free of IO.

A caller leaves with `/bye`.  The mode leaves the channel and returns
the caller to the node prompt, and the component publishes `Departed`.
A caller who then enters CONVERS again rejoins the same channel under
the same name, and is shown the output of `/who`.

A link is distinguished from a caller by the mark on the lines it sends,
because both arrive in the same way: a circuit is a person until it
sends those two bytes, and a host from then on.  The members of a host
are recorded under the name in its greeting, and not under the callsign
it was called at, which the wire never uses.

The protocol as read from JNOS leaves nine things unsaid that a running
station depends on:

* **A host line ends with CR.**  A conference host reaches a station the
  way a person does, over a circuit whose TTY is in cooked mode.  A
  cooked TTY takes CR for the end of a line and ignores LF, so a
  greeting ending in LF is never read at all.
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
* **A link is not subject to the idle timeout.**  A circuit that has
  sent the mark is never timed out as an idle caller is.  Hosts send
  nothing when nobody talks, so the timeout would drop every quiet link
  after five minutes and send the node's prompt down it.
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
