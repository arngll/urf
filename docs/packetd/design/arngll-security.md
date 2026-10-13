# ARNGLL Security

ukza-3fe.  The ARNGLL specification (`n6drc-arngll.md`, "Security
Suite") lets a frame prove who sent it, and optionally hide what it
says, with AES in OCB mode and a frame counter.  Until this, a frame
with the `S` bit set was refused as unparseable.

## What the specification says

A secured frame has the `S` bit of the FCF's second byte set, a
security header after the addresses, and a message integrity code
before the FCS:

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

`SECINFO` is `SCF`, the 32-bit frame counter `FCNT`, and `KID` when the
key is named by index.  `SCF`, most significant bit first: `E` (the
payload is encrypted), two bits of `MICLN` (the MIC is 4, 8, 12 or 16
octets), two bits of `KIM` (0: the key is the one two stations share,
named by their addresses; 1: the key is `KID` of a set), three reserved.
Multi-octet fields are big-endian, as `NETID` is and as the reference
implementation (`arngll-rust`, `SecInfo`) reads `FCNT`.

AES-OCB (RFC 7253) takes a key, a nonce, associated data *a* and
plaintext *m*, and gives ciphertext and a tag; the MIC is the tag cut
to `MICLN` (see below for how packetd reads that).  The nonce is `FULL_SRCADDR` (the source address padded
with zeros to 8 octets), `SCF`, `FCNT`: 13 octets.  Authenticating
only (`E` clear), *a* is `FCF || NETID || DSTADDR || SRCADDR || SCF ||
PAYLOAD` and *m* is empty; encrypting, *a* stops before `PAYLOAD` and
*m* is `PAYLOAD`, which the frame then holds encrypted.  Neither
`RLYADDR`, `FCNT` nor `KID` is in *a*; the counter is in the nonce.

With `KIM` 0 the key is the one shared by `SRCADDR` and `DSTADDR`; for
a frame through a relay, by the source and the relay on the way in
(`D` clear) and by the relay and the destination on the way out.  A
relay so opens a frame with one pair's key and seals it again with
the other's, which the `D` bit it changes in the FCF makes necessary
in any case.

The counter never repeats for a key: it goes up with every frame sent
and, at `0xFFFFFFFF`, secured sending stops until the key changes.  A
receiver drops a secured frame whose counter is below the one it
expects from that peer, except a beacon request, or a beacon echoing a
nonce it sent, which is how a station learns a peer's counter.  A frame
whose MIC does not check is always dropped.

Encryption is against the rules in most amateur service (47 CFR
97.113).  The specification urges authentication only.

## Design

**Codec (ukza-3fe.1).**  `arngll::frame::Security` is what `SECINFO`
says: `encrypted`, the MIC, the key identifier (`KeyId::Pair` or
`KeyId::Index(u8)`) and the counter.  `FrameInfo` holds
`Option<Security>`, and parsing takes the MIC off the end of what
follows the header into `Security`, so the payload a caller sees is
the payload alone.  Reserved `KIM` values are a parse error.
Encoding writes `SECINFO` and appends the MIC.

**Sealing (ukza-3fe.2).**  `arngll::security` seals a frame about to be
sent and opens one heard, with AES-128 in OCB mode (the RustSec `ocb3`
crate).  Opening builds *a* from the frame as it arrived, octet for
octet, rather than from `FrameInfo`: a station may send an address
longer than it needs, and re-encoding would shorten it and fail the
check.

Two readings of the specification are ours.  OCB is run with its tag
length set to the MIC's (RFC 7253 folds `TAGLEN` into the nonce, so a
4-octet tag is not a 16-octet one cut short): the specification lists
the MIC's length among AES-OCB's inputs.  And, as it lays *a* out,
neither `RLYADDR` nor `KID` is covered: a changed relay address still
opens, and a changed key index opens only under the key it now names.

**Counters (ukza-3fe.3).**  A peer table holds the next counter each
peer may use; a frame below it is a replay.  A station's own counter
must not repeat across restarts, so it is reserved ahead in a file:
on start the port reads the reservation, writes one a block further,
and writes again before the block is used up; a crash loses the rest
of a block and never repeats one.  A port whose counter reaches
`0xFFFFFFFF` sends no more secured frames.

**Wiring (ukza-3fe.4).**  A port's `arngll` block may hold a
`security` block: the keys (by the peer they are shared with, or by
index), the MIC length, the counter file, and which key a frame to a
station with no pair key is sealed with.  `security::Port` holds them
with the port's own counter and its peers' counters, and the `Mac`
holds it: every ARNGLL frame the port sends goes through
`Mac::arngll_frame` and every one heard through `Mac::hear_arngll`, so
a send, an acknowledgment, a relayed frame and a beacon are sealed the
same way.  A port with no `security` block drops secured frames, since
it can check none of them.

On a secured port every frame sent is sealed, authentication only, with
the key shared with the station it goes to on this hop, and otherwise
with the index key the port names; a frame with neither is not sent.
An Ack has no security header to hold a MIC, its frame control field
being one octet, so it goes and is heard as it is, and a beacon goes
unsecured when the port names no index key, so that a station with no
key can still be found.  Every other frame heard must open and be
fresh: an unsecured data frame or MAC command is dropped, and so is one
whose MIC does not check or whose counter its sender has used.  A
beacon request is heard below its sender's counter, as the
specification says, but nothing it says sets the counter back: were it
taken, a request replayed would open every frame after it to replay
too.

The counter a station may be found by is the one a beacon echoing a
nonce we sent says.  A peer whose frame is refused as a replay — its
counter file lost, its key set again — is asked for a beacon with a
nonce of ours, and the beacon answering sets its counter wherever it
says, below the table or not.  Three things make that safe to take
where a request's word is not: the beacon is sealed, so only the peer
can have sent it; it echoes a nonce this station chose, so it cannot
be a recording of an older exchange; and the nonce is spent on use, so
the same beacon twice is a replay like any other.  Nonces come from
past the station's own counter reservation, which no restart repeats,
and a peer already asked is not asked again until it answers, so a
station whose counter went back is asked once rather than once a
frame.  An ask nobody answers within a minute is forgotten, so that
what is kept is bounded by what was asked lately and not by every
address a holder of the index key ever sent from.

An Ack that cannot be sealed cannot be proved either: a station that
heard the frame it answers can send one, since its checksum is of the
sealed frame, and a send would then stop early.  A frame is heard with
the MIC length it says, but no shorter than the port's `mic`: the
setting is the length the port works at, and a frame sealed with four
octets where the operator asked for sixteen is not heard, a short MIC
being that much easier to forge.

A send that asks for an acknowledgment is sealed anew on every try:
the same counter twice would be a replay to the far end, which would
then drop a frame it had already acknowledged unheard.  A relay opens
a frame with the key it shares with the station that sent it and seals
it again with the key for the next, and acknowledges it only once the
frame for the next hop is sealed: an acknowledgment says the frame
goes on.

The counter file holds the first counter no frame has used, as decimal
text.  A port reads it on start, reserves a block of a thousand past
it, and stores the reservation before it seals anything; it stores the
next block before the last counter of the one in hand goes out.  A
counter whose reservation cannot be stored is not used and the frame
is not sent, so that a crash loses the rest of a block and never
repeats a counter.  The file is written beside itself and renamed over
it, and the directory synced, so a crash finds a whole file.
