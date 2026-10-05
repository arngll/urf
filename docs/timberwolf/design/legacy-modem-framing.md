# Legacy modem framing

The daemon chooses symbol encoding from the requested framing. Modem
implementations own signal generation and persistent transform state.
This prevents test tools and the daemon from assigning different wire
conventions to the same modulation and framing.

AFSK HDLC and FX.25 use NRZI. G3RUH HDLC and FX.25 apply NRZI first,
then the self-synchronizing x^17+x^12+1 scrambler. Reception reverses
that order: descramble the slicer symbols, then decode NRZI.

IL2P uses raw symbols on both legacy modems. Its own framing codec
handles its scrambling; neither NRZI nor the G3RUH scrambler is applied
by the transmitter. The receiver feeds raw slicer symbols to IL2P.
AFSK maps a true symbol to the mark tone.

HDLC and FX.25 use 0x7e filler before and after the encoded frame.
IL2P uses 0x55 filler with the same configured lead and tail durations.
The default counts are 32 octets before and four afterward.
IEEE 802.15.4 retains the preamble in its codec output.

The exact configured TX/RX tests send one literal AX.25 payload through
all six legacy modulation/framing combinations, with receive chunks of
one sample and 1024 samples. A separate wire-vector test specifies
64 zero data bits with NRZI initially true and scrambler initially zero:
55 50 2a ff ef d4 5f fa, packed most significant bit first.
The expected waveform shapes these literal symbols with the existing RRC.
Frame round trips alone did not distinguish the incorrect transform order.

Primary reference:
Dire Wolf [hdlc_send.c](https://github.com/wb2osz/direwolf/blob/master/src/hdlc_send.c)
performs NRZI before tone generation and selects the framing filler.
[gen_tone.c](https://github.com/wb2osz/direwolf/blob/master/src/gen_tone.c)
scrambles G3RUH symbols after NRZI and bypasses that scrambler for IL2P.
[il2p_send.c](https://github.com/wb2osz/direwolf/blob/master/src/il2p_send.c)
sends IL2P bits without NRZI.
