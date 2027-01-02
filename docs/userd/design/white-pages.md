# The White Pages

The White Pages are what the network knows about a station: where its
mail goes, who the operator is, and where they are.  This document is
the specification.  The tests in `userd::store::wp::logic` and
`messagesd::wp` check the code against it.

## What is kept

For each callsign, the White Pages keep the home BBS, the QTH, the
postal code, the name, when the record last changed, when the station
was last seen, how often it has been seen, and how reliable the
information is.

A home BBS in a profile, a White Pages record or an update is an
`Option<message::At>`.  A record has one address for a station, and what a
user's profile gives for it is the hierarchical address if the profile has
one, and the home BBS if not ([users](users.md)).  Input is normalized
where it enters the program: an address that is present becomes a
`message::At`, and a missing one becomes `None`.  The store writes an
empty value for a missing address, and the `?` in a broadcast becomes
`None` when it is parsed.  The store writes these columns from the type,
so a stored home BBS that is neither empty nor an address means that the
row is damaged.  Reading the row, in the profiles or in the White Pages,
is then an error that names the callsign and the column.  It is not read
as no home BBS, because the next change to the row would then write that
back and lose what was there.  An update with no home BBS leaves both
copies of the existing one (see below) alone.  Lookup and routing use the
typed address directly.

Deserializing a standalone `message::At` uses the same constructor,
which trims and uppercases an address and rejects a blank value or one
of several words.  A missing address is represented by the optional
field around it.

There are three degrees of reliability: the station said it about
itself, we inferred it from mail, or we guessed it.  What a station says
about itself outranks an inference, and an inference outranks a guess.

## Two copies

The home BBS, the QTH and the postal code are each kept twice.  The
primary copy is the value we use and pass on, and the secondary copy is
the value we last heard.  What a station says about itself sets both.
An inference or a guess sets only the secondary copy, unless there is no
primary value yet, in which case it sets both.

When a record has not changed for thirty days, each secondary copy that
differs from its primary is promoted: it becomes the primary.  The three
are promoted independently, so a station that keeps its home BBS and
moves house gets its new QTH.  The thirty days run from the last change
to anything in the record, and a promotion is itself a change, dated
when it happens, so the next broadcast includes it.  The records
therefore follow a station that moves, but a single stray message does
not move it.  Only the station itself can change the primary at once.

## What is refused

The White Pages keep a record only for a callsign of three to six
letters and digits, with at least one of each.  An SSID is dropped, so
all of an operator's stations share one record.  The reserved names a
network uses for services are never kept: AMPR, CMS, FILE, GATEWAY,
MCAST, RELAY, RMS, SERVER, SMTP, SWITCH, SYNC, SYSOP, SYSTEM and
WINLINK.

`userd` applies this rule where it takes an update
(`userd::store::wp::do_update`), whether the update was learned from mail
or comes from a change to a profile.  A profile may be for any callsign,
so SYSOP may have one, but what it says does not make a White Pages
record.  An update about such a name is refused, and no sighting is
counted.

An update older than the record it would change is refused.  Every
update about a station, refused or not, counts as having seen it.

An update that `messagesd` learns from mail has the date that the mail
gives, and the clock of the BBS that wrote it may be wrong.  No change was
made after now, so `messagesd` dates an update that claims to be later
with the current time, whether it comes from an R: line or from a line
sent to `WP`.  If a record had a date in the future, it would refuse
every update until then, including the operator's own, and the next
broadcast would pass the date on.

## What a broadcast says

