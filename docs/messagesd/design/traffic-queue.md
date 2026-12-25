# The traffic queue

This is a draft for the owner to edit.  Nothing in it is built.  The
last section lists the choices it makes that are the owner's to change.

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

## What the station has

`messagesd` already knows which messages are traffic: a message's type
is personal, bulletin or traffic.  Routing sends traffic toward one
partner, as it sends personal mail ([mail routing](mail-routing.md)).
At the BBS, `LT` lists traffic, and `DELIVERED` marks a traffic message
delivered, which only the sysop or its addressee may do
([messages](messages.md)).  Housekeeping removes traffic after 30 days.
`userd` has one role, sysop.

So the station can say that a message was delivered.  It cannot say who
has a message, since when, or what became of one that was not delivered,
and anyone who has logged in can read any of them.

## The queue

The queue is the traffic that waits at this station for a handler: every
traffic message that is not queued for a partner, has not been finished,
and that no handler holds.  Traffic that routing has queued for a
partner is on its way elsewhere and is not in the queue, which is
chapter 6's rule about the point nearest the destination, kept by
construction.

A message in the queue is in one of two states, waiting or held.  A
handler **takes** a waiting message, and from then on holds it: it is
theirs, nobody else can take it, and the station shows them its text.
Taking is one step in `messagesd`, so two handlers who ask at the same
moment get one message and one refusal.

A handler who holds a message ends the hold in one of four ways.

- **Delivered.**  The handler says how (in person, telephone, voicemail,
  email or text, mail) and the station records the time.  This is the
  record that `HXC` asks for.
- **Relayed.**  The handler says to whom or to which net.  The message
  has left this station by hand.
- **Undeliverable.**  The handler says why.  The message is canceled
  here.
- **Given back.**  The handler could not do it, and the message waits
  again for someone else, with the handler's note if they left one.

A hold also ends by itself.  A handler has the relay time of the
message's precedence to finish; when it runs out the message waits
again, and the station records that the hold lapsed.  That is the answer
to traffic taken and never delivered: it comes back, and the record
shows who had it.

The first three ends finish the message.  A finished message stays in
the store, out of the queue, until housekeeping removes it, so that the
month's report can count it.

The station keeps every step: taken, delivered, relayed, undeliverable,
given back and lapsed, each with the handler, the time and what the
handler said.  The state of a message is what its last step makes it,
and the reports are counts over the steps.  There is no separate status
to keep in step with them.

## Precedence and the clocks

A radiogram's preamble gives its number, precedence, handling
instructions, station of origin, check, place of origin and the time
and date it was filed.  `messagesd` parses the preamble once, when a
traffic message arrives.  A message whose preamble does not parse is
still traffic; it is treated as routine, and its transit time is counted
from its arrival here.  The delivery standard has a rule for a malformed
radiogram and that rule is for the handler to apply; the station only
says that it could not read the preamble.

The relay clock starts when the message arrives at this station, and the
transit clock at the filing time in the preamble.  From the two the
station gives each waiting or held message one of the standard's own
words: on time, delayed, late or lost.

The handling instructions the station acts on are the ones that concern
a clock or a report.  `HXB` cancels a message not delivered within a
number of hours of filing; `HXF` holds delivery until a date; `HXC`,
`HXD` and `HXR` each oblige a report to the station of origin.  The
station shows these with the message, says when one applies, and leaves
the act to the handler.

## Who may take traffic

`userd` gets a second role, traffic handler, which the sysop grants and
revokes as the sysop role is granted.  A caller counts as a handler only
when they have proved who they are, as a sysop does: by SSH, by password
or SRP, or by a one-time code over the air.

Anyone who has logged in may list the queue.  A listing shows what a
handler needs to decide: the message's number, its precedence, its
state, how long it has waited, and its subject, which by convention
gives the town and the telephone exchange.  The text of a traffic
message is shown to the handler who holds it, to the sysop, and to
nobody else.

This is the rule boards state and cannot keep.  It is a policy of this
station and not of NTS, which certifies nobody for a VHF board.

## At the BBS

`LT` lists the queue, as it does today, with the precedence, state and
age of each message, the most urgent first.  A handler sees the messages
they hold at the head of the list.

Four commands are new: one to take a message, one to give it back, one
to say it was relayed, and one to say it is undeliverable.  `DELIVERED`
stays, and takes the means of delivery.  Each of them names the message
by its number in the area, as every other command does.

When a handler says a message is undeliverable, or finishes one whose
preamble has `HXC`, `HXD` or `HXR`, the station writes the service
message for them: addressed to the station of origin, with the
precedence of the original, and for an undeliverable message the text of
ARL SIXTY SEVEN with the message number and the handler's reason filled
in.  It is a draft in the handler's own area.  The handler numbers it,
corrects it and sends it, because a service message is originated by the
handler's station and counts in the handler's report.

A handler who logs in is told what waits: how many messages, the highest
precedence among them, and any of their own holds that are near the
relay time.

## The reports

A report covers one month and is a count over the steps the station
kept.

The handler's part gives, for each handler, the messages taken,
delivered, relayed, found undeliverable, given back and lapsed.  These
are what the handler needs for the received, delivered, sent and
undeliverable counts of a Station Activity Report; the station does not
write the report for them, because it does not know what else they
handled that month.

The station's part gives the traffic received and the traffic forwarded
to partners, which is what a sysop reports to the Area Digital
Coordinator, and then the state of the queue: how many messages wait and
how many are held, by precedence, how many are delayed, late or lost,
the age of the oldest, and for the month how many were delivered on time
and how many late.

The sysop and the handlers may read the reports, at the BBS and on the
station's web pages.

## What this does not do

The station does not deliver anything, originate a service message by
itself, or decide that a message is undeliverable.  It does not check a
radiogram's check count or correct a preamble.  It does not send a
report to anyone.  It knows nothing of what a handler does off the air
except what the handler tells it.

## Choices that are the owner's

1. **One new role or two.**  The draft has one, traffic handler, and
   leaves the sysop as the only one who can give back another handler's
   hold or grant the role.  A Section Traffic Manager's net manager for
   the board would be a second role that can do both and need not be the
   sysop.
2. **Who may read the text.**  The draft shows it only to the holder and
   the sysop, which means a handler takes a message on the strength of
   its subject.  The alternative is that any handler may read any
   waiting message and only taking is exclusive.
3. **How long a hold lasts.**  The draft uses the standard's relay time
   for the precedence.  A shorter fixed time, or one the handler asks
   for, are the alternatives.
4. **Which relay times.**  The defaults would be the PDF's (two days, 36
   hours, one day, 12 hours); the web page's differ.
5. **What `KT` does.**  Handlers know it.  The draft has no `KT`; it
   could be kept as another name for `DELIVERED`, or for "relayed", but
   it says neither.
6. **The names of the four commands.**
7. **Whether the station drafts service messages** at all in the first
   version, or only says that one is owed.
8. **Whether traffic that is addressed to a user of this station** (a
   radiogram for a ham who reads their own mail here) is in the queue or
   stays that user's mail, as it is today.
