# The traffic queue

This is the design of the traffic queue: how the station keeps the NTS
radiograms that wait for a handler, and how it counts what became of them.
The queue described here is built.  "What could follow" is not, and the
last section gives the choices that the design makes.

## The problem

A packet bulletin board keeps NTS traffic the way it keeps mail.  A
radiogram that has reached the board nearest its addressee waits there
for someone who can deliver it, by telephone or in person, or take it to
a local net.  What happens next is by convention.  A handler lists the
traffic with `LT`, reads a message with `R`, and kills it with `KT` once
it is copied.  The board shows a message that someone has read and not
killed as `TY`, and a message nobody has read as `TN`.

The convention fails in three ways, and the guidelines themselves name
them.  A message that was read and not killed may or may not be in
someone's hands: whoever takes a `TY` message "runs the risk that someone
else has already read and delivered it", and whoever leaves it risks that
it is never delivered.  A message that was killed is gone from the board,
and the board cannot say whether it was delivered, taken to a net, or
lost; ARRL's own description of the digital system speaks of traffic
that ends in "the infamous black hole".  And nothing stops a caller who
is no traffic handler from reading a radiogram, which carries a third
party's name, address and telephone number; boards ask them not to.

These are the faults of a work queue kept by hand.  A ticket system has
the same work and none of the faults: an item waits in a queue, one
person claims it, and the claim ends when they finish it or give it
back.  This document describes NTS traffic at the station as such a
queue.

## What the guidelines ask

The design has to fit what traffic handlers are already told to do.  The
sources are the NTS 2.0 Traffic Delivery Standard (1 July 2025), the NTS
handling instructions (16 November 2025), and chapters 6 and 8 of the
NTS Methods and Practices Guidelines; copies are in
`/home/cross/reference/nts`.

A station that accepts a radiogram commits to moving it toward its
addressee.  It has three ways to do so.  It delivers the message to the
addressee, off the air.  It relays the message to another station or a
net.  Or it finds the message undeliverable, cancels it, and originates
a service message to the station of origin, which is the numbered
radiogram ARL SIXTY SEVEN: "Your message number ____ undeliverable
because of ____.  Please advise."  A service message has the precedence
of the message it is about.  No service message is owed for an ordinary
delivery on time, unless the preamble asks for one: `HXC` asks the
delivering station to report the date and time of delivery, `HXD` asks
every station to report whom it had the message from and what it did
with it, and `HXR` asks for confirmation that the addressee read it.

The delivery standard sets two clocks by precedence.  The transit time
runs from origination to delivery: five days for a routine message, 48
hours for a certified one, 24 hours for welfare, three hours for
priority and 30 minutes for an emergency.  The relay time runs from the
moment a station has the message until it has relayed it or tried to
deliver it: two days for routine, 36 hours for certified, one day for
welfare and 12 hours for priority.  A message held past the relay time
is "delayed", one past the transit time is "late", and one past both is
"lost"; a late message is still to be moved.  The web page of the same
standard gives other relay times (three days, 48 hours, 24 hours, two
hours), so the times are configuration and not constants.

What counts as delivery also follows precedence.  For a routine message
a reasonable belief that it will reach the addressee is enough, and
mail, voicemail, email and text are all allowed.  A certified or welfare
message needs the addressee's acknowledgement, or a voicemail greeting
that confirms the name.  Priority and emergency messages need confirmed
receipt by the addressee or someone who receives for them.

Chapter 6 gives two rules about boards.  Whoever removes a message from
a board is responsible for marking it so that nobody else takes it, and
must never take one that is so marked.  And traffic is not to be taken
off the digital system for a net until it has reached the point nearest
its destination that the system serves, except to hand it directly to a
station that will deliver it.

Nobody certifies who may take traffic from a VHF board.  The Section
Traffic Manager may appoint a net manager for the board, and expects its
traffic to be cleared daily; who the handlers are is left to the sysop
and the section.

