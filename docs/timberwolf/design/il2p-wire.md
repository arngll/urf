# IL2P wire decoding

The twl2 crate turns bits received in IL2P framing back into packets.
The daemon and the measurement tools receive AX.25 packet bytes,
including the addresses, the control byte and the PID where there is
one, and never have to interpret IL2P headers themselves.

The transmitter scrambles the 13 header data bytes, then computes two RS
parity bytes over the scrambled bytes and appends them unscrambled.  The
receiver must therefore apply RS correction to the 15 bytes as received
before it descrambles the corrected 13 data bytes.  Payload blocks are
handled in the same order, with 16 parity bytes.  Shortened codewords
have implicit leading zero bytes.  A correction that changed those bytes
would be invalid, and the RS decoder never makes one.

The scrambler and descrambler are the transmit and receive LFSRs drawn
on page 4 of the specification for x^9 + x^4 + 1.  `scramble_bit` and
`descramble_bit` clock a nine-bit register once, and `scramble_block`
and `descramble_block` apply them to a block, each octet's most
significant bit first.  The leftmost cell of each drawing is the
register's high bit, so the scrambler starts from 0x00F and the
descrambler from 0x1F0.

A bit leaves the scrambler five clocks after it enters.
`scramble_block` therefore discards the first five bits that come out,
and clocks in five zero bits after the block to bring out its last five.
In general, if any bits followed by five zero bits are scrambled, and
the first five scrambled bits are dropped, the rest descramble to the
original bits.

The decoder looks for the sync word at every bit, even while it is
collecting a packet, and each sync word starts a separate candidate
packet.  An error in a candidate's header, payload or CRC ends only that
candidate, but a decoded packet ends all the others.  A false sync in
noise or scrambled data may have a header that fails, or one that
RS-corrects to a plausible byte count.  In either case it cannot hide a
real sync word that follows it.  When the decoder followed only one
candidate at a time, it lost QPSK 3600 frame 80 at 6 dB on KK4HEJ's
modem-test-snr tracks.

The sync word matches within Hamming distance 1, or within 2 when the
packets end with the trailing CRC, as in pymodem's PSK configurations
(`sync_tol` 2).  Distance 2 lets through about twelve times as many
false syncs, so it is used only with the CRC, which any corrected packet
must also match.  Without the CRC, a false sync whose header RS-corrects
and parses with a zero byte count is emitted on the strength of the
header's two parity bytes alone.  At distance 2, `tools/channel.sh`
decoded one such frame that is not decoded at distance 1 (oqpsk1600 none
il2p, noise -6 dB).  On the modem-test-snr IL2P+CRC tracks, distance 2
raises BPSK 1200 from 756 to 780 frames and QPSK 3600 from 1339 to 1356,
and no track decodes fewer.

Without the CRC, a header-only packet, whose byte count is zero, is
emitted on the header's two parity bytes alone.  Dire Wolf, which has no
trailing CRC, does the same.  A sync word with one wrong bit and a
header corrected by the RS code are both accepted.  Since two parity
bytes can correct only one symbol, a header damaged in two or more
symbols can be miscorrected into a valid header-only packet that was
never sent.

The channel check watches for these.  It sends two header-only RR frames
among its frames.  For each IL2P case it counts, over the seeds, the
wrong frames of 16 bytes or fewer that were decoded, and records the
count in its report and in the `wrong` field of its baseline.  It blocks
when the total over every case rises above the baseline's total.  The
cases are not compared one by one, because where a miscorrection occurs
is a matter of chance.  Over seeds 1-200, one change decoded 22 such
frames against 23 without it, yet 9 cases each decoded one where their
baselines allowed none.

We considered refusing a header-only packet when both its sync word and
its header were damaged, and rejected the idea after measuring it.  Over
the 371 no-CRC IL2P channel cases at their noise levels and seeds 1-20,
with 40 RR frames each, it removed 83 of 252 wrong frames but lost 855
of 203,123 genuine header-only frames (0.42%).  Noise alone produced no
frames with or without the rule, so every wrong frame was a real
transmission that had been miscorrected.  With an outer code (Viterbi
K=7, LDPC) the rule made no difference.  Only the trailing CRC removes
these frames.

