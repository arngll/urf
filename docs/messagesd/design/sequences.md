# Sequences

A user of the BBS wants to read what is new to them.  The station kept one
number for that in the user's profile, the last message listed, and `L`
listed the messages above it.  One number cannot say it.  A listing of old
messages put the number back, a listing of one's own mail moved it past
bulletins that were never shown, and reading a message changed nothing.

MH answers the same question with sequences, and the station takes the
idea from MH: a sequence is a named set of the messages of one folder,
kept for one user.  It does not take MH's commands or its reserved names.

## Areas

The station's folders are its areas.  A message addressed to a station or
a category is in the area of that name: the category of a bulletin (`/WX`,
`/ALL`), or the station that a personal or traffic message is for.  A
user's own mail is the area named by their callsign, such as `/N7LEM`.
Every message is also in its sender's sent area, `/N7LEM/SENT`, and a
message to an Internet address is in no other.  A user may make areas
under their own as well, and file messages in them.  A message has a
number in each area it is in ([message
areas](../../design/message-areas.md)).

## A user's sequences in an area

`messagesd` keeps each user's sequences, because they are facts about
messages and it has the messages.  A sequence belongs to one user and one
area, and has a name: a user's `todo` in `/WX` and the same user's `todo`
in `/ALL` are two sequences, and marking one leaves the other as it was.
A program names the user in each request that reads or changes a
sequence, as a listing already names the user it is for.

A name is a letter followed by letters and digits, and upper and lower
case are the same name.  `new` is refused, because it means something
that a user's sequence could not.

## Seen and new

`seen` is the sequence the station keeps for a user in each area: the
messages of that area the user has read.  A message joins it when an
interface has shown the user its body, and the interface says so, because
only it knows that it did.  `DD`, which sends a message as a file over
DIDADIT, has shown it when the receiver has acknowledged the whole file,
and a transfer that fails marks nothing.  `SR` and `SC`, which reply to a
message and copy it without showing it, mark nothing either, so a message
that was new stays new.  A message joins `seen` in the area
the user read it in and in no other.  A message a user sends joins it as
well, in every area the message is in except the user's own: its author
has seen it.  Mail to oneself is therefore seen in one's sent area, and is
new in one's own area like any other mail that arrives there.  A user may
also mark `seen` as any other sequence.

What is new to a user is the negation of `seen`: the messages the user
may read and has not.  Nothing is kept for it.  A message that is held
and then released, or killed and then restored, is new without anything
being done, and a user who calls for the first time has seen nothing.
Were the new messages what the station kept, every arriving bulletin would
have to be added for every user, including those who have never called.

A listing changes no sequence; reading does.  A bare `L` lists what is
new in the current area, and lists it again until the user reads it or
marks it.  This is where the BBS departs from FBB and LinBPQ, in which a
listing itself moves the mark.

## What a user types

`[new]` is the messages the user has not seen, and `[sequence NAME]` is
the messages in the user's sequences of that name.  Both are selections,
and go wherever a message list does: `L [and [new] [bulletins WX]]`,
`R [sequence todo]`, `K [and [mine] [sequence done]]`.  `[sequence NAME]`
covers every area.  `[within NAME]` is the messages in one area, named as
`AREA` takes it, so `[and [within WX] [sequence todo]]` is what is in the
user's `todo` in `/WX`.

A message in two areas is judged in one of them, the one it is listed
under.  That is the area the selection names, and otherwise its
addressee's area, or if it is not there the one it was put in first of
those the user may open.  So a mark
made in the sent area on a message to a station is seen by a selection
that names the sent area, as `L [and [within SENT] [sequence todo]]` does,
and not by `L [sequence todo]` alone.

`MARK NAME which` adds messages to the user's sequences of that name,
each to the sequence of the area it is listed under, and makes a sequence
where there was none.  Each argument is marked by itself, so `MARK TODO
/K1ABC/1 SENT/1`, in which both arguments name one message, marks it in both
areas.  `MARK NAME which /DELETE` takes them out, and a sequence with no
members is gone.  `MARK` alone lists the user's sequences, one line for
each area and name, with the number of members; `L [sequence NAME]` shows
the messages.

Catching up on an area is `MARK SEEN [bulletins WX]`, and `MARK SEEN
[all]` catches up on everything.  `MARK SEEN WX/42 /DELETE` makes a
message new again.

`LC` lists the bulletin areas and then the areas the user made, and says of
each how many of its messages are new to the user.

## What is kept

One table holds a row for each member of a sequence: the user, the area by
its full name, the name of the sequence and the message.  The area is one
of those the message is in, the one it is listed under, and is found in
the statement that adds the row.  Marking by a selection is one statement,
in which `messagesd` applies the selection and the rule for
what the user may read, so that a user cannot mark a message they could
not list.  When housekeeping removes a message for good, its rows go with
it, and when a message is taken out of an area, its rows for that area do.
A message that is filed in an area gets a row there for each sequence of
its user's that it was in where it was filed from.

The message's own status is apart from this.  `N` and `Y` say whether the
addressee has read a personal message, and belong to the message: the
sender sees them, and a forwarding partner does.  `seen` says what one
user has read, of any kind of message, and belongs to the user.

## What this replaces

The profile's last message listed is gone from `userd`, from its interface
and from the sysop's page that edits a user.  A listing's scope no longer
carries it.

## What is not built

Sequences that every reader of an area shares, as MH's public sequences
are, have no counterpart yet.  The mail servers do not use `seen`: IMAP's
`\Seen` on a bulletin would be this, per user.