Each operator reports a month's traffic to the Section Traffic Manager
as a Station Activity Report: the counts of messages originated, sent,
received and delivered, and since NTS 2.0 those found undeliverable.  A
board's sysop reports the counts received and forwarded to the Area
Digital Coordinator.

## What it is built on

`messagesd` knows which messages are traffic, because a message's type is
personal, bulletin or traffic.  Routing sends traffic toward one partner,
as it sends personal mail ([mail routing](mail-routing.md)), and
housekeeping removes traffic after 30 days.  `userd` says which roles a
user holds.  `messagesd` keeps the steps that handlers take and decides
who may take them, `ubbnode` has the commands, and `webd` has the report's
page.

## The queue

A radiogram is a message whose type is traffic.  That type is the tag.
The sender sets it when the message is entered, and forwarding carries
it, so most radiograms arrive tagged.  A handler or the sysop can tag a
message that arrived as personal mail or as a bulletin and is in fact a
radiogram, provided that they may read it, and can take the tag off one
that is not.  A message whose
tag is taken off is again what it was before a handler tagged it, and one
that arrived as traffic becomes personal mail.  Either act begins the
radiogram's handling anew, so a claim or a disposition from before it no
longer counts, although the steps are kept.

A radiogram is in the areas that its header gives it and in no others.  A
user files their own mail in areas they make ([message
areas](../../design/message-areas.md)), and a radiogram is the station's
to move and nobody's to put away.  Tagging a message therefore takes it
out of the areas that users have filed it in, and puts it back in any area
of its header that a user had moved it out of, where it gets a new number.
From then on `File`, `Move`, `Unfile` and `Discard` answer that the message
is not this user's, whoever asks, a handler and the sysop included.  Taking
the tag off changes no area, and the message can be filed again.

The queue is the traffic that waits at this station for a handler: every
radiogram that is not queued for a partner and is not done.  Traffic
that routing has queued for a partner is on its way elsewhere and is not
in the queue, which is chapter 6's rule about the point nearest the
destination, kept by construction.  Nor is traffic that has gone to a
partner, that is addressed to an Internet address and so goes to the
gateway, or that is held for the sysop, killed, or not routed yet.  A
bulletin that was forwarded before it was tagged does wait here, because
nobody treated it as traffic when it went.  When the sysop has the routes
applied again, a radiogram that a handler has claimed stays where it is,
since the station cannot send elsewhere what is in someone's hands.  That
is so while the sysop has it on hold as well.  Nor can the sysop queue it
for a partner by hand until the handler gives it up.

A radiogram in the queue is unclaimed or claimed.  A handler **claims**
an unclaimed one, and from then on it is theirs: nobody else can claim
it, and the listing shows who has it and since when.  Claiming is one
step in `messagesd`, so two handlers who ask at the same moment get one
claim and one refusal.  This is chapter 6's rule about marking a message
so that nobody else takes it, kept by the station and not by each
handler's care.

The handler who has claimed a radiogram notes its **disposition**, which
is what they did with it.  A disposition is one of a short list, with a
line in the handler's own words:

- **Delivered**, to the addressee, and how: in person, by telephone,
  voicemail, email or text, or by mail.  With the time the station
  records, this is what `HXC` asks the delivering station to report.
- **Forwarded**, by hand to another station or to a net, and to whom.
  This is what NTS calls relaying.  It is not the station's own
  forwarding to a partner: a radiogram that the station forwards never
  enters the queue.
- **Rejected**: the handler will not carry it further, and why.  It is
  not a radiogram, it is a duplicate, or it is traffic that an amateur
  station may not carry.
- **Returned**: it could not be delivered, and why.  It goes back to the
  station of origin, which NTS does with a service message.

A radiogram can get more than one disposition.  One that was forwarded
to a net on Monday may be returned on Wednesday, when the net could not
place it either.  The last one is what the reports count.

When nothing more is to be done with a radiogram at this station, the
handler who claimed it marks it **done**.  A done radiogram leaves the
queue.  It stays in the store until housekeeping removes it, so that the
month's report can count it.  The station refuses to mark done a
radiogram that has no disposition, because the report could then not say
what became of it.

