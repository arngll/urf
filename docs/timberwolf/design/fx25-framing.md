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

The largest FX.25 block holds 239 octets of data: tag 0x01, RS(255, 239),
in Table 1 of the
[FX.25 draft](../../packetd/specs/fx25-draft-0.01.06-stensat.pdf). The
whole HDLC frame has to fit in them: two flags, the AX.25 header, the information, the FCS
and the stuffed bits. How many bits are stuffed depends on the contents of
the frame. At worst there is one for every five bits, so of the 237 octets
between the flags five sixths, or 197, are sure to be free for the frame
itself. With two addresses (14 octets), a two-octet control field (modulo
128), a PID and the FCS, 178 octets of information are sure to fit, or 179
with the one-octet control field of modulo 8. Each digipeater in the path
takes 7 more. A longer frame may fit when few of its bits are stuffed, up
to 219 octets of information at modulo 8 when none are, so an I frame with
255 octets never fits.

The draft says that "the maximum length of the bit-stuffed AX.25 packet is
determined by the FEC algorithm selected", and that whatever segments a
packet has to reckon with its size after bit stuffing, not with the raw
information. Its order of operations has a step "Perform SAR, if
necessary" after the bit stuffing, and its multi-frame blocks let one
transmission carry several codeblocks, but it does not say how a packet cut
across codeblocks is marked or put together again. timberwolf does not cut
a packet across blocks, and neither does Direwolf. What a station itself
sends on an FX.25 port is therefore held to what one block is sure to carry.

packetd gives a port with FX.25 framing a `paclen` of 64 to 178 when its
configuration has none, and refuses a size over 178. The `paclen` is what the
station's own traffic is cut to, so the I frames that carry it always have
their error correction, and a link through digipeaters has a shorter one to
leave room for their addresses. The figure itself counts no digipeaters: a
client that sends its own frames through a path takes seven octets off it for
each one. The port's `max-frame-size`, the longest information field it
sends at all, is not held to the block. The size of the block and the longest frame sure to fit it are in
`urf_protocol::framing`, which `twl2`'s table of tags and packetd's
configuration both use.

Longer frames still come to the modem: a frame that packetd repeats for
another station or passes on for another node, and one whose length a client
chose, by writing a packet that is sent whole or by asking for a longer
paclen. A frame that fits no block is sent as the
plain HDLC frame. FX.25 is meant to share a channel with stations that
know only HDLC, and an FX.25 station reads HDLC frames too, so the frame
still arrives and loses only its error correction. The alternative was to
refuse the frame, which ends a connection once the retries are used up.

`frame`, in `timberwolf/modem/src/framing.rs`, makes this choice when it
encodes the frame. It is the only function that turns a payload into the
bits that are sent, so the transmitter computes the airtime of a burst from
the frame that goes out. One burst may contain FX.25 blocks and plain HDLC
frames, because both have the flag as their idle octet and the modulators
treat their bits alike. The transmitter keeps no count of the frames it sends by
framing. A receiver reads the plain frame with its HDLC decoder and reports
it as HDLC.

## What a channel hears

FX.25 is AX.25 with a wrapper, so a channel with `fx25` in its `framing`
runs the HDLC decoder too, whether or not `hdlc` is listed. It hears
stations that send plain HDLC, and the frames of FX.25 stations that are
too long for a block. It also hears ARNGLL frames. In packetd the sender of
an ARNGLL frame names the frame's framing, and raw HDLC is the only one there
is today. FX.25 and IL2P are framings of AX.25 frames and an ARNGLL frame is
not one, so a request to send one in either is refused. A channel that is
to hear ARNGLL frames therefore lists `hdlc` or `fx25` in its `framing`. A
channel that lists only IL2P does not hear them.

An FX.25 block contains a whole HDLC frame, and when the block arrives
undamaged both decoders find that frame. The HDLC decoder finds it first,
at the closing flag, while the padding and the check octets are still to
come. If the frame were reported then, it would be reported as HDLC and
without the count of corrected symbols, and packetd, which answers a
station the way it was last heard, would answer an FX.25 station in plain
HDLC. So an HDLC frame that began after a correlation tag is held until
the block that the tag announced has been collected. If the block yields a
frame, that frame is reported as FX.25 with its count of corrected
symbols, and the HDLC frame is dropped as a copy of it. If the block
cannot be corrected, or has no frame in it, the HDLC frame is reported as
HDLC, since its own FCS was good. An HDLC frame that arrives while no
block is being collected is reported at its closing flag.

The delay does not hold up an answer, because the sending station is still
transmitting the rest of the block. It lasts from the closing flag to the
end of the block, which is at least the block's check octets: 16, 32 or 64
octets, or 107, 213 or 427 ms at 1200 bits a second. It is longest for a
short frame in a large block. The shortest AX.25 frame takes 19 octets as
HDLC, so in the smallest block of 48 octets it waits for 29 more, or 193
ms, and in a block of 255 octets it waits for 236, or 1.6 s. timberwolf
sends each frame in the smallest block that holds it, for which the
longest delay is 126 octets, or 840 ms.

A tag may also match in noise or in the middle of other data. The decoder
allows 5 of the tag's 64 bits to be wrong, so one of the 11 tags matches
random bits about once in 2 × 10¹¹, which is about once in five years for
one path at 1200 bits a second. The receiver then collects a block that is
not there, and an HDLC frame that begins in that time is held to the end
of it, which is at most 255 octets, or 1.7 s, after the tag. No frame is
lost, and the frames held are reported in the order in which they arrived.
A frame that had already begun when the tag matched cannot be inside the
block, and is not held.

`Receiver` holds the frames, and
[modem-composition.md](modem-composition.md) explains why they are held
there.

## Decoding a block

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
