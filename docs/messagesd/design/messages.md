# messagesd: the messages and the rules about them

Many programs read and write a station's messages.  A caller of the BBS
reads and sends them in an `ubbnode` of their own.  The web pages do the
same in `webd`, and each connection to an Internet mail or news server has
a program of its own that does.  The sessions that call forwarding
partners and the gateway to an Internet provider do it in stationd.
`messagesd` is the one program that has the message store open, and all
of these ask it.  It is a service that stationd starts
([supervision](../../stationd/design/supervision.md)).

The alternative is for every program to open the database files, which
SQLite permits
([session-manager](../../stationd/design/session-manager.md), section
3).  It has two costs.  The schema becomes an agreement
among all the programs, so a change to it has to be made in every one at
the same moment.  And no program sees every change, so nothing can act
on the arrival of a message unless it looks for one.  With one owner the
tables are private to `messagesd`, and it sees each message as it is
stored.

The rules about messages are in `messagesd` for the same reason.  Which
messages are refused or held, which partners a message goes to, when it
expires, and what waits for each partner are decided in one place, from
one copy of the configuration, whichever program the message came
through.

## What it owns

`messagesd` owns two databases, `messages.db` and `hadr.db`, in the
directory that its block of the configuration names
([config](../../stationd/config.md)).  Each records the version of its
schema, and `messagesd` does not start if either has another version, or
has tables and no version
([session-manager](../../stationd/design/session-manager.md)).

The first holds each message's header, body and attachments; the BIDs
the station has seen, which outlive the messages they came with; and the
queue, which says which messages wait for which forwarding partner.  The
queue is with the messages because a message is queued and marked routed
in one transaction.  The users' sequences are there too, because they
are sets of messages.  So is every step that traffic handlers have taken
with a radiogram, which outlives the message, because a month's report
counts it ([traffic-queue](traffic-queue.md)).  The second holds the forwarding history: how each
partner has done in delivering to each destination, by which the station
chooses among partners that reach the same place.

## The rules it applies

A subject is one line of text, and so is the name of an attachment.
What a user or a partner sends may be neither: a web form, an encoded
word in an Internet message and an ABTP envelope can all have a line
break in them.  Each therefore has a type in `urf-mail`,
`message::Subject` and `attachment::Name`, which puts a space in place
of each control character of the text it is made from and changes
nothing else.  The text is octets, because a station that sends mail by
radio does not say what character set it writes in
([octets](../../design/octets.md)).  A message has these types from where it enters the
station, and again when it is read from the store, so that a program
that writes a subject or a name on a line of a protocol cannot write a
second line with it.

An addressee and a sender are each one word: a callsign, a category such
as `ALL`, or some other name with no white space and no control
character in it.  So are an `@BBS` and a BID, and neither part of an
Internet address has such a character in it.  The commands and proposals
of the forwarding protocols separate their fields by spaces, so a name
with a space or a line break in it would be read as two fields or as two
lines.  A name is not changed to make it a word as a subject is made a
line, because the result would be the name of somebody else.  It is
refused where it enters the station, and the types `message::Recipient`,
`message::Sender`, `message::At` and `message::Bid` can be made only of
a word.  The ASCII letters of the first three fold to uppercase as the
word is made, and any other octet stays as it is.  The store holds the
words in TEXT columns, and two words are the same when their octets
are.  A message may have no `@BBS`, which is written as nothing at
all.  An `@BBS` that is written and is not one is refused with the
addressee it follows, because a message taken without it would go to
somebody at this BBS and not to the one it names.  The web form and the
BBS tell the user that it is not an addressee, SMTP and NNTP answer that
they cannot take the recipient, a proposal that has such a name is
refused, and a request to `messagesd` that has one is malformed.

The store writes each row from these types, so a stored name that is not
a word means that the row is damaged.  Reading it is an error that names
the message, the column and what the column holds.  A listing that would
include the message fails as a whole, and so does building the queue of a
partner that the message waits for.  Every other message can still be
read by itself.

A message entered here or received from a partner passes the operator's
filters, which accept it, hold it for the sysop or refuse it
([mail-filters](mail-filters.md)).  One that is held is stored with a
notice to the sysop that says why.  A message is also held when its R:
lines show that it is looping or is dated implausibly
([r-lines](r-lines.md)).  An email that the gateway to an Internet
provider fetched is held in the same way when it is addressed to a
bulletin category (`bull/...`) or as traffic (`nts/...`).  Anybody on the
Internet can write to such an address, and what is stored under it is
sent on over the air, so it becomes a bulletin or a radiogram only when
the sysop releases it.  `messagesd` gives the message its date, by its own
clock.

