# Legacy modem framing

The legacy modems are AFSK 1200 and G3RUH 9600. The daemon chooses their
symbol encoding from the requested framing, and the modem
implementations own signal generation and persistent transform state.
This prevents test tools and the daemon from assigning different wire
conventions to the same modulation and framing.

AFSK HDLC and FX.25 use NRZI. G3RUH HDLC and FX.25 apply NRZI first,
then the self-synchronizing x^17+x^12+1 scrambler. Reception reverses
that order: the slicer's symbols are descrambled, then NRZI is decoded.

IL2P uses raw symbols on both legacy modems. Its framing codec does its
own scrambling, so the transmitter applies neither NRZI nor the G3RUH
scrambler, and the receiver passes the slicer's symbols to IL2P
unchanged. AFSK maps a true symbol to the mark tone.

HDLC and FX.25 send 0x7e as filler before and after the encoded frame.
IL2P sends 0x55, for the same configured lead and tail durations. The
default counts are 32 octets before and four afterward. IEEE 802.15.4
has its preamble in its codec's output.

The configured TX/RX tests send one literal AX.25 payload through all
six legacy modulation/framing combinations, with receive chunks of one
sample and 1024 samples. Because a frame can survive the round trip even
when the transforms are applied in the wrong order, a separate
wire-vector test specifies the symbols: 64 zero data bits, with NRZI
initially true and the scrambler initially zero, give 55 50 2a ff ef d4
5f fa, packed most significant bit first. The expected waveform is these
literal symbols shaped by the RRC filter.

Primary reference: Dire Wolf
[hdlc_send.c](https://github.com/wb2osz/direwolf/blob/master/src/hdlc_send.c)
performs NRZI before tone generation and selects the framing filler.
[gen_tone.c](https://github.com/wb2osz/direwolf/blob/master/src/gen_tone.c)
scrambles G3RUH symbols after NRZI and bypasses that scrambler for IL2P.
[il2p_send.c](https://github.com/wb2osz/direwolf/blob/master/src/il2p_send.c)
sends IL2P bits without NRZI.
