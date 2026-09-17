# Mail routing

usrv-e5w.6.  Which partners a message is forwarded to is decided by
`mail::routing`, as a port of LinBPQ's `MatchMessagetoBBSList`
(`MailRouting.c` 933-1738).  Before it, hierarchical addresses were
matched as suffixes, every bulletin flooded to every partner whose
patterns matched, and a partner's own hierarchical address (`bbsha`)
was read by nobody.  This document says what LinBPQ does, what usrv
does, and where the two differ on purpose.

## The hierarchical address

A message's `@BBS` is a hierarchical address: `VK2DOT.NSW.AUS.OC`, most
specific first.  LinBPQ works in elements from the top down with `WW`
implied above them all, so that address is `WW, OC, AUS, NSW, VK2DOT`,
and so is every partner's route and every partner's own address.  One
address is *within* another when the shorter is a prefix of the longer
from `WW` down, which is the same relation usrv's suffix matching
expresses upside down.  usrv keeps the elements top-down, `WW` first, so
that the comparisons read as LinBPQ's do.

An address that names no continent is completed before it is matched
(`MailRouting.c` 1183-1313), by its last element:

| Last element | What it means | Completed to |
|--------------|---------------|--------------|
| `WW` or `WWW` | the world | as it is |
| a continent (`EU`, `EURO`, …) | a continent | `….WW` |
| a country (`AUS`, `GBR`, …) | a country | `….<continent>.WW` |
| anything else | a local distribution list | as it is, and a bulletin so addressed floods |

The continent table is LinBPQ's twenty entries, each with a four-letter
code and a two-letter one (`EURO`/`EU`, `NOAM`/`NA`, `AUNZ`/`OC` and so
on), and the country table its ISO three-letter codes, each naming its
continent.  Which form a completed address uses is the operator's
`four_char_cont`, and the continent element of every address, route and
partner address is put into that form before anything is compared, so
`EU` and `EURO` never fail to match each other.

The element before the first `.` is the message's `@BBS` proper (LinBPQ
calls it `ATBBS`) and is what an `at_calls` entry or a partner's
callsign is compared against.

## Flooding or directing

A bulletin floods once it has reached its own area, and is directed
until then (`MailRouting.c` 1316-1336, 1478).  It has reached its area
when every element of its address equals ours at the same place, from
`WW` down: the address is `WW.EU`, ours is `WW.EU.GBR.#23`, so a
bulletin to `EU` has arrived and goes to everyone in it.  A bulletin to
`WW.EU.DEU` has not, and is routed like a personal message until it
reaches a station in Germany.  A bulletin whose address is a local
distribution list floods at once, and one with no `@BBS` at all has no
area to be in: it goes only where a `to_calls` or an `at_calls` entry
says, or where the wildcarded `at_calls` do.

Our own address is the operator's (`services.mail.bbsha`); a station
that names none is in the world and nowhere narrower, so a bulletin for
`WW` has arrived and everything narrower is directed.

## Who gets a flooded bulletin

Every partner is considered once, in the order the operator wrote them,
and all that match are sent to (`MailRouting.c` 1637-1690):

1. a partner marked `personal_only` is skipped;
2. the message's `to` in the partner's `to_calls` sends it there;
3. the message's `@BBS` equal to the partner's callsign, or in its
   `at_calls`, sends it there;
4. otherwise the partner's own address and routes decide: the message's
   address must be within the partner's `bbsha` (`WW.EU` reaches a
   partner at `WW.EU.GBR.#23`, `WW.EU.DEU` does not), and one of the
   partner's `ha_patterns` must be within the message's address.  A
   partner that names no `bbsha` is in the world and nowhere narrower,
   so it is flooded to for `WW` and for nothing else, where LinBPQ
   floods to such a partner never (`CheckBBSHElementsFlood`,
   1780-1839).

A bulletin no partner takes falls back to the wildcarded `at_calls`,
below.

## Who gets a directed message

The passes are ordered, and the first that matches decides
(`MailRouting.c` 1478-1590):

1. `to_calls`, skipping `personal_only` partners for anything but a
   personal or NTS message;
2. the `@BBS` equal to the partner's callsign, or in its `at_calls`;
3. the partner whose `ha_patterns_personal` route is within the
   message's address and matches most deeply; the first partner wins a
   tie.  A partner's `bbsha` says nothing here;
4. the wildcarded `at_calls`: an entry with a `*` matches by the text
   before it, the longest such prefix wins, and the first partner wins a
   tie.

With `send_p_to_multiple` a personal message goes to every partner at
the best depth rather than the first (`MailRouting.c` 1447-1475).

A message is never queued for ourselves, nor back to the partner it
arrived from, and queueing the same partner twice does nothing
(`CheckAndSend`, 828-845).

## Matching

Elements are compared exactly, after being upper-cased; `.` separates
them and nothing else does.  A `*` in an `at_calls` entry is a prefix
wildcard: everything from the `*` on is ignored and the text before it
must match the start of the `@BBS`.  There is no `?`.

## What usrv does differently

Three differences are on purpose.  A partner that names no `bbsha` is
taken to be in the world, so a bulletin for the whole world still
reaches it; the same holds for our own address, so a station that names
none floods what is addressed to `WW` and directs everything narrower.
A partner that names no `ha_patterns_personal` directs by its
`ha_patterns`, where LinBPQ reads only the personal ones.  And a route
that names a country names its continent too, so `USA` and `USA.NA` are
one route, where LinBPQ completes a message's address but not a
route's.

Two of LinBPQ's limits are not copied: its twenty elements and
forty-one characters per address are a fixed array, and usrv's are
whatever the message says; and its `HADDROffet` (`"HA,N"`) is
parsed and read by nobody, so usrv does not have it.  LinBPQ's
`ampr.org` test reads before the start of a short `@BBS`
(`MailRouting.c` 1022); usrv compares the whole element.
