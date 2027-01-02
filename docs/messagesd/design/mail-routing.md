# Mail routing

When a message is entered here or arrives from a partner, routing
decides which partners it is queued for.  This document specifies that
decision in terms of messages and partners, and the tests in
`messagesd::routing` check the same rules in code.  The behavior is
fixed by interoperability, because the other BBSs in a packet network
expect a BBS to route this way.  Only the code and the wording of the
rules are our own.

## What routing is given

A **message** says who it is for (`to`), where that station is (`@BBS`),
and what kind of message it is: personal, traffic or bulletin.

A **partner**'s configuration says what it wants:

| What the partner says | Meaning |
|-----------------------|---------|
| `to_calls` | the stations whose mail this partner takes, by callsign |
| `at_calls` | the BBSs it takes mail for; an entry with `*` matches by the text before the `*` |
| `ha_patterns` | the areas it takes bulletins for |
| `ha_patterns_personal` | the areas it takes directed mail for; if none are given, its bulletin areas are used |
| `address hierarchical` | where the partner itself is |
| `personal_only` | it takes no bulletins |

The station's own configuration says what its callsign is (the callsign
of `messagesd`'s `id`), where the station is (the `address hierarchical`
line of `services.bbs`), whether continents are named by
four letters (`four_char_continents`), whether a personal message may go
to more than one partner (`forward_personal_to_many`), and whether the
station has a gateway to an Internet provider.  If it has one, the
configuration may also give the one BBS name whose mail the gateway
carries (`isp.remote_email`).

## The hierarchical address

`@BBS` is a hierarchical address, written with the most specific area
first: `VK2DOT.NSW.AUS.OC`.  Routing reads it as the list of areas it
names, widest first, with the world above them all: `WW`, `OC`, `AUS`,
`NSW`, `VK2DOT`.  One address **holds** another when the other begins
with every area the first one names.  So `WW.OC` holds
`WW.OC.AUS.NSW.VK2DOT`, and `WW.OC.NZL` holds neither of them.

An address that does not end with the world is completed according to
what its last area names:

| Last area | Completed to |
|-----------|--------------|
| `WW` or `WWW` | the world, as written |
| a continent | that continent, then the world |
| a country | its continent, then the world |
| anything else | not completed: the address names a local distribution list |

Continents are named by four letters or by two, as the station is
configured.  Every address, route and partner address is put into that
form before anything is compared, so `EU` and `EURO` are the same area.
The continent of a country is found through ISO 3166.

## What routing decides

**Mail for the Internet goes to the gateway.**  A message to an email
address (`SMTP:user@domain`) is for the gateway, and so is one whose
`@BBS` is the name in `isp.remote_email`, whatever kind of message it is.
A message with no `@BBS` is for it as well when the address that routing
looks up for the recipient, as described below, has that name.
Such a message goes in the gateway's queue and in no partner's.  This is
decided before any of the rules below, because a partner whose `at_calls`
has `*` would otherwise be sent a message that also goes out by email.
The gateway's queue is one queue among the partners' in the store, under
the name `SMTP`.  Nothing calls the gateway: it lists its queue at each
poll, sends what is there and confirms it
([email-address](../../mail/design/email-address.md)).  At a station
without a gateway, a message to an email address goes nowhere, and one
`@` that BBS name is routed as any other is.

A message is routed once, so one that was routed before the gateway or its
BBS name was configured stays in the queues it was given.  The sysop's
`REROUTEMSGS` routes it again, and moves it to the gateway's queue as it
would move it to a new partner's.  A message whose caller had proved nothing
is never moved there, and stays here instead
([users](../../userd/design/users.md), "Who may send mail to the Internet").

**A message at this BBS stays here.**  The first element of an `@BBS` is
the callsign of a BBS, and when that callsign is ours the message has
arrived, so no partner is offered it.  At N7LEM, a personal message to
`KZ2X @ N7LEM.CT.USA.NOAM` is for a user of this BBS, and it stays here
even though the route of a partner that takes `WW` holds its address.
Only the callsign is compared.  The message is still for this BBS when
the callsign stands alone, when it has an SSID, and when the areas after
it are not the ones in our own address, because a callsign belongs to
one station wherever the sender believes that station to be.  The kind
of message makes no difference: a bulletin or traffic at our callsign
stays here too.  This is decided before any of the rules below, so a
partner whose `to_calls` names the recipient is not offered the message
either.  When KZ2X is connected, they are told of the message
([messages](messages.md)).

