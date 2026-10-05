# R: lines

usrv-6so.199.  Every BBS that forwards a message writes one line at the
top of its body saying when it had the message, what number it gave it,
and where the BBS is.  The lines pile up as the message travels, newest
first, so the last one names the BBS the message started at.  A BBS
that receives the message learns from that line where the sender's home
BBS is, and a reply to the sender is routed there.  This document is
the specification; the tests in `mail::r_line` say the same in code.

## What a line says

```
R:260926/1432Z 7@AB8PA.MI.USA.NA noded0.1.0
```

`R:`, the date and time in UTC as `yymmdd/hhmm` and a `Z`, a space, the
message's number at this BBS, `@`, this BBS's hierarchical address, a
space, and the software and its version.  The line ends CR LF: LinBPQ
reads an R: line up to its CR and ignores one without.  This is the
line LinBPQ writes (`BBSUtilities.c` 6893-6896, `FBBRoutines.c` 443,
1387), and its shape is what other BBSs read, so it is fixed.

The time is when the message came to be here: when it was entered, or
when it was received from a partner, which is the message's `created`.
The number is the message's `message::Id`.

## Where this BBS is

The address is `services.bbs.hierarchical_address` as the routing
tables read it, most specific area first and without the world, so
`AB8PA.MI.USA.NOAM` configured with two-letter continents is written
`AB8PA.MI.USA.NA`.  It is headed by the station's callsign without an
SSID, as LinBPQ's `BBSName.HRoute` is: an address that does not start
with the callsign has it put in front, so `GBR.EU` at GB7XXX is
`GB7XXX.GBR.EU`, and a station that names no address is its callsign
alone.

## Writing

A line is written each time a message is forwarded, at every hop, in
one place: `ForwardEngine::build_tx_queue`, where a stored message
becomes the body a session sends.  Every way of forwarding starts
there, so every way writes the line: FBB with B0 or B1 bodies, B2 (the
line leads the `EM` container's body and `Body:` counts it, as in
LinBPQ's `CreateB2Message`), MBL text, DIDADIT and ABTP, whose envelope
is left alone.  The proposal's size counts the line.

A body that does not start with `R:` began here: the line and a blank
line go above it, so the lines stand apart from the text.  A body that
does start with `R:` came from a partner: the line goes directly above
the ones it came with.  The stored body is never changed; a received
message is stored with the lines it arrived with, and reading it shows
them.

## Reading

The R: lines of a body are the lines at its top that start with `R:`,
ended by CR LF, CR or LF.  Each gives a time and an address:

- the date is `yymmdd`, with a year below 90 in this century and one
  from 90 in the last, or `yyyymmdd`; then `/`, `hhmm` and an optional
  `Z`;
- the address follows the first `@` of the first word that has one,
  after a `:` if there is one, and runs to the end of the word, so both
  `1530@KA6FUB.#NOCAL.CA.USA.NA` and `@:KA6FUB.#NOCAL.CA.USA.NA #:1530`
  name `KA6FUB.#NOCAL.CA.USA.NA`.

A line that says neither gives nothing, and the lines below it are
still read.  The last line that gives something names where the message
started.

## What the White Pages learn

When a message is received (see [white-pages](white-pages.md)):

- the sender is seen, as a guess, at the home BBS the last R: line
  names, as of that line's time, or now if the line says a later
  one; a message with no R: lines is only a sighting, now;
- each BBS a line names, by the callsign before the first `.`, is
  inferred to be at the address the line gives, as of the line's time,
  or now if the line says a later one.

LinBPQ does the same: `GetWPInfoFromRLine` guesses the sender's home
BBS from the last line (`WPRoutines.c` 848-927), and `GetWPBBSInfo`
infers each BBS's address from its line (703-846).

A reply (`SR`) is addressed to the sender with no `@BBS`, and routing
looks the sender up in the White Pages (see
[mail-routing](mail-routing.md)), so it goes toward the BBS the message
came from.

## Loops

A received message whose R: lines name this BBS, by the callsign before
the first `.`, more than once has passed here twice and is held as
looping, with a notice to the sysop saying so, as LinBPQ holds it
(`BBSUtilities.c` 6255-6356) (usrv-6so.201).
Once is not a loop: a message this BBS forwarded and is offered back
is refused by its BID before it is received (see
[fbb-forward-model](fbb-forward-model.md)).

## Dates

The last R: line of a received message dates where it began.  A message
it dates more than seven whole days ahead, or more whole days ago than
the shorter of `services.bbs.bid_lifetime_days` and
`services.bbs.max_age_days` (thirty unless said), or whose last R: line
has a date that cannot be read, is held with a notice to the sysop
saying why, as LinBPQ holds one (`BBSUtilities.c` 6292-6350; its
`MaxAge`, thirty days unless set, 10688-10690) (usrv-6so.202).  Days
are whole, counted toward zero, as LinBPQ counts them.

The White Pages learn from the same dates: the sender's home BBS only
when the last R: line is dated within them, and a BBS a line names only
when that line is dated no more than a day ahead and not too long ago,
as LinBPQ's `GetWPBBSInfo` skips a line (`WPRoutines.c` 744-752).
