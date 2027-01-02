# Where the BBS's operations belong

Status: approved by the owner on 2026-12-25 and built (urf-knn.68.65).
The owner's answers of 2026-12-24 to the first version's questions are
in the text, and listed at the end.

## The problem

Two programs show a user the BBS: `ubbnode`, for the BBS's commands, and
`webd`, for webmail.  Both read, kill, hold and send messages and change
the user's profile.  It is natural to give them one controller to share,
an object made for a logged-in user that holds the handles to the message
store and the profiles and has a method for each thing the user can do.
Such an object has four faults.

**The rules about one message are applied by the caller.**  The
controller fetches a header, decides whether this user may do the thing,
and then sends a second request that `messagesd` carries out for anyone.
The rule is then written wherever a program reads a message for a person:
in the controller, in the files that FTP and SFTP serve, and in each mail
server.  A program that holds a `message::Handle` and forgets the check
has no check.  The check and the act are also two requests, so a message
can change between them; that matters little for a read and more for a
kill.

This is not a defense against a hostile client; "Trust", below, says
why none is needed.  It is the same argument that
[messages](../messagesd/design/messages.md) makes for filters and
routing: a rule is decided in one place, whichever program the request
came through.

**It writes what `userd` owns.**  To change one field, the controller
reads the user's whole profile from `userd`, puts the whole profile back,
and then sends the White Pages an update.  Two writes that belong
together are then two requests, of which the second can fail alone, and a
profile that is read and written back whole loses whatever another
session changed in between.

**The same lookups are written twice.**  "Where does this callsign get
its mail" is the user's own profile first and the White Pages second.
The BBS asks it to place a message, and `messagesd` asks it to route one.
If each combines the two sources for itself, the answers can differ.

**What remains is one session's state, and only one program has
sessions.**  The BBS in `ubbnode` remembers the message being composed.
Webmail keeps nothing from one HTTP request to the next.

## Options

*Leave the controller in a client library*, where both programs can reach
it.  Every fault above stays, and the next program that reads messages
for a person writes the rule again.

*Give the controller a crate of its own*, shared by `ubbnode` and `webd`.
The rules still run in the caller, the profile is still rewritten whole,
and the crate exists to hold state that one of its two users does not
have.

*Put each piece with its owner.*  The rules about a message go behind
messagesd's requests.  A change to a profile is a request that `userd`
serves whole.  The state of a session stays with the program that has the
session.  Nothing is left for a shared controller to do.

## Design

The third.  There is no shared controller.  `messagesd-client` depends on
`userd-client` all the same, for two things.  `Requester::logged_in`
reads the roles that a login proved, which are `userd-client`'s types,
and `urf-forward`, which has the forwarding protocols, uses the
arithmetic of SRP that is in `userd-client` for the ABTP handshake.
Where those belong is urf-knn.68.261.  Logging in an ABTP caller is not
one of them: `ubbnode` answers the partner, and asks `userd` itself.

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
frames carry until they prove it (at the node, by SRP or with a one-time
password, as [users](../userd/design/users.md) describes), and a user who
logged in by SSH, telnet, the web or a mail protocol has proved it.  A
user is the sysop for a request when both are true, and the program
works that out once for the session, as `ubbnode` does in
`session::Proven`.  A station that calls with the sysop's callsign and
proves nothing is a user.

Such a caller cannot set a password either.  `PASSWORD` in the BBS sets
the password of the callsign the session is for, so `ubbnode` asks
`userd` to set it only when the session has proved that callsign.
Anyone else is refused and told to prove it first, with `PASSWORD` at
the node or by logging in over SSH.  The same holds for a callsign that
has no password yet: the sysop sets its first one, in the mail
administration pages.

What `messagesd` has is therefore the rule and not the knowledge:
what a user may do to a message, given who the program says the user is.

### messagesd: a request about one message says who it is for

The requests that read or change one message (`GetHeader`, `FindHeader`,
`ReadBody`, `ReadAttachment`, `Mark`) say whom they are made for, as a
listing's scope does.  A request names its message by the
station's id for it, or by an area and the message's number there, which
is how a user names one ([message areas](message-areas.md)).  A range a
user types, as in `K 1-5`, is turned into its messages by `FindPlaces`,
which gives the numbers in use in a range of an area whoever the messages
are for, so that the program can answer for each of them.  A request is
for a user, for a traffic handler, for the sysop, for a reader who has
not logged in, who may read bulletins and nothing else, or for the station
itself, as a forwarding session's or housekeeping's is, and is then not
checked.  The five cases are one type in the client, `message::Requester`,
parsed once, and not a callsign with a flag beside it.

`messagesd` decides, in the transaction that does the work.  The rules
are in `messagesd/src/store/message/permission.rs`:

- A personal message may be read, and its attachments fetched, by the
  sysop, by its sender and by whom it is addressed to, a bulletin by
  anyone, and traffic by the traffic handlers and the sysop (`may_read`).
  The rest of the rules are in `allow`.
- A message that is held for the sysop is read and listed by the sysop and
  by its sender, and by nobody else until the sysop releases it.  A user is
  therefore not told of a held message as new mail, and a held bulletin is
  not among those that NNTP and FTP list.  Every listing and every count
  made for a reader takes the messages from one filter (`shown_to` in
  `selection.rs`): those that are not killed and that the reader may read,
  which is `may_read` written in SQL.  A count therefore never says more
  than the listing shows.
