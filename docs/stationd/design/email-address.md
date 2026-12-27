# Email addresses

A message's destination is either a station address, the TO and @ of
packet mail, or an Internet email address.  `message::Destination` says
which, and `email::Address` is the email address.

## Why a type of its own

Callsigns, bulletin categories and BBS hierarchies are written in upper
case and compared without regard to case, so `message::Recipient` and
`message::At` convert their text to upper case.  An email address cannot
be treated that way: RFC 5321 (2.4) makes the local part
case-sensitive, and only the domain is compared in any case.  Kept in a
`Recipient` or an `At`, `user@example.com` would be handed to SMTP as
`USER@EXAMPLE.COM`.

`email::Address` keeps the local part and the domain as they were
written.  Two addresses are equal when their local parts are equal and
their domains are equal in any case.  Neither part can have white
space, a control character or an octet outside ASCII in it.

## How one is written

As in LinBPQ, an email destination is written `SMTP:user@domain`
(`BBSUtilities.c` 5683-5694, 5856-5867).  `SP SMTP:John.Doe@Example.com`
at the BBS, or `SMTP:John.Doe@Example.com` in the webmail To field,
is an email destination.  A bare `user@domain` is LinBPQ's TO@BBS:
TO `USER` at BBS `DOMAIN`.

A BBS with no ISP gateway refuses an email destination at SEND and in
webmail compose, because the message could never leave.  LinBPQ also
refuses it at SEND (5696-5700).

## Where one goes

LinBPQ stores an email destination with an empty TO and the address in
the @ field (`via`).  Its forward scan holds any message with no TO
instead of proposing it (`BBSUtilities.c` 6856-6865), so an email
message leaves only through the ISP gateway, which sends `RCPT TO:
<via>` (`MailTCP.c` 3070).

messagesd does the same.  Routing puts a message with an email destination
in the gateway's queue and in no partner's, so it is never proposed in FA,
FB or FC and never written in a B2 or ABTP header, which hold only station
addresses.

The gateway also sends packet mail for one BBS name, the one that
`isp.remote_email` gives.  With `remote_email "ampr.org"`, a message to
`VK2DOT @ AMPR.ORG` goes to `vk2dot@ampr.org`.  `messagesd` is given that
name with the rest of its configuration, and its routing decides which
messages are for the gateway
([mail-routing](../../messagesd/design/mail-routing.md)).

The gateway decides nothing about where a message goes.  At each poll it
lists its queue, reads each message in it and sends it, and
`resolve_outbound_email` only writes the address: an email destination as
it was written, and packet mail as the addressee at the name in
`isp.remote_email`, in lower case.  Packet mail in the queue may name no BBS,
because routing found the name in the addressee's home BBS.

## What the ISP gateway does when a transfer fails

A message leaves the send queue when the ISP's SMTP server has accepted
it.  If the server refuses the login, the sender, the recipient or the
message, or the connection drops first, the gateway logs the reason and
keeps the message queued, and it tries again at the next poll.  It does
the same with a message whose body or attachments it cannot read from
the store, so mail never goes out with a part missing.  A personal
message still queued when its lifetime ends is reported to its sender as
undelivered by housekeeping, as it is for any other partner.

The server has accepted the message when it answers the end of the message
with 250.  Nothing that fails afterwards sends the message again.  If the
server closes the connection before it reads `QUIT`, the message has still
been sent.  If messagesd does not record that the message was sent, the
gateway remembers the message and at each later poll asks messagesd to
record it, without sending it.  The gateway keeps this only in memory, so
a message is sent twice if stationd stops before messagesd has recorded
it.

A server can also stop answering without closing the connection, for
example when a router between it and the station has forgotten the
connection.  The gateway gives a server up when it has waited ten minutes
for the next line of a reply, for the TLS handshake, or for the server to
take the next 64 KiB of a message.  It logs that the server gave no answer
and goes on as it does after a connection that dropped, so it connects
again for the next message or at the next poll.  Ten minutes is the longest of the waits that RFC
5321 section 4.5.3.2 recommends to an SMTP client, the one for the reply
to the end of a message.  A client that stops waiting too early there
sends the message a second time.  RFC 1939 gives a POP3 client no time, so
the gateway uses the same one.

Mail fetched by POP3 is stored one message at a time, with a copy for
each addressee here, and a message is deleted from the server only once
every copy is in the store.  A copy that the mail filters reject, or that
the store already holds, counts as stored, since fetching it again would
change nothing.  When the store fails for any copy, the message stays on
the server for the next poll, and the store then recognizes the copies it
already holds.  A message whose From gives no email address also stays
there, and each poll logs a warning about it, because the store has no way
to hold a message without a sender and a deleted message would be lost.

