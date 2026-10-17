# CONVERS

## Problem

The station's conference is `services.chat`: a room, linked to other
BPQ nodes by LinBPQ's CHATLINK.  That works and stays
([keyboard-to-keyboard](../../stationd/design/keyboard-to-keyboard.md) settles that talk is
a separate thing again).

What is missing is the other conference network.  CONVERS, of the NOS
and JNOS lineage, is what an operator coming from that side expects:
numbered channels, slash commands, and a host-to-host protocol that
makes a conference a *network* rather than one node's room.  The two
do the same job over different wires, and a station that runs both
reaches operators on either.

## What is on the wire

Read from JNOS 2.0q `convers.c`, which is the implementation
operators actually run.

Everything is a line of text.  A line beginning `/` is a command; any
other line is what the user said, and goes to their channel.

### Host commands

A host-to-host command is a line beginning `/` then two bytes,
`0xFF 0x80`, then a four-letter verb and its fields.  Those two bytes
are what separates a host command from a user typing `/who`: no
terminal sends them.  Written below as `/..` for readability.

| Line | Meaning |
| --- | --- |
| `/..HOST <name> <rev>` | The greeting.  Identifies the peer; only the name is required.  A host that sends no name, or that the far end declines, is hung up on. |
| `/..USER <user> <host> <timestamp> <fromchan> <tochan> [text]` | A user appeared, moved channel, or left.  `fromchan` and `tochan` say which, with -1 for nowhere: a join is -1 to the channel, a leave the channel to -1.  A user announced again on the channel they are on is no news.  The whole conference learns of a user this way. |
| `/..CMSG <user> <channel> <text>` | What a user said, to everyone on a channel. |
| `/..UMSG <from> <to> <text>` | What a user said to one other user, wherever they are. |
| `/..UDAT <user> <host> <text>` | A user's personal data, so `/who` elsewhere can show it. |
| `/..INVI <from> <to> <channel>` | An invitation to a channel. |
| `/..TOPI <channel> <host> <timestamp> <by> <text>` | A channel's topic. |
| `/..LOOP <host>` | Loop detection: a host that sees its own name has found a cycle and drops the link. |
| `/..PING` | Answered with `/..PONG -1`. |

Names and hosts are truncated to ten characters.

### User commands

A user's line beginning `/` is one of these, a prefix taking the
first in this order that it begins, as JNOS's `process_commands`
does: `?`, `bye`, `channel`, `exit`, `help`, `invite`, `msg`, `name`,
`personal`, `quit`, `version`, `who`, `write`.  So `/w` is `who` and
`/` alone is `?`.  `exit` and `quit` are `bye`; `write` is `msg`.
JNOS also has `links`, `sounds` and `verbose`; these are not here.
The commands are definitions, `ubbnode/src/session/mode/definitions/convers.kdl`,
bound to `ConversCommands` as chat's are to `ChatCommands`.

`name` is the only one a caller may use before they have given one:
the conference asks who you are before it will let you speak.

A caller who enters from the node prompt is already known by
callsign, and is signed on under it, lower case and without the SSID,
on channel 0, as JNOS signs on a mailbox user (`mbox_converse`).
`name` changes it; a callsign someone here already goes by leaves the
caller to choose one.  A circuit that reaches the conference at its
own address is asked instead, since another host arrives that way and
is a person to the conference until it sends the mark.

JNOS takes `name` only before a caller has one, and the wire has no
rename.  Here a later `name` is the old name leaving the channel and
the new one joining it, which is how the caller's channel and every
other host hear of it.

### Channels

A channel is a number.  `/channel` with no argument says which one
you are on; with one, it moves you, and the conference tells everyone
with a `USER` line naming the channel you left and the one you
joined.  The default is channel 0.

A name may be mapped onto a number, and `/channel <name>` is then
accepted: the implementation tries the name first and falls back to
reading the argument as a number.  Names are a local convenience --
what crosses between hosts is always the number.

## Model

A conference is rooms and the users in them, which is what
`services.chat` already keeps.  What CONVERS adds is the network: a
user on another host is in a room here, and what happens here is told
to the hosts we link to.

So the room bookkeeping is shared and the protocols are not.  The
thing to look for when building this is whether `chat::Engine`'s user
and room tables serve both; if they do, CONVERS is a second front end
and a link protocol over them, and if they do not, it says so by
resisting, and the two stay separate all the way down.

## Where it answers

Both conferences are reached by command from the node prompt, and
`ChatConfig` already allows an empty address list for exactly that,
so neither needs an SSID of its own.  That is what lets talk have
`-4` back ([keyboard-to-keyboard](../../stationd/design/keyboard-to-keyboard.md)).

A CONVERS host link is a circuit to another host, which is an address
in configuration like any other.

## How it is built

The same way `services.chat` is, file for file, because a conference
reachable from every station but the one hosting it is not reachable.