A miscorrected header can also give a count that is a few bytes too
high.  The payload may then still decode, because the RS code is cyclic.
If a shortened codeword is read together with the k bytes that follow
it, the result differs from a cyclic shift of a codeword in only k
symbols, and the payload's 16 parity bytes can correct that for k up to
8.  The payload then decodes as the packet that was sent plus k bytes,
under the addresses in the miscorrected header.  This happened on the
O-QPSK channel at -6 dB, where two quadrant hypotheses decoded with
headers that differed in one bit.  One gave the packet that was sent.
In the other, the header had been miscorrected to a count of 49 instead
of 48, and the payload was the sent packet and one more byte.

The shifted codeword ends in the zero that shortening placed before it,
so in such a decode the block's last byte is always set to zero.
Without the trailing CRC, the decoder therefore refuses a payload block
if decoding changed its last byte to zero.

This rule is not exact in either direction.  A codeword whose last byte
is zero is itself a shift of a shorter codeword, so the decoder cannot
distinguish a shift from a block that was sent with a zero last byte and
damaged there.  Such a block is lost.  This affects one sent block in
256, and only if that byte is damaged.  In the other direction, a shift
whose added bytes end in zero needs no correction there and is not
refused.  With the CRC, the rule is not used, and the check described
below decides.

A Type 0 packet carries the entire AX.25 packet in the payload, so its
byte count must be nonzero, and the encoder rejects an empty packet.
Without the trailing CRC, the decoder also requires the address and
control fields of the header to be zero.  With the CRC it does not check
them, and neither does il2p-test, which reads only the count.  The
reason is that RS correction of the header can change something outside
the count, and the CRC then decides whether the packet is good.

The header counts the payload in ten bits, so a payload is at most 1023
bytes, and the encoder refuses a longer one.  The parity symbols and the
trailing CRC are not in the count.  Under a Type 0 header the payload also
carries what comes before the information, which at modulo 128 and without
digipeaters is 17 bytes: two addresses, two control octets and the PID.  So
1006 octets of information are sure to fit.  A Type 1 header carries the
addresses and the PID itself and leaves more room, but the encoder uses one
only when every known decoder gives the packet back unchanged, so a
`max-frame-size` cannot count on it.  The limit is in
`urf_protocol::framing`, which the encoder and packetd's configuration both
use.

Bit 7 of header byte 0 is never checked, with or without the CRC, in
either type of header.  In draft v0.4 it was the FEC level.  A set bit
meant Max FEC, with 16 parity symbols on every payload block, and a
clear bit meant Baseline FEC, with 2, 4, 6 or 8 symbols depending on the
size of the block.  Draft v0.6 removed Baseline FEC, reserved the bit,
and puts 16 parity symbols on every payload block.  The decoder accepts
either value of the bit and expects 16 symbols in both cases, so it
reads v0.6 packets and also packets from transmitters that still set the
bit for Max FEC.  It cannot read Baseline FEC.

For a Type 1 packet, the decoder reconstructs the two AX.25 addresses
from SIXBIT callsigns and SSIDs, and then translates the control and PID
fields according to the type of frame.  It accepts any SIXBIT callsign
character, as the specification and il2p-test do, and rejects reserved
PID codes and contradictory UI/control encodings.  Information frames
are commands, and for other frame types command or response is derived
from the translated control field.  The source and destination C bits
are always complementary.  A valid information field of zero length
still yields the complete reconstructed AX.25 packet.

## What the encoder translates

The decoder follows Postel's advice and accepts what the reference coder
sends.  The encoder translates a packet only in ways that every known
decoder reads alike.  It therefore uses a Type 1 header only when both
il2p-test and Dire Wolf reconstruct the original packet from it, and
sends every other packet as Type 0.  The old FEC level bit is a separate
matter, described after the table, because Dire Wolf misreads the value
that v0.6 has the encoder send.  The three implementations disagree in
these places:

