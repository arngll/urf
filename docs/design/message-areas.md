# Message numbers by area

Status: the owner chose this on 2026-12-24 and 2026-12-25 (see
"Decided").  Decisions 1 to 6 are built (urf-knn.68.72), after
[sequences](../messagesd/design/sequences.md), which gave each user
sequences in each area, and so are decisions 7 and 8, of 2026-12-25
(urf-knn.68.74), and decisions 9 and 10, of the same day (urf-knn.68.90).
Decisions 11 to 14, of 2026-12-26, are the areas a user makes
(urf-knn.68.93), and are built.  So are decisions 15 to 19, of the same day,
of which only 15 changed what was there (urf-knn.68.257).

## What there was

`messagesd` gave every message the next number of one series for the
whole station, whatever the message is addressed to.  A bulletin to `FORSALE`
may be 1038, the next bulletin to `AX25` 1039, and a personal message
1040.  `R 1039` named a message without naming an area.  That number is
`message::Id`, and it was the message's identity everywhere: in the store's
tables, in every request of messagesd's interface, in the BBS's commands,
in webmail's links, as IMAP's UID, as NNTP's article number, and in the
file names FTP and SFTP show (`/bulletins/WX/42_weather.txt`).  It also
goes out over the air: the `R:` line a station adds to a forwarded message
carries it after `#:`, and the BID the station makes for a message it
originates is made from it.

FBB and LinBPQ number messages this way.  The systems that have folders
do not:

- MH numbers the messages of each folder from 1.  A number stays with its
  message until the folder is packed.
- NNTP numbers the articles of each group, and never uses a number twice.
- IMAP gives each mailbox its own UIDs, which never change, beside
  sequence numbers that are positions and do.
- JNOS has areas and a current area (`AREA`, and a prompt that names the
  area and the current message).  Its numbers are positions in the area's
  file, counted from 1, and move when the file shrinks.

## What was wrong with it

An area is the unit a user reads by, and the unit the station keeps what
the user has seen by, and its messages had no numbering of their own.
The numbers of one area had holes wherever another area got a message, so
a range (`L 10-20`) meant little, and the NNTP server served a group whose
article numbers were mostly absent.  IMAP's UIDs happened to work, because
holes are allowed there.

## Options

*Leave the numbers station-wide.*  It is what FBB and LinBPQ users know,
and nothing would change.  The areas would stay a way of filtering one
list.

*Number each area from 1, by position*, as JNOS does.  The numbers are
dense and small, and they change under the user when a message is
removed, which is what IMAP's UIDs and NNTP's rule exist to prevent.

*Number each area from 1, and never reuse or move a number*, as NNTP
does and as MH does between packs.

## Proposal

The third.

### A message and its places

A message is stored once and has one identity, which is the serial number
the station counts across everything it stores: `message::Id`, as before.
Two things on the wire need that number, the `#:` of the `R:` line and the
BID of a message the station originates.  The programs use it between
themselves, as the handle a request names a message by once a listing or
a lookup has found it, and the store's other tables refer to a message by
it.

An area is made from the messages.  It is a numbered list of the messages
that belong in it, and a message's place in an area is the area's name
and a number: `/FORSALE` has 1 to 5, `/AX25` has 1 to 10.  `messagesd` keeps
the places in a table of their own, each row an area, a number and the
message's serial, and keeps each area's next number.  The next number goes
to the message that arrives in the area.  A number is never given twice:
when a message is removed its place goes with it and the number is not
used again, and an area that has been emptied goes on from where it was.
How many messages an area has is another thing, and is the number of its
messages that exist.  An area that has had ten messages and lost four has
six messages, and its next is 11.

A message is in more than one area.  It is in those that follow from its
header, and in those a user has filed it in ("Areas a user makes").  Two
follow from the header:

- It is in the area named for whom it is addressed to, as
  [sequences](../messagesd/design/sequences.md) says: a user's callsign
  for personal mail (`/K1ABC`), the bulletin's name for a bulletin
  (`/WX`).  A message to an Internet address is addressed to nobody on
  the air and has no such area.
- It is in the sent area of whom it is from, which is the area `SENT`
  under the sender's own: `/N7LEM/SENT`.  Each sender has one, and it
  holds everything from that sender that the station has.