The store also keeps the time at which each message became readable.  That
is the time it was stored, or, for a message that was held, the time it
was released.  A message that has no such time is held, so the store needs
no other mark for a hold, and holding a message again takes the time away.
A program that asks for what is new since it last asked goes by this time.
If it went by the date or the serial number, a bulletin released from hold
would never be new to it, because later bulletins would already have
passed both.

Routing then decides which partners the message is queued for
([mail-routing](mail-routing.md)).  The store records whether each
message has been routed, so one that was stored while nothing asked for
it to be routed is found the next time something does.

Housekeeping kills the messages whose lifetime has passed, tells the
sender of a personal message that was never delivered, removes what was
killed and the BIDs that are old, forgets partners not heard of lately,
and sends the White Pages broadcast
([white-pages](../../userd/design/white-pages.md)).

One task, the forward task (`messagesd::forward`), does the routing and
the housekeeping and answers what a forwarding session asks.  It has a
thread of its own and takes one request at a time, so two requests never
route the same message at once.

What a user may do to a message is decided here too.  It depends on who
the user is, which only the program with the user knows, so the program
says it in the request.  A request is for a user, for a traffic handler,
for the sysop, for a reader who has not logged in, or for the station
itself.  A forwarding
session, housekeeping and the Internet gateway ask for the station, and
`messagesd` checks nothing about those requests.  It decides the others in
the transaction that does the work, so a message cannot change between the
decision and the act:

- A personal message may be read, and its attachments fetched, by the
  sysop, by its sender and by whom it is addressed to.  Anyone may read a
  bulletin, and a reader who has not logged in may read nothing else.
- Traffic belongs to the station, which has undertaken to move it.  It is
  read by the traffic handlers and the sysop.  Its sender and its
  addressee have no more right to it than anyone else, unless they are
  handlers.
- A personal message or a bulletin may be killed, and restored, by the
  sysop, its sender and its addressee.  Traffic is killed and restored
  only by the sysop, because a handler finishes a radiogram by marking it
  done, which leaves a record.
- Only a traffic handler or the sysop tags a message as traffic, takes the
  tag off, or claims, disposes of and finishes a radiogram.
  [traffic-queue](traffic-queue.md) says which of them may do each.
- Only the sysop holds a message or releases it.
- Only a personal message is marked read, and only for its addressee.
  Reading the body does not mark it.  The program asks for the mark once
  it has shown the message, because only the program knows that it did: an
  IMAP client may fetch a body without reading it.

An area under a user's own, as their sent area `/N7LEM/SENT` is, is open to
that user and the sysop.  To anyone else it has no messages.  Only they
make or remove an area there, and file messages in it or take them out.

`messagesd` takes a program at its word about who the user is.  The
station's programs are one trust domain: stationd starts them, and the
directory of their sockets is open only to the station.  `userd` says who
holds each role, and the program with the session knows whether the
user proved their callsign.

`messagesd` has no attachment to packetd, and the only service it calls
is `userd` ("What it asks userd", below).  The sessions
that carry forwarding are in `rfmsgsfwd`, which `messagesd` starts to call
a partner, and in `ubbnode` and `relay`, which answer them.  They ask
`messagesd` what to offer and tell it what was accepted and what was sent
([forward-session](forward-session.md)).

## What it asks userd

Routing looks up where a local user reads their mail and where the White
Pages say a station is, and a message's R: lines add to the White Pages.
`userd` has both ([users](../../userd/design/users.md)), and `messagesd`
finds it through `Lookup` on its connection to stationd.

`userd` has five seconds to answer.  Only a personal message with no
`@BBS` that no partner's `to_calls` names needs to be looked up.  When
`userd` does not answer, such a message stays unrouted, the request that
wanted it routed fails with an error that names `userd`, and the message
is tried again at the next request.  Other messages are routed meanwhile,
but a request stops once five seconds have been spent without an answer.
A message that a partner sends or a user submits is stored whether or not
`userd` answers, unless the caller has proved nothing and the station has a
gateway to an Internet provider, because `messagesd` then has to know that
the message does not go there
([users](../../userd/design/users.md)).  What the White Pages would have learned from the message
is then lost, and the log says so.