| Piece | Where |
| --- | --- |
| The conference: who is on which channel, here and elsewhere | `stationd/src/convers/conference.rs` — sans-IO |
| The wire | `urf/src/convers/protocol.rs` — sans-IO |
| The component that owns the conference, and one task per link | `stationd/src/convers/task.rs`, a client of the station bus |
| A caller's mode, a client of the bus over the station socket | `ubbnode/src/session/mode/convers.rs` (`ubbnode convers`) |
| `CONVERS` at the node prompt | `ubbnode/src/node/definitions/convers.kdl`, `Enter` |
| A caller from the air | `Service::Convers` in stationd's destinations table |
| What it is told | `services.convers` |

The component in stationd owns the conference and every link, so
nothing is shared and there are no locks.  A caller is a `ubbnode
convers` process of their own, which joins `convers/<channel>` on
the bus ([session-manager.md](../../stationd/design/session-manager.md)
4.4.1) and formats what it hears; the component hears everything said
on the bus and relays it on its links, and publishes what the links
say.  `Conference` returns what it wants said and the component says
it, which is what keeps the conference itself free of IO.

A caller leaves with `/bye`: the mode leaves the bus topic and
returns the caller to the node prompt, and the bus tells the others
`Departed`.  A caller whose queue stays at its limit is disconnected
by the bus and told so; entering CONVERS again joins their channel
anew under their name and shows `/who`.

A link is told apart from a caller by the mark on the lines it sends,
which is the only way in for either: a circuit is a person until it
sends those two bytes, and a host from then on.  The name in its
greeting is what its members are recorded under -- not the callsign
it was called at, which the wire never uses.

Eight things a station running this found out that the protocol
reading did not say:

* **A host line ends with CR.**  A conference host reaches a station
  the way a person does, over a circuit whose TTY is in cooked mode,
  and a cooked TTY takes CR for the end of a line and ignores LF.  A
  greeting ending in LF is never read at all.
* **Each end greets the other.**  A link greets the far end as it
  comes up, and a host that is greeted answers with its own name,
  once.  Without the answer only one of the two learns who it is
  talking to, and the one left in the dark cannot tell that host's
  members from anyone else's when the link drops.
* **Two stations that each link to the other are linked twice.**
  Everything said would cross both circuits and arrive twice.  The
  spare is the one the higher-named host opened, and nothing is said
  on it; each end works that out from the two greetings alone, so
  both fall silent on the same circuit without asking.  It is kept
  open rather than dropped: the station that opened it would only
  open it again.
  Which host opened a link is its own fact, apart from whether our
  greeting has gone on it: a link that called us is greeted in
  answer, and counting that as ours named a different spare at each
  end whenever the far end's greeting arrived first.
* **A host is told who is here when it greets.**  As JNOS does
  (`convers.c`, the `HOST` command), the answer to a greeting is a
  `USER` line from -1 for every member here and every member heard
  through another link.  A link that comes back after a drop learns
  the conference again that way; nothing else would tell it.
* **A link going down while its spare stands loses nobody.**  The
  spare speaks from then on, and everyone heard through the link is
  heard through the spare.  A host that called us hanging up is a
  link going down, the same as one of ours ending.
* **A link is no caller.**  A circuit that has sent the mark is never
  timed out as an idle caller: hosts say nothing when nobody talks,
  and the caller idle timeout dropped every link after five minutes
  and sent the node's prompt down it.
* **What one host says goes on to the others.**  A member's arrival,
  move or leave, what they say on a channel, a message or invitation
  to someone elsewhere, and their personal data all go on to every
  other host, never back down the link they came on, as JNOS's
  `h_user_command` does through `send_user_change_msg`.  That is what
  makes a chain of hosts one conference.  Each member elsewhere is
  recorded with the link they were heard through, so a link going
  down takes everyone heard through it, whatever host they are at,
  and the other hosts are told they left.  An arrival that is no
  news here goes no further, which ends a repeated `USER` line; a
  channel line has nothing like that, so a cycle of hosts would pass
  a line round it for ever, and the next point is what stops it.
* **A cycle of links is found and broken, as JNOS does.**  JNOS's
  `h_user_command` calls it a loop when a member at a host arrives
  through one neighbor while someone at that host is already heard
  through another: it answers `/..LOOP <us> <host> <other neighbor>`
  down the link the arrival came on and closes that link, and the
  station logs it; a host told `LOOP` closes the link it came on.
  Our own name arriving is a loop the same way.  The same member
  heard on two links to one neighbor is not a loop: that is a spare
  and its partner, which both carry the member list while the
  greetings settle which is the spare.  A link we opened that is
  closed as a loop does not come straight back: it waits a minute,
  then twice as long each time it is closed as a loop, up to ten
  minutes, and starts over once a link stays up ten minutes, so a
  triangle configured on purpose settles with one of its links down
  and quiet.  A circuit that called us and is closed as a loop is
  hung up rather than left at the node prompt.

## What this is not

* Not a replacement for `services.chat`.  CHATLINK reaches BPQ
  neighbors and keeps working.
* Not a gateway between the two conference networks.  A message
  crossing from one to the other is a separate question, and a bad
  one to answer by accident.
