# IL2P wire decoding

twl2 implements packet reconstruction at the IL2P boundary. The daemon and
measurement tools receive AX.25 packet bytes, including the addresses,
control byte and applicable PID. They do not reinterpret IL2P headers.

The 13 header data bytes are scrambled before computing two RS parity bytes.
Parity is appended unchanged. The receiver applies RS correction to the
15 wire bytes before descrambling the corrected 13 data bytes. Shortened
codewords have implicit leading zero bytes; a correction that changes those
implicit bytes is invalid, and the RS decoder never makes one.
Payload blocks use the same order with 16 parity bytes.

The scrambler and descrambler are a bit-level pair, `scramble_bit` and
`descramble_bit`, the x^9 + x^4 + 1 steps Direwolf's are; `scramble_block`
and `descramble_block` run them over a block. Started from the transmit
register 0x00F and the receive register 0x1F0, any bits scrambled with five
zero bits after them, the first five scrambled bits dropped, descramble to
themselves (timberwolf-z1r.148).

The decoder hunts for the sync word on every bit, also while it collects
a packet: each sync word starts a candidate packet of its own, an error in
a candidate's header, payload or CRC ends that candidate alone, and a
decoded packet ends all the others. A false sync in noise or scrambled
data, whose header fails or RS-corrects to a plausible byte count, then
cannot swallow a real sync word that follows it. On KK4HEJ's
modem-test-snr tracks a single hunt lost QPSK 3600 frame 80 at 6 dB
(timberwolf-z1r.90).

The sync word matches within Hamming distance 1, or 2 when the packets end
with the trailing CRC, as pymodem's PSK configurations do (`sync_tol` 2).
Distance 2 lets some twelve times as many false syncs through: without the
CRC, a false sync whose header RS-corrects and parses with a zero byte
count is emitted on the header's two parity bytes alone, and at distance 2
`tools/channel.sh` decoded one such frame that distance 1 does not
(oqpsk1600 none il2p, noise -6 dB). With the CRC, any corrected packet must
also match it. On the modem-test-snr IL2P+CRC tracks distance 2 decodes
BPSK 1200 756 -> 780 and QPSK 3600 1339 -> 1356 frames, no track fewer
(timberwolf-z1r.91).

Without the CRC a header-only packet, whose byte count is zero, is
emitted on the header's two parity bytes alone, as in Dire Wolf, which
has no trailing CRC: a sync word one bit off and a header the RS code
corrected are both accepted. The header's two parity bytes correct one
symbol, and a header damaged in two or more symbols can be miscorrected
into a valid header-only packet that was never sent. The channel
gate sends two header-only RR frames among its frames, and counts, per
IL2P case over the seeds, the wrong frames of 16 bytes or fewer it
decodes, keeping each case's count in its report and its baseline's
`wrong`; it blocks when the total of those counts over every case rises
above the total of the baseline's. A miscorrection is chance in where
it lands: over seeds 1-200 one change decoded 22 such frames against
main's 23, yet blocked 9 cases by one each that their baselines allowed
none (timberwolf-z1r.135). Refusing a header-only packet
whose sync word and header were both damaged (timberwolf-z1r.108) was
measured and reverted (timberwolf-z1r.110): over the 371 no-CRC IL2P
channel cases at their noise levels and seeds 1-20, with 40 RR frames
each, it lost 855 of 203,123 genuine header-only frames (0.42%) and
removed 83 of 252 wrong ones; noise alone decoded none either way, so
every wrong frame was a real transmission miscorrected. The outer codes
(Viterbi K=7, LDPC) made the refusal irrelevant. Only the trailing CRC
removes these frames.

