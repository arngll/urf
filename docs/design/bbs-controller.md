# Where the BBS's operations belong

Status: approved by the owner on 2026-12-25 and built (urf-knn.68.65).
The owner's answers of 2026-12-24 to the first version's questions are
in the text, and listed at the end.  One thing came out otherwise than
proposed: `messagesd-client` still depends on `userd-client`, for the
reason "Proposal" gives.

## What is there now

`messagesd_client::bbs::Bbs` (`messagesd/client/src/bbs.rs`, 565 lines)
is what [bbs-mvc](../ubbnode/design/bbs-mvc.md) calls the controller.  A
program makes one for a logged-in user, from the user's callsign, whether
the user is acting as sysop, and handles to the message store, the
profiles and the forward task.  Its methods list, read, kill, hold and
send messages and change the user's profile.  Two programs use it:
`ubbnode`, for the BBS's commands, and `webd`, for webmail.

It is in messagesd's client library because of what it depends on, and
for no other reason.  It was in `urf::mail` while the stores were in
`urf`.  When the message store became `messagesd` (urf-knn.68.11), the
handles it calls became the client's, `urf` cannot depend on a client
library, and neither `ubbnode` nor `webd` may depend on the other.  The
client library was the one crate that both already linked.

[messages](../messagesd/design/messages.md) gives the reasoning that kept
its checks out of `messagesd`: "Who may read or kill a message depends on
who is logged in, which only the program with the caller knows, so those
checks are in the client library ... and run in that program."  The
premise is right and the conclusion does not follow from it.  The program
with the caller knows who is logged in, and can say so in the request.
One request already works that way: a listing carries the user's callsign
and whether the user is sysop (`message::Scope`), and `messagesd` applies
them to the query.

## What is wrong with it

**The rules about one message are applied by the caller.**  `Bbs::read`,
`attachment`, `kill`, `unkill` and `deliver` each fetch the header, decide
in the client whether this user may do the thing, and then send a second
request that `messagesd` carries out for anyone.  `messagesd` has the rule
for a listing and not for the message the listing names.  The rule is
therefore written wherever a program reads a message for a person: in
`Bbs`, again in `internet_utils::files::header_at` for FTP and SFTP, and
in whatever each mail server does to the same end.  A program that holds a
`message::Handle` and forgets the check has no check.  The check and the
act are also two requests, so a message can change between them; that
matters little for a read and more for a kill.

This is not a defense against a hostile client; "Trust", below, says
why none is needed.  It is the same argument messages.md makes for
filters and routing: a rule is decided in one place, whichever program
the request came through.

**It writes what `userd` owns.**  `set_name`, `set_homebbs`, `set_qth` and
`set_zip` each read the user's whole profile from `userd`, change one
field, put the whole profile back, and then send the White Pages an
update.  So messagesd's client depends on userd's client; two writes that
belong together are two requests, of which the second is allowed to fail
with a log line; and a profile read and written back whole loses whatever
another session changed in between.  `webd`'s sysop page edits a profile the same
way.

**The same lookups are written twice.**  "Where does this callsign get
its mail" is the user's own profile first and the White Pages second.
`Bbs::placed` does that with two requests, and `messagesd`'s routing does
it again with two of its own (`messagesd/src/routing.rs`).  `Bbs::known`
is a third variant, and differs from the other two in one case: a profile
that has a name and no home BBS hides the White Pages' home BBS from
`known` and not from `placed`.

**What remains is one session's state, and only one program has
sessions.**  `Bbs` remembers the message being composed.  `webd` makes a
new `Bbs` for every HTTP request and uses seven of its methods, none of
which keep anything.  Only `ubbnode` composes, replies and copies through
it.

**One rule is asked of the wrong party.**  `Bbs::reaches` says whether a
message may go to an Internet address, which depends on whether the
station has a gateway.  The interface asks it before sending, the SMTP
server has the same test of its own (`smtp/src/lib.rs`), and `Submit`
does not refuse.

## Options

*Leave it.*  The code works and is tested.  Every fault above stays, and
the next program that reads messages for a person writes the rule again.

*Give the controller a crate of its own*, shared by `ubbnode` and `webd`.
This removes the odd dependency of one client on the other and changes
nothing else: the rules still run in the caller, the profile is still
rewritten whole, and the crate would exist to hold state that one of its
two users does not have.

*Put each piece with its owner.*  The rules about a message go behind
messagesd's requests.  A change to a profile becomes a request that
`userd` serves whole.  The state of a session stays with the program that
has the session.  Nothing is left for a shared controller to do.

## Proposal