The White Pages learn from a message when it becomes readable.  A filter
holds a message because the sysop may not want what is in it, so nothing
is learned from it while it is held.  If the sysop releases it, the White
Pages learn from it then, and what they learn is dated as if it had been
learned when the message arrived.

`messagesd` examines the R: lines of every message in the same way,
whether a partner sent it, the gateway fetched it or a user of this station
submitted it.  A user's message that begins with R: lines can therefore
teach the White Pages where a station is, and can be held for looping or
for its dates.  The White Pages learn nothing from a message whose sender
or addressee is an Internet address.

## Telling the addressee

A user who is connected when mail arrives for them is told so, in every
session they have open:

    *** N7LEM: new message from VK2DOT: Lunch

The line names the station, as the other lines that a session is told
do, and then the sender and the subject.  Control characters in the
sender's name are left out, because it may have come from anywhere.  The
subject has none.  A line of more than 80 columns is cut to 80 and ends
in `...`.

Routing decides who is told.  Every personal message is placed in its
addressee's area, including one that is only passing through on its way to
another BBS, so the area does not say whether the addressee reads it here.
Routing does: a message that goes to no partner stays here
([mail-routing](mail-routing.md)).  The forward task therefore tells the
addressee when it has routed a new personal message and no partner takes
it.  A message is routed as soon as it is stored, whether a partner sent
it or a user submitted it.  One that could not be routed then is routed at
stationd's next `RoutePending`, which comes within a minute.  A message
that is held, or has been killed or read by the time it is routed, is not
told.  `Reroute` routes old messages a second time, and tells nobody of
them.

`messagesd` asks `userd` to tell the user, with `TellUser`
([sessions](../../userd/design/sessions.md)), and does not look at how
many sessions were told.  The request is made in a task of its own, after
the message has been stored and routed, so neither the forward task nor
the program that sent the message waits for the answer.  If `userd` does
not answer within five seconds the log says so, and the user is not told
later.  They find the message in the count that the BBS gives when they
next enter it.

## What can be asked

The interface is `messages.v1`, in `api/messages`.  It has five
services, one for each subject.

A message has a serial number, which counts every message of the station,
and a number in each area it is in ([message
areas](../../design/message-areas.md)).  A request or an answer names an
area by its path from the root, and a request with a name that is no such
path is malformed.  The store gives them when it
stores the message or a user files it, and gives none of them a second
time.  A person sees
an area and the number in it, so a request that reads or marks one message
names it by either.  A listing gives the area and number with each
message, and `ListPlaces` gives all that one message has.

A request that reads or changes a message says who it is for: a user or
the sysop, each by callsign, a reader who has not logged in, or the
station.  One that does not say is malformed.

**`Messages`** is about messages themselves.  `Submit` is the one request
for what a user has written, with its body and attachments, and the
program that sends it has nothing to ask afterward.  `messagesd` puts the
message through the rules, stores it, marks it seen by its sender and
routes it.  The sender's `seen` gets the message in every area that has it
except the sender's own, because the author of a message has seen it.  The
request answers that it was stored, or stored and held, with its serial
number, or that it was refused by a filter or is known by its BID.  A
message that came without a BID gets one made from its serial number and
the station's callsign.  If the station has seen that BID already, as it
can have when its database was restored from a backup and a partner sends
back a message the station wrote since, the message takes the next serial
number whose BID is new.  A message to a station or a category is refused
as a filter would refuse it when no addressee's area can have that name:
when it is `SENT`, which a user types for their own sent area, or when it
has a `/` in it, which would put the message under another area.  A
message from a station is refused in the same way when the sender's name
has a `/` in it, as `W1AW/4` has, because no sent area can have that name.
Such a station sends mail under its callsign alone.  A message that is
stored is therefore always in at least one area.  One to an Internet
address is refused, with an answer of its own, when the station has no
gateway to an Internet provider.

The sender of a message composed here is told why it is refused, where a
partner gets the answer of a filter.  Mail is kept by callsign, so
`messagesd` also refuses a personal message that was composed here to an
address with an SSID, such as `K1ABC-7`.  It would be filed in an area of
that name, which K1ABC never sees.  `Address` gives the same answers when there
is no message yet.  The request has the caller, the kind of message and the
address, and the reply has the address with the home BBS filled in, or the
reason why the message cannot be sent.  The BBS and the SMTP server ask it as
soon as they have the address, so that the sender is told before typing the
message or sending its text.  `Routes::addressed` decides both requests, and no
program decides any of this itself.  A message that a partner forwards, or that
comes through the gateway, is taken whatever its addressee, because its
sender is at another station and cannot be asked for another one.