A miscorrected header can also count a few bytes more than were sent.
The RS code is cyclic, so a shortened codeword read k bytes longer,
with the k bytes that follow it, is a cyclic shift of a codeword in k
symbols, which the payload's 16 parity bytes correct for k up to 8:
the payload decodes as the packet sent plus k bytes, under the
miscorrected header's addresses.  On the O-QPSK channel at -6 dB two
quadrant hypotheses whose headers differed in one bit decoded, one the
packet sent and the other a header miscorrected to a count of 49 for
48, whose payload was the sent packet and one byte more
(timberwolf-z1r.121).  The shifted codeword ends in the zero that
shortening placed before it, so the decode always sets the block's last
byte to zero; without the trailing CRC the decoder refuses a payload
block whose decode changed its last byte to zero.  A codeword whose
last byte is zero is itself a shift of a shorter codeword, so the block
cannot tell a shift from a block sent with a zero last byte and damaged
there; such a block, one sent block in 256 with that byte damaged, is
lost.  A shift whose added bytes end in zero needs no correction there and is
not refused.  With the CRC the confirmation decides, as before.

Type 0 encapsulates the entire packet in the payload. Its byte count must
be nonzero. Without the trailing CRC its address/control fields must also
be zero; with it they go unchecked, as in il2p-test, which reads only the
count. A header RS correction can land outside the count, and the CRC then
decides the packet. The encoder rejects an empty packet. The high bit of
header byte zero is accepted for compatibility with legacy maximum-FEC
transmitters. Payload blocks use the v0.6 fixed 16-symbol parity format;
legacy adaptive FEC is not represented by this decoder.

Type 1 reconstructs two AX.25 addresses from SIXBIT callsigns and SSIDs,
then translates the frame-specific control and PID fields. The decoder
accepts any SIXBIT callsign character, as the specification and il2p-test
do. Reserved PID codes and contradictory UI/control encodings reject.
Information frames are commands; other frame types derive command/response
from the translated control. Source and destination C bits are
complementary. Valid zero-length information fields still yield the
complete reconstructed AX.25 packet.

## What the encoder translates

Following Postel, the decoder accepts what the reference coder sends, and
the encoder sends only what every known decoder reads the same way. The
encoder uses a Type 1 header only when il2p-test and Dire Wolf both
reconstruct the original packet from it; every other packet goes as Type 0.
The three implementations disagree in these places:

| Field | v0.6 spec | il2p-test | Dire Wolf | timberwolf decodes | timberwolf sends |
|-------|-----------|-----------|-----------|--------------------|------------------|
| IL2P PID 0x2 | AX.25 layer 3, yy10yyyy or yy01yyyy | 0x10 only (`il2p.c:117`, `il2p.c:328`) | any yy01/yy10 sent as 0x2, decoded as 0x20 (`il2p_header.c:133-134`, `:155`) | 0x10 | never; PIDs 0x10 and 0x20 go Type 0 |
| IL2P PIDs 0x7-0xA | Future | 0xC3, 0xC4, 0xCA, 0xCB (`il2p.c:132-141`, `il2p.c:328`) | never sent; decoded as 0xF0 (`il2p_header.c:160-163`) | 0xC3, 0xC4, 0xCA, 0xCB | never; those PIDs go Type 0 |
| Callsign characters | DEC SIXBIT | any of 0x20-0x5F (`kiss-frame-handlers.c:154`) | decodes uppercase and digits before trailing spaces only (`il2p_header.c:463`, `:481`) | any SIXBIT | uppercase and digits, then spaces |
| I-frame C bit | omitted; I-frames are commands | translated either way | translated either way | command | response I-frames go Type 0 |

il2p-test is <https://github.com/ninocarrillo/il2p-test> at commit 87145b8;
Dire Wolf line numbers refer to `src/il2p_header.c` in the reference tree
at `/home/cross/reference/direwolf`.

## Trailing CRC

