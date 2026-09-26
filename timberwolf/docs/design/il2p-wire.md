# IL2P wire decoding

twl2 implements packet reconstruction at the IL2P boundary. The daemon and
measurement tools receive AX.25 packet bytes, including the addresses,
control byte and applicable PID. They do not reinterpret IL2P headers.

The 13 header data bytes are scrambled before computing two RS parity bytes.
Parity is appended unchanged. The receiver applies RS correction to the
15 wire bytes before descrambling the corrected 13 data bytes. Shortened
codewords have implicit leading zero bytes; a correction that changes those
implicit bytes is invalid. Payload blocks use the same order with 16 parity
bytes. Header errors return the decoder to sync hunting immediately.

Type 0 encapsulates the entire packet in the payload. Its address/control
fields must be zero and its byte count must be nonzero. The encoder emits
this transparent representation and rejects an empty packet. The high bit
of header byte zero is accepted for compatibility with legacy maximum-FEC
transmitters. Payload blocks use the v0.6 fixed 16-symbol parity format;
legacy adaptive FEC is not represented by this decoder.

Type 1 reconstructs two AX.25 addresses from SIXBIT callsigns and SSIDs,
then translates the frame-specific control and PID fields. Callsigns contain
uppercase letters or digits followed only by padding spaces. Reserved PID
codes and contradictory UI/control encodings reject. Information frames are
commands; other frame types derive command/response from the translated
control. Source and destination C bits are complementary. Valid zero-length
information fields still yield the complete reconstructed AX.25 packet.

The specification PDF in `docs/il2p/` is Nino Carrillo's (KK4HEJ), copied
from il2p-test commit 87145b8; it is distributed under the BSD-3-Clause
license in `docs/il2p/LICENSE`.

The [v0.6 specification](../il2p/il2p-specification_draft_v0-6.pdf)
defines the processing order on pages 3–4 and 9. Published S, UI and I
examples on pages 14–15 are literal decoder fixtures. Their optional
trailing CRC bytes are omitted because this codec has no negotiated trailing
CRC mode. Tests also corrupt each of the 15 header symbols independently,
require one reported correction and the exact original packet, and require
recovery of the next packet after malformed headers.

The transparent transmit-header fixture is independently calculated using
the specified LFSR and polynomial division over GF(256), modulus 0x11d,
by (x + 1)(x + 2). For a 16-byte payload its scrambled header is
0f70b36f43984826747de0ff87 and parity is 71f6. These literal answers prevent
an encoder and decoder with matching mistakes from passing by round-trip
alone.

IL2P without its optional trailing CRC relies on RS and header structure.
This is not a promise to detect every possible corruption. The deterministic
channel gate continues to reject every decoded payload absent from the
transmitted set.
