# FX.25 framing

The FX.25 codec returns the AX.25 payload without the HDLC flags,
stuffing or FCS, just as the HDLC decoder does. Successful Reed–Solomon
correction alone does not establish that the inner frame is valid.

After RS correction, the codec therefore feeds the corrected data bits
to the HDLC parser, least significant bit first within each radio octet.
The parser finds flags at any bit position, removes stuffing and checks
the FCS. Only a frame it accepts becomes an FX.25 frame. A missing or
invalid inner frame produces `NoFrameFound`.

The HDLC encoder packs its output bit stream most significant bit first.
The FX.25 encoder reverses the bits of those octets before it computes
the RS parity, so its public output consists of radio octets:
correlation tag, data and parity. Configured transmitters serialize
these octets least significant bit first. The other codecs keep their
own packing.

The largest FX.25 block holds 239 octets of data. The whole HDLC frame
has to fit in them: two flags, the AX.25 header, the information, the FCS
and the stuffed bits. With two addresses, a one-octet control field and a
PID, that leaves room for at most 219 octets of information, and for fewer
once bits are stuffed or digipeaters are added, so an I frame with
255 octets never fits. A frame that fits no block is sent as the
plain HDLC frame. FX.25 is meant to share a channel with stations that
know only HDLC, and an FX.25 station reads HDLC frames too, so the frame
still arrives and loses only its error correction. The alternatives were to
refuse the frame, which ends a connection once the retries are used up,
and to limit the length in packetd, which cannot know the limit because it
depends on the stuffing.

`frame`, in `timberwolf/modem/src/framing.rs`, makes this choice when it
encodes the frame. It is the only function that turns a payload into the
bits that are sent, so the transmitter computes the airtime of a burst from
the frame that goes out. One burst may contain FX.25 blocks and plain HDLC
frames, because both have the flag as their idle octet and the modulators
treat their bits alike. The transmitter keeps no count of the frames it sends by
framing. A receiver reads the plain frame with its HDLC decoder and reports
it as HDLC, so a channel that receives FX.25 should have `hdlc` in its
`framing` as well as `fx25`.

A shortened RS block is the data, an implicit zero fill, and the parity.
Because the fill is not sent, the RS decoder never corrects it: a block
whose nearest codeword differs from zero there is uncorrectable. The
padding of the radio data is also zero. The inner closing flag need not
align with a radio octet boundary.

Correcting the bytes here and parsing the inner frame in each caller
would duplicate the FCS check and leave unchecked output exposed through
the public decoder. With the check in the codec, every caller receives
the same validated payload.

The regression fixtures use the literal Hello and empty-payload HDLC
vectors in `timberwolf/testdata/hdlc-vectors.json`. One changes the FCS
and computes fresh, valid RS parity, which specifies that the frame is
rejected independently of RS error correction. The configured legacy
modem tests specify that the exact payload bytes are delivered through
the real transmit and receive paths.

Reference: Dire Wolf
[fx25_send.c](https://github.com/wb2osz/direwolf/blob/master/src/fx25_send.c)
packs and transmits each radio octet least significant bit first. Its
[fx25_rec.c](https://github.com/wb2osz/direwolf/blob/master/src/fx25_rec.c)
removes stuffing and checks the inner FCS after RS correction.