So a message from N7LEM to K1ABC is `/K1ABC/7` and `/N7LEM/SENT/12`, the
same message under two names; a message N7LEM sends to an Internet
address is `/N7LEM/SENT/13` only; and a note N7LEM sends to N7LEM is
`/N7LEM/4` and `/N7LEM/SENT/14`.  Nothing changes a message's sender or
addressee once it is stored, so these places are given when it is stored,
and it keeps them until a user moves it.

A person names a message by an area and a number: the BBS, webmail, the
mail servers and the file names all show the area and the number in it.
The one other number a person sees is the serial that the header beacon
gives each bulletin, because the beacon covers the bulletins of the whole
station, and the BBS takes that number back with a number sign before it.

A header no longer carries one number, because the message has one in
each of its areas.  A listing of an area gives each message with its
number there.  A listing that covers more than one area gives each
message once, under one place, which is always one the user may open: its
addressee's area if it is there, and otherwise the area it was put in
first, which for a message that nobody has moved is its sender's sent
area.  A selection
by number names the area and the numbers, and `messagesd` finds the
messages; that is how a program turns what a person typed, or the UID or
article number a client sent, into messages.

### An area's name

The areas form a hierarchy, and an area's name is a path from the root,
as a directory's is: `/WX`, `/N7LEM`, `/N7LEM/SENT`.  Each level is a
word with no `/` in it, folded to uppercase as a callsign is.  A message's
name is its area's name and then its number, as a file's name follows its
directory's: `/WX/3`, `/N7LEM/SENT/12`.

A user's own area is the one their callsign names, and what is under it
is that user's.  `/N7LEM/SENT` is under `/N7LEM`, so N7LEM and the sysop
may go there and nobody else may.  An area of one level is open as it was
before, to anyone who may read a message in it.

An area for each addressee and a sent area under each sender's are there
because a message is in them, and nobody makes them.  The others are the
ones a user makes under their own, such as `/N7LEM/SAVED`, which the next
section describes.  So that mail cannot be put under another user's area
by addressing it there, no message may be addressed to a name that has a
`/` in it.  For the same reason no station may send one under such a name,
as `W1AW/4` would be: its sent area could not be named, and a message from
it to the Internet would be in no area at all.

A person who types a name may leave off the `/` that begins it: `WX` and
`/WX` are the same area, and `WX/3` and `/WX/3` the same message.  One
name is not taken from the root, and that is `SENT`, which is the user's
own sent area, so N7LEM may write `/N7LEM/SENT/12` as `SENT/12`.  No
message may be addressed to `SENT`, so that the short name never hides an
area.  The station always writes a name in full.

Every program shows the same name, in the form its protocol has for a
hierarchy:

- The BBS and webmail write the path, and webmail's links carry it.
- An IMAP mailbox's name has `/` as the hierarchy delimiter.  The user's own
  area is `INBOX`, which IMAP requires, and an area under it is named by its
  path from there, so `/N7LEM/SENT` is `SENT` to N7LEM.  A bulletin area is
  named by its path after `#bbs`, so `/WX` is `#bbs/WX`.  "Mailboxes" has the
  rule in full.
- An FTP or SFTP directory is the path.  The root lists the areas of one
  level that the user may read, which are their own and the bulletin
  areas; `/N7LEM` holds N7LEM's mail and the directory `SENT`.
- NNTP separates the levels with `.`, as newsgroups do, and writes them in
  lowercase under `bbs`: `/WX` is `bbs.wx`, and an area under it would be
  `bbs.wx.ne`.  It serves the bulletin areas, as before, and a sent area
  is no group.

A level may hold octets that a protocol's names may not, because a message
from the air may be addressed to any word.  IMAP, FTP, SFTP and NNTP write
such an octet as `%` and its two hexadecimal digits, and read that back, so
that a name always leads to the area it was written for.  The `%` itself is
`%25` in all of them.  An IMAP name also does this to `*` and `&`, which
have a meaning there, an FTP or SFTP directory to the dots of a level that
is `.` or `..`, and a newsgroup to everything but letters, digits, `+`, `-`
and `_`.  The area `/M\xDCLLER` is `#bbs/M%DCLLER` in IMAP, the directory
`/M%DCLLER` and the group `bbs.m%DCller`, and `/WX.NE` is the group
`bbs.wx%2Ene`.  A name that has a `%` without two hexadecimal digits after
it, or that has a `/` written as `%2F`, names no area.

