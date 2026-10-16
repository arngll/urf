# Mail routing

usrv-e5w.6, usrv-dy2.4.  When a message is entered here or arrives from
a partner, routing decides which partners it is queued for.  This
document is the specification: it says what routing must do in terms of
messages and partners, and the tests in `mail::routing` say the same in
code.  The behavior is what a network of packet BBSs expects of a BBS,
so it is fixed by interoperability rather than by taste; how it is
stated and how it is written are ours.

## What routing is given

A **message** says who it is for (`to`), where that station is
(`@BBS`), and what kind it is: personal, traffic or bulletin.

A **partner** says what it wants:

| What the partner says | Meaning |
|-----------------------|---------|
| `to_calls` | stations whose mail this partner takes, by callsign |
| `at_calls` | BBSs it takes mail for; an entry with `*` matches by its start |
| `ha_patterns` | the areas it takes bulletins for |
| `ha_patterns_personal` | the areas it takes directed mail for, its bulletin areas when it names none |
| `hierarchical_address` | where the partner itself is |
| `personal_only` | it takes no bulletins |

The station says where it is (`services.mail.hierarchical_address`), whether
continents are named by four letters (`four_char_continents`), and whether a
personal message may go to more than one partner
(`forward_personal_to_many`).

## The hierarchical address

`@BBS` is a hierarchical address, most specific first:
`VK2DOT.NSW.AUS.OC`.  Routing reads it as the areas it names, widest
first, with the world above them all: `WW`, `OC`, `AUS`, `NSW`,
`VK2DOT`.  One address **holds** another when it names the same areas
down to where it stops: `WW.OC` holds `WW.OC.AUS.NSW.VK2DOT`, and
`WW.OC.NZL` holds neither.

An address that stops short of the world is completed by what its last
area names:

| Last area | Completed to |
|-----------|--------------|
| `WW` or `WWW` | the world, as written |
| a continent | that continent, then the world |
| a country | its continent, then the world |
| anything else | nothing: the address names a local distribution list |

Continents are named by four letters or by two, as the station asks,
and every address, route and partner address is put into that form
before anything is compared, so `EU` and `EURO` are one area.  A
country names its continent through ISO 3166.

## What routing decides

**A bulletin floods** when it has reached the area it is addressed to,
which is when its address holds ours.  A bulletin to a local
distribution list floods as well, having no area to travel through.
Everything else is directed: personal mail, traffic, and a bulletin
still on its way.

**A flooded bulletin** goes to every partner that takes bulletins and
answers to one of these, the first that answers deciding for that
partner:

1. the message is for a station in the partner's `to_calls`;
2. the message's `@BBS` is the partner's own callsign, whatever SSID its
   BBS answers at (usrv-6so.195), or one of its `at_calls`;
3. the message's address holds where the partner is, and one of the
   partner's `ha_patterns` holds the message's address.

A partner that says nowhere it is counts as being in the world, so a
bulletin for the world reaches it and nothing narrower does.

**A directed message** goes to one partner, found by these rules in
order, the first rule that finds a partner deciding:

1. a partner whose `to_calls` names the station the message is for;
2. a partner whose callsign or `at_calls` is the message's `@BBS`;
3. the partner whose `ha_patterns_personal` route holds the message's
   address most closely; where two hold it equally, the first wins;
4. a partner whose `at_calls` has a `*` entry matching the start of the
   message's `@BBS`; the longest such match wins, and the first wins a
   tie.

With `forward_personal_to_many` a personal message goes to every partner that
ties at the closest route rather than to the first of them.

A bulletin that no partner takes falls to the wildcard rule as well.  A
partner marked `personal_only` is passed over for anything but personal
or traffic.  A message is never queued for a partner whose callsign is
our own.

**A message with no `@BBS`** names no area, so it reaches only the
partners a callsign names: `to_calls`, `at_calls` and the wildcards.  A
personal message with no `@BBS` is looked up first in the user profiles
and then in the White Pages, and routed again with the home BBS found
there.  A reply is such a message: the White Pages know where its
recipient is from the R: lines of the message it answers
([r-lines](r-lines.md)).

