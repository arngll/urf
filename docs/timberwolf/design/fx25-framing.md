# FX.25 framing

The FX.25 codec returns the AX.25 payload, excluding HDLC flags, stuffing
and FCS, just as the HDLC decoder does. Reed–Solomon success alone does
not establish that the inner frame is valid.

After RS correction, the codec feeds the corrected data bits to the
existing HDLC parser. Bits arrive least significant first within each
radio octet. The HDLC parser finds flags at any bit position, removes
stuffing and checks the FCS. Only its successful result becomes an
FX.25 frame. Missing or invalid inner frames produce NoFrameFound.
This replaces searching corrected bytes for a byte-aligned flag and
returning the envelope.

The HDLC encoder packs its output bit stream most significant first.
The FX.25 encoder reverses those packed octets before computing RS
parity. Its public output consists of radio octets: correlation tag,
data and parity. Configured transmitters serialize these octets least
significant first; other existing codecs retain their own packing.

Shortened RS blocks use data followed by implicit zero fill and parity.
The RS decoder never corrects the fill: a block whose nearest codeword
differs there is uncorrectable, as the fill is not sent.
Radio data padding remains zero, following the existing encoder contract.
The inner closing flag need not align with a radio octet boundary.

The alternative of correcting bytes and parsing the inner frame in each
caller would duplicate FCS enforcement and leave unchecked output exposed
through the public decoder. The codec owns this responsibility so every
caller receives the same validated payload.

Regression fixtures use the literal Hello and empty-payload HDLC vectors
in testdata/hdlc-vectors.json. A changed FCS with freshly computed valid
RS parity specifies rejection independently of RS error correction.
The configured legacy modem tests specify delivery of exact payload bytes
through the actual transmit and receive paths.

Reference: Dire Wolf [fx25_send.c](https://github.com/wb2osz/direwolf/blob/master/src/fx25_send.c)
packs and transmits each radio octet least significant first.
Its [fx25_rec.c](https://github.com/wb2osz/direwolf/blob/master/src/fx25_rec.c)
removes stuffing and checks the inner FCS after RS correction.
