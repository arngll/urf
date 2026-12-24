# messagesd: the message store

Many programs read and write a station's messages.  A caller of the BBS
reads and sends them in an `ubbnode` of their own.  The web pages, the
Internet mail and news servers, the forwarding schedule and the gateway
to an Internet provider do the same in stationd.  `messagesd` is the one
program that has the message store open, and all of these ask it.  It is
a service that stationd starts
([supervision](../../stationd/design/supervision.md)).

The alternative is for every program to open the database files, which
SQLite permits, and the profiles, the White Pages, the heard list and
the identities are shared that way
([session-manager](../../stationd/design/session-manager.md), section
3).  For messages it has two costs.  The schema becomes an agreement
among all the programs, so a change to it has to be made in every one at
the same moment.  And no program sees every change, so nothing can act
on the arrival of a message unless it looks for one.  With one owner the
tables are private to `messagesd`, and it sees each message as it is
stored.

## What it owns

`messagesd` owns two databases, `messages.db` and `hadr.db`, in the
directory that its block of the configuration names
([config](../../stationd/config.md)).

The first holds each message's header, body and attachments; the BIDs
the station has seen, which outlive the messages they came with; and the
queue, which says which messages wait for which forwarding partner.
The queue is with the messages because a message is queued and marked
routed in one transaction.  The second holds the forwarding history: how
each partner has done in delivering to each destination, by which the
station chooses among partners that reach the same place.

The rest of the BBS uses the store and is not part of the service.  The
BBS's rules, such as who may read or kill a message, are in the client
library, in `messagesd_client::bbs`, and run in the program that has the
caller.  Routing and the forwarding sessions are stationd's.

## What can be asked

The interface is `messages.v1`, in `api/messages`.  It has three
services, one for each subject.

**`Messages`** is about messages themselves.  `Create` stores one, with
its body and attachments, and answers with its number.  It gives the
message a BID if it came without one, and it refuses a BID the station
has seen.  `GetHeader`, `ReadBody` and `ReadAttachment` read a message by
its number; the header lists the attachments but does not hold them.

`List` answers with a stream of headers, and the request says which:
those to a user, those of a bulletin category, bulletins stored since a
time or after a number, those whose lifetime has passed, those that a
BBS user's selection picks out, or all of them.  It is one request
because the answer is always the same thing, a list of headers in order.
It is a stream because the list has no fixed bound.  `Search` is for the
sysop's web page, which shows one page of the matches and needs to know
how many there are in all.

`Mark` changes the state of one message: killed or not, held or not,
read, or delivered.  `KillEach` kills a set of messages together, and
`Purge` removes what was killed and the BIDs that are older than a given
age.  `CountUnread`, `ListUnreadRecipients`, `ListCategories` and
`CountTraffic` answer from the whole store without sending the headers.
`KnowsBid` says whether a message offered to the station has been here
before.  `GetNextId` and `SetNextId` read and raise the number the next
message will get.

**`Queue`** is about messages waiting to be forwarded.  `List` answers
with the numbers of the messages waiting for one partner, of every
message queued, of those not yet routed, or of the email that has not
been handed to the gateway.  `Enqueue` queues a message for some
partners, and can mark it routed in the same transaction.  `ConfirmSent`
takes a message out of a partner's queue once the partner has it, and
`UnrouteUnsent` puts back what is still queued, so that it is routed
again under a new configuration.

**`History`** is about the forwarding history.  `Record` adds the outcome
of a forwarding session, `SetHops` records how far away a partner is,
`SelectPartner` names the partner that has done best for a destination,
`DiscardStale` forgets partners not heard of lately, and `List` answers
with everything for the sysop's `FWDSTAT`.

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
programs use.  A `Client` has two handles, `messages` and `hadr`.  Their
methods take and return the types in `urf::types`, and report failure as
the `StoreError` that every store reports.

The methods are synchronous.  A method starts the call on a thread that
the client keeps for the purpose, with a tokio runtime of its own, and
waits for the answer.  Nearly two hundred places in stationd, `ubbnode`
and the Internet servers call these methods, many from code that is not
asynchronous, and they were written for a store that answers through a
channel in the same way.  An asynchronous client is better, since a
waiting call then holds no thread, and it can replace this one a program
at a time.  The client does not use its caller's runtime, because a
caller that blocks the only thread of a runtime would stop the call it is
waiting for.

A call has thirty seconds to be answered.  After that the method returns
an error, as it does when the connection fails, and the caller treats it
as it does any other failure of a store.

## When messagesd restarts

The databases are on disk, and each request that changes them is one
transaction, so a restart loses nothing that was acknowledged.  stationd
holds the listening socket while `messagesd` is down.  A call made in that
time connects and waits, and the new process answers it when it is up.
stationd starts it again after one second, unless it has been failing
repeatedly, so a caller of the BBS sees a pause.

A call that was in progress when the process died fails.  The client does
not send it again, because it cannot tell whether the change was made.
For most requests a second attempt does no harm: killing a message twice
is the same as killing it once.  `Create` is the exception.  A forwarding
partner that gets no acknowledgment offers the message again, and its
BID shows whether it was stored.  A person who is told that their message
could not be stored may find that it was.

## Tests

The feature `test-util` of `messagesd` serves the real service, with its
stores in memory, on a thread and a runtime apart from the test's, and
gives the test a client.  Every test of a program that uses messages does
so through that client, and what the tests exercise is then the
conversions and the store together.  Tests of the store itself are in
`messagesd` and call it directly.
