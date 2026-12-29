# ARNGLL Security

The ARNGLL specification (`n6drc-arngll.md`, "Security Suite") lets a
frame prove who sent it, and optionally hide what it says, using AES in
OCB mode and a frame counter.  This document summarizes what the
specification says and describes how packetd implements it.

## What the specification says

A secured frame has the `S` bit of the FCF's second byte set, a security
header after the addresses, and a message integrity code (MIC) before
the FCS:

| Field     | Octets      |
|-----------|-------------|
| `FCF`     | 2           |
| `NETID`   | 0/2         |
| `DSTADDR` | 2/4/6/8     |
| `SRCADDR` | 2/4/6/8     |
| `RLYADDR` | 0/2/4/6/8   |
| `SECINFO` | 5/6         |
| `PAYLOAD` | n           |
| `MIC`     | 4/8/12/16   |
| `FCS`     | 2           |

`SECINFO` consists of the security control field `SCF`, the 32-bit frame
counter `FCNT`, and, when the key is named by index, `KID`.  The fields
of `SCF`, most significant bit first, are:

- `E`, which says that the payload is encrypted.
- `MICLN`, two bits, which says whether the MIC is 4, 8, 12 or 16
  octets.
- `KIM`, two bits.  With 0, the key is the one that two stations share,
  and their addresses identify it.  With 1, the key is number `KID` of a
  set.
- Three reserved bits.

Multi-octet fields are big-endian, as `NETID` is.

AES-OCB (RFC 7253) takes a key, a nonce, associated data *a* and
plaintext *m*, and gives ciphertext and a tag.  The MIC is the tag cut
to `MICLN` (see below for how packetd reads that).  The nonce is 13
octets: `FULL_SRCADDR` (the source address padded with zeros to 8
octets), `SCF`, and `FCNT`.  When a frame is only authenticated (`E`
clear), *a* is `FCF || NETID || DSTADDR || SRCADDR || SCF || PAYLOAD`
and *m* is empty.  When it is encrypted, *a* stops before `PAYLOAD` and
*m* is `PAYLOAD`, which the frame then carries in encrypted form.  *a*
does not include `RLYADDR`, `FCNT` or `KID`, although the counter is in
the nonce.

With `KIM` 0, the key is the one shared by `SRCADDR` and `DSTADDR`.  For a
frame that goes through a relay, the specification's table names other pairs:
the source and the relay on the way in (`D` clear), and the relay and the
destination on the way out.  packetd uses the key of `SRCADDR` and `DSTADDR` for
every frame, and leaves `D` out of what the MIC covers.  "Through a relay" below
says why.

The counter never repeats for a key.  It goes up with every frame sent,
and at `0xFFFFFFFF` secured sending stops until the key changes.  A
receiver drops a secured frame whose counter is below the one it expects
from that peer.  There are two exceptions: a beacon request, and a
beacon that echoes a nonce the receiver sent, which is how a station
learns a peer's counter.  A frame whose MIC does not check is always
dropped.

Encryption is against the rules in most amateur service (47 CFR 97.113),
and the specification urges stations to use authentication only.

## Design

**Codec.**  `arngll::frame::Security` holds what `SECINFO` says: whether
the payload is `encrypted`, the MIC, the key identifier (`KeyId::Pair`
or `KeyId::Index(u8)`) and the counter.  `FrameInfo` holds an
`Option<Security>`.  Parsing moves the MIC from the end of the frame
into `Security`, so the payload that a caller sees is the payload alone.
A reserved `KIM` value is a parse error.  Encoding writes `SECINFO` and
appends the MIC.

**Sealing.**  `arngll::security` seals a frame that is about to be sent
and opens one that was heard, with AES-128 in OCB mode (the RustSec
`ocb3` crate).  To open a frame it builds *a* from the octets that
arrived and not from `FrameInfo`.  A station may send an address longer
than it needs, and encoding `FrameInfo` again would shorten the address
and make the check fail.  It takes the `D` bit in those octets as clear, both
when it seals a frame and when it opens one.

We had to interpret the specification in two places.  First, packetd
runs OCB with its tag length set to the length of the MIC, because the
specification lists that length among the inputs of AES-OCB.  The choice
matters because RFC 7253 folds `TAGLEN` into the nonce, so a 4-octet tag
is not the same as a 16-octet tag cut short.  Second, we take the layout
of *a* literally, so neither `RLYADDR` nor `KID` is covered.  A frame
whose relay address was changed still opens, and a frame whose key index
was changed opens only under the key that it now names.

**Counters.**  A peer table says of each peer where its counter is.  A peer
that is not in the table is unknown.  One that has been asked for a beacon
and has not answered is there with the nonce it was asked with.  A known peer
is there with the next counter that it may use, and with a nonce too while it
is being asked again.  A frame from a known peer with a counter below the
next one is a replay, and a secured frame from a peer that is not known is
refused (see "Asking first" below).  A station's own
counter must not repeat across restarts, so it is reserved ahead in a
file.  On start the port reads the reservation and writes one that is a
block further on.  When that block is used up, it writes the next
reservation before it uses another counter.  A crash therefore loses the
rest of a block and never repeats a counter.
A port whose counter reaches `0xFFFFFFFF` sends no more secured frames.