| Field | v0.6 spec | il2p-test | Dire Wolf | timberwolf decodes | timberwolf sends |
|-------|-----------|-----------|-----------|--------------------|------------------|
| IL2P PID 0x2 | AX.25 layer 3, yy10yyyy or yy01yyyy | 0x10 only (`il2p.c:117`, `il2p.c:328`) | any yy01/yy10 sent as 0x2, decoded as 0x20 (`il2p_header.c:133-134`, `:155`) | 0x10 | never; PIDs 0x10 and 0x20 go Type 0 |
| IL2P PIDs 0x7-0xA | Future | 0xC3, 0xC4, 0xCA, 0xCB (`il2p.c:132-141`, `il2p.c:328`) | never sent; decoded as 0xF0 (`il2p_header.c:160-163`) | 0xC3, 0xC4, 0xCA, 0xCB | never; those PIDs go Type 0 |
| Callsign characters | DEC SIXBIT | any of 0x20-0x5F (`kiss-frame-handlers.c:154`) | decodes uppercase and digits before trailing spaces only (`il2p_header.c:463`, `:481`) | any SIXBIT | uppercase and digits, then spaces |
| I-frame C bit | omitted; I-frames are commands | translated either way | translated either way | command | response I-frames go Type 0 |
| Header byte 0, bit 7 (FEC level in v0.4) | reserved; clear in the examples | sent clear, not read | sent set by default; clear is read as Baseline FEC | either value, always 16 parity symbols | clear, or set on a channel with `il2p_max_fec_bit #true` |

il2p-test is <https://github.com/ninocarrillo/il2p-test> at commit
87145b8; Dire Wolf line numbers refer to `src/il2p_header.c` in the
reference tree at `/home/cross/reference/direwolf`.

Dire Wolf 1.7 and 1.8.1 still give the last row's bit its v0.4 meaning.
By default they send it set, with 16 parity symbols, which timberwolf
reads.  When they receive a header with the bit clear, they expect the 2
to 8 parity symbols of Baseline FEC on each payload block.  They
therefore cannot decode a v0.6 packet that has a payload, although a
packet that is only a header gets through.

By default timberwolf sends the bit clear, as v0.6's examples and
il2p-test do, and Dire Wolf then loses every timberwolf packet that has
a payload.  A channel whose configuration has `il2p_max_fec_bit #true`
sends the bit set, in Type 0 and Type 1 headers alike, and all three
implementations read its packets.  Only the scrambled header and its
parity differ between the two forms.  The payload blocks have 16 parity
symbols in both, and the trailing CRC is the same.

The key applies only to what the channel transmits, and is refused on a
channel that has neither `il2p` nor `il2pc` among its framings.  It is
not a framing of its own because a receiver reads both forms, so clients
of the modem have no choice to make.  In the encoder the bit's value is
`FecLevelBit`.

## Trailing CRC

v0.6 adds an optional CRC-16 after the packet.  It is the AX.25 FCS of
the reconstructed packet, sent as four Hamming(7,4) codewords, high
nibble first.  It is not included in the payload byte count, so both
stations have to agree on whether it is present.  In the encoder and
decoder it is selected by `TrailingCrc`.  A channel selects it with the
framing `il2pc` in its configuration, and a client with `FRAMING_IL2PC`.
`il2p` and `FRAMING_IL2P` leave it out, and a channel may not list both.

As in il2p-test (`il2p.c:553`), the CRC is consulted only for packets in
which RS decoding corrected at least one symbol.  A packet that needed
no correction is emitted even if its CRC bytes arrived damaged.  A
corrected packet is accepted in two cases.  In the first, the CRC's
codewords, each corrected by its own Hamming code, decode to the CRC of
the packet.  In the second, the 28 codeword bits as received are within
2 bits of the encoding of that CRC.  Otherwise the packet is rejected as
a miscorrection.

The 2-bit allowance is there because differential PSK turns one symbol
error into two adjacent bit errors, which one codeword cannot correct.
On the modem-test-snr IL2P+CRC tracks, 46 packets that RS decoded to the
right frame were rejected because their CRC was damaged in this way, 38
of them by a single pair.  The allowance accepts those 38, which raises
BPSK 1200 from 780 to 801 frames and QPSK 3600 from 1356 to 1372.

It also makes a miscorrected packet more likely to pass.  The CRC of
such a packet is a random 16-bit value.  With one bit error on the wire,
about 4 values are within 2 bits of what was received, and not just 1,
so the chance of passing rises from 1/65536 to about 6e-5.

The same symbol errors damage headers.  In differential BPSK a symbol
error flips two adjacent bits.  In differential QPSK it flips one bit in
each of two successive dibits, or, for a half turn, both bits of both.
If the affected bits are on both sides of a byte boundary, they damage
two of the header's 15 symbols, and the header's two parity bytes can
correct only one.

