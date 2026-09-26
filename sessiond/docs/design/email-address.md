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

## Where one goes

LinBPQ stores an email destination with TO empty and the address in
the @ field (`via`), and its forward scan holds any message with no TO
rather than propose it (`BBSUtilities.c` 6856-6865).  An email message leaves only
through the ISP gateway, which sends `RCPT TO: <via>` (`MailTCP.c`
3070).

usrv does the same.  `Routes::for_message` gives an email destination
no partner, so it is never proposed in FA, FB or FC, never written in
a B2 or ABTP header, and never reaches a `Delivery`; those stay
station addresses.  The ISP gateway takes it, and `resolve_outbound_email`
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

## Out of scope

An inbound B2 message from an `SMTP:` sender (usrv-6so.187.124) and
the SMTP server's recipients (usrv-6so.187.125) still name stations.