`GetHeader`, `ReadBody` and `ReadAttachment` read a message; the header
lists the attachments but does not hold them.  `FindHeader` answers with
the header of the message that has a number in an area, for a program such
as the FTP server that was given a name rather than a serial.  All of them
find a killed message too.  `FindPlaces` answers with the numbers in use
among some numbers of an area, whether or not the user may read the
messages, so that a command given a range such as `K 1-5` can say of each
message what became of it.

`List` answers with a stream of messages, each with its header and the
area and number it is listed under, and the request says which: those to
a user, those of a bulletin category, those a user sent, or those that a
BBS user's selection picks out.  A selection has a scope, which says who
it is for and whether it is of killed messages or of the others, and it
holds only what that user may read.  An age in it, such as older than
ten days, is measured by `messagesd`'s clock.  `List` is one request
because the answer is always the same thing, a list of messages in order.
It is a stream because the list has no fixed bound.  `ListBulletins`
answers in the same way for a program that has no use for the area, such
as one that goes through the bulletins to publish them: with the bulletins
that have become readable since a time, in the order in which they did.  A
program that goes on from the last bulletin it was given sends the time
and the serial number of that one, because several can have the same time.
`Search` is for the sysop's web
page, which shows one page of the matches and needs to know how many there
are in all.

`Mark` changes the state of one message: killed or not, held or not, read
or not.

`MakeArea` and `RemoveArea` make and remove an area under a user's own, and
`ListMadeAreas` answers with those a user has, each with how many messages
it has and how many are new.  `ListArea` answers with the messages of one
area that the user may read, and with the number that the area will give
its next message.  That number never goes down, even when the last message
leaves the area, so it cannot be worked out from the messages that are
there; IMAP announces it as UIDNEXT.  The two are one answer, read at one
moment, because a message stored between two requests would be in one and
not in the other.  `File` gives messages a place in an area as
well as those they have, `Move` takes each out of the area it is named in
once it has filed it, and `Unfile` only takes them out.  `Discard` is for
the servers of mail protocols, whose clients delete a message from one
mailbox: it takes messages out of an area, and kills one that is to or
from the user and would be in no other area of theirs.  It passes over a
message that is already gone.  Each of the four does all that it was asked
or nothing, and each refuses a radiogram ([the traffic
queue](traffic-queue.md)).  The rules, and the reasons for them, are in
[message areas](../../design/message-areas.md).

A program says with `MarkShown` that it has shown a message to a user.  It
is one request, and one transaction of the store, because a session can
end between two requests.  If marking a message read and marking it seen
were separate requests, a user who hung up between them would leave a
message that is read and still new.

`MarkShown` names the message by its area and number, because the user has
seen it in that area and in no other.  It marks the message read if it is
personal and the user is its addressee, and adds it to the user's `seen`
sequence in the area.  A message that is not the user's to mark read, such
as a bulletin, or a personal message that a sysop reads, still joins
`seen`, provided that the user may read it.

`MarkSequence` adds messages to a user's sequences of one name or takes
them out, and `ListSequences` says which sequences a user has;
[sequences](sequences.md) describes them.
`CountUnread`, `ListUnreadRecipients`, `ListCategories` and
`CountTraffic` answer from the whole store without sending the headers.
`GetNextId` and `SetNextId` read and raise the serial the next message
will get.

**`Queue`** is about messages waiting to be forwarded.  `List` answers
with the serials of the messages waiting for one partner, or for the
gateway to an Internet provider, which has a queue like a partner's.
Routing is what puts a message in it ([mail-routing](mail-routing.md)).

**`Forward`** is about the forwarding partners, and about the gateway to
an Internet provider, which stores what it fetches with
`ReceiveFromInternet`.  A session with a partner uses most of it.
`GetOffer` says what to offer the partner and how large a block of mail
to propose to it at once, and that a caller is one.  `Decide` says which
of its proposals to accept, given whether the caller has proved who they
are ([users](../../userd/design/users.md)), `Receive` takes a message from it,
`ListOutgoing` answers with a stream of what waits for it, and
`ConfirmSent` takes a message out of its queue once it has it.
`NoteReached` and `EndSession` report how the session went, and
`EndSession` names the messages that the session had for the partner.

