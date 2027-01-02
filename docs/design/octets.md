# Text from the air is octets

**Status: approved on 2026-12-27.  Steps 1, 3, 4, 5 and 6 of the order
below are built.**

## The problem

Nothing in amateur packet radio says that text is UTF-8.  AX.25, NET/ROM
and ROSE carry octets.  FBB forwarding, the B2 container, CONVERS and a
terminal session carry lines of octets, and the stations that write them
use whatever their operators' computers use: ASCII for the most part,
and code page 437, code page 850, ISO 8859-1, KOI8-R or UTF-8 where a
language needs more.  A message says nothing about which.

The programs here hold much of that text in Rust's `String`, which can
hold only UTF-8.  So wherever text arrives that is not UTF-8, a program
has had to choose between two wrong things.  Most places convert with
`String::from_utf8_lossy`, which puts U+FFFD where an octet did not fit:
the station then stores, shows and forwards text that nobody sent, and
the next BBS receives three octets (`EF BF BD`) where the sender wrote
one.  A few places refuse the input, as the FBB proposal has done since
urf-knn.68.331, and so turn away mail that every other BBS takes.

The owner's decision of 2026-12-26 (urf-knn.68.350, urf-knn.68.372) is
that neither is right: what a station sent is stored and passed on as
the octets that were sent, and Rust's strings are no reason to restrict
what the station accepts.

## The rule

Text that a station, a partner or a caller sent is a sequence of octets.
The station keeps it as it arrived and gives it back, or passes it on,
octet for octet.  A character set comes into it only at an edge whose
own standard requires one, and then only for what goes out through that
edge; what is stored does not change.

A value is a `String` only when the standard that defines it says its
characters are ASCII or UTF-8, or when the text is the station's own:

- a callsign, an SSID, a NET/ROM alias and a ROSE address, which the
  protocols define over ASCII and which fold to uppercase;
- an e-mail address, which RFC 5321 defines over ASCII;
- the configuration, the logs' own words and everything else that the
  station's programs write themselves.

Everything else that came from outside is octets.  The `bstr` crate has
the types for it: `BString` and `&BStr` are a `Vec<u8>` and a `[u8]`
that are conventionally text, with the string operations (lines, words,
trimming, searching, case folding of ASCII) that `String` has, and a
`Debug` form that writes an octet that is not UTF-8 as `\xNN`, which is
what a log line wants.  `bstr` is already in the dependency graph.

## What changes

### Mail's types (`urf-mail`)

A message's body is already octets (`Bytes`, and a BLOB in the store),
and so is the content of an attachment.  What changes is the text beside
them:

- `message::Subject` holds one line of octets.  "One line" keeps its
  meaning: a space stands in place of CR, LF and each other ASCII control
  character, which `urf_mail::octets::one_line` puts there.
- The words of an address, `message::Sender`, `Recipient`, `At` and
  `Bid`, hold a word of octets: not empty, no white space, no control
  character.  `urf_mail::octets::word` reads all four.  The ASCII letters
  of the first three fold to uppercase, and those of a BID do not, as
  now; an octet above 0x7F is kept as it is and compared as it is.  A
  word that is a callsign is still parsed as one where the code asks for
  a callsign.
  White space and control characters are the ASCII ones only: space, the
  octets below it, and DEL.  An octet above 0x7F is part of the text,
  because what character it stands for depends on a character set that
  nobody has named.  A no-break space (`A0` in ISO 8859-1, `C2 A0` in
  UTF-8) or a NEL (`85`, or `C2 85`) therefore does not end a word, and
  a control character of the C1 set is not blanked from a line.
- `attachment::Name` holds the name's octets as one line, by the same
  rule as a subject.
- A White Pages line's name and QTH, which are learned from messages,
  are one line of octets each, and its postal code is octets too.

### The message store