v0.6 adds an optional CRC-16 after the packet: the AX.25 FCS of the
reconstructed packet, sent as four Hamming(7,4) codewords, high nibble
first. It is outside the payload byte count, so both stations must agree
on it; `TrailingCrc` selects it for the encoder and decoder. A channel
selects it with the framing `il2pc` in its configuration, and a client
with `FRAMING_IL2PC`; `il2p` and `FRAMING_IL2P` leave it out, and a
channel may not list both. As in il2p-test (`il2p.c:553`), the CRC
decides only packets whose RS decoding corrected at least one symbol: a
packet RS decoded without correction is emitted even if its CRC bytes
arrived damaged. A corrected packet is accepted when its CRC's codewords
decode, each corrected by its own Hamming code, to the CRC of the packet,
or when the 28 codeword bits on the wire lie within 2 bits of that CRC's
encoding; otherwise it is rejected as a miscorrection. Differential PSK
turns one symbol error into two adjacent bit errors, which one codeword
cannot correct: on the modem-test-snr IL2P+CRC tracks 46 packets RS
decoded to the right frame were rejected for a CRC so damaged, 38 of them
by a single pair. The 2-bit allowance accepts those 38 (BPSK 1200 780 ->
801, QPSK 3600 1356 -> 1372 frames). A miscorrected packet's CRC is a
random 16-bit value; with one bit error on the wire, about 4 values lie
within 2 bits of it rather than 1, so the chance that a miscorrection
passes rises from 1/65536 to about 6e-5 (timberwolf-z1r.92).

The same error events cost the header. A symbol error in differential
BPSK flips two adjacent bits; in differential QPSK it flips one bit in
each of two successive dibits, or both bits of both for a half turn.
Where such a pair crosses a byte boundary it damages two of the header's
15 symbols, and the header's two parity bytes correct one. With the
trailing CRC, a header that fails is tried again with each of those five
patterns flipped across each of its 14 byte boundaries; every attempt
that leaves an RS codeword needing no further correction and a header
that parses goes on as a candidate packet of its own, counted as two
corrected symbols, so its payload's RS code and its CRC decide it.
Requiring an exact codeword keeps the 70 attempts from admitting a
random header (each passes with probability 1/65536); allowing one
further correction would admit some 6% of attempts. On the modem-test-snr
IL2P+CRC tracks this decodes BPSK 1200 801 -> 810 and QPSK 3600
1372 -> 1400 frames, every one listed (timberwolf-z1r.93).

## Soft decisions

A receiver that knows how far it can trust each bit hands the decoder
that reliability with the bit (`Il2pDecoder::push_soft`); only the
order of the reliabilities matters.  With the trailing CRC the decoder
uses it twice.  A header that fails, plainly and with every boundary
burst, is tried again with each nonempty subset of its 8 least reliable
bits flipped; as with the bursts, an attempt that leaves an RS codeword
needing no further correction and a header that parses goes on as a
candidate packet of its own, counted as the symbols its flips changed.
And a corrected packet is also accepted when every one of the CRC's 28
codeword bits that differs from the encoding of the packet's CRC is
among the 4 least reliable of them.  A caller with hard decisions
(`push_bit`) and every packet without the CRC decode as before.  The
differential PSK receiver and the uncoded coherent PSK receiver hand
over reliabilities (qpsk-iq-modem.md).

The differential PSK receiver (qpsk-iq-modem.md) missed modem-test-snr
frames that pymodem decoded (timberwolf-z1r.78, .79, .84): BPSK 1200
frames 47 at 1 dB and 1 and 50 at 2 dB, and QPSK 3600 frame 65 at 8 dB,
each with two header symbols damaged apart, and BPSK frame 63 at 1 dB,
its CRC damaged in two codewords by two pairs.  In every one the
damaged bits were the four least reliable of the header's 120 bits or
of the CRC's 32.

Each attempt leaves a codeword by chance with probability 1/65536, so
the 255 attempts on a header damaged past correction admit a wrong
header with probability about 0.4%, which the payload's RS code and the
CRC must then refuse; one further correction would admit some 6%, as
would 12 flipped bits.  The CRC rule accepts at most 2^4 = 16 of the
65536 CRC values, so a miscorrected packet passes it with probability
at most 2.4e-4, against 6e-5 for the 2-bit allowance.  On the
modem-test-snr IL2P+CRC tracks the differential receiver decodes:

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