### Areas a user makes

A user has mail to keep and wants it out of the way of what arrives.  With
only the areas a header gives, everything addressed to N7LEM stays in
`/N7LEM` until it is killed, and a bulletin worth keeping can be found
only in the bulletin area it came in.  Every mail program has folders for
this, and an IMAP client expects to be able to make them.

A user makes an area under their own, and files messages in it.  It is an
area like any other: it is listed, read, numbered and marked by the same
requests, and `messagesd` has no second way of doing any of those for it.
The one rule for all areas is that a message's places are what its header
gives it, and then where a user has put it.  `messagesd` keeps the names of
the areas that users have made, since an area with nothing in it cannot be
found from the messages, and a filed message has a row in the table of
places like the rows it was stored with.  Filing copies nothing.  The
message keeps its identity, its text is stored once, and what is true of
the message (that it is held, or that its addressee has read it) is true
of it in every area.

*Who.*  A user makes, removes and files in the areas under their own
callsign, and the sysop does so under anyone's.  Nobody makes an area
anywhere else, because an area of one level belongs to whoever is
addressed by it.  What is under a user's callsign is open to that user and
the sysop, which is the rule `/N7LEM/SENT` already had, so a made area
needs no permission of its own.  `messagesd` knows no users, and cannot
tell a sysop that the callsign they gave is nobody's.

*Names.*  A level of an area's name is a word with no `/` in it.  A level
that a user makes is also one that can be typed and read back wherever a
message is named: it begins with a letter and goes on with letters,
digits, `-` and `_`.  `2026` cannot be the name of an area, because
`/N7LEM/2026` is message 2026 of `/N7LEM` at the BBS, and in FTP a name that
begins with a number is a message's file.  A space or a comma would end the
name in a list of messages.  The alternative is to accept any level and
have each program find out which of the two things a name means, which
would make the meaning of `R N7LEM/2026` depend on what areas there are.

A made area may have areas under it, to any depth: `/N7LEM/SAVED/NETS`.  The
names are paths already, and a limit of one level would be a rule to
enforce and explain where there is none now.  Making an area also makes
those above it that are not there, as IMAP asks of a server.

*Until when.*  A made area is there from when it is made until it is
removed, whether or not it has a message, because an IMAP client makes a
mailbox and then copies into it.  An area that has messages in it, or areas
under it, is not removed: the user is told so and moves or kills what is
in it first.  To take the messages out with the area would be shorter to
type, and could lose mail that is in no other area by a slip of one word.
This is also what `rmdir` does.  An area made again after it was removed
goes on from the number where it was, as an area that was emptied does,
because `messagesd` keeps the next number of every area it has numbered.

*Filing.*  To file a message in an area gives it the next number there
and leaves its other places alone.  The message is in an area once, so to
file it where it already is changes nothing.  The user has to be one who
may read the message, and when the sysop files it that means the user
whose area it is, so that filing never shows a user somebody else's mail.
A message goes only into an area that a user made or one that its own
header gives it.  A bulletin to `/WX` cannot be filed in `/N7LEM`, which is
the mail addressed to N7LEM, or in `/N7LEM/SENT`, which is what N7LEM sent,
and each of those goes on meaning what it says.  A message that was moved
out of either can be moved back, and gets a new number there.

`SENT` is therefore an area that a user can take a message out of, and put
back only what they sent.  Nobody makes or removes it, or makes an area
under it or another of that name: it is there because of what the user
sent.

A radiogram is not filed, moved or taken out of an area by anyone, because
it is the station's to deliver ([the traffic
queue](../messagesd/design/traffic-queue.md)).

*Leaving.*  To move a message is to file it in one area and take it out of
another, in one step.  Both are under the same callsign, so a bulletin in
`/WX` is filed and not moved: it is everyone's.  A message can also be
taken out of an area without being put in another.  A message that is to or
from a user stays in at least one of that user's areas, so the last of
them is refused, and nothing is lost except by killing it.  A bulletin that
is neither to nor from the user leaves freely, and is still in its own
area.  A number that a message had in an area it left is not given again,
even if the message comes back.

