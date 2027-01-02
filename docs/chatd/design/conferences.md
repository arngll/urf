# chatd: the conferences

A station has two conferences.  Chat is a set of named rooms, linked to
other BPQ nodes by LinBPQ's CHATLINK, and CONVERS is a set of numbered
channels, linked to JNOS hosts ([convers](convers.md)).  Several
programs take part in them.  Each caller in a conference is served by a
`ubbnode` process of their own, the web pages show the rooms and can say
a line in one, and other stations are linked over the air.  `chatd` is
the one process that has the conferences.  It is a service that stationd
starts, when the station's configuration has a `services.chat` or a
`services.convers` block
([supervision](../../stationd/design/supervision.md)).

`chatd` owns the rooms and channels, who is in each, what was recently
said there, the links to other nodes, and the socket on which it
publishes what happens.  All of it is in memory.  How a user's lines are
read, and how what they hear is shown to them, is not its business: that
is in `ubbnode`'s chat and CONVERS modes.

## Publishing what happens

What is said in a room has to reach everyone in it, and each of them is
a separate process.  `chatd` therefore publishes, over ZeroMQ, and does
not send to each member in turn.  A participant subscribes to its
conference's events and makes its requests by RPC.  `chatd` publishes
the events that result from each request, and each participant keeps
those that concern it.  Other nodes are not participants, and a
conference speaks to them directly on its links.

**Topics.**  A topic is a name: `chat/<room>` for a chat room and
`convers/<channel>` for a CONVERS channel, its number in decimal.  A
topic exists while anyone is joined to it.  A station has one more,
`to/<CALLSIGN>/`, which carries the private lines and the invitations
meant only for that callsign.

**A member** is a callsign, where it is, and its attributes: the name
and QTH from the profile store for chat, and the personal text for
CONVERS.  A member at another node is there under the name of the node a
link reported it from.  A member here is a session, and is known by its
seat.  Two sessions of one address have the same callsign and different
seats.  Someone who posts from the web without being in the conference is
here with no seat.

**Events.**  `chatd` binds one ZeroMQ `PUB` socket, the `ipc://` endpoint
`conferences.sock` in the directory of the services' sockets
([supervision](../../stationd/design/supervision.md)).  Each event is two frames: the
topic, then a `Down` message of the interface.  A participant
subscribes, with `chatd_client::conference::Subscription`, to its
conference's prefix (`chat/` or `convers/`) and to its own
`to/<CALLSIGN>/`, and keeps what concerns the topic it is on.

| Event | Meaning |
|---|---|
| `Arrived` | someone joined |
| `Departed` | someone left, or their session or link ended |
| `Said` | a line, to the topic, or to one member under `to/` |
| `Changed` | someone's attributes or name changed |
| `Invited` | CONVERS: an invitation, under `to/` |
| `TopicSet` | CONVERS: a channel's topic |

Every event also carries the time `chatd` heard it, or the time a link
reported for it; its origin, which is here or the node of the link it
was heard over; and its position in the order of the topic's events.  A
line is either said, acted (an action), or a notice that the conference
itself publishes.

What is published says what was said and who said it, not how it is
shown.  Each mode formats what it hears as its conference does: BPQ's
`KZ2X:` style, CONVERS's `<kz2x>:`, bells and join notices.  A mode keeps
only its display state (verbose, sounds).  `chatd` holds whatever other
stations can see of a member.

**A subscriber that falls behind** loses events.  Each subscriber has a
queue of 1000 events, which is in the subscriber and not in `chatd`.  A
task in `Subscription` reads the `SUB` socket all the time and puts each
event in the queue, and when the queue is full it drops the new event.  A
session stops taking events from its queue while its caller's link is
busy with what it has already been sent, so it falls behind when the link
is slower than the talk in the room.  The other subscribers lose nothing
and do not wait.  An event's position in the order of its topic shows a
session that it has missed some.  The `zeromq` crate has no limit on what
waits in `chatd` for a subscriber, and it is because the task always reads
that events do not collect there.

**A subscriber misses** whatever is published before its subscription
reaches `chatd`, which is a moment after it connects.  Joining a topic
returns its members for that reason.  A session that cannot connect to
the `PUB` socket within five seconds is refused the conference.

Both ends use the `zeromq` crate, which is written in Rust.  The crate
does not bind a path that exists, so when `chatd` starts it first removes
the socket that an earlier `chatd` may have left.

## Asking for something

The interface is `api/chat`, package `chat.v1`, and its one service is
`Conferences`.  Programs use it through the library `chatd-client`
(`chatd/client`), so that `ubbnode` and stationd do not compile the
conferences.  The library has the types that both sides use for a topic,
a member and an event, and the conversions to and from the messages, so
a type is defined once.

**A session in a conference.**  A program asks for a seat with `Sit`,
naming the caller and the conference.  The reply is a stream.  Its first
message is the seat's number, and the seat lasts until the stream ends.
If the program dies or its connection is lost, the stream ends and
`chatd` takes the caller out of the conference, as `userd` does with a
session ([sessions](../../userd/design/sessions.md)).  The requests that
are made as a member give the seat's number: `Join` and `Leave` a topic,
`Say` a line to it or to one member, `Update` one's attributes, and, for
CONVERS, `Rename`, `Invite` and `SetTopic`.  To join while on another
topic of the conference is to move.  The caller is named once, when the
seat is given, so what is said in a seat is said as its caller.

A private line names a member of the conference and not of one topic, as
CONVERS's `UMSG` and BPQ's private messages reach a user wherever they
are.