The rules in the rest of this section are for messages at other BBSs and
for messages with no `@BBS` that are not for the gateway.

**A bulletin floods** when it has reached the area it is addressed to,
that is, when its address holds ours.  A bulletin to a local
distribution list floods as well, because it has no area to travel
through.  Everything else is directed: personal mail, traffic, and a
bulletin that has not yet reached its area.

**A flooded bulletin** goes to every partner that takes bulletins and
meets one of these conditions, which are tried in order for each
partner:

1. the message is for a station in the partner's `to_calls`;
2. the message's `@BBS` is the partner's own callsign, whatever SSID its
   BBS answers at, or one of its `at_calls`;
3. the message's address holds the partner's address, and one of the
   partner's `ha_patterns` holds the message's address.

A partner with no address of its own is treated as being in the world
and in no narrower area, so a bulletin for the world reaches it and a
bulletin for any narrower area does not.

**A directed message** goes to one partner.  These rules are tried in
order, and the first that finds a partner decides:

1. a partner whose `to_calls` names the station the message is for;
2. a partner whose callsign or `at_calls` is the message's `@BBS`;
3. the partner whose `ha_patterns_personal` route holds the message's
   address most closely; where two hold it equally, the first wins;
4. a partner whose `at_calls` has a `*` entry matching the start of the
   message's `@BBS`; the longest such match wins, and in a tie the first
   partner wins.

With `forward_personal_to_many`, a personal message goes to every
partner found by the first of the rules 1 to 3 that finds any, instead
of only one of them.  For the third rule, those are the partners whose
routes hold the address equally closely.  Traffic always goes to one
partner, as in LinBPQ, where `SendPtoMultiple` applies only to messages
of type `P`.

The wildcard rule also applies to a bulletin that no partner takes.  A
partner marked `personal_only` is passed over for anything but personal
mail and traffic.  A message is never queued for a partner whose
callsign is our own.

**A message with no `@BBS`** names no area, so it reaches only the
partners that a callsign selects, through `to_calls`, `at_calls` and the
wildcards.  When a personal message or traffic has no `@BBS` and none of
those selects a partner, `messagesd` asks `userd` what is known of the
recipient, and routes the message again with the address in the answer.
That is the hierarchical address in the recipient's own profile, or the
home BBS there if the profile has no hierarchical address, or the one in
the White Pages if it has neither ([users](../../userd/design/users.md)).
If the address is this BBS's, the message stays here.  If no partner takes
mail for the address that the profile gives, the White Pages are not tried
instead, because the recipient has said where their mail goes.  A reply is
such a message.  The White Pages can say where its recipient is, because
they learned it from the R: lines of the message being answered
([r-lines](r-lines.md)).

`messagesd` fills in that `@BBS` itself when a personal message is submitted
by a user of this station, from whatever program it comes, and stores the
message with it (`Routes::addressed`).  If `userd` does not answer, the
message is stored as it was addressed, and routing looks for the home BBS when
`userd` answers.  A message that a partner forwards keeps the address that it
came with.

The BBS fills in the `@BBS` when the message is begun, as LinBPQ's
`DecodeSendParams` does.  When SEND, SR or SC names a personal recipient
with no `@`, the BBS asks `messagesd` with `Address`, which looks up the
recipient's address by the same function as routing does.  The BBS uses the
address in the answer, and tells the sender where the answer came from:
"Address @X added from HomeBBS" when the recipient's profile has it, as the
hierarchical address or the home BBS, or "from WP".  The message then
travels with that address, so every BBS on the way routes it the same way.
If no address is known here, the message is proposed to a partner with the
partner's own callsign, without its SSID, as its `@BBS`, because that is the
name the partner's `at_calls` use.

## Examples

We are `GB7XXX.GBR.EU`.  The partners are `G8BPQ` at `G8BPQ.GBR.EU`
taking `EU`, `DB0FOO` at `DB0FOO.DEU.EU` taking `EU`, and `W1AW` at
`W1AW.CT.USA.NA` taking `WW`.

| Message | Goes to | Because |
|---------|---------|---------|
| bulletin `@EU` | G8BPQ, DB0FOO | its address holds ours, so it floods to the partners in Europe |
| bulletin `@DEU.EU` | DB0FOO | Germany does not hold our address, so the bulletin is directed by routes |
| bulletin `@WW` | G8BPQ, DB0FOO, W1AW | the world holds every partner |
| personal `@W1AW.CT.USA` | W1AW | its `@BBS` names the partner |
| personal `@VE3XYZ.ON.CAN` | W1AW | only its route, `WW`, holds North America |
| personal `@GB7XXX.GBR.EU` | nobody | its `@BBS` is this BBS |