*Killing.*  To kill a message is to kill the message, from whichever of its
areas it was named in, and it is gone from all of them.  A copy filed in
`/N7LEM/SAVED` does not outlive the message, because it is not a copy.  This
is what `K` did with a message in two areas before there were others, and
the sender who kills a bulletin means the bulletin.  The alternative, that
`K` takes the message out of one area until it is in no other, would have
one command do two things and leave the user to work out which.

A mail program means something else by deleting.  An IMAP client that does
not know `MOVE` copies the message, marks the original deleted and
expunges it, and expects the copy to be there.  So expunging a message
from a mailbox, and deleting it from a POP3 maildrop, takes it out of that
area, and kills it when it is a message to or from the user that would
then be in none of their areas.  `messagesd` has this as one request, and
both programs use it.

Housekeeping kills by the age and the kind of a message, and a filed
message is not spared.  How long the station keeps mail is the sysop's to
say, and a user who could exempt a message by filing it could fill the
disk.

### Seen, by area

A user's sequences are kept by area, so a message in two areas is in a
user's `seen` in each of them separately.  Reading a message marks it
seen in the area it was read in: `R 4` in one's own area marks
`/N7LEM/4`, and `R SENT/14` marks that place and not the other.  A
listing of one area calls new what is not in the user's `seen` for that
area, and a listing of several judges each message in the area it is
listed under.

A message that is filed takes along the marks the user had on it where it
was filed from, `seen` among them, so a message that was read and then
moved is not new again.  From then on the marks are apart, like those of
any two areas.  Marks in an area that a message leaves go with its place.

Sending marks too.  A message a user sends joins the user's `seen` in
every area it is in except the user's own.  Its author has seen it, so it
is not new in their sent area, or in `/WX` if it is a bulletin, or in
`/K1ABC` where the author may also read it.  Mail to oneself is the
exception that the rule is written for: it is seen in the sent area and
new in one's own area, like any other mail that arrives there.

### The BBS

The BBS has a current area, as MH has a current folder.  It is part of
the session, starts as the user's own, and is not in the prompt.  `AREA`
says which it is, with how many messages it has and how many are new to
the user, and `AREA name` changes it.  A user may go to their own area,
to their sent area, to any area made under their own, and to any area that
has a message they may read; any other name is refused.

A bare number is a message of the current area (`R 3`, `K 1-5`), and
`WX/3` or `WX/1-5` names messages of another.  `#1234` is the message whose
serial is 1234, wherever it is (`R #1234`), so that a user can ask for what
the header beacon announced.

A list that names no place is of the current area.  `L` lists what is new
there, `LR` lists all of it newest first, `LL 5` its last five, and
`L< W1AW` what is in it from W1AW.  A list names a place when it is given
a selection (`L [mine]`, `L [bulletins WX]`, `L [new]`), which is taken as
written and covers every area the user may read, or when it asks for a
kind of message (`LB`, `LB WX`, `LP`), which is that kind wherever it is.
`LT` lists the radiograms that wait at the station for a handler
([traffic-queue](../messagesd/design/traffic-queue.md)).  `LC` lists the bulletin areas with how many messages of each are
new, so a user reads by looking at `LC`, going to an area and listing it.
After them it lists the areas the user has made, under their full names,
with the same two counts.  Both count what the user is shown there, so a
message from someone else that the sysop holds after the user filed it is in
neither.

`MKAREA name` makes an area and `RMAREA name` removes one.  `FILE n area`
puts messages in an area as well, `MOVE n area` takes them out of the area
they were named in and puts them in that one, and `UNFILE n` takes them out
and puts them nowhere.  Each takes the messages as `R` and `K` do, and an
area's name as `AREA` does, from the root: `MKAREA KZ2X/SAVED`.  FBB and
LinBPQ have no commands of these names.

A listing's number column is the number in the area listed, and its
column for whom the message is to says that: the area's name, or in a
sent area the addressee.  Wherever else the BBS names a message, in what
it says after a kill, it writes the message's name, with the area the
user named it in.  After a send it names the message in the sender's sent
area, `/N7LEM/SENT/12`, which is where the sender will look for it.