**Wiring.**  A port's `arngll` block may contain a `security` block.  It
gives the keys (by the peer they are shared with, or by index), the MIC
length, the counter file, and the key to use for a station with which no
pair key is shared.  `security::Port` holds these together with the
port's own counter and its peers' counters, and the port's `Mac` holds
it.  Every ARNGLL frame that this station makes comes from
`Mac::arngll_from_us`, and every one that it hears and does not relay goes
through `Mac::hear_arngll`.  An Ack, which has nothing to seal, goes straight to
`switch::Handle::transmit_arngll`, by which every ARNGLL frame leaves, and so
does a frame that is relayed.
A port with no `security` block drops secured frames, since it cannot
check any of them.

A secured port seals every frame that this station makes, for authentication
only.  It uses the key shared with the station that the frame is for, whether
or not the frame goes through a relay, or, if there is none, the index key that
the port names.  If it has neither, the frame is not sent.  There are two
exceptions.  An Ack has a frame control field of only one octet and no security
header, so it has no room for a MIC, and it is sent and accepted as it is.  A
beacon or a beacon request for which the port has no key is sent unsecured, and
either is accepted unsecured, so that stations that share no key can still find
each other.

Any other frame that is heard unsecured, whether it carries data or a MAC
command, is dropped.  A secured frame of any type must open and must be fresh:
it is dropped if its MIC does not check, if its source's counter is not known,
or if its source has already used its counter.  Besides the beacon described
below, only a beacon request is excused from being fresh.  It is accepted even
if its counter is below the one expected from its source, as the specification
says, but it never sets the expected counter back.  If it did, replaying one
request would open the way to replaying every frame after it.

**Through a relay.**  A frame is secured between its source and its destination,
and a relay has no part in that.  The relay sets the `D` bit and sends the frame
on otherwise octet for octet: the network number, the addresses, the security
header, the payload and the MIC are the source's.  It does not open the frame.
It therefore needs no key, it sends on what it cannot read, and an encrypted
payload stays encrypted.  A relay on a secured port sends on unsecured frames as
well, since the destination decides whether to take them.

This needs the two departures from the specification named above.  The MIC is
computed over the `FCF`, of which `D` is a part, so it could not check after
the relay had set `D`.  And a frame that is passed on as it is has one MIC,
under one key, so the key cannot be that of one pair of stations on the way in
and of another on the way out.

What the destination knows of a relayed frame is then what it knows of any
other: that the source sealed it.  Its counter is the source's, and the
destination compares it with the source's other frames, whichever way those
came.  Since the counter and the address in the nonce belong to the same
station, two stations never seal with one nonce, even under an index key that
they share.

`D` proves nothing, because anybody can set or clear it.  Somebody who sets it
on a frame that is on its way to the relay does what the relay would have done.

A station that hears a frame on its way to a relay does not open it, even if the
frame is for that station.  The copy from the relay has the same counter, and
would be refused as a replay if the first had used the counter.

A relay sends the same octets again while nobody acknowledges them.  If the
destination did take the frame and its Ack was lost, the copy is a replay by its
counter, and dropping it would leave the relay without an answer until its tries
ran out.  The port therefore remembers the source and the counter of the last 64
secured frames that it acknowledged, and acknowledges each of them again when it
comes again, without delivering it.  Any other frame whose counter was used is
dropped and not acknowledged, because it may be one that never arrived.

The relay may also have more than one frame of a source's under way.  If the
first is lost and the second arrives, the first is below the source's counter
and is refused however often the relay sends it.  The specification says that
such a frame MUST be dropped.  The source, which has no Ack, seals the frame
again when its own wait ends.

[arngll_relayed.tla](/docs/packetd/formal/arngll_relayed.tla) specifies the
counter of a relayed frame and the way of the beacon that is described next.

**Asking for a beacon.**  A peer's counter is set by a beacon that echoes a
nonce we sent.  When a peer's frame is refused, because the peer is not known
or because its counter is below the table, as it is after the peer's key was
changed and its counter begun again, packetd asks it for a beacon and includes
a nonce.  The station asked is the frame's source.  If the frame came through a
relay, the source may be out of range, so the request goes back through the
same relay, and the source sends its beacon through the relay that the request
came through.  Without a relay, both go directly, as they do if the station
that asks is itself the relay.  A request to one station is answered with a
beacon to the station that asked, as in the specification's example, and not to
all nodes.  The beacon is therefore sealed with the key the two share, even on
a port that names no index key.  The beacon that answers sets the peer's
counter to whatever it says, even if that is below the table.  Believing a
request in this way would not be safe, but believing the beacon is, for three
reasons.  The beacon is sealed, so only the peer can have sent it.  It echoes a
nonce that this station chose, so it cannot be a recording of an older
exchange.  And a nonce can be used only once, so the same beacon heard twice is
a replay like any other.

[arngll_counter.tla](/docs/packetd/formal/arngll_counter.tla) specifies the
counters on both sides, and
[the architecture](ax25-netrom-architecture.md) says what it covers.

