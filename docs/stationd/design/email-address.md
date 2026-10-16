# Email addresses

A message's destination is either a station address, the TO and @
of packet mail, or an internet email address.  `message::Destination`
says which, and `email::Address` is the email address.

## Why a type of its own

A callsign, a bulletin category and a BBS hierarchy are written in
upper case and compared in any case, so `message::Recipient` and
`message::At` upper-case their text.  An email address is not one of
those: RFC 5321 (2.4) leaves the local part case-sensitive, and only
the domain is compared in any case.  When an email address was kept
in a `Recipient` or an `At`, the ISP gateway handed SMTP
`USER@EXAMPLE.COM` for `user@example.com` (usrv-6so.187.121).

`email::Address` keeps the local part and the domain as they were
written.  Two addresses are equal when their local parts are equal and
their domains are equal in any case.

## How one is written

As in LinBPQ, an email destination is written `SMTP:user@domain`
(`BBSUtilities.c` 5683-5694, 5856-5867).  `SP SMTP:John.Doe@Example.com`
at the BBS, or `SMTP:John.Doe@Example.com` in the webmail To field,
is an email destination.  A bare `user@domain` is LinBPQ's TO@BBS:
TO `USER` at BBS `DOMAIN`.

A BBS with no ISP gateway refuses an email destination at SEND and in
webmail compose, as LinBPQ does at SEND (5696-5700): the message could
never leave.

## Where one goes

LinBPQ stores an email destination with TO empty and the address in
the @ field (`via`), and its forward scan holds any message with no TO
rather than propose it (`BBSUtilities.c` 6856-6865).  An email message leaves only
through the ISP gateway, which sends `RCPT TO: <via>` (`MailTCP.c`
3070).

ubbnode does the same.  `Routes::for_message` gives an email destination
no partner, so it is never proposed in FA, FB or FC and never written
in a B2 or ABTP header; those stay station addresses.  The ISP gateway
takes it, and `resolve_outbound_email`
hands SMTP the address as it was written.

## The store and the list

The store keeps its `to_call` and `at_bbs` columns.  An email
destination is written as LinBPQ lays it out: `to_call` empty and the
address in `at_bbs`.  `Destination::columns` is that mapping, and the
listings that show LinBPQ's TO and @ columns, the mail filters and the
housekeeping lifetimes use the same one.

A row whose `at_bbs` or `to_call` holds an address reads as an email
destination.  That also reads the rows written before this type, which
kept the address upper-cased in `to_call` or `at_bbs`; their case is
lost, and they read as it was stored.  No migration is needed.

## The sender

A message's sender, `message::Originator`, has the same choice: a
station, or an email address.  A Winlink B2 message from the internet
names its sender `From: SMTP:user@domain` (`lzhuf32.c` 1030-1043);
LinBPQ keeps `SMTP:` as the sender and the address as written in
`emailfrom`, and a reply goes to `SMTP:` and that address
(`BBSUtilities.c` 5169-5173).  ubbnode reads such a sender as an email
address that keeps its case, stores it as `SMTP:user@domain` in
`from_call`, and a reply to it is an email destination.  It writes the
address back in a B2 `From:`, as LinBPQ does (`FBBRoutines.c`
1780-1781), and `SMTP:` alone in an FA or FB proposal's From field,
which holds six characters.

## The SMTP server

stationd's SMTP server reads a `RCPT TO` address as LinBPQ's does
(`MailTCP.c` 1983-1996, 2036-2047), not as its bead
(usrv-6so.187.125) first put it, which had every address outside this
BBS's domain be an email destination.  `smtp/user@domain`, the form an
SMTP client can send (LinBPQ also reads `smtp:`, which RFC 5321 does
not allow in a path), is an email destination; it is refused with 550
when the station runs no ISP gateway.  Any other `user@domain` is TO
`USER` at BBS `DOMAIN`, routed as packet mail, except that a domain
whose first label is this node's callsign names this BBS, so the @ is
dropped and the message stays here: `vk2dot@n7lem` and
`vk2dot@n7lem.ampr.org` are both VK2DOT here at N7LEM.  A message the
SMTP server takes is a `Delivery`, whose destination is the same
`Destination` a header holds.
