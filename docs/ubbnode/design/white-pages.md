# The White Pages

usrv-dy2.7.  The White Pages are what the network knows about a
station: where its mail goes, who the operator is, and where they are.
This document is the specification; the tests in `mail::wp` say the
same in code.

## What is kept

For each callsign: the home BBS, the QTH, the postal code, the name,
when the record last changed, when the station was last seen, how often
it has been seen, and how good the information is.

Home BBS values in profiles, White Pages records and updates are
`Option<message::At>`. Input boundaries normalize a present address;
absence is `None`. JSON and SQLite retain the existing empty string
for absence, and a broadcast's `?` becomes `None` when parsed. An update
with no home BBS leaves both existing copies alone. Lookup and routing
use the typed address directly.

Deserializing a standalone `message::At` uses the same constructor:
it trims and uppercases an address and rejects blank or multiword
values. Absence belongs to the enclosing optional field.

How good it is has three degrees: a station said it of itself, we
inferred it from mail, or we guessed it.  A station's own word outranks
an inference, and an inference outranks a guess.

## Two copies

The home BBS, the QTH and the postal code are kept twice: what we
stand by, and what we last heard.  A station's own word sets both.
Anything less sets only what we last heard, and fills what we stand by
when we had nothing there.

What we last heard becomes what we stand by when it has differed from
it for thirty days.  That is how a station that moves is followed
without a single stray message moving it, and why a station's own word
is needed to move it at once.

## What is refused

A callsign the White Pages will keep is three to seven characters, of
letters, digits and a hyphen, with at least one letter and one digit.
The reserved names a network uses for services are never kept: AMPR,
CMS, FILE, GATEWAY, MCAST, RELAY, RMS, SERVER, SMTP, SWITCH, SYNC,
SYSOP, SYSTEM and WINLINK.

An update older than the record it would change is refused.  Every
update, refused or not, counts as having seen the station.

## What a broadcast says

A White Pages broadcast is a message of lines, one to a record that has
changed, is not older than the operator's limit, and has a home BBS:

```
On 240115 N7LEM/U @ W1AW zip 98101 Dan Seattle
```

The date is when the record last changed, the letter after the callsign
is how good the information is, and a field we do not have is `?`.  A
broadcast stops at a hundred thousand octets.  This line is what other
BBSs read, so its shape is fixed; everything above it is ours.

## Taking part

The White Pages are kept whether or not the station takes part in
them.  A received message's sender is seen, and its R: lines say where
the sender and the BBSs it passed are ([r-lines](r-lines.md)); a
user's own name, home BBS, QTH and postal code are recorded;
housekeeping promotes what has been stable; routing
looks up a home BBS; and the `WP` and `I` commands and the web page
show the records; all regardless of `services.bbs.wp_enabled`.  That
setting says whether the station takes part: whether it sends the
broadcast `wp_broadcast_to` names, and whether it takes the updates
other BBSs send to `WP`.

LinBPQ draws the line in the same place for the broadcast: `SendWP`
gates only `CreateWPMessage` (`Housekeeping.c` 323), while the `I`
lookup (`DoWPLookup`, `WPRoutines.c` 1240, called from
`BBSUtilities.c` 13059), the web pages (`BBSHTMLConfig.c` 591-606,
1008-1035) and the lookup of a home BBS when a message is sent
(`BBSUtilities.c` 5495-5525) never ask it.  LinBPQ also processes the
updates sent to `WP` whatever `SendWP` says (`BBSUtilities.c` 6395);
ubbnode takes them only when it takes part.

## Where it runs

`mail::wp::logic` is the specification in code and `store::wp` runs
it: an update is the record looked up, `apply_update`, and the record
written back, whatever the answer, since a refused update is still a
sighting; housekeeping, once a minute while mail is configured, walks
the records with `promote_if_stable`; a home BBS asked of the store is
what we stand by, else what we last heard; and a broadcast is
`create_broadcast` over every record.  Housekeeping sends it, as BPQ
does: each address `services.bbs.wp_broadcast_to` names gets a bulletin
titled `WP Update` from this station saying what changed in the last
five days, and the changed flags are cleared once it is written.

The White Pages records live in the profile database, `wp_records`
beside `profiles`, behind the one actor: `profile::Handle::white_pages`
is the White Pages handle on it.  So the `I` lookups by home BBS, area
or ZIP (`Bbs::known_by`) are one query, a `UNION ALL` of the matching
profiles and the matching records of stations no matching profile
names, in callsign order: what a station said of itself comes before
what was heard of it.
