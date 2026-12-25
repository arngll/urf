# Message numbers by area

Status: the owner chose this on 2026-12-24 (see "Decided"), and it is
built, after [sequences](../messagesd/design/sequences.md), which gave each user
sequences in each area and left the numbers as they were.  The issue is
urf-knn.68.72.

## What is there now

`messagesd` gives every message the next number of one series for the
whole station, whatever the message is addressed to.  A bulletin to `FORSALE`
may be 1038, the next bulletin to `AX25` 1039, and a personal message
1040.  `R 1039` names a message without naming an area.  That number is
`message::Id`, and it is the message's identity everywhere: in the store's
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

## What is wrong with it

An area is the unit a user reads by, and now the unit the station keeps
what the user has seen by, and its messages have no numbering of their
own.  The numbers of one area have holes wherever another area got a
message, so a range (`L 10-20`) means little, and the NNTP server serves
a group whose article numbers are mostly absent.  IMAP's UIDs happen to
work, because holes are allowed there.

## Options

*Leave the numbers station-wide.*  It is what FBB and LinBPQ users know,
and nothing changes.  The areas stay a way of filtering one list.

*Number each area from 1, by position*, as JNOS does.  The numbers are
dense and small, and they change under the user when a message is
removed, which is what IMAP's UIDs and NNTP's rule exist to prevent.

*Number each area from 1, and never reuse or move a number*, as NNTP
does and as MH does between packs.

## Proposal

The third.  A message is named by its area and its number in that area:
`FORSALE` has 1 to 5, `AX25` has 1 to 10.  `messagesd` remembers the next
number of each area and gives it to the message that arrives there.  A
number is never given twice: when a message is removed its number is not
used again, and an area that has been emptied goes on from where it was.
How many messages an area has is another thing, and is the number of its
messages that exist.  An area that has had ten messages and lost four has
six messages, and its next is 11.  The
area of a message is whom it is addressed to, as
[sequences](../messagesd/design/sequences.md) says, with one exception.  A
message to an Internet address is addressed to nobody on the air, and
would make an area of every address anyone wrote to.  It goes in its
sender's sent area instead.  Each user has one, it holds only what that
user sent to the Internet, and it is numbered as any other area is.  To
its user it is `SENT` (`AREA SENT`, `R SENT/3`); the sysop, who may go to
anyone's, writes the user's callsign before it, `N7LEM.SENT`.  No bulletin
may be addressed to `SENT`.

A person names a message by that pair and never sees another number:
the BBS, webmail, the mail servers and the file names all show the area
and the number in it.

A message also keeps the serial number the station counts across areas,
which is `message::Id` as it is now.  Two things on the wire need one: the
`#:` of the `R:` line, and the BID of a message the station originates.
The programs go on using it between themselves, as the handle a request
names a message by once a listing or a lookup has found it, and the
store's other tables refer to a message by it.  It is to an area's number
what a row's key is to a name.  The first version of this document had
the pair replace `message::Id` everywhere; the serial has to exist
anyway, and making every program carry an area's name with each message
it mentions buys nothing that a person would see.

A header gains its number in its area.  A selection by number names the
area and the numbers, and `messagesd` finds the messages; that is how a
program turns what a person typed, or the UID or article number a client
sent, into messages.

### The BBS

The BBS has a current area, as MH has a current folder.  It is part of
the session, starts as the user's own, and is not in the prompt.  `AREA`
says which it is, with how many messages it has and how many are new to
the user, and `AREA name` changes it.  A user may go to their own area
and to any area that has a message they may read; any other name is
refused.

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

A listing's number column is the number in the area, and its column for
whom the message is to is the area.  Wherever else the BBS names a
message, in what it says after a kill or a send, it writes `AREA/number`.

A message a user sent is in the area of whom it was sent to.  The sender
still may read and kill it, and names it there: `K N7LEM/4`.

### The other programs

A sequence's rows are unchanged: they hold the area and refer to the
message by its serial, as the store's other tables do.  IMAP's UID is the
number in the mailbox.  NNTP's article
number is the number in the group, which is what the protocol expects.
POP3 serves the user's own area.  FTP and SFTP name a file by its number
in the directory it is in.  Webmail's links carry the area and the
number.

Forwarding is unchanged.  A partner knows a message by its BID and never
by a number of ours.

Nothing changes a message's addressee once it is stored, so a message
never moves between areas and never needs a second number.

## Order of work

The change is one piece of work that lands together, with the interfaces
replaced outright: the store, each area's next number and the number in a
header; the
selection by area and number; the BBS's current area and its listings;
then webmail and the mail servers.  The stores of the tests are made new each
run, and there is no station whose numbers have to be carried over.

## Decided

The owner, 2026-12-24:

1. Each area has its own numbers.
2. A number is never used twice within an area.
3. A list shows the current area by default.
4. The prompt does not name the current area.
5. The command that changes the area is `AREA`.
6. A message to the Internet is in a sent area of its sender's, named
   `SENT` to its user and `N7LEM.SENT` in full.
