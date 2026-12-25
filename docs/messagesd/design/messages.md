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
SQLite permits, and the heard list is shared that way
([session-manager](../../stationd/design/session-manager.md), section
3).  For messages it has two costs.  The schema becomes an agreement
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
([config](../../stationd/config.md)).

The first holds each message's header, body and attachments; the BIDs
the station has seen, which outlive the messages they came with; and the
queue, which says which messages wait for which forwarding partner.  The
queue is with the messages because a message is queued and marked routed
in one transaction.  The users' sequences are there too, because they
are sets of messages.  The second holds the forwarding history: how each
partner has done in delivering to each destination, by which the station
chooses among partners that reach the same place.

## The rules it applies

A message entered here or received from a partner passes the operator's
filters, which accept it, hold it for the sysop or refuse it
([mail-filters](mail-filters.md)).  One that is held is stored with a
notice to the sysop that says why.  A message from a partner is also held
when its R: lines show that it is looping or is dated implausibly
([r-lines](r-lines.md)).  `messagesd` gives the message its date, by its
own clock.

Routing then decides which partners the message is queued for
([mail-routing](mail-routing.md)).  The store records whether each
message has been routed, so one that was stored while nothing asked for
it to be routed is found the next time something does.

Housekeeping kills the messages whose lifetime has passed, tells the
sender of a personal message that was never delivered, removes what was
killed and the BIDs that are old, forgets partners not heard of lately,
deletes old packet logs, and sends the White Pages broadcast
([white-pages](../../ubbnode/design/white-pages.md)).

One task, the forward task (`messagesd::forward`), does the routing and
the housekeeping and answers what a forwarding session asks.  It has a
thread of its own and takes one request at a time, so two requests never
route the same message at once.

What a caller of the BBS may do is not a rule of this kind.  Who may read
or kill a message depends on who is logged in, which only the program
with the caller knows, so those checks are in the client library, in
`messagesd_client::bbs`, and run in that program.

`messagesd` calls nobody and has no attachment to packetd.  The sessions
that carry forwarding are in `rfmsgsfwd`, which stationd starts to call a
partner, and in `ubbnode` and `relay`, which answer them.  They ask
`messagesd` what to offer and tell it what was accepted and what was sent
([forward-session](../../ubbnode/design/forward-session.md)).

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
A message received from a partner is stored whether or not `userd`
answers, because the partner will not send it twice; only what the White
Pages would have learned from it is lost, and the log says so.

## What can be asked

The interface is `messages.v1`, in `api/messages`.  It has five
services, one for each subject.

A message has a serial number, which counts every message of the station,
and a number in each area it is in ([message
areas](../../design/message-areas.md)).  The store gives them when it
stores the message, and gives none of them a second time.  A request that
acts on one message names it by its serial number.  A person sees an area
and the number in it.  A listing gives them with each message, `ListPlaces`
gives all that one message has, and a selection and `FindHeader` find
messages by them.

**`Messages`** is about messages themselves.  `Create` stores one, with
its body and attachments, and answers with its serial number.  It gives the
message a BID if it came without one, and it refuses a BID the station
has seen.  `Submit` puts a message a user has written through the rules
first, and answers that it was stored, stored and held, refused by a
filter, or known by its BID.  A message addressed to a sent area is refused
as a filter would refuse it, since a sent area holds what its user sent.
It does not route the message; the caller asks for that with
`RoutePending`.  `GetHeader`, `ReadBody` and `ReadAttachment` read a
message by its serial; the header lists the attachments but does not hold
them.  `FindHeader` answers with the header of the message that has a
number in an area, for a program such as the FTP server that was given a
name rather than a serial.  It finds a killed message too, and the caller
decides who may see it.

`List` answers with a stream of messages, each with its header and the
area and number it is listed under, and the request says which: those to a
user, those of a bulletin category, those a user sent, those whose
lifetime has passed, or those that a BBS user's selection picks out.  It
is one request because the answer is always the same thing, a list of
messages in order.  It is a stream because the list has no fixed bound.
`ListHeaders` answers in the same way for a program that has no use for
the area, such as one that goes through the bulletins to publish them:
with the bulletins stored since a time or after a serial, or with every
message.  `Search` is for the
sysop's web page, which shows one page of the matches and needs to know
how many there are in all.

