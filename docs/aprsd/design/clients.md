# aprsd serves its own clients

**Status: approved by the owner on 2 January 2027, to be built as
written with the choices it proposes.  Not built yet.**  Issue
urf-knn.68.698.

## The problem

An APRS station is two things: the part that is on the air (it hears
packets, keeps the table of stations, beacons, gates to and from
APRS-IS, acknowledges messages) and the part a person looks at (a map,
a list, a message window).  The usual programs join the two, or attach
the second to the first as if it were a TNC.  The owner ran Xastir on
Direwolf that way, through AGWPE over TCP, and Direwolf stopped its own
beacons and its IGate for as long as Xastir was attached.

aprsd is the first part and should stay the only station.  What a
person looks at should be a client of aprsd, as a chat window is a
client of chatd and a mail reader is a client of messagesd: it asks
aprsd what it has heard and asks it to send, and it never transmits by
itself.  Then attaching a client cannot disturb the station, because
the client has nothing of the station's to take over.

aprsd has the start of this.  Its interface, `api/aprs/proto/aprs.proto`,
answers five questions: every station heard, one station, how many
messages wait for an acknowledgment, send a message, kill an object.
webd's pages and ubbnode's APRS commands use it.  A client that draws a
map and a message window needs more, and this document proposes what.

## What is missing

A client today can only ask for the whole table again to learn what
changed.  It cannot read a message that was sent to the station: aprsd
acknowledges the message and gives its text to nobody.  It can see how
many of its own messages are unacknowledged but not which, and it is
never told when one is acknowledged, rejected or given up.  It can kill
an object but cannot make or move one; objects come only from the
configuration.  And it cannot ask where the station itself is or what
it beacons.

## What the interface gains

The definitions will be in `aprs.proto`; this says what they do.

**What is heard, as it is heard.**  A client opens one stream and is
first sent the table as it stands, one station at a time, and then one
event for each thing that happens, in order: a station was heard (its
whole record as it now is), an object or item was reported or killed, a
message for the station arrived, a message of ours changed state, the
station beaconed.  A client that wants a packet window may ask for each
packet too, as its TNC2 header and its information field.  Nothing is
decided by the client from raw packets; the record it is sent is the
one aprsd keeps.

A client that reads too slowly does not slow aprsd and does not lose
events without being told.  Each stream has a bounded queue.  When it
overflows, aprsd ends the stream with a status that says so, and the
client opens it again and is sent the table afresh.

**Messages both ways.**  aprsd keeps the messages addressed to the
station in a file of its own, so that they are there after a restart,
each with its sender, its text, its number and when it came,
and a client may list them and is sent each new one on its stream.
A station that also runs a BBS may have them there too: if aprsd's
configuration has a block that names messagesd, aprsd hands each
message to messagesd as mail to the operator as well, the way its
`weather` block names the weather service.  Without the block aprsd
does not know of messagesd, so a station that runs only APRS needs
nothing else.
Sending stays as it is.  The messages of ours that wait are listed one
by one with their addressee, text, number, tries and state, in place of
the count alone.

**Objects.**  A client may make an object, move it, change its comment
and kill it.  Objects from the configuration and objects made by a
client are the same thing while aprsd runs.  One made by a client lasts
until aprsd stops; only the configuration's come back after a restart.

**The station itself.**  A client may ask the station's address, its
position and symbol, what it beacons and how often, and whether it
gates.  A client may also set the station's position, which is then what
the station beacons until the configuration is read again or GPS gives a
fix.

**Text is octets.**  A comment, a status and a message's text are the
octets that were sent (`docs/design/octets.md`).  The client shows them
in a character set of its choosing.

## Several clients, and who may ask

Any number of clients may be attached.  Each is sent every event, so a
message one client sends appears in the others.

The interface is served where aprsd's `serve` block says, which at a
station is a Unix-domain socket such as `/run/aprsd/aprs.sock`, and who
may open it is the operator's choice of the socket's mode, as
everywhere else.  A client
that can open it can send messages and make objects in the station's
name; there is no second check.

## A client on another machine

The interface needs nothing for this.  OpenSSH forwards a Unix-domain
socket to a local one (`ssh -L /tmp/aprs.sock:/run/aprsd/aprs.sock
station`), and the client opens the local socket as it would on the
station.  Who may attach is then who may log in and open the socket
there.  One stream on one socket carries everything, which is why the
events are a stream of this interface and not a second endpoint: a
second endpoint would be a second thing to forward.

## The client

The client is a separate program and a separate document.  The owner's
preference is Rust and portable, with a program native to the Mac in
Swift or Zig as an alternative.  Because the client speaks only this
interface, its toolkit decides nothing here, and a second client could
follow the first.  What the client's document has to settle is the
toolkit, checked at its current release, and where the map comes from
when the station has no Internet.

## What does not change

webd's pages and ubbnode's commands keep using the same interface and
gain nothing they do not ask for.  aprsd's configuration stays the
source of the station's address, its ports, its beacon and its IGate.
The KISS mode proposed for kissemud (`docs/kissemud/design/kiss-mode.md`)
is for programs that bring their own AX.25 and is separate from this.

## The choices, as the owner decided them

The owner decided these on 2 January 2027.  The first three went against
what was proposed, and the text above now says what was decided.

1. **Where received messages are kept.**  In a file of aprsd's own, so
   they survive a restart, and also in messagesd as mail to the
   operator where the configuration names it.  Proposed was aprsd's
   memory.  The owner did not want a station that runs only APRS to
   depend on messagesd, which is why the hand-off is a block that may
   be left out.
2. **Whether objects made by a client survive a restart.**  No: they
   are kept in memory only.  Proposed was a file beside the list of
   killed objects.
3. **Whether a client may set the station's position.**  Yes.  Proposed
   was no in the first version.
4. **Whether the stream carries raw packets.**  Yes, only to a client
   that asks, since a packet window is what people debug APRS with.
5. **The package's name.**  The other interfaces are versioned
   (`chat.v1`, `messages.v1`); this one is `aprs`.  It is renamed
   `aprs.v1` in the same change.

## Tests

Unit tests of aprsd state each event: a packet heard gives one event
with the station's record, a message for the station is kept and sent
to every stream, an acknowledgment changes the state of the message it
names, a stream whose queue overflows ends with the status that says
so.  A live test in `interop` runs aprsd on two packetd stations and
attaches two clients to one: both are sent a position the other station
beacons, a message typed in one is heard on the air and shown in the
other, and aprsd's own beacon goes out throughout.  One more test
reaches the socket through `ssh -L` to the same machine, to show that
the forwarded socket carries the stream.
