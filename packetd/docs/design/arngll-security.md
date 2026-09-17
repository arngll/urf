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
to `MICLN` (see below for how ukza reads that).  The nonce is `FULL_SRCADDR` (the source address padded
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
station with no pair key is sealed with.  On such a port every frame
sent is sealed, authentication only, and every frame heard must open
and pass the counter check or it is dropped; an unsecured data frame is
dropped too, and an unsecured beacon or beacon request is heard so a
station can be found.  A port with no `security` block drops secured
frames, since it can check none of them.