`Mark` changes the state of one message: killed or not, held or not,
read, or delivered.  `KillEach` kills a set of messages together, and
`Purge` removes what was killed and the BIDs that are older than a given
age.  `MarkSequence` adds messages to a user's sequences of one name or
takes them out, and `ListSequences` says which sequences a user has;
[sequences](sequences.md) describes them.  `CountUnread`,
`ListUnreadRecipients`, `ListCategories` and `CountTraffic` answer from
the whole store without sending the headers.  `KnowsBid` says whether a
message offered to the station has been here before.  `GetNextId` and
`SetNextId` read and raise the serial the next message will get.

**`Queue`** is about messages waiting to be forwarded.  `List` answers
with the serials of the messages waiting for one partner, of every
message queued, of those not yet routed, or of the email that has not
been handed to the gateway.  `Enqueue` queues a message for some
partners, and can mark it routed in the same transaction.
`UnrouteUnsent` puts back what is still queued, so that it is routed
again.

**`Forward`** is about the forwarding partners.  A session with a partner
uses most of it.  `GetOffer` says what to offer the partner, and that a
caller is one.  `Decide` says which of its proposals to accept, `Receive`
takes a message from it, `ListOutgoing` answers with a stream of what
waits for it, and `ConfirmSent` takes a message out of its queue once it
has it.  `NoteReached` and `EndSession` report how the session went.

stationd's timers use `RoutePending`, which routes what has not been
routed, `RunHousekeeping`, and `RunQueue`, which says that it is time to
call a partner.  `PlaceCalls` is how `messagesd` has a partner called:
stationd opens it once, each partner to call comes down one stream, and
what became of the call goes back up the other.  `ListPartners`,
`GetPartner`, `QueueFor`, `ForwardNow` and `Reroute` are the sysop's.

**`History`** is about the forwarding history.  `Record` adds the outcome
of a forwarding session, `SetHops` records how far away a partner is,
`SelectPartner` names the partner that has done best for a destination,
`DiscardStale` forgets partners not heard of lately, and `List` answers
with everything for the sysop's `FWDSTAT`.

**`Control`** is about `messagesd` itself, and stationd uses it when the
station shuts down ([supervision](../../stationd/design/supervision.md)).
`StopForwarding` says that no partner is to be called any more.  The
stream of `PlaceCalls` ends, `RunQueue` names nobody, and `ForwardNow`
answers that the call failed.  Messages are still routed and queued, so
that the partners are called for them when the station is next up, and a
session with a partner that has already begun goes on.  `Quiesce` brings
the stores to rest.  `messagesd` finishes the requests that it is
serving, including one whose caller has stopped waiting for the answer,
and refuses every other request with a text that says the station is
shutting down.  It answers `Quiesce` when the last of them has finished,
and from then on nothing reads or writes the stores.  Neither request is
undone, except by starting `messagesd` again, and asking for either a
second time does no harm.

A request is parsed before the store sees it.  One that is malformed is
refused with a text that names the field and says what is wrong with it.
A refusal by the store itself, such as a BID already known or a message
that is not there, carries a reason that a program can act on as well as
a text.  The store has methods that its own tests need, to lose a body or
to set the time a message was read, and these cannot be asked for.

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
programs use.  A `Client` has two handles, `messages` and `hadr`, and
`Client::forward` makes a third for forwarding from the partners'
configuration.  Their methods take and return the types in `urf::types`
and `urf::mail`, and report failure as the `StoreError` that every store
reports.  `Client::quiesce` belongs to no handle, because it concerns the
whole service.

The methods of the forwarding handle are asynchronous, because the
sessions that use it are.  Those of the other two are synchronous.  A
method starts the call on a thread that the client keeps for the
purpose, with a tokio runtime of its own, and waits for the answer.
Nearly two hundred places in stationd, `ubbnode` and the Internet
servers call these methods, many from code that is not asynchronous, and
they were written for a store that answers through a channel in the same
way.  An asynchronous client is better, since a waiting call then holds
no thread, and it can replace this one a program at a time.  The client
does not use its caller's runtime, because a caller that blocks the only
thread of a runtime would stop the call it is waiting for.

A call has thirty seconds to be answered.  After that the method returns
an error, as it does when the connection fails, and the caller treats it
as it does any other failure of a store.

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
stores in memory, on a thread and a runtime apart from the test's, and
gives the test a client.  Every test of a program that uses messages does
so through that client, and what the tests exercise is then the
conversions and the store together.  Tests of the store itself are in
`messagesd` and call it directly.

Tests of routing, housekeeping and what a forwarding session asks call
the forward task directly and give it a clock they control.  `userd` is the
real one, with its records in memory, or is absent.  A smaller set makes the same
requests through the socket.