The third.  When it is done `messagesd_client::bbs` does not exist.
`messagesd-client` was to stop depending on `userd-client` as well, and
does not: its ABTP module answers a forwarding partner and logs the
caller in through userd's client.  Whether that module belongs in
messagesd's client is urf-knn.68.91.

### Trust

The programs of a station are one trust domain.  stationd starts them,
they reach each other over sockets in a directory that only the station
can open, and each is the station's own code.  A service takes a program
at its word.  When `ubbnode` says that a request is for KZ2X and that
KZ2X is the sysop, `messagesd` does not ask how it knows and does not
check with `userd`.

`ubbnode` does know.  `userd` is what says who holds the sysop role, and
the program with the session is what knows whether the session proved
its callsign: a caller over the air is known by the callsign their
frames carry until they prove it (by SRP at the node today; a one-time
password scheme over the radio would be another way), and a user who
logged in by SSH, telnet, the web or a mail protocol has proved it.  A
user is the sysop for a request when both are true, and the program
works that out once for the session, as `ubbnode` does in
`session::Proven`.  A station that calls with the sysop's callsign and
proves nothing is a user.

What moves into `messagesd` is therefore the rule and not the knowledge:
what a user may do to a message, given who the program says the user is.

### messagesd: a request about one message says who it is for

The requests that read or change one message (`GetHeader`, `FindHeader`,
`ReadBody`, `ReadAttachment`, `Mark`, `KillEach`) gain what a listing's
scope already has: the callsign of the user the request is made for and
whether that user is the sysop.  A request names its message by the
station's id for it, or by an area and the message's number there, which
is how a user names one ([message areas](message-areas.md)).  A range a
user types, as in `K 1-5`, is turned into its messages by `FindPlaces`,
which gives the numbers in use in a range of an area whoever the messages
are for, so that the program can answer for each of them.  A request may
instead be for a reader who has not logged in, who may read bulletins and nothing else, or for nobody, which
is the station's own request, as a forwarding session's or housekeeping's
is, and is not checked.  The four cases (a user, the sysop, a reader who
has not logged in, the station) are one type in the client, parsed once,
and not a callsign with a flag beside it.

`messagesd` decides, in the transaction that does the work:

- A message may be read, and its attachments fetched, by the sysop, by
  its sender and by whom it is addressed to, and a bulletin by anyone.
  This is `Header::readable_by`, which moves from `urf::types` to
  `messagesd`, since nothing else will need it.
- A message may be killed and unkilled by the sysop, its sender and its
  addressee.
- A traffic message may be marked delivered by the sysop or its
  addressee, and only a traffic message can be.
- A message is held and released by the sysop.  Today nothing checks
  this: the commands are absent from a user's command list, which stays
  true and stops being the only thing in the way.
- A personal message is marked read only for its addressee.  Reading
  the body does not mark it.  The interface asks for the mark with
  `Mark`, once it has shown the message, because only the interface
  knows that it did: an IMAP client may fetch a body without reading it
  (`BODY.PEEK`).

A refusal says which: there is no such message, the message is not this
user's, or the message is not in a state the request applies to (already
held, not held, not traffic).  These are reasons a program can act on, as
the store's other refusals are, and the client's methods return them as
the outcome types the controller has now (`Read`, `KillResult`,
`Holding`, `DeliverResult`), which move to the client's `message` module.

The scope of a listing loses its time.  `messagesd` uses its own clock
for everything else, and "older than ten days" should not depend on the
clock of the program that asked.

`Submit` refuses a message to an Internet address when the station has
no gateway, with a reason of its own.

### userd: a user's change is one request