stationd's timers use `RoutePending`, which routes what has not been
routed, `RunHousekeeping`, and `RunQueue`, which says that it is time to
call a partner.  `messagesd` places the call
([forward-session](forward-session.md)).  `ListPartners`,
`GetPartner`, `QueueFor`, `ForwardNow` and `Reroute` are the sysop's.

**`History`** is about the forwarding history.  `SetHops` records how far
away a partner is, and `List` answers with everything for the sysop's
`FWDSTAT`.  The rest of the history is `messagesd`'s own work.  It adds
the outcome of a session when `EndSession` reports one, asks which
partner has done best for a destination when routing finds several, and
forgets partners not heard of lately when it does the housekeeping.

**`Traffic`** is about the radiograms that wait at the station for a
handler.  `RecordAct` records one step that a handler takes with a
message: the tag put on or taken off, a claim made or given up, a
disposition, or done.  `messagesd` decides whether the handler may take
the step in the transaction that records it, so that of two handlers who
claim a radiogram at the same moment one is refused.  `ListWaiting`
answers with the queue, `ListSteps` with the steps taken with one message,
and `MakeReport` with the counts of a period.  [traffic-queue](traffic-queue.md)
describes them.

**`Control`** is about `messagesd` itself, and stationd uses it when the
station shuts down ([supervision](../../stationd/design/supervision.md)).
`StopForwarding` says that no partner is to be called any more.
`RunQueue` calls nobody, and `ForwardNow` answers that the call failed
because the station is shutting down.  Messages are still routed and queued, so
that the partners are called for them when the station is next up, and a
session with a partner that has already begun goes on.  `Quiesce` brings
the stores to rest.  `messagesd` first ends the programs that forward and
waits until they are gone, and answers requests in the meantime, so that a
program can still confirm what its partner has taken.  It then finishes
the requests that it is serving, including one whose caller has stopped
waiting for the answer, and refuses every other request with a text that
says the station is shutting down.  It answers `Quiesce` when the last of them has finished,
and from then on nothing reads or writes the stores.  Neither request is
undone, except by starting `messagesd` again, and asking for either a
second time does no harm.

A request is parsed before the store sees it.  One that is malformed is
refused with a text that names the field and says what is wrong with it.
A refusal by the store itself, such as a BID already known, carries a
reason that a program can act on as well as a text.  A request about a
message is refused for one of three reasons: there is no such message,
the message is not this user's, or the message is not in a state that
the request applies to, such as one to be held that is held already.  A
step with a radiogram has a reason for each way in which it can be out of
place, and the one for a radiogram that is claimed says by whom.
The store has methods that its own tests need, to lose a body or to set
the time a message was read, and these cannot be asked for.  Neither can
what only the forward task does with the stores, such as finding the
messages whose lifetime has passed and removing those that were killed.

### The bytes of a body

A body is bytes, from the session that received it to the row it is
stored in, the `Submit` and `ReadBody` calls, and the queue that sends it
to the next partner.  A message by radio does not say what character set
it is in, and many are in Latin-1 or a DOS code page.  If a body had to be
UTF-8 here, every other character in such a message would be replaced
before it was stored, and the next BBS would receive the damaged copy.  A
program that sends a message on without showing it, such as a DIDADIT
download or a copy that a user makes for another station, therefore uses
the bytes as they are.

The bytes become text only when a program needs text.  The web pages are
in UTF-8, and show a body in the character set that the servers for IMAP,
POP3, NNTP and files name beside it
([octets](../../design/octets.md)).  Those servers and the BBS's `READ`
send the bytes.  The filters look for their words in
the octets.

A body may have a NUL in it, and RFC 3501 allows none in what an IMAP
server sends.  `imap` sends a space in its place, so the size that it gives
for a message is still the size of what it sends.

The gateway to an Internet provider sends a body on, so it keeps the bytes
too, and names their character set as those servers do.

### The size of a message

A message, its body and attachments together, may be 64 MiB.  gRPC's own
limit is 4 MiB, which is less than the 16 MiB that the web mail page
accepts.  The client refuses a larger message before it sends it, with
an error that gives the size and the limit, and the service refuses it
too.

A stream of pieces would have allowed any size.  It was not used, because
the store takes a body whole and writes it as one row, so the pieces
would have been put together in memory before anything was stored.