The BBS fills that `@BBS` in when the message is sent, as LinBPQ's
`DecodeSendParams` does: SEND and SR to a personal recipient with no
`@` take the local user's home BBS, else the White Pages', and tell the
sender "Address @X added from HomeBBS" or "from WP".  The message then
travels with its home BBS, so every BBS on the way routes it the same
way.  One that nothing here knows a home for is proposed at the
partner's callsign without its SSID, which is what the partner's
`at_calls` name it by.

**An email destination** (`SMTP:user@domain`) goes to no partner: the
ISP gateway takes it.  See [email-address](../../stationd/design/email-address.md).

## Examples

We are `GB7XXX.GBR.EU`.  The partners are `G8BPQ` at `G8BPQ.GBR.EU`
taking `EU`, `DB0FOO` at `DB0FOO.DEU.EU` taking `EU`, and `W1AW` at
`W1AW.CT.USA.NA` taking `WW`.

| Message | Goes to | Because |
|---------|---------|---------|
| bulletin `@EU` | G8BPQ, DB0FOO | its area holds ours, so it floods to the partners in Europe |
| bulletin `@DEU.EU` | DB0FOO | Germany does not hold us, so it is directed by routes |
| bulletin `@WW` | G8BPQ, DB0FOO, W1AW | the world holds every partner |
| personal `@W1AW.CT.USA` | W1AW | its `@BBS` names the partner |
| personal `@VE3XYZ.ON.CAN` | W1AW | only its route, `WW`, holds North America |

## Choosing among equals: HADR

Routing often finds one partner; sometimes it finds several that are
equally good, and unless `forward_personal_to_many` is on it queues the
message for one.  Which one is the history's to say when
`services.bbs.autofwd` is enabled: every forwarding session reports how
it ended, per destination it carried mail for (the BBS the message is
at, or the callsign when it names none), as delivered with its round
trip and the bytes the partner took, or failed; the HADR store keeps
an EWMA of the round trip, the counts of successes and failures and
the bytes per (destination, partner); and where routing must pick one
of several it asks the store for the destination's best partner and
takes it when it is one of those found.  A partner is eligible once it
has two successes and half its attempts succeeded; the score is the
smoothed round trip plus a hundred milliseconds per hop, divided by the
success rate, lowest wins, and more bytes carried breaks a tie.  A
choice stands for `reselect_interval` and is then made again.  Rows
untouched for thirty days are discarded at housekeeping.  `FWDSTAT`
shows the table.

What the store has not seen it cannot choose by, so the first partner
found is the choice until the sessions have taught it otherwise; and
when it is off, routing is exactly what the rules above say.  The hop
count comes from the engine's NET/ROM route table. The session completion
operation returns after its history and hop updates finish. Route lookup
runs asynchronously so the forward task can continue processing commands.

The forward task receives a `Clock` in its `Setup`. Receipt, forwarding,
routing, scheduling and housekeeping use that clock; the mail engine and
stores receive timestamp values. Production wiring supplies the system
clock and tests supply a fixed moment. Timer wakeups use Tokio time and
can be advanced independently in tests.

## Where the behavior comes from

LinBPQ routes this way, and a BBS that routes otherwise misroutes mail
in a network of BBSs that do not.  The rules above were established by
reading LinBPQ and are stated here as rules, so that the code is
written from the rules rather than from the reading.  Three of them are
ours to choose and are chosen differently: a partner that names no
`hierarchical_address` is in the world rather than nowhere, so a bulletin for the
world still reaches it; a partner with no personal routes directs by
its bulletin routes; and a route that names a country names its
continent too, so `USA` and `USA.NA` are one route.

## What makes a partner a BBS

Configuration does: a station is a forwarding partner because
`forward_remote` names it, and `Partners::new` is built from those
blocks alone.  Nothing asks a user record whether a callsign is a BBS.

BPQMail marked it in the user record too, with `F_BBS`, and ubbnode
stored that bit without reading it (usrv-dy2.10.1, usrv-52f).  It is
not coming back.  A partner needs an address, a schedule and routes
before it can be forwarded to, all of which live in its
`forward_remote` block; a bit in a user record says a station is a BBS
without saying how to reach it, so it could never be the answer on its
own, and as a second answer it could only disagree with the first.
