# R: lines

Every BBS that forwards a message writes one line at the top of its body
saying when it had the message, what number it gave it, and where the
BBS is.  The lines accumulate as the message travels, newest first, so
the last one names the BBS where the message started.  A BBS that
receives the message takes the BBS named in that last line to be the
sender's home BBS, and routes a reply there.  This document is the
specification.  The tests in `messagesd::r_line` check the code
against it.

## What a line says

```
R:260926/1432Z 7@AB8PA.MI.USA.NA ubb0.1.0
```

The line is made up of `R:`, the date and time in UTC as `yymmdd/hhmm`
and a `Z`, a space, the message's number at this BBS, `@`, this BBS's
hierarchical address, a space, and the software and its version.  It
ends with CR LF, because LinBPQ reads an R: line up to its CR and
ignores a line that has none.  LinBPQ writes the line in this form
(`BBSUtilities.c` 6893-6896, `FBBRoutines.c` 443, 1387), and because
other BBSs read it, the format is fixed.

The time is when the message was entered here or received from a
partner, which is the message's `created`.  The number is the message's
`message::Id`.

## Where this BBS is

The address is `services.bbs.hierarchical_address` as the routing tables
read it, most specific area first and without the world.  An address
configured as `AB8PA.MI.USA.NOAM` is therefore written `AB8PA.MI.USA.NA`
when continents have two letters.

The address begins with the station's callsign without an SSID, as
LinBPQ's `BBSName.HRoute` does.  If the configured address does not
start with the callsign, the callsign is put in front of it, so `GBR.EU`
at GB7XXX is `GB7XXX.GBR.EU`.  If no address is configured, the callsign
alone is written.

## Writing

A line is written each time a message is forwarded, at every hop.  It is
written in one place, `Forwarding::build_tx_queue` in `messagesd`, which
turns a stored message into the body that a session sends.  Every way of
forwarding starts there, so they all write the line: FBB with B0 or B1
bodies, B2, MBL text, DIDADIT and ABTP.  In B2 the line comes first in
the `EM` container's body and is counted in `Body:`, as in LinBPQ's
`CreateB2Message`.  In ABTP it is part of the body, and the envelope is
unchanged.  The size in the proposal includes the line.

If the body does not start with `R:`, the message began here, and a
blank line is put after the R: line to separate it from the text.  If
the body does start with `R:`, the message came from a partner, and the
new line goes directly above the R: lines already there.  The stored
body is never changed, whatever character set its bytes are in.  A
received message is stored with the lines it arrived with, and they are shown when it is read.

## Reading

The R: lines of a body are the lines at its top that start with `R:` and
end with CR LF, CR or LF.  Each gives a time and an address:

- The date is `yymmdd`, with a year below 90 in this century and one
  from 90 in the last, or `yyyymmdd`.  It is followed by `/`, `hhmm` and
  an optional `Z`.
- The address is in the first word that has an `@`.  It starts after
  that word's first `@`, and after a `:` if one follows the `@`, and
  runs to the end of the word.  So both `1530@KA6FUB.#NOCAL.CA.USA.NA`
  and `@:KA6FUB.#NOCAL.CA.USA.NA #:1530` name `KA6FUB.#NOCAL.CA.USA.NA`.

A line that does not have both is unreadable.  It names no BBS, but the
lines below it are still read.  The last line, and no other, says where
the message started.  If the last line is unreadable, the origin is
unknown: the line above it names a BBS that only passed the message on.
No home BBS is then learned for the sender, and the message is held (see
[Dates](#dates)).

## What the White Pages learn

When a message is received from a partner, the [White Pages](../../userd/design/white-pages.md) are
updated from its R: lines.  If the message is held, they are updated when
the sysop releases it, and "now" below is still the time it was received:

- The sender is recorded as seen, with the home BBS named in the last R:
  line as a guess.  The update is dated with that line's time, or with
  the current time if the line's is later.  If the message has no R:
  lines, only the sighting is recorded, dated now.
- Each BBS named in a line, identified by the callsign before the first
  `.`, is recorded at the address the line gives, as an inference.  That
  update is dated in the same way.

LinBPQ does the same: `GetWPInfoFromRLine` guesses the sender's home
BBS from the last line (`WPRoutines.c` 848-927), and `GetWPBBSInfo`
infers each BBS's address from its line (703-846).

Nothing is learned from a message that a user of this station submits, and
the rules below about loops and dates do not apply to it.  A line in it
that begins with `R:` is the user's text ([messages](messages.md)).

A reply (`SR`) is addressed to the sender.  If the sender's profile or
the White Pages give a home BBS, the reply takes it as its `@BBS` when
it is sent; otherwise it has none, and routing looks the sender up again
(see [mail-routing](mail-routing.md)).  Either way it goes toward the
BBS the message came from.

## Loops

If the R: lines of a message received from a partner name this BBS more
than once (again going by the callsign before the first `.`), the message
has passed here twice.  It is held as looping, with a notice to the sysop
saying so, as LinBPQ does (`BBSUtilities.c` 6255-6356).  A single R: line
naming this BBS is not treated as a loop.  A message that this BBS
forwarded and is then offered back is refused by its BID before it is
received (see
[fbb-forward-model](../../ubbnode/design/fbb-forward-model.md)).

## Dates

The last R: line of a received message gives the date the message began.
The message is held if that date is more than seven whole days ahead, or
if it is more whole days ago than the shorter of
`services.bbs.bid_lifetime_days` and `services.bbs.max_age_days` (thirty
unless set).  It is also held if the date on the last R: line cannot be
read.  In each case the sysop gets a notice saying why.  LinBPQ holds
such messages too (`BBSUtilities.c` 6292-6350; its `MaxAge`, thirty days
unless set, 10688-10690).  Days are whole, counted toward zero, as
LinBPQ counts them.

The White Pages are updated only from lines whose dates are plausible.
The sender's home BBS is recorded only when the last R: line is dated
within the limits above.  A BBS named in a line is recorded only when
that line is dated no more than a day ahead and is not too old, which is
how LinBPQ's `GetWPBBSInfo` decides whether to skip a line
(`WPRoutines.c` 744-752).