With the trailing CRC, the decoder therefore tries a failed header again
with each of those five patterns flipped across each of its 14 byte
boundaries.  An attempt succeeds if it leaves an RS codeword that needs
no further correction and a header that parses.  Each successful attempt
continues as a separate candidate packet, counted as having two
corrected symbols, so that the RS code of its payload and its CRC decide
whether it is accepted.

Because an exact codeword is required, each attempt on a random header
passes with probability only 1/65536, and the 70 attempts are unlikely
to admit one.  Allowing one further correction would admit some 6% of
attempts.  On the modem-test-snr IL2P+CRC tracks, these attempts raise
BPSK 1200 from 801 to 810 frames and QPSK 3600 from 1372 to 1400, and
every added frame is listed.

## Soft decisions

A receiver that knows how far it can trust each bit passes that
reliability to the decoder with the bit (`Il2pDecoder::push_soft`).
Only the order of the reliabilities matters.  With the trailing CRC, the
decoder uses them in two ways.

First, if a header fails both as received and with every boundary burst,
the decoder tries it again with each nonempty subset of its 8 least
reliable bits flipped.  As with the bursts, an attempt succeeds if it
leaves an RS codeword that needs no further correction and a header that
parses.  It then continues as a separate candidate packet, counted as
having as many corrected symbols as its flips changed.  Second, a
corrected packet is also accepted if every one of the CRC's 28 codeword
bits that differs from the encoding of the packet's CRC is among the 4
least reliable of them.

Neither applies to a caller with hard decisions (`push_bit`) or to a
packet without the CRC.  Reliabilities are supplied by the differential
PSK receiver and by the uncoded coherent PSK receiver, both described in
[qpsk-iq-modem.md](qpsk-iq-modem.md).

With hard decisions, the differential PSK receiver missed five
modem-test-snr frames that pymodem decoded.  In four of them, BPSK 1200
frames 47 at 1 dB and 1 and 50 at 2 dB, and QPSK 3600 frame 65 at 8 dB,
two separate symbols of the header were damaged.  In the fifth, BPSK
frame 63 at 1 dB, the CRC was damaged in two codewords by two pairs of
errors.  In all five, the damaged bits were the four least reliable of
the header's 120 bits or of the CRC's 32.

Each attempt leaves a codeword by chance with probability 1/65536, so
the 255 attempts on a header damaged beyond correction admit a wrong
header with probability about 0.4%.  The payload's RS code and the CRC
must then refuse it.  Allowing one further correction would raise this
to some 6%, and so would flipping 12 bits.  The CRC rule accepts at most
2^4 = 16 of the 65536 CRC values, so a miscorrected packet passes it
with probability at most 2.4e-4, against 6e-5 for the 2-bit allowance.
On the modem-test-snr IL2P+CRC tracks the differential receiver decodes:

| Header bits flipped | CRC bits | BPSK 1200 | QPSK 3600 |
|---|---|---|---|
| none (before) | none | 825 | 1418 |
| none | 4 | 828 | 1419 |
| 4 | 4 | 840 | 1424 |
| 6 | 4 | 844 | 1426 |
| 8 | none | 848 | 1429 |
| 8 | 4 | 850 | 1431 |
| 8 | 6 | 850 | 1432 |
| 10 | 4 | 854 | 1437 |
| 12 | 4 | 858 | 1443 |

With eight header bits, the probability of admitting a damaged header is
still an order of magnitude below the 6% that was judged too high for
the bursts above.  With 8 header bits and 4 CRC bits, BPSK goes from 40
to 52 frames at 0 dB, from 86 to 95 at 1 dB and from 95 to 99 at 2 dB.
QPSK goes from 37 to 44 at 5 dB, from 83 to 87 at 6 dB and from 98 to
100 at 8 dB.  These include all five frames above, no track decodes
fewer, and no frame is decoded that is not listed.  An hour of Gaussian
noise at 7200 samples a second decodes no frame in either mode.

The attempts do not each need an RS decode.  Syndromes are linear, so
the decoder computes the syndromes of the header and of each weak bit
once, and keeps the subsets for which they cancel.  In the same way, a
burst attempt is a codeword when its syndromes are zero.  Decoding the
clean BPSK and QPSK tracks takes 5.0% and 7.8% more instructions than
with hard decisions, most of them spent on computing the reliability of
each bit.  The -3 dB BPSK and 2 dB QPSK tracks, which are full of failed
headers, take 2.1% and 3.3% fewer.

