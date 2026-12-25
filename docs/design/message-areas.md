# Message numbers by area

Status: the owner chose this on 2026-12-24 and 2026-12-25 (see
"Decided").  Decisions 1 to 6 are built (urf-knn.68.72), after
[sequences](../messagesd/design/sequences.md), which gave each user
sequences in each area, and so are decisions 7 and 8, of 2026-12-25
(urf-knn.68.74), and decisions 9 and 10, of the same day (urf-knn.68.90).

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

A message is in more than one area.  Which areas follows from its header
alone, so the areas need nothing but the messages to be made:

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
addressee once it is stored, so a message's places are given when it is
stored and never change.

A person names a message by an area and a number and never sees another
number: the BBS, webmail, the mail servers and the file names all show
the area and the number in it.

A header no longer carries one number, because the message has one in
each of its areas.  A listing of an area gives each message with its
number there.  A listing that covers more than one area gives each
message once, under one place: its addressee's area if it has one and the
user may read it there, and otherwise its sender's sent area.  A selection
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

Nothing makes an area but a message that belongs in it, so the hierarchy
has the levels the rule above gives: an area for each addressee, and a
sent area under each sender's.  The name does not limit it to those.  An
area a user makes under their own to file mail in would be named the same
way, but a message's place there would not follow from its header, and
that is not built (urf-knn.68.93).  So that mail cannot be put under
another user's area by addressing it there, no message may be addressed
to a name that has a `/` in it.

A person who types a name may leave off the `/` that begins it: `WX` and
`/WX` are the same area, and `WX/3` and `/WX/3` the same message.  One
name is not taken from the root, and that is `SENT`, which is the user's
own sent area, so N7LEM may write `/N7LEM/SENT/12` as `SENT/12`.  No
message may be addressed to `SENT`, so that the short name never hides an
area.  The station always writes a name in full.

Every program shows the same name, in the form its protocol has for a
hierarchy:

- The BBS and webmail write the path, and webmail's links carry it.
- An IMAP mailbox's name is the path without the `/` that begins it, with
  `/` as the hierarchy delimiter.  The user's own area is `INBOX`, which
  IMAP requires, and what is under it is under `INBOX`: `INBOX`,
  `INBOX/SENT`, `WX`.
- An FTP or SFTP directory is the path.  The root lists the areas of one
  level that the user may read, which are their own and the bulletin
  areas; `/N7LEM` holds N7LEM's mail and the directory `SENT`.
- NNTP separates the levels with `.`, as newsgroups do, and writes them in
  lowercase under `bbs`: `/WX` is `bbs.wx`, and an area under it would be
  `bbs.wx.ne`.  It serves the bulletin areas, as before, and a sent area
  is no group.  An area that has a `.` in one of its levels has no group,
  because the group's name would be read back as another area.

### Seen, by area

A user's sequences are kept by area, so a message in two areas is in a
user's `seen` in each of them separately.  Reading a message marks it
seen in the area it was read in: `R 4` in one's own area marks
`/N7LEM/4`, and `R SENT/14` marks that place and not the other.  A
listing of one area calls new what is not in the user's `seen` for that
area, and a listing of several judges each message in the area it is
listed under.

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
to their sent area, and to any area that has a message they may read; any
other name is refused.

A bare number is a message of the current area (`R 3`, `K 1-5`), and
`WX/3` or `WX/1-5` names messages of another.

A list that names no place is of the current area.  `L` lists what is new
there, `LR` lists all of it newest first, `LL 5` its last five, and
`L< W1AW` what is in it from W1AW.  A list names a place when it is given
a selection (`L [mine]`, `L [bulletins WX]`, `L [new]`), which is taken as
written and covers every area the user may read, or when it asks for a
kind of message (`LB`, `LB WX`, `LP`, `LT`), which is that kind wherever
it is.  `LC` lists the bulletin areas with how many messages of each are
new, so a user reads by looking at `LC`, going to an area and listing it.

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
mailbox, `INBOX/SENT`.  NNTP's article number is the number in the group,
which is what the protocol expects.  POP3 serves the user's own area.  FTP and
SFTP name a file by its number in the directory it is in, and show the
user's sent area as a directory under the user's own.  Webmail's links carry the area and the
number, and it has a page for the sent area.

Forwarding is unchanged.  A partner knows a message by its BID and never
by a number of ours.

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
- In IMAP the sent area is `INBOX/SENT`, under the user's own, and not a
  mailbox of the first level.
- The directories of FTP and SFTP are the areas themselves, with nothing
  above them that sorts personal mail from bulletins.
- NNTP has `bbs` before its group names and serves only the bulletin
  areas.
- An area that a user makes is left out, as "An area's name" says.