A handler who cannot finish a radiogram **unclaims** it, and it waits
again for someone else.  The dispositions that the handler noted stay
with it, so the next handler sees what was tried.  The sysop can unclaim
a radiogram that another handler has claimed.

The station keeps every step: tagged, claimed, each disposition, done
and unclaimed, each with the handler, the time and what the handler
wrote.  The state of a radiogram is what its last step makes it, and the
reports are counts over the steps.  There is no separate status to keep
in step with them.  The steps outlive the message.  When housekeeping
removes a radiogram, `messagesd` keeps the steps, and with them the times
at which the radiogram arrived and was forwarded, so a month's report
gives the same counts whenever it is made.

## Who may claim

`userd` gets a second role, traffic handler, which the sysop grants and
revokes as the sysop role is granted.  A caller counts as a handler only
when they have proved who they are, as a sysop does: by SSH, by password
or SRP, or by a one-time code over the air.

Anyone who has logged in may list the queue.  A listing shows the
radiogram's number, whether it is claimed and by whom, how long it has
waited, its last disposition, and its subject, which by convention gives
the town and the telephone exchange.  The text of a radiogram, and the
steps with the lines that handlers wrote, are shown to handlers and to
the sysop, and to nobody else.  That includes the radiogram's sender and
a station it is addressed to: the station has undertaken to move the
message, and it is in the queue like any other.  Only a handler or the
sysop can tag, claim, note a disposition, mark done or unclaim, and only
the sysop can kill a radiogram, because killing one does not say what
became of it.

This is the rule that boards state and cannot keep.  It is a policy of
this station and not of NTS, which certifies nobody for a VHF board.

## At the BBS

`LT` lists the queue, with the state and age of each radiogram, the
oldest first.  A handler sees the ones they have claimed at the head of
the list.  A listing at KZ2X's station, for the handler W1AW, looks like
this:

    Radiogram     Age Claimed by  For Last      Subject
    /19147/2       5h W1AW        20m returned  PITTSBURGH 412 555
    /19147/1       2d -             - -         PHILADELPHIA 215 555

The ages are in minutes, then in hours, and from two days on in days.
`Age` counts from the radiogram's date here, and `For` from the claim.
`LIST /traffic` is a listing of messages like any other, of the traffic
that the caller may read.

`CLAIM` and `UNCLAIM` do what they say.  Each disposition is a command
of its own name: `DELIVERED`, `FORWARDED`, `REJECTED` and `RETURNED`, each
followed by the handler's line.  `DONE` marks the radiogram done.
`RADIOGRAM` puts the tag on a message, and `UNRADIOGRAM` takes it off.
Each of them names the message by its number in the area, as every other
command does, and takes several numbers.  `CLAIM`, `UNCLAIM`, `DONE`,
`RADIOGRAM` and `UNRADIOGRAM` take them as `KILL` does, as in `CLAIM 1 3`.
What follows the first word after the name of a disposition is the
handler's line, which may itself begin with a number, so there the
numbers have commas and no spaces between them: `DELIVERED 1,3 by
telephone`.  The command answers for each message, with what was done or
with why it was not.

`READ` shows a handler the radiogram and under it the steps taken so far,
so the next handler sees what was tried.

## The reports

A report covers this month so far, or the days the caller names, and is a
count over the steps the station kept.  Days are in UTC.  At the BBS,
`REPORT` is this month's, `REPORT 1101` runs from 1 November to today, and
`REPORT 1101 1130` covers November.  A day typed without a year is the latest
such day that is not after today, so a period whose last day is still ahead
needs that day's year.  Anyone who has logged in can ask for one, at the BBS
and on the webmail page "Traffic", which covers this month until the reader
gives it other days.  A report has callsigns and counts,
and no line of any radiogram's text, so nothing in it needs the handler's
role.  A coordinator, who may be the
Section Traffic Manager's net manager for the board or a handler who
takes that part, reads it to see that the board is being cleared.

The first part gives the queue as it is now: how many radiograms are
unclaimed, how many are claimed and by whom, and the age of the oldest
of each.