Seats are numbered in order from a number that `chatd` picks at random
when it starts.  A program that still holds a seat from before a restart
therefore names nobody by it, where numbers that began at one each time
would soon name another caller.

**Reading a conference.**  `Endpoint` gives the address to subscribe to.
`Topics` lists a conference's topics with who is on each, `Members` says
who is on one, and `History` gives a topic's past lines with the times,
origins and positions they were published with.  For chat, `Users` lists
everyone in it, here and at other nodes; `Nodes` lists this node and
those known over the links (`/K`, BPQ's `show_nodes`); `Links` gives
each configured link and its state (`/P`, BPQ's `show_circuits`); and
`Relink` wakes every link that is waiting to dial again (`/F`, BPQ's
`makelinks`).

**From a program with no seat.**  The web pages say a line with `Post`,
which names the caller and the topic, because a web request ends before
a seat would be of any use.  `IsPartner` says whether a caller is a node
rather than a person, and stationd uses it for a call that is ringing.

A request that cannot be read is refused, and the refusal says what is
wrong with it.  A request for a conference that the station does not run
is refused as unavailable, and so is one for a conference that has ended,
because a list of nobody would be taken for the truth.  A line said from a
seat that is not on the topic is dropped, as it was already too late when it
arrived.

`chatd` does not check that the program may speak for the caller it
names.  A client is any program that can open `chatd`'s socket, and the
directory of that socket is open to the station's own user alone.

## The two conferences

Chat and CONVERS have separate topics and no bridge, so a chat member
and a CONVERS member never see each other.  Each has a task that owns
the conference and a `chatd::hub::Hub`, which holds its members, topics,
sequences and history.  The hub is a pure state machine that answers
each request and returns what to publish.  `hub::Publisher` is the
handle of the task that owns the `PUB` socket.  Each conference keeps
the last 1440 lines of each room or channel, both those said here and
those heard over its links.  Private lines are not kept.

A private line is published under the `to/` topic of every member of the
conference whose callsign or name it is for, and under the speaker's,
once under each.  Every session of an address hears what is published
there, so a mode shows a private line only when it is for its caller's
callsign or name and is not its own.

On its links, a conference sends a member's move from one topic to
another as a single move (BPQ's topic frame, CONVERS's channel change).
It does not relay a notice, and it sends an action as an ordinary line.
A member at another CONVERS host is published under its conference name.
A member here is told to the other hosts once it has a name.

## The links

`chatd` dials its links itself, with its own client of packetd.  It asks
stationd's `Lookup` for the address of packetd's socket and registers
there like any other program.  If packetd is away, the client keeps
trying, and a link that cannot be dialed waits and dials again
([chat-link-tasks](chat-link-tasks.md)).  A station that runs without
packetd has conferences with no links.

A call from another node takes a longer way in.  The other node calls
the address of the conference, which is one that a person calls too, and
stationd is what listens there.  While the call rings, stationd decides
whose it is.  A caller that the configuration names as a link is one,
and the rule is a function of the configuration (`links_to`) that
stationd and `chatd` both use.  For chat there is one more case.  A
caller that no link is configured to, but that is known to be a chat
node because a link has told us of it, is not a person either and must
not be shown a prompt.  Only `chatd` knows those, so stationd asks it
with `IsPartner`.  The caller waits while it asks, so stationd gives
`chatd` a quarter of a second (`CHATD_ANSWERS` in
`stationd/src/router.rs`), which is long for a program on the same
machine, and not the five seconds that `chatd-client` allows every
request.  If `chatd` is not running, the caller is taken for a person
and goes to `ubbnode`.  The same happens if `chatd` refuses the question
or does not answer in time, and stationd then logs a warning that names
the caller and says why.  A node that is taken for a person in this way
is shown a prompt.

stationd has packetd hand it the ringing call as an open descriptor, and
passes the descriptor to `chatd`
([supervision](../../stationd/design/supervision.md), "Passing a
connection to a running service").  The number that goes with it says
which conference the call is for.  `chatd` registers on the connection
as its new owner, learns from packetd who called and where, answers, and
gives the circuit to the link's task.  From then on the link is between
`chatd` and packetd, and does not pass through stationd.

If `chatd` is not running, stationd rejects the call without taking it
from packetd.  If the descriptor cannot be passed, stationd closes it,
which rejects the call as well.  The other node dials again later, as it
does after any call that fails.  Sending the caller to `ubbnode` instead
would show a program a prompt meant for a person.

The alternative was for `chatd` to listen at the conferences' addresses
itself.  An address has one listener, so `chatd` would then receive the
people who call it too, and would have to start a `ubbnode` for each,
with the session, terminal and entry in `userd` that stationd gives it.

## When chatd restarts

The conferences are in memory, so after a restart they are empty and
have no history.  The links ended with the old process, because the
circuits were its own, and the new one dials them again.  The nodes at
the other end see a link drop and come back.

A session that was in a conference is told `*** Chat has closed, so you
have left it.` (or `CONVERS`) when the stream of its seat ends, and
returns to where the user entered the conference from.  A caller who
reached the conference by calling its own address has nowhere to return
to and is disconnected.  The session does not wait for the new `chatd`
and join again by itself.  The room it would join is empty until others
come back, and the user, who would see only that nobody answers, should
know why.  A user who enters the conference again gets a new seat.

While `chatd` is away, a user who asks for a conference is told that it
is not available, and the web pages that show it answer 503.

Keeping the rooms in a file was not done.  A room is the sessions and
links that are in it, and after a restart there are none.