The store recognizes a message it already holds by its BID, which is
`ISP_` and a hash of the `Message-ID`, the date, the sender, the
recipient, the subject, the body and the attachments.  The recipient is
the address that the copy is for, so the copies of one email have
different BIDs.  Two emails that differ in any of these are two messages,
so neither is taken for a copy of the other and deleted unread.

## Whom a fetched email is for

The gateway polls one mailbox, and everything in it was sent to this
station.  Each address in To and Cc that is one of the station's gets a
copy of the message.  An address is the station's when its domain is
`isp.my_domain`, in any case.  A Gmail account has no domain of its own,
so with `isp.gmail_mode` an address is the station's when it is the
account's with a `+` and an addressee added to the local part, as
`station+n7lem@gmail.com` is for the account `station@gmail.com`.  The
account is `isp.account_name`, the name with which the gateway logs in to
the POP3 server.  Its local part and its domain are compared without
regard to case, and when it is written without a domain, only the local
part is.  Other people's addresses may have a `+` too, and an email that
also went to `bob+lists@example.com` gives no copy for LISTS.

A station that two addresses name gets one copy.  One email gives at most
100 copies (`internet_utils::MOST_COPIES`), as many as the SMTP server
stores of one message, because each copy has a body and attachments of its
own in the store.  When an email has more addressees here, the first 100
get it, and the gateway logs how many addresses it left out.

A message can also reach the mailbox without naming anyone here.  One sent
by Bcc often says `To: undisclosed-recipients:;`, or gives only the
addresses of other people, and an address in the station's domain may have
a local part that cannot be an addressee, which the gateway logs.  When no
address gives a copy, the message is stored once, as personal mail for
SYSOP, because the copy on the server is the only one and deleting it
unread would lose it.

## The store and the list

An email destination is stored in the `to_call` and `at_bbs` columns as
LinBPQ lays it out: `to_call` is empty and `at_bbs` holds the address.
`Destination::columns` is that mapping, and the listings that show
LinBPQ's TO and @ columns, the mail filters and the housekeeping
lifetimes all use it.

A row with an address in either `at_bbs` or `to_call` is read as an
email destination.  Some rows hold an address that was converted to
upper case before it was stored.  Its original case is lost, so it is
read as it was stored.

## The sender

A message's sender, `message::Originator`, is likewise either a station
or an email address.  A Winlink B2 message from the Internet names its
sender `From: SMTP:user@domain` (`lzhuf32.c` 1030-1043).  LinBPQ keeps
`SMTP:` as the sender and the address as written in `emailfrom`, and
sends a reply to `SMTP:` and that address (`BBSUtilities.c` 5169-5173).
An email that the ISP gateway fetches has the address in its From as its
sender.

Such a sender is read as an email address that keeps its case, and
messagesd stores it as `SMTP:user@domain` in `from_call`.  A reply to it
is an email destination.  In a B2 `From:`, the forwarding library
`urf-forward` writes the address back, as LinBPQ does (`FBBRoutines.c`
1780-1781).  The From field of an FA or FB proposal holds only six
characters, so there it writes `SMTP:` alone.

## The SMTP server

stationd's SMTP server reads a `RCPT TO` address as LinBPQ's does
(`MailTCP.c` 1983-1996, 2036-2047).  An email destination is written
`smtp/user@domain`, a form that an SMTP client can send.  (LinBPQ also
reads `smtp:`, which RFC 5321 does not allow in a path.)  It is refused
with 550 when the station runs no ISP gateway.

Any other `user@domain` is TO `USER` at BBS `DOMAIN`, routed as packet
mail.  The exception is a domain whose first label is this node's
callsign, with any SSID or none.  It names this BBS, so the @ is dropped
and the message stays here: `vk2dot@n7lem`, `vk2dot@n7lem-1` and
`vk2dot@n7lem.ampr.org` are all VK2DOT here at N7LEM.

The word in an address of this station, a callsign or a category, may hold
octets that RFC 5321 does not allow before the `@`.  The Internet's servers
and the gateway write each of those, and `%`, as `%` and two hexadecimal
digits: mail to `M\xDCLLER` is mail to `m%DCller@n7lem`.  The SMTP server
and the gateway read that back, so a reply reaches the same addressee.  A
`%` without two hexadecimal digits after it makes the address no addressee.

A message that the SMTP server accepts is a `Delivery`, whose
destination is the same `Destination` that a header holds.  The subject
and the body are stored as the octets the client sent, once the body's
base64 or quoted-printable is undone, and an encoded word in the subject
stays one.  Only a body in HTML is converted, to plain text in UTF-8.  A line may be up to 1 MiB long, which is far more than the 1000
octets of RFC 5321, because mail programs that put a paragraph on one
line do pass that limit.  A longer line ends the connection.

