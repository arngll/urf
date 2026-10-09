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

Without the CRC a header-only packet, whose byte count is zero, must
arrive with its sync word or its header intact: a sync word one bit off
followed by a header the RS code corrected is refused
(`Il2pError::DamagedHeaderOnly`). The header's two parity bytes correct
one symbol, so some 6% of random headers (1 + 15 x 255 of 65536 words)
lie within a correction of a codeword, while exactly one in 65536 is
one; and of the words within one bit of the sync word, 24 of 25 are one
bit off. A real header-only packet is refused only when a bit of its
sync word and a symbol of its header are both damaged. In the channel
gate (timberwolf-z1r.108), oqpsk16000 none il2p, phase 6 dB, seed 2,
decoded 585460404040e08080488040406120cd, never sent: on the hypothesis
that re-pairs rotation 1's rails, the loops slid a symbol during the
third keying's preamble, so the sync word arrived as f55e48 and the
header with two or more symbols damaged, which the RS code miscorrected
into a valid header-only packet. Over seeds 1-20 the rule refuses it and
changes no case's count; the allowed oqpsk16000 viterbi-k7 il2p drift
0 dB frame, whose sync word arrived intact and whose header needed one
correction, is still decoded.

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