A user may read and kill what they sent from either of its places:
`K SENT/12` or `K K1ABC/7`.

### The other programs

A sequence's rows are unchanged: they hold the area and refer to the
message by its serial, as the store's other tables do.  The area of a row
is the area the mark was made in, which is one of the message's places.
IMAP's UID is the number in the mailbox, and the user's sent area is a
mailbox, `SENT`.  Its UIDNEXT is the number that the area will give next,
which `messagesd` gives with the area's messages.  NNTP's article number
is the number in the group, which is what the protocol expects.  POP3
serves the user's own area.  FTP and SFTP name a file by its number in
the directory it is in, and show the user's sent area as a directory
under the user's own.  Webmail's links carry the area and the number, and
it has a page for the sent area.

A user's made areas are IMAP mailboxes, and an IMAP client makes and
removes them with `CREATE` and `DELETE` and files with `COPY` and `MOVE`.
IMAP wants UIDs in ascending order, so a mailbox is listed
by number; the station's other listings are in the order in which it
received the messages, which in a made area is not always that of their
numbers.  In FTP and SFTP a made area is a directory under the user's own.
`mkdir` and `rmdir` make and remove it, and renaming a message's file into
another directory moves the message; the file's new name is the one the
station gives it, whatever the client asked for.  NNTP shows no made area,
because it serves bulletins to anyone and a made area is one user's, and
POP3 has one maildrop, which is the user's own area.  Webmail lists a filed
message, and reads it, under the place its listing gives it, and has no page
for one made area and no way to make one.

Forwarding is unchanged.  A partner knows a message by its BID and never
by a number of ours.

### Mailboxes

Mail programs make the mailboxes they want, usually `Trash` and `Drafts`,
beside `INBOX` and not under it.  `CREATE Trash` from KZ2X therefore makes
`/KZ2X/TRASH`, and `LIST` gives that area as `TRASH`, a mailbox of the first
level.  This holds for every area under the user's own, however it was made:
its mailbox is named by its path from the user's own area.  `/KZ2X/NETS/HF`
is `NETS/HF`, and the sent area, which nobody makes, is `SENT`.

A bulletin area is under `#bbs`: `/WX` is `#bbs/WX`.  IMAP has names that
begin with `#` for a second namespace (RFC 3501, 5.1.2), and `bbs` is the word
NNTP already puts before these areas.  A level that a user makes begins with
a letter, so no mailbox of a user's can have the name of a bulletin area, and
KZ2X can make `WX`, or `WX/LOCAL`, beside `#bbs/WX`.  `#bbs` itself holds no
messages, and `LIST` gives it with `\Noselect` when there is a bulletin area
under it, so that a client which asks for one level at a time finds the way
down.  The `NAMESPACE` command (RFC 2342) says that the user's mailboxes are at
the top and that the shared ones are under `#bbs/`.

`LIST` gives each mailbox one name.  `INBOX/` before the name of a user's
mailbox adds nothing, because some clients put every mailbox they make under
`INBOX`: `INBOX/Trash` is `/KZ2X/TRASH` in every command, and `LIST` gives it as
`TRASH`.  The alternative is to list each mailbox under the name it was made
with.  `messagesd` would have to keep that name with each area, and an area
made at the BBS would have none.

One name under a user's own area is therefore not available in IMAP, and it
is `INBOX`.  A client cannot make `/KZ2X/INBOX`, since `INBOX/INBOX` is `INBOX`
again, and if it is made at the BBS then neither it nor what is under it is a
mailbox.

Names are in uppercase in `LIST`, because the levels of an area's name are,
and a name in a command or a pattern may be in any case.  A client that made
`Trash` is given `TRASH`, and may go on calling it `Trash`.

`CREATE` refuses a name that is already a mailbox's as existing, and `Sent` is
one: `SENT` is there, and it is the mailbox the client is looking for.  It
makes nothing under `#bbs`, because a user makes areas only under their own.

## Order of work