A client that did not hear the answer to its message sends the message
again.  So that the second copy is not stored beside the first, the BID
of a message that has a `Message-ID` is made from that, the sender and
the recipient, and the copy is answered 250 and dropped.  A message with
no `Message-ID` gets a BID from the time it arrived in place of that,
because the same text sent twice may be meant as two messages.  Either way
the BID is `SMTP` and eight characters of a hash, since a LinBPQ partner
refuses a proposal whose BID is longer than twelve characters.  A client
that names one recipient twice in a transaction has one copy stored for
that recipient.  `internet_utils::bid::of` makes the BID, and makes it in
the same way for an article posted to `nntp`, with `NNTP` in place of
`SMTP` and the newsgroup's category as the recipient.

Each recipient's copy is stored on its own, and 250 means that every one
of them was stored.  If any was not, the answer is 451, and the client
sends the message again.  The recipients who already have it get no
second copy when it has a `Message-ID`.  When it has none they do, and a
second copy is better than a message that one recipient never gets.

One message may have 100 recipients, the least that RFC 5321 (4.5.3.1.8)
allows a server to take.  A further `RCPT TO` is answered 452, and the
client sends the message to the remaining recipients in a transaction of
its own.  `nntp` has the same limit (`internet_utils::MOST_COPIES`), because
an article is stored once for each newsgroup of this BBS that it names.  An
article that names more than 100 of them is answered 441 and is not stored
in any.

A message may have 64 MiB, the largest that `messagesd` takes
([messages](../../messagesd/design/messages.md), "The size of a message"),
and the answer to `EHLO` gives this limit as `SIZE` (RFC 1870).  The server
counts the octets as the client sends them, so an attachment in base64
counts as a third more than its file.  A `MAIL FROM` that announces a
larger message is answered 552.  Once the lines of a message pass the
limit, the server keeps none of them, reads on to the final `.` and answers
552.  This is a permanent failure, so the client does not send the message
again.  `messagesd` can still find a message too large that the server took,
because HTML in another character set may grow when it is converted to
UTF-8, and that is answered 552 too.

## A stored message as an email

`imap`, `pop3`, `nntp`, `ftp` and `sftp` give a stored message as the text
of an email.  `internet_utils::rfc822` makes that text from the message's
header, its body and its attachments, and everything a server says about
the message comes from the same text: its size, its header, its parts, and
the structure that IMAP describes.  NNTP writes some header fields of its
own (`Newsgroups` and `Lines`) and takes the rest from there.  Its header is
therefore not the one an email has, so `nntp` gives its own fields to
`rfc822::size_with_fields` for the size of an article.  `rfc822::size` calls
the same function with the fields of an email.

A message with no attachment is its header fields, a blank line and its
body.  A message with attachments is `multipart/mixed`, with the body as
the first part and each file after it in base64, under the name and the
content type it was stored with.  A client that fetches a message and then
deletes it therefore has the files too.

A client may ask for a message in pieces, or ask for its size first and
for the text later, so the text must be the same each time.  The boundary
between the parts is for this reason made from the message's number and
the node's callsign, as its `Message-ID` is, where `mail-builder` would
make one from the clock.  The ISP gateway sends a message once, and leaves
the boundary to `mail-builder`.

A content type comes from whoever sent the file, and may be no type at
all.  Such a file is given as `application/octet-stream`, and so is one
whose type is `message` or `multipart`, because RFC 2046 does not allow
base64 for these.

Text that is ASCII or UTF-8 is declared as that, and any other text as the
character set that `services.bbs.charset` names, with its octets unchanged
([octets](../../design/octets.md)).  A subject in that character set is
written as encoded words (RFC 2047), and the name of a file as RFC 2231 has
it.  `imap` searches the text as those character sets decode it, so that a
word matches in whichever of them it was written.  The ISP gateway writes
the text, a subject and the name of a file in the same way.

The length of a file in base64 follows from its size, which is in the
message's header.  `rfc822::size` uses this to give the size of the text
without the files themselves, so that a list of a mailbox with its sizes
reads each body but no attachment.

The body does have to be read.  Its stored length is not the length that is
sent: the header declares a character set only for a body that is not
ASCII, and IMAP and POP3 end each line with CR LF.  `ftp` and `sftp` therefore read the body of every
message in a directory that a client lists, as `pop3` does at a login, and
the size in the listing is the number of octets that reading the file
gives.  A message that is gone by the time its body is read is left out of
the listing.

`nntp` reads the body of each article in the range of an `OVER`, `XOVER`,
`HDR` or `XHDR`, for the same reason.  The size and the number of lines that
it gives are those of the article as `ARTICLE` sends it, without the dots
that are doubled for the transfer, and `rfc822::lines` counts the lines of a
file from its size.  A range has at most the 10,000 articles that
`messagesd` lists of a group at once (`LIST_LIMIT`).  A client that opens a
group asks for its overview, so this is a common request, but it reads no
attachment.