**Asking first.**  The specification compares a frame's counter with "the
peer frame counter" and does not say what to do when there is none.  It adds
that a station can learn a peer's counter by a beacon request with a nonce.
packetd makes that the only way: it takes nothing secured from a peer until a
beacon has echoed the nonce it was asked with.  If packetd took the first
frame that it heard instead, then after every restart, when its table is
empty, anybody could play back every frame recorded before.

This has a cost.  A peer that cannot answer a beacon request is never heard
on a secured port, however good its key is.  The first frame of every peer
after packetd starts is lost.  If it asked for an acknowledgment, it gets
none and goes again, by which time the beacon has usually come, so the sender
sees one try more.  Through a relay this takes longer.  The relay's own tries
have the counter of the first, which the beacon has overtaken.  Each is refused
and makes packetd ask again, and the frame arrives only with the source's second
try.  A frame that goes once, as one to all stations does, is
lost for good.  If the request or the beacon is lost on the air, the peer is
asked again only once the request has been forgotten, which takes a minute.

packetd asks only about a frame that was for it: one to an address that it
holds on the port, or one to all stations or a group.  It does not ask about a
frame of its own that it hears from a relay.  Stations that share an index key
would otherwise all ask each other as soon as any two of them talked.  It asks
from the address that the frame was for, because a pair key belongs to that
address.  In the same way it answers a request made to any address that it
holds on the port, a client's as well as its own, and answers from that
address.  A frame that a client sent from an address of its own would otherwise
never be heard by a station that asks first.  To ask about a frame to all
stations or to a group, the port needs an address of its own.

The MIC does not cover the relay's address, so somebody who recorded a relayed
frame can change it, and the frame still opens.  It is not taken a second time,
because its counter is the source's and has been used.  What the change can do
is misdirect a request.  If packetd does not know the source's counter, it asks
through the relay that the frame names, and gets no answer.  It forgets the
request after a minute, and asks again at the next frame that it refuses.  A MIC
that covered `RLYADDR` would prevent this.

**Any fresh frame ends the asking.**  The specification does not have this
rule either.  A request for a beacon ends when any fresh frame of the peer's is
heard, whether or not that frame is the beacon.  A fresh frame shows that the
peer's counter did not go back, so nothing is left to ask, and from then on
no beacon that echoes the nonce is believed.  Without the rule, a third
station could record the beacon that answers a request, wait until later
frames had been taken, and play the beacon back.  The nonce would still be
good, the counter would go back below those frames, and they could be played
back too.  A peer whose counter did go back is found as before, because none
of its frames is fresh until its beacon has been heard.

A nonce is eight random octets from the operating system.  If a nonce
could be predicted, someone could obtain the peer's answer to it ahead
of time and use that answer later to set the peer's counter back.  A
peer that has been asked is not asked again until it answers, so a
station whose counter went back is asked once and not once per frame.
packetd forgets a request that nobody answers within a minute, and does not
believe a beacon that answers it later.  What it
has to remember is therefore bounded by the requests it made recently,
and not by every address from which a holder of the index key has ever
sent.

Because an Ack cannot be sealed, it does not prove who sent it.  Any
station that heard the frame can send an Ack for it, since the checksum
in the Ack is that of the sealed frame, and the sender would then stop
retrying too early.  An Ack therefore ends a sender's tries and proves nothing,
on a secured port as on any other.

A frame may have a longer MIC than the port's `mic` setting, but not a
shorter one.  A short MIC is much easier to forge, so if the operator
asked for sixteen octets, a frame sealed with four is dropped.

A frame that asks for an acknowledgment is sealed again for every try.
If the same counter were sent twice, the far end would take the second
copy for a replay and drop it unheard, even if it had already
acknowledged the first, unless it still remembered that.  A relay cannot seal
the frame, so all of its tries have one counter, as "Through a relay" says.

The counter file holds the first counter that no frame has used, as
decimal text.  The operator begins it with `0` when the port is given keys
that nothing has been sealed with, and packetd never begins one.  A port
whose file is missing does not start, and `--check` refuses the
configuration and says the same.  packetd cannot tell a file that was lost
from one that never was, because anything it kept to tell them apart could be
lost in the same way.  Starting from zero would be right for new keys, but
with keys already used it would repeat counters, and with them the OCB
nonces.  An operator who has lost the file therefore changes the keys, as the
specification requires before a counter may go back to zero, and then begins
the file again.

A port reads the file on start, reserves a block of a thousand
past it, and stores the reservation before it seals anything.  When the
last counter of a block has been used, it reserves the next block and
stores that reservation before it seals another frame.

Frames have to go on the air in the order of their counters, because the far
end drops one that comes after a higher counter.  Clients, the switch and the
port's beacons all send on one port at once, so a frame that is sealed and
then handed over could be overtaken between the two.  `Outgoing::send`
therefore takes what is to be done with the frame, and does it before the
counter is given to anybody else.  The port's queue keeps that order from
there to the modem.

If a
reservation cannot be stored, the counter is not used and the frame is
not sent.  The file is written beside the old one and renamed over it,
and the directory is synced, so that after a crash the file is always
whole.