## Differential test against il2p-test

`tools/il2p.sh` builds il2p-test's coder from the reference tree
(`IL2P_TEST`, never vendored) behind `tools/il2p-reference.c`, which
provides a line protocol to encode a packet, encode it with a Type 0
header, or decode one.  The `il2p-differential` binary drives it with
seeded packets in four classes: translatable, UI, untranslatable
(digipeaters, seven-bit callsign characters, foreign PIDs, SABME and
unknown U-frames, reserved and C bits out of place, random bytes), and
disputed (the first four rows of the table above).  Both coders use the
trailing CRC and send the old FEC level bit clear.

For every packet, the check requires the two encodings to be byte
identical, except that timberwolf must send a disputed packet in the
form of il2p-test's own Type 0 encoding.  Each decoder must also
reconstruct the packet from the other's encoding.

A sweep then sends il2p-test's encodings through a binary symmetric
channel at eleven bit error rates from 1e-6 to 1e-1.  Half the packets
are translatable and half untranslatable.  Both decoders are given the
same corrupted bytes at sync tolerance 2, and timberwolf's uses the
trailing CRC.  The check blocks if there is any trial that il2p-test
alone decodes.  With seed 0, 1000 trials per rate and 50 information
bytes (the defaults), the two decode:

| BER | il2p-test | timberwolf | timberwolf false decodes |
|-----|-----------|------------|--------------------------|
| 1.000e-6 | 1000 | 1000 | 0 |
| 3.162e-6 | 1000 | 1000 | 0 |
| 1.000e-5 | 1000 | 1000 | 0 |
| 3.162e-5 | 1000 | 1000 | 0 |
| 1.000e-4 | 1000 | 1000 | 0 |
| 3.162e-4 | 1000 | 1000 | 0 |
| 1.000e-3 | 992 | 992 | 0 |
| 3.162e-3 | 952 | 952 | 0 |
| 1.000e-2 | 585 | 588 | 0 |
| 3.162e-2 | 2 | 2 | 0 |
| 1.000e-1 | 0 | 0 | 0 |

`tools/daily.sh` runs `il2p.sh` once a day.  The script blocks on the
verdict that `tools/il2p.jq` computes from the report. `il2p.sh
--compare` computes the same verdict for a report on stdin, and
`timberwolf/testutil/tests/il2p_gate.rs` specifies it.

## Fixtures

The specification PDF in `docs/timberwolf/il2p/` is Nino Carrillo's
(KK4HEJ), copied from il2p-test commit 87145b8. It is distributed under
the BSD-3-Clause license in `docs/timberwolf/il2p/LICENSE`.

The [v0.6 specification](../il2p/il2p-specification_draft_v0-6.pdf)
defines the processing order on pages 3–4 and 9.  The S, UI and I
examples published on pages 14–15 are used as literal fixtures.  The
encoder produces them byte for byte with the trailing CRC, and the
decoder reconstructs them with and without it.  The same three packets
with the old FEC level bit set are literal fixtures too, calculated
independently of timberwolf's code.  Tests also corrupt each of the 15
header symbols in turn, and require one reported correction and the
exact original packet.  They also require that the next packet is
recovered after a malformed header.

The fixture for a transmitted Type 0 header was calculated
independently, using the specified LFSR and polynomial division over
GF(256), modulus 0x11d, by (x + 1)(x + 2).  For a 16-byte payload its
scrambled header is 0f70b36f43984826747de0ff87 and its parity is 71f6.
With the FEC level bit set they are 87b859b7a1cc24df96a144ecbd and 6401.
Because the scrambler and the RS code are linear, setting the bit
changes the same bits of every scrambled header and its parity.  The
values with the bit set were calculated from that difference, which the
three examples share.  These literal answers are needed because an
encoder and decoder with matching mistakes would pass a round trip.  The
fixtures for the first four rows of the table above are il2p-test's own
encodings, produced by `tools/il2p-reference.c`.

Without its optional trailing CRC, IL2P relies on RS and on the
structure of the header, which do not detect every possible corruption.
The deterministic channel check therefore compares every decoded payload
with the transmitted set.  It blocks on one that was not sent, unless
`tools/channel-allowed.json` names it, and only counts those of 16 bytes
or fewer that came from IL2P, as described above for header-only
packets.