## Choosing among equals: HADR

Routing often finds one partner, but sometimes it finds several that are
equally good, and unless `forward_personal_to_many` is on it queues the
message for only one of them.  When `services.bbs.autofwd` is enabled,
that one is chosen from the history of forwarding, which is kept in the
HADR (Historical Adaptive Dynamic Routing) store.

Every forwarding session reports how it ended and for which messages, and
the outcome is recorded once for each destination among those messages.
A session that the protocol ended counts for the messages that the partner
answered for, whether it accepted, refused or deferred them.  Others may
have been queued for the partner and never offered to it, and the session
says nothing about them.  A session that failed counts for every message
that it would have offered, because what failed is the way to the
partner.  The destination is the BBS the message is addressed
at, or the callsign when the message names no BBS.  A hierarchical address
counts by its first element, so `@W1AW.CT.USA.NA` and `@W1AW` are the same
destination, and a home BBS that routing had to look up does not change
the destination, which is still the callsign.  `Routes::destination` works
it out from the stored message both when an outcome is recorded and when
the history is consulted, because the proposal sent to a partner cannot
tell: a message that names no BBS is proposed with the partner's own
callsign in that field.  The report is either
delivered, with the round trip time and the number of bytes the partner
took, or failed.  A session is delivered only when the forwarding
protocol ended it.  One that a hang-up, a link reset or a silence cut off
has failed.  For each pair of destination and partner the store
keeps an exponentially weighted moving average (EWMA) of the round trip
time, the counts of successes and failures, and the bytes carried.

When routing has to pick one of several partners, it asks the store for
the best partner for the destination, and uses the answer if it is one
of the partners found.  A partner is eligible once it has two successes
and at least half of its attempts have succeeded.  Its score is the
smoothed round trip time plus a hundred milliseconds per hop, divided by
the success rate.  The lowest score wins, and more bytes carried breaks
a tie.  A choice stands for `reselect_interval` and is then made again.
Rows untouched for thirty days are discarded at housekeeping.  `FWDSTAT`
shows the table.

Until the store has history for a destination, routing uses the first
partner found.  When `autofwd` is off, routing follows the rules above
and nothing else.

The hop count comes from packetd's NET/ROM route table, in which only a
route learned by INP3 gives one.  A partner that has never been reached
by such a route has a count of zero, so nothing is added to its score
for hops.  The operation
that reports a finished session returns only when the history and the
hop counts have been updated.  The route lookup itself runs
asynchronously, so that the forward task can continue to process
commands.

The forward task receives a `Clock` in its `Setup`.  Receipt,
forwarding, routing, scheduling and housekeeping use that clock, and
pass the time as a timestamp to the mail code and the stores.  The
running daemon supplies the system clock, and tests supply a fixed
moment.  Timer wakeups use Tokio time, so tests can advance them
independently.

## Where the behavior comes from

LinBPQ routes this way, and a BBS that routes otherwise misroutes mail
in a network of BBSs that follow LinBPQ.  The rules above were
established by reading LinBPQ.  They are stated here as rules so that
the code can be written from them and not from LinBPQ's source.  In
three places the choice is ours, and we choose differently from LinBPQ:

- A partner with no `address hierarchical` is treated as being in the
  world, so a bulletin for the world still reaches it.  LinBPQ treats
  such a partner as being nowhere.
- Directed mail for a partner with no personal routes is matched against
  its bulletin routes.
- A route that names a country names its continent too, so `USA` and
  `USA.NA` are one route.

## What makes a partner a BBS

A station is a forwarding partner because a `forward_remote` block in
the configuration names it, and `Routes::new` is built from those blocks
alone.  Nothing asks a user record whether a callsign is a BBS.

BPQMail also marks a BBS in the user record, with the flag `F_BBS`.  We
have no such flag.  A partner needs an address, a schedule and routes
before mail can be forwarded to it, and all of those are in its
`forward_remote` block.  A flag in a user record would say that a
station is a BBS without saying how to reach it, so it would never be
enough on its own.  Kept as well as the configuration, it would add
nothing except the possibility that the two disagree.