Only a message's body and the data of an attached file are BLOB columns.
The columns that hold the values above (`from_call`, `to_call`, `at_bbs`,
`bid`, `subject`, an attachment's `name`, the traffic steps' `line`, and
the names of areas and of the destinations in the forwarding history,
which are made from the words of an address) are TEXT columns, and so are
userd's columns for a name, a QTH, a postal code, a home BBS and a
hierarchical address.  They hold the octets as they were sent, and SQLite
compares them as text.  SQLite does not check that the text it is given is
UTF-8, and `urf_store::Octets` passes a value to a TEXT column and reads
it back without checking either.  A BLOB in such a column is an error when
the row is read.

The folding of ASCII letters in the words of an address is done when the
value is parsed, so the message store needs no collation for them.  A
store of an earlier schema version is refused when it is opened, and is
not converted.

### Areas

An area's name is made from the words of an address
(`docs/design/message-areas.md`), so an area's level is a word of octets
too.  The name of an area that somebody asks for may nevertheless hold
spaces inside a level (`/N7LEM/TO DO`), so that a request to make that
area is refused with the reason that no user can make it and not as text
that names no area.  Three protocols need an area's name in a form of their own: an
NNTP newsgroup, an IMAP mailbox, and a path over FTP or SFTP.  Each
writes an octet of a level that is outside its own alphabet as `%XX`,
and reads `%XX` back, so the mapping is exact in both directions and
only the edge knows about it.

### The interfaces between the programs

A protobuf `string` must be UTF-8, and the library refuses a message in
which one is not, so a field that carries station text cannot be a
`string`.  In the messages interface the fields for a sender, a recipient,
an at-BBS, a BID, a subject, an attachment's name, an area's name, a
destination of the forwarding history and the line of a traffic step are
`bytes`; in the chat interface the text of a message, a name, a QTH and a
topic; in the user interface the name, the QTH, the postal code, the home
BBS, the hierarchical address and the line that is shown to a session, as
the notice of new mail is; in the APRS interface the text of a message, the
name of an object, and the last comment and the status of a station.  Fields for callsigns, addresses, areas' kinds and
the like stay strings.  (`api/messages`, `api/chat`, `api/user` and
`api/aprs` have the definitions.)

### What is read from a partner or a caller

- **FBB.**  A proposal's fields and a B2 container's header lines are
  read as octets, with no check for U+FFFD and no conversion.  A proposal
  is refused for what
  FBB's own grammar refuses: a field that is missing, empty or too long.
- **DIDADIT.**  The `FILENAME` of an INFO block is octets, up to the CR
  that ends the record.  A forwarded message's file is named by the
  octets of its BID, and a file that a caller uploads becomes a message
  whose subject is the file's name.  The other records are numbers and
  digests, which are ASCII, and one that is not is refused.  The text of
  an ERR block is octets too.  A log line shows it with bstr's Debug, and
  a caller whose upload or download it ended is sent it as it came.
- **The mail payload over ABTP.**  ABTP is the transport and does not
  look at what it carries.  The mail envelope it carries is ours: a JSON
  header, then the body and each file by the lengths the header gives
  (urf-knn.68.290).  A JSON string is UTF-8, so this is the one place
  where text is converted: a field of the header with an octet that is
  not UTF-8 goes with U+FFFD in its place.  The owner accepted that for
  this envelope on 2026-12-26.  The BID is the exception, because it is
  compared: it goes with one character for each octet, and reads back as
  the octets it was ([abtp-wiring](../forward/design/abtp-wiring.md)).
  The body and the files are octets and go as they are.
- **A terminal line.**  A line that a caller types is octets from the
  line discipline to the command that reads it.  A command's name and
  its keywords are ASCII, and so are the names of a macro and of its
  parameters; its arguments are octets (the text of a subject, a chat
  line, a name).  What separates them is ASCII white space.  The line
  that gives a message's subject, typed or sent by a partner as text,
  and a line of chat are kept whole, with the spaces around them.  An
  answer that quotes what was typed quotes the octets.  A listing cuts
  and pads its columns by the width of the text on the screen, and an
  octet that is not UTF-8 is one column wide.  `urf-term`'s `Charset`
  stays: it says how many octets one erase removes from the line, which
  is a matter of the caller's terminal, not of what is stored.
- **CONVERS and chat.**  A line of a conference is octets from the link
  or the user to every listener.