## The client

`messagesd-client` (`messagesd/client`) is the library that other
programs use.  A `Client` has three handles, `messages`, `hadr` and
`traffic`, and `Client::forward` makes a fourth for forwarding.  Their
methods take and return the types in `urf-mail` and the library's own,
such as those of the forwarding history
(`messagesd_client::fwd_history`).  `Client::quiesce` belongs to no
handle, because it concerns the whole service.

A request that did not succeed is reported as a `messagesd_client::Error`.
Either `messagesd` refused the request, or the call failed, or the reply
was malformed.  A refusal is a `messagesd_client::Refusal`,
which has a variant for each reason to refuse a request about messages,
such as a message that does not exist, a message that belongs to another
user, or a BID that is known already.  A failed call holds the
`urf::calls::Error` that says whether there was no reply in time or a
status that is not success, and its text begins with "messagesd:", so a
log entry says which service failed.  None of these is an error of a
database, because a program that asks `messagesd` has no database of
messages.

`messagesd`'s own message store has the database, and its errors are its
own.  A method that can refuse a request returns `store::Error`, which
holds either a `Refusal` or a `urf_store::StoreError`, and one that can
only fail returns `StoreError`.  The service turns a refusal into a status
with a code and the details that the client needs to make the same
`Refusal` again, and any `StoreError` into an internal error with its
text.  When routing a message needs an answer from `userd` and there is
none, the error is a `userd_client::Error`, and the service passes it on
as an internal error with its text.

`message::Requester` is whom a request is for, and has the five cases.  A
program makes it once, when it knows who the user is, and gives it with
each request.  A method whose request is refused, because there is no such
message, for example, or because it is not this user's, returns the
`Refusal` as its error, and the program says it in its own words.  Reading
a body marks nothing.  A program calls `Handle::mark_shown` once it has
shown a message to a user, which is one request, `MarkShown`.

The methods of all four handles are asynchronous.  The programs that
call them serve several users or do several things at once, and a caller
that waits for `messagesd` holds no thread while it does.  The client has
no thread of its own.  It makes its connection and its calls on the
runtime of the program that uses it, through `urf::calls`, which
`userd-client` uses too, and so it has to be made inside a runtime.  A
caller that is dropped while it waits gives up its call.  `messagesd`
finishes a request that it has begun, whether or not the caller still
waits for the reply.

A call has thirty seconds (`urf::calls::WITHIN`) to be answered.  After
that the method returns an error, as it does when the connection fails,
and the caller treats it as it does any other failure of a store.

Housekeeping has no such limit.  How long a run takes depends on the size
of the store and on how fast `userd` answers, and `messagesd` finishes it
whether or not the caller still waits, so a caller that gave up would
report a run that succeeded as one that failed.  It waits until
`messagesd` answers or the connection fails.

## When messagesd restarts

The databases are on disk, and each request that changes them is one
transaction, so a restart loses nothing that was acknowledged.  stationd
holds the listening socket while `messagesd` is down.  A call made in that
time connects and waits, and the new process answers it when it is up.
stationd starts it again after one second, unless it has been failing
repeatedly, so a caller of the BBS sees a pause.

A call that was in progress when the process died fails.  The client
does not send it again, because it cannot tell whether the change was
made.  For most requests a second attempt does no harm: killing a
message twice is the same as killing it once.  Storing a message is the
exception.  A forwarding partner that gets no acknowledgment offers the
message again, and its BID shows whether it was stored.  A person who is
told that their message could not be stored may find that it was.

When a partner was last reached is not on disk.  A partner that is called
for its mail may therefore be called once sooner than
`rev_fwd_interval` allows after a restart.

## Tests

The feature `test-util` of `messagesd` serves the real service, with its
stores in memory, on the test's own runtime, and gives the test a client.
Every test of a program that uses messages does
so through that client, and what the tests exercise is then the
conversions and the store together.  Tests of the store itself are in
`messagesd` and call it directly.  A test that needs users as well as
messages takes both from `testkit::messagesd`, which gives `messagesd` a
real `userd`, so that `messagesd` itself does not depend on `userd`
outside its own tests.

Tests of routing, housekeeping and what a forwarding session asks call
the forward task directly and give it a clock they control.  `userd` is the
real one, with its records in memory, or is absent.  A smaller set makes the same
requests through the socket.