Decisions 1 to 6 landed together, with the interfaces replaced outright:
the store, each area's next number, the selection by area and number, the
BBS's current area and its listings, then webmail and the mail servers.
Decisions 7 and 8 are a second piece that lands together the same way:
the table of places in the store and the two places of a message, what a
listing gives in place of a header's number, where a mark is made, and
then the sent area in the BBS, webmail and the mail servers.  The stores
of the tests are made new each run, and there is no station whose numbers
have to be carried over.

## Decided

The owner, 2026-12-24:

1. Each area has its own numbers.
2. A number is never used twice within an area.
3. A list shows the current area by default.
4. The prompt does not name the current area.
5. The command that changes the area is `AREA`.
6. A message to the Internet is in a sent area of its sender's, named
   `SENT` to its user.  Its name in full is as decision 9 gives it.

The owner, 2026-12-25:

7. A user's sent area holds all the mail the user sent, not only mail to
   the Internet.  A message a user sends to themselves is new in their
   own area; it may be in `seen` in their sent area and not in `seen` in
   their own.
8. A message has one station-wide identity, and the areas are made from
   the messages.

The owner, later on 2026-12-25:

9. The areas form a hierarchy.  A user's area is named by their callsign
   and their sent area is under it: `/KZ2X` and `/KZ2X/SENT`.
10. NNTP separates the levels with `.`.

The owner, 2026-12-26, said to build the areas a user makes.  The four
below are how they were built, and were put to the owner as defaults:

11. A user makes areas only under their own, and the sysop for anyone.
12. A made area exists until it is removed, empty or not.
13. The BBS has `MKAREA`, `RMAREA`, `FILE` and `MOVE`.
14. IMAP has `CREATE`, `DELETE`, `COPY` and `MOVE`, and FTP and SFTP make
    and remove a directory and rename a file into one.

The owner, later on 2026-12-26:

15. A mailbox that an IMAP client makes beside `INBOX` is accepted, and is an
    area under the user's own.
16. `K` kills a message in every area.  An IMAP expunge or a POP3 delete
    takes it out of that mailbox, and kills it only when it is in no other
    area of the user's.
17. An area that is not empty is not removed.
18. `UNFILE` stays among the BBS's commands.
19. Housekeeping does not spare a filed message.

## Choices made in writing this up

These follow from 7 and 8 but the owner did not state them, and each can
be changed by itself.

- The sent area is of whom the message is from, whether or not the
  message was sent at this station.  A bulletin from W1AW that arrived by
  forwarding is in `/W1AW/SENT` here.  Nobody but W1AW and the sysop may
  go there, and the rule needs nothing but the header.  The other rule,
  that only what a user sends at this station is in their sent area,
  needs `messagesd` to be told which messages those are.
- After a send the BBS names the message in the sender's sent area
  (`/N7LEM/SENT/12`), for a bulletin as for personal mail.
- A sender may still go to the area of whom they wrote to and read their
  own message there, as before.
- Sending marks the message seen in every area it is in but the sender's
  own, so that a listing of several areas does not show the sender their
  own mail as new under its addressee's area.

These follow from 9 and 10 the same way.

- A typed name is taken from the root whether or not it begins with `/`,
  and `SENT` alone stays the user's own sent area.  The other rule is a
  working directory's: a name that does not begin with `/` is under the
  current area.  Under it `SENT` needs no rule of its own in one's own
  area, and `AREA WX` would have to be typed `AREA /WX`.  The choice is
  in one place, where the BBS reads a name.
- The station writes every name in full, so after a send the BBS says
  `/N7LEM/SENT/12` and not the short `SENT/12` the user may type.
- A level folds to uppercase, so the sent area is `/KZ2X/SENT`.
- The directories of FTP and SFTP are the areas themselves, with nothing
  above them that sorts personal mail from bulletins.
- NNTP has `bbs` before its group names and serves only the bulletin
  areas.

"Areas a user makes" and "Mailboxes" give their reasons where they make each
choice.  The ones that 11 to 19 do not settle, and that the owner may want
otherwise, are these.

- A level that a user makes begins with a letter, so no area is named for
  a year alone.
- In IMAP every area under the user's own is a mailbox of the first level or
  under one, the sent area with them, and `LIST` gives none under `INBOX`.
- In IMAP the bulletin areas are under `#bbs`, and not beside the user's
  mailboxes.
- `LIST` gives names in uppercase, whatever case the client made them in.