`Profiles` gains a request that changes the fields of a profile that are
given and leaves the rest: the name, the home BBS, the location, the
postal code, the page length and whether the user wants terse prompts
(the sysop's page sets the last two).  `userd` makes
the profile if there is none, and offers the same change to the White
Pages as something the user said, in the same transaction, with its own
clock.  The two tables are in one database file, so this can be one
transaction.  The BBS's four profile commands each become one call of
it, and so does the sysop's page that edits a user.  Nothing then reads a
profile in order to write it, and `Put` goes.  `GetOrCreate` goes with
it: the display of one's own profile, which reads a profile into
existence, uses `Get`, and shows a blank profile when there is none.

`Profiles` gains a second request that answers what the station knows of
one callsign, field by field: from the user's own profile where the
profile says, from the White Pages where it does not, and which of the
two each answer came from.  `KnownBy` already searches both together; this
is the same for one callsign.  It replaces the two requests in
`Bbs::placed`, the two in messagesd's routing, and `Bbs::known`, and the
three then agree.

### ubbnode and webd: what is left

`ubbnode`'s BBS mode keeps a small struct of its own in `ubbnode/src/bbs`:
the user and the message being composed.  Whether the user is sysop is
not in it.  The session already has that, as `session::Proven`, and the
BBS reads it there when it makes a request, so a session that proves
itself after it entered the BBS is the sysop's from its next command.
The controller has a copy today only because it is a type in another
crate that cannot see the session, and the copy has to be brought up to
date by hand (urf-knn.68.68).  Replying and copying are a read followed
by a submit, and stay in `ubbnode`, since only it does them that way.
What a user has seen is not kept there: it is messagesd's
([sequences](../messagesd/design/sequences.md)).

Webmail calls the message handle directly, with the user in each request,
and keeps no object between requests, as now.

`prefixed`, which puts `Re:` or `FW:` before a subject once, is used by
both and depends on nothing; it goes to `urf::mail`.

### The other programs that read mail for a person

FTP and SFTP (`internet_utils::files`), POP3, IMAP and NNTP read messages
by number for a logged-in user.  With the user in the request they need
no check of their own, and `header_at`'s goes.  They change in the same
piece of work as the BBS, because the point of the change is that the
rule is written once.  NNTP serves bulletins only, to readers who may not
have logged in, and asks for such a reader.

## Examples

A user types `K 7` in their own area.  Today `ubbnode` asks for the
header of message 7 of the area KZ2X, compares its sender and addressee
with the user, and then asks for the message to be marked killed.  After
the change it sends one request: mark message 7 of the area KZ2X killed,
for the user KZ2X.  `messagesd` answers that it is done, that the area
has no message 7, or that the message is not KZ2X's, and `ubbnode` prints
the line for that answer.  Had the session proved KZ2X and `userd` said
KZ2X is sysop, the request would be for the sysop KZ2X, and `messagesd`
would kill the message whoever it belonged to.

A user types `NH W1AW.#EMA.MA.USA.NOAM`.  Today `ubbnode` reads the
profile, sets the field, writes the profile, and tells the White Pages.
After the change it sends one request: KZ2X's home BBS is this.  `userd`
changes the profile and the White Pages record together.

A user types `SP N7LEM`.  Today `ubbnode` asks `userd` for N7LEM's home
BBS from the profiles and, finding none, asks again of the White Pages.
After the change it asks once what is known of N7LEM, and the answer says
the home BBS came from the White Pages, which is what the BBS tells the
user.

## Documents that change with it

- [messages](../messagesd/design/messages.md): the paragraph that says a
  caller's checks are not messagesd's rules is replaced by the rules
  above, and the description of the requests says who each is for.
- [bbs-mvc](../ubbnode/design/bbs-mvc.md): there is no shared controller.
  The model is the two services with their rules; `ubbnode` and webmail
  are two interfaces to them.
- [users](../userd/design/users.md): the two new requests, and what
  `userd` does to the White Pages when a user changes a profile.

## Order of work

Everything changes in one piece of work, and nothing of it lands until
all of it does.  The interfaces are replaced outright: no request keeps
an old form beside the new one, and no program is left on the old
checks for a time.  Within the work the commits are in this order, each
with its tests first.

1. `userd`: the two requests and their client methods; `Put` and
   `GetOrCreate` go.
2. `messagesd`: the user in the five requests, the rules and the
   refusals, the client's methods and outcome types,
   and routing's lookup changed to userd's second request.
3. `ubbnode` and webmail call the handles; `ubbnode` gets its session
   struct; the sysop's page uses userd's first request;
   `messagesd_client::bbs` is deleted.
4. FTP, SFTP, POP3, IMAP and NNTP name the user and lose their checks.

## Decided

The owner, 2026-12-24:

1. `userd` says whether a user is sysop.  The program with the session
   asks it and says so in its requests, and a service takes the program's
   word, because the station's programs are one trust domain.
2. An explicit request marks a message read.
3. No `Put` stays.
4. Everything changes in the same step.
5. The sysop's role needs proof: SSH, SRP, or some one-time-password
   scheme over the radio.  The BBS in `ubbnode` gave the role by
   callsign alone; that is urf-knn.68.66, changed apart from this work.
6. What is new to a user is said by a sequence, in MH's sense, and not
   by a last message listed: one sequence for each user in each area,
   holding the messages of that area the user has seen.  What is new is
   its negation.  Reading marks a message; listing marks nothing.  This
   is built apart from the rest and ahead of it (urf-knn.68.70), and
   [sequences](../messagesd/design/sequences.md) describes it: `messagesd`
   keeps the sequences, and the profile in `userd` loses the number.