- **APRS.**  The text of a message and of a status report, a comment, a
  query, the fields of telemetry and a packet in a user's own format are
  octets, and the white space around them is part of them.  The
  addressee and the number of a message and the name of an object are
  ASCII by the specification.
- **SMTP, NNTP.**  A command line is ASCII by its RFC.  A message's
  header and body are read as octets; a header field's value is kept as
  it was written, an encoded word (RFC 2047) included, and is not
  decoded when stored.

### What is written at an edge that needs a character set

Where the far side is a station (the BBS's listings and reads over the
air, forwarding, CONVERS), nothing is converted: the octets go out as
they are stored.

The Internet's formats need a label.  The station does not know the
character set, so it says what it knows:

- Text that is all ASCII is `us-ascii`.  Text that is valid UTF-8 is
  labeled `utf-8`.
- Any other text is labeled with the station's configured character set
  for mail from the air, `services.bbs.charset` (called `mail.charset`
  below), whose default is `iso-8859-1`: every octet is a character in
  it, so no client refuses the text, and an operator in a region that
  uses another one names that instead.  The octets themselves are sent
  unchanged with `Content-Transfer-Encoding: 8bit`.  The ISP gateway can
  do that only when the provider's server offers 8BITMIME (RFC 6152) and
  no line is longer than SMTP allows, and otherwise sends the same octets
  as quoted-printable or base64.  A header field with such text is
  written as an RFC 2047 encoded word in the same character set.
- The web pages are UTF-8, and so are the lists of APRS stations that webd
  serves as plain text, so webd decodes text for display by the same
  three steps (ASCII, valid UTF-8, else `mail.charset`).  What a form
  sends back is UTF-8 and is stored as those octets.
- The terminal over a WebSocket sends binary frames, so that a session's
  octets reach the page's terminal as they are; the page decodes them
  as the caller's terminal setting says.
- A log line writes text with `bstr`'s `Debug`, so an octet that is not
  UTF-8 shows as `\xNN` and the line is still UTF-8.

`mail.charset` is the one new configuration key.  It changes only how
text is labeled and shown at these edges; it never changes what is
stored or forwarded.

## What does not change

Callsigns, SSIDs, aliases and ROSE addresses, which fold to uppercase
ASCII as now.  E-mail addresses.  The configuration.  The command lines
of the emulators (kissemud's TNC2 and host mode), which are commands and
not text.  A line that is typed in the TNC2's converse mode is text, and
is sent as the octets typed.

## The order of the work

Each step is one batch with its own tests, and each leaves the station
working:

1. `urf-mail`'s types, the message store's columns, the messages
   interface's fields, and the FBB and B2 readers.  After it a message
   forwarded in and out again is octet for octet what arrived, which is
   the property the first test states.
2. The mail payload over ABTP, with files (urf-knn.68.290).
3. ubbnode: the command line's arguments, the BBS's listings and reads.
4. The Internet's servers and the ISP gateway: labels, encoded words,
   areas' names as `%XX`.
5. webd: display, forms, the terminal's binary frames.
6. Chat, CONVERS, userd's names and QTHs, the lines shown to a session,
   and their interfaces.

## Examples

A partner proposes a bulletin whose subject is `Tr\xE8s bien` in
ISO 8859-1 (the octet `E8` is "è").  The store
holds `Tr\xE8s bien`; a caller who lists bulletins over the air is sent
those nine octets; the next BBS is proposed the same subject; an IMAP
client is sent `Subject: =?iso-8859-1?Q?Tr=E8s_bien?=`; and the web page
shows "Très bien".

A user of the web page writes a subject with "é".  The form sends UTF-8,
the store holds `C3 A9`, and every edge above labels it `utf-8` or sends
it as it is.

## Left for the owner

- `mail.charset` and its default.  The alternative with no key is the
  label `unknown-8bit` (RFC 1428), which is the honest one and which
  many mail clients show badly.
- Areas: `%XX` at the three edges as written above, or an area's name
  restricted to ASCII with a message that has no such area refused at
  delivery, as a sender with a `/` now is (urf-knn.68.96).
- Whether step 6 belongs to this work or waits.