A White Pages broadcast is a message with one line for each record that
has changed, last changed no more than five days ago (`BROADCAST_AGE`,
the same limit as LinBPQ's), and has a home BBS:

```
On 240115 N7LEM/U @ W1AW zip 98101 Dan Seattle
```

The date is when the record last changed, the letter after the callsign
says how reliable the information is, and `?` stands for a field we do
not have.  The postal code and the name are one word each, and the rest
of the line is the QTH.  A user may give a name of several words, and
some countries write a space in the postal code, so the broadcast says
the first word of the name and leaves the spaces out of the postal code.
Dan Cross at SW1A 1AA is thus `SW1A1AA Dan`.  If the line had the whole
name, a reader would take the rest of it for the start of the QTH.  The
record and the profile keep both as they were given.

The name, the QTH, the postal code and the home BBS are kept and
passed on as the octets a station or a user gave them
([octets](../../design/octets.md)), and a broadcast has them as they
are.  A name and a QTH are each one line of text, but a user's command
and a line that a partner sent can have a carriage return in it, and a
reader of the broadcast that ends a line at a carriage return would take
what follows for a line about another station.  `userd` therefore puts a
space in place of each control character of either
(`urf_mail::octets::one_line`, the rule for a subject) when it takes a
change to a profile or an update to a record, and what it keeps can be
written as it is.

A broadcast stops at a hundred thousand octets, and the records it did
not reach are left for the next one.  The format of the line is fixed,
because other BBSs read it.  Everything described in the sections above
is our own choice.

## Taking part

A station takes part in the White Pages if its configuration has a
`services.bbs.whitepages` block.  It then sends the broadcast to each
address the block gives as `broadcast_to`, and accepts the updates that
other BBSs send to `WP`.  If the block is empty, it accepts the updates
and sends no broadcast.

The station keeps White Pages of its own with or without the block.  It
records the sender of a message as seen, whether a partner sent the
message or a user submitted it, and learns from the R: lines where the
sender and the BBSs the message passed are
([r-lines](../../messagesd/design/r-lines.md)).  It learns nothing from a
message that is held until the sysop releases it.  It records a user's own
name, address, QTH and postal code when the user or the sysop changes them
in the user's profile ([users](users.md)).  Housekeeping promotes
secondary copies, routing looks up a home BBS, and the `WP` and `I`
commands and the web page show the records.

LinBPQ's setting, `SendWP`, controls the broadcast in the same way: it
gates only `CreateWPMessage` (`Housekeeping.c` 323).  The `I` lookup
(`DoWPLookup`, `WPRoutines.c` 1240, called from `BBSUtilities.c` 13059),
the web pages (`BBSHTMLConfig.c` 591-606, 1008-1035) and the lookup of a
home BBS when a message is sent (`BBSUtilities.c` 5495-5525) never check
it.  LinBPQ also processes the updates sent to `WP` whatever `SendWP`
says (`BBSUtilities.c` 6395), whereas `messagesd` accepts them only when it
takes part.

## Where it runs

`userd` keeps the White Pages, and every other program asks it
([users](users.md)).  `userd::store::wp::logic` is
the specification in code, and `userd::store::wp` runs it against the
database:

- For an update, the store looks the record up, calls `apply_update`,
  and writes the record back.  It writes even when the update is refused
  as older than the record, because the update still counts as a sighting.
- Housekeeping goes through the records with `promote_if_stable` once a
  minute while mail is configured.
- A record's home BBS (`wp::Record::homebbs`) is the primary copy or, if
  there is none, the secondary.
- A broadcast is made by `create_broadcast` from all the records.
  `messagesd` sends it when housekeeping runs, as BPQ does: each
  address in `services.bbs.whitepages.broadcast_to` gets a bulletin titled
  `WP Update` from this station saying what changed in the last five
  days.  The bulletins are stored together, all of them or none, and the
  changed flags of the records they say are cleared only once they are
  stored.  A broadcast that could not be stored is thus made again at the
  next housekeeping, and no address gets the same one twice because
  another's failed.
- `messagesd` gives `userd` the records of the broadcast as it read them,
  and `userd` clears a record's flag only if nothing but its sightings
  differs from what was read.  The time of the last change could not
  serve for this, because it is kept to the second and an update from
  another BBS gives only the day, so two changes may have the same time.

The White Pages records are in the profile database, in the table
`wp_records` beside `profiles`, and one actor serves both.
`userd::store::profile::Handle::white_pages` returns the White Pages
handle on it.  An `I` lookup, whether of a callsign
(`userd_client::profile::Handle::known`) or by home BBS, area or ZIP
(`known_by`), can therefore be one query over both tables.  The query
makes one row for each station that has a profile or a record, and takes
each field from the profile if the profile has it, and otherwise from the
record's primary copy.  What a station said about itself in its profile is
thus used in preference to what was heard about it, one field at a time.
A lookup of a callsign picks that station's row, and the other lookups
pick the rows whose home BBS, hierarchical address or postal code matches,
in callsign order.  Upper and lower case of an ASCII letter are the same
there.  A lookup by home BBS or by area compares the beginning or the end
of an address with SQLite's `LIKE`, which reads text as UTF-8, and to
which every octet that is not part of a UTF-8 character is the same.
