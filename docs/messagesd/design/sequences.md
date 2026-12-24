# Sequences

A user of the BBS wants to read what is new to them.  The station kept one
number for that in the user's profile, the last message listed, and `L`
listed the messages above it.  One number cannot say it.  A listing of old
messages put the number back, a listing of one's own mail moved it past
bulletins that were never shown, and reading a message changed nothing.

MH answers the same question with sequences, and the station now does what
MH does.  The model is nmh's, as `mh-sequence(5)` and `mark(1)` describe it.

## What a sequence is

A sequence is a name for a set of messages.  Each user has their own, and
`messagesd` keeps them, because they are facts about messages and it has
the messages.  A program names the user in each request that reads or
changes a sequence, as a listing already names the user it is for.

A name is a letter followed by letters and digits, and upper and lower case
are the same name.  MH's reserved names (`first`, `last`, `cur`, `prev`,
`next`, `all`, `new`) are refused, and so is `unseen`, which means
something here that a user's sequence could not.

## Areas

In MH a sequence belongs to a folder, and a message number means something
only within its folder.  The station's folders are its areas.  The area of
a message is whom it is addressed to: the category of a bulletin (`WX`,
`ALL`), or the station that a personal or traffic message is for.  A
user's own mail is the area named by their callsign.

Message numbers here are the station's and not an area's, and a message is
in one area for as long as it exists.  So a user, a name and a number
already say which area a member is in, and the store keeps the area
nowhere else.  A sequence is listed, counted and marked area by area: the
members of `seen` in `WX` and the members of `seen` in `ALL` are apart, and
marking one area leaves the other as it was.

## Seen and unseen

`seen` is the one sequence the station keeps for a user.  A message joins
it when an interface has shown the user its body, and the interface says
so, because only it knows that it did.  `unseen` is the negation of `seen`:
the messages the user may read that are not in it.  MH writes the same
thing as `notseen`, with its `Sequence-Negation` entry.

MH keeps `unseen` itself, and adds each message to it when the user's
`inc` brings the message into the folder.  A station's areas are shared,
and nothing brings a bulletin in for one user.  Keeping `unseen` would mean
adding every arriving bulletin to it for every user, including those who
have never called, or noticing later which messages a user had yet to be
given.  Keeping `seen` needs neither.  A message that is held and then
released, or killed and then restored, is unseen without anything being
done, and a user who calls for the first time has seen nothing.

A listing changes no sequence, as `scan` changes none.  A bare `L` lists
what is unseen, and lists it again until the user reads it or marks it.
This is where the BBS departs from what FBB and LinBPQ do, in which a
listing itself moves the mark.

A user's sequences are private.  MH makes a sequence private when the user
cannot write the folder, and no user can write a shared area.

## What a user types

`[sequence NAME]` is the messages in a sequence, and `[unseen]` is those
not yet seen.  Both are selections, and go wherever a message list does:
`L [and [unseen] [bulletins WX]]`, `R [sequence todo]`,
`K [and [mine] [sequence done]]`.

`MARK NAME which` adds messages to a sequence, and makes the sequence if
there was none.  `/DELETE` takes them out instead, and a sequence with no
members is gone.  `/ZERO` empties the sequence first, so that it becomes
exactly the messages named.  `MARK` alone lists the user's sequences, one
line for each area and name, with the number of members; `L [sequence
NAME]` shows the messages.  MH's `mark -list` prints the numbers
themselves, which over a radio link is more than anyone wants of a `seen`
of some thousands.

Catching up on an area is `MARK SEEN [bulletins WX]`, and `MARK SEEN [all]`
catches up on everything.  `MARK SEEN 1042 /DELETE` makes a message unseen
again.

`LC` lists the bulletin areas, and says of each how many of its messages
the user has not seen, as MH's `flist` does of folders.

## What is kept

One table holds a row for each member: the user, the name and the message.
Marking by a selection is one statement, in which `messagesd` applies the
selection and the rule for what the user may read, so that a user cannot
mark a message they could not list.  When housekeeping removes a message
for good, its rows go with it; MH likewise drops a number from a sequence
when the message is gone.

The message's own status is apart from this.  `N` and `Y` say whether the
addressee has read a personal message, and belong to the message: the
sender sees them, and a forwarding partner does.  `seen` says what one user
has read, of any kind of message, and belongs to the user.

## What this replaces

The profile's last message listed is gone from `userd`, from its interface
and from the sysop's page that edits a user.  A listing's scope no longer
carries it, and the selection that meant "since the last listing" is gone:
`[new]` was that, and `new` is a name MH reserves.

## What is not built

MH's public sequences, which every reader of a folder shares, and its
`cur`, `prev` and `next` have no counterpart yet.  The mail servers do not
use `seen`: IMAP's `\Seen` on a bulletin would be this, per user.