The second part gives the period.  For the station it gives the
radiograms received, those the station forwarded to partners, and those
marked done, by their last disposition; received and forwarded are what
a sysop reports to the Area Digital Coordinator.  For each handler it
gives the radiograms claimed, unclaimed and done, and the dispositions
noted, by kind.  A handler takes from their own line the received,
delivered, sent and undeliverable counts of a Station Activity Report;
the station does not write that report for them, because it does not
know what else they handled that month.

## What could follow

The first version is the queue above.  The guidelines suggest four more
things, each of which can be added without changing it.

**The clocks.**  A radiogram's preamble gives its number, precedence,
handling instructions, station of origin, check, place of origin and the
time and date it was filed.  `messagesd` would parse the preamble once,
when a radiogram arrives; one whose preamble does not parse is still a
radiogram, treated as routine, with its transit time counted from its
arrival here.  The relay clock starts when the radiogram arrives at this
station and the transit clock at the filing time, and from the two the
station gives each radiogram in the queue one of the standard's own
words: on time, delayed, late or lost.  `LT` then lists the most urgent
first, and the report says how many were done on time and how many late.

**A claim that lapses.**  A handler would have the relay time of the
radiogram's precedence to finish; when it runs out the radiogram is
unclaimed by the station, and the record says that the claim lapsed.
That is the answer to traffic that is claimed and never delivered: it
comes back, and the record shows who had it.

**Service messages.**  When a handler returns a radiogram, or finishes
one whose preamble has `HXC`, `HXD` or `HXR`, the station would write
the service message for them: addressed to the station of origin, with
the precedence of the original, and for a returned radiogram the text of
ARL SIXTY SEVEN with the message number and the handler's reason filled
in.  It is a draft in the handler's own area.  The handler numbers it,
corrects it and sends it, because a service message is originated by the
handler's station and counts in the handler's report.

**What waits, at login.**  A handler who logs in would be told how many
radiograms are unclaimed and which of their own claims are oldest.

The handling instructions `HXB`, which cancels a message not delivered
within a number of hours of filing, and `HXF`, which holds delivery
until a date, would be shown with the radiogram once the preamble is
parsed.  The act stays the handler's.

## What this does not do

The station does not deliver anything, originate a service message by
itself, or decide what a radiogram's disposition is.  It does not check
a radiogram's check count or correct a preamble.  It does not send a
report to anyone.  It knows nothing of what a handler does off the air
except what the handler tells it.

## The choices it makes

1. **What "returned" means.**  It means returned to the station of origin.
   A radiogram that goes back to the queue is unclaimed, which is a step
   and not a disposition.
2. **Whether done needs a disposition.**  `DONE` is refused on a radiogram
   that has none.  The alternatives are to allow it, or to let a
   disposition command also mark the radiogram done, so that the common
   case is one command.
3. **Whether the list of dispositions is closed.**  There are four kinds,
   and a free line with each.  The alternative is any word the handler
   types, which the reports could then only list and not count.
4. **Who may read the text.**  Every handler and the sysop may, so a
   handler reads a radiogram before claiming it.  The alternative is that
   only the handler who claimed it reads it, and handlers claim on the
   strength of the subject.
5. **One new role or two.**  There is one, traffic handler, and the sysop
   is the only one who can unclaim another handler's radiogram or grant
   the role.  A coordinator's role could do both without being the sysop.
   The report needs no role either way.
6. **The names.**  "Forwarded" is also the station's word for what it does
   with a partner, and NTS's word for a handler passing traffic on is
   "relayed".  The reports therefore say "to partners" of what the station
   forwarded.
7. **What `KT` does.**  There is no `KT`, because killing a radiogram does
   not say what became of it.
8. **Traffic that is addressed to a user of this station**, such as a
   radiogram for a ham who reads their own mail here, is in the queue like
   any other, and a handler delivers it.
9. **What is left for later.**  Nothing in "What could follow" is in the
   first version.  The relay times differ between the standard's PDF (two
   days, 36 hours, one day, 12 hours) and its web page, so they would be
   configuration.