Eight keeps a damaged header's admission an order of magnitude below
the 6% that the bursts above refuse.  With 8 and 4, BPSK 0 dB decodes
40 -> 52 frames, 1 dB 86 -> 95, 2 dB 95 -> 99, QPSK 5 dB 37 -> 44,
6 dB 83 -> 87 and 8 dB 98 -> 100, among them every frame those three
issues list, with no track fewer and no frame that is not listed.  An
hour of Gaussian noise at 7200 samples a second decodes no frame in
either mode.

The attempts are not RS decoded one by one.  The syndromes are linear,
so the decoder computes the header's and each weak bit's once and keeps
the subsets whose syndromes cancel; a burst attempt is a codeword when
its syndromes are zero.  Decoding the clean BPSK and QPSK tracks takes
5.0% and 7.8% more instructions than hard decisions did, most of it
weighing each bit, and the -3 dB BPSK and 2 dB QPSK tracks, full of
failed headers, 2.1% and 3.3% fewer.

## Differential test against il2p-test

`tools/il2p.sh` builds il2p-test's coder from the reference tree
(`IL2P_TEST`, never vendored) behind `tools/il2p-reference.c`, a line
protocol that encodes, encodes with a Type 0 header, or decodes. The
`il2p-differential` binary drives it with seeded packets in four classes:
translatable, UI, untranslatable (digipeaters, seven-bit callsign
characters, foreign PIDs, SABME and unknown U-frames, reserved and C bits
out of place, random bytes), and disputed (the table above). Both coders
use the trailing CRC. For every packet, the two encodings are byte
identical, except disputed packets, which timberwolf sends as il2p-test's
own Type 0 encoding; and each decoder reconstructs the packet from the
other's encoding.

The sweep sends il2p-test's encodings through a binary symmetric channel
at eleven bit error rates from 1e-6 to 1e-1, half translatable and half
untranslatable packets, and gives both decoders the same corrupted bytes at
sync tolerance 2, timberwolf's with the trailing CRC. It blocks if
il2p-test alone decodes any trial. With seed 0, 1000 trials per rate and
50 information bytes (the defaults), both decode:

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

`tools/verify-build.sh` runs `il2p.sh` and blocks on its verdict, which
`tools/il2p.jq` computes from the report. `il2p.sh --compare` applies that
verdict to a report on stdin; `testutil/tests/il2p_gate.rs` specifies it.

## Fixtures

The specification PDF in `docs/il2p/` is Nino Carrillo's (KK4HEJ), copied
from il2p-test commit 87145b8; it is distributed under the BSD-3-Clause
license in `docs/il2p/LICENSE`.

The [v0.6 specification](../il2p/il2p-specification_draft_v0-6.pdf)
defines the processing order on pages 3–4 and 9. Published S, UI and I
examples on pages 14–15 are literal fixtures: the encoder produces them byte
for byte with the trailing CRC, and the decoder reconstructs them with and
without it. Tests also corrupt each of the 15 header symbols independently,
require one reported correction and the exact original packet, and require
recovery of the next packet after malformed headers.

The transparent transmit-header fixture is independently calculated using
the specified LFSR and polynomial division over GF(256), modulus 0x11d,
by (x + 1)(x + 2). For a 16-byte payload its scrambled header is
0f70b36f43984826747de0ff87 and parity is 71f6. These literal answers prevent
an encoder and decoder with matching mistakes from passing by round-trip
alone. Fixtures for the table above are il2p-test's own encodings, produced
by `tools/il2p-reference.c`.

IL2P without its optional trailing CRC relies on RS and header structure.
This is not a promise to detect every possible corruption. The deterministic
channel gate continues to reject every decoded payload absent from the
transmitted set.