- Nobody does anything to a message that they may not read, so `allow`
  begins with `may_read`.  Until the sysop releases a held message, its
  addressee can therefore not kill it or mark it read or unread, and is told
  that the message is not theirs, as anyone else would be.  Its sender and
  the sysop may do with it what they may do with any other.
- A personal message or a bulletin may be killed and unkilled by the
  sysop, its sender and its addressee, and traffic only by the sysop.
- A message is held and released only by the sysop.  The commands are
  also absent from a user's command list, but the rule does not depend on
  that.
- A personal message is marked read only for its addressee.  Reading
  the body does not mark it.  The interface asks for the mark with
  `Mark`, once it has shown the message, because only the interface
  knows that it did: an IMAP client may fetch a body without reading it
  (`BODY.PEEK`), and a caller's link may fail with the text still on its
  way.

A refusal says which: there is no such message, the message is not this
user's, or the message is not in a state the request applies to (already
held, not held).  These are reasons a program can act on, as the store's
other refusals are, and every request about a message returns them the same
way, as a `Refusal` in its `Error`.  Each program turns a `Refusal` into
its own text or status in one place: `ubbnode` in `bbs/format.rs`, and
`webd` where it turns an error into a response.  A `Refusal` that a
message is in the wrong state does not say which state that is, because
the command that was refused tells it.  What a traffic handler may do
with a radiogram is in `messagesd/src/traffic.rs`, and
[traffic-queue](../messagesd/design/traffic-queue.md) describes it.

The scope of a listing has no time in it.  `messagesd` uses its own clock
for everything else, and "older than ten days" should not depend on the
clock of the program that asked.

`Submit` refuses a message to an Internet address when the station has
no gateway, with a reason of its own.  `Address` gives the same answer before
there is a message to submit, and the SMTP server asks it at `RCPT TO`.

### userd: a user's change is one request

`Change` in `Profiles` changes the fields of a profile that are given and
leaves the rest: the name, the home BBS, the hierarchical address, the
location, the postal code, the page length and whether the user wants terse
prompts (the sysop's page sets the last two).  `userd` makes the profile if
there is none, and offers the change to the White Pages as something the
user said, in the same transaction, with its own clock.  The two tables are
in one database file, so this can be one transaction.  Each of the BBS's
profile commands is one call of it, and so is the sysop's page that edits a
user.  Nothing reads a profile in order to write it.  The display of one's
own profile uses `Get`, and shows a blank profile when there is none.

`FindKnown` answers what the station knows of one callsign, field by
field: from the user's own profile where the profile says, from the White
Pages where it does not, and which of the two each answer came from.
`KnownBy` searches both together in the same way.  The BBS asks
`FindKnown` when it places a message and when it shows what is known of a
callsign, and messagesd's routing asks it too, so the three agree.
[users](../userd/design/users.md) describes both requests.

### ubbnode and webd: what is left

`ubbnode`'s BBS mode keeps a small struct of its own in `ubbnode/src/bbs`:
the user and the handles it calls.  The message being composed is in the
BBS's text interface, `TextUi`.  Whether the user is sysop is in the
session's own state, as `session::Proven`, and the BBS reads it there when
it makes a request, so a session that proves itself after it entered the
BBS is the sysop's from its next command.  Replying and copying are a read
followed by a submit, and are in `ubbnode`, since only it does them that
way.  What a user has seen is not kept there: it is messagesd's
([sequences](../messagesd/design/sequences.md)).

Webmail calls the message handle directly, with the user in each request,
and keeps no object between requests.  [bbs-mvc](../ubbnode/design/bbs-mvc.md)
describes the two as views of one model.

`prefixed`, which puts `Re:` or `FW:` before a subject once, is used by
both and depends on nothing, so it is in `urf-mail`.

### The other programs that read mail for a person

FTP and SFTP (`internet_utils::files`), POP3, IMAP and NNTP read messages
for a logged-in user, and say who that is in each request, so the rule
about who may read a message is not written in them.  FTP and SFTP serve
less than the rule allows: a personal message only from its reader's own
areas, and no traffic.  That is a rule about which files there are, and
`internet_utils::files` has it.
NNTP serves bulletins only, to readers who may not have logged in, and
asks for such a reader until one does.

## Examples

A user types `K 7` in their own area.  `ubbnode` sends one request: mark
message 7 of the area KZ2X killed, for the user KZ2X.  `messagesd`
answers that it is done, that the area has no message 7, or that the
message is not KZ2X's, and `ubbnode` prints the line for that answer.  If
the session has proved KZ2X and `userd` says KZ2X is sysop, the request
is for the sysop KZ2X, and `messagesd` kills the message whoever it
belongs to.

A user types `HOMEBBS W1AW.#EMA.MA.USA.NOAM`.  `ubbnode` sends one request
for the change: KZ2X's home BBS and hierarchical address are this.  `userd`
changes the profile and the White Pages record together.  `ubbnode` then
reads the profile and shows the user both.

A user types `SP N7LEM`.  `ubbnode` asks `userd` once what is known of
N7LEM.  If the profile has neither address and the White Pages have one, the
answer says that the home BBS came from the White Pages, which is what the
BBS tells the user.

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
